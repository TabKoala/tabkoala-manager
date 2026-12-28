#!/bin/sh
# For CI only: it installs the app on this computer and opens windows. Packages the app, installs it, checks that its
# window opens and draws, then lets an AI app start a browser through the installed program.
set -eu
[ "${CI:-}" = "true" ] || {
  echo "Run this in CI only."
  exit 1
}
cd "$(dirname "$0")/.."
shots="$1"
mkdir -p "$shots"
bundle=src-tauri/target/release/bundle

case "$(uname -s)" in
Darwin)
  npm run tauri -- build --bundles app,dmg
  hdiutil attach "$bundle"/dmg/*.dmg -nobrowse -mountpoint /tmp/tabkoala-dmg
  cp -R "/tmp/tabkoala-dmg/TabKoala Manager.app" /Applications/
  hdiutil detach /tmp/tabkoala-dmg
  program="/Applications/TabKoala Manager.app/Contents/MacOS/tabkoala-manager"
  # Compiled once, so that the compiler does not count as time the window takes.
  swiftc -o "$shots/window-id" test/window.swift
  ;;
Linux)
  npm run tauri -- build --bundles deb
  sudo apt-get install -y ./"$bundle"/deb/*.deb
  program=/usr/bin/tabkoala-manager
  # A desktop has a window manager, which keeps windows on top. Without one, the order is that of their creation.
  openbox >/dev/null 2>&1 &
  wm=$!
  trap 'kill "$wm" 2>/dev/null || true' EXIT
  ;;
*)
  npm run tauri -- build --bundles nsis
  # Git Bash would take /S for a path.
  MSYS_NO_PATHCONV=1 "$(ls "$bundle"/nsis/*.exe)" /S
  program="$LOCALAPPDATA/TabKoala Manager/tabkoala-manager.exe"
  ;;
esac

# A picture of the Manager's window only. Fails while there is none.
picture() {
  case "$(uname -s)" in
  Darwin)
    id="$("$shots/window-id")" && screencapture -x -o -l "$id" "$1"
    ;;
  Linux)
    id="$(xdotool search --onlyvisible --name '^TabKoala Manager$' | head -n 1)" && [ -n "$id" ] && import -window "$id" "$1"
    ;;
  *)
    powershell -NoProfile -ExecutionPolicy Bypass -File test/window.ps1 "$1"
    ;;
  esac
}

# Ends only the process that this script started. What draws the window in it ends with it.
stop_app() {
  kill "$app" 2>/dev/null || true
  wait "$app" 2>/dev/null || true
}

# Opens the app and waits until its window has drawn something. Says how long each part took.
opens() {
  "$program" >"$shots/app.log" 2>&1 &
  app=$!
  start=$(date +%s)
  window=""
  while [ $(($(date +%s) - start)) -lt 60 ]; do
    sleep 1
    picture "$shots/window.png" || continue
    [ -n "$window" ] || window=$(($(date +%s) - start))
    if node test/colors.mjs "$shots/window.png"; then
      drawn=$(($(date +%s) - start))
      echo "The window was there after ${window} s and had drawn after ${drawn} s."
      stop_app
      return 0
    fi
  done
  echo "Window after: ${window:-never} s. It had drawn nothing after 60 s."
  cat "$shots/app.log"
  [ "$(uname -s)" != Linux ] || xwininfo -root -tree
  stop_app
  return 1
}

opens
# A user takes a window that needs this long for one that does not come.
[ "$drawn" -le 20 ] || {
  echo "The window took more than 20 s."
  exit 1
}

# Built first, so that the limit is on the test alone. A test that hangs then ends with its output.
cargo test --release --manifest-path src-tauri/Cargo.toml --no-run
# macOS has no timeout command.
limit() {
  if command -v timeout >/dev/null; then timeout 600 "$@"; else perl -e 'alarm 600; exec @ARGV' "$@"; fi
}
export TABKOALA_PROGRAM="$program"
TABKOALA_SHOTS="$(cd "$shots" && pwd)"
export TABKOALA_SHOTS
limit cargo test --release --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture an_ai_app_starts a_page_cannot_tell
