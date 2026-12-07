//! The audio graph: input strips (split in banks across worker threads), 16 buses, 6 matrices,
//! main LR, mono, solo/monitor, oscillator and the output routing map.
//!
//! All buffers are allocated in `Graph::new`; `process` does not allocate, lock or log.
//!
//! Threads: bank 0 runs on the audio thread. Banks 1.. run on worker threads that wait on an
//! atomic block counter (spin, then short sleeps when the stream stops). The audio thread
//! applies parameters only while the workers are idle, so a strip has one owner at a time.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use audio::{AudioBuf, AudioBufMut, AudioProcess, RtConfig};
use dsp::delay::{OscType, Oscillator};
use dsp::dynamics::{DynSet, GateSet};
use dsp::eq::{BandSet, HpSlope};
use dsp::fx::{FxUnit, Kind as FxKind};
use dsp::gain::pan_constant_power;
use dsp::Smoother;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::io::{IoProfile, Source};
use crate::strip::{
    apply_gain, mix_into, peak, Accum, InputStrip, Insert, KeyFilt, OutStrip, Tap, MTX, RAMP_MS,
};
use crate::{BUSES, FXRTN_BASE, FX_RETURNS, FX_SEND_SLOTS, FX_SLOTS, MAX_INPUTS, MAX_OUTPUTS};

const PARAM_QUEUE: usize = 8192;
const METER_QUEUE: usize = 64;
/// Meter frames per second.
const METER_HZ: u32 = 30;
pub const MATRICES: usize = MTX;

/// A strip address in the engine. Indexes are 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strip {
    Input(u8),
    Bus(u8),
    Mtx(u8),
    MainSt,
    MainM,
}

/// Monitor source when nothing is soloed (`/config/solo/source`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MonSource {
    Off,
    #[default]
    Lr,
    /// LR + mono/center.
    LrC,
    /// Bus pair, 0-based first bus (AUX56 = 4, AUX78 = 6).
    Bus(u8),
}

/// Parameter change, sent from control threads to the audio thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Param {
    /// Trim and polarity, linear (negative = inverted).
    Trim {
        ch: u8,
        gain: f32,
    },
    Delay {
        ch: u8,
        on: bool,
        ms: f32,
    },
    Hpf {
        ch: u8,
        on: bool,
        slope: HpSlope,
        f: f32,
    },
    /// `key`: 0 = self, else engine input index + 1.
    Gate {
        ch: u8,
        set: GateSet,
        key: u8,
        kf: KeyFilt,
    },
    Dyn {
        strip: Strip,
        set: DynSet,
        pre_eq: bool,
        key: u8,
        kf: KeyFilt,
    },
    EqOn {
        strip: Strip,
        on: bool,
    },
    EqBand {
        strip: Strip,
        band: u8,
        set: BandSet,
    },
    /// Linear fader gain (DCA included).
    Fader {
        strip: Strip,
        gain: f32,
    },
    Mute {
        strip: Strip,
        on: bool,
    },
    /// -1 ..= +1. Pan for inputs and buses, balance for main LR.
    Pan {
        strip: Strip,
        pan: f32,
    },
    LrOn {
        strip: Strip,
        on: bool,
    },
    MonoLevel {
        strip: Strip,
        gain: f32,
    },
    /// Input to bus send, linear gain (linked-bus pan folded in by the binder).
    Send {
        ch: u8,
        bus: u8,
        gain: f32,
        tap: Tap,
    },
    /// Bus or main to matrix. `l`/`r` = gains from the source's left/right side.
    MtxSend {
        src: Strip,
        mtx: u8,
        l: f32,
        r: f32,
        tap: Tap,
    },
    Solo {
        strip: Strip,
        on: bool,
        afl: bool,
    },
    /// Monitor (solo output) level, linear, and source when nothing is soloed.
    Monitor {
        gain: f32,
        source: MonSource,
    },
    /// Oscillator. `dest`: X32 index (0-15 bus, 16 L, 17 R, 18 L+R, 19 M/C, 20-25 matrix).
    Osc {
        on: bool,
        kind: OscType,
        f: f32,
        gain: f32,
        dest: u8,
    },
    Route {
        out: u8,
        src: Source,
    },
    /// FX slot engine (0-based slot).
    FxType {
        slot: u8,
        kind: FxKind,
    },
    /// FX raw parameter (0-based index, value 0..1).
    FxPar {
        slot: u8,
        i: u8,
        v: f32,
    },
    /// FX send source per side: 0 insert, 1..16 bus, 17 mono/center (X32 `FX_SOURCE`).
    FxSource {
        slot: u8,
        l: u8,
        r: u8,
    },
    /// FX insert of an output strip (bus, matrix, main). The binder gives a slot to one
    /// strip at most.
    Insert {
        strip: Strip,
        insert: Option<Insert>,
    },
}

/// Peak levels (linear) and gain reduction (dB) since the last frame.
#[derive(Clone, Copy, Debug)]
pub struct MeterFrame {
    /// After trim.
    pub inputs: [f32; MAX_INPUTS],
    pub gate_gr: [f32; MAX_INPUTS],
    pub dyn_gr: [f32; MAX_INPUTS],
    pub outputs: [f32; MAX_OUTPUTS],
    /// Post-fader.
    pub buses: [f32; BUSES],
    pub bus_gr: [f32; BUSES],
    pub mtx: [f32; MATRICES],
    /// Main L, R (post-fader).
    pub main: [f32; 2],
    pub mono: f32,
    pub main_gr: f32,
    /// Monitor (solo) L, R.
    pub solo: [f32; 2],
    /// FX returns 1..8 (after the return strip's input stage).
    pub fxrtn: [f32; FX_RETURNS],
    /// Device input before trim: peak and mean square over the meter period (meter proxy).
    pub raw_peak: [f32; MAX_INPUTS],
    pub raw_ms: [f32; MAX_INPUTS],
}

impl Default for MeterFrame {
    fn default() -> Self {
        Self {
            inputs: [0.0; MAX_INPUTS],
            gate_gr: [0.0; MAX_INPUTS],
            dyn_gr: [0.0; MAX_INPUTS],
            outputs: [0.0; MAX_OUTPUTS],
            buses: [0.0; BUSES],
            bus_gr: [0.0; BUSES],
            mtx: [0.0; MATRICES],
            main: [0.0; 2],
            mono: 0.0,
            main_gr: 0.0,
            solo: [0.0; 2],
            fxrtn: [0.0; FX_RETURNS],
            raw_peak: [0.0; MAX_INPUTS],
            raw_ms: [0.0; MAX_INPUTS],
        }
    }
}

/// Control side of the engine: push parameters, pop meters.
pub struct Control {
    pub params: Producer<Param>,
    pub meters: Consumer<MeterFrame>,
    pub media: MediaTap,
}

/// Raw input and main L/R audio for the remote monitor streams. Off until `on` is set.
/// Each block is `channels` planar runs of `block` samples: inputs 1..N, then main L, R.
pub struct MediaTap {
    pub audio: Consumer<f32>,
    pub on: Arc<AtomicBool>,
    /// Blocks not written because the reader was behind.
    pub drops: Arc<AtomicU64>,
    pub channels: usize,
    pub block: usize,
    pub rate: u32,
}

/// Tap ring size in seconds.
const MEDIA_RING_S: f32 = 0.25;

/// Worker threads for the input strips (`[audio.workers]`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workers {
    /// Extra threads (0 = everything on the audio thread).
    pub threads: usize,
    /// Cores to pin the workers to, in order.
    pub cores: Vec<usize>,
    /// SCHED_FIFO priority of the workers (0 = normal).
    pub priority: i32,
}

struct Bank {
    first: usize,
    strips: Vec<InputStrip>,
    acc: Accum,
    zeros: Vec<f32>,
}

impl Bank {
    fn run(&mut self, input: &AudioBuf<'_>) {
        self.acc.clear();
        let n = input.channels();
        let inputs = |i: usize| (i < n).then(|| input.channel(i));
        for (j, s) in self.strips.iter_mut().enumerate() {
            let ch = self.first + j;
            let x = if ch < n {
                input.channel(ch)
            } else {
                &self.zeros[..]
            };
            s.process(x, &inputs, &mut self.acc);
        }
    }
}

#[derive(Clone, Copy)]
struct Job {
    ptr: *const f32,
    len: usize,
    channels: usize,
    frames: usize,
}

struct Shared {
    banks: Vec<UnsafeCell<Bank>>,
    job: UnsafeCell<Job>,
    gen: AtomicU64,
    done: Vec<AtomicU64>,
    stop: AtomicBool,
}

// SAFETY: each bank is used by one thread at a time. Bank k > 0 is written only by worker k
// between `gen` (Release by the audio thread) and `done[k]` (Release by the worker); the audio
// thread touches it only when `done[k] == gen`. `job` is written before `gen` is bumped.
unsafe impl Sync for Shared {}
unsafe impl Send for Shared {}

impl Shared {
    /// SAFETY: caller owns bank `k` (see above).
    #[allow(clippy::mut_from_ref)]
    unsafe fn bank(&self, k: usize) -> &mut Bank {
        &mut *self.banks[k].get()
    }
}

fn worker(sh: Arc<Shared>, k: usize, rt: RtConfig) {
    for w in audio::rt::setup_audio_thread(&rt) {
        log::warn!("dsp worker {k}: {w}");
    }
    // Start from 0, not the current value: the first block may come before this thread runs.
    let mut last = 0;
    let mut idle = Instant::now();
    loop {
        let g = sh.gen.load(Ordering::Acquire);
        if g != last {
            last = g;
            // SAFETY: job written before gen (Release/Acquire); bank k owned until done[k].
            unsafe {
                let j = *sh.job.get();
                let x = std::slice::from_raw_parts(j.ptr, j.len);
                sh.bank(k).run(&AudioBuf::new(x, j.channels, j.frames));
            }
            sh.done[k].store(g, Ordering::Release);
            idle = Instant::now();
            continue;
        }
        if sh.stop.load(Ordering::Relaxed) {
            return;
        }
        if idle.elapsed() > Duration::from_millis(20) {
            std::thread::sleep(Duration::from_micros(250));
        } else {
            std::hint::spin_loop();
        }
    }
}

pub struct Graph {
    profile: IoProfile,
    fs: u32,
    block: usize,
    sh: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    /// Engine input index -> (bank, index in bank).
    map: Vec<(u8, u8)>,
    acc: Accum,
    bus: Vec<OutStrip>,
    mtx: Vec<OutStrip>,
    main_st: OutStrip,
    main_m: OutStrip,
    mtx_sum: Vec<f32>,
    monitor: Smoother,
    mon_src: MonSource,
    mon: Vec<f32>,
    osc: Oscillator,
    osc_on: bool,
    osc_gain: Smoother,
    osc_dest: u8,
    osc_buf: Vec<f32>,
    routing: Vec<Source>,
    params: Consumer<Param>,
    meters: Producer<MeterFrame>,
    meter: MeterFrame,
    meter_blocks: u32,
    meter_count: u32,
    raw_ss: [f32; MAX_INPUTS],
    /// FX return strips (engine inputs FXRTN_BASE..).
    fxrtn: Vec<InputStrip>,
    fx: Vec<FxUnit>,
    fx_src: [(u8, u8); FX_SLOTS],
    /// FX outputs of the last block, slot-major: (slot * 2 + side) * block. The returns use
    /// them one block later (sends come from the bus outputs of the same block).
    fx_out: Vec<f32>,
    fx_zero: Vec<f32>,
    media: Producer<f32>,
    media_on: Arc<AtomicBool>,
    media_drops: Arc<AtomicU64>,
    /// Blocks where a worker was late (more than 4 block periods).
    pub late: u64,
}

impl Drop for Graph {
    fn drop(&mut self) {
        self.sh.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Graph {
    pub fn new(profile: IoProfile, sample_rate: u32, block: usize) -> (Self, Control) {
        Self::with_workers(profile, sample_rate, block, &Workers::default())
    }

    pub fn with_workers(profile: IoProfile, fs: u32, block: usize, w: &Workers) -> (Self, Control) {
        let (ptx, prx) = RingBuffer::new(PARAM_QUEUE);
        let (mtx_tx, mtx_rx) = RingBuffer::new(METER_QUEUE);
        let n = profile.inputs();
        let media_ch = n + 2;
        let media_blocks = ((fs as f32 * MEDIA_RING_S) as usize / block).max(4);
        let (media_tx, media_rx) = RingBuffer::new(media_blocks * media_ch * block);
        let media_on = Arc::new(AtomicBool::new(false));
        let media_drops = Arc::new(AtomicU64::new(0));
        let nb = (w.threads + 1).min(n);
        let mut banks = Vec::with_capacity(nb);
        let mut map = Vec::with_capacity(n);
        let mut first = 0;
        for k in 0..nb {
            let cnt = n / nb + usize::from(k < n % nb);
            for j in 0..cnt {
                map.push((k as u8, j as u8));
            }
            banks.push(UnsafeCell::new(Bank {
                first,
                strips: (0..cnt).map(|_| InputStrip::new(fs, block)).collect(),
                acc: Accum::new(block),
                zeros: vec![0.0; block],
            }));
            first += cnt;
        }
        let sh = Arc::new(Shared {
            banks,
            job: UnsafeCell::new(Job {
                ptr: std::ptr::null(),
                len: 0,
                channels: 0,
                frames: 0,
            }),
            gen: AtomicU64::new(0),
            done: (0..nb).map(|_| AtomicU64::new(0)).collect(),
            stop: AtomicBool::new(false),
        });
        let threads = (1..nb)
            .map(|k| {
                let s = sh.clone();
                let rt = RtConfig {
                    priority: w.priority,
                    core: w.cores.get(k - 1).copied(),
                };
                std::thread::Builder::new()
                    .name(format!("x32rm-dsp{k}"))
                    .spawn(move || worker(s, k, rt))
                    .expect("spawn dsp worker")
            })
            .collect();
        let sm = |v| Smoother::new(v, fs, RAMP_MS);
        let mut bus: Vec<OutStrip> = (0..BUSES).map(|_| OutStrip::new(1, fs, block)).collect();
        for b in &mut bus {
            b.lr_on = false;
        }
        let g = Self {
            profile,
            fs,
            block,
            sh,
            threads,
            map,
            acc: Accum::new(block),
            bus,
            mtx: (0..MATRICES).map(|_| OutStrip::new(1, fs, block)).collect(),
            main_st: OutStrip::new(2, fs, block),
            main_m: OutStrip::new(1, fs, block),
            mtx_sum: vec![0.0; MATRICES * block],
            monitor: sm(1.0),
            mon_src: MonSource::Lr,
            mon: vec![0.0; 2 * block],
            osc: Oscillator::new(fs),
            osc_on: false,
            osc_gain: sm(0.0),
            osc_dest: 18,
            osc_buf: vec![0.0; block],
            routing: profile.default_routing(),
            params: prx,
            meters: mtx_tx,
            meter: MeterFrame::default(),
            meter_blocks: (fs / (METER_HZ * block as u32)).max(1),
            meter_count: 0,
            raw_ss: [0.0; MAX_INPUTS],
            fxrtn: (0..FX_RETURNS)
                .map(|_| InputStrip::new(fs, block))
                .collect(),
            fx: (0..FX_SLOTS).map(|_| FxUnit::new(fs)).collect(),
            fx_src: [(0, 0); FX_SLOTS],
            fx_out: vec![0.0; FX_SLOTS * 2 * block],
            fx_zero: vec![0.0; block],
            media: media_tx,
            media_on: media_on.clone(),
            media_drops: media_drops.clone(),
            late: 0,
        };
        (
            g,
            Control {
                params: ptx,
                meters: mtx_rx,
                media: MediaTap {
                    audio: media_rx,
                    on: media_on,
                    drops: media_drops,
                    channels: media_ch,
                    block,
                    rate: fs,
                },
            },
        )
    }

    pub fn profile(&self) -> IoProfile {
        self.profile
    }

    pub fn sample_rate(&self) -> u32 {
        self.fs
    }

    pub fn workers(&self) -> usize {
        self.threads.len()
    }

    /// Input strip `i`. Only while the workers are idle (between blocks).
    fn input(&mut self, i: usize) -> Option<&mut InputStrip> {
        if i >= FXRTN_BASE {
            return self.fxrtn.get_mut(i - FXRTN_BASE);
        }
        let (k, j) = *self.map.get(i)?;
        // SAFETY: called from `process` before the block starts, or with no block running:
        // every worker has finished (done == gen), so the audio thread owns all banks.
        Some(unsafe { &mut self.sh.bank(k as usize).strips[j as usize] })
    }

    fn out(&mut self, s: Strip) -> Option<&mut OutStrip> {
        match s {
            Strip::Bus(i) => self.bus.get_mut(i as usize),
            Strip::Mtx(i) => self.mtx.get_mut(i as usize),
            Strip::MainSt => Some(&mut self.main_st),
            Strip::MainM => Some(&mut self.main_m),
            Strip::Input(_) => None,
        }
    }

    fn apply(&mut self, p: Param) {
        let fs = self.fs;
        match p {
            Param::Trim { ch, gain } => {
                if let Some(s) = self.input(ch as usize) {
                    s.trim.set_target(gain)
                }
            }
            Param::Delay { ch, on, ms } => {
                if let Some(s) = self.input(ch as usize) {
                    s.delay.set(on, ms, fs)
                }
            }
            Param::Hpf { ch, on, slope, f } => {
                if let Some(s) = self.input(ch as usize) {
                    s.set_hpf(on, slope, f)
                }
            }
            Param::Gate { ch, set, key, kf } => {
                if let Some(s) = self.input(ch as usize) {
                    s.set_gate(set, key, kf)
                }
            }
            Param::Dyn {
                strip: Strip::Input(ch),
                set,
                pre_eq,
                key,
                kf,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.set_dyn(set, pre_eq, key, kf)
                }
            }
            Param::Dyn {
                strip,
                set,
                pre_eq,
                kf,
                ..
            } => {
                if let Some(s) = self.out(strip) {
                    s.dynamics.set(set);
                    s.dyn_pre_eq = pre_eq;
                    s.dynamics.set_key_filter(kf.on, kf.kind as i32, kf.f);
                }
            }
            Param::EqOn {
                strip: Strip::Input(ch),
                on,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.eq.set_on(on)
                }
            }
            Param::EqOn { strip, on } => {
                if let Some(s) = self.out(strip) {
                    s.eq.set_on(on)
                }
            }
            Param::EqBand {
                strip: Strip::Input(ch),
                band,
                set,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.set_band(band as usize, set)
                }
            }
            Param::EqBand { strip, band, set } => {
                if let Some(s) = self.out(strip) {
                    s.eq.set_band(band as usize, set)
                }
            }
            Param::Fader {
                strip: Strip::Input(ch),
                gain,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.level.fader.set_target(gain)
                }
            }
            Param::Fader { strip, gain } => {
                if let Some(s) = self.out(strip) {
                    s.level.fader.set_target(gain)
                }
            }
            Param::Mute {
                strip: Strip::Input(ch),
                on,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.level.mute.set_target(if on { 0.0 } else { 1.0 })
                }
            }
            Param::Mute { strip, on } => {
                if let Some(s) = self.out(strip) {
                    s.level.mute.set_target(if on { 0.0 } else { 1.0 })
                }
            }
            Param::Pan { strip, pan } => {
                let (l, r) = if strip == Strip::MainSt {
                    // Balance: unity at center, the other side fades out.
                    ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
                } else {
                    pan_constant_power(pan)
                };
                let sm = match strip {
                    Strip::Input(ch) => self
                        .input(ch as usize)
                        .map(|s| (&mut s.pan_l, &mut s.pan_r)),
                    _ => self.out(strip).map(|s| (&mut s.pan_l, &mut s.pan_r)),
                };
                if let Some((a, b)) = sm {
                    a.set_target(l);
                    b.set_target(r);
                }
            }
            Param::LrOn {
                strip: Strip::Input(ch),
                on,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.lr_on = on
                }
            }
            Param::LrOn { strip, on } => {
                if let Some(s) = self.out(strip) {
                    s.lr_on = on
                }
            }
            Param::MonoLevel {
                strip: Strip::Input(ch),
                gain,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.mono.set_target(gain)
                }
            }
            Param::MonoLevel { strip, gain } => {
                if let Some(s) = self.out(strip) {
                    s.mono.set_target(gain)
                }
            }
            Param::Send { ch, bus, gain, tap } if (bus as usize) < BUSES => {
                if let Some(s) = self.input(ch as usize) {
                    s.sends[bus as usize].set_target(gain);
                    s.taps[bus as usize] = tap;
                }
            }
            Param::MtxSend {
                src,
                mtx,
                l,
                r,
                tap,
            } if (mtx as usize) < MATRICES => {
                if let Some(s) = self.out(src) {
                    s.mtx[mtx as usize][0].set_target(l);
                    s.mtx[mtx as usize][1].set_target(r);
                    s.mtx_taps[mtx as usize] = tap;
                }
            }
            Param::Solo {
                strip: Strip::Input(ch),
                on,
                afl,
            } => {
                if let Some(s) = self.input(ch as usize) {
                    s.solo = on;
                    s.afl = afl;
                }
            }
            Param::Solo { strip, on, afl } => {
                if let Some(s) = self.out(strip) {
                    s.solo = on;
                    s.afl = afl;
                }
            }
            Param::Monitor { gain, source } => {
                self.monitor.set_target(gain);
                self.mon_src = source;
            }
            Param::Osc {
                on,
                kind,
                f,
                gain,
                dest,
            } => {
                self.osc_on = on;
                self.osc.kind = kind;
                self.osc.set_freq(f);
                self.osc_gain.set_target(if on { gain } else { 0.0 });
                self.osc_dest = dest;
            }
            Param::Route { out, src } if (out as usize) < self.routing.len() => {
                self.routing[out as usize] = src
            }
            Param::FxType { slot, kind } => {
                if let Some(u) = self.fx.get_mut(slot as usize) {
                    u.set_kind(kind);
                }
            }
            Param::FxPar { slot, i, v } => {
                if let Some(u) = self.fx.get_mut(slot as usize) {
                    u.set_par(i as usize, v);
                }
            }
            Param::FxSource { slot, l, r } if (slot as usize) < FX_SEND_SLOTS => {
                self.fx_src[slot as usize] = (l, r);
            }
            Param::Insert { strip, insert } => {
                if let Some(s) = self.out(strip) {
                    s.insert = insert;
                }
            }
            _ => {}
        }
    }

    fn run_banks(&mut self, input: &AudioBuf<'_>) {
        let nb = self.sh.banks.len();
        if nb > 1 {
            // SAFETY: all workers are idle (previous block waited for them).
            unsafe {
                *self.sh.job.get() = Job {
                    ptr: input.as_slice().as_ptr(),
                    len: input.as_slice().len(),
                    channels: input.channels(),
                    frames: input.frames(),
                };
            }
            let g = self.sh.gen.fetch_add(1, Ordering::Release) + 1;
            // SAFETY: bank 0 is never touched by a worker.
            unsafe { self.sh.bank(0).run(input) };
            let t0 = Instant::now();
            let limit =
                Duration::from_nanos(4 * self.block as u64 * 1_000_000_000 / self.fs as u64);
            let mut late = false;
            for d in &self.sh.done[1..] {
                while d.load(Ordering::Acquire) != g {
                    if !late && t0.elapsed() > limit {
                        late = true;
                    }
                    std::hint::spin_loop();
                }
            }
            if late {
                self.late += 1;
            }
        } else {
            // SAFETY: no workers.
            unsafe { self.sh.bank(0).run(input) };
        }
        self.acc.clear();
        for k in 0..nb {
            // SAFETY: every worker is done with its bank.
            let b = unsafe { &*self.sh.banks[k].get() };
            self.acc.add(&b.acc);
        }
    }

    fn osc_into(&mut self) {
        if !self.osc_on && self.osc_gain.is_settled() && self.osc_gain.current() == 0.0 {
            return;
        }
        let b = self.block;
        self.osc.fill(&mut self.osc_buf, 1.0);
        apply_gain(&mut self.osc_buf, &mut self.osc_gain);
        let src = &self.osc_buf;
        let add = |dst: &mut [f32]| dst.iter_mut().zip(src).for_each(|(d, s)| *d += s);
        let d = self.osc_dest as usize;
        match d {
            0..=15 => add(&mut self.acc.bus[d * b..(d + 1) * b]),
            16 => add(&mut self.acc.main[..b]),
            17 => add(&mut self.acc.main[b..]),
            18 => {
                add(&mut self.acc.main[..b]);
                add(&mut self.acc.main[b..]);
            }
            19 => add(&mut self.acc.mono),
            20..=25 => add(&mut self.mtx_sum[(d - 20) * b..(d - 19) * b]),
            _ => {}
        }
    }
}

impl AudioProcess for Graph {
    fn process(&mut self, input: AudioBuf<'_>, mut output: AudioBufMut<'_>) {
        while let Ok(p) = self.params.pop() {
            self.apply(p);
        }
        let b = self.block;
        debug_assert_eq!(input.frames(), b);
        for i in 0..input.channels().min(MAX_INPUTS) {
            let x = input.channel(i);
            let mut ss = 0.0f32;
            for &v in x {
                ss += v * v;
            }
            self.raw_ss[i] += ss;
            self.meter.raw_peak[i] = self.meter.raw_peak[i].max(peak(x));
        }
        self.run_banks(&input);
        // FX returns: last block's FX outputs into the return strips.
        for (j, s) in self.fxrtn.iter_mut().enumerate() {
            s.process(&self.fx_out[j * b..(j + 1) * b], &|_| None, &mut self.acc);
            let m = &mut self.meter.fxrtn[j];
            *m = m.max(std::mem::take(&mut s.meter_in));
        }
        self.mtx_sum.fill(0.0);
        self.osc_into();

        // Input strip meters.
        for i in 0..self.map.len().min(MAX_INPUTS) {
            let (k, j) = self.map[i];
            // SAFETY: workers are idle.
            let s = unsafe { &mut self.sh.bank(k as usize).strips[j as usize] };
            let m = &mut self.meter;
            m.inputs[i] = m.inputs[i].max(std::mem::take(&mut s.meter_in));
            m.gate_gr[i] = m.gate_gr[i].max(std::mem::take(&mut s.meter_gate));
            m.dyn_gr[i] = m.dyn_gr[i].max(std::mem::take(&mut s.meter_dyn));
        }

        // Buses -> main LR, mono, matrices, solo.
        let acc = &mut self.acc;
        for (i, bs) in self.bus.iter_mut().enumerate() {
            bs.process(&acc.bus[i * b..(i + 1) * b], None, b, &mut self.fx);
            let post = &bs.tap_of(0, Tap::Post)[..b];
            let (ml, mr) = acc.main.split_at_mut(b);
            // `post` borrows `bs`: the smoothers are copied, stepped, written back.
            let (mut pl, mut pr, mut mo) = (bs.pan_l, bs.pan_r, bs.mono);
            if bs.lr_on {
                mix_into(ml, post, &mut pl);
                mix_into(mr, post, &mut pr);
            }
            mix_into(&mut acc.mono, post, &mut mo);
            (bs.pan_l, bs.pan_r, bs.mono) = (pl, pr, mo);
            if bs.solo {
                acc.any_solo = true;
                let src = &bs.tap_of(0, if bs.afl { Tap::Post } else { Tap::PostEq })[..b];
                let (sl, sr) = acc.solo.split_at_mut(b);
                for k in 0..b {
                    sl[k] += src[k];
                    sr[k] += src[k];
                }
            }
            bs.send_mtx(&mut self.mtx_sum, b);
            self.meter.buses[i] = self.meter.buses[i].max(bs.meter_out[0]);
            self.meter.bus_gr[i] = self.meter.bus_gr[i].max(bs.meter_dyn);
            bs.meter_out = [0.0; 2];
            bs.meter_dyn = 0.0;
        }

        // Main LR and mono.
        let (ml, mr) = acc.main.split_at(b);
        self.main_st.process(ml, Some(mr), b, &mut self.fx);
        self.main_st.send_mtx(&mut self.mtx_sum, b);
        self.main_m.process(&acc.mono, None, b, &mut self.fx);
        self.main_m.send_mtx(&mut self.mtx_sum, b);
        for (s, stereo) in [(&self.main_st, true), (&self.main_m, false)] {
            if s.solo {
                acc.any_solo = true;
                let t = if s.afl { Tap::Post } else { Tap::PostEq };
                let (sl, sr) = acc.solo.split_at_mut(b);
                let (l, r) = (
                    &s.tap_of(0, t)[..b],
                    &s.tap_of(if stereo { 1 } else { 0 }, t)[..b],
                );
                for k in 0..b {
                    sl[k] += l[k];
                    sr[k] += r[k];
                }
            }
        }
        self.meter.main[0] = self.meter.main[0].max(self.main_st.meter_out[0]);
        self.meter.main[1] = self.meter.main[1].max(self.main_st.meter_out[1]);
        self.meter.mono = self.meter.mono.max(self.main_m.meter_out[0]);
        self.meter.main_gr = self.meter.main_gr.max(self.main_st.meter_dyn);
        self.main_st.meter_out = [0.0; 2];
        self.main_m.meter_out = [0.0; 2];
        self.main_st.meter_dyn = 0.0;
        self.main_m.meter_dyn = 0.0;

        // Matrices.
        for (i, m) in self.mtx.iter_mut().enumerate() {
            m.process(&self.mtx_sum[i * b..(i + 1) * b], None, b, &mut self.fx);
            if m.solo {
                acc.any_solo = true;
                let src = &m.tap_of(0, if m.afl { Tap::Post } else { Tap::PostEq })[..b];
                let (sl, sr) = acc.solo.split_at_mut(b);
                for k in 0..b {
                    sl[k] += src[k];
                    sr[k] += src[k];
                }
            }
            self.meter.mtx[i] = self.meter.mtx[i].max(m.meter_out[0]);
            m.meter_out = [0.0; 2];
            m.meter_dyn = 0.0;
        }

        // Monitor: soloed signals, else the monitor source (X32 behaviour).
        let (ol, or) = self.mon.split_at_mut(b);
        if acc.any_solo {
            ol.copy_from_slice(&acc.solo[..b]);
            or.copy_from_slice(&acc.solo[b..]);
        } else {
            match self.mon_src {
                MonSource::Off => {
                    ol.fill(0.0);
                    or.fill(0.0);
                }
                MonSource::Lr | MonSource::LrC => {
                    ol.copy_from_slice(&self.main_st.post(0)[..b]);
                    or.copy_from_slice(&self.main_st.post(1)[..b]);
                    if self.mon_src == MonSource::LrC {
                        let m = &self.main_m.post(0)[..b];
                        for k in 0..b {
                            ol[k] += m[k];
                            or[k] += m[k];
                        }
                    }
                }
                MonSource::Bus(i) => {
                    let i = (i as usize).min(BUSES - 2);
                    ol.copy_from_slice(&self.bus[i].post(0)[..b]);
                    or.copy_from_slice(&self.bus[i + 1].post(0)[..b]);
                }
            }
        }
        if !(self.monitor.is_settled() && self.monitor.current() == 1.0) {
            for k in 0..b {
                let g = self.monitor.tick();
                ol[k] *= g;
                or[k] *= g;
            }
        }
        self.meter.solo[0] = self.meter.solo[0].max(peak(ol));
        self.meter.solo[1] = self.meter.solo[1].max(peak(or));

        for o in 0..output.channels() {
            let src = self.routing.get(o).copied().unwrap_or(Source::Off);
            let s: Option<&[f32]> = match src {
                Source::Off => None,
                Source::Input(i) if i >= 1 && (i as usize) <= input.channels() => {
                    Some(input.channel(i as usize - 1))
                }
                Source::Bus(i) if i >= 1 && (i as usize) <= BUSES => {
                    Some(self.bus[i as usize - 1].post(0))
                }
                Source::Mtx(i) if i >= 1 && (i as usize) <= MATRICES => {
                    Some(self.mtx[i as usize - 1].post(0))
                }
                Source::MainL => Some(self.main_st.post(0)),
                Source::MainR => Some(self.main_st.post(1)),
                Source::Mono => Some(self.main_m.post(0)),
                Source::SoloL => Some(&self.mon[..b]),
                Source::SoloR => Some(&self.mon[b..]),
                _ => None,
            };
            let pk = match s {
                Some(s) => {
                    output.channel_mut(o).copy_from_slice(&s[..b]);
                    peak(&s[..b])
                }
                None => {
                    output.channel_mut(o).fill(0.0);
                    0.0
                }
            };
            if o < MAX_OUTPUTS {
                self.meter.outputs[o] = self.meter.outputs[o].max(pk);
            }
        }

        self.run_fx();
        self.media_out(&input);

        self.meter_count += 1;
        if self.meter_count >= self.meter_blocks {
            let n = (self.meter_count as usize * b) as f32;
            for (ms, ss) in self.meter.raw_ms.iter_mut().zip(self.raw_ss.iter_mut()) {
                *ms = std::mem::take(ss) / n;
            }
            self.meter_count = 0;
            // A full queue drops the frame; the reader is behind.
            let _ = self.meters.push(self.meter);
            self.meter = MeterFrame::default();
        }
    }
}

impl Graph {
    /// FX slots in send mode: sources are bus (or mono) outputs of this block. A slot with
    /// an insert source (`INS`, and slots 5..8) runs inside its strip instead; its returns
    /// are silent.
    fn run_fx(&mut self) {
        let b = self.block;
        for s in 0..FX_SLOTS {
            let (out_l, out_r) = self.fx_out[s * 2 * b..(s + 1) * 2 * b].split_at_mut(b);
            let (cl, cr) = self.fx_src[s];
            let unit = &mut self.fx[s];
            if s >= FX_SEND_SLOTS || cl == 0 || cr == 0 || unit.kind() == FxKind::Off {
                out_l.fill(0.0);
                out_r.fill(0.0);
                continue;
            }
            let src = |c: u8| -> &[f32] {
                match c {
                    1..=16 => &self.bus[c as usize - 1].post(0)[..b],
                    17 => &self.main_m.post(0)[..b],
                    _ => &self.fx_zero[..b],
                }
            };
            unit.process(src(cl), src(cr), out_l, out_r);
        }
    }

    /// Writes this block to the media tap (whole blocks only; a full ring drops the block).
    fn media_out(&mut self, input: &AudioBuf<'_>) {
        if !self.media_on.load(Ordering::Relaxed) {
            return;
        }
        let b = self.block;
        let n_in = self.profile.inputs();
        let total = (n_in + 2) * b;
        let Ok(chunk) = self.media.write_chunk_uninit(total) else {
            self.media_drops.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let ins = (0..n_in).flat_map(|i| {
            let s: &[f32] = if i < input.channels() {
                input.channel(i)
            } else {
                &[]
            };
            s.iter()
                .copied()
                .chain(std::iter::repeat_n(0.0, b - s.len()))
        });
        let main = self.main_st.post(0)[..b]
            .iter()
            .chain(self.main_st.post(1)[..b].iter())
            .copied();
        chunk.fill_from_iter(ins.chain(main));
    }
}

#[cfg(test)]
mod tests;
