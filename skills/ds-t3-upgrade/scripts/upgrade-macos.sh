#!/bin/sh
# Mechanical detached macOS updater for T3 Code.
# Verifies SHA-256, stages bundle, backs up existing app, swaps, relaunches,
# and rolls back automatically if the new bundle fails to start.

set -eu

ZIP_PATH=""
EXPECTED_SHA=""
APP_PATH="/Applications/T3 Code (Nightly).app"
DELAY_SEC=4

while [ "$#" -gt 0 ]; do
  case "$1" in
    --zip) ZIP_PATH="$2"; shift 2 ;;
    --sha256) EXPECTED_SHA="$2"; shift 2 ;;
    --app) APP_PATH="$2"; shift 2 ;;
    --delay) DELAY_SEC="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$ZIP_PATH" ] || [ ! -f "$ZIP_PATH" ]; then
  echo "Missing --zip file: $ZIP_PATH" >&2
  exit 2
fi

if [ -z "$EXPECTED_SHA" ]; then
  echo "Missing --sha256 digest" >&2
  exit 2
fi

echo "=== $(date -u +%Y-%m-%dT%H:%M:%SZ) ds-t3-upgrade macOS ==="

ACTUAL_SHA=$(shasum -a 256 "$ZIP_PATH" | awk '{print $1}')
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
  echo "SHA-256 mismatch: expected $EXPECTED_SHA, got $ACTUAL_SHA" >&2
  exit 1
fi

STAGE_DIR=$(mktemp -d /tmp/ds-t3-upgrade-stage.XXXXXX)
BACKUP_DIR=""
cleanup() {
  rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

ditto -x -k "$ZIP_PATH" "$STAGE_DIR"

APP_NAME=$(basename "$APP_PATH")
NEW_APP="$STAGE_DIR/$APP_NAME"
if [ ! -d "$NEW_APP" ]; then
  NEW_APP=$(find "$STAGE_DIR" -maxdepth 2 -name "*.app" -type d | head -n 1 || true)
fi

if [ -z "$NEW_APP" ] || [ ! -f "$NEW_APP/Contents/Info.plist" ]; then
  echo "Extracted archive does not contain a valid .app bundle" >&2
  exit 1
fi

NEW_VER=$(defaults read "$NEW_APP/Contents/Info.plist" CFBundleShortVersionString 2>/dev/null || echo "unknown")
echo "Verified staged bundle: $NEW_APP (version $NEW_VER)"

if [ "$DELAY_SEC" -gt 0 ]; then
  sleep "$DELAY_SEC"
fi

APP_EXEC="$APP_PATH/Contents/MacOS/"
app_pids() {
  ps -eo pid=,command= | grep -F "$APP_EXEC" | awk -v self="$$" '$1 != self {print $1}'
}

osascript -e "tell application \"$APP_PATH\" to quit" >/dev/null 2>&1 || true

WAIT=0
while [ -n "$(app_pids)" ] && [ "$WAIT" -lt 15 ]; do
  sleep 1
  WAIT=$((WAIT + 1))
done

REMAINING=$(app_pids)
if [ -n "$REMAINING" ]; then
  # shellcheck disable=SC2086
  kill -TERM $REMAINING >/dev/null 2>&1 || true
  sleep 3
fi

if [ -d "$APP_PATH" ]; then
  BACKUP_DIR="/tmp/ds-t3-upgrade-backup-$(date +%s).app"
  mv "$APP_PATH" "$BACKUP_DIR"
  echo "Backed up previous bundle to $BACKUP_DIR"
fi

mv "$NEW_APP" "$APP_PATH"
xattr -dr com.apple.quarantine "$APP_PATH" >/dev/null 2>&1 || true
open -a "$APP_PATH"

WAIT=0
STARTED=0
while [ "$WAIT" -lt 15 ]; do
  if [ -n "$(app_pids)" ]; then
    STARTED=1
    break
  fi
  sleep 1
  WAIT=$((WAIT + 1))
done

if [ "$STARTED" -eq 1 ]; then
  echo "Relaunched $APP_PATH (version $NEW_VER) successfully"
  if [ -n "$BACKUP_DIR" ] && [ -d "$BACKUP_DIR" ]; then
    rm -rf "$BACKUP_DIR"
  fi
  rm -f "$ZIP_PATH"
  exit 0
fi

echo "New bundle failed to launch; rolling back!" >&2
rm -rf "$APP_PATH"
if [ -n "$BACKUP_DIR" ] && [ -d "$BACKUP_DIR" ]; then
  mv "$BACKUP_DIR" "$APP_PATH"
  open -a "$APP_PATH"
  echo "Restored backup bundle and relaunched" >&2
fi
exit 1
