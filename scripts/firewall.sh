#!/usr/bin/env bash
# curator's ports in ufw. Network agnostic: the rules allow any source address (IPv4 and
# IPv6), so they work on every network the computer is in, whatever its address range.
# The computer is meant to sit behind a home router; on a computer that is reachable from
# the internet directly, don't open them. Nothing happens without ufw; "open" only acts
# while ufw is active.
#
#   scripts/firewall.sh open airplay       # AirPlay (UxPlay, src/airplay.rs starts it with -p)
#   scripts/firewall.sh open admin [PORT]  # the admin panel (default 8787)
#   scripts/firewall.sh close [airplay|admin|all]   # removes exactly our rules (default all)
#   scripts/firewall.sh active             # exit 0 if ufw is installed and active
#   scripts/firewall.sh missing airplay|admin       # exit 0 if ufw is active and our rules aren't there
#
# install.sh asks before "open"; uninstall.sh runs "close". Our rules carry the comments
# "curator AirPlay" / "curator admin panel"; running "open" again replaces them.
# Ports: AirPlay TCP 7000, 7001, 7100, UDP 6000, 6001, 7011 and mDNS UDP 5353 (iPhones find
# the TV through it); the admin panel's TCP port.
set -euo pipefail

info() { printf '\n\033[1;34m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[1;33mwarning: %s\033[0m\n' "$*" >&2; }
die() { printf '\033[1;31merror: %s\033[0m\n' "$*" >&2; exit 2; }

has_ufw() { command -v ufw >/dev/null 2>&1 || [[ -x /usr/sbin/ufw ]]; }
ufw() { sudo ufw "$@"; }
active() { has_ufw && ufw status 2>/dev/null | grep -q '^Status: active'; }

comment_of() {
    case "$1" in
        airplay) echo "curator AirPlay" ;;
        admin) echo "curator admin panel" ;;
        *) die "unknown: $1 (airplay or admin)" ;;
    esac
}

# The numbers of the rules with this comment, highest first (deleting from the end keeps
# the numbers of the others).
rule_numbers() {
    ufw status numbered 2>/dev/null | sed -n "s/^\[ *\([0-9]\+\)\].*# $1\$/\1/p" | sort -rn
}

close_kind() {
    local n
    for n in $(rule_numbers "$(comment_of "$1")"); do
        ufw --force delete "$n" >/dev/null
    done
}

open_kind() {
    local kind="$1" port="${2:-8787}" comment rules rule ports proto
    comment="$(comment_of "$kind")"
    case "$kind" in
        airplay) rules=("7000,7001,7100 tcp" "6000,6001,7011 udp" "5353 udp") ;;
        admin)
            [[ $port =~ ^[0-9]+$ && $port -ge 1 && $port -le 65535 ]] || die "invalid port: $port"
            rules=("$port tcp")
            ;;
    esac
    close_kind "$kind" # no duplicates when opening again
    for rule in "${rules[@]}"; do
        read -r ports proto <<<"$rule"
        # One rule each; ufw adds its IPv6 twin itself (when IPv6 is on in ufw).
        ufw allow proto "$proto" to any port "$ports" comment "$comment" >/dev/null ||
            warn "ufw refused: allow port $ports/$proto"
    done
}

cmd="${1:-}"
kind="${2:-}"
case "$cmd" in
    active) active ;;
    missing)
        active || exit 1
        [[ -z $(rule_numbers "$(comment_of "$kind")") ]]
        ;;
    open)
        [[ -n $kind ]] || die "usage: $0 open airplay|admin [PORT]"
        comment_of "$kind" >/dev/null
        if ! active; then
            echo "ufw is not active: nothing to open."
            exit 0
        fi
        info "Opening the $(comment_of "$kind" | sed 's/^curator //') port(s) in ufw"
        open_kind "$kind" "${3:-}"
        ;;
    close)
        has_ufw || exit 0
        for k in $([[ -z $kind || $kind == all ]] && echo airplay admin || echo "$kind"); do
            if [[ -n $(rule_numbers "$(comment_of "$k")") ]]; then
                info "Removing the $(comment_of "$k" | sed 's/^curator //') rules from ufw"
                close_kind "$k"
            fi
        done
        ;;
    *) die "usage: $0 open airplay|admin [PORT] | close [airplay|admin|all] | active | missing airplay|admin" ;;
esac
