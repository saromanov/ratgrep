#!/usr/bin/env bash
set -euo pipefail
export PATH="${RATTLE_HOME:-$HOME/.rattle}/bin:$PATH"
cd "$(dirname "$0")"
mkdir -p bin
rattle-run --release --build-only --name ratgrep -o bin/ratgrep .
