#!/usr/bin/env bash
# Puts the app on your tailnet at https://<machine>.<tailnet>.ts.net/ and prints the URL.
# Usage: ./tailscale.sh [status|off]   (default: on)
set -euo pipefail

PORT="${PORT:-20099}"

case "${1:-on}" in
  off)
    tailscale serve reset
    echo "Tailscale forwarding off; the app is local again."
    ;;
  status)
    tailscale serve status
    ;;
  *)
    command -v tailscale >/dev/null || { echo "tailscale is not installed" >&2; exit 1; }
    curl -fsS "http://127.0.0.1:${PORT}/" >/dev/null || { echo "The app is not answering on 127.0.0.1:${PORT}; start it first." >&2; exit 1; }
    # Serve keeps the app on 127.0.0.1 and proxies only this port to the tailnet, over TLS.
    # Without `sudo tailscale set --operator=$USER`, tailscale wants sudo for this one command.
    SUDO=""; tailscale serve status >/dev/null 2>&1 || SUDO="sudo"
    $SUDO tailscale serve --bg --https=443 "http://127.0.0.1:${PORT}" >/dev/null
    echo "Forwarded: https://$(tailscale status --json | python3 -c 'import json,sys;print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))')/"
    ;;
esac
