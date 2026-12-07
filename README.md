# x32-remote-mixer

A software mixer that copies the Behringer X32 DSP. One binary, `x32rm`, has two roles:

- **site**: a Raspberry Pi 5 at the church. It receives Dante audio, mixes it like an X32 and sends the livestream mix back to Dante.
- **remote**: a Pi 4 or an x86 Linux VM next to a real X32 Compact. The X32 is only the control surface.

Control data and monitor streams go between the roles over WireGuard (or directly on one LAN, for tests). The mix audio stays at the site. Site audio comes from Dante, USB (console X-USB card or a USB interface), or both at once.

- Spec: [docs/SPEC.md](docs/SPEC.md). Decisions: [CLAUDE.md](CLAUDE.md).
- License: GPL-3.0-or-later.

## Status

| Phase | Content | State |
|---|---|---|
| 0 | Repo, plan | done |
| 1 | Workspace, CI, `sim` backend, `bench`, config, systemd unit, web UI Status page | done (CI file must be moved in place) |
| 2 | `x32osc` OSC codec, parameter tree (8814 params), scaling, node text | done |
| 3 | X32 mode: OSC server, state, scenes, persistence | done; X32-Edit test open |
| 4 | X32 DSP: strips, buses, matrices, main, solo, oscillator, worker threads, render tests | done; real-X32 curve check open |
| 5 | `dante`, `usb`, `dante_usb` backends through dc-core | done (CI builds on Linux); Pi 5 test open |
| 6 | Remote role: control link (site <-> remote) and X32 sync bridge | done; real X32 + WireGuard test open |
| 7 | Monitor media: Opus streams, meter proxy, jitter buffer, bandwidth modes + Auto | code done, loopback-tested; real-link and `tc netem` tests open |
| 8 | Web UI: all pages, config editor, scenes, logs, restart | done; live apply covers `media.bandwidth` only (rest by quick restart) |
| 9 | FX: 8 slots, 8 returns, send and insert (bus, matrix, main) | done; channel inserts and most FX types open; parameter ranges to verify |
| 10 | SQ mode: SQ MIDI protocol server, capture guide, mapping | partial: MixPad protocol (51326) and meters wait for captures |
| 11 | Hardening: install script, release workflow, Proxmox guide, reconnect and power-loss tests | done (install script tested by dry run in CI only) |

## X32 mode (X32-Edit, Mixing Station)

With `control.mode = "x32"` (default), `x32rm` answers on UDP 10023 like an X32:

- Discovery: `/xinfo`, `/info`, `/status`. Name, model and firmware come from `[control.x32]`.
- Get and set of every parameter in the tree, and `/node` (text form, as in `.scn` files).
- `/xremote`: changes from any client, the web UI or the remote role go to every other subscribed client (10 s expiry).
- Meters: `/meters` (banks 0–3 carry engine levels; others are zeros), `/batchsubscribe`, `/formatsubscribe`, `/renew`, `/unsubscribe`.
- Scenes: `/save ,sis scene N name`, `/load ,si scene N`, `/delete`. Files: `<state_dir>/scenes/NNN.scn` (X32 text format).
- State: `<state_dir>/state.scn`, saved 2 s after the last change (atomic write) and at shutdown; loaded at boot.

In X32-Edit, enter the address of the machine that runs `x32rm` (or use its discovery). Set `control.x32.firmware` to the firmware version your X32-Edit expects.

Known gaps (Phase 3): FX parameters use raw 0..1 values (per-FX text tables come with FX in Phase 9); `/-prefs` nodes are not served; meter banks 4–16 are zeros.

## SQ mode (experimental, Phase 10)

With `control.mode = "sq"`, `x32rm` runs the SQ MIDI protocol (published by Allen & Heath) on TCP 51325: levels, mutes, pan, LR assign, aux / FX / matrix sends, masters, DCAs, mute groups. Apps that use SQ MIDI over TCP can control the engine. Mapping: [docs/sq-mapping.md](docs/sq-mapping.md).

SQ MixPad uses a second, unpublished protocol (TCP 51326) and UDP meters. That part needs packet captures from a real SQ: see [docs/sq-capture.md](docs/sq-capture.md).

## DSP (Phase 4)

| Strip | Processing |
|---|---|
| Channel 1–32 | trim, polarity, delay (0.3–500 ms), HPF 12/18/24 dB/oct, gate (EXP2/3/4, GATE, DUCK) with key source and key filter, compressor/expander (peak/RMS, LIN/LOG, knee, makeup, mix, auto, pre/post EQ) with key source and filter, 4-band EQ (LCut, LShv, PEQ, VEQ, HShv, HCut), mute, fader, pan, LR, mono, 16 sends (tap IN/LC, <-EQ, EQ->, PRE, POST, GRP = POST) |
| Aux 1–8 | trim, polarity, 4-band EQ, mute, fader, pan, LR, mono, 16 sends |
| Bus 1–16 | compressor, 6-band EQ, mute, fader, LR + pan, mono, 6 matrix sends |
| Matrix 1–6 | compressor, 6-band EQ, mute, fader |
| Main LR, mono | compressor (linked stereo), 6-band EQ, mute, fader, balance, 6 matrix sends |
| FX return 1–8 | (FX1L, FX1R .. FX4R) 4-band EQ, mute, fader, pan, LR, mono, 16 sends, DCA, mute groups, solo |

- DCAs and mute groups fold into each strip. Bus link (pan on the odd send) and matrix link are applied to the sends.
- Solo: PFL/AFL per `/config/solo/chmode` and `busmode`, DCA solo, X32 monitor source (OFF, LR, LR+C, AUX56, AUX78), level, dim, mute.
- Oscillator: sine, pink, white; F1/F2; destinations bus 1–16, L, R, L+R, M/C, matrix 1–6.
- Meters: input, gate and compressor gain reduction, bus, matrix, main, monitor (`/meters/0`–`/meters/3`).
- EQ and HPF are f64. Gain and dynamics are f32. All parameters ramp (10 ms gain, 20 ms EQ glide).
- Threads: `audio.workers.threads` extra threads run groups of input strips; `audio.workers.cores` pins them. Buses, matrices and main run on the audio thread.

Known gaps: channel and aux inserts, automix, channel/bus link parameter mirroring (the console copies linked settings; X32-Edit does this on a real X32), mono LCR mode, solo source trim. Curve details to compare with a real X32: shelf and cut Q mapping, knee width (6 dB per step), VEQ shape.

### FX (Phase 9)

- 8 slots (`/fx/1`–`/fx/8`). Slots 1–4: send mode, source per side from `/fx/N/source` (MIX1–16, M/C); outputs go to FX returns 1–8. Slots 5–8 (and 1–4 with source `INS`): inserts.
- Inserts: bus, matrix, main LR and mono (`.../insert/on, pos, sel`). PRE = before dynamics and EQ, POST = after them, before the fader. A slot serves one strip only (the first one in bus, matrix, main order). Mono strips use the FX side in `sel` (FX5L / FX5R).
- Returns hear the FX one block late (1.3 ms at 48 kHz / 64).
- Engines are original code, not copies of X32 algorithms:

| X32 type | Engine |
|---|---|
| HALL, VREV, AMBI, RPLT, PLAT, ROOM, VRM, CHAM, GATE | FDN reverb (8 lines), style sets decay and size ranges. GATE: short reverb (no gate envelope yet) |
| DLY | Stereo delay (ST / X / M modes, factors, offset, feedback filters) |
| CRS, FLNG | Modulated delay (chorus, flanger with feedback) |
| GEQ2, TEQ2, GEQ, TEQ | 31-band graphic EQ, dual or stereo (TEQ = GEQ filters) |
| other types | off (silent send, dry insert) |

- Parameter ranges (`/fx/N/par/01`–`64`) come from published X32 documents. Check them with a real X32 (FX type order, ranges, enum steps): see the `verify` notes in `crates/dsp/src/fx/`.
- CPU: FX 1–4 (two reverbs, delay, chorus) add about 0.5 % of one core on x86 (`x32rm bench`).

### Offline render

```sh
x32rm render --scene my.scn --profile 40x16 in.wav out.wav
```

WAV channel N feeds input N. The output WAV holds all engine outputs (solo pair last). Use it to compare the engine with recordings from a real X32.

## Remote role (Phase 6)

The remote x32rm sits next to the real X32 Compact. The X32 is only a control surface: its audio is not used.

- Control link: one TCP connection, remote to site, over WireGuard. HMAC-SHA256 on every frame, session key from the PSK and two random nonces, sequence numbers (no replay). Heartbeat 1 s; link down after 3 s.
- Bridge: the remote talks OSC to the X32 (`/xremote`, `/node` reads) and keeps two copies of the state: the agreed mix state and what the X32 holds.
- Changes go one way at a time, coalesced to 30 Hz per parameter. A value goes on only if it changes the other side's copy, so there are no echo loops.
- Conflict policy:
  - Remote (re)connect or X32 (re)appears: the engine wins. The site state is pushed to the X32.
  - Scene recall on the X32: the X32 wins. The bridge reads the X32 again and sends its state to the engine. Site changes made during that read still win.
  - Otherwise: the last change wins.
- Exclude list: routing, sources and headamps stay local to each side.
- Status: `/api/status` shows `link` (state, RTT, bytes) and, on the remote, `x32` (up, info, counters).

Remote config example (`/etc/x32rm/config.toml`):

```toml
role = "remote"
[link]
peer = "10.8.0.2:7400"
x32 = "192.168.1.50:10023"
```

Set `X32RM_LINK_PSK` in `/etc/x32rm/x32rm.env` on both machines (same value).

## Monitor media and bandwidth modes (Phase 7)

The site sends monitor media to the remote over UDP (same port number as the control link). Every packet has an 8-byte HMAC tag with a key from the control-link session.

- **Program mix:** main L/R, Opus stereo, all modes.
- **Real channels (High):** the raw inputs (before trim), Opus mono, into X-USB card channels 1–32. The X32 then meters, solos and processes them with the synced settings.
- **Meter proxy (Medium, Low):** pink noise per card channel, with the RMS and peak of the engine's raw input meters. The X32 meters and its own gate/compressor GR then read about right.
- **Solo (Medium, Low):** when a channel is soloed on the X32 (`/-stat/solosw`), the remote asks the site for that channel's real audio. It replaces the proxy on that card channel.
- **Control only:** with no `media.card_device` the remote still receives (statistics stay right) but plays nothing.
- Jitter buffer per stream, Opus in-band FEC and loss concealment, late packets dropped.

| | High | Medium | Low |
|---|---|---|---|
| Channel audio | all, Opus 96 kbit/s | none (proxy) | none (proxy) |
| Meters | – | 30 Hz | 10 Hz |
| Solo channels | any | 2 × 64 kbit/s | 1 × 32 kbit/s |
| Program | 160 kbit/s | 128 kbit/s | 64 kbit/s |
| Jitter buffer | 200 ms | 300 ms | 500 ms |
| Upload, 32 ch (with packet overhead) | ~4.3 Mbit/s | ~330 kbit/s | ~130 kbit/s |

The spec's figures (~3.3 Mbit/s, ~280, ~110 kbit/s) leave out packet headers. Each stream sends 50 packets/s; IP, UDP, WireGuard and the media header add about 33 kbit/s per stream.

**Auto:** selects the highest mode that needs less than 70 % of the measured upload, with loss below 2 %. It goes down after 5 s of bad reports and up only after 60 s of good ones; going up needs a probe (padding packets at the next mode's rate, at most 10 s, at most one per 5 min) when the upload is not already known. `[media] bandwidth = "high" | "medium" | "low"` overrides Auto. Decisions show in `/api/status` → `media.log`.

`x32rm media-bench` measures the real upload of each mode (Opus on Linux; CI prints it in the job summary). Tests: `crates/media/tests/loopback.rs` runs site → UDP → remote on localhost, also through a relay with 10 % loss (Auto must drop to Low; FEC/concealment must run).

Remote config for monitor audio:

```toml
[media]
card_device = "hw:X32"        # X-USB card (aplay -l). Empty = control only
card_rate = 48000             # the X32 sample rate
program_channels = []         # or two card channels, e.g. [31, 32]
```

## I/O profiles

| `audio.io_profile` | Inputs | Dante outputs |
|---|---|---|
| `40x16` (default) | 32 channels + 8 aux | 16 routable + 2 solo |
| `32x8` | 32 channels | 8 routable + 2 solo |
| `32x2` | 32 channels | 2 routable + 2 solo |

The last two outputs always carry the solo bus (monitor) L/R. With no channel soloed, they carry main LR, like the X32 monitor. Default routing: out 1–2 main L/R, out 3 mono, then buses 1, 2, …

## Build

Rust 1.87 or later. On Linux also: `sudo apt install libasound2-dev libopus-dev pkg-config` (runtime: `libasound2`, `libopus0`).

```sh
cargo build --release          # target/release/x32rm
cargo test --workspace
```

Windows and macOS build for development only (`sim` backend, PCM16 instead of Opus). The site and remote roles run on Linux.

## Run (development, sim backend)

```sh
x32rm default-config > x32rm.toml      # edit as necessary
X32RM_WEB_PASSWORD='a-long-password' x32rm -c x32rm.toml run
```

PowerShell:

```powershell
$env:X32RM_WEB_PASSWORD = 'a-long-password'; .\target\release\x32rm.exe -c x32rm.toml run
```

Open `http://127.0.0.1:8080/` and log in.

## Commands

| Command | What it does |
|---|---|
| `x32rm run` | Runs the role from the config (default command). `--role site\|remote` overrides it. |
| `x32rm bench [--seconds N] [--profile 40x16] [--rate 48000] [--block 64] [--workers N]` | Runs the full graph (all DSP on) offline and prints block time (mean, p99, max) per profile and rate. |
| `x32rm render [--scene F.scn] [--profile P] IN.wav OUT.wav` | Offline render through the mixer. |
| `x32rm media-bench [--seconds N] [--channels 32]` | Measures the upload of each bandwidth mode. |
| `x32rm default-config` | Prints the default config. |
| `-c, --config FILE` | Config file. Default: `/etc/x32rm/config.toml` on Linux, `./x32rm.toml` elsewhere. |

## Configuration

TOML. Run `x32rm default-config` for all keys. Main keys:

| Key | Default | Notes |
|---|---|---|
| `role` | `site` | `site` or `remote` |
| `audio.backend` | `sim` | `sim`; Phase 5: `dante`, `usb` (any ALSA device: console X-USB, USB interface), `dante_usb` (both at once) |
| `audio.clock` | `dante` | Clock master for `dante_usb`: `dante` or `usb`. The other side is resampled. |
| `audio.usb.device`, `.inputs`, `.outputs` | `hw:XUSB`, 32, 32 | USB device (`port:1-1` picks by USB port) |
| `audio.sample_rate` | `48000` | `44100`, `48000`, `96000` |
| `audio.block_size` | `0` | 0 = 64 at 44.1/48 kHz, 128 at 96 kHz |
| `audio.io_profile` | `40x16` | see above |
| `audio.rt.priority`, `audio.rt.core` | `0`, none | SCHED_FIFO priority and CPU pin (Linux) |
| `audio.workers.threads`, `.cores`, `.priority` | `0`, `[]`, `0` | Extra DSP threads for input strips. Pi 5: 2 threads on isolated cores. Never the dc-core/Inferno core. |
| `audio.sim.source` | `tones` | `tones`, `pink`, `silence`, `file` (`audio.sim.file` = WAV) |
| `web.bind` | `["127.0.0.1:8080"]` | LAN/VPN addresses only. Never a public interface. |
| `web.password` | empty | Prefer the `X32RM_WEB_PASSWORD` environment variable. At least 8 characters. |
| `control.mode` | `x32` | `x32`, `sq` (experimental), `off` |
| `control.x32.bind` | `0.0.0.0:10023` | UDP address of the X32 OSC server |
| `control.x32.name`, `.model`, `.firmware` | `x32rm`, `X32`, `4.06` | Discovery reply |
| `control.sq.bind` | `0.0.0.0:51325` | TCP address of the SQ MIDI server |
| `control.sq.midi_channel` | `1` | MIDI channel 1..16 |
| `link.transport` | `wireguard` | `wireguard` (normal) or `lan`: site and remote on one LAN, no VPN, for tests. `lan` accepts only private addresses (site `link.bind`, remote `link.peer`). |
| `link.psk` | empty | Pre-shared key, 16+ characters, the same on both sides. Prefer `X32RM_LINK_PSK`. Site: empty = link off. |
| `link.bind` | `0.0.0.0:7400` | Site: TCP listen address. Use the WireGuard address (for example `10.8.0.2:7400`). Open no port on the router. |
| `link.peer` | empty | Remote: the site address, for example `10.8.0.2:7400` |
| `link.x32` | empty | Remote: the real X32, for example `192.168.1.50:10023` |
| `link.exclude` | built-in list | Remote: paths that never sync (`*` = one segment, `**` = the rest). Default: channel sources, routing, headamps, outputs, `/-prefs`, `/-usb`, `/-stat`, `/-show`, `/-action`. |
| `link.name` | `x32rm` | Name shown to the other side |
| `media.bandwidth` | `auto` | Site: `auto`, `high`, `medium`, `low` |
| `media.fec_loss_pct` | `5` | Opus in-band FEC tuning |
| `media.max_channels` | `32` | Channels that can go to the remote card |
| `media.card_device`, `.card_channels`, `.card_rate` | empty, 32, 48000 | Remote: X-USB output |
| `media.program_channels` | `[]` | Remote: program mix on two card channels (1-based) |
| `media.modes.high/medium/low.*` | see table | `channel_audio`, `channel_kbps`, `meter_hz`, `solo_channels`, `solo_kbps`, `program_kbps`, `jitter_ms` |

Secrets never go in the repo. On a Pi, put them in `/etc/x32rm/x32rm.env` (mode 0600). See [system/x32rm.env.example](system/x32rm.env.example).

## Install

Debian, Ubuntu or Raspberry Pi OS (Bookworm or newer), x86_64 or aarch64.

```sh
# Latest release (binary + install script):
curl -fsSLO https://github.com/daviied/x32-remote-mixer/releases/latest/download/x32rm-linux-$(uname -m).tar.gz
tar xzf x32rm-linux-$(uname -m).tar.gz
sudo ./x32rm-linux-$(uname -m)/scripts/install.sh            # asks for the role and the secrets
# From a checkout, building from source (needs Rust: https://rustup.rs):
sudo scripts/install.sh --build
# See every action first, change nothing:
scripts/install.sh --dry-run --role site
```

The script:
- installs `libopus0` and `libasound2`, the binary (`/usr/local/bin/x32rm`), the user `x32rm` (group `audio`) and `x32rm.service`;
- writes `/etc/x32rm/config.toml` (role, Dante backend on a Pi 5, real-time core) and `/etc/x32rm/x32rm.env` (secrets, mode 0600). Existing files are kept;
- site role: CPU governor `performance` at boot, `limits.d` for real-time priority, WiFi power save off (NetworkManager), checks the kernel (PREEMPT_RT / `preempt=full`). Kernel arguments (`isolcpus`, `nohz_full`, `rcu_nocbs`) change only after a "yes" (or `--boot-config`); a backup of `cmdline.txt` is kept;
- finds an installed dante-card and keeps x32rm off its core (x32rm core 2, dante-card core 3) and off its Dante name;
- prints every change. Options: `--role`, `--build`, `--version vX.Y.Z`, `--yes`, `--boot-config`, `--dry-run`.

After the install: set `web.bind` to the LAN or VPN address; remote role: `link.peer`, `link.x32`, `media.card_device`. Then `sudo systemctl restart x32rm`.

Remote role on a Proxmox VM or LXC: [docs/proxmox.md](docs/proxmox.md).

### Releases

Push a tag `vX.Y.Z` that matches the workspace version. The release workflow tests and builds on Ubuntu 22.04 (x86_64 and aarch64, glibc 2.35) and publishes `x32rm-linux-<arch>.tar.gz` with a `.sha256` file.

## Web UI

- Served by `x32rm` from files embedded in the binary.
- Password login. Session cookie (12 h). 5 failed logins from one address lock it for 15 min.
- Installable (PWA) when you open it through an HTTPS reverse proxy. The proxy must set `X-Forwarded-Proto: https`, so the cookie gets the `Secure` flag.
- Pages: **Status** (system, audio, link, media, X32, control), **Audio**, **Control** (also web), **Link**, **Media** (bandwidth mode and the mode table), **Remote** (X32 address, exclude list, X-USB card), **Scenes** (load, save, delete, download and upload `.scn`), **Logs** (last 500 lines).
- Config pages edit the config file (`-c` path) and validate before they save. `media.bandwidth` applies at once. Other changes apply at the next start: the page shows them in a banner with **Restart now** (the process exits with code 75 and systemd starts it again, about 2–3 s without audio). Changing `role` or `audio.sample_rate` asks for confirmation first.
- Secrets: the browser never gets the PSK or password (it sees `********`). Leave `********` to keep the stored value. A secret set by environment variable stays out of the file.
- Mutating API calls need the header `x-x32rm: 1` (CSRF guard; the session cookie is also `SameSite=Strict`).

## Troubleshooting

| Problem | Fix |
|---|---|
| `web password is not set` | Set `X32RM_WEB_PASSWORD` (8+ characters). |
| `web bind 0.0.0.0:8080: …` | The port is in use, or the address is not on this machine. |
| Status shows `backend Dante comes in Phase 5` | Use `audio.backend = "sim"` until Phase 5. |
| Status `link.error`: `parameter tree differs` | Site and remote run different x32rm versions. Install the same version on both. |
| `link.error`: MAC or hello errors | `X32RM_LINK_PSK` differs between site and remote. |
| Remote: `media.audio_streams` 0 and `media.meters` false | UDP from the site does not arrive. The site sends to the address the remote's hello packets come from; check WireGuard `AllowedIPs` on both peers. |
| Remote: playback errors on `hw:...` | Check the device with `aplay -l`; the X32 must be in USB card mode; `media.card_rate` must match the X32 rate. |
| Remote: `x32.up` false | Check `link.x32` (IP and port 10023) and that the X32 is on the same LAN. |
| `SCHED_FIFO …: Operation not permitted` | The service needs `LimitRTPRIO` (in the unit file), or set `audio.rt.priority = 0`. |
