#!/usr/bin/env bash
set -euo pipefail

MODE="${MODE:-user}"
REMOVE_DATA="${REMOVE_DATA:-0}"

usage() {
  cat <<'EOF'
Usage: scripts/uninstall-linux.sh [--user|--system] [--remove-data]

Stops and removes the Memnest systemd service. Data is kept unless
--remove-data is passed.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --user) MODE="user" ;;
    --system) MODE="system" ;;
    --remove-data) REMOVE_DATA="1" ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage; exit 2 ;;
  esac
  shift
done

if [ "$MODE" = "system" ]; then
  sudo systemctl disable --now memnest-watch.service memnest.service 2>/dev/null || true
  sudo rm -f /etc/systemd/system/memnest.service /etc/systemd/system/memnest-watch.service
  sudo systemctl daemon-reload
  sudo rm -f /usr/local/bin/memnest
  sudo rm -rf /usr/local/share/memnest
  if [ "$REMOVE_DATA" = "1" ]; then
    sudo rm -rf /var/lib/memnest /var/lib/memnest.backups
  fi
else
  systemctl --user disable --now memnest-watch.service memnest.service 2>/dev/null || true
  rm -f "$HOME/.config/systemd/user/memnest.service" "$HOME/.config/systemd/user/memnest-watch.service"
  systemctl --user daemon-reload
  # Hooks and MCP entries that point at the removed program would fail on every prompt.
  python3 "$HOME/.local/share/memnest/scripts/setup-clients.py" --remove ||
    echo "Could not clean the agent settings; remove the memnest entries by hand." >&2
  rm -f "$HOME/.local/bin/memnest"
  rm -rf "$HOME/.local/share/memnest"
  if [ "$REMOVE_DATA" = "1" ]; then
    rm -rf "$HOME/.memnest" "$HOME/.memnest.backups"
    rm -f "$HOME/..memnest.writer.lock" "$HOME/..memnest.watch.lock"
  fi
fi

echo "Memnest uninstalled."
