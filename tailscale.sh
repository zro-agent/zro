#!/usr/bin/env bash
# Expose the app on the tailnet via `tailscale serve` (tailnet-only, HTTPS).
set -euo pipefail

PORT=3080

command -v tailscale >/dev/null || { echo "tailscale CLI not found"; exit 1; }
tailscale status >/dev/null || { echo "tailscale is not up (run: tailscale up)"; exit 1; }

# --bg keeps it running after this script exits
tailscale serve --bg "http://127.0.0.1:${PORT}"

echo
echo "Served on the tailnet:"
tailscale serve status
