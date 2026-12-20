#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
DATA="$ROOT/bench-data"
mkdir -p "$DATA"

# Linux kernel source tree plus vmlinux build artifacts (~2.4 GB, 79k git files).
if [ ! -f "$DATA/linux/vmlinux" ]; then
  if [ ! -d "$DATA/linux/.git" ]; then
    echo "Cloning BurntSushi/linux into $DATA/linux ..."
    git clone --depth 1 https://github.com/BurntSushi/linux "$DATA/linux"
  fi
  echo "Building Linux kernel (defconfig) in $DATA/linux ..."
  echo "Note: needs a working C toolchain and dev packages; very new GCC may need extra flags."
  (cd "$DATA/linux" && make defconfig && make -j"$(nproc)")
else
  echo "Linux corpus already present: $DATA/linux/vmlinux"
fi

# OpenSubtitles 2016 English mono corpus (~10 GB uncompressed, 337M lines).
EN="$DATA/subtitles/en.txt"
if [ ! -f "$EN" ]; then
  mkdir -p "$(dirname "$EN")"
  echo "Downloading OpenSubtitles 2016 EN corpus (~10 GB uncompressed) ..."
  curl -fL https://object.pouta.csc.fi/OPUS-OpenSubtitles/v2016/mono/en.txt.gz \
    | gunzip > "$EN.tmp"
  mv "$EN.tmp" "$EN"
else
  echo "Subtitles corpus already present: $EN"
fi

echo "Benchmark corpora ready in $DATA"
