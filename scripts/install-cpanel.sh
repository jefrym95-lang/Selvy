#!/usr/bin/env bash
set -euo pipefail

REPO_URL="https://github.com/jefrym95-lang/Selvy.git"
APP_DIR="${HOME}/selvy-app"
DATA_DIR="${HOME}/selvy-data"
PORT="${SELVY_PORT:-38080}"
DOMAIN_DIR="${1:-${HOME}/app.ptsilemdelapanjaya.com}"
if [ ! -d "${DOMAIN_DIR}" ]; then
  DOMAIN_DIR="${HOME}/public_html"
fi

echo "==> 1. Clone / update repository produksi dari GitHub..."
if [ -d "${APP_DIR}/.git" ]; then
  git -C "${APP_DIR}" fetch origin main
  git -C "${APP_DIR}" reset --hard origin/main
else
  git clone --depth 1 "${REPO_URL}" "${APP_DIR}"
fi

echo "==> 2. Unduh binary produksi Linux portabel (PT. SILEM DELAPAN JAYA)..."
mkdir -p "${APP_DIR}/bin" "${DATA_DIR}/backups"
BIN_PATH="${APP_DIR}/bin/selvy-server"
RELEASE_URL="https://github.com/jefrym95-lang/Selvy/releases/latest/download/selvy-server-linux-x86_64"
if command -v curl >/dev/null 2>&1; then
  curl -fL "${RELEASE_URL}" -o "${BIN_PATH}"
else
  wget -O "${BIN_PATH}" "${RELEASE_URL}"
fi
chmod +x "${BIN_PATH}"

echo "==> 3. Siapkan konfigurasi produksi .env..."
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

echo "==> 4. Jalankan server produksi di background..."
if [ -f "${DATA_DIR}/server.pid" ]; then
  OLD_PID="$(cat "${DATA_DIR}/server.pid" || true)"
  if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
    kill "${OLD_PID}" || true
    sleep 1
  fi
fi

set -a
# shellcheck disable=SC1090
. "${ENV_FILE}"
set +a

nohup "${BIN_PATH}" > "${DATA_DIR}/server.log" 2>&1 &
NEW_PID=$!
echo "${NEW_PID}" > "${DATA_DIR}/server.pid"

echo "==> 5. Verifikasi server lokal..."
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

echo "==> 6. Bersihkan file demo (jika ada) & pasang .htaccess proxy di ${DOMAIN_DIR}..."
mkdir -p "${DOMAIN_DIR}"
rm -f "${DOMAIN_DIR}/index.html" "${DOMAIN_DIR}/demo-data.js"
cat > "${DOMAIN_DIR}/.htaccess" <<EOF
RewriteEngine On
RewriteRule ^(.*)$ http://127.0.0.1:${PORT}/\$1 [P,L]
EOF

echo ""
echo "=========================================================="
echo "INSTALASI PRODUKSI SELESAI — PT. SILEM DELAPAN JAYA"
echo "Domain     : https://app.ptsilemdelapanjaya.com"
echo "Lokasi .env: ${ENV_FILE}"
echo "Log server : ${DATA_DIR}/server.log"
echo "Cek status : curl -s http://127.0.0.1:${PORT}/health/live"
echo "=========================================================="
