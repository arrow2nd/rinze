#!/bin/sh
# 署名を検証してから実体を入れ替える。実行中のバンドルへの上書きは避ける。
set -eu
src=$1
sign=$(dirname "$0")/sign.sh
entitlements=$(dirname "$0")/rinze.entitlements
dest="$HOME/Library/Input Methods"
app="$dest/rinze.app"
stamp="$dest/.rinze.app.source"
if [ "${2:-}" = --store ] && [ -d "$app" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$src" ] &&
  sh "$sign" "$app" "$entitlements" --verify; then
  exit 0
fi
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.rinze.XXXXXXXX")
trap 'trash "$stage"' EXIT
cp -R "$src" "$stage/rinze.app"
chmod -R u+w "$stage/rinze.app"
sh "$sign" "$stage/rinze.app" "$entitlements"
if [ -f "$stamp" ]; then
  trash "$stamp"
fi
if [ -e "$app" ] || [ -L "$app" ]; then
  trash "$app"
fi
mv "$stage/rinze.app" "$app"
/usr/bin/pkill -x rinze || true
"$app/Contents/MacOS/rinze" --register
if [ "${2:-}" = --store ]; then
  printf %s "$src" > "$stamp"
fi
