# SQ <-> X32 mapping (SQ mode)

x32rm keeps one X32-shaped model. SQ controls map onto it. Controls that do not exist on both sides are hidden (not sent) or answered with a fixed default.

## Strips

| SQ | X32 model | Notes |
|---|---|---|
| Input 1–32 | `/ch/01`–`/ch/32` | |
| Input 33–40 | `/auxin/01`–`/auxin/08` | |
| Input 41–48 | — | not mapped |
| Aux 1–12 | `/bus/01`–`/bus/12` | |
| FX send 1–4 | `/bus/13`–`/bus/16` | send levels from inputs go to bus sends 13–16 |
| FX return 1–8 | — | not mapped (SQ returns are stereo; X32 returns are FX1L..FX4R) |
| Matrix 1–3 | `/mtx/01`–`/mtx/03` | |
| LR | `/main/st` | |
| DCA 1–8 | `/dca/1`–`/dca/8` | |
| Mute group 1–6 | `/config/mute/1`–`6` | SQ groups 7–8: not mapped |

## SQ MIDI protocol (TCP 51325) — built

Source: A&H "SQ MIDI Protocol" Issue 5 reference tables. NRPN `MSB:LSB`, 14-bit value. Parameter number = base + index.

| Control | NRPN base | X32 path | Value |
|---|---|---|---|
| Input level to LR | 40:00 + in | `/ch/NN/mix/fader` | level |
| Input mute | 00:00 + in | `/ch/NN/mix/on` (inverted) | 1 = muted |
| Input pan | 50:00 + in | `/ch/NN/mix/pan` | 0..16383, 8192 = center |
| Input assign to LR | 60:00 + in | `/ch/NN/mix/st` | 0/1 |
| Input to aux level | 40:44 + in·12 + aux | `/ch/NN/mix/AA/level` | level |
| Input to aux on | 60:44 + in·12 + aux | `/ch/NN/mix/AA/on` | 0/1 |
| Input to aux pan | 50:44 + in·12 + aux | `/ch/NN/mix/AA/pan` | odd buses only (X32 pairs) |
| Input to FX send level | 4C:14 + in·4 + fx | `/ch/NN/mix/(13+fx)/level` | level |
| Input to FX send on | 6C:14 + in·4 + fx | `/ch/NN/mix/(13+fx)/on` | 0/1 |
| Aux master level / mute / pan | 4F:01 / 00:45 / 5F:01 + aux | `/bus/AA/mix/fader`, `on`, `pan` | |
| Aux to matrix level / on / pan | 4E:27 / 6E:27 / 5E:27 + aux·3 + mtx | `/bus/AA/mix/MM/level`, `on`, `pan` | pan: odd matrices only |
| FX send master level / mute | 4F:0D / 00:51 + fx | `/bus/(13+fx)/mix/fader`, `on` | |
| Matrix level / mute | 4F:11 / 00:55 + mtx | `/mtx/MM/mix/fader`, `on` | matrix pan: not on X32 |
| LR level / mute / balance | 4F:00 / 00:44 / 5F:00 | `/main/st/mix/fader`, `on`, `pan` | |
| LR to matrix level / on / pan | 4E:24 / 6E:24 / 5E:24 + mtx | `/main/st/mix/MM/...` | |
| DCA level / mute | 4F:20 / 02:00 + dca | `/dca/N/fader`, `on` | |
| Mute group | 04:00 + grp | `/config/mute/N` | 0/1 |

- Level: "Linear Taper" NRPN fader law (SQ default). 0 = -inf, 15196 = 0 dB, 118.7 steps per dB, 16383 = +10 dB. X32 faders have 1024 steps, so a value read back can differ by a few SQ steps.
- Get (`60 7F`) answers with the current value. Increment / decrement (`60 00` / `61 00`): level ±1 dB (from -inf to -80 dB), pan ±512, switches toggle.
- Changes from other sources (web UI, remote X32, scenes) go to every SQ MIDI client. A client does not get an echo of its own change.
- Config: `control.mode = "sq"`, `control.sq.bind` (default `0.0.0.0:51325`), `control.sq.midi_channel` (1..16).

## MixPad protocol (TCP 51326) and UDP meters — open

Needs the captures in [sq-capture.md](sq-capture.md). Planned mapping for the controls that only MixPad uses:

| SQ (MixPad) | X32 model | Notes |
|---|---|---|
| Preamp gain, pad, 48 V, polarity | `/headamp/NNN/gain`, `phantom`; `/ch/NN/preamp/invert` | SQ gain 0..+60 dB vs X32 -12..+60 dB; pad: X32 has none (fold into gain) |
| HPF on, frequency | `/ch/NN/preamp/hpon`, `hpf` | X32 slope fixed to 24 dB/oct? (check SQ slope) |
| Gate | `/ch/NN/gate/...` | SQ depth -> X32 range |
| PEQ 4 bands | `/ch/NN/eq/1..4` | SQ width (octaves) -> X32 Q |
| Compressor | `/ch/NN/dyn/...` | SQ ratio steps -> nearest X32 ratio |
| Delay | `/ch/NN/delay/on`, `time` | |
| Names, colors | `/ch/NN/config/name`, `color` | SQ color list -> nearest X32 color |
| Scenes | scene library (1–100) | |
| Meters | engine meter frame | format from capture 17 |
