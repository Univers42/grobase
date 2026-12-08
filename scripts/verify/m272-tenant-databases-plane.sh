#!/usr/bin/env bash
# **************************************************************************** #
#                                                                              #
#  m272-tenant-databases-plane.sh — migration 096, the mount's plane column    #
#                                                                              #
#  Gate for H6 RM10 + RM15 (ADR 0089): a throwaway postgres (own internal      #
#  network, random password, removed after) holding a tenant_databases         #
#  fixture with the columns 004..094 give it, two pre-096 rows, then 094 and   #
#  096 twice. Checks: old rows read 'internal'; the CHECK refuses any other    #
#  value; a plane UPDATE is refused both ways while a DSN change still bumps   #
#  revision and a plane-free UPDATE passes; 096 on a database without the      #
#  table does nothing; the DOWN block of 096's header drops trigger, function, #
#  column and record, and 096 re-applies cleanly after it.                     #
#  STATIC: adapterregistry/schema.go carries the same column and trigger.      #
#                                                                              #
#  --self-test plants three mutants in a copy of 096 (NOTICE for EXCEPTION,    #
#  no CHECK, guard only on internal rows); the gate must fail on each.         #
#                                                                              #
#  Needs docker and the postgres image; no stack, no VM.                       #
#  M272_MIGRATION=<file> applies another 096; M272_PG_IMAGE another image.     #
#                                                                              #
#  Caveat: the table is a fixture, not 004..094 replayed (004 needs auth.uid() #
#  and the RLS roles), so a column added by a migration after 094 is not here. #
#  The schema.go check is a grep: it proves the strings exist, not that Go     #
#  runs them. The self-test greps this gate's own messages; renaming one makes #
#  a mutant "survive" (noisy, safe).                                           #
#                                                                              #
# **************************************************************************** #
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
MIG="${ROOT}/scripts/migrations/postgresql"
M096="${M272_MIGRATION:-${MIG}/096_tenant_databases_plane.sql}"
SCHEMA_GO="${ROOT}/src/control-plane/internal/adapterregistry/schema.go"
PG_IMAGE="${M272_PG_IMAGE:-mirror.gcr.io/library/postgres:16-alpine}"
PG="m272-pg-$$"
NET="m272-net-$$"
WORK="$(mktemp -d)"

ok() { printf '\033[0;32m  ✓ %s\033[0m\n' "$*"; }
step() { printf '\033[1m[M272] %s\033[0m\n' "$*"; }
fail() {
  printf '\033[0;31m[M272] FAIL — %s\033[0m\n' "$*" >&2
  exit 1
}
cleanup() {
  docker rm -fv "${PG}" >/dev/null 2>&1 || true
  docker network rm "${NET}" >/dev/null 2>&1 || true
  rm -rf "${WORK}"
}
trap cleanup EXIT

self_test() {
  local name from to expect planted out
  while IFS='~' read -r name from to expect; do
    planted="${WORK}/096-${name}.sql"
    sed "s#${from}#${to}#" "${M096}" >"${planted}"
    cmp -s "${M096}" "${planted}" && fail "self-test ${name}: the edit changed nothing"
    out="$(M272_MIGRATION="${planted}" bash "$0" 2>&1 </dev/null)" &&
      fail "self-test ${name}: gate PASSED with the bug planted"
    grep -q "${expect}" <<<"${out}" || fail "self-test ${name}: failed, not on '${expect}': $(tail -2 <<<"${out}")"
    ok "mutant ${name}: gate fails on '${expect}'"
  done <<'MUT'
no-raise~RAISE EXCEPTION~RAISE NOTICE~plane UPDATE was not refused
no-check~CHECK (plane IN ('internal', 'external'))~~CHECK accepted
internal-only~IF NEW.plane IS DISTINCT FROM OLD.plane THEN~IF NEW.plane IS DISTINCT FROM OLD.plane AND OLD.plane = 'internal' THEN~external->internal
MUT
  printf '\033[1;32mm272 self-test PASS\033[0m — 3/3 mutants caught\n'
}

static_schema_go() {
  step "static: schema.go mirrors 096"
  grep -q "ADD COLUMN IF NOT EXISTS plane text NOT NULL DEFAULT 'internal'" "${SCHEMA_GO}" ||
    fail "schema.go does not add the plane column"
  grep -q "CHECK (plane IN ('internal', 'external'))" "${SCHEMA_GO}" || fail "schema.go lacks the plane CHECK"
  grep -q 'CREATE TRIGGER tenant_databases_plane_immutable' "${SCHEMA_GO}" ||
    fail "schema.go lacks the plane immutability trigger"
  ok "column, CHECK and trigger present"
}

psql_in() { docker exec -i -e PGOPTIONS='-c client_min_messages=warning' "${PG}" psql -U postgres -v ON_ERROR_STOP=1 -qtAX "$@"; }
sql() { psql_in -d "${DB:-postgres}" -c "$1"; }
try_sql() { psql_in -d postgres -c "$1" 2>&1 || true; }
apply() { psql_in -d "${2:-postgres}" -f - <"$1" >/dev/null || fail "applying ${1##*/} failed"; }

start_pg() {
  docker network create --internal "${NET}" >/dev/null
  docker run -d --name "${PG}" --network "${NET}" \
    -e POSTGRES_PASSWORD="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')" "${PG_IMAGE}" >/dev/null
  # Over TCP: the image's init server is socket-only and stops after answering (see m259).
  local _
  for _ in $(seq 1 60); do
    docker exec "${PG}" pg_isready -h 127.0.0.1 -U postgres -q 2>/dev/null && sql 'SELECT 1' >/dev/null 2>&1 && return 0
    sleep 1
  done
  fail "postgres did not become ready"
}

# The columns 004, 006, 030, 060, 061, 068 and 070 give the table (the ones
# the 094 trigger reads among them), without 004's auth.uid() RLS.
fixture() {
  sql "CREATE TABLE public.schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL,
         applied_at TIMESTAMPTZ DEFAULT now());
       CREATE TABLE public.tenant_databases (
         id uuid PRIMARY KEY DEFAULT gen_random_uuid(), tenant_id uuid NOT NULL,
         engine text NOT NULL, name text NOT NULL,
         connection_enc bytea, connection_iv bytea, connection_tag bytea, connection_salt bytea,
         cred_provider text, cred_reference text, cred_version text,
         cmek_wrapped_dek bytea, cmek_kms_key_id text,
         created_at timestamptz DEFAULT now(), last_healthy_at timestamptz,
         UNIQUE (tenant_id, name));
       INSERT INTO public.tenant_databases (tenant_id, engine, name, connection_enc)
       VALUES (gen_random_uuid(), 'postgresql', 'old-a', '\\x01'),
              (gen_random_uuid(), 'redis', 'old-b', '\\x02');" >/dev/null
}

apply_twice() {
  step "live: fixture + 094, then 096 twice"
  fixture
  apply "${MIG}/094_tenant_databases_revision.sql"
  apply "${M096}"
  apply "${M096}"
  [ "$(sql "SELECT count(*) FROM public.schema_migrations WHERE version = 96")" = 1 ] || fail "096 does not record itself once"
  [ "$(sql "SELECT string_agg(plane, ',' ORDER BY name) FROM public.tenant_databases")" = internal,internal ] ||
    fail "pre-096 rows do not read 'internal'"
  ok "applied twice, recorded once, old rows read 'internal'"
}

check_constraint() {
  step "live: plane takes only 'internal' or 'external'"
  grep -q 'violates check constraint' <<<"$(try_sql "INSERT INTO public.tenant_databases (tenant_id, engine, name, plane)
      VALUES (gen_random_uuid(), 'postgresql', 'bad', 'public')")" || fail "CHECK accepted plane 'public'"
  grep -q 'null value' <<<"$(try_sql "INSERT INTO public.tenant_databases (tenant_id, engine, name, plane)
      VALUES (gen_random_uuid(), 'postgresql', 'nul', NULL)")" || fail "NOT NULL accepted a NULL plane"
  sql "INSERT INTO public.tenant_databases (tenant_id, engine, name, connection_enc, plane)
       VALUES (gen_random_uuid(), 'postgresql', 'ext', '\\x03', 'external')" >/dev/null
  ok "'public' and NULL refused, 'external' accepted"
}

immutability() {
  step "live: plane is immutable; revision unaffected by the plane trigger"
  grep -q 'plane is immutable' <<<"$(try_sql "UPDATE public.tenant_databases SET plane = 'external' WHERE name = 'old-a'")" ||
    fail "internal->external: plane UPDATE was not refused"
  grep -q 'plane is immutable' <<<"$(try_sql "UPDATE public.tenant_databases SET plane = 'internal' WHERE name = 'ext'")" ||
    fail "external->internal: plane UPDATE was not refused"
  sql "UPDATE public.tenant_databases SET connection_enc = '\\x09' WHERE name = 'ext'" >/dev/null
  [ "$(sql "SELECT revision || plane FROM public.tenant_databases WHERE name = 'ext'")" = 2external ] ||
    fail "a DSN change did not bump revision on an external row"
  sql "UPDATE public.tenant_databases SET last_healthy_at = now(), plane = plane WHERE name = 'old-a'" >/dev/null
  [ "$(sql "SELECT revision || plane FROM public.tenant_databases WHERE name = 'old-a'")" = 1internal ] ||
    fail "a plane-free UPDATE moved revision or plane"
  ok "both directions refused; DSN change bumps 1->2; same-value UPDATE passes at revision 1"
}

empty_database() {
  step "live: 096 on a database without tenant_databases does nothing"
  sql "CREATE DATABASE m272_empty" >/dev/null
  DB=m272_empty sql "CREATE TABLE public.schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL)" >/dev/null
  apply "${M096}" m272_empty
  [ "$(DB=m272_empty sql "SELECT count(*) FROM pg_proc WHERE proname = 'tenant_databases_plane_immutable'")" = 0 ] ||
    fail "096 created its function without the table"
  ok "no function, exit 0"
}

down_then_up() {
  step "live: 096's DOWN block, then 096 again (RM15)"
  sed -n '/^-- DOWN/,/^DO \$\$/p' "${M096}" | grep '^-- [A-Z]' | grep -v '^-- DOWN' | sed 's/^-- //' >"${WORK}/down.sql"
  [ -s "${WORK}/down.sql" ] || fail "096 has no DOWN block"
  apply "${WORK}/down.sql"
  [ "$(sql "SELECT count(*) FROM information_schema.columns WHERE table_name = 'tenant_databases' AND column_name = 'plane'")" = 0 ] ||
    fail "DOWN left the plane column"
  [ "$(sql "SELECT count(*) FROM pg_trigger WHERE tgname = 'tenant_databases_plane_immutable'")" = 0 ] || fail "DOWN left the trigger"
  [ "$(sql "SELECT count(*) FROM public.schema_migrations WHERE version = 96")" = 0 ] || fail "DOWN left the 096 record"
  sql "UPDATE public.tenant_databases SET connection_enc = '\\x0a' WHERE name = 'old-b'" >/dev/null
  [ "$(sql "SELECT revision FROM public.tenant_databases WHERE name = 'old-b'")" = 2 ] || fail "DOWN broke the 094 bump"
  apply "${M096}"
  [ "$(sql "SELECT count(*) FROM public.tenant_databases WHERE plane = 'internal'")" = 3 ] ||
    fail "re-applied 096 did not read every row 'internal'"
  grep -q 'plane is immutable' <<<"$(try_sql "UPDATE public.tenant_databases SET plane = 'external' WHERE name = 'old-b'")" ||
    fail "re-applied 096: plane UPDATE was not refused"
  ok "DOWN drops column, trigger, record; 094 still bumps; 096 re-applies with the guard"
}

[ "${1:-}" = "--self-test" ] && {
  self_test
  exit 0
}
static_schema_go
start_pg
apply_twice
check_constraint
immutability
empty_database
down_then_up
printf '\033[32mm272 passed\033[0m\n'
