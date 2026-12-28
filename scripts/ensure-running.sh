#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="${1:-$(cd "${SCRIPT_DIR}/.." && pwd)}"
DATA_DIR="${APP_DIR}/data"
ENV_FILE="${APP_DIR}/.env"
BIN_PATH="${APP_DIR}/bin/silem-server"

if [ ! -f "${ENV_FILE}" ]; then
  echo "ERROR: ${ENV_FILE} tidak ditemukan. Jalankan scripts/install-cpanel.sh terlebih dahulu." >&2
  exit 1
fi

set -a
# shellcheck disable=SC1090
. "${ENV_FILE}"
set +a

PORT="${SELVY_BIND##*:}"
PORT="${PORT:-38080}"

if curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/health/live" >/dev/null 2>&1; then
  exit 0
fi

mkdir -p "${DATA_DIR}/backups"

LOCK_DIR="${DATA_DIR}/.start.lock"
if ! mkdir "${LOCK_DIR}" 2>/dev/null; then
  # Another startup is in progress; wait briefly
  for _ in 1 2 3 4 5; do
    if curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/health/live" >/dev/null 2>&1; then
      exit 0
    fi
    sleep 1
  done
  rmdir "${LOCK_DIR}" 2>/dev/null || true
  mkdir "${LOCK_DIR}" 2>/dev/null || true
fi
trap 'rmdir "${LOCK_DIR}" 2>/dev/null || true' EXIT

if [ -f "${DATA_DIR}/server.pid" ]; then
  OLD_PID="$(cat "${DATA_DIR}/server.pid" 2>/dev/null || true)"
  if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
    kill "${OLD_PID}" 2>/dev/null || true
    sleep 1
  fi
fi

if [ ! -x "${BIN_PATH}" ] && [ -f "${APP_DIR}/bin/selvy-server-linux-x86_64.gz" ]; then
  gzip -dc "${APP_DIR}/bin/selvy-server-linux-x86_64.gz" > "${BIN_PATH}"
  chmod +x "${BIN_PATH}"
fi

cd "${APP_DIR}"
nohup "${BIN_PATH}" </dev/null >> "${DATA_DIR}/server.log" 2>&1 &
NEW_PID=$!
echo "${NEW_PID}" > "${DATA_DIR}/server.pid"

for _ in 1 2 3 4 5 6 7 8 9 10; do
  if curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/health/live" >/dev/null 2>&1; then
    exit 0
  fi
  sleep 1
done

echo "PERINGATAN: Server belum merespons di port ${PORT}. Cek ${DATA_DIR}/server.log" >&2
exit 1
