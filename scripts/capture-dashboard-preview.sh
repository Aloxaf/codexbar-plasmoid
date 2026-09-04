#!/usr/bin/env bash
# Render a deterministic full dashboard in virtual Plasma and capture it.

set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=lib/repo-env.sh
# shellcheck disable=SC1091
source "$repo_root/scripts/lib/repo-env.sh"

preview_root="$(mktemp -d "${TMPDIR:-/tmp}/codexbar-dashboard-preview.XXXXXX")"
package_root="$preview_root/share/plasma/plasmoids"
output_dir="/tmp/codexbar-visual-latest"
capture_id="$(date +%Y%m%d-%H%M%S)-$$"
output_file="$output_dir/dashboard-$capture_id.png"
latest_link="$output_dir/dashboard-latest.png"
capture_file="$preview_root/dashboard.png"
socket_name=""

cleanup() {
  if [[ -n "$socket_name" ]]; then
    "$repo_root/scripts/run-virtual-plasma.sh" --stop "$socket_name" >/dev/null 2>&1 || true
  fi
  rm -rf "$preview_root"
}
trap cleanup EXIT

for command_name in kpackagetool6 plasmoidviewer spectacle; do
  if ! command -v "$command_name" >/dev/null 2>&1; then
    echo "$command_name is required." >&2
    exit 1
  fi
done

"$repo_root/scripts/setup-mock-cli.sh" >/dev/null
mkdir -p "$package_root" "$preview_root/config" "$preview_root/cache" "$output_dir"
kpackagetool6 \
  --type Plasma/Applet \
  --install "$CODEXBAR_PACKAGE_DIR" \
  --packageroot "$package_root" \
  >/dev/null

"$repo_root/scripts/run-virtual-plasma.sh" \
  --keep \
  --width 1280 \
  --height 1000 \
  --cmd env \
    "PATH=$CODEXBAR_MOCK_DIR:$PATH" \
    "CODEXBAR_NATIVE_CLI=$CODEXBAR_MOCK_DIR/codexbar-plasmoid" \
    "XDG_DATA_HOME=$preview_root/share" \
    "XDG_CONFIG_HOME=$preview_root/config" \
    "XDG_CACHE_HOME=$preview_root/cache" \
    plasmoidviewer -a "$CODEXBAR_PLUGIN_ID" -f planar \
  >/dev/null

socket_name="$(<"$CODEXBAR_VIRTUAL_LATEST_DIR/socket")"
# shellcheck disable=SC1091
source "$CODEXBAR_VIRTUAL_LATEST_DIR/env"

# Mock data is local and fast; allow the asynchronous QML refresh to finish
# before the single capture. Repeated Spectacle calls can briefly hide windows.
sleep 5

env \
  "DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS" \
  "WAYLAND_DISPLAY=$WAYLAND_DISPLAY" \
  QT_QPA_PLATFORM=wayland \
  XDG_SESSION_TYPE=wayland \
  spectacle -b -n -o "$capture_file"

if [[ ! -s "$capture_file" ]]; then
  echo "Dashboard screenshot was not created." >&2
  exit 1
fi

if rg -n -i \
  'QML (Error|TypeError|ReferenceError)|file:.*\.qml:[0-9]+:|Error loading QML|module .* is not installed|Cannot assign to non-existent property' \
  "$APP_LOG"; then
  echo "Dashboard preview logged QML errors: $APP_LOG" >&2
  exit 1
fi

install -m 0644 "$capture_file" "$output_file"
ln -sfn "$(basename -- "$output_file")" "$latest_link"
echo "Dashboard preview: $output_file"
echo "Latest pointer: $latest_link"
echo "QML log: $APP_LOG"
echo "Session log: $SESSION_LOG"
