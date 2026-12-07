use super::*;

const FS: u32 = 48_000;
const B: usize = 64;

/// Runs `n` samples of `input` (mono to both sides) through the unit.
fn run(u: &mut FxUnit, input: impl Fn(usize) -> f32, n: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut ol, mut or) = (vec![0.0; n], vec![0.0; n]);
    let mut x = [0.0f32; B];
    for k in (0..n).step_by(B) {
        let m = B.min(n - k);
        for (j, v) in x[..m].iter_mut().enumerate() {
            *v = input(k + j);
        }
        let (l, r) = (ol[k..k + m].as_mut_ptr(), or[k..k + m].as_mut_ptr());
        // SAFETY: l and r are disjoint slices of different vectors.
        let (l, r) = unsafe {
            (
                std::slice::from_raw_parts_mut(l, m),
                std::slice::from_raw_parts_mut(r, m),
            )
        };
        u.process(&x[..m], &x[..m], l, r);
    }
    (ol, or)
}

fn unit(k: Kind, pars: &[(usize, f32)]) -> FxUnit {
    let mut u = FxUnit::new(FS);
    u.set_kind(k);
    for &(i, v) in pars {
        u.set_par(i, v);
    }
    // Start from the final settings (no delay-time glide).
    u.set_kind(Kind::Off);
    u.set_kind(k);
    u
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

/// Raw value of a log range.
fn raw_log(v: f32, lo: f32, hi: f32) -> f32 {
    (v / lo).ln() / (hi / lo).ln()
}

#[test]
fn x32_names_map_to_engines() {
    assert_eq!(Kind::from_x32("HALL"), Kind::Reverb(reverb::RevStyle::Hall));
    assert_eq!(Kind::from_x32("DLY"), Kind::Delay);
    assert_eq!(Kind::from_x32("GEQ2"), Kind::Geq { dual: true });
    assert_eq!(Kind::from_x32("PIT"), Kind::Off);
}

#[test]
fn reverb_decay_time_follows_the_parameter() {
    for t60 in [1.0f32, 2.5] {
        let mut u = unit(
            Kind::Reverb(reverb::RevStyle::Hall),
            &[
                (0, 0.0),
                (1, raw_log(t60, 0.2, 5.0)),
                (3, 1.0),
                (6, 0.0),
                (7, 1.0),
                (8, raw_log(1.0, 0.5, 2.0)),
            ],
        );
        let n = (FS as f32 * (t60 * 1.5)) as usize;
        let (l, r) = run(&mut u, |k| if k == 0 { 1.0 } else { 0.0 }, n);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        // Energy decay: windows of 50 ms, from the -5 dB to the -25 dB point (T20 x 3).
        let w = FS as usize / 20;
        let e: Vec<f32> = l
            .chunks(w)
            .zip(r.chunks(w))
            .map(|(a, b)| energy(a) + energy(b))
            .collect();
        let peak = e.iter().cloned().fold(0.0, f32::max);
        let at = |d: f32| {
            e.iter()
                .rposition(|&v| v > peak * 10f32.powf(d / 10.0))
                .unwrap()
        };
        let t20 = (at(-25.0) - at(-5.0)) as f32 * 0.05;
        let est = 3.0 * t20;
        assert!(
            (est - t60).abs() < 0.35 * t60,
            "t60 {t60}: measured {est:.2} s"
        );
    }
}

#[test]
fn reverb_is_stereo_and_stops() {
    let mut u = unit(Kind::Reverb(reverb::RevStyle::Plate), &[(1, 0.2), (9, 0.0)]);
    let noise = |k: usize| {
        let x = (k as u32).wrapping_mul(2_654_435_761) >> 8;
        (x as f32 / (1u32 << 24) as f32) - 0.5
    };
    let (l, r) = run(&mut u, noise, FS as usize);
    let (el, er) = (energy(&l), energy(&r));
    let c: f32 = l.iter().zip(&r).map(|(a, b)| a * b).sum::<f32>() / (el * er).sqrt();
    assert!(c.abs() < 0.5, "L/R correlation {c}");
    // 10 s of silence: the tail ends.
    let (l, _) = run(&mut u, |_| 0.0, 10 * FS as usize);
    assert!(l[l.len() - 1000..].iter().all(|v| v.abs() < 1e-5));
}

#[test]
fn delay_repeats_at_the_set_time() {
    let ms = 250.0;
    let mut u = unit(
        Kind::Delay,
        &[
            (0, 1.0),
            (1, raw_log(ms, 1.0, 3000.0)),
            (2, 0.0),
            (3, 0.5),
            (4, 0.5),
            (5, 0.5),
            (6, 0.0),
            (7, 1.0),
            (8, 0.0),
            (9, 0.5),
            (10, 0.5),
            (11, 1.0),
        ],
    );
    let (l, r) = run(&mut u, |k| if k == 0 { 1.0 } else { 0.0 }, FS as usize);
    let d = (ms / 1000.0 * FS as f32) as usize;
    let first = l.iter().position(|v| v.abs() > 0.1).unwrap();
    assert!(
        (first as i64 - d as i64).abs() <= 2,
        "first repeat at {first}, want {d}"
    );
    assert!(r[first].abs() > 0.1);
    // Second repeat about 6 dB lower (feedback 49 %).
    let second = &l[first + d - 3..first + d + 3];
    let p = second.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    assert!(p > 0.3 && p < 0.7, "second repeat {p}");
}

#[test]
fn delay_mix_zero_is_dry() {
    let mut u = unit(Kind::Delay, &[(0, 0.0)]);
    let (l, _) = run(&mut u, |k| ((k as f32) * 0.01).sin(), 4096);
    for (k, v) in l.iter().enumerate() {
        assert!((v - (k as f32 * 0.01).sin()).abs() < 1e-6);
    }
}

#[test]
fn chorus_and_flanger_are_bounded() {
    for k in [Kind::Chorus, Kind::Flanger] {
        let mut u = unit(k, &[(1, 1.0), (2, 1.0), (5, 0.5), (11, 1.0)]);
        let (l, r) = run(&mut u, |k| ((k as f32) * 0.05).sin(), FS as usize * 2);
        let p = l.iter().chain(&r).fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(p.is_finite() && p < 4.0, "{k:?} peak {p}");
        assert!(energy(&l) > 0.1);
    }
}

#[test]
fn chorus_modulates() {
    let mut u = unit(Kind::Chorus, &[(0, 1.0), (1, 1.0), (2, 1.0), (5, 1.0)]);
    let f = 1000.0;
    let (l, _) = run(
        &mut u,
        |k| (std::f32::consts::TAU * f * k as f32 / FS as f32).sin(),
        FS as usize,
    );
    // A moving delay changes the zero-crossing spacing (pitch shift) over time.
    let zc: Vec<usize> = (FS as usize / 4..l.len() - 1)
        .filter(|&k| l[k] <= 0.0 && l[k + 1] > 0.0)
        .collect();
    let gaps: Vec<i64> = zc.windows(2).map(|w| (w[1] - w[0]) as i64).collect();
    let (mn, mx) = (gaps.iter().min().unwrap(), gaps.iter().max().unwrap());
    assert!(mx - mn >= 1, "period stays {mn}..{mx}");
}

#[test]
fn geq_band_gain_at_center() {
    // Band 18 (1 kHz) +12 dB: raw 0.9.
    let mut u = unit(Kind::Geq { dual: false }, &[(17, 0.9)]);
    let f = 1000.0;
    let n = FS as usize / 2;
    let (l, r) = run(
        &mut u,
        |k| (std::f32::consts::TAU * f * k as f32 / FS as f32).sin(),
        n,
    );
    let rms = |x: &[f32]| (energy(x) / x.len() as f32).sqrt();
    let g = 20.0 * (rms(&l[n / 2..]) / std::f32::consts::FRAC_1_SQRT_2).log10();
    assert!((g - 12.0).abs() < 0.5, "gain {g}");
    assert!((rms(&r[n / 2..]) - rms(&l[n / 2..])).abs() < 1e-4);
}

#[test]
fn dual_geq_sides_are_separate() {
    let mut u = unit(Kind::Geq { dual: true }, &[(32 + 17, 0.0)]);
    let f = 1000.0;
    let n = FS as usize / 2;
    let (l, r) = run(
        &mut u,
        |k| (std::f32::consts::TAU * f * k as f32 / FS as f32).sin(),
        n,
    );
    let rms = |x: &[f32]| (energy(x) / x.len() as f32).sqrt();
    let gl = 20.0 * (rms(&l[n / 2..]) / std::f32::consts::FRAC_1_SQRT_2).log10();
    let gr = 20.0 * (rms(&r[n / 2..]) / std::f32::consts::FRAC_1_SQRT_2).log10();
    assert!(gl.abs() < 0.2, "L {gl}");
    assert!((gr + 15.0).abs() < 0.5, "R {gr}");
}

#[test]
fn off_is_silent_and_type_change_clears_state() {
    let mut u = unit(Kind::Off, &[]);
    let (l, _) = run(&mut u, |_| 1.0, 512);
    assert!(l.iter().all(|&v| v == 0.0));
    let mut u = unit(Kind::Reverb(reverb::RevStyle::Hall), &[(1, 1.0)]);
    run(&mut u, |_| 0.5, 4800);
    u.set_kind(Kind::Delay);
    u.set_kind(Kind::Reverb(reverb::RevStyle::Hall));
    let (l, _) = run(&mut u, |_| 0.0, 512);
    assert!(l.iter().all(|&v| v == 0.0));
}
