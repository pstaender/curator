#!/usr/bin/env bash
# curator installer (example for Ubuntu / Linux Mint and other apt + systemd systems).
#
# Turns a user account (default: the current one) into a media center account:
#   - installs the system packages, MakeMKV (scripts/setup.sh) and the kiosk compositor "cage",
#   - builds curator and installs it to /opt/curator (owned by root, read-only),
#   - adds a login session "curator" (cage runs only the media center: no desktop, panels,
#     app menu, Alt+Tab or notifications) and makes it this account's default session,
#   - runs the admin panel as a systemd user service on port 8787 (reachable from the home
#     network; port/address: admin-server.json, see README), also while nobody is logged in.
#   - with the firewall (ufw) on: asks whether to open the admin panel's and AirPlay's ports,
#     for the local network or any network (scripts/firewall.sh; otherwise it shows the
#     commands at the end).
#
# Recommended: a separate account without admin rights for the media center, e.g.
#   sudo adduser tv && scripts/install.sh --user tv     (run from your own admin account)
#
# After the next login this account shows only the media center. Quitting it (Ctrl+Q) ends
# the session and returns to the login screen. Other accounts are not changed; the regular
# desktop stays selectable at the login screen (session menu), e.g. to run scripts/uninstall.sh.
#
# Usage:  scripts/install.sh [--user NAME] [--yes] [--no-makemkv] [--skip-packages] [--update]
#   --user NAME      the media center account (default: the current user); building and
#                    sudo happen as the current user
#   --yes            don't ask for confirmation (with ufw on: opens the admin panel's and
#                    AirPlay's ports for the local network without asking)
#   --no-makemkv     no Blu-ray support (don't build MakeMKV)
#   --skip-packages  don't run scripts/setup.sh (packages and MakeMKV are already installed)
#   --update         only rebuild and replace the installed media center, website window and
#                    admin panel (no packages, MakeMKV, Rust/Bun installs, questions or
#                    session changes); needs an existing installation, cargo and bun
#
# Undo with scripts/uninstall.sh.

set -euo pipefail

PREFIX=/opt/curator
SESSION_NAME=curator
SESSION_FILE=/usr/share/wayland-sessions/$SESSION_NAME.desktop
STATE_FILE=$PREFIX/install-state
SERVICE_NAME=curator-admin.service
# curator was called "familynovice": an installation under the old name is taken over
# (its settings and data folders are renamed by the programs themselves on first start).
OLD_PREFIX=/opt/familynovice
OLD_STATE_FILE=$OLD_PREFIX/install-state
OLD_SESSION_NAME=familynovice
OLD_SESSION_FILE=/usr/share/wayland-sessions/$OLD_SESSION_NAME.desktop
OLD_SERVICE_NAME=familynovice-admin.service
OLD_REMOTE_RULE=/etc/udev/rules.d/70-familynovice-remote.rules
NEW_REMOTE_RULE=/etc/udev/rules.d/70-curator-remote.rules
REMOTE_POWER_RULE=/etc/udev/rules.d/71-curator-remote-power.rules
KIOSK_PACKAGES=(cage xwayland)

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STAGING="${XDG_CACHE_HOME:-$HOME/.cache}/curator/build/install"

info() { printf '\n\033[1;34m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[1;33mwarning: %s\033[0m\n' "$*" >&2; }
die() { printf '\033[1;31merror: %s\033[0m\n' "$*" >&2; exit 1; }

ASSUME_YES=0
WITH_MAKEMKV=1
SETUP_ARGS=()
SKIP_PACKAGES=0
UPDATE=0
TARGET_USER="$USER"
while [[ $# -gt 0 ]]; do
    arg="$1"
    shift
    case "$arg" in
        --user) [[ $# -gt 0 ]] || die "--user needs a name"; TARGET_USER="$1"; shift ;;
        --yes) ASSUME_YES=1 ;;
        --no-makemkv) WITH_MAKEMKV=0; SETUP_ARGS+=(--no-makemkv) ;;
        --skip-packages) SKIP_PACKAGES=1 ;;
        --update) UPDATE=1; SKIP_PACKAGES=1; ASSUME_YES=1 ;;
        -h | --help) sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) die "unknown option: $arg (try --help)" ;;
    esac
done

# ---------------------------------------------------------------------------- checks

[[ $EUID -ne 0 ]] || die "run this as a normal user, not as root (it uses sudo where needed)"
command -v apt-get >/dev/null || die "this example installer needs an apt-based system (Ubuntu, Mint, Debian)"
command -v systemctl >/dev/null || die "systemd is required"
command -v busctl >/dev/null || die "busctl (systemd) is required"

TARGET_HOME="$(getent passwd "$TARGET_USER" | cut -d: -f6 || true)"
[[ -n $TARGET_HOME && -d $TARGET_HOME ]] || die "user '$TARGET_USER' doesn't exist (create it with: sudo adduser $TARGET_USER)"
TARGET_UID="$(id -u "$TARGET_USER")"
[[ $TARGET_UID -ge 1000 ]] || die "'$TARGET_USER' is a system account"
if [[ $TARGET_USER == "$USER" ]]; then
    UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
else
    UNIT_DIR="$TARGET_HOME/.config/systemd/user"
fi

# Commands as the media center account: directly if we are it, otherwise via sudo.
as_target() {
    if [[ $TARGET_USER == "$USER" ]]; then "$@"; else sudo -u "$TARGET_USER" -- "$@"; fi
}
target_systemctl() {
    if [[ $TARGET_USER == "$USER" ]]; then
        systemctl --user "$@"
    else
        sudo systemctl --user --machine="$TARGET_USER@" "$@"
    fi
}

# Taking over an installation under the old name: its state file counts as ours.
if [[ ! -f $STATE_FILE && -f $OLD_STATE_FILE ]]; then
    TAKE_OVER_OLD=1
    PREVIOUS_STATE=$OLD_STATE_FILE
else
    TAKE_OVER_OLD=0
    PREVIOUS_STATE=$STATE_FILE
fi
if [[ -f $PREVIOUS_STATE ]] && ! grep -qx "INSTALL_USER=$TARGET_USER" "$PREVIOUS_STATE"; then
    die "curator is already installed for another user ($(grep '^INSTALL_USER=' "$PREVIOUS_STATE" | cut -d= -f2)). Run scripts/uninstall.sh first."
fi

if [[ $UPDATE -eq 1 ]]; then
    [[ -f $PREVIOUS_STATE ]] || die "--update: curator isn't installed yet (run scripts/install.sh without --update)"
    for tool in cargo bun; do
        command -v "$tool" >/dev/null || [[ -x $HOME/.$tool/bin/$tool ]] ||
            die "--update: $tool is missing (run scripts/install.sh without --update)"
    done
fi

DISPLAY_MANAGER="$(basename "$(readlink -f /etc/systemd/system/display-manager.service 2>/dev/null || true)" .service)"

[[ $UPDATE -eq 1 ]] || cat <<EOF

This turns the account '$TARGET_USER' into a media center account:

  * After the next login, '$TARGET_USER' sees only the media center (no desktop, no other apps).
  * Admin panel (for parents): http://127.0.0.1:8787/ on this computer, or from other
    devices in the home network at http://<this computer's IP>:8787/.
  * Installs to $PREFIX, $SESSION_FILE and $UNIT_DIR/$SERVICE_NAME.
  * No personal files are changed. Undo with scripts/uninstall.sh.
EOF
if [[ $UPDATE -eq 0 ]] && grep -qxE 'sudo|admin|wheel' <<<"$(id -nG "$TARGET_USER" | tr ' ' '\n')"; then
    cat <<EOF

  ! '$TARGET_USER' is an administrator (sudo). For children, use a separate account without
    admin rights ('sudo adduser tv', then 'scripts/install.sh --user tv'), and give it a
    strong password, even with automatic login.
EOF
fi
case "$DISPLAY_MANAGER" in
    gdm | gdm3 | lightdm) ;;
    *) [[ $UPDATE -eq 1 ]] || warn "display manager '${DISPLAY_MANAGER:-unknown}': choose the session 'curator' once at the login screen; it should be remembered." ;;
esac
if [[ $ASSUME_YES -eq 0 ]]; then
    echo
    read -r -p "Continue? Type 'yes': " answer
    [[ $answer == yes ]] || die "cancelled"
fi

sudo -v # ask for the password once, up front

# ---------------------------------------------------------------------------- packages

if [[ $SKIP_PACKAGES -eq 0 ]]; then
    "$REPO/scripts/setup.sh" "${SETUP_ARGS[@]}"
fi
if [[ $UPDATE -eq 0 ]]; then
    info "Installing the kiosk compositor (${KIOSK_PACKAGES[*]})"
    sudo apt-get install -y "${KIOSK_PACKAGES[@]}"
fi
# VLC's window in the kiosk (Wayland). Also on --update: older installations don't have it.
if ! dpkg -s qtwayland5 >/dev/null 2>&1; then
    info "Installing Wayland support for VLC (qtwayland5)"
    sudo apt-get install -y qtwayland5
fi
# AirPlay (UxPlay), also on --update. Only installed: it runs while switched on on the TV.
if ! dpkg -s uxplay >/dev/null 2>&1; then
    info "Installing the AirPlay receiver (uxplay)"
    sudo apt-get install -y uxplay gstreamer1.0-plugins-good gstreamer1.0-plugins-bad avahi-daemon
fi

if ! command -v cargo >/dev/null && [[ -x $HOME/.cargo/bin/cargo ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! command -v cargo >/dev/null; then
    info "Installing Rust (rustup, for this user)"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! command -v bun >/dev/null && [[ -x $HOME/.bun/bin/bun ]]; then
    export PATH="$HOME/.bun/bin:$PATH"
fi
if ! command -v bun >/dev/null; then
    info "Installing Bun (for this user)"
    curl -fsSL https://bun.sh/install | bash
    export PATH="$HOME/.bun/bin:$PATH"
fi

# ---------------------------------------------------------------------------- build

info "Building the media center and the website window"
cargo build --release --workspace --manifest-path "$REPO/Cargo.toml"

info "Preparing the admin panel"
rm -rf "$STAGING"
mkdir -p "$STAGING/bin" "$STAGING/admin"
cp "$REPO/target/release/curator" "$REPO/target/release/curator-web" "$STAGING/bin/"
cp "$(command -v bun)" "$STAGING/bin/bun" # own copy: the service doesn't depend on ~/.bun
cp -r "$REPO/admin/src" "$REPO/admin/package.json" "$REPO/admin/bun.lock" "$REPO/admin/tsconfig.json" "$STAGING/admin/"
# The TV / radio list and logos (admin/src/channels.ts and broadcast.ts read ../../assets).
mkdir -p "$STAGING/assets"
cp -r "$REPO/assets/broadcast" "$STAGING/assets/"
(cd "$STAGING/admin" && "$STAGING/bin/bun" install --production --frozen-lockfile)

# Session: cage shows one fullscreen app at a time (the newest on top: players and the
# website window cover the media center and it comes back when they close).
# -s keeps Ctrl+Alt+F1…F6 working (those consoles ask for a password).
cat >"$STAGING/bin/curator-session" <<'EOF'
#!/bin/sh
# Started by the display manager for the "curator" session (see scripts/install.sh).
# Keyboard layout of the system (cage doesn't read the desktop's settings).
if [ -r /etc/default/keyboard ]; then
    . /etc/default/keyboard
    export XKB_DEFAULT_LAYOUT="${XKB_DEFAULT_LAYOUT:-$XKBLAYOUT}"
    export XKB_DEFAULT_VARIANT="${XKB_DEFAULT_VARIANT:-$XKBVARIANT}"
    export XKB_DEFAULT_MODEL="${XKB_DEFAULT_MODEL:-$XKBMODEL}"
    export XKB_DEFAULT_OPTIONS="${XKB_DEFAULT_OPTIONS:-$XKBOPTIONS}"
fi
# No desktop handles the volume keys here: the media center does (src/volume.rs).
export CURATOR_KIOSK=1
# Logs: journalctl -t curator
if command -v systemd-cat >/dev/null; then
    exec systemd-cat -t curator -- cage -s -- /opt/curator/bin/curator-kiosk
fi
exec cage -s -- /opt/curator/bin/curator-kiosk
EOF

# Inside cage: restart the media center if it crashes. Quitting normally (exit code 0) ends
# the session; five crashes in a row (each within a minute) end it too, back to the login screen.
cat >"$STAGING/bin/curator-kiosk" <<'EOF'
#!/bin/sh
# cage 0.1.5 segfaults as soon as an X11 program closes, ending the whole session. Without
# DISPLAY, programs use Wayland.
unset DISPLAY
# $PPID is cage: once it is gone (session ended), stop instead of starting the media center
# into whatever display comes next (it would run twice, hidden from the admin panel).
crashes=0
while :; do
    kill -0 "$PPID" 2>/dev/null || exit 0
    started=$(date +%s)
    /opt/curator/bin/curator && exit 0
    code=$?
    [ $(($(date +%s) - started)) -gt 60 ] && crashes=0
    crashes=$((crashes + 1))
    echo "curator exited with code $code (crash $crashes)" >&2
    [ "$crashes" -ge 5 ] && exit "$code"
    sleep $((crashes * 2))
done
EOF
chmod 755 "$STAGING/bin/"*

# ---------------------------------------------------------------------------- install

info "Installing to $PREFIX"
# Keep the session settings from before the FIRST installation, so uninstall restores them.
USER_PATH="$(busctl call org.freedesktop.Accounts /org/freedesktop/Accounts org.freedesktop.Accounts FindUserByName s "$TARGET_USER" | sed 's/^o "\(.*\)"$/\1/')"
get_prop() {
    busctl get-property org.freedesktop.Accounts "$USER_PATH" org.freedesktop.Accounts.User "$1" | sed 's/^s "\(.*\)"$/\1/'
}
if [[ -f $PREVIOUS_STATE ]]; then
    cp "$PREVIOUS_STATE" "$STAGING/install-state"
else
    {
        echo "INSTALL_USER=$TARGET_USER"
        echo "INSTALL_HOME=$TARGET_HOME"
        echo "UNIT_DIR=$UNIT_DIR"
        echo "PREV_SESSION=$(get_prop Session)"
        echo "PREV_XSESSION=$(get_prop XSession)"
        echo "PREV_SESSION_TYPE=$(get_prop SessionType)"
        echo "PREV_LINGER=$(loginctl show-user "$TARGET_USER" -p Linger --value 2>/dev/null || echo no)"
    } >"$STAGING/install-state"
fi

sudo rm -rf "$PREFIX.new"
sudo cp -r "$STAGING" "$PREFIX.new"
sudo chown -R root:root "$PREFIX.new"
sudo chmod -R u=rwX,go=rX "$PREFIX.new"
sudo rm -rf "$PREFIX.old"
[[ -d $PREFIX ]] && sudo mv "$PREFIX" "$PREFIX.old"
sudo mv "$PREFIX.new" "$PREFIX"
sudo rm -rf "$PREFIX.old"

info "Adding the login session '$SESSION_NAME'"
sudo tee "$SESSION_FILE" >/dev/null <<EOF
[Desktop Entry]
Name=curator
Comment=Family media center (only the media center, no desktop)
Exec=$PREFIX/bin/curator-session
Type=Application
DesktopNames=curator
EOF

# The installation under the old name: its session, admin service and remote rule go (the
# admin service before the new one starts: same port).
SESSION_WAS_OLD=0
if [[ $TAKE_OVER_OLD -eq 1 || -d $OLD_PREFIX ]]; then
    info "Taking over the installation under the old name (familynovice → curator)"
    [[ $(get_prop Session) == "$OLD_SESSION_NAME" || $(get_prop XSession) == "$OLD_SESSION_NAME" ]] && SESSION_WAS_OLD=1
    target_systemctl disable --now "$OLD_SERVICE_NAME" 2>/dev/null || true
    as_target rm -f "$UNIT_DIR/$OLD_SERVICE_NAME"
    target_systemctl daemon-reload || true
    sudo rm -f "$OLD_SESSION_FILE"
    if [[ -f $OLD_REMOTE_RULE ]]; then
        sudo sed 's/familynovice/curator/g' "$OLD_REMOTE_RULE" | sudo tee "$NEW_REMOTE_RULE" >/dev/null
        sudo rm -f "$OLD_REMOTE_RULE"
        sudo udevadm control --reload-rules || true
    fi
    sudo rm -rf "$OLD_PREFIX"
fi

# A remote set up before the power setting existed: see scripts/remote-access.sh.
if [[ -f $NEW_REMOTE_RULE && ! -f $REMOTE_POWER_RULE ]]; then
    info "Handing the remote's power key to the media center"
    {
        echo "# curator: logind ignores the power keys of these remotes (scripts/remote-access.sh)."
        grep '^SUBSYSTEM' "$NEW_REMOTE_RULE" | sed 's/TAG+="uaccess"/TAG-="power-switch"/'
    } | sudo tee "$REMOTE_POWER_RULE" >/dev/null
    sudo udevadm control --reload-rules || true
    sudo udevadm trigger --action=change --subsystem-match=input || true
fi

# An update keeps the account's session choice (maybe changed on purpose since), unless it
# was the session under the old name, which is gone now.
if [[ $UPDATE -eq 0 || $SESSION_WAS_OLD -eq 1 ]]; then
    info "Making '$SESSION_NAME' the default session of '$TARGET_USER'"
    # AccountsService is read by GDM (Session) and LightDM (XSession).
    accounts_set() {
        sudo busctl call org.freedesktop.Accounts "$USER_PATH" org.freedesktop.Accounts.User "$1" s "$2"
    }
    accounts_set SetSession "$SESSION_NAME"
    accounts_set SetXSession "$SESSION_NAME"
    accounts_set SetSessionType wayland || true
fi

info "Starting the admin panel as a user service of '$TARGET_USER'"
# Keep the account's services (admin panel) running without a login, so parents can set
# things up; this also starts its service manager now.
sudo loginctl enable-linger "$TARGET_USER"
for _ in $(seq 20); do
    systemctl is-active --quiet "user@$TARGET_UID.service" && break
    sleep 0.5
done
as_target mkdir -p "$UNIT_DIR"
as_target tee "$UNIT_DIR/$SERVICE_NAME" >/dev/null <<EOF
[Unit]
Description=curator admin panel

[Service]
WorkingDirectory=$PREFIX/admin
Environment=NODE_ENV=production
# No transpiler cache outside our folders.
Environment=BUN_RUNTIME_TRANSPILER_CACHE_PATH=0
ExecStart=$PREFIX/bin/bun src/server.ts
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF
target_systemctl daemon-reload
target_systemctl enable "$SERVICE_NAME"
target_systemctl restart "$SERVICE_NAME" ||
    warn "the admin panel didn't start: systemctl --user status $SERVICE_NAME (as '$TARGET_USER')"

# ---------------------------------------------------------------------------- firewall

# With ufw on, the admin panel and AirPlay can't be reached from other devices until their
# ports are open: ask whether to open them, and for whom (scripts/firewall.sh): only the
# local network (the ranges found now) or any network. --yes opens them for the local
# network; without a terminal, or when the answer is no, the command to do it later is
# shown at the end. --update asks nothing: it only shows the commands for ports that
# aren't open.
FIREWALL_HINTS=()
FIREWALL_FROM=local
# A setting of admin-server.json (if there is one), read as text: "port": 8787, "host": "…".
admin_setting() {
    as_target sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\{0,1\}\([^\",}[:space:]]*\).*/\1/p" \
        "$TARGET_HOME/.config/curator/admin-server.json" 2>/dev/null | head -n1 || true
}
ADMIN_PORT="$(admin_setting port)"
[[ $ADMIN_PORT =~ ^[0-9]+$ ]] || ADMIN_PORT=8787
ADMIN_HOST="$(admin_setting host)"
ask_open_port() { # kind, question, [port]
    local kind="$1" question="$2" port="${3:-}" answer=""
    "$REPO/scripts/firewall.sh" missing "$kind" || return 0 # ufw off, or already open
    local later="scripts/firewall.sh open $kind${port:+ $port} --local   (or --any)"
    if [[ $UPDATE -eq 1 ]]; then
        FIREWALL_HINTS+=("$later")
        return 0
    fi
    if [[ $ASSUME_YES -eq 1 ]]; then
        answer=yes
    elif [[ -t 0 ]]; then
        echo
        read -r -p "$question [Y/n] " answer
        answer="${answer:-yes}"
    fi
    if [[ $answer =~ ^([yY]|[yY][eE][sS]|[jJ]|[jJ][aA])$ ]]; then
        "$REPO/scripts/firewall.sh" open "$kind" ${port:+"$port"} "--$FIREWALL_FROM" || {
            warn "could not change ufw"
            FIREWALL_HINTS+=("$later")
        }
    else
        FIREWALL_HINTS+=("$later")
    fi
}
# Who may connect: asked once, before the ports (only if one of them is still closed).
ask_firewall_from() {
    local nets answer=""
    nets="$("$REPO/scripts/firewall.sh" networks | tr '\n' ' ')"
    [[ $ASSUME_YES -eq 0 && -t 0 ]] || return 0 # --yes: the local network
    cat <<EOT

The firewall (ufw) is on. Who may connect to the admin panel and AirPlay?
  1) only this local network: ${nets:-(none found: not connected?)}
     (run scripts/firewall.sh open … again if the computer moves to another network)
  2) any network (works everywhere; for a computer behind a home router, not one that
     is reachable from the internet directly)
EOT
    read -r -p "Choose 1 or 2 [1]: " answer
    [[ $answer == 2 ]] && FIREWALL_FROM=any
    return 0
}
if [[ $UPDATE -eq 0 ]] && "$REPO/scripts/firewall.sh" active &&
    { "$REPO/scripts/firewall.sh" missing admin || "$REPO/scripts/firewall.sh" missing airplay; }; then
    ask_firewall_from
fi
if "$REPO/scripts/firewall.sh" active; then
    # Not when the admin panel only listens on this computer.
    if [[ $ADMIN_HOST != 127.* && $ADMIN_HOST != localhost && $ADMIN_HOST != ::1 ]]; then
        ask_open_port admin "Open the admin panel's port $ADMIN_PORT, so parents can use it from their phone or laptop?" "$ADMIN_PORT"
    fi
    ask_open_port airplay "Open the AirPlay ports (TCP 7000, 7001, 7100; UDP 6000, 6001, 7011; mDNS 5353), so iPhones, iPads and Macs can find the TV?"
fi
firewall_hints() {
    [[ ${#FIREWALL_HINTS[@]} -gt 0 ]] || return 0
    echo
    echo "  * The firewall (ufw) blocks these from other devices; to open them:"
    printf '      %s\n' "${FIREWALL_HINTS[@]}"
}

# ---------------------------------------------------------------------------- MakeMKV key

# MakeMKV reads its key from the home of the account that plays the disc.
if [[ $UPDATE -eq 0 && $WITH_MAKEMKV -eq 1 && -t 0 ]] && ! as_target grep -qs '^app_Key' "$TARGET_HOME/.MakeMKV/settings.conf"; then
    echo
    read -r -p "MakeMKV key for Blu-rays of '$TARGET_USER' (paste it, or press Enter to skip): " key
    if [[ -n $key ]]; then
        as_target mkdir -p "$TARGET_HOME/.MakeMKV"
        printf 'app_Key = "%s"\n' "$key" | as_target tee -a "$TARGET_HOME/.MakeMKV/settings.conf" >/dev/null
    fi
fi

sleep 1
if [[ $UPDATE -eq 1 ]]; then
    if [[ $SESSION_WAS_OLD -eq 1 ]]; then
        cat <<EOF

  * Renamed familynovice → curator: the session '$TARGET_USER' runs right now is the old one.
    Log '$TARGET_USER' out and in again (or restart the computer) to start curator.
    Logs from now on: journalctl -t curator; settings: ~/.config/curator (moved over).
EOF
    fi
    cat <<EOF

$(printf '\033[1;32m')Updated.$(printf '\033[0m')

  * Admin panel: restarted ($(target_systemctl is-active "$SERVICE_NAME" 2>/dev/null || true)).
  * A running media center keeps the old version until it restarts: admin panel → Restart
    media center, or log '$TARGET_USER' out and in again.
EOF
    firewall_hints
    exit 0
fi
cat <<EOF

$(printf '\033[1;32m')Done.$(printf '\033[0m')

  * Log in as '$TARGET_USER' (log out first if logged in): the media center starts instead
    of the desktop.
    (Automatic login: in the system settings under Users / Login Window.)
  * Admin panel: http://127.0.0.1:8787/  ($(target_systemctl is-active "$SERVICE_NAME" 2>/dev/null || true))
    From other devices: $(hostname -I 2>/dev/null | awk '{printf "http://%s:8787/", $1}')
    Set the admin password on this computer first, then a PIN.
  * Remote control: run scripts/remote-access.sh once (lets the media center read the
    remote directly), then admin panel → Home screen & media → Remote → set it up.
  * Leave the media center: Ctrl+Q (ends the session, back to the login screen).
  * Back to the normal desktop for this account: pick it in the session menu of the login
    screen, or run scripts/uninstall.sh.
  * Logs: journalctl -t curator (media center), journalctl --user -u $SERVICE_NAME (admin; both as '$TARGET_USER')
EOF
firewall_hints
