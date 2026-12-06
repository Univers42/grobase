#!/usr/bin/env bash
# **************************************************************************** #
#                                                                              #
#  h6-dp2-firewall.sh — the host fence around plane 2 (H6, ADR 0089 RM4–RM7)   #
#                                                                              #
#  Plane 2 (data-plane-external) leaves the host only through the bridge       #
#  br-dp2. Its dial guard is the first wall; this is the second, so a guard    #
#  hole still dies here, and a drop here with no guard log line is the signal  #
#  that the guard has a hole.                                                  #
#                                                                              #
#   up     build H6-DP2 (forward, jumped first from DOCKER-USER) and           #
#          H6-DP2-IN (host INPUT) atomically; v6 drops everything from br-dp2. #
#   down   delete the jumps and the chains (every rule tagged `h6-dp2`).       #
#   check  exit 0 only when both chains and first-position jumps exist;        #
#          prints per-rule counters.                                           #
#                                                                              #
#  Env: DP2_WAN_IP (required for up: the hairpin to our own port-forwards,     #
#  RM6), DP2_RESOLVERS (default "1.1.1.1 9.9.9.9"), DP2_UPLINK (default: the   #
#  dev of the route to 1.1.1.1), DP2_EXTRA_DENY (more CIDRs, e.g. the LAN and  #
#  tailnet addresses), DP2_BRIDGE (default br-dp2). Re-running `up` is a no-op #
#  in effect: the chain is redeclared, never appended to.                      #
#                                                                              #
# **************************************************************************** #
set -euo pipefail

BRIDGE="${DP2_BRIDGE:-br-dp2}"
IPT="${DP2_IPTABLES:-iptables}"
IPT6="${DP2_IP6TABLES:-ip6tables}"
CHAIN=H6-DP2
CHAIN_IN=H6-DP2-IN
TAG=h6-dp2

# RM4: everything that is not the public internet.
DENY_CIDRS=(0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 169.254.0.0/16
  172.16.0.0/12 192.168.0.0/16 224.0.0.0/4 240.0.0.0/4)

die() {
  printf 'h6-dp2-firewall: %s\n' "$1" >&2
  exit 1
}

is_ipv4() {
  local ip="$1" octet
  [[ "$ip" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || return 1
  IFS=. read -r -a parts <<<"$ip"
  for octet in "${parts[@]}"; do
    ((10#$octet <= 255)) || return 1
  done
}

is_cidr4() {
  local addr="${1%/*}" bits="${1#*/}"
  is_ipv4 "$addr" || return 1
  [[ "$1" != */* ]] && return 0
  [[ "$bits" =~ ^[0-9]{1,2}$ ]] && ((10#$bits <= 32))
}

default_uplink() {
  local route
  route="$(ip -4 route get 1.1.1.1 2>/dev/null)" || return 1
  [[ "$route" =~ dev\ ([^ ]+) ]] && printf '%s\n' "${BASH_REMATCH[1]}"
}

forward_rules() {
  local cidr resolver proto
  for cidr in "${DENY_CIDRS[@]}" "$WAN_IP/32" "${EXTRA[@]}"; do
    printf -- '-A %s -d %s -m comment --comment "%s deny %s" -j DROP\n' \
      "$CHAIN" "$cidr" "$TAG" "$cidr"
  done
  for resolver in "${RESOLVERS[@]}"; do
    for proto in udp tcp; do
      printf -- '-A %s -d %s -p %s --dport 53 -m comment --comment "%s resolver" -j ACCEPT\n' \
        "$CHAIN" "$resolver" "$proto" "$TAG"
    done
  done
  printf -- '-A %s -p udp --dport 53 -m comment --comment "%s deny dns" -j DROP\n' "$CHAIN" "$TAG"
  printf -- '-A %s -p tcp --dport 53 -m comment --comment "%s deny dns" -j DROP\n' "$CHAIN" "$TAG"
  printf -- '-A %s -p tcp --dport 25 -m comment --comment "%s deny smtp" -j DROP\n' "$CHAIN" "$TAG"
  printf -- '-A %s -o %s -m comment --comment "%s uplink" -j ACCEPT\n' "$CHAIN" "$UPLINK" "$TAG"
  printf -- '-A %s -m comment --comment "%s deny rest" -j DROP\n' "$CHAIN" "$TAG"
}

input_rules() {
  printf -- '-A %s -m conntrack --ctstate ESTABLISHED,RELATED -m comment --comment "%s replies" -j ACCEPT\n' \
    "$CHAIN_IN" "$TAG"
  printf -- '-A %s -m comment --comment "%s deny host" -j DROP\n' "$CHAIN_IN" "$TAG"
}

# Declaring a chain in a --noflush restore flushes only that chain, in the same
# commit as its new rules: there is no window where the chain is empty.
apply_v4() {
  {
    printf '*filter\n:%s - [0:0]\n:%s - [0:0]\n' "$CHAIN" "$CHAIN_IN"
    forward_rules
    input_rules
    printf 'COMMIT\n'
  } | "$IPT-restore" --noflush
}

apply_v6() {
  printf '*filter\n:%s - [0:0]\n-A %s -m comment --comment "%s deny v6" -j DROP\nCOMMIT\n' \
    "$CHAIN" "$CHAIN" "$TAG" | "$IPT6-restore" --noflush
}

ensure_first() {
  local tool="$1" parent="$2" target="$3"
  "$tool" -N "$parent" 2>/dev/null || true
  while "$tool" -C "$parent" -i "$BRIDGE" -m comment --comment "$TAG jump" -j "$target" 2>/dev/null; do
    "$tool" -D "$parent" -i "$BRIDGE" -m comment --comment "$TAG jump" -j "$target"
  done
  "$tool" -I "$parent" 1 -i "$BRIDGE" -m comment --comment "$TAG jump" -j "$target"
}

remove_jump() {
  local tool="$1" parent="$2" target="$3"
  while "$tool" -C "$parent" -i "$BRIDGE" -m comment --comment "$TAG jump" -j "$target" 2>/dev/null; do
    "$tool" -D "$parent" -i "$BRIDGE" -m comment --comment "$TAG jump" -j "$target"
  done
}

remove_chain() {
  local tool="$1" chain="$2"
  "$tool" -F "$chain" 2>/dev/null || return 0
  "$tool" -X "$chain"
}

jump_is_first() {
  local tool="$1" parent="$2" target="$3" first
  first="$("$tool" -S "$parent" 2>/dev/null | sed -n 2p)"
  [[ "$first" == *"-i $BRIDGE "* && "$first" == *"-j $target"* ]]
}

cmd_up() {
  WAN_IP="${DP2_WAN_IP:-}"
  is_ipv4 "$WAN_IP" || die "DP2_WAN_IP must be the host's public IPv4 (RM6: never ship with the hairpin unknown)"
  read -r -a RESOLVERS <<<"${DP2_RESOLVERS:-1.1.1.1 9.9.9.9}"
  read -r -a EXTRA <<<"${DP2_EXTRA_DENY:-}"
  local entry
  for entry in "${RESOLVERS[@]}"; do is_ipv4 "$entry" || die "bad resolver: $entry"; done
  for entry in "${EXTRA[@]}"; do is_cidr4 "$entry" || die "bad DP2_EXTRA_DENY entry: $entry"; done
  UPLINK="${DP2_UPLINK:-$(default_uplink)}" || die "no uplink: set DP2_UPLINK"
  [[ -n "$UPLINK" ]] || die "no uplink: set DP2_UPLINK"
  apply_v4
  apply_v6
  ensure_first "$IPT" DOCKER-USER "$CHAIN"
  ensure_first "$IPT" INPUT "$CHAIN_IN"
  ensure_first "$IPT6" FORWARD "$CHAIN"
  ensure_first "$IPT6" INPUT "$CHAIN"
  printf 'h6-dp2-firewall: up (bridge %s, uplink %s)\n' "$BRIDGE" "$UPLINK"
}

cmd_down() {
  remove_jump "$IPT" DOCKER-USER "$CHAIN"
  remove_jump "$IPT" INPUT "$CHAIN_IN"
  remove_jump "$IPT6" FORWARD "$CHAIN"
  remove_jump "$IPT6" INPUT "$CHAIN"
  remove_chain "$IPT" "$CHAIN"
  remove_chain "$IPT" "$CHAIN_IN"
  remove_chain "$IPT6" "$CHAIN"
  printf 'h6-dp2-firewall: down\n'
}

cmd_check() {
  local rc=0 spec tool parent target
  for spec in "$IPT DOCKER-USER $CHAIN" "$IPT INPUT $CHAIN_IN" "$IPT6 FORWARD $CHAIN" "$IPT6 INPUT $CHAIN"; do
    read -r tool parent target <<<"$spec"
    if jump_is_first "$tool" "$parent" "$target"; then
      printf 'ok   %s %s -> %s first\n' "$tool" "$parent" "$target"
    else
      printf 'MISS %s %s -> %s not first\n' "$tool" "$parent" "$target"
      rc=1
    fi
  done
  "$IPT" -L "$CHAIN" -v -n -x 2>/dev/null || rc=1
  "$IPT" -L "$CHAIN_IN" -v -n -x 2>/dev/null || rc=1
  "$IPT6" -L "$CHAIN" -v -n -x 2>/dev/null || rc=1
  return "$rc"
}

case "${1:-}" in
  up) cmd_up ;;
  down) cmd_down ;;
  check) cmd_check ;;
  *) die "usage: $0 up|down|check" ;;
esac
