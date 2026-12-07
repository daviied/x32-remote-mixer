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
| 1 | Workspace, CI, `sim` backend, `bench`, config, systemd unit, web UI Status page | done |
| 2 | `x32osc` parameter tree and scaling | next |
| 3–11 | X32 mode, DSP, Dante, remote role, media, web UI, FX, SQ mode, hardening | open |

The Phase 1 DSP graph is a placeholder: per input fader, mute, pan, 16 post-fader bus sends, LR, mono and a PFL solo bus. The X32 channel strip comes in Phase 4.

## I/O profiles

| `audio.io_profile` | Inputs | Dante outputs |
|---|---|---|
| `40x16` (default) | 32 channels + 8 aux | 16 routable + 2 solo |
| `32x8` | 32 channels | 8 routable + 2 solo |
| `32x2` | 32 channels | 2 routable + 2 solo |

The last two outputs always carry the solo bus (monitor) L/R. With no channel soloed, they carry main LR, like the X32 monitor. Default routing: out 1–2 main L/R, out 3 mono, then buses 1, 2, …

## Build

Rust 1.87 or later.

```sh
cargo build --release          # target/release/x32rm
cargo test --workspace
```

Windows and macOS build for development only (`sim` backend). The site and remote roles run on Linux.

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
| `x32rm bench [--seconds N] [--profile 40x16] [--rate 48000] [--block 64]` | Runs the full graph offline and prints block time (mean, p99, max) per profile and rate. |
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
| `audio.sim.source` | `tones` | `tones`, `pink`, `silence`, `file` (`audio.sim.file` = WAV) |
| `web.bind` | `["127.0.0.1:8080"]` | LAN/VPN addresses only. Never a public interface. |
| `web.password` | empty | Prefer the `X32RM_WEB_PASSWORD` environment variable. At least 8 characters. |
| `link.transport` | `wireguard` | `wireguard` (normal) or `lan`: site and remote on one LAN, no VPN, for tests. `lan` accepts only private peer addresses. |
| `link.peer`, `link.psk` | empty | Phase 6. Prefer `X32RM_LINK_PSK` for the key. |

Secrets never go in the repo. On a Pi, put them in `/etc/x32rm/x32rm.env` (mode 0600). See [system/x32rm.env.example](system/x32rm.env.example).

## Install (manual, until the Phase 11 install script)

```sh
sudo useradd --system --groups audio x32rm
sudo install -m 755 target/release/x32rm /usr/local/bin/
sudo install -d /etc/x32rm
x32rm default-config | sudo tee /etc/x32rm/config.toml
sudo install -m 600 system/x32rm.env.example /etc/x32rm/x32rm.env   # then set the password
sudo install -m 644 system/x32rm.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now x32rm
```

## Web UI

- Served by `x32rm` from files embedded in the binary.
- Password login. Session cookie (12 h). 5 failed logins from one address lock it for 15 min.
- Installable (PWA) when you open it through an HTTPS reverse proxy. The proxy must set `X-Forwarded-Proto: https`, so the cookie gets the `Secure` flag.

## Troubleshooting

| Problem | Fix |
|---|---|
| `web password is not set` | Set `X32RM_WEB_PASSWORD` (8+ characters). |
| `web bind 0.0.0.0:8080: …` | The port is in use, or the address is not on this machine. |
| Status shows `backend Dante comes in Phase 5` | Use `audio.backend = "sim"` until Phase 5. |
| `SCHED_FIFO …: Operation not permitted` | The service needs `LimitRTPRIO` (in the unit file), or set `audio.rt.priority = 0`. |
