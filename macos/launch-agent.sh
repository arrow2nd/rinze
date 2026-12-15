#!/bin/sh
# 手動導入用。Home Manager の LaunchAgent とは併用しない。
set -eu
case "${1:-}" in
  /*) test -x "$1" && test -f "$1" || exit 1 ;;
  *) echo 'rinzed の絶対パスを指定する' >&2; exit 1 ;;
esac
label=io.github.arrow2nd.rinzed
domain=gui/$(id -u)
dir="$HOME/Library/LaunchAgents"
plist="$dir/$label.plist"
mkdir -p "$dir"
tmp=$(mktemp "$dir/.$label.XXXXXXXX")
plutil -create xml1 "$tmp"
plutil -insert Label -string "$label" "$tmp"
plutil -insert ProgramArguments -json '[]' "$tmp"
plutil -insert ProgramArguments.0 -string "$1" "$tmp"
plutil -insert RunAtLoad -bool YES "$tmp"
plutil -insert KeepAlive -json '{"SuccessfulExit":false}' "$tmp"
plutil -insert ProcessType -string Interactive "$tmp"
plutil -insert StandardErrorPath -string /dev/null "$tmp"
plutil -lint "$tmp"
if launchctl print "$domain/$label" >/dev/null 2>&1; then
  launchctl bootout "$domain/$label"
fi
mv "$tmp" "$plist"
launchctl bootstrap "$domain" "$plist"
