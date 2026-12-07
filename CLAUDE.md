# CLAUDE.md: x32-remote-mixer

Full spec: [docs/SPEC.md](docs/SPEC.md). This file holds the working rules and the decisions made after the spec.

## Working rules
- Stop after each phase (see SPEC "Phases"). Report and wait for the user's OK.
- Report progress as short bullet lists, not paragraphs. Use ASD-STE100 style.
- Write tests with each feature. CI must pass before a phase is reported as done.
- Ask before you change the system configuration on a real machine.
- Keep README.md current: build, install, configuration, troubleshooting.
- Do not copy Behringer or Allen & Heath code, firmware or FX algorithms. Use published documents, the user's packet captures and original DSP code. Check that any open algorithm (Freeverb, zita-rev1, ...) has a license compatible with GPL-3.0-or-later.
- No Docker, no CasaOS. Native install only (overrides the user's global web-app defaults).
- Never commit secrets. Pre-shared key and web password come from the config file or environment, never the repo.
- No paid APIs.

## Real-time rules (audio thread)
- No allocation, no locks, no syscalls, no logging. Lock-free SPSC queues for parameters and meters.
- Smooth all parameter changes. Flush-to-zero at thread start (ARM FPCR.FZ, x86 MXCSR FTZ/DAZ).
- f32 for gain/mix/dynamics. f64 or SVF for EQ/HPF bands below ~200 Hz.
- Audio clock comes from the backend. Never a system timer.

## Key decisions
| Topic | Decision |
|---|---|
| Language | Rust, one Cargo workspace, one binary `x32rm` |
| License | GPL-3.0-or-later (Inferno through dc-core) |
| Repo | `daviied/x32-remote-mixer`, public |
| Platform | Linux only (Pi 5 site; Pi 4 or x86 Proxmox VM remote). Windows: `sim` backend only, for X32-Edit tests |
| Parameter model | X32 model. Site engine state is the source of truth |
| Site I/O profile | Selectable: **40 in / 16 out (default)**, 32 in / 8 out, 32 in / 2 out (fallback if the Pi 5 cannot run 40/16) |
| Solo output | Dedicated stereo Dante output pair for the solo bus (X32 monitor level/dim apply), added on top of each profile: 40/16+2, 32/8+2, 32/2+2. Solo L/R is also a source in the output routing map |
| USB audio (site) | `audio.backend`: `dante`, `usb` (any ALSA device: console X-USB, USB interface) or `dante_usb` (both at once). Normal use is one at a time. Both at once only if it does not harm DSP performance: resampling runs on its own core, measure with `bench`. `audio.clock` = `dante` (default) or `usb` picks the master; the other side is resampled by the dc-core drift loop. Input patch and output routing name the device (Dante or USB) per channel. Lands in Phase 5 |
| Link transport | `link.transport` = `wireguard` (default, over the VPN) or `lan` (same-LAN testing, no VPN). `lan` refuses a non-private peer or bind address (RFC 1918, link-local, ULA, loopback) so it is never used across the internet. Same protocol and HMAC in both. Lands in Phase 6 |
| Remote X32 | X32 Compact (16 + 1 motor faders, X-USB card) |
| VPN | Plain WireGuard. Server is at the user's house (already set up). Site and remote are both WireGuard clients. Open no ports |
| Dante I/O | `dc-core` from `daviied/dante-card`, pinned to a commit. Merge the useful parts of `X-PI` and `Inferno_VSC` (both private, GPL-3.0) into dc-core first, as separate commits in dante-card. x32rm depends on dc-core only |
| dante-card on the site Pi | x32rm uses dc-core directly. Installer still detects a dante-card install and keeps device names and cores apart |

## Dante notes (from dante-card)
- Inferno needs a unique process ID and port block per Dante device on one host. dante-card uses IDs 0, 1, 3, 4, 17+ and ports 4440, 14440, 14460, 14470, 14600+. Port 14450 is used by inferno-vsc on the Sound PC. Pick a free block for x32rm.
- dante-card real-time core: 3. Kernel args `preempt=full isolcpus=3 nohz_full=3 rcu_nocbs=3`.
- PTP: Statime (Inferno's PTPv1 fork), usrvclock socket. Inferno does not reconnect to a replaced usrvclock socket.
- ALSA: use `set_rate_near`.
