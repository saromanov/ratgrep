#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")" && pwd)
home=${RATTLE_HOME:-$HOME/.rattle}
export PATH="$home/bin:$PATH"
toolchain=$home/toolchain
bin_dir=$(sed -n 's/^BIN=//p' "$toolchain/steps/layout")
library=$(sed -n 's/^LIBRARY=//p' "$toolchain/steps/layout")
deps=$(sed -n 's/^DEPS=//p' "$toolchain/steps/layout")
mkdir -p "$root/bin"
words=(build --unproved -O3 --whole-program --crate-name ratgrep --output "$root/bin/ratgrep" --library-crates "$library")
for it in ${library//,/ }; do words+=("$it=$toolchain/root/$bin_dir/library/$it/$it.rti"); done
words+=("ratgrep=$root/src/main.rt,$deps")
(cd "$toolchain/root" && "$home/bin/rattle" "${words[@]}")
