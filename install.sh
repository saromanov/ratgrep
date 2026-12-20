#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
./build.sh
dest="${1:-$HOME/.local/bin}"
mkdir -p "$dest"
install -m 0755 bin/ratgrep "$dest/ratgrep"
echo "installed $dest/ratgrep"
