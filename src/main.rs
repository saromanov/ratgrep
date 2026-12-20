mod config;
mod glob;
mod regex;
mod search;
mod unicode;
mod walk;

use std::io::Write;

const HELP: &str = "ratgrep 0.1.0 (ripgrep-compatible, Rattle)\n\nUSAGE:\n    ratgrep [OPTIONS] PATTERN [PATH...]\n    ratgrep [OPTIONS] -e PATTERN ... [PATH...]\n    ratgrep [OPTIONS] -f PATHEXT [PATH...]\n\nOPTIONS:\n    -e, --regexp PATTERN          Add a pattern\n    -f, --file FILE               Read patterns from a file\n    -F, --fixed-strings           Treat patterns as literal strings\n    -i, --ignore-case             Case insensitive search\n    -s, --case-sensitive          Case sensitive search\n    -S, --smart-case              Smart case search\n    -w, --word-regexp             Only match whole words\n    -x, --line-regexp             Only match whole lines\n    -v, --invert-match            Invert matching\n    -n, --line-number             Show line numbers\n    -N, --no-line-number          Do not show line numbers\n    -c, --count                   Count matching lines\n        --count-matches           Count matches\n    -l, --files-with-matches      Print files with matches\n        --files-without-match     Print files without matches\n    -o, --only-matching           Print only matched parts\n    -q, --quiet                   Do not print results\n    -H, --with-filename           Show file name\n    -I, --no-filename             Do not show file name\n    -m, --max-count N             Limit matches per file\n    -r, --replace TEXT            Replace matches in output\n    -A, --after-context N         Show N lines after matches\n    -B, --before-context N        Show N lines before matches\n    -C, --context N               Show N lines around matches\n    -t, --type TYPE               Search files of TYPE\n    -T, --type-not TYPE           Do not search files of TYPE\n    -g, --glob GLOB               Include or exclude files by glob\n        --iglob GLOB              Case insensitive glob\n    -u, --unrestricted            No ignore, hidden, binary (-uuu)\n        --no-ignore               Do not respect ignore files\n        --hidden                  Search hidden files\n        --no-hidden               Do not search hidden files\n    -a, --text                    Search binary files as text\n        --files                   Print files that would be searched\n    -j, --threads N               Number of threads\n        --color WHEN              When to use colors (never, always, auto)\n        --mmap, --no-mmap         Accepted for compatibility\n    -h, --help                    Show this help\n    -V, --version                 Show version\n";

fn print_help() {
    let mut lock = std::io::stdout().lock();
    let _ = lock.write_all(HELP.as_bytes());
}

fn print_version() {
    let mut lock = std::io::stdout().lock();
    let _ = lock.write_all(b"ratgrep 0.1.0\n");
}

fn main() -> u8 {
    let mut args: Vec<String> = Vec::new();
    let mut it = std::env::args();
    match it.next() {
        Some(_) => {}
        None => {}
    }
    while let Some(a) = it.next() {
        args.push(a);
    }
    let cfg = match config::parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ratgrep: {}", e);
            return 2;
        }
    };
    if cfg.help {
        print_help();
        return 0;
    }
    if cfg.version {
        print_version();
        return 0;
    }
    if cfg.files_mode {
        return search::run_files(&cfg);
    }
    let spec = match config::build_pattern(&cfg) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ratgrep: {}", e);
            return 2;
        }
    };
    let re = match regex::Regex::new_line(&spec.pattern, spec.case_insensitive, cfg.word, spec.fixed) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ratgrep: regex parse error: {}", e);
            return 2;
        }
    };
    search::run(&cfg, &re)
}
