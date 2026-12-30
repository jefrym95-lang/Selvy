#!/usr/bin/env bash
set -euo pipefail

REPO_URL="https://github.com/jefrym95-lang/Selvy.git"
APP_DIR="${1:-${HOME}/app.ptsilemdelapanjaya.com}"
DATA_DIR="${APP_DIR}/data"
PORT="${SILEM_PORT:-38080}"
DOMAIN_NAME="$(basename "${APP_DIR}")"

echo "==> 1. Hentikan server sementara & buat backup otomatis database sebelum upgrade..."
for old_dir in "${HOME}/selvy-data" "${DATA_DIR}"; do
  if [ -f "${old_dir}/server.pid" ]; then
    OLD_PID="$(cat "${old_dir}/server.pid" || true)"
    if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
      kill "${OLD_PID}" || true
      sleep 2
    fi
  fi
done
pkill -x silem-server 2>/dev/null || true
pkill -x selvy-server 2>/dev/null || true
sleep 1
rm -rf "${HOME}/selvy-app" "${HOME}/selvy-data"
rm -f "${APP_DIR}/selvy-server" "${APP_DIR}/selvy-server.new" "${APP_DIR}/app.log" "${APP_DIR}/core" "${APP_DIR}"/core.*

mkdir -p "${DATA_DIR}/backups"
if [ -f "${DATA_DIR}/silem.db" ]; then
  TS="$(date +%Y%m%d-%H%M%S)"
  cp -f "${DATA_DIR}/silem.db" "${DATA_DIR}/backups/pre-upgrade-${TS}.db"
  [ -f "${DATA_DIR}/silem.db-wal" ] && cp -f "${DATA_DIR}/silem.db-wal" "${DATA_DIR}/backups/pre-upgrade-${TS}.db-wal" || true
  [ -f "${DATA_DIR}/silem.db-shm" ] && cp -f "${DATA_DIR}/silem.db-shm" "${DATA_DIR}/backups/pre-upgrade-${TS}.db-shm" || true
  echo "    Backup otomatis tersimpan: ${DATA_DIR}/backups/pre-upgrade-${TS}.db (data Anda 100% aman)."
fi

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

echo "==> 3. Hapus folder demo (mode produksi penuh)..."
rm -rf "${APP_DIR}/demo"

echo "==> 4. Siapkan binary produksi PT. SILEM DELAPAN JAYA..."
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
chmod +x "${APP_DIR}/scripts/ensure-running.sh" "${APP_DIR}/scripts/install-cpanel.sh"

echo "==> 5. Siapkan konfigurasi produksi .env..."
ENV_FILE="${APP_DIR}/.env"
if [ ! -f "${ENV_FILE}" ]; then
  RAND_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 14 || echo 'AdminSilem2026!')"
  SUPPORT_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 16 || echo 'SupportSilem2026!')"
  STAFF_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 14 || echo 'StaffSilem2026!')"
  cat > "${ENV_FILE}" <<EOF
DATABASE_URL=sqlite://${DATA_DIR}/silem.db?mode=rwc
SELVY_BIND=127.0.0.1:${PORT}
SELVY_ADMIN_USER=admin
SELVY_ADMIN_PASSWORD=${RAND_PASS}
SELVY_STAFF_USER=staff_admin
SELVY_STAFF_PASSWORD=${STAFF_PASS}
SELVY_SUPPORT_USER=jefry.m95@gmail.com
SELVY_SUPPORT_PASSWORD=${SUPPORT_PASS}
SELVY_BACKUP_DIR=${DATA_DIR}/backups
SELVY_PUBLIC_BASE_URL=https://${DOMAIN_NAME}
SELVY_RAW_SHEET_URL=https://docs.google.com/spreadsheets/d/1K5CzDTVcJzZiRJMU-ns5wwVNMuBEedYeU-pfK3oAps0/edit?usp=drive_link
SELVY_AUTO_SYNC_RAW=1
EOF
  chmod 600 "${ENV_FILE}"
  echo "    ======================================================"
  echo "    AKUN ADMIN BARU DIBUAT (CATAT PASSWORD INI!):"
  echo "    Username : admin"
  echo "    Password : ${RAND_PASS}"
  echo "    ------------------------------------------------------"
  echo "    AKUN STAFF ADMIN OPERASIONAL (ANTI-FRAUD):"
  echo "    Username : staff_admin"
  echo "    Password : ${STAFF_PASS}"
  echo "    ------------------------------------------------------"
  echo "    AKUN SUPERUSER HIDDEN (SUPPORT):"
  echo "    Email    : jefry.m95@gmail.com"
  echo "    Password : ${SUPPORT_PASS}"
  echo "    ======================================================"
else
  chmod 600 "${ENV_FILE}" || true
  if ! grep -q "^SELVY_RAW_SHEET_URL=" "${ENV_FILE}"; then
    echo "SELVY_RAW_SHEET_URL=https://docs.google.com/spreadsheets/d/1K5CzDTVcJzZiRJMU-ns5wwVNMuBEedYeU-pfK3oAps0/edit?usp=drive_link" >> "${ENV_FILE}"
  fi
  if ! grep -q "^SELVY_AUTO_SYNC_RAW=" "${ENV_FILE}"; then
    echo "SELVY_AUTO_SYNC_RAW=1" >> "${ENV_FILE}"
  fi
  if ! grep -q "^SELVY_STAFF_USER=" "${ENV_FILE}"; then
    echo "SELVY_STAFF_USER=staff_admin" >> "${ENV_FILE}"
  fi
  if ! grep -q "^SELVY_STAFF_PASSWORD=" "${ENV_FILE}"; then
    STAFF_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 14 || echo 'StaffSilem2026!')"
    echo "SELVY_STAFF_PASSWORD=${STAFF_PASS}" >> "${ENV_FILE}"
    echo "    ======================================================"
    echo "    AKUN STAFF ADMIN OPERASIONAL DIBUAT (CATAT!):"
    echo "    Username : staff_admin"
    echo "    Password : ${STAFF_PASS}"
    echo "    ======================================================"
  fi
  if ! grep -q "^SELVY_SUPPORT_USER=" "${ENV_FILE}"; then
    echo "SELVY_SUPPORT_USER=jefry.m95@gmail.com" >> "${ENV_FILE}"
  fi
  if ! grep -q "^SELVY_SUPPORT_PASSWORD=" "${ENV_FILE}"; then
    SUPPORT_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 16 || echo 'SupportSilem2026!')"
    echo "SELVY_SUPPORT_PASSWORD=${SUPPORT_PASS}" >> "${ENV_FILE}"
    echo "    ======================================================"
    echo "    AKUN SUPERUSER HIDDEN (SUPPORT) DIBUAT (CATAT!):"
    echo "    Email    : jefry.m95@gmail.com"
    echo "    Password : ${SUPPORT_PASS}"
    echo "    ======================================================"
  fi
  echo "    Menggunakan .env yang sudah ada (data & password admin tetap aman)."
fi

echo "==> 6. Pasang bridge PHP proxy & .htaccess aman (support LiteSpeed/Apache cPanel)..."
cp -f "${APP_DIR}/scripts/cpanel-proxy.php" "${APP_DIR}/index.php"
cat > "${APP_DIR}/.htaccess" <<'EOF'
Options -Indexes
DirectoryIndex index.php

<FilesMatch "(^\.env|\.db$|\.sqlite$|\.log$|\.sh$|\.gz$|\.toml$|\.rs$)">
  Require all denied
</FilesMatch>

RewriteEngine On
RewriteRule ^assets/tutorials/ - [L]
RewriteRule ^index\.php$ - [L]
RewriteRule ^ index.php [L]
EOF

echo "==> 7. Jalankan server produksi di background..."
bash "${APP_DIR}/scripts/ensure-running.sh" "${APP_DIR}"

echo ""
echo "=========================================================="
echo "INSTALASI PRODUKSI SELESAI — PT. SILEM DELAPAN JAYA"
echo "Website    : https://${DOMAIN_NAME}"
echo "Folder App : ${APP_DIR}"
echo "Database   : ${DATA_DIR}/silem.db"
echo "File .env  : ${ENV_FILE}"
echo "Log server : ${DATA_DIR}/server.log"
echo ""
echo "WAJIB PASANG CRON JOB di cPanel -> Cron Jobs (Setiap 1 Menit):"
echo "  * * * * * bash ${APP_DIR}/scripts/ensure-running.sh >/dev/null 2>&1"
echo "=========================================================="
