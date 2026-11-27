#!/usr/bin/env bash
# Build and start the server in the background (detached from this shell).
set -euo pipefail

cd "$(dirname "$0")"
PID_FILE=.run.pid
LOG_FILE=run.log
PORT=3080

if [[ -f $PID_FILE ]] && kill -0 "$(cat "$PID_FILE")" 2>/dev/null; then
  echo "already running (pid $(cat "$PID_FILE")) on http://127.0.0.1:${PORT}"
  exit 0
fi

cargo build --release
nohup ./target/release/zrocore >>"$LOG_FILE" 2>&1 &
echo $! >"$PID_FILE"
sleep 0.5

if kill -0 "$(cat "$PID_FILE")" 2>/dev/null; then
  echo "started (pid $(cat "$PID_FILE")) on http://127.0.0.1:${PORT}  log: ${LOG_FILE}"
else
  echo "failed to start, see ${LOG_FILE}:"; tail -20 "$LOG_FILE"; exit 1
fi
