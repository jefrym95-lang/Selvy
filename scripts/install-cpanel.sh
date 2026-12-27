#!/usr/bin/env bash
set -euo pipefail

REPO_URL="https://github.com/jefrym95-lang/Selvy.git"
APP_DIR="${1:-${HOME}/app.ptsilemdelapanjaya.com}"
DATA_DIR="${APP_DIR}/data"
PORT="${SILEM_PORT:-38080}"

echo "==> 1. Bersihkan folder lama (jika ada)..."
for old_dir in "${HOME}/selvy-data" "${DATA_DIR}"; do
  if [ -f "${old_dir}/server.pid" ]; then
    OLD_PID="$(cat "${old_dir}/server.pid" || true)"
    if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
      kill "${OLD_PID}" || true
      sleep 1
    fi
  fi
done
rm -rf "${HOME}/selvy-app" "${HOME}/selvy-data"

echo "==> 2. Unduh / perbarui aplikasi ke ${APP_DIR}..."
mkdir -p "${APP_DIR}"
cd "${APP_DIR}"
if [ -d "${APP_DIR}/.git" ]; then
  git remote set-url origin "${REPO_URL}" || true
  git fetch --depth 1 origin main
  git reset --hard origin/main
else
  git init -q
  git remote add origin "${REPO_URL}"
  git fetch --depth 1 origin main
  git checkout -f -B main origin/main
fi

echo "==> 3. Siapkan binary produksi PT. SILEM DELAPAN JAYA..."
mkdir -p "${APP_DIR}/bin" "${DATA_DIR}/backups"
BIN_PATH="${APP_DIR}/bin/silem-server"
GZ_PATH="${APP_DIR}/bin/selvy-server-linux-x86_64.gz"

if [ -f "${GZ_PATH}" ]; then
  gzip -dc "${GZ_PATH}" > "${BIN_PATH}"
  chmod +x "${BIN_PATH}"
else
  echo "ERROR: File ${GZ_PATH} tidak ditemukan."
  exit 1
fi

echo "==> 4. Siapkan konfigurasi produksi .env..."
ENV_FILE="${APP_DIR}/.env"
if [ ! -f "${ENV_FILE}" ]; then
  RAND_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 14 || echo 'AdminSilem2026!')"
  cat > "${ENV_FILE}" <<EOF
DATABASE_URL=sqlite://${DATA_DIR}/silem.db?mode=rwc
SELVY_BIND=127.0.0.1:${PORT}
SELVY_ADMIN_USER=admin
SELVY_ADMIN_PASSWORD=${RAND_PASS}
SELVY_BACKUP_DIR=${DATA_DIR}/backups
EOF
  echo "    Akun admin produksi dibuat -> user: admin | password: ${RAND_PASS}"
else
  echo "    Menggunakan .env yang sudah ada."
fi

echo "==> 5. Jalankan server produksi di background..."
set -a
# shellcheck disable=SC1090
. "${ENV_FILE}"
set +a

nohup "${BIN_PATH}" > "${DATA_DIR}/server.log" 2>&1 &
NEW_PID=$!
echo "${NEW_PID}" > "${DATA_DIR}/server.pid"

echo "==> 6. Verifikasi server lokal..."
OK=0
for _ in 1 2 3 4 5 6 7 8 9 10; do
  if curl -fsS "http://127.0.0.1:${PORT}/health/live" >/dev/null 2>&1; then
    OK=1
    break
  fi
  sleep 1
done

if [ "${OK}" -eq 1 ]; then
  echo "    Server produksi AKTIF di 127.0.0.1:${PORT} (PID ${NEW_PID})."
else
  echo "    PERINGATAN: Server belum merespons. Cek log: cat ${DATA_DIR}/server.log"
fi

echo "==> 7. Pasang .htaccess reverse proxy di ${APP_DIR}..."
rm -f "${APP_DIR}/index.html" "${APP_DIR}/demo-data.js"
cat > "${APP_DIR}/.htaccess" <<EOF
RewriteEngine On
RewriteRule ^(.*)$ http://127.0.0.1:${PORT}/\$1 [P,L]
EOF

echo ""
echo "=========================================================="
echo "INSTALASI SELESAI — PT. SILEM DELAPAN JAYA"
echo "Folder App : ${APP_DIR}"
echo "Data & DB  : ${DATA_DIR}/silem.db"
echo "Lokasi .env: ${ENV_FILE}"
echo "Log server : ${DATA_DIR}/server.log"
echo "Cek status : curl -s http://127.0.0.1:${PORT}/health/live"
echo "=========================================================="
