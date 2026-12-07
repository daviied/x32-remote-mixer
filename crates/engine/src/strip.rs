//! Channel strips. Input strip: trim/polarity, delay, HPF, gate, compressor (pre or post EQ),
//! 4-band EQ, mute, fader, pan, LR/mono and 16 bus sends with X32 tap points.
//! Output strip (bus, matrix, main): compressor, 6-band EQ, mute, fader, sends.
//!
//! Buffers are allocated in `new`. Processing does not allocate.

use dsp::delay::Delay;
use dsp::dynamics::{Compressor, DynSet, Gate, GateSet};
use dsp::eq::{BandSet, HpSlope, Hpf, ParamEq};
use dsp::fx::{FxUnit, Kind as FxKind};
use dsp::gain::pan_constant_power;
use dsp::Smoother;

use crate::BUSES;

pub const RAMP_MS: f32 = 10.0;
/// Most matrix sends of an output strip.
pub const MTX: usize = 6;

/// X32 send tap points. `GRP` maps to `Post`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tap {
    /// After HPF (X32 "IN/LC").
    InLc,
    /// Before EQ ("<-EQ").
    PreEq,
    /// After EQ and dynamics ("EQ->").
    PostEq,
    /// Before the fader ("PRE"). Same signal as `PostEq` until inserts exist (Phase 9).
    Pre,
    #[default]
    Post,
}

impl Tap {
    /// X32 enum index (`/mix/NN/type`): IN/LC, <-EQ, EQ->, PRE, POST, GRP.
    pub fn from_index(i: i32) -> Self {
        match i {
            0 => Self::InLc,
            1 => Self::PreEq,
            2 => Self::PostEq,
            3 => Self::Pre,
            _ => Self::Post,
        }
    }

    fn slot(self) -> usize {
        match self {
            Self::InLc => 0,
            Self::PreEq => 1,
            Self::PostEq | Self::Pre => 2,
            Self::Post => 3,
        }
    }
}

/// Key filter settings for a dynamics block.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct KeyFilt {
    pub on: bool,
    pub kind: u8,
    pub f: f32,
}

/// `dst += src * g`, `g` ramped while it moves. Skips silent sends.
#[inline]
pub fn mix_into(dst: &mut [f32], src: &[f32], g: &mut Smoother) {
    if g.is_settled() {
        let k = g.current();
        if k == 0.0 {
            return;
        }
        for (d, s) in dst.iter_mut().zip(src) {
            *d += s * k;
        }
    } else {
        for (d, s) in dst.iter_mut().zip(src) {
            *d += s * g.tick();
        }
    }
}

/// `buf *= g`, ramped.
#[inline]
pub fn apply_gain(buf: &mut [f32], g: &mut Smoother) {
    if g.is_settled() {
        let k = g.current();
        if k != 1.0 {
            buf.iter_mut().for_each(|s| *s *= k);
        }
    } else {
        buf.iter_mut().for_each(|s| *s *= g.tick());
    }
}

#[inline]
pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Mute and fader as two smoothers (mute ramps also, no clicks).
pub struct Level {
    pub mute: Smoother,
    pub fader: Smoother,
}

impl Level {
    fn new(fs: u32) -> Self {
        Self {
            mute: Smoother::new(1.0, fs, RAMP_MS),
            fader: Smoother::new(1.0, fs, RAMP_MS),
        }
    }
}

/// Mix targets of one strip pass. Buffers are `block` long.
pub struct Accum {
    pub block: usize,
    pub bus: Vec<f32>,
    pub main: Vec<f32>,
    pub mono: Vec<f32>,
    pub solo: Vec<f32>,
    pub any_solo: bool,
}

impl Accum {
    pub fn new(block: usize) -> Self {
        Self {
            block,
            bus: vec![0.0; BUSES * block],
            main: vec![0.0; 2 * block],
            mono: vec![0.0; block],
            solo: vec![0.0; 2 * block],
            any_solo: false,
        }
    }

    pub fn clear(&mut self) {
        self.bus.fill(0.0);
        self.main.fill(0.0);
        self.mono.fill(0.0);
        self.solo.fill(0.0);
        self.any_solo = false;
    }

    pub fn add(&mut self, o: &Accum) {
        for (d, s) in self.bus.iter_mut().zip(&o.bus) {
            *d += s;
        }
        for (d, s) in self.main.iter_mut().zip(&o.main) {
            *d += s;
        }
        for (d, s) in self.mono.iter_mut().zip(&o.mono) {
            *d += s;
        }
        for (d, s) in self.solo.iter_mut().zip(&o.solo) {
            *d += s;
        }
        self.any_solo |= o.any_solo;
    }

    pub fn bus(&self, i: usize) -> &[f32] {
        &self.bus[i * self.block..(i + 1) * self.block]
    }
}

pub struct InputStrip {
    pub trim: Smoother,
    pub delay: Delay,
    pub hpf: Hpf,
    pub gate: Gate,
    /// Gate key: 0 = self, else engine input index + 1.
    pub gate_key: u8,
    pub dynamics: Compressor,
    pub dyn_key: u8,
    pub dyn_pre_eq: bool,
    pub eq: ParamEq,
    pub level: Level,
    pub pan_l: Smoother,
    pub pan_r: Smoother,
    pub lr_on: bool,
    pub mono: Smoother,
    pub sends: [Smoother; BUSES],
    pub taps: [Tap; BUSES],
    pub solo: bool,
    /// AFL (post-fader, post-pan) instead of PFL.
    pub afl: bool,
    /// Tap buffers: IN/LC, <-EQ, EQ->/PRE, POST (mute and fader applied to POST only).
    tap: [Vec<f32>; 4],
    /// Per-sample mute gain of this block (applies to every send and LR).
    mg: Vec<f32>,
    /// Meter peaks since the last frame.
    pub meter_in: f32,
    pub meter_gate: f32,
    pub meter_dyn: f32,
}

impl InputStrip {
    pub fn new(fs: u32, block: usize) -> Self {
        let sm = |v| Smoother::new(v, fs, RAMP_MS);
        let (l, r) = pan_constant_power(0.0);
        Self {
            trim: sm(1.0),
            delay: Delay::new(500.0, fs),
            hpf: Hpf::new(fs, block),
            gate: Gate::new(fs),
            gate_key: 0,
            dynamics: Compressor::new(fs),
            dyn_key: 0,
            dyn_pre_eq: false,
            eq: ParamEq::new(4, fs, block),
            level: Level::new(fs),
            pan_l: sm(l),
            pan_r: sm(r),
            lr_on: true,
            mono: sm(0.0),
            sends: [sm(0.0); BUSES],
            taps: [Tap::Post; BUSES],
            solo: false,
            afl: false,
            tap: std::array::from_fn(|_| vec![0.0; block]),
            mg: vec![1.0; block],
            meter_in: 0.0,
            meter_gate: 0.0,
            meter_dyn: 0.0,
        }
    }

    pub fn set_gate(&mut self, s: GateSet, key: u8, kf: KeyFilt) {
        self.gate.set(s);
        self.gate_key = key;
        self.gate.set_key_filter(kf.on, kf.kind as i32, kf.f);
    }

    pub fn set_dyn(&mut self, s: DynSet, pre_eq: bool, key: u8, kf: KeyFilt) {
        self.dynamics.set(s);
        self.dyn_pre_eq = pre_eq;
        self.dyn_key = key;
        self.dynamics.set_key_filter(kf.on, kf.kind as i32, kf.f);
    }

    pub fn set_hpf(&mut self, on: bool, slope: HpSlope, f: f32) {
        self.hpf.set(on, slope, f);
    }

    pub fn set_band(&mut self, b: usize, s: BandSet) {
        self.eq.set_band(b, s);
    }

    /// Processes one block of `x` (raw input) and mixes it into `acc`.
    /// `inputs(i)` gives raw engine input `i` for key sources.
    pub fn process<'a>(
        &mut self,
        x: &[f32],
        inputs: &dyn Fn(usize) -> Option<&'a [f32]>,
        acc: &mut Accum,
    ) {
        let b = x.len();
        let [t_in, t_pre, t_eq, t_post] = &mut self.tap;
        t_in[..b].copy_from_slice(x);
        apply_gain(&mut t_in[..b], &mut self.trim);
        self.meter_in = self.meter_in.max(peak(&t_in[..b]));
        self.delay.process(&mut t_in[..b]);
        self.hpf.tick_block();
        self.hpf.process(&mut t_in[..b]);

        t_pre[..b].copy_from_slice(&t_in[..b]);
        let key = |k: u8| if k == 0 { None } else { inputs(k as usize - 1) };
        self.gate.process(&mut t_pre[..b], key(self.gate_key));
        if self.dyn_pre_eq {
            self.dynamics.process(&mut t_pre[..b], key(self.dyn_key));
        }
        t_eq[..b].copy_from_slice(&t_pre[..b]);
        self.eq.tick_block();
        self.eq.process(0, &mut t_eq[..b]);
        if !self.dyn_pre_eq {
            self.dynamics.process(&mut t_eq[..b], key(self.dyn_key));
        }
        self.meter_gate = self.meter_gate.max(self.gate.take_gr());
        self.meter_dyn = self.meter_dyn.max(self.dynamics.take_gr());

        // PFL: pre-fader and pre-mute, mono to both sides.
        if self.solo && !self.afl {
            acc.any_solo = true;
            let (sl, sr) = acc.solo.split_at_mut(b);
            for k in 0..b {
                sl[k] += t_eq[k];
                sr[k] += t_eq[k];
            }
        }

        // Mute gain per sample, then POST = PRE * mute * fader.
        let m = &mut self.level.mute;
        if m.is_settled() {
            self.mg[..b].fill(m.current());
        } else {
            self.mg[..b].iter_mut().for_each(|g| *g = m.tick());
        }
        let muted = self.level.mute.is_settled() && self.level.mute.current() == 0.0;
        for k in 0..b {
            t_post[k] = t_eq[k] * self.mg[k];
        }
        apply_gain(&mut t_post[..b], &mut self.level.fader);

        if self.lr_on || (self.solo && self.afl) {
            let (ml, mr) = acc.main.split_at_mut(b);
            if self.solo && self.afl {
                acc.any_solo = true;
                let (sl, sr) = acc.solo.split_at_mut(b);
                // AFL uses the pan gains without advancing them.
                let (gl, gr) = (self.pan_l.current(), self.pan_r.current());
                for k in 0..b {
                    sl[k] += t_post[k] * gl;
                    sr[k] += t_post[k] * gr;
                }
            }
            if self.lr_on {
                mix_into(ml, &t_post[..b], &mut self.pan_l);
                mix_into(mr, &t_post[..b], &mut self.pan_r);
            }
        }
        mix_into(&mut acc.mono, &t_post[..b], &mut self.mono);

        for (bus, g) in self.sends.iter_mut().enumerate() {
            let slot = self.taps[bus].slot();
            let dst = &mut acc.bus[bus * b..(bus + 1) * b];
            if slot == 3 {
                mix_into(dst, &t_post[..b], g);
            } else if !muted {
                let src = match slot {
                    0 => &t_in[..b],
                    1 => &t_pre[..b],
                    _ => &t_eq[..b],
                };
                if g.is_settled() {
                    let k = g.current();
                    if k != 0.0 {
                        for i in 0..b {
                            dst[i] += src[i] * self.mg[i] * k;
                        }
                    }
                } else {
                    for i in 0..b {
                        dst[i] += src[i] * self.mg[i] * g.tick();
                    }
                }
            } else {
                // Keep the smoother in step while muted.
                for _ in 0..b {
                    g.tick();
                }
            }
        }
    }
}

/// Bus, matrix or main strip. `ch` = 1 (mono) or 2 (main LR).
/// FX insert on an output strip (`.../insert`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insert {
    /// FX slot, 0-based.
    pub slot: u8,
    /// Mono strips: FX side used (0 L, 1 R). Stereo strips use both sides.
    pub side: u8,
    /// Before the EQ and dynamics (X32 PRE), else after them (POST, before the fader).
    pub pre: bool,
}

/// Runs `fx` in place on tap `t` (< 3) of `tap`. Tap 3 (POST) is free here and holds the
/// FX output for the moment.
fn insert_at(
    tap: &mut [[Vec<f32>; 4]; 2],
    t: usize,
    stereo: bool,
    ins: Insert,
    fx: &mut FxUnit,
    b: usize,
) {
    if fx.kind() == FxKind::Off {
        return;
    }
    let [a, bb] = tap;
    let (al, ar) = a.split_at_mut(3);
    let (bl, br) = bb.split_at_mut(3);
    let r_in: &[f32] = if stereo { &bl[t][..b] } else { &al[t][..b] };
    fx.process(&al[t][..b], r_in, &mut ar[0][..b], &mut br[0][..b]);
    if stereo {
        al[t][..b].copy_from_slice(&ar[0][..b]);
        bl[t][..b].copy_from_slice(&br[0][..b]);
    } else if ins.side == 1 {
        al[t][..b].copy_from_slice(&br[0][..b]);
    } else {
        al[t][..b].copy_from_slice(&ar[0][..b]);
    }
}

pub struct OutStrip {
    pub ch: usize,
    pub dynamics: Compressor,
    pub dyn_pre_eq: bool,
    pub eq: ParamEq,
    pub level: Level,
    /// Bus: pan to main LR. Main LR: balance.
    pub pan_l: Smoother,
    pub pan_r: Smoother,
    pub lr_on: bool,
    pub mono: Smoother,
    /// Matrix sends (per source channel L/R gain) and taps.
    pub mtx: [[Smoother; 2]; MTX],
    pub mtx_taps: [Tap; MTX],
    pub solo: bool,
    pub afl: bool,
    /// Taps per channel: IN, <-EQ, EQ->, POST.
    tap: [[Vec<f32>; 4]; 2],
    pub meter_dyn: f32,
    pub meter_out: [f32; 2],
    pub insert: Option<Insert>,
}

impl OutStrip {
    pub fn new(ch: usize, fs: u32, block: usize) -> Self {
        let sm = |v| Smoother::new(v, fs, RAMP_MS);
        // Bus pan default: center at -3 dB. Main balance: unity both sides.
        let (l, r) = if ch == 2 {
            (1.0, 1.0)
        } else {
            pan_constant_power(0.0)
        };
        Self {
            ch,
            dynamics: Compressor::new(fs),
            dyn_pre_eq: false,
            eq: ParamEq::new(6, fs, block),
            level: Level::new(fs),
            pan_l: sm(l),
            pan_r: sm(r),
            lr_on: false,
            mono: sm(0.0),
            mtx: [[sm(0.0); 2]; MTX],
            mtx_taps: [Tap::Post; MTX],
            solo: false,
            afl: true,
            tap: std::array::from_fn(|_| std::array::from_fn(|_| vec![0.0; block])),
            meter_dyn: 0.0,
            meter_out: [0.0; 2],
            insert: None,
        }
    }

    /// Processes the summed input(s). After this, `post(c)` holds the strip output.
    /// `fx` is the FX rack (for an insert).
    pub fn process(&mut self, l: &[f32], r: Option<&[f32]>, b: usize, fx: &mut [FxUnit]) {
        let stereo = self.ch == 2;
        {
            let [a, bb] = &mut self.tap;
            a[0][..b].copy_from_slice(&l[..b]);
            if stereo {
                bb[0][..b].copy_from_slice(&r.unwrap_or(l)[..b]);
            }
        }
        for t in 1..3 {
            {
                let [a, bb] = &mut self.tap;
                let (src, dst) = a.split_at_mut(t);
                dst[0][..b].copy_from_slice(&src[t - 1][..b]);
                if stereo {
                    let (src, dst) = bb.split_at_mut(t);
                    dst[0][..b].copy_from_slice(&src[t - 1][..b]);
                }
            }
            // PRE insert: on tap 1, before the dynamics and EQ.
            if let Some(ins) = self.insert.filter(|i| i.pre && t == 1) {
                if let Some(u) = fx.get_mut(ins.slot as usize) {
                    insert_at(&mut self.tap, 1, stereo, ins, u, b);
                }
            }
            let [a, bb] = &mut self.tap;
            match t {
                1 if self.dyn_pre_eq => {
                    if stereo {
                        self.dynamics
                            .process_stereo(&mut a[1][..b], &mut bb[1][..b]);
                    } else {
                        self.dynamics.process(&mut a[1][..b], None);
                    }
                }
                2 => {
                    self.eq.tick_block();
                    self.eq.process(0, &mut a[2][..b]);
                    if stereo {
                        self.eq.process(1, &mut bb[2][..b]);
                    }
                    if !self.dyn_pre_eq {
                        if stereo {
                            self.dynamics
                                .process_stereo(&mut a[2][..b], &mut bb[2][..b]);
                        } else {
                            self.dynamics.process(&mut a[2][..b], None);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(ins) = self.insert.filter(|i| !i.pre) {
            if let Some(u) = fx.get_mut(ins.slot as usize) {
                insert_at(&mut self.tap, 2, stereo, ins, u, b);
            }
        }
        let [a, bb] = &mut self.tap;
        self.meter_dyn = self.meter_dyn.max(self.dynamics.take_gr());
        // POST: mute and fader (shared ramp for both sides), then main balance.
        let (fa, ba) = a.split_at_mut(3);
        let (fb, bbk) = bb.split_at_mut(3);
        let (pa, pb) = (&mut ba[0], &mut bbk[0]);
        for k in 0..b {
            let g = self.level.mute.tick() * self.level.fader.tick();
            pa[k] = fa[2][k] * g;
            if stereo {
                pb[k] = fb[2][k] * g;
            }
        }
        if stereo {
            apply_gain(&mut pa[..b], &mut self.pan_l);
            apply_gain(&mut pb[..b], &mut self.pan_r);
        }
        self.meter_out[0] = self.meter_out[0].max(peak(&pa[..b]));
        if stereo {
            self.meter_out[1] = self.meter_out[1].max(peak(&pb[..b]));
        }
    }

    /// Strip output after `process`. Channel 1 of a mono strip is channel 0.
    pub fn post(&self, c: usize) -> &[f32] {
        &self.tap[if self.ch == 2 { c.min(1) } else { 0 }][3]
    }

    pub fn tap_of(&self, c: usize, t: Tap) -> &[f32] {
        &self.tap[if self.ch == 2 { c.min(1) } else { 0 }][t.slot()]
    }

    /// Mixes the matrix sends into `mtx` (6 buffers of `b`).
    pub fn send_mtx(&mut self, mtx: &mut [f32], b: usize) {
        for m in 0..MTX {
            let t = self.mtx_taps[m];
            let dst = &mut mtx[m * b..(m + 1) * b];
            for c in 0..2 {
                let src = &self.tap[if self.ch == 2 { c } else { 0 }][t.slot()];
                mix_into(dst, &src[..b], &mut self.mtx[m][c]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: usize = 64;

    fn none(_: usize) -> Option<&'static [f32]> {
        None
    }

    #[test]
    fn input_strip_taps_and_mute() {
        let mut s = InputStrip::new(48_000, B);
        let mut acc = Accum::new(B);
        s.sends[0].reset(1.0);
        s.taps[0] = Tap::Pre;
        s.sends[1].reset(1.0);
        s.taps[1] = Tap::Post;
        s.level.fader.reset(0.5);
        let x = vec![1.0; B];
        s.process(&x, &none, &mut acc);
        assert_eq!(acc.bus(0)[B - 1], 1.0);
        assert_eq!(acc.bus(1)[B - 1], 0.5);
        // Mute kills pre-fader sends too (X32).
        s.level.mute.reset(0.0);
        acc.clear();
        s.process(&x, &none, &mut acc);
        assert_eq!(acc.bus(0)[B - 1], 0.0);
        assert_eq!(acc.main[B - 1], 0.0);
    }

    #[test]
    fn afl_and_pfl() {
        let mut s = InputStrip::new(48_000, B);
        let mut acc = Accum::new(B);
        s.level.fader.reset(0.5);
        s.solo = true;
        s.process(&vec![1.0; B], &none, &mut acc);
        assert!(acc.any_solo);
        assert_eq!(acc.solo[B - 1], 1.0);
        s.afl = true;
        acc.clear();
        s.process(&vec![1.0; B], &none, &mut acc);
        assert!((acc.solo[B - 1] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn out_strip_stereo_balance() {
        let mut s = OutStrip::new(2, 48_000, B);
        s.pan_l.reset(0.0);
        let x = vec![0.5; B];
        s.process(&x, Some(&x), B, &mut []);
        assert_eq!(s.post(0)[B - 1], 0.0);
        assert_eq!(s.post(1)[B - 1], 0.5);
        let mut mtx = vec![0.0; MTX * B];
        s.mtx[2][1].reset(1.0);
        s.send_mtx(&mut mtx, B);
        assert_eq!(mtx[3 * B - 1], 0.5);
    }
}
