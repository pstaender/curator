#!/usr/bin/env bash
# curator's ports in ufw. Who may connect:
#   --local  only the networks this computer is in right now (read from the kernel's routes
#            of its real network interfaces, plus IPv6 link-local fe80::/10). Run "open"
#            again when the computer moves to another network (other address range).
#   --any    any source address (IPv4 and IPv6): works on every network, for computers
#            behind a home router; don't use it on one reachable from the internet directly.
# Nothing happens without ufw; "open" only acts while ufw is active.
#
#   scripts/firewall.sh open airplay [--local|--any]       # AirPlay (UxPlay, started with -p)
#   scripts/firewall.sh open admin [PORT] [--local|--any]  # the admin panel (default 8787)
#   scripts/firewall.sh networks           # the local networks --local would allow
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

# The networks of the real network interfaces (those backed by a device, and the one with
# the default route): not containers' or VMs' bridges, not interfaces that are down.
# IPv4 and IPv6 prefixes from the kernel's own routes; IPv6 link-local as fe80::/10.
local_networks() {
    local default_dev line net dev
    default_dev="$(ip -o route show default 2>/dev/null | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -n1)"
    real() { [[ $1 == "$default_dev" || -e /sys/class/net/$1/device ]]; }
    {
        ip -o -4 route show scope link 2>/dev/null
        ip -o -6 route show proto kernel 2>/dev/null
    } | while read -r line; do
        [[ $line == *linkdown* || $line == *" via "* ]] && continue
        net="${line%% *}"
        dev="$(sed -n 's/.* dev \([^ ]*\).*/\1/p' <<<"$line")"
        real "$dev" || continue
        case "$net" in
            fe80:*) echo "fe80::/10" ;;
            */*) echo "$net" ;;
        esac
    done | sort -u
}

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
    local kind="$1" port="${2:-8787}" from="$3" comment rules rule ports proto net nets
    comment="$(comment_of "$kind")"
    case "$kind" in
        airplay) rules=("7000,7001,7100 tcp" "6000,6001,7011 udp" "5353 udp") ;;
        admin)
            [[ $port =~ ^[0-9]+$ && $port -ge 1 && $port -le 65535 ]] || die "invalid port: $port"
            rules=("$port tcp")
            ;;
    esac
    if [[ $from == local ]]; then
        mapfile -t nets < <(local_networks)
        [[ ${#nets[@]} -gt 0 ]] || die "no local network found (not connected?): nothing opened"
    fi
    close_kind "$kind" # no duplicates when opening again
    for rule in "${rules[@]}"; do
        read -r ports proto <<<"$rule"
        if [[ $from == any ]]; then
            # One rule; ufw adds its IPv6 twin itself (when IPv6 is on in ufw).
            ufw allow proto "$proto" to any port "$ports" comment "$comment" >/dev/null ||
                warn "ufw refused: allow port $ports/$proto"
            continue
        fi
        for net in "${nets[@]}"; do
            ufw allow from "$net" proto "$proto" to any port "$ports" comment "$comment" >/dev/null ||
                warn "ufw refused: allow from $net port $ports/$proto (IPv6 off in ufw?)"
        done
    done
}

cmd="${1:-}"
kind="${2:-}"
# --local / --any anywhere after the kind; the rest (an admin port) stays in order.
FROM=""
ARGS=()
for a in "${@:3}"; do
    case "$a" in
        --local) FROM=local ;;
        --any) FROM=any ;;
        *) ARGS+=("$a") ;;
    esac
done
case "$cmd" in
    active) active ;;
    networks) local_networks ;;
    missing)
        active || exit 1
        [[ -z $(rule_numbers "$(comment_of "$kind")") ]]
        ;;
    open)
        [[ -n $kind ]] || die "usage: $0 open airplay|admin [PORT] --local|--any"
        [[ -n $FROM ]] || die "say who may connect: --local (this network) or --any (every network)"
        comment_of "$kind" >/dev/null
        if ! active; then
            echo "ufw is not active: nothing to open."
            exit 0
        fi
        info "Opening the $(comment_of "$kind" | sed 's/^curator //') port(s) in ufw ($([[ $FROM == local ]] && echo "local network: $(local_networks | tr '\n' ' ')" || echo "any network"))"
        open_kind "$kind" "${ARGS[0]:-}" "$FROM"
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
    *) die "usage: $0 open airplay|admin [PORT] --local|--any | close [airplay|admin|all] | networks | active | missing airplay|admin" ;;
esac
