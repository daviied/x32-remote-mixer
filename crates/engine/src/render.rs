//! Offline render: WAV in, WAV out, through the full graph with a mixer state (scene).
//! Used by `x32rm render` and the render tests.

use std::path::Path;

use audio::{AudioBuf, AudioBufMut, AudioProcess};
use model::Mixer;

use crate::bind::Binder;
use crate::graph::Graph;
use crate::io::IoProfile;

/// Pre-roll (silence) so parameter ramps and EQ glides settle before the audio starts.
const PREROLL_S: f64 = 0.5;

/// Renders `input` (one `Vec` per engine input; missing inputs are silent) with the state
/// of `m`. Returns one `Vec` per output, as long as the longest input.
pub fn render(m: &Mixer, profile: IoProfile, rate: u32, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let block = audio::default_block_size(rate);
    let (mut g, mut ctl) = Graph::new(profile, rate, block);
    let mut params = Vec::new();
    Binder::new(profile.inputs()).full(m, &mut params);
    let n_in = profile.inputs();
    let n_out = profile.outputs();
    let mut ib = vec![0.0; n_in * block];
    let mut ob = vec![0.0; n_out * block];
    let mut it = params.into_iter().peekable();
    let pre = (PREROLL_S * rate as f64) as usize / block;
    let mut k = 0;
    while it.peek().is_some() || k < pre {
        while let Some(p) = it.peek() {
            if ctl.params.push(*p).is_err() {
                break;
            }
            it.next();
        }
        g.process(
            AudioBuf::new(&ib, n_in, block),
            AudioBufMut::new(&mut ob, n_out, block),
        );
        while ctl.meters.pop().is_ok() {}
        k += 1;
    }
    let len = input.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = vec![Vec::with_capacity(len + block); n_out];
    let mut pos = 0;
    while pos < len {
        for c in 0..n_in {
            let dst = &mut ib[c * block..(c + 1) * block];
            dst.fill(0.0);
            if let Some(src) = input.get(c) {
                let end = (pos + block).min(src.len());
                if pos < end {
                    dst[..end - pos].copy_from_slice(&src[pos..end]);
                }
            }
        }
        g.process(
            AudioBuf::new(&ib, n_in, block),
            AudioBufMut::new(&mut ob, n_out, block),
        );
        while ctl.meters.pop().is_ok() {}
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(&ob[c * block..(c + 1) * block]);
        }
        pos += block;
    }
    for o in &mut out {
        o.truncate(len);
    }
    out
}

/// WAV in (channel N = engine input N), WAV out (all engine outputs, solo pair last).
pub fn render_wav(
    m: &Mixer,
    profile: IoProfile,
    input: &Path,
    output: &Path,
) -> anyhow::Result<u32> {
    let rate = hound::WavReader::open(input)?.spec().sample_rate;
    anyhow::ensure!(
        audio::SAMPLE_RATES.contains(&rate),
        "sample rate {rate} not supported (44100, 48000, 96000)"
    );
    let x = audio::sim::load_wav(input)?;
    let y = render(m, profile, rate, &x);
    audio::sim::write_wav(output, &y, rate)?;
    Ok(rate)
}
