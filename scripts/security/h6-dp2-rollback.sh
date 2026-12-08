#!/usr/bin/env bash
# **************************************************************************** #
#                                                                              #
#  h6-dp2-rollback.sh — remove plane 2 entirely (H6, ADR 0089 RM9)             #
#                                                                              #
#  The one way back: the plane 2 container, its two networks, the systemd      #
#  unit and the host chains. Works from compose labels with the docker CLI,    #
#  so it needs neither the env file nor the overlay. Plane 1 is untouched;     #
#  query-router only loses its dp2-ingress attachment.                         #
#                                                                              #
#  Afterwards remove docker-compose.h6-external.yml from COMPOSE_OVERRIDES,   #
#  or the next `up --profile h6-external` brings plane 2 back.                 #
#                                                                              #
# **************************************************************************** #
set -euo pipefail

SCRIPT_DIR="$(cd "${BASH_SOURCE[0]%/*}" && pwd)"
DOCKER="${DP2_DOCKER:-docker}"
UNIT=h6-dp2-firewall.service

remove_containers() {
  local -a ids
  mapfile -t ids < <("$DOCKER" ps -aq --filter label=com.docker.compose.service=data-plane-external)
  ((${#ids[@]} == 0)) && return 0
  "$DOCKER" rm -f "${ids[@]}" >/dev/null
}

remove_network() {
  local label="$1" net member
  for net in $("$DOCKER" network ls -q --filter "label=com.docker.compose.network=$label"); do
    for member in $("$DOCKER" network inspect -f '{{range $id, $c := .Containers}}{{$id}} {{end}}' "$net"); do
      "$DOCKER" network disconnect -f "$net" "$member"
    done
    "$DOCKER" network rm "$net" >/dev/null
  done
}

disable_unit() {
  command -v systemctl >/dev/null 2>&1 || return 0
  systemctl cat "$UNIT" >/dev/null 2>&1 || return 0
  systemctl disable --now "$UNIT"
}

remove_containers
remove_network dp2-ingress
remove_network dp2-egress
disable_unit
bash "$SCRIPT_DIR/h6-dp2-firewall.sh" down
printf 'h6-dp2-rollback: done; drop docker-compose.h6-external.yml from COMPOSE_OVERRIDES\n'
