# x32-remote-mixer

Software mixer that copies the Behringer X32 DSP. One binary, `x32rm`, with two roles:

- **site**: Raspberry Pi 5 at the church. Dante in, X32-style mix, livestream mix out to Dante.
- **remote**: Pi 4 or x86 Linux VM next to a real X32 (Compact). The X32 is the control surface.

Control data and monitor streams go between the roles over WireGuard. Mix audio stays at the site.

Status: Phase 0 (repo and plan). Nothing to build yet.

- Spec: [docs/SPEC.md](docs/SPEC.md)
- License: GPL-3.0-or-later
