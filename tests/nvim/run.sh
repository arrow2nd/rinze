#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
rinzed=${RINZED:-$root/target/release/rinzed}
work=$(mktemp -d "${TMPDIR:-/tmp}/rinze-e2e-XXXXXX")
socket=$work/r.sock
trap 'pkill -f -- "--socket $socket" || true; rm -rf "$work"' EXIT

mkdir -p "$work/config/rinze" "$work/Library/Application Support/rinze"
printf '[translation]\nport = 8000\n' > "$work/config/rinze/config.toml"
cp "$work/config/rinze/config.toml" "$work/Library/Application Support/rinze/"
HOME=$work XDG_CONFIG_HOME=$work/config XDG_STATE_HOME=$work/state \
  nvim --headless --clean -l "$root/tests/nvim/e2e.lua" "$rinzed" "$RINZE_MODEL" "$RINZE_DICT" "$socket" "$work/user.jisyo" "$work/history.tsv"
nvim --headless --clean -l "$root/tests/nvim/keymap.lua" "$rinzed" "$RINZE_MODEL" "$RINZE_DICT" "$socket" "$work/user.jisyo" "$work/history.tsv"
nvim --headless --clean -l "$root/tests/nvim/cmdline.lua" "$rinzed" "$RINZE_MODEL" "$RINZE_DICT" "$socket" "$work/user.jisyo" "$work/history.tsv"
nvim --headless --clean -l "$root/tests/nvim/security.lua"
