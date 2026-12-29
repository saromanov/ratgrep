# ratgrep benchmarks

`run_benchmarks.py` compares `ratgrep` with the reference `rg` on the corpora
described below. The corpora are large and are not included in the repository;
they live in `bench-data/` (ignored by git) and must be prepared locally.

## Preparing corpora

```bash
./bench/prepare_corpora.sh
```

The script prepares:

- `bench-data/linux` — a shallow clone of
  [BurntSushi/linux](https://github.com/BurntSushi/linux) built with
  `make defconfig && make -j"$(nproc)"`. Expected size ~2.4 GB and
  ~79,435 tracked files plus build artifacts (`vmlinux`). The kernel build
  needs a working C toolchain and development packages; on very new GCC
  versions the build may need extra flags.
- `bench-data/subtitles/en.txt` — OpenSubtitles 2016 English mono corpus
  downloaded from the OPUS object store and gunzipped (9,968,530,111 bytes,
  337,845,355 lines, ~10 GB uncompressed).

Optional smaller corpora:

- `bench-data/subtitles/en.sample.txt` — a smaller English sample
  (~1.6 GB); used by the `benchsuite` suite when present.
- `bench-data/subtitles/ru.txt` — Russian subtitles, enables the `ru_*`
  cases in `benchsuite`.

## Running

```bash
python3 bench/run_benchmarks.py --suite readme
python3 bench/run_benchmarks.py --suite benchsuite
python3 bench/run_benchmarks.py --suite all
```

The reference binary is taken from `--ref`, then the `REF_RG` environment
variable, then `rg` in `PATH`. If no reference is found the script exits with
an error. The latest README comparison uses ripgrep 16.0.0.

Options:

- `--iterations N` — measured runs per case (default 3); order alternates
  between `ours` and `ref` to reduce cache bias.
- `--warmup N` — warmup runs before measurements (default 1).
- `--filter REGEX` — run only cases whose name matches the regex.
- `--merge` — merge new results into an existing `--out` by case name.
- `--out PATH` — JSON results file (default `bench/results.json`).
- `--markdown PATH` — Markdown report path (default `bench/RESULTS.md`).
- `--data DIR` — corpus directory (default `bench-data`).
- `--ours PATH` — `ratgrep` binary (default `bin/ratgrep`).

## Results

Results are written to `bench/results.json` and `bench/RESULTS.md`. The
older results in those default files use ripgrep 15.2.0. The main README has
the latest comparison with ripgrep 16.0.0 and its methodology. Its raw
measurements are saved in `bench/results-rg16-2026-12-29.json`. The generated
reports show best times, while the main README reports medians. The older
`benchsuite` results have not been rerun against ripgrep 16.0.0.
