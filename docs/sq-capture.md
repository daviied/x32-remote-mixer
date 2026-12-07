# SQ capture guide (SQ mode, Phase 10)

The MixPad protocol (TCP 51326) and the SQ UDP meters are not published. x32rm can only act as an SQ for MixPad after we see real traffic. This guide says what to record between the church SQ5 and SQ MixPad.

## Equipment

- A laptop on the same network as the SQ5 and the tablet that runs SQ MixPad.
- Wireshark (or `tcpdump`).
- A switch with port mirroring, **or** run MixPad on the laptop itself (MixPad for Windows/macOS), so the laptop sees the traffic. Mirroring is better: it records the real tablet.
- Write down: SQ firmware version, MixPad version and platform, SQ IP, tablet IP.

## Capture filter

```
host <SQ IP> and (tcp port 51325 or tcp port 51326 or udp)
```

Save every capture as `.pcapng`. One file per step below. Name: `NN-step.pcapng` (for example `03-fader-ch1.pcapng`).

## Steps

Before each step: start the capture, wait 3 s, do the action, wait 3 s, stop. Write the exact actions and values in `notes.txt`.

| # | Step | What to do |
|---|---|---|
| 01 | Connect | Start the capture, then open MixPad and connect to the SQ. Wait until MixPad shows all channels. This is the handshake and the full sync. |
| 02 | Idle | 30 s, no action (keepalive and meters only). |
| 03 | Fader | Ch 1 fader: -inf, -10 dB, 0 dB, +10 dB (stop at each value for 2 s). Same on the console surface. |
| 04 | Mute | Ch 1 mute on, off. LR mute on, off. |
| 05 | Pan | Ch 1 pan: full L, center, full R. |
| 06 | Sends | Ch 1 to Aux 1: level -inf, 0 dB; send on/off; pre/post. Ch 1 to FX send 1: level. |
| 07 | Bus masters | Aux 1 master, FX send 1 master, Matrix 1, LR, DCA 1 (fader and mute). |
| 08 | Preamp | Ch 1 gain, pad, 48 V, polarity. |
| 09 | HPF | Ch 1 HPF on, frequency 20 Hz, 100 Hz, 2 kHz. |
| 10 | Gate | Ch 1 gate on, threshold, depth, attack, hold, release. |
| 11 | PEQ | Ch 1 PEQ on; band 1..4: frequency, gain, width; band type changes. |
| 12 | Compressor | Ch 1 comp on, threshold, ratio, attack, release, gain, knee; type changes. |
| 13 | Delay | Ch 1 delay on, time. |
| 14 | Names and colors | Rename ch 1, change its color. |
| 15 | Mute groups, DCA assign | Ch 1 into mute group 1, into DCA 1. |
| 16 | Scenes | Recall scene 1, store scene 2 (from MixPad). |
| 17 | Meters | Send pink noise into ch 1 at three levels (-30, -18, -6 dBFS on the meter), 10 s each. Note the meter values that the console shows. |
| 18 | Layers / select | Change the MixPad layer and the selected channel. |
| 19 | Disconnect | Close MixPad normally. Then connect again and pull the network cable for 20 s, then reconnect (timeout behaviour). |

## Send to me

- All `.pcapng` files, `notes.txt`, the SQ show file if you can export it.
- Do not share captures publicly: they may hold names and IP addresses of the church network.

## What x32rm does with them

- Replay tests: each capture becomes a test that feeds the client frames to the emulator and checks the reply frames and the model values.
- The handshake, full sync and keepalive come from 01, 02 and 19. Parameter frames from 03–16. Meter format from 17.
- Parameter mapping goes into [sq-mapping.md](sq-mapping.md).
