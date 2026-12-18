#!/bin/sh
# 配置先のバンドルに署名し、実際に埋め込まれた権限を検査する。
set -eu
app=$1
entitlements=$2
if [ "${3:-}" != --verify ]; then
  /usr/bin/codesign --force --sign - --entitlements "$entitlements" "$app"
fi
/usr/bin/codesign --verify --strict "$app" || exit 1
actual=$(/usr/bin/codesign -d --entitlements - --xml "$app" | /usr/bin/plutil -convert xml1 -o - -) || exit 1
expected=$(/usr/bin/plutil -convert xml1 -o - "$entitlements") || exit 1
[ "$actual" = "$expected" ] || {
  echo 'rinze: 署名の権限が指定と一致しない' >&2
  exit 1
}
