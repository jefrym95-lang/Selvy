#!/usr/bin/env bash
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
PID_FILE="$APP_DIR/selvy.pid"
LOG_FILE="$APP_DIR/selvy.log"

cd "$APP_DIR"

if [ -f "$PID_FILE" ]; then
  OLD_PID="$(cat "$PID_FILE" 2>/dev/null || true)"
  if [ -n "$OLD_PID" ] && kill -0 "$OLD_PID" 2>/dev/null; then
    echo "Selvy sudah berjalan (PID: $OLD_PID)"
    exit 0
  fi
fi

chmod +x "$APP_DIR/selvy-server" "$APP_DIR/selvy-cli" 2>/dev/null || true

# Pastikan migrasi & owner awal aman sebelum start
"$APP_DIR/selvy-cli" migrate >/dev/null 2>&1 || true

nohup "$APP_DIR/selvy-server" >> "$LOG_FILE" 2>&1 &
NEW_PID=$!
echo "$NEW_PID" > "$PID_FILE"
echo "Selvy berhasil dijalankan di background (PID: $NEW_PID). Log: $LOG_FILE"
