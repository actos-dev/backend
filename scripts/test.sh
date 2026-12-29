#!/usr/bin/env bash
# Run backend tests against a throwaway Postgres container so repeated
# `sqlx::test` database creations do not hammer the main disk or touch
# `actos_postgres`.
#
# Uses tmpfs (capped at 4 GB by default) when `/proc/meminfo` reports enough
# `MemAvailable`; otherwise falls back to an anonymous disk volume. Always
# removes only its own container and volume on exit, failure, or Ctrl-C.
#
# Usage:
#   ./scripts/test.sh                              # cargo test --workspace --locked
#   ./scripts/test.sh -p actos-core ratelimit      # pass extra args to cargo test
#
# Environment overrides:
#   ACTOS_TEST_PG_MIN_MEM_AVAILABLE_MB  MemAvailable threshold in MiB for tmpfs (default: 8192)
#   ACTOS_TEST_PG_TMPFS_SIZE            tmpfs size cap (default: 4g)
#   ACTOS_TEST_PG_CPUS                  CPU limit for throwaway Postgres (default: 6)
#   ACTOS_TEST_JOBS                     cargo build jobs `-j` (default: 8)
#   ACTOS_TEST_THREADS                  libtest `--test-threads` (default: 8)
#   ACTOS_TEST_NICE                     nice priority increment (default: 10)

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
COMPOSE_FILE="${REPO_ROOT}/docker-compose.yml"
ENV_FILE="${REPO_ROOT}/.env"

cd "$REPO_ROOT"

if ! command -v docker >/dev/null 2>&1; then
    echo "actos-test: docker is required to run backend tests." >&2
    exit 1
fi

if [[ ! -f "$ENV_FILE" ]]; then
    echo "actos-test: ${ENV_FILE} not found. Run: cp .env.example .env" >&2
    exit 1
fi

# Verify that the shared compose dependencies (Redis, presence, MinIO) are up.
running_services="$(docker compose -f "$COMPOSE_FILE" ps --status running --services 2>/dev/null || true)"
missing_services=()
for svc in redis presence minio; do
    if ! printf '%s\n' "$running_services" | grep -qx "$svc"; then
        missing_services+=("$svc")
    fi
done
if [[ "${#missing_services[@]}" -gt 0 ]]; then
    echo "actos-test: required compose services are not running: ${missing_services[*]}" >&2
    echo "Start them with: docker compose up -d --wait redis presence minio minio_init" >&2
    exit 1
fi

# Read the Postgres image from docker-compose.yml so local tests match it.
pg_image="$(awk '
    /^services:/ { in_services=1; next }
    in_services && /^  postgres:/ { in_pg=1; next }
    in_pg && /^  [^ ]/ { exit }
    in_pg && /^    image:[[:space:]]*/ {
        sub(/^    image:[[:space:]]*/, "")
        gsub(/["'\''[:space:]]/, "")
        print
        exit
    }
' "$COMPOSE_FILE")"
if [[ -z "$pg_image" ]]; then
    echo "actos-test: could not determine postgres image from ${COMPOSE_FILE}" >&2
    exit 1
fi

# Ensure the image is present locally so we can inspect PGDATA.
if ! docker image inspect "$pg_image" >/dev/null 2>&1; then
    docker pull "$pg_image" >&2
fi

pgdata="$(docker image inspect "$pg_image" --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n 's/^PGDATA=//p' | head -n 1)"
pg_mount="${pgdata:-/var/lib/postgresql}"
# Postgres 18+ defines VOLUME /var/lib/postgresql with PGDATA nested beneath it.
# Mounting at /var/lib/postgresql keeps all data in tmpfs and avoids an extra
# anonymous disk volume.
if [[ "$pg_mount" == /var/lib/postgresql/* ]]; then
    pg_mount="/var/lib/postgresql"
fi

min_mem_mb="${ACTOS_TEST_PG_MIN_MEM_AVAILABLE_MB:-8192}"
tmpfs_size="${ACTOS_TEST_PG_TMPFS_SIZE:-4g}"
pg_cpus="${ACTOS_TEST_PG_CPUS:-6}"
jobs="${ACTOS_TEST_JOBS:-8}"
test_threads="${ACTOS_TEST_THREADS:-8}"
nice_level="${ACTOS_TEST_NICE:-10}"

if ! [[ "$min_mem_mb" =~ ^[0-9]+$ ]]; then
    echo "actos-test: ACTOS_TEST_PG_MIN_MEM_AVAILABLE_MB must be a non-negative integer (got: ${min_mem_mb})" >&2
    exit 1
fi

mem_avail_kb=""
if [[ -r /proc/meminfo ]]; then
    mem_avail_kb="$(awk '/^MemAvailable:/ { print $2; exit }' /proc/meminfo)"
fi

storage_args=()
if [[ -n "$mem_avail_kb" ]]; then
    mem_avail_mb=$((mem_avail_kb / 1024))
    if (( mem_avail_mb >= min_mem_mb )); then
        storage_args=(--tmpfs "${pg_mount}:rw,size=${tmpfs_size}")
        printf 'actos-test: using tmpfs (%s on %s) for throwaway Postgres (MemAvailable=%d MiB >= threshold=%d MiB)\n' \
            "$tmpfs_size" "$pg_mount" "$mem_avail_mb" "$min_mem_mb" >&2
    else
        storage_args=(-v "$pg_mount")
        printf 'actos-test: using anonymous disk volume (%s) for throwaway Postgres (MemAvailable=%d MiB < threshold=%d MiB)\n' \
            "$pg_mount" "$mem_avail_mb" "$min_mem_mb" >&2
    fi
else
    storage_args=(-v "$pg_mount")
    printf 'actos-test: using anonymous disk volume (%s) for throwaway Postgres (MemAvailable unavailable in /proc/meminfo)\n' \
        "$pg_mount" >&2
fi

rand_suffix="$(od -An -tx1 -N4 /dev/urandom | tr -d ' \n')"
container_name="actos_test_pg_$$_${rand_suffix}"
pg_user="actos_test"
pg_pass="actos_test_${rand_suffix}"
pg_db="actos_test"
child_pid=""

# shellcheck disable=SC2329
cleanup() {
    local cid="${container_name:-}"
    container_name=""
    if [[ -n "$child_pid" ]] && kill -0 "$child_pid" 2>/dev/null; then
        kill -TERM "$child_pid" 2>/dev/null || true
        wait "$child_pid" 2>/dev/null || true
    fi
    child_pid=""
    if [[ -n "$cid" ]]; then
        docker rm -fv "$cid" >/dev/null 2>&1 || true
    fi
}

# shellcheck disable=SC2329
handle_signal() {
    local code="$1"
    trap - INT TERM
    cleanup
    exit "$code"
}

trap cleanup EXIT
trap 'handle_signal 130' INT
trap 'handle_signal 143' TERM

docker run -d \
    --name "$container_name" \
    --cpus "$pg_cpus" \
    -p 127.0.0.1:0:5432 \
    -e "POSTGRES_USER=${pg_user}" \
    -e "POSTGRES_PASSWORD=${pg_pass}" \
    -e "POSTGRES_DB=${pg_db}" \
    "${storage_args[@]}" \
    "$pg_image" \
    -c fsync=off \
    -c synchronous_commit=off \
    -c full_page_writes=off \
    -c max_connections=200 >/dev/null

pg_port="$(docker port "$container_name" 5432/tcp | head -n 1 | awk -F: '{ print $NF }')"
if [[ -z "$pg_port" ]]; then
    echo "actos-test: failed to read assigned host port for ${container_name}" >&2
    exit 1
fi

ready=0
for _ in $(seq 1 100); do
    # TCP only: the image's temporary init server listens on the socket alone.
    if docker exec "$container_name" pg_isready -h 127.0.0.1 -U "$pg_user" -d "$pg_db" >/dev/null 2>&1; then
        ready=1
        break
    fi
    if ! docker inspect -f '{{.State.Running}}' "$container_name" 2>/dev/null | grep -qx true; then
        echo "actos-test: throwaway Postgres container exited unexpectedly:" >&2
        docker logs "$container_name" >&2 || true
        exit 1
    fi
    sleep 0.2
done
if [[ "$ready" -ne 1 ]]; then
    echo "actos-test: timed out waiting for throwaway Postgres to become ready" >&2
    docker logs "$container_name" >&2 || true
    exit 1
fi

# Load .env first, then override DATABASE_URL only for this test process.
set -a
# shellcheck source=/dev/null
. "$ENV_FILE"
set +a

export SQLX_OFFLINE=true
export DATABASE_URL="postgres://${pg_user}:${pg_pass}@127.0.0.1:${pg_port}/${pg_db}"

has_jobs=0
has_double_dash=0
has_test_threads=0
for arg in "$@"; do
    case "$arg" in
        -j|-j*|--jobs|--jobs=*)
            has_jobs=1
            ;;
        --)
            has_double_dash=1
            ;;
        --test-threads|--test-threads=*)
            has_test_threads=1
            ;;
    esac
done

cargo_cmd=(cargo test)
if [[ "$has_jobs" -eq 0 ]]; then
    cargo_cmd+=(-j "$jobs")
fi

if [[ "$#" -eq 0 ]]; then
    cargo_cmd+=(--workspace --locked -- "--test-threads=${test_threads}")
else
    cargo_cmd+=("$@")
    if [[ "$has_test_threads" -eq 0 ]]; then
        if [[ "$has_double_dash" -eq 0 ]]; then
            cargo_cmd+=(-- "--test-threads=${test_threads}")
        else
            cargo_cmd+=("--test-threads=${test_threads}")
        fi
    fi
fi

prio_cmd=(nice -n "$nice_level")
if command -v ionice >/dev/null 2>&1 && ionice -c 3 true >/dev/null 2>&1; then
    prio_cmd+=(ionice -c 3)
fi

"${prio_cmd[@]}" "${cargo_cmd[@]}" &
child_pid=$!
status=0
wait "$child_pid" || status=$?
child_pid=""
exit "$status"
