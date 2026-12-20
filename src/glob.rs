#[derive(Clone)]
enum Token {
    Lit(char),
    Any,
    Class(bool, Vec<(char, char)>),
    Star,
    StarStar,
    AnyDirs,
}

#[derive(Clone)]
enum Fast {
    None,
    Exact(Vec<u8>),
    Suffix(Vec<u8>),
    Prefix(Vec<u8>),
    Contains(Vec<u8>),
}

#[derive(Clone)]
struct Alt {
    tokens: Vec<Token>,
    fast: Fast,
    needs_chars: bool,
}

fn tokens_need_chars(tokens: &[Token]) -> bool {
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Any => return true,
            Token::Class(_, _) => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

#[derive(Clone)]
pub struct CompiledGlob {
    alts: Vec<Alt>,
    ascii: bool,
}

pub struct GitRule {
    pub pattern: String,
    pub negated: bool,
    pub dir_only: bool,
    pub anchored: bool,
}

fn fold(c: char) -> char {
    c.to_ascii_lowercase()
}

fn eq_char(a: char, b: char, ci: bool) -> bool {
    if ci {
        fold(a) == fold(b)
    } else {
        a == b
    }
}

fn fold_byte(b: u8) -> u8 {
    if b >= b'A' && b <= b'Z' {
        b + 32
    } else {
        b
    }
}

fn eq_byte(a: u8, b: u8, ci: bool) -> bool {
    if ci {
        fold_byte(a) == fold_byte(b)
    } else {
        a == b
    }
}

fn find_closing_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth: usize = 0;
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '{' {
            depth += 1;
        } else if c == '}' {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
        i += 1;
    }
    None
}

fn split_brace_parts(chars: &[char], start: usize, end: usize) -> Vec<Vec<char>> {
    let mut parts: Vec<Vec<char>> = Vec::new();
    let mut cur: Vec<char> = Vec::new();
    let mut depth: usize = 0;
    let mut i = start;
    while i < end {
        let c = chars[i];
        if c == '\\' && i + 1 < end {
            cur.push(c);
            cur.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '{' {
            depth += 1;
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '}' {
            if depth > 0 {
                depth -= 1;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if c == ',' && depth == 0 {
            parts.push(cur);
            cur = Vec::new();
            i += 1;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    parts.push(cur);
    parts
}

fn chars_to_string(chars: &[char]) -> String {
    let mut s = String::new();
    for c in chars {
        s.push(*c);
    }
    s
}

fn expand_char_slice(chars: &[char]) -> Vec<String> {
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == '{' {
            if let Some(end) = find_closing_brace(chars, i) {
                let parts = split_brace_parts(chars, i + 1, end);
                if parts.len() >= 2 {
                    let mut out: Vec<String> = Vec::new();
                    for part in parts {
                        let mut tmp: Vec<char> = Vec::new();
                        tmp.extend_from_slice(&chars[..i]);
                        tmp.extend_from_slice(&part);
                        tmp.extend_from_slice(&chars[end + 1..]);
                        let sub = expand_char_slice(&tmp);
                        for s in sub {
                            out.push(s);
                        }
                    }
                    return out;
                }
            }
        }
        i += 1;
    }
    vec![chars_to_string(chars)]
}

fn expand_braces(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    expand_char_slice(&chars)
}

fn parse_class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut i = start + 1;
    if i >= chars.len() {
        return None;
    }
    let mut neg = false;
    if chars[i] == '!' || chars[i] == '^' {
        neg = true;
        i += 1;
    }
    let mut items: Vec<(char, char)> = Vec::new();
    let mut first = true;
    let mut closed = false;
    while i < chars.len() {
        if chars[i] == ']' && !first {
            closed = true;
            i += 1;
            break;
        }
        let ch;
        if chars[i] == '\\' {
            if i + 1 >= chars.len() {
                return None;
            }
            ch = chars[i + 1];
            i += 2;
        } else {
            ch = chars[i];
            i += 1;
        }
        first = false;
        if i < chars.len() && chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] != ']' {
            let endch;
            if chars[i + 1] == '\\' {
                if i + 2 >= chars.len() {
                    items.push((ch, ch));
                    continue;
                }
                endch = chars[i + 2];
                i += 3;
            } else {
                endch = chars[i + 1];
                i += 2;
            }
            items.push((ch, endch));
        } else {
            items.push((ch, ch));
        }
    }
    if !closed {
        return None;
    }
    Some((Token::Class(neg, items), i))
}

fn tokenize(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if i + 1 < chars.len() {
                tokens.push(Token::Lit(chars[i + 1]));
                i += 2;
            } else {
                tokens.push(Token::Lit('\\'));
                i += 1;
            }
        } else if c == '*' {
            let mut j = i;
            while j < chars.len() && chars[j] == '*' {
                j += 1;
            }
            let count = j - i;
            if count >= 2 {
                if j < chars.len() && chars[j] == '/' {
                    tokens.push(Token::AnyDirs);
                    i = j + 1;
                } else {
                    tokens.push(Token::StarStar);
                    i = j;
                }
            } else {
                tokens.push(Token::Star);
                i += 1;
            }
        } else if c == '?' {
            tokens.push(Token::Any);
            i += 1;
        } else if c == '[' {
            match parse_class(&chars, i) {
                Some((tok, next)) => {
                    tokens.push(tok);
                    i = next;
                }
                None => {
                    tokens.push(Token::Lit('['));
                    i += 1;
                }
            }
        } else {
            tokens.push(Token::Lit(c));
            i += 1;
        }
    }
    tokens
}

fn lits_of(tokens: &[Token]) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Lit(c) => out.push(*c as u8),
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

fn build_fast(tokens: &[Token], ascii: bool) -> Fast {
    if !ascii {
        return Fast::None;
    }
    if let Some(all) = lits_of(tokens) {
        return Fast::Exact(all);
    }
    if tokens.len() >= 1 {
        match tokens[0] {
            Token::Star => {
                if let Some(rest) = lits_of(&tokens[1..]) {
                    return Fast::Suffix(rest);
                }
            }
            _ => {}
        }
    }
    if tokens.len() >= 1 {
        let last = tokens.len() - 1;
        match tokens[last] {
            Token::Star => {
                if let Some(head) = lits_of(&tokens[..last]) {
                    return Fast::Prefix(head);
                }
            }
            _ => {}
        }
    }
    if tokens.len() >= 2 {
        match tokens[0] {
            Token::Star => match tokens[tokens.len() - 1] {
                Token::Star => {
                    if let Some(mid) = lits_of(&tokens[1..tokens.len() - 1]) {
                        return Fast::Contains(mid);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    Fast::None
}

pub fn compile_glob(pattern: &str) -> CompiledGlob {
    let ascii = pattern.is_ascii();
    let mut alts: Vec<Alt> = Vec::new();
    for expanded in expand_braces(pattern) {
        let tokens = tokenize(&expanded);
        let fast = build_fast(&tokens, ascii);
        let needs_chars = tokens_need_chars(&tokens);
        alts.push(Alt {
            tokens,
            fast,
            needs_chars,
        });
    }
    CompiledGlob { alts, ascii }
}

fn class_matches(neg: bool, items: &[(char, char)], c: char, ci: bool) -> bool {
    let fc = if ci { fold(c) } else { c };
    let mut hit = false;
    for item in items {
        let a = item.0;
        let b = item.1;
        let lo = if ci { fold(a) } else { a };
        let hi = if ci { fold(b) } else { b };
        let (lo2, hi2) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        if fc >= lo2 && fc <= hi2 {
            hit = true;
            break;
        }
    }
    if neg {
        !hit
    } else {
        hit
    }
}

fn class_matches_bytes(neg: bool, items: &[(char, char)], c: u8, ci: bool) -> bool {
    let fc = if ci { fold_byte(c) } else { c };
    let mut hit = false;
    for item in items {
        let a = item.0 as u8;
        let b = item.1 as u8;
        let lo = if ci { fold_byte(a) } else { a };
        let hi = if ci { fold_byte(b) } else { b };
        let (lo2, hi2) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        if fc >= lo2 && fc <= hi2 {
            hit = true;
            break;
        }
    }
    if neg {
        !hit
    } else {
        hit
    }
}

fn bytes_eq(a: &[u8], b: &[u8], ci: bool) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if !eq_byte(a[i], b[i], ci) {
            return false;
        }
        i += 1;
    }
    true
}

fn fast_suffix(suffix: &[u8], text: &[u8], ci: bool) -> bool {
    if text.len() < suffix.len() {
        return false;
    }
    let start = text.len() - suffix.len();
    if !bytes_eq(&text[start..], suffix, ci) {
        return false;
    }
    let mut i = 0;
    while i < start {
        if text[i] == b'/' {
            return false;
        }
        i += 1;
    }
    true
}

fn fast_prefix(prefix: &[u8], text: &[u8], ci: bool) -> bool {
    if text.len() < prefix.len() {
        return false;
    }
    if !bytes_eq(&text[..prefix.len()], prefix, ci) {
        return false;
    }
    let mut i = prefix.len();
    while i < text.len() {
        if text[i] == b'/' {
            return false;
        }
        i += 1;
    }
    true
}

fn fast_contains(mid: &[u8], text: &[u8], ci: bool) -> bool {
    let m = mid.len();
    let n = text.len();
    if n < m {
        return false;
    }
    let last = n - m;
    let mut pos = 0;
    while pos <= last {
        if bytes_eq(&text[pos..pos + m], mid, ci) {
            let mut ok = true;
            let mut j = 0;
            while j < pos {
                if text[j] == b'/' {
                    ok = false;
                    break;
                }
                j += 1;
            }
            if ok {
                j = pos + m;
                while j < n {
                    if text[j] == b'/' {
                        ok = false;
                        break;
                    }
                    j += 1;
                }
            }
            if ok {
                return true;
            }
        }
        pos += 1;
    }
    false
}

fn fast_matches(fast: &Fast, text: &[u8], ci: bool) -> bool {
    match fast {
        Fast::None => false,
        Fast::Exact(b) => bytes_eq(b, text, ci),
        Fast::Suffix(b) => fast_suffix(b, text, ci),
        Fast::Prefix(b) => fast_prefix(b, text, ci),
        Fast::Contains(b) => fast_contains(b, text, ci),
    }
}

fn match_bytes_at(tokens: &[Token], mut pi: usize, text: &[u8], mut ti: usize, ci: bool) -> bool {
    let n = text.len();
    while pi < tokens.len() {
        match &tokens[pi] {
            Token::Lit(c) => {
                let b = *c as u8;
                if ti >= n || !eq_byte(text[ti], b, ci) {
                    return false;
                }
                ti += 1;
                pi += 1;
            }
            Token::Any => {
                if ti >= n || text[ti] == b'/' {
                    return false;
                }
                ti += 1;
                pi += 1;
            }
            Token::Class(neg, items) => {
                if ti >= n || text[ti] == b'/' || !class_matches_bytes(*neg, items, text[ti], ci) {
                    return false;
                }
                ti += 1;
                pi += 1;
            }
            Token::Star => {
                let mut end = ti;
                while end < n && text[end] != b'/' {
                    end += 1;
                }
                let mut k = end;
                loop {
                    if match_bytes_at(tokens, pi + 1, text, k, ci) {
                        return true;
                    }
                    if k == ti {
                        return false;
                    }
                    k -= 1;
                }
            }
            Token::StarStar => {
                let mut k = n;
                loop {
                    if match_bytes_at(tokens, pi + 1, text, k, ci) {
                        return true;
                    }
                    if k == ti {
                        return false;
                    }
                    k -= 1;
                }
            }
            Token::AnyDirs => {
                if match_bytes_at(tokens, pi + 1, text, ti, ci) {
                    return true;
                }
                let mut j = ti;
                while j < n {
                    if text[j] == b'/' && match_bytes_at(tokens, pi + 1, text, j + 1, ci) {
                        return true;
                    }
                    j += 1;
                }
                return false;
            }
        }
    }
    ti == n
}

fn matches_tokens_chars(tokens: &[Token], text: &[char], ci: bool) -> bool {
    let p = tokens.len();
    let n = text.len();
    let cols = n + 1;
    let mut dp: Vec<u8> = vec![0u8; (p + 1) * cols];
    dp[p * cols + n] = 1;
    let mut pi = p;
    while pi > 0 {
        pi -= 1;
        let cur = pi * cols;
        let next = (pi + 1) * cols;
        match &tokens[pi] {
            Token::Lit(c) => {
                let mut ti = n;
                while ti > 0 {
                    ti -= 1;
                    if eq_char(text[ti], *c, ci) && dp[next + ti + 1] != 0 {
                        dp[cur + ti] = 1;
                    }
                }
            }
            Token::Any => {
                let mut ti = n;
                while ti > 0 {
                    ti -= 1;
                    if text[ti] != '/' && dp[next + ti + 1] != 0 {
                        dp[cur + ti] = 1;
                    }
                }
            }
            Token::Class(neg, items) => {
                let mut ti = n;
                while ti > 0 {
                    ti -= 1;
                    if text[ti] != '/'
                        && class_matches(*neg, items, text[ti], ci)
                        && dp[next + ti + 1] != 0
                    {
                        dp[cur + ti] = 1;
                    }
                }
            }
            Token::Star => {
                let mut ti = n + 1;
                while ti > 0 {
                    ti -= 1;
                    let mut v = dp[next + ti] != 0;
                    if !v && ti < n && text[ti] != '/' && dp[cur + ti + 1] != 0 {
                        v = true;
                    }
                    if v {
                        dp[cur + ti] = 1;
                    }
                }
            }
            Token::StarStar => {
                let mut ti = n + 1;
                while ti > 0 {
                    ti -= 1;
                    let mut v = dp[next + ti] != 0;
                    if !v && ti < n && dp[cur + ti + 1] != 0 {
                        v = true;
                    }
                    if v {
                        dp[cur + ti] = 1;
                    }
                }
            }
            Token::AnyDirs => {
                let mut suffix = false;
                let mut ti = n + 1;
                while ti > 0 {
                    ti -= 1;
                    if ti < n && text[ti] == '/' && dp[next + ti + 1] != 0 {
                        suffix = true;
                    }
                    if dp[next + ti] != 0 || suffix {
                        dp[cur + ti] = 1;
                    }
                }
            }
        }
    }
    dp[0] != 0
}

impl CompiledGlob {
    pub fn matches(&self, text: &str, case_insensitive: bool) -> bool {
        if self.ascii {
            let bytes = text.as_bytes();
            let mut chars: Vec<char> = Vec::new();
            let mut chars_ready = false;
            let mut ascii_checked = false;
            let mut text_ascii = false;
            for alt in &self.alts {
                if !alt.needs_chars {
                    match alt.fast {
                        Fast::None => {
                            if match_bytes_at(&alt.tokens, 0, bytes, 0, case_insensitive) {
                                return true;
                            }
                        }
                        _ => {
                            if fast_matches(&alt.fast, bytes, case_insensitive) {
                                return true;
                            }
                        }
                    }
                } else {
                    if !ascii_checked {
                        text_ascii = text.is_ascii();
                        ascii_checked = true;
                    }
                    if text_ascii {
                        if match_bytes_at(&alt.tokens, 0, bytes, 0, case_insensitive) {
                            return true;
                        }
                    } else {
                        if !chars_ready {
                            chars = text.chars().collect();
                            chars_ready = true;
                        }
                        if matches_tokens_chars(&alt.tokens, &chars, case_insensitive) {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        let chars: Vec<char> = text.chars().collect();
        for alt in &self.alts {
            if matches_tokens_chars(&alt.tokens, &chars, case_insensitive) {
                return true;
            }
        }
        false
    }
}

pub fn glob_match(pattern: &str, text: &str, case_insensitive: bool) -> bool {
    let compiled = compile_glob(pattern);
    compiled.matches(text, case_insensitive)
}

pub fn parse_gitignore_line(line: &str) -> Option<GitRule> {
    let mut s = line.trim();
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    let mut negated = false;
    if s.starts_with('!') {
        negated = true;
        s = &s[1..];
    }
    let mut dir_only = false;
    if s.ends_with('/') && !s.ends_with("\\/") {
        dir_only = true;
        let len = s.len();
        s = &s[..len - 1];
    }
    let mut anchored = false;
    if s.starts_with('/') {
        anchored = true;
        s = &s[1..];
    }
    if s.contains('/') && !s.contains("\\/") {
        anchored = true;
    }
    if s.is_empty() {
        return None;
    }
    Some(GitRule {
        pattern: s.to_string(),
        negated,
        dir_only,
        anchored,
    })
}

fn strip_dot_slash(path: &str) -> &str {
    if path.starts_with("./") {
        &path[2..]
    } else {
        path
    }
}

pub fn git_rule_matches_compiled(
    compiled: &CompiledGlob,
    rule: &GitRule,
    rel_path: &str,
    is_dir: bool,
) -> bool {
    let path = strip_dot_slash(rel_path);
    if path.is_empty() {
        return false;
    }
    if !rule.anchored {
        let bytes = path.as_bytes();
        let mut start = 0;
        while start < bytes.len() {
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'/' {
                end += 1;
            }
            if end > start {
                let is_last = end == bytes.len();
                let component_is_dir = !is_last || is_dir;
                if (!rule.dir_only || component_is_dir)
                    && compiled.matches(&path[start..end], false)
                {
                    return true;
                }
            }
            start = end + 1;
        }
        return false;
    }
    if (!rule.dir_only || is_dir) && compiled.matches(path, false) {
        return true;
    }
    let slash = b'/';
    let mut i = 0;
    while i < path.len() {
        if path.as_bytes()[i] == slash {
            if i > 0 && compiled.matches(&path[..i], false) {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub fn git_rule_matches(rule: &GitRule, rel_path: &str, is_dir: bool) -> bool {
    let compiled = compile_glob(&rule.pattern);
    git_rule_matches_compiled(&compiled, rule, rel_path, is_dir)
}

fn basename_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

fn ends_any(base: &str, suffixes: &[&str]) -> bool {
    for s in suffixes {
        if base.ends_with(s) {
            return true;
        }
    }
    false
}

fn names_any(base: &str, names: &[&str]) -> bool {
    for n in names {
        if base == *n {
            return true;
        }
    }
    false
}

pub fn type_matches(name: &str, path: &str) -> bool {
    let base = basename_of(path);
    match name {
        "c" => ends_any(base, &[".c", ".h", ".H", ".c.in", ".h.in", ".H.in", ".cats"]),
        "cpp" | "c++" => ends_any(
            base,
            &[
                ".C", ".h", ".H", ".cc", ".cpp", ".cxx", ".c++", ".hh", ".hpp", ".hxx",
                ".h++", ".inl", ".ipp", ".tpp", ".tcc",
            ],
        ),
        "rust" => ends_any(base, &[".rs"]),
        "py" | "python" => ends_any(base, &[".py", ".pyi"]),
        "go" => ends_any(base, &[".go"]),
        "js" | "javascript" => ends_any(base, &[".js", ".jsx", ".mjs", ".cjs"]),
        "ts" | "typescript" => ends_any(base, &[".ts", ".tsx", ".mts", ".cts"]),
        "json" => ends_any(base, &[".json"]),
        "md" | "markdown" => ends_any(base, &[".md", ".markdown"]),
        "txt" | "text" => ends_any(base, &[".txt"]),
        "html" => ends_any(base, &[".html", ".htm"]),
        "css" => ends_any(base, &[".css"]),
        "sh" | "shell" => ends_any(base, &[".sh"]),
        "java" => ends_any(base, &[".java"]),
        "toml" => ends_any(base, &[".toml"]),
        "yaml" | "yml" => ends_any(base, &[".yaml", ".yml"]),
        "xml" => ends_any(base, &[".xml"]),
        "sql" => ends_any(base, &[".sql"]),
        "php" => ends_any(base, &[".php", ".php3", ".php4", ".php5", ".phtml"]),
        "rb" | "ruby" => {
            ends_any(base, &[".rb", ".gemspec"]) || names_any(base, &["Rakefile"])
        }
        "swift" => ends_any(base, &[".swift"]),
        "kotlin" | "kt" => ends_any(base, &[".kt", ".kts"]),
        "lua" => ends_any(base, &[".lua"]),
        "perl" | "pl" => ends_any(base, &[".pl", ".pm", ".t"]),
        "proto" => ends_any(base, &[".proto"]),
        "zig" => ends_any(base, &[".zig"]),
        "dart" => ends_any(base, &[".dart"]),
        "scala" => ends_any(base, &[".scala", ".sbt"]),
        "elixir" | "ex" => ends_any(base, &[".ex", ".exs"]),
        "erlang" | "erl" => ends_any(base, &[".erl", ".hrl"]),
        "haskell" | "hs" => ends_any(base, &[".hs", ".lhs"]),
        "ocaml" | "ml" => ends_any(base, &[".ml", ".mli"]),
        "r" => ends_any(base, &[".r", ".R", ".Rmd"]),
        "julia" | "jl" => ends_any(base, &[".jl"]),
        "objc" => ends_any(base, &[".m", ".h"]),
        "cs" | "csharp" => ends_any(base, &[".cs"]),
        "csv" => ends_any(base, &[".csv"]),
        "tsv" => ends_any(base, &[".tsv"]),
        "ini" => ends_any(base, &[".ini"]),
        "cmake" => {
            ends_any(base, &[".cmake"]) || names_any(base, &["CMakeLists.txt"])
        }
        "make" => {
            ends_any(base, &["Makefile", "makefile"])
                || names_any(base, &["GNUmakefile"])
        }
        "docker" => {
            ends_any(base, &["Dockerfile", ".dockerfile"])
                || names_any(base, &["Dockerfile"])
        }
        _ => false,
    }
}

pub fn type_matches_any(names: &[String], path: &str) -> bool {
    for name in names {
        if type_matches(name, path) {
            return true;
        }
    }
    false
}
