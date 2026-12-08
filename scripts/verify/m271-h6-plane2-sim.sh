#!/usr/bin/env bash
# **************************************************************************** #
#                                                                              #
#  m271-h6-plane2-sim.sh — plane 2 (H6, ADR 0089) behind its fence, in dind    #
#                                                                              #
#  Starts a privileged docker:27-dind with this tree mounted read-only, loads  #
#  the router image and the fixture images into it, and runs                   #
#  m271-h6-plane2/inner.sh there: the host fence (RM4–RM6), every hostile      #
#  destination of RM8 at both walls, RM3 topology, RM1 refusal, a dockerd      #
#  restart (RM7) and the rollback (RM9). Nothing on this host's firewall or    #
#  docker networks is touched; the dind container is removed on exit.         #
#                                                                              #
#  Env: M271_IMAGE (default h6-dp2-sim/data-plane-router:latest-dynamodb,      #
#  built with --features dynamodb from src/data-plane-router).                 #
#                                                                              #
#  Caveat: needs --privileged and network for `apk add bash` in the dind      #
#  image, so it is not wired to CI. Only postgres and redis are dialled for    #
#  real; mysql, mariadb, cockroach, mssql and dynamodb happy paths are not     #
#  exercised (no image here).                                                  #
#                                                                              #
# **************************************************************************** #
set -uo pipefail

SCRIPT_DIR="$(cd "${BASH_SOURCE[0]%/*}" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
IMAGE="${M271_IMAGE:-h6-dp2-sim/data-plane-router:latest-dynamodb}"
PLANE_TAG=ghcr.io/univers42/grobase-data-plane-router:latest-dynamodb
DIND=mirror.gcr.io/library/docker:27-dind
PG_IMAGE=mirror.gcr.io/library/postgres:16-alpine
REDIS_IMAGE=redis:7-alpine
PY_IMAGE=mirror.gcr.io/library/python:3-alpine
NAME="h6sim-dind-$$"

_B=$'\033[0;36m' _R=$'\033[0;31m' _0=$'\033[0m'
step() { printf '%s[M271] %s%s\n' "${_B}" "$1" "${_0}"; }
die() {
  printf '%s[M271] FAIL — %s%s\n' "${_R}" "$1" "${_0}"
  exit 1
}

for img in "$IMAGE" "$DIND" "$PG_IMAGE" "$REDIS_IMAGE" "$PY_IMAGE" busybox:latest; do
  docker image inspect "$img" >/dev/null 2>&1 || die "image $img missing locally"
done

trap 'docker rm -fv "$NAME" >/dev/null 2>&1' EXIT
step "dind $NAME"
docker run -d --privileged --name "$NAME" -v "$ROOT:/src:ro" --tmpfs /work \
  --entrypoint sh "$DIND" -c \
  'apk add --no-cache bash >/dev/null; while :; do dockerd-entrypoint.sh dockerd >>/var/log/dockerd.log 2>&1; sleep 1; done' \
  >/dev/null || die "dind start"

for _ in $(seq 90); do
  docker exec "$NAME" sh -c 'command -v bash >/dev/null && docker info >/dev/null 2>&1' && break
  sleep 1
done
docker exec "$NAME" docker info >/dev/null 2>&1 || die "dockerd in dind never came up"

step "load images"
docker save "$IMAGE" "$PG_IMAGE" "$REDIS_IMAGE" "$PY_IMAGE" busybox:latest |
  docker exec -i "$NAME" docker load >/dev/null || die "image load"
docker exec "$NAME" docker tag "$IMAGE" "$PLANE_TAG" || die "retag"

docker exec -e PG_IMAGE="$PG_IMAGE" -e REDIS_IMAGE="$REDIS_IMAGE" -e PY_IMAGE="$PY_IMAGE" \
  "$NAME" bash /src/scripts/verify/m271-h6-plane2/inner.sh
