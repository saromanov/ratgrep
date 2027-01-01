# ratgrep

[![Rattlebell downloads](https://rattlebell.com/packages/ratgrep/downloads.svg)](https://rattlebell.com/packages/ratgrep)

ripgrep-compatible file search tool written in
[Rattle](https://github.com/anthropics/rattle) (a Rust-like dialect),
distributed as a single binary.

ratgrep is an independent implementation of the
[ripgrep](https://github.com/BurntSushi/ripgrep) command-line interface and
search semantics. It is not affiliated with or endorsed by the ripgrep
project or Anthropic.

## Highlights

- Own regex engine: parser, Thompson NFA / PikeVM, literal, alternation and
  required-literal prefilters, SIMD `u8x64`, fast line path (`line_fast`).
- Parallel directory walk with gitignore rules, globs, type filters, hidden
  and symlink handling.
- Overlapped walk and search through a dynamic queue / streaming sink.
- Multi-threaded block search for large files (`>16MB`) via
  `FileExt::read_at`.
- Unicode case folding, character classes and scripts.
- Rattle-specific optimizations: whole-program `-O3` compilation,
  `#[inline(always)]` on hot helpers, checked slice indexing in
  hot byte loops, SIMD line counting/NUL search and streaming I/O.
- Stdin support, binary file detection and handling, context, replacement,
  count/only-matching modes.

## Requirements

- Linux x86-64.
- Rattle toolchain installed at `~/.rattle` (upstream commit `3237c149`):

```bash
export PATH="$HOME/.rattle/bin:$PATH"
```

The sources are written in the Rattle Rust dialect in `.rt` files, with
`#![dialect(Rust)]` in `src/main.rt`.

Note: the Rattle distribution is unofficial and is not affiliated with or
endorsed by Anthropic. ratgrep is independent and is not affiliated with
ripgrep.

## Installation

### Rattlebell source package

To add the [ratgrep sources](https://rattlebell.com/packages/ratgrep) to an
existing Rattlebell project, run:

```bash
bell add ratgrep
```

By default, [bell](https://rattlebell.com/docs/platform-checks) requires
registry acceptance and a release age of at least 72 hours. The package
contains source files only. To install the standalone CLI, use the GitHub
checkout below.

### Build and install the CLI

```bash
git clone https://github.com/saromanov/ratgrep.git
cd ratgrep
./build.sh
```

`build.sh` builds `bin/ratgrep` by running
`rattle build --unproved -O3 --whole-program` (whole-program O3 optimization,
using the toolchain's prebuilt `.rti` library crates and
`--library-crates`; it also adds `${RATTLE_HOME:-$HOME/.rattle}/bin` to
`PATH`).

Install to `~/.local/bin/ratgrep`:

```bash
./install.sh
```

Or pass a destination directory:

```bash
./install.sh /usr/local/bin
```

Then verify:

```bash
ratgrep --version
```

## Usage

```
ratgrep [OPTIONS] PATTERN [PATH...]
```

Examples (including the README benchmark cases):

```bash
# Linux kernel: SUSPEND definitions
ratgrep -n -w '[A-Z]+_SUSPEND'

# Unrestricted walk with a C type filter
ratgrep -uuu -tc -n -w '[A-Z]+_SUSPEND'

# Subtitles: Sherlock followed by a capitalized word
ratgrep -w 'Sherlock [A-Z]\w+' file

# Long words
ratgrep '[A-Za-z]{30}' file

# Frequent literal
ratgrep the file

# Read from stdin
cat file | ratgrep pattern
```

## Supported options and flags

- Line numbers: `-n` / `--line-number`, `-N` / `--no-line-number`
- Whole word matching: `-w` / `--word-regexp`
- Case: `-i` / `--ignore-case`, `-s` / `--case-sensitive`, `-S` / `--smart-case`
- Unrestricted mode: `-u` / `--unrestricted`, `-uu`, `-uuu`
  (`-u` skips ignore files, `-uu` also includes hidden files, `-uuu` also
  includes binary files)
- Ignoring: `--no-ignore`, `--hidden` / `--no-hidden`
- Binary files: `-a` / `--text`, `--binary` / `--no-binary`
- Types: `-t` / `--type TYPE`, `-T` / `--type-not TYPE`
- Glob filters: `-g` / `--glob GLOB`, `--iglob GLOB`
- Patterns: `-e` / `--regexp PATTERN`, `-f` / `--file FILE`
- Literals and inversion: `-F` / `--fixed-strings`, `-v` / `--invert-match`
- Counts and lists: `-c` / `--count`, `--count-matches`,
  `-l` / `--files-with-matches`, `--files-without-match`
- Only matches: `-o` / `--only-matching`
- Quiet mode: `-q` / `--quiet` / `--silent`
- File names: `-H` / `--with-filename`, `-I` / `--no-filename`
- Limit and replacement: `-m` / `--max-count N`, `-r` / `--replace TEXT`
- Context: `-A` / `--after-context N`, `-B` / `--before-context N`,
  `-C` / `--context N`
- Color: `--color WHEN` (`never`, `always`, `ansi`, `auto`)
- Performance: `--mmap` / `--no-mmap` (accepted for compatibility),
  `-j` / `--threads N`
- Misc: `--files`, `-x` / `--line-regexp`, `--` (end of flags),
  `-h` / `--help`, `-V` / `--version`

## Architecture and files

- `src/main.rt` — entry point, CLI parsing, help and version output;
  `#![dialect(Rust)]` selects the Rust dialect for the crate.
- `src/config.rt` — argument parser, pattern combination, `-F`, `-x`,
  smart-case.
- `src/regex.rt` — own regex engine: parser, Thompson NFA / PikeVM,
  literal/alternation/required-literal optimizations and prefilters, SIMD
  `u8x64`, fast path `line_fast`; `new_line` — line mode in which character
  classes do not match `\n`.
- `src/unicode.rt` — UTF-8 handling, categories and scripts, case folding,
  tables.
- `src/glob.rt` — glob patterns, gitignore rules, file types.
- `src/walk.rt` — parallel tree walk with a dynamic directory queue, ignore
  index on `Arc<RuleSet>` and `RuleIndex`, `-t`/`-T`/`-g` filters, hidden
  files and symlinks; `collect_files_with` is a streaming sink with a reused
  scratch buffer.
- `src/search.rt` — line-oriented search, overlapped walk and search via
  `PathQueue`/`Condvar`, block-based multi-threaded search of large files
  (`>16MB`) via `FileExt::read_at`, SIMD line counting and NUL search, output
  formatting, binary file messages, stdin reading.

## Verification

From the checkout, use Rattlebell to install the pinned compiler and proof
kit, inspect open goals, and get the final verdict:

```bash
bell toolchain install --proof-kit --frozen-lockfile
bell prove
bell check
```

For the Rust dialect, the proof covers absence of undefined behavior.
It does not rule out panics or guarantee that search results are correct.
The standalone build above skips verification.

## Tests

GitHub Actions runs the build and both test suites on every pull request
on Ubuntu 24.04 x86-64 with Rattle `3237c1496` and ripgrep 16.0.0.

Cross-check `ratgrep` against ripgrep (tested with 16.0.0):

```bash
python3 tests/conformance.py
```

The test needs a reference `rg` binary: set `REF_RG=/path/to/rg` or have
ripgrep (`rg`) in `PATH`. If no reference is found it exits with
`reference ripgrep (rg) not found: install ripgrep or set REF_RG`.

Current result: `60 passed, 0 failed (total 60)`.

### Unicode compatibility

ratgrep uses [Unicode 17.0.0](https://www.unicode.org/Public/17.0.0/ucd/).
Its `\w` class includes alphabetic characters, marks, decimal digits, connector
punctuation and join controls. The default regex engine in ripgrep 16.0.0
uses Unicode 16.0.0. On all Unicode scalar values, ratgrep matches 149,366
characters with `\w`, including all 144,667 matched by that ripgrep release.
The additional 4,699 characters were introduced in Unicode 17.0. Of these,
35 are in the Basic Multilingual Plane. This difference is intentional and
can also affect `\W` and word boundaries.

Run the exhaustive `\w` check separately with the same `REF_RG` setting:

```bash
python3 tests/unicode_word.py
```

The test checks the exact Unicode 17.0 set using a stored digest and verifies
that ratgrep covers every character matched by the reference. It needs no
network access. To compare directly with the official data, pass a local
[UCD.zip](https://www.unicode.org/Public/17.0.0/ucd/UCD.zip) as the argument.

## Benchmarks

```bash
python3 bench/run_benchmarks.py --suite readme
python3 bench/run_benchmarks.py --suite benchsuite
```

- `--suite readme` — 7 cases from the ripgrep README: 2 Linux, 5 subtitles.
  Corpora live in `bench-data/`: full `en.txt` (9.97GB), Linux (79k files).
- `--suite benchsuite` — 30 commands from the upstream benchsuite: reference
  `rg` and `ratgrep` on the same arguments.
- `--iterations`, `--warmup`, `--filter`, `--merge`, `--out`, `--markdown` —
  run parameters and output options.

The corpora are not included in the repository; see `bench/README.md` and
`bench/prepare_corpora.sh` for setup. Results are written to
`bench/results.json` and `bench/RESULTS.md`.

The README results below compare ratgrep 0.1.1 with ripgrep 16.0.0.
The existing `bench/results.json` and `bench/RESULTS.md` contain the older
ripgrep 15.2.0 results.

### README benchmark results

Corpora:

- Linux — `bench-data/linux`, a BurntSushi/linux checkout: 79,435 git files,
  2.4 GB, `vmlinux` built.
- Subtitles — `bench-data/subtitles/en.txt`: 9,970,000,000+ bytes,
  337,845,355 lines, OpenSubtitles 2016 en.

Measured on December 29, 2026, on Linux x86-64 with an Intel Core i7-9750H
(6 cores, 12 threads). Each case used one warmup and three measured runs per
tool, alternating their order. The table shows median elapsed times and the
ratio of ripgrep's median to ratgrep's median. The machine was under load and
using swap. In two subtitle cases ratgrep's individual times ranged from about
6 to 20 seconds, so results may vary substantially with system conditions.
Line counts and exit codes matched in all seven cases; output was not compared
byte for byte. Raw measurements are in
[`bench/results-rg16-2026-12-29.json`](bench/results-rg16-2026-12-29.json).

| Case | Command | Lines | Ours (s) | Ref (s) | Speedup | Status |
|---|---|---|---|---|---|---|
| linux_default | `ratgrep -n -w '[A-Z]+_SUSPEND' .` | 538 | 0.2721 | 0.3487 | 1.28x | ok |
| linux_uuu_tc | `ratgrep -uuu -tc -n -w '[A-Z]+_SUSPEND' .` | 451 | 0.2330 | 0.2459 | 1.06x | ok |
| en_sherlock | `ratgrep -w 'Sherlock [A-Z]\w+' subtitles/en.txt` | 5276 | 18.5422 | 28.5079 | 1.54x | ok |
| en_sherlock_n | `ratgrep -n -w 'Sherlock [A-Z]\w+' subtitles/en.txt` | 5276 | 18.0124 | 27.2118 | 1.51x | ok |
| en_surround | `ratgrep -w '[A-Z]\w+ Sherlock [A-Z]\w+' subtitles/en.txt` | 346 | 6.0035 | 26.2095 | 4.37x | ok |
| en_long | `ratgrep '[A-Za-z]{30}' subtitles/en.txt` | 5501 | 6.1034 | 44.1758 | 7.24x | ok |
| en_the | `ratgrep the subtitles/en.txt` | 63651604 | 13.3913 | 38.9179 | 2.91x | ok |

In this run, ratgrep's median was faster in all seven cases. The Linux
results differ by 1.06x-1.28x and the subtitle results by 1.51x-7.24x.

`bench/run_benchmarks.py --suite benchsuite` supports 30 reference `rg`
commands from the upstream benchsuite (`ratgrep` runs on the same arguments:
Linux, English, Russian when `ru.txt` is present). In the earlier results
against ripgrep 15.2.0, 14 of 16 Linux commands were faster than the reference;
only `linux_no_literal_n` (0.23x)
and `linux_no_literal_n_ascii` (0.19x) are slower — patterns without a
literal (`\w{5}\s+\w{5}...`).

## Limitations

- No PCRE2, lookaround, backrefs or POSIX classes.
- No compressed files and no encodings other than UTF-8.
- Colored output is not implemented (`--color` is accepted).
- Context `-A`/`-B`/`-C` does not print neighboring lines on the block path
  for files `>16MB`.
- `BINARY_CHECK=8192`: a NUL past the first 8KB is not treated as a binary
  file marker.
- `--iglob`: case-insensitivity is ASCII-only.
- `-S` (smart-case): uppercase detection is ASCII-only.
- Replacement groups `$1` are not supported; only `$0`/`${0}`/`$$` work.

## Credits and license

Original ripgrep: [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep).
Rattle: [anthropics/rattle](https://github.com/anthropics/rattle).
ratgrep is an independent implementation in Rattle, not a fork and not
affiliated with the original project.

Licensed under the Apache License, Version 2.0. See `LICENSE` and `NOTICE`.
