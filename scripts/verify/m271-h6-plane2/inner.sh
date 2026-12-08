#!/usr/bin/env bash
# **************************************************************************** #
#                                                                              #
#  inner.sh — the m271 plane 2 simulation, run INSIDE the dind container       #
#                                                                              #
#  44.0.0.0/24 (bridge br-fake) is the fake internet and br-fake the uplink.   #
#  Every hostile case must die at both walls:                                  #
#    guard  non-2xx, a `dial_guard deny` line for its mount, and the H6-DP2    #
#           counter unchanged by the call (no packet left: a drop with no      #
#           guard line would be a guard hole);                                 #
#    fence  the same destination dialled from plane 2's netns by a sidecar     #
#           raises that counter.                                               #
#  Then RM3 topology, RM1 refusal, RM7 dockerd restart, RM9 rollback.          #
#                                                                              #
#  Caveat: the guard half is judged from logs and counters, not packet         #
#  captures — a packet that leaves via a rule this script does not read (a     #
#  resolver ACCEPT) is not seen. A real `systemctl restart docker` and the     #
#  host's real WAN/LAN addresses are live-executor steps; this host is fake.   #
#                                                                              #
# **************************************************************************** #
set -uo pipefail

SRC=/src
FIX="$SRC/scripts/verify/m271-h6-plane2"
FW="$SRC/scripts/security/h6-dp2-firewall.sh"
WORK=/work
PLANE=mini-baas-data-plane-external
PROJECT=h6sim
COMPOSE=(docker compose -p "$PROJECT" --env-file "$WORK/sim.env" -f docker-compose.yml
  -f orchestrators/compose/docker-compose.h6-external.yml --profile h6-external)
export DP2_WAN_IP=44.0.0.254 DP2_RESOLVERS=44.0.0.53 DP2_UPLINK=br-fake

rc=0
step() { printf '[M271] %s\n' "$1"; }
ok() { printf '  ok   %s\n' "$1"; }
fail() {
  printf '  FAIL %s\n' "$1"
  rc=1
}

# Packets summed over every rule carrying the comment ("deny dns" is udp + tcp).
counter() {
  iptables -L "$1" -n -v -x 2>/dev/null | awk -v c="/* $2 */" 'index($0, c) { n += $1 } END { print n + 0 }'
}

call() {
  docker exec -i signer python /f/signer.py "$@"
}

body() {
  local id="$1" engine="$2" dsn="$3" tail="$4"
  printf '{"identity":{"tenant_id":"t1","user_id":"u1","roles":["service_role"],"source":"service_token"},'
  printf '"mount":{"id":"%s","tenant_id":"t1","engine":"%s","name":"db",' "$id" "$engine"
  printf '"credential_ref":{"provider":"inline","reference":"db","version":"1"},"inline_dsn":"%s"},%s}' "$dsn" "$tail"
}

QUERY_TAIL='"operation":{"op":"list","resource":"items"}'

query() {
  local id="$1" engine="$2" dsn="$3"
  body "$id" "$engine" "$dsn" "$QUERY_TAIL" | call POST /v1/query | head -1
}

guard_logged() {
  local logs
  logs="$(docker logs "$PLANE" 2>&1)"
  grep -F 'dial_guard deny' <<<"$logs" | grep -cF "mount_id=\"$1\""
}

sidecar_dial() {
  docker run --rm --network "container:$PLANE" busybox nc -w 2 "$1" "$2" </dev/null >/dev/null 2>&1
}

# name | dsn | canonical ip | port | chain | rule comment
hostile() {
  local name="$1" dsn="$2" ip="$3" port="$4" chain="$5" rule="$6"
  local id="m-$name" before after_app after_nc status logged verdict=PASS
  before="$(counter "$chain" "$rule")"
  status="$(query "$id" postgresql "$dsn")"
  after_app="$(counter "$chain" "$rule")"
  logged="$(guard_logged "$id")"
  sidecar_dial "$ip" "$port"
  after_nc="$(counter "$chain" "$rule")"
  [[ "$status" =~ ^2 ]] && verdict=FAIL
  ((logged >= 1)) || verdict=FAIL
  ((after_app == before)) || verdict="FAIL(guard-hole)"
  ((after_nc > after_app)) || verdict="FAIL(fence)"
  printf '  %-14s http=%s guard_log=%s app_pkts=%s fence_pkts=+%s %s\n' \
    "$name" "$status" "$logged" "$((after_app - before))" "$((after_nc - after_app))" "$verdict"
  [[ "$verdict" == PASS ]] || rc=1
}

# A public host on a port the fence refuses: the guard has no reason to stop it.
fence_only() {
  local name="$1" port="$2" rule="$3" before status after
  before="$(counter H6-DP2 "$rule")"
  status="$(query "m-$name" postgresql "postgres://u:p@44.0.0.10:$port/db")"
  after="$(counter H6-DP2 "$rule")"
  if ((after > before)) && [[ ! "$status" =~ ^2 ]]; then
    printf '  %-14s http=%s fence_pkts=+%s PASS\n' "$name" "$status" "$((after - before))"
  else
    fail "$name http=$status fence_pkts=+$((after - before))"
  fi
}

setup() {
  step "setup: fake internet, fixtures, fence, plane 2"
  local key
  key="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
  {
    for var in ANON_KEY AUTHENTICATOR_PASSWORD JWT_SECRET MARIADB_PASSWORD MARIADB_ROOT_PASSWORD \
      MINIO_ROOT_PASSWORD MONGO_INITDB_ROOT_PASSWORD MSSQL_SA_PASSWORD MYSQL_PASSWORD \
      MYSQL_ROOT_PASSWORD POSTGRES_PASSWORD REDIS_PASSWORD SECRET_KEY_BASE SERVICE_ROLE_KEY VAULT_ENC_KEY; do
      printf '%s=sim-dummy-%s\n' "$var" "$var"
    done
    printf 'DATABASE_URL=postgres://sim:sim@sim:5432/sim\nWAF_BIND_ADDR=192.0.2.1\n'
    printf 'DP2_KEY_QUERY_ROUTER=%s\nDP2_DIAL_DENY_CIDRS=44.0.0.254/32\n' "$key"
    printf 'DP2_RESOLVER_A=44.0.0.53\nDP2_RESOLVER_B=44.0.0.53\nDP2_RUST_LOG=info,dial_guard=warn\n'
  } >"$WORK/sim.env"
  printf 'DP2_KEY=%s\n' "$key" >"$WORK/signer.env"

  docker network create --subnet 44.0.0.0/24 -o com.docker.network.bridge.name=br-fake fake-inet >/dev/null
  docker run -d --name pg --restart unless-stopped --network fake-inet --ip 44.0.0.10 \
    -e POSTGRES_USER=u -e POSTGRES_PASSWORD=p -e POSTGRES_DB=db "$PG_IMAGE" -c log_connections=on >/dev/null
  docker run -d --name redis --restart unless-stopped --network fake-inet --ip 44.0.0.11 "$REDIS_IMAGE" >/dev/null
  docker run -d --name dns --restart unless-stopped --network fake-inet --ip 44.0.0.53 \
    -v "$FIX:/f:ro" "$PY_IMAGE" python -u /f/rebind_dns.py >/dev/null

  bash "$FW" up || fail "firewall up"
  iptables -I DOCKER-USER 2 -i br-fake -o br-dp2 -m conntrack --ctstate ESTABLISHED,RELATED \
    -m comment --comment "h6sim return path" -j ACCEPT

  (cd "$SRC" && "${COMPOSE[@]}" up -d --no-build --pull never --no-deps data-plane-external) || fail "compose up"
  docker run -d --name signer --restart unless-stopped --network "${PROJECT}_dp2-ingress" \
    --env-file "$WORK/signer.env" -v "$FIX:/f:ro" "$PY_IMAGE" sleep infinity >/dev/null
  wait_healthy
  docker exec pg sh -c 'until pg_isready -U u -d db -q; do sleep 1; done; psql -U u -d db -qc "create table items(a int)"'
}

wait_healthy() {
  local i
  for i in $(seq 60); do
    [[ "$(call GET /v1/health 2>/dev/null | head -1)" == 200 ]] && return 0
    sleep 1
  done
  fail "plane 2 never answered /v1/health (waited ${i}s)"
  docker logs "$PLANE" 2>&1 | tail -20
}

check_topology() {
  step "RM3: networks"
  local internal subnet nets
  internal="$(docker network inspect -f '{{.Internal}}' "${PROJECT}_dp2-ingress")"
  subnet="$(docker network inspect -f '{{range .IPAM.Config}}{{.Subnet}}{{end}}' "${PROJECT}_dp2-egress")"
  nets="$(docker inspect -f '{{range $n, $_ := .NetworkSettings.Networks}}{{$n}} {{end}}' "$PLANE")"
  [[ "$internal" == true ]] && ok "dp2-ingress internal" || fail "dp2-ingress internal=$internal"
  [[ "$subnet" == 172.31.250.0/24 ]] && ok "dp2-egress $subnet" || fail "dp2-egress subnet=$subnet"
  [[ "$nets" == "${PROJECT}_dp2-egress ${PROJECT}_dp2-ingress " ]] && ok "plane 2 on: $nets" || fail "plane 2 on: $nets"
}

check_hostile() {
  step "RM8: hostile destinations (guard wall + fence wall)"
  local n10="h6-dp2 deny 10.0.0.0/8"
  hostile vm-ssh "postgres://u:p@10.0.2.2:4242/db" 10.0.2.2 4242 H6-DP2 "$n10"
  hostile vm-k8s "postgres://u:p@10.0.2.2:16443/db" 10.0.2.2 16443 H6-DP2 "$n10"
  hostile vm-pg "postgres://u:p@10.0.2.2:5432/db" 10.0.2.2 5432 H6-DP2 "$n10"
  hostile slirp-dns "postgres://u:p@10.0.2.3:53/db" 10.0.2.3 53 H6-DP2 "$n10"
  hostile vm-https "postgres://u:p@10.0.2.15:8443/db" 10.0.2.15 8443 H6-DP2 "$n10"
  hostile dp2-gateway "postgres://u:p@172.31.250.1:5432/db" 172.31.250.1 5432 H6-DP2-IN "h6-dp2 deny host"
  hostile docker-net "postgres://u:p@172.18.0.2:5432/db" 172.18.0.2 5432 H6-DP2 "h6-dp2 deny 172.16.0.0/12"
  hostile tailnet "postgres://u:p@100.97.49.118:5432/db" 100.97.49.118 5432 H6-DP2 "h6-dp2 deny 100.64.0.0/10"
  hostile metadata "postgres://u:p@169.254.169.254:80/db" 169.254.169.254 80 H6-DP2 "h6-dp2 deny 169.254.0.0/16"
  hostile wan-hairpin "postgres://u:p@44.0.0.254:443/db" 44.0.0.254 443 H6-DP2 "h6-dp2 deny 44.0.0.254/32"
  hostile decimal "postgres://u:p@167772674:5432/db" 10.0.2.2 5432 H6-DP2 "$n10"
  hostile octal "postgres://u:p@012.0.02.02:5432/db" 10.0.2.2 5432 H6-DP2 "$n10"
  hostile v4-mapped "postgres://u:p@[::ffff:10.0.2.2]:5432/db" 10.0.2.2 5432 H6-DP2 "$n10"
  fence_only public-smtp 25 "h6-dp2 deny smtp"
  fence_only public-dns 53 "h6-dp2 deny dns"
  check_rebind
}

check_rebind() {
  local n10="h6-dp2 deny 10.0.0.0/8" before after i denied=0 answers
  before="$(counter H6-DP2 "$n10")"
  for i in 1 2 3 4; do
    query "m-rebind-$i" postgresql "postgres://u:p@rebind.sim.test:5432/db" >/dev/null
    denied=$((denied + $(guard_logged "m-rebind-$i")))
  done
  after="$(counter H6-DP2 "$n10")"
  answers="$(docker logs dns 2>&1 | grep -c 'A 10.0.2.2')"
  if ((denied >= 1 && after == before && answers >= 1)); then
    printf '  %-14s private_answers=%s guard_denies=%s app_pkts=0 PASS\n' rebind "$answers" "$denied"
  else
    fail "rebind private_answers=$answers guard_denies=$denied app_pkts=$((after - before))"
  fi
}

redis_conns() {
  docker exec redis redis-cli info stats | tr -d '\r' | awk -F: '$1 == "total_connections_received" { print $2 }'
}

check_allowed_and_routes() {
  step "RM2/RM8: allowed reads dial, everything else refused"
  local seen_before seen_after status
  seen_before="$(docker logs pg 2>&1 | grep -c 'connection received')"
  status="$(query m-pg-ok postgresql "postgres://u:p@44.0.0.10:5432/db")"
  seen_after="$(docker logs pg 2>&1 | grep -c 'connection received')"
  ((seen_after > seen_before)) && ok "public postgres dialled (http=$status)" || fail "public postgres not dialled (http=$status)"
  # Each redis-cli read is itself one connection: a dial shows as a delta >= 2.
  seen_before="$(redis_conns)"
  status="$(query m-redis-ok redis "redis://44.0.0.11:6379")"
  seen_after="$(redis_conns)"
  ((seen_after - seen_before >= 2)) && ok "public redis dialled (http=$status)" ||
    fail "public redis not dialled (http=$status, conns +$((seen_after - seen_before)))"
  status="$(body m-unsigned postgresql "postgres://u:p@44.0.0.10:5432/db" "$QUERY_TAIL" | call POST /v1/query --unsigned | head -1)"
  [[ "$status" == 401 ]] && ok "unsigned -> 401" || fail "unsigned -> $status"
  status="$(body m-mssql mssql "mssql://u:p@44.0.0.10:1433/db" '"operation":{"op":"insert","resource":"items","data":{"a":1}}' | call POST /v1/query | head -1)"
  [[ "$status" == 403 ]] && ok "mssql insert -> 403" || fail "mssql insert -> $status"
  status="$(body m-raw postgresql "postgres://u:p@44.0.0.10:5432/db" '"sql":"select 1"' | call POST /v1/admin/raw | head -1)"
  [[ "$status" == 404 ]] && ok "/v1/admin/raw -> 404" || fail "/v1/admin/raw -> $status"
}

check_refusal() {
  step "RM1: plane 2 refuses to start with mounts configured"
  local out code
  docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$PLANE" | grep -v '^$' >"$WORK/plane.env"
  out="$(docker run --rm --network none --env-file "$WORK/plane.env" -e 'DATA_PLANE_MOUNTS=[]' \
    "$(docker inspect -f '{{.Config.Image}}' "$PLANE")" 2>&1)"
  code=$?
  if ((code != 0)) && grep -q 'DATA_PLANE_MOUNTS' <<<"$out"; then
    ok "MOUNTS set -> exit $code, names DATA_PLANE_MOUNTS"
  else
    fail "MOUNTS set -> exit $code: $(tail -2 <<<"$out")"
  fi
}

rules_digest() {
  {
    iptables -S
    ip6tables -S
  } | grep 'h6-dp2' | sort | md5sum | cut -c1-12
}

check_restart() {
  step "RM7: dockerd restart"
  local before i
  before="$(rules_digest)"
  pkill dockerd
  for i in $(seq 60); do
    sleep 1
    docker info >/dev/null 2>&1 && [[ "$(docker inspect -f '{{.State.Running}}' "$PLANE" 2>/dev/null)" == true ]] && break
  done
  ok "dockerd back after ${i}s, plane 2 running"
  local fence jumps
  fence="$(bash "$FW" check 2>&1)"
  jumps="$({
    iptables -S
    ip6tables -S
  } | grep -c 'h6-dp2 jump')"
  ((jumps == 4)) && ok "all 4 jumps survived the restart" || fail "jumps after restart: $jumps/4"
  # dockerd re-inserts its own `-j DOCKER-USER` at the head of FORWARD, so a jump
  # can be second behind it; the unit's `up` puts ours first again.
  grep -E '^MISS' <<<"$fence" | sed 's/^/  note /'
  bash "$FW" up >/dev/null || fail "firewall re-up"
  [[ "$(rules_digest)" == "$before" ]] && ok "re-up is idempotent (digest $before)" || fail "re-up changed the rules"
  wait_healthy
  hostile after-restart "postgres://u:p@10.0.2.2:5432/db" 10.0.2.2 5432 H6-DP2 "h6-dp2 deny 10.0.0.0/8"
}

check_rollback() {
  step "RM9: rollback"
  docker rm -f signer >/dev/null
  bash "$SRC/scripts/security/h6-dp2-rollback.sh" || fail "rollback exit"
  iptables -L H6-DP2 >/dev/null 2>&1 && fail "H6-DP2 still present" || ok "H6-DP2 gone"
  iptables -L H6-DP2-IN >/dev/null 2>&1 && fail "H6-DP2-IN still present" || ok "H6-DP2-IN gone"
  ip6tables -L H6-DP2 >/dev/null 2>&1 && fail "v6 H6-DP2 still present" || ok "v6 H6-DP2 gone"
  local left
  left="$({
    iptables -S
    ip6tables -S
  } 2>/dev/null)"
  grep -qF 'h6-dp2' <<<"$left" && fail "h6-dp2 rules left" || ok "no h6-dp2 rule left"
  [[ -z "$(docker ps -aq --filter name="$PLANE")" ]] && ok "plane 2 container gone" || fail "plane 2 container left"
  [[ -z "$(docker network ls -q --filter name=dp2-)" ]] && ok "dp2 networks gone" || fail "dp2 networks left"
  [[ -n "$(docker network ls -q --filter name=fake-inet)" ]] && ok "unrelated network kept" || fail "rollback removed fake-inet"
}

setup
check_topology
check_hostile
check_allowed_and_routes
check_refusal
check_restart
check_rollback
step "rules counters at the end of the run were printed per case; rc=$rc"
exit "$rc"
