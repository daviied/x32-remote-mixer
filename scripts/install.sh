#!/usr/bin/env bash
# x32rm installer for Debian, Ubuntu and Raspberry Pi OS (x86_64 or aarch64).
#
#   sudo ./install.sh                    # latest release binary, asks for the role
#   sudo ./install.sh --build            # build from source (needs cargo)
#   sudo ./install.sh --role remote --yes
#   ./install.sh --dry-run --role site   # print what it would do, change nothing
#
# Every change to the system is printed. Boot configuration (kernel arguments) changes only
# after an explicit "yes" (or --boot-config).

set -euo pipefail

REPO="daviied/x32-remote-mixer"
PREFIX=/usr/local
ETC=/etc/x32rm
UNIT_DIR=/etc/systemd/system

ROLE=""
BUILD=0
DRY=0
YES=0
BOOT=0
VERSION="latest"

usage() {
	sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
	cat <<'EOF'
Options:
  --role site|remote   Role (default: ask)
  --build              Build from source instead of downloading a release
  --version vX.Y.Z     Release to download (default: latest)
  --yes                Accept the default answer to every question
  --boot-config        Allow kernel argument changes (site on a Raspberry Pi)
  --dry-run            Print the actions only
EOF
}

while [ $# -gt 0 ]; do
	case "$1" in
	--role) ROLE="${2:-}"; shift ;;
	--build) BUILD=1 ;;
	--version) VERSION="${2:-}"; shift ;;
	--yes | -y) YES=1 ;;
	--boot-config) BOOT=1 ;;
	--dry-run) DRY=1 ;;
	-h | --help) usage; exit 0 ;;
	*) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
	esac
	shift
done

CHANGES=()
say() { printf '\n==> %s\n' "$*"; }
note() { printf '    %s\n' "$*"; }
warn() { printf '    WARNING: %s\n' "$*" >&2; }
change() {
	CHANGES+=("$*")
	printf '    CHANGE: %s\n' "$*"
}
# Runs a command (prints it; only prints it in a dry run).
run() {
	printf '    + %s\n' "$*"
	[ "$DRY" = 1 ] || "$@"
}
# ask "question" default(y|n) -> 0 for yes
ask() {
	local q="$1" def="$2" a
	if [ "$YES" = 1 ] || [ ! -t 0 ]; then
		[ "$def" = y ]
		return
	fi
	read -r -p "    $q [$([ "$def" = y ] && echo Y/n || echo y/N)] " a || a=""
	a="${a:-$def}"
	[[ "$a" =~ ^[Yy] ]]
}
# write_file path mode owner < content
write_file() {
	local path="$1" mode="$2" owner="$3" tmp
	tmp="$(mktemp)"
	cat >"$tmp"
	if [ "$DRY" = 1 ]; then
		printf '    would write %s (%s %s):\n' "$path" "$mode" "$owner"
		sed 's/^/      | /' "$tmp"
		rm -f "$tmp"
		return
	fi
	install -m "$mode" -o "${owner%%:*}" -g "${owner##*:}" "$tmp" "$path"
	rm -f "$tmp"
	change "wrote $path"
}

# ---- checks ---------------------------------------------------------------------------

if [ "$DRY" = 0 ] && [ "$(id -u)" != 0 ]; then
	echo "run as root (sudo), or use --dry-run" >&2
	exit 1
fi
ARCH="$(uname -m)"
case "$ARCH" in
x86_64 | aarch64) ;;
*) echo "unsupported architecture: $ARCH (x86_64 or aarch64)" >&2; exit 1 ;;
esac
if ! command -v apt-get >/dev/null; then
	echo "this installer needs a Debian-based system (apt-get)" >&2
	exit 1
fi
MODEL="$(tr -d '\0' 2>/dev/null </proc/device-tree/model || true)"
IS_PI5=0
[[ "$MODEL" == *"Raspberry Pi 5"* ]] && IS_PI5=1
say "System: $ARCH ${MODEL:-(no device-tree model)}"

if [ -z "$ROLE" ]; then
	if [ "$YES" = 1 ] || [ ! -t 0 ]; then
		echo "--role is required without a terminal" >&2
		exit 2
	fi
	read -r -p "    Role: site (Dante engine) or remote (next to the X32)? [site/remote] " ROLE
fi
case "$ROLE" in site | remote) ;; *) echo "role must be site or remote" >&2; exit 2 ;; esac
note "role: $ROLE"

# ---- packages -------------------------------------------------------------------------

say "Packages"
PKGS=(libopus0 libasound2 ca-certificates curl)
[ "$BUILD" = 1 ] && PKGS+=(build-essential pkg-config libasound2-dev libopus-dev git)
# Debian 13 renamed libasound2 to libasound2t64.
if apt-cache show libasound2t64 >/dev/null 2>&1; then
	PKGS=("${PKGS[@]/#libasound2/libasound2t64}")
	PKGS=("${PKGS[@]/libasound2t64-dev/libasound2-dev}")
fi
run apt-get update -qq
run apt-get install -y --no-install-recommends "${PKGS[@]}"

# ---- binary ---------------------------------------------------------------------------

SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
if [ "$BUILD" = 1 ]; then
	say "Build from source"
	if [ ! -f "$SRC_DIR/Cargo.toml" ]; then
		run git clone --depth 1 "https://github.com/$REPO.git" "$TMP/src"
		SRC_DIR="$TMP/src"
	fi
	BUILDER="${SUDO_USER:-root}"
	if ! sudo -u "$BUILDER" -i bash -c 'command -v cargo' >/dev/null 2>&1; then
		echo "cargo not found for user $BUILDER. Install Rust first: https://rustup.rs" >&2
		exit 1
	fi
	run sudo -u "$BUILDER" -i bash -c "cd '$SRC_DIR' && cargo build --release -p app"
	BIN="$SRC_DIR/target/release/x32rm"
	SHARE="$SRC_DIR"
else
	say "Download release ($VERSION)"
	NAME="x32rm-linux-$ARCH"
	if [ "$VERSION" = latest ]; then
		URL="https://github.com/$REPO/releases/latest/download/$NAME.tar.gz"
	else
		URL="https://github.com/$REPO/releases/download/$VERSION/$NAME.tar.gz"
	fi
	run curl -fsSL "$URL" -o "$TMP/$NAME.tar.gz"
	run curl -fsSL "$URL.sha256" -o "$TMP/$NAME.tar.gz.sha256"
	if [ "$DRY" = 0 ]; then
		(cd "$TMP" && sha256sum -c "$NAME.tar.gz.sha256")
		tar -C "$TMP" -xzf "$TMP/$NAME.tar.gz"
	fi
	BIN="$TMP/$NAME/x32rm"
	SHARE="$TMP/$NAME"
	# Dry run: nothing was downloaded; use the files next to this script.
	if [ "$DRY" = 1 ] && [ -d "$SRC_DIR/system" ]; then
		SHARE="$SRC_DIR"
		[ -x "$SRC_DIR/target/release/x32rm" ] && BIN="$SRC_DIR/target/release/x32rm"
	fi
fi
run install -m 0755 "$BIN" "$PREFIX/bin/x32rm"
[ "$DRY" = 1 ] || change "installed $PREFIX/bin/x32rm"

# ---- user, config, secrets ------------------------------------------------------------

say "User and config"
if ! id x32rm >/dev/null 2>&1; then
	run useradd --system --no-create-home --home-dir /var/lib/x32rm --shell /usr/sbin/nologin --groups audio x32rm
	[ "$DRY" = 1 ] || change "created system user x32rm (group audio)"
fi
# The web UI saves the config here (temp file + rename): the group may write, the sticky
# bit keeps root's env file safe.
run install -d -m 1770 -o root -g x32rm "$ETC"

# dante-card on the same host: other Dante name and other CPU cores.
DANTE_CARD=0
if systemctl list-unit-files 2>/dev/null | grep -q '^dante-card' || [ -d /etc/dante-card ]; then
	DANTE_CARD=1
fi
RT_CORE=3
if [ "$ROLE" = site ] && [ "$DANTE_CARD" = 1 ]; then
	RT_CORE=2
	note "dante-card found: x32rm uses Dante name \"x32rm\" and core $RT_CORE (dante-card keeps core 3)."
fi

CFG="$ETC/config.toml"
if [ -f "$CFG" ]; then
	note "$CFG exists: kept (delete it to get a new default)."
else
	PEER="" X32="" CARD=""
	if [ "$ROLE" = remote ] && [ "$YES" = 0 ] && [ -t 0 ]; then
		read -r -p "    Site address (WireGuard IP:7400): " PEER
		read -r -p "    X32 address (IP:10023): " X32
		aplay -l 2>/dev/null | grep -i 'x-usb\|xusb' && note "X-USB card found (hw:XUSB)."
		read -r -p "    X-USB ALSA device [hw:XUSB, empty = control only]: " CARD
		CARD="${CARD:-hw:XUSB}"
	fi
	if [ "$DRY" = 1 ] && [ ! -x "$PREFIX/bin/x32rm" ]; then
		DEF="$("$BIN" default-config 2>/dev/null || echo '# (default config from x32rm default-config)')"
	else
		DEF="$("$PREFIX/bin/x32rm" default-config)"
	fi
	DEF="$(printf '%s\n' "$DEF" | sed "s|^role = .*|role = \"$ROLE\"|")"
	if [ "$ROLE" = site ]; then
		if [ "$IS_PI5" = 1 ]; then
			DEF="$(printf '%s\n' "$DEF" | sed 's|^backend = "sim"|backend = "dante"|')"
		fi
		DEF="$(printf '%s\n' "$DEF" | sed "/^\[audio.rt\]/,/^\[/ s|^priority = 0|priority = 80|; s|^\[audio.rt\]|[audio.rt]\ncore = $RT_CORE|")"
	else
		DEF="$(printf '%s\n' "$DEF" | sed "s|^peer = \"\"|peer = \"$PEER\"|; s|^x32 = \"\"|x32 = \"$X32\"|; s|^card_device = \"\"|card_device = \"$CARD\"|")"
	fi
	printf '%s\n' "$DEF" | write_file "$CFG" 0660 x32rm:x32rm
	if [ "$ROLE" = remote ] && { [ -z "$PEER" ] || [ -z "$X32" ]; }; then
		warn "set link.peer (site) and link.x32 (X32) in $CFG before you start x32rm."
	fi
fi

ENVF="$ETC/x32rm.env"
if [ -f "$ENVF" ]; then
	note "$ENVF exists: kept."
else
	PW="" PSK=""
	if [ "$YES" = 0 ] && [ -t 0 ] && [ "$DRY" = 0 ]; then
		read -r -s -p "    Web UI password (8+ characters): " PW; echo
		read -r -s -p "    Link pre-shared key (16+ characters, the same on site and remote): " PSK; echo
	fi
	[ -n "$PW" ] || warn "no web password set: edit $ENVF before you start x32rm."
	[ -n "$PSK" ] || warn "no link key set: edit $ENVF (X32RM_LINK_PSK)."
	printf '# x32rm secrets (root only).\nX32RM_WEB_PASSWORD=%s\nX32RM_LINK_PSK=%s\n' "$PW" "$PSK" |
		write_file "$ENVF" 0600 root:root
fi

# ---- systemd ----------------------------------------------------------------------------

say "systemd service"
write_file "$UNIT_DIR/x32rm.service" 0644 root:root <"$SHARE/system/x32rm.service"

# ---- real-time tuning (site) -----------------------------------------------------------

if [ "$ROLE" = site ]; then
	say "Real-time tuning (site)"
	if grep -q PREEMPT_RT /sys/kernel/realtime 2>/dev/null || [ "$(cat /sys/kernel/realtime 2>/dev/null)" = 1 ] || uname -v | grep -q PREEMPT_RT; then
		note "PREEMPT_RT kernel: yes"
	elif uname -v | grep -q PREEMPT_DYNAMIC; then
		note "PREEMPT_DYNAMIC kernel: add preempt=full (below)."
	else
		warn "no PREEMPT_RT / PREEMPT_DYNAMIC kernel: expect higher latency."
	fi

	if ask "Set the CPU governor to performance at boot?" y; then
		write_file "$UNIT_DIR/x32rm-cpu-performance.service" 0644 root:root <<'EOF'
[Unit]
Description=x32rm: CPU governor performance
Before=x32rm.service

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'for g in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do echo performance > "$g"; done'
RemainAfterExit=yes

[Install]
WantedBy=multi-user.target
EOF
		run systemctl enable x32rm-cpu-performance.service
	fi

	if ask "Allow real-time priority and locked memory for the audio group (limits.d)?" y; then
		write_file /etc/security/limits.d/90-x32rm.conf 0644 root:root <<'EOF'
# x32rm: real-time audio for members of the audio group (manual runs, bench).
@audio - rtprio 95
@audio - memlock unlimited
EOF
	fi

	if command -v nmcli >/dev/null && ask "Turn off WiFi power save (NetworkManager)?" y; then
		write_file /etc/NetworkManager/conf.d/90-x32rm-wifi-powersave.conf 0644 root:root <<'EOF'
# x32rm: WiFi carries the VPN; power save adds latency spikes.
[connection]
wifi.powersave = 2
EOF
	fi

	CMDLINE=""
	for f in /boot/firmware/cmdline.txt /boot/cmdline.txt; do
		[ -f "$f" ] && { CMDLINE="$f"; break; }
	done
	WANT="preempt=full isolcpus=$RT_CORE nohz_full=$RT_CORE rcu_nocbs=$RT_CORE"
	[ "$DANTE_CARD" = 1 ] && WANT="preempt=full isolcpus=2,3 nohz_full=2,3 rcu_nocbs=2,3"
	if [ -n "$CMDLINE" ]; then
		CUR="$(cat "$CMDLINE")"
		NEW="$CUR"
		for arg in $WANT; do
			key="${arg%%=*}"
			NEW="$(printf '%s' "$NEW" | sed -E "s/(^| )$key=[^ ]*//g")"
			NEW="$NEW $arg"
		done
		NEW="$(printf '%s' "$NEW" | tr -s ' ' | sed 's/^ //')"
		if [ "$NEW" = "$CUR" ]; then
			note "kernel arguments already set in $CMDLINE"
		else
			note "kernel arguments in $CMDLINE:"
			note "  now: $CUR"
			note "  new: $NEW"
			if [ "$BOOT" = 1 ] || { [ "$YES" = 0 ] && ask "Change the boot configuration (needs a reboot)?" n; }; then
				run cp "$CMDLINE" "$CMDLINE.x32rm-backup"
				printf '%s\n' "$NEW" | write_file "$CMDLINE" 0755 root:root
				note "backup: $CMDLINE.x32rm-backup. Reboot to apply."
			else
				note "not changed. Add them by hand: $WANT"
			fi
		fi
	else
		note "no Raspberry Pi cmdline.txt: add kernel arguments by hand if needed: $WANT"
	fi
	note "Network: Ethernet for Dante only, WiFi for the internet / VPN only."
fi

# ---- start ------------------------------------------------------------------------------

say "Start"
run systemctl daemon-reload
run systemctl enable x32rm.service
if [ -f "$ENVF" ] && grep -q '^X32RM_WEB_PASSWORD=.\{8,\}' "$ENVF" 2>/dev/null; then
	run systemctl restart x32rm.service
else
	note "not started: set the secrets in $ENVF, then: systemctl start x32rm"
fi

say "Done"
if [ "${#CHANGES[@]}" -gt 0 ]; then
	note "Changes:"
	for c in "${CHANGES[@]}"; do note "  - $c"; done
fi
note "Config: $CFG   Secrets: $ENVF   Logs: journalctl -u x32rm -f"
note "Web UI: set web.bind in $CFG to this host's LAN or VPN address (default 127.0.0.1:8080)."
[ "$DRY" = 1 ] && note "(dry run: nothing was changed)"
exit 0
