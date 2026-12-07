# Project: x32-remote-mixer

> Original project prompt, saved unchanged. Answers to the Phase 0 questions and later decisions are in `CLAUDE.md`.

## Goal
Build a software mixer that copies the Behringer X32 DSP. It runs as **one integrated program** (one binary) with two roles:

1. **Site role.** Runs on a Raspberry Pi 5 at a church. It receives Dante audio, mixes it like an X32, and sends the livestream mix back to Dante.
2. **Remote role.** Runs on a Raspberry Pi 4 or on an x86 Proxmox VM next to a real X32. The real X32 is only a control surface. The engineer mixes from the remote site.

The site internet link is slow WiFi. Mix audio stays at the site. Only control data and monitor streams go over the internet, at a bandwidth mode that the user selects.

No Docker and no CasaOS. Native install only.

## Architecture
```
SITE (church)                                     REMOTE
Dante ─► dc-core (Inferno) ─► x32rm --role site    x32rm --role remote ◄─OSC/UDP (LAN)─► real X32
                                │   ▲                  │                                   ▲
                                │   └── TCP control ───┘  (both directions, over VPN)      │
                                └── UDP: meters / solo / program / channels ─► remote ─────┘ X-USB / USB DAC

App control (site, one mode at a time):  X32 mode: X32-Edit, Mixing Station  |  SQ mode: SQ MixPad  |  Off
Web UI (both roles): settings and status, LAN/VPN only
```

## Step 1: Create the repo
1. Create a new GitHub repo `daviied/x32-remote-mixer` with `gh`. Use the visibility that I give in Phase 0 (default: public).
2. License: GPL-3.0-or-later. This is necessary because the Dante I/O uses Inferno (GPL/AGPL) through `dc-core`.
3. Save this prompt in the repo as `docs/SPEC.md`.
4. Make a `CLAUDE.md` with the working rules (at the end of this file) and the key decisions.
5. Push the scaffold. Then continue with the phases.

## Fixed decisions
- Language: Rust, one Cargo workspace.
- One binary: `x32rm`. The role (`site` or `remote`) comes from the config file. The web UI can also change the role.
- Crates: `proto` (wire protocol), `x32osc` (X32 OSC codec, parameter tree, value scaling), `sqproto` (SQ protocol emulation), `dsp`, `engine` (site role), `bridge` (remote role), `web` (web UI), `app` (the binary).
- The internal parameter model is the X32 model. The site engine state is the source of truth.
- All site-to-remote traffic goes through a VPN (WireGuard or Tailscale). Do not open ports to the internet.

## Dante I/O: reuse my dante-card project
- Repo: `daviied/dante-card` (Rust, GPL-3.0-or-later). Read its `README.md` and `docs/ARCHITECTURE.md` first.
- Use its `dc-core` crate as a git dependency for: Inferno RX/TX paths, rings, drift loop, resampler, ALSA streams, real-time helpers.
- Pin `dc-core` to a commit. If you must change `dc-core`, make the change in dante-card as a separate commit, and tell me.
- Remote role: use the `dc-core` ALSA stream code for the X-USB output also.

## Sample rate
- Selectable in the web UI: 44.1 kHz, 48 kHz, 96 kHz. Default 48 kHz.
- The site engine and its Dante device run at the selected rate. All Dante devices in the flows must use the same rate. Show a warning in the web UI about this.
- A rate change restarts the audio graph. This gives a short dropout. The web UI must ask for confirmation.
- Block size: configurable. Defaults: 64 samples at 44.1/48 kHz, 128 samples at 96 kHz.
- Opus works at 48 kHz only. At 44.1 kHz and 96 kHz, resample the monitor streams to 48 kHz with the `dc-core` resampler.
- Remote role: the X-USB runs at the X32 rate (44.1 or 48 kHz), independent of the site rate. Resample as necessary.
- X32 mode: at 96 kHz, report 48 kHz to X32-Edit (the X32 has no 96 kHz setting).

## Site role: DSP engine

### Audio I/O
- `AudioBackend` trait with these backends:
  - `dante`: through `dc-core`
  - `alsa`
  - `sim`: file playback and test tones, for x86 development, CI and X32-Edit tests on my PC or a Proxmox VM
- The audio clock comes from the backend (Dante/PTP). Never drive the DSP from a system timer.

### DSP (match the X32 feature set and parameter ranges)
- Inputs: 32 channels, 8 aux inputs, 8 FX returns.
- Channel strip: trim, polarity, HPF (X32 slopes), gate/expander/ducker (all X32 modes), compressor/expander with key source and key filter, 4-band EQ (all X32 EQ types), insert point, delay, fader, pan, mute, 16 bus sends (X32 tap points), LR and mono/center sends.
- 16 mix buses, 6 matrices, main LR, mono/center: 6-band EQ, dynamics, insert, fader, mute.
- 8 DCAs, 6 mute groups, channel link and bus link.
- 8 FX slots. Follow the X32 rules for send FX and insert FX.
  - First FX set: hall, plate and room reverb, stereo delay, chorus, 31-band GEQ (dual and stereo).
  - Later: more X32 FX types. An FX type that is not implemented passes audio unchanged and logs a warning once.
- Solo / PFL / AFL bus that follows the X32 solo rules, including `/-stat/solosw`.
- Oscillator (sine, pink, white), as on the X32.
- Output routing: a configurable map from any bus to any Dante output.
- Meter taps at the X32 meter points.
- Later phase: automix (groups X and Y).

### Real-time rules (mandatory)
- In the audio thread: no allocation, no locks, no syscalls, no logging. Use lock-free SPSC queues for parameter changes and meter data.
- Smooth all parameter changes. No zipper noise.
- Set flush-to-zero at the start of each audio thread (ARM FPCR.FZ, x86 MXCSR FTZ/DAZ).
- Use float32 for gain, mixing and dynamics. Use float64 or a state-variable filter for EQ and HPF bands below approximately 200 Hz.
- Split the graph across worker threads: channel groups on separate cores, FX on its own core. Pin the threads. Use SCHED_FIFO. Do not use the core that `dc-core`/Inferno uses for its real-time work.
- Pi 5 targets: DSP time below 30% of the isolated cores at 48 kHz/64 samples, and below 60% at 96 kHz/128 samples. Zero xruns in a 1-hour soak test.
- `x32rm bench`: runs the full graph with all features on, at each sample rate, and prints the block time (mean, p99, max).

### Persistence
- Save the state to disk (debounced, atomic write). Load it at boot.
- Scenes: save and load in the X32 `.scn` text format, so I can move scenes between the engine and a real X32.

## Site role: control modes
Select in the web UI. Only one app protocol runs at a time. The web UI and the remote X32 link work in all modes.

| Mode | What runs | Clients |
|---|---|---|
| X32 | X32 OSC server, UDP 10023 | X32-Edit, Mixing Station |
| SQ | SQ protocol emulation (TCP 51325, TCP 51326, UDP meters) | SQ MixPad |
| Off | No app protocol server | Web UI and remote X32 only |

### X32 mode
- Unmodified X32-Edit and Mixing Station must connect to the engine and control it. This is my main test method.
- Reference: Patrick-Gilles Maillot, "Unofficial X32/M32 OSC Remote Protocol". Follow its parameter tree, value types and float-to-real scaling (fader, frequency, gain, time, ratio curves) exactly.
- Required:
  - Discovery replies: `/xinfo`, `/info`, `/status`. The name, model and firmware version are configurable. The firmware version must match the X32-Edit version under test.
  - Get and set of every parameter, and `/node`.
  - `/xremote` (push all changes to subscribed clients, 10 s expiry).
  - `/meters`, `/batchsubscribe`, `/formatsubscribe`, `/renew`, `/unsubscribe`.
  - Scene, snippet and show load/save, and the `/-stat/*` and `/-show/*` nodes that X32-Edit uses.
- More than one client at a time. A change from any client goes to all other clients and to the remote role.

### SQ mode (experimental)
- The engine acts as an Allen & Heath SQ console, so the SQ MixPad app can connect and control it.
- Protocols:
  - TCP 51325: SQ MIDI protocol (A&H "SQ MIDI Protocol", Issue 5). Documented.
  - TCP 51326: MixPad protocol. Not published by A&H.
  - UDP meters. Not published.
- Sources for the unpublished parts:
  - `daviied/mixdeck-sq` (my SQ client; it uses frames from `hrueger/allen-heath-sq-tools`, MIT).
  - Packet captures between the church SQ5 and SQ MixPad, which I will make. Write a capture guide (`docs/sq-capture.md`) that tells me what to record: connect, full sync, each control type, meters, disconnect.
- The engine is the server side. Build it from the captures: handshake, full state sync, parameter changes in both directions, meters, keepalive.
- Make replay tests from the captures.
- Map the SQ model to the internal X32 model. Write the mapping table in `docs/sq-mapping.md`. Map what exists in both. Hide or ignore the rest. Starting point:
  - SQ inputs 1–32 → channels 1–32. SQ inputs 33–40 → aux 1–8. Higher inputs: not used.
  - SQ aux 1–12 → mix buses 1–12. SQ FX sends 1–4 → mix buses 13–16.
  - SQ matrix 1–3 → matrix 1–3. LR → main LR. DCA 1–8 → DCA 1–8. Mute groups 1–6 → mute groups 1–6.
- If MixPad needs data that the engine does not have, send fixed default values.
- Do not copy A&H code. Interoperability from my own captures and from the published documents only.

### Off mode
- No X32 or SQ server runs. The web UI and the remote X32 still control the mix.

## Remote role: bridge

### X32 control (local LAN, UDP)
- Connect to the real X32 as an OSC client. Send `/xremote` every 9 s.
- On connect: read the full X32 state, compare it with the engine state, then apply the conflict policy.
- Send X32 changes to the engine. Apply engine changes to the X32, so the motor faders move when someone uses an app or the web UI at the site.
- Echo suppression: do not send a change back to the side it came from. Use an origin ID and a sequence number on each change.
- Do not sync these parameters: input routing, channel sources, card/USB configuration, remote X32 headamp gain. Keep this exclude list in the config, editable in the web UI.
- Conflict policy:
  - Normal operation: the last change wins.
  - Remote reconnect: the engine state wins and is pushed to the X32.
  - Scene recall on the X32: the X32 state wins and is pushed to the engine.

### Monitor audio (into the X32)
- **Real channels (High mode):** play the real channel audio into X-USB card channels 1–32. The X32 meters, RTA and solo then work natively.
- **Meter proxy (Medium and Low modes):** for each channel, make pink noise with an RMS and peak level that follow the engine meter data. Play it into X-USB card channels 1–32. The X32 channel meters and GR meters then show approximately correct values.
- **Solo (Medium and Low modes):** when the X32 solo state shows a soloed channel, request the real audio of that channel from the engine. On that card channel, replace the proxy noise with the real audio.
- **Program mix (all modes):** play the stereo stream mix to a configurable output: a USB DAC (into X32 Aux In) or two unused X-USB card channels.
- **Control-only mode:** if no audio device is present (for example a VM without USB passthrough), the remote role still syncs control.

## Bandwidth modes
Select in the web UI: High, Medium, Low or Auto. Every value in this table is editable in the web UI.

| | High | Medium | Low |
|---|---|---|---|
| Channel audio to remote | All used channels, Opus 96 kbps mono | None (meter proxy) | None (meter proxy) |
| Meter data | Not needed | 30 Hz | 10 Hz |
| Solo channels | Any (channels are already sent) | 2, Opus 64 kbps | 1, Opus 32 kbps |
| Program mix | Opus stereo 160 kbps | Opus stereo 128 kbps | Opus stereo 64 kbps |
| Jitter buffer | 200 ms | 300 ms | 500 ms |
| Approx. upload (32 ch) | ~3.3 Mbps | ~280 kbps | ~110 kbps |

- **Auto mode:**
  - Measure the available upload, packet loss and RTT. Use the remote receive reports and short probe bursts of padding packets (max 10 s per probe, max one probe per 5 min).
  - Select the highest mode that needs less than 70% of the measured upload, with packet loss below 2%.
  - Go down after 5 s of bad conditions. Go up only after 60 s of good conditions.
  - Log each change and show it in the web UI.
- Manual selection always overrides Auto.
- Mode changes must not interrupt the control link or the program stream for more than 1 s.

## Wire protocol (`proto` crate)

### TCP control channel (site ↔ remote)
- Length-prefixed binary frames (or MessagePack). Set TCP_NODELAY.
- Heartbeat every 1 s. The link is down after 3 s with no heartbeat.
- Messages: hello/version, full snapshot, parameter delta (parameter ID, value, origin, sequence), scene events, solo request, bandwidth mode, receive reports, stats.
- Coalesce: send only the latest value of each parameter, maximum 30 Hz per parameter.
- Pre-shared key (HMAC) on the control channel. Set the key in the web UI.

### UDP media channel (site → remote)
- Meter frames: peak and RMS for each channel, 8-bit dB values.
- Opus audio: in-band FEC on, packet-loss percentage configurable. Sequence numbers. Drop late packets. Conceal lost packets.
- Opus encoding runs on a core that is not isolated for DSP.
- Show the live bitrate, loss and RTT in the web UI.

## Web UI
- Served by `x32rm` itself (static files embedded in the binary). No separate container.
- Not public. Bind only to configurable LAN/VPN interfaces. Password login.
- Works on desktop and mobile. Add a PWA manifest so it is installable when I open it through my HTTPS reverse proxy.
- Pages:
  - **Status:** role, link state, RTT, loss, bitrate, bandwidth mode (and Auto decisions), xruns, DSP load, CPU temperature, connected app clients.
  - **Audio:** sample rate, block size, Dante device name, channel counts, Dante latency, output routing (bus → Dante output).
  - **Control:** control mode (X32 / SQ / Off), X32 discovery name and firmware version, SQ settings.
  - **Link:** peer address, pre-shared key, bandwidth mode and the mode table values.
  - **Remote (remote role):** X32 IP address, X-USB device, channel map, program output, exclude list.
  - **Scenes:** list, save, load, upload and download `.scn` files.
  - **Logs:** recent log lines.
- Changes apply without a restart, except role and sample rate. Those ask for confirmation.

## Install and release
- GitHub Actions: build and test on x86_64 and aarch64. On a version tag, publish release binaries for both.
- `scripts/install.sh` (Debian, Ubuntu, Raspberry Pi OS, x86_64 or aarch64):
  - Download the latest release binary, or build from source with `--build`.
  - Install the systemd service and a default config. Ask for the role.
  - Site role on a Pi 5: check for a PREEMPT_RT kernel, set `isolcpus` / `nohz_full` (ask before you edit the boot configuration), set the performance CPU governor and rtprio/memlock limits, disable WiFi power save. Print every change.
  - Detect an existing dante-card install and keep the two from using the same Dante device name and CPU cores.
- Site network: Ethernet is for Dante only. WiFi is for the internet/VPN only.
- `docs/proxmox.md` (remote role on an x86 VM):
  - How to give the VM the X32 USB card. Prefer PCIe passthrough of a full USB controller, because USB-device passthrough can cause glitches in isochronous audio.
  - LXC with a `/dev/snd` bind mount as an alternative.
  - VM network bridged to the LAN that the X32 is on.

## Phases
Stop after each phase. Report and wait for my OK.

0. Ask me the open questions below. Then do "Step 1: Create the repo". Propose the crate layout.
1. Scaffold: workspace, CI, `sim` backend, `bench`, config file, systemd service, a basic web UI with the Status page.
2. `x32osc` crate: full parameter tree and scaling. Unit tests against values from the protocol document.
3. X32 mode: OSC server, state, scenes, persistence.
   **Acceptance: X32-Edit discovers and connects to `x32rm --role site` with the `sim` backend on x86. All channel and bus controls, scenes and meters work.**
4. DSP core without FX, at all three sample rates. Offline render tests (WAV in, WAV out) for EQ curves, dynamics curves, pan law and fader law. Bench on a Pi 5.
5. Dante backend through `dc-core`, and the ALSA backend. 1-hour soak test at each sample rate.
6. Remote role: control sync with a real X32 (both directions, echo suppression, conflict policy, exclude list).
7. Media streams and bandwidth modes (High, Medium, Low, Auto). Measure the bitrate of each mode. Test with `tc netem` (loss, jitter, rate limits).
8. Full web UI.
9. FX.
10. SQ mode: capture guide first, then emulation from my captures, replay tests, mapping table. **Acceptance: SQ MixPad connects to the engine and controls faders, mutes, sends, EQ and dynamics.**
11. Hardening: reconnect tests, power-loss restore, release workflow, install script, documentation.

## Open questions (ask me in Phase 0)
1. Repo visibility: public or private?
2. How many inputs and outputs does the church need?
3. Which model is the remote X32 (full, Compact, Producer, Rack)?
4. VPN: Tailscale or plain WireGuard?
5. Does the site Pi 5 also run dante-card, or only `x32rm`?

## Working rules
- Report progress as short bullet lists, not paragraphs.
- Write tests with each feature. CI must pass before you report a phase as done.
- Ask before you change the system configuration on a real machine.
- Keep README.md current: build, install, configuration, troubleshooting.
- Do not copy Behringer or Allen & Heath code, firmware or FX algorithms. Use the published documents, my packet captures and original DSP code. If you base a reverb on an open algorithm (for example Freeverb or the zita-rev1 design), check that its license is compatible with GPL-3.0-or-later.
