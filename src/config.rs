#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CaseMode {
    Sensitive,
    Insensitive,
    Smart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Auto,
    Always,
    Never,
}

pub struct Config {
    pub patterns: Vec<String>,
    pub paths: Vec<String>,
    pub line_number: bool,
    pub word: bool,
    pub case_mode: CaseMode,
    pub unrestricted: u8,
    pub hidden: bool,
    pub no_ignore: bool,
    pub text: bool,
    pub binary: bool,
    pub types: Vec<String>,
    pub anti_types: Vec<String>,
    pub globs: Vec<String>,
    pub fixed: bool,
    pub invert: bool,
    pub count: bool,
    pub count_matches: bool,
    pub files_with_matches: bool,
    pub files_without_match: bool,
    pub only_matching: bool,
    pub quiet: bool,
    pub with_filename: Option<bool>,
    pub max_count: Option<usize>,
    pub replace: Option<String>,
    pub before: usize,
    pub after: usize,
    pub color: ColorMode,
    pub threads: usize,
    pub files_mode: bool,
    pub line_regexp: bool,
    pub help: bool,
    pub version: bool,
    pub default_path: bool,
}

pub struct PatternSpec {
    pub pattern: String,
    pub fixed: bool,
    pub case_insensitive: bool,
}

fn parse_usize(value: &str, flag: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(v) => Ok(v),
        Err(_) => Err(format!("invalid value for {}: {}", flag, value)),
    }
}

fn take_value(inline: Option<&str>, args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    match inline {
        Some(v) => Ok(v.to_string()),
        None => {
            if *i + 1 >= args.len() {
                return Err(format!("flag {} needs a value", flag));
            }
            *i += 1;
            Ok(args[*i].clone())
        }
    }
}

fn add_patterns_from_file(patterns: &mut Vec<String>, path: &str) -> Result<(), String> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => return Err(format!("{}: {}", path, e)),
    };
    let bytes = content.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'\n' {
            end += 1;
        }
        let mut le = end;
        if le > start && bytes[le - 1] == b'\r' {
            le -= 1;
        }
        if le > start {
            patterns.push(content[start..le].to_string());
        }
        start = if end < bytes.len() { end + 1 } else { end };
    }
    Ok(())
}

pub fn parse_args(args: &[String]) -> Result<Config, String> {
    let mut patterns: Vec<String> = Vec::new();
    let mut pattern_explicit = false;
    let mut positions: Vec<String> = Vec::new();
    let mut line_number = false;
    let mut word = false;
    let mut case_mode = CaseMode::Sensitive;
    let mut unrestricted: u8 = 0;
    let mut no_ignore_flag = false;
    let mut hidden_opt: Option<bool> = None;
    let mut binary_opt: Option<bool> = None;
    let mut text_flag = false;
    let mut types: Vec<String> = Vec::new();
    let mut anti_types: Vec<String> = Vec::new();
    let mut globs: Vec<String> = Vec::new();
    let mut fixed = false;
    let mut invert = false;
    let mut count = false;
    let mut count_matches = false;
    let mut files_with_matches = false;
    let mut files_without_match = false;
    let mut only_matching = false;
    let mut quiet = false;
    let mut with_filename: Option<bool> = None;
    let mut max_count: Option<usize> = None;
    let mut replace: Option<String> = None;
    let mut before = 0usize;
    let mut after = 0usize;
    let mut color = ColorMode::Auto;
    let mut threads = 0usize;
    let mut files_mode = false;
    let mut line_regexp = false;
    let mut help = false;
    let mut version = false;
    let mut default_path = false;

    let mut end_opts = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];

        if end_opts {
            positions.push(arg.clone());
            i += 1;
            continue;
        }

        if arg == "--" {
            end_opts = true;
            i += 1;
            continue;
        }

        if arg == "-" || arg.as_bytes().len() == 0 || arg.as_bytes()[0] != b'-' {
            positions.push(arg.clone());
            i += 1;
            continue;
        }

        if arg.len() >= 2 && arg.as_bytes()[1] == b'-' {
            let eq = arg.find('=');
            let name: &str = match eq {
                Some(idx) => &arg[..idx],
                None => arg.as_str(),
            };
            let inline: Option<&str> = match eq {
                Some(idx) => Some(&arg[idx + 1..]),
                None => None,
            };
            match name {
                "--line-number" => line_number = true,
                "--no-line-number" => line_number = false,
                "--word-regexp" => word = true,
                "--ignore-case" => case_mode = CaseMode::Insensitive,
                "--case-sensitive" => case_mode = CaseMode::Sensitive,
                "--smart-case" => case_mode = CaseMode::Smart,
                "--unrestricted" => unrestricted = unrestricted.saturating_add(1),
                "--no-ignore" => no_ignore_flag = true,
                "--hidden" => hidden_opt = Some(true),
                "--no-hidden" => hidden_opt = Some(false),
                "--text" => text_flag = true,
                "--no-text" => text_flag = false,
                "--binary" => binary_opt = Some(true),
                "--no-binary" => binary_opt = Some(false),
                "--fixed-strings" => fixed = true,
                "--invert-match" => invert = true,
                "--count" => count = true,
                "--count-matches" => count_matches = true,
                "--files-with-matches" => files_with_matches = true,
                "--files-without-match" => files_without_match = true,
                "--only-matching" => only_matching = true,
                "--quiet" | "--silent" => quiet = true,
                "--with-filename" => with_filename = Some(true),
                "--no-filename" => with_filename = Some(false),
                "--no-mmap" | "--mmap" => {}
                "--files" => files_mode = true,
                "--line-regexp" => line_regexp = true,
                "--version" => version = true,
                "--help" => help = true,
                "--type" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    types.push(value);
                }
                "--type-not" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    anti_types.push(value);
                }
                "--glob" | "--iglob" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    globs.push(value);
                }
                "--regexp" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    patterns.push(value);
                    pattern_explicit = true;
                }
                "--file" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    add_patterns_from_file(&mut patterns, &value)?;
                    pattern_explicit = true;
                }
                "--max-count" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    max_count = Some(parse_usize(&value, name)?);
                }
                "--replace" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    replace = Some(value);
                }
                "--after-context" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    after = parse_usize(&value, name)?;
                }
                "--before-context" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    before = parse_usize(&value, name)?;
                }
                "--context" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    let n = parse_usize(&value, name)?;
                    before = n;
                    after = n;
                }
                "--color" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    match value.as_str() {
                        "always" | "ansi" => color = ColorMode::Always,
                        "never" => color = ColorMode::Never,
                        "auto" => color = ColorMode::Auto,
                        _ => return Err(format!("invalid value for {}: {}", name, value)),
                    }
                }
                "--threads" => {
                    let value = take_value(inline, args, &mut i, name)?;
                    threads = parse_usize(&value, name)?;
                }
                _ => return Err(format!("unrecognized flag {}", name)),
            }
            i += 1;
            continue;
        }

        let bytes = arg.as_bytes();
        let mut j = 1usize;
        while j < bytes.len() {
            let c = bytes[j];
            j += 1;
            match c {
                b'n' => line_number = true,
                b'N' => line_number = false,
                b'w' => word = true,
                b'i' => case_mode = CaseMode::Insensitive,
                b's' => case_mode = CaseMode::Sensitive,
                b'S' => case_mode = CaseMode::Smart,
                b'u' => unrestricted = unrestricted.saturating_add(1),
                b'a' => text_flag = true,
                b'F' => fixed = true,
                b'v' => invert = true,
                b'c' => count = true,
                b'l' => files_with_matches = true,
                b'o' => only_matching = true,
                b'q' => quiet = true,
                b'H' => with_filename = Some(true),
                b'I' => with_filename = Some(false),
                b'x' => line_regexp = true,
                b'V' => version = true,
                b'h' => help = true,
                b'e' | b'f' | b't' | b'T' | b'g' | b'm' | b'r' | b'A' | b'B' | b'C' | b'j' => {
                    let rest = &arg[j..];
                    let value = if rest.len() > 0 {
                        rest.to_string()
                    } else {
                        if i + 1 >= args.len() {
                            return Err(format!("flag -{} needs a value", c as char));
                        }
                        i += 1;
                        args[i].clone()
                    };
                    match c {
                        b'e' => {
                            patterns.push(value);
                            pattern_explicit = true;
                        }
                        b'f' => {
                            add_patterns_from_file(&mut patterns, &value)?;
                            pattern_explicit = true;
                        }
                        b't' => types.push(value),
                        b'T' => anti_types.push(value),
                        b'g' => globs.push(value),
                        b'm' => max_count = Some(parse_usize(&value, "-m")?),
                        b'r' => replace = Some(value),
                        b'A' => after = parse_usize(&value, "-A")?,
                        b'B' => before = parse_usize(&value, "-B")?,
                        b'C' => {
                            let n = parse_usize(&value, "-C")?;
                            before = n;
                            after = n;
                        }
                        b'j' => threads = parse_usize(&value, "-j")?,
                        _ => {}
                    }
                    j = bytes.len();
                }
                _ => return Err(format!("unrecognized flag -{}", c as char)),
            }
        }
        i += 1;
    }

    if threads == 0 {
        threads = match std::thread::available_parallelism() {
            Ok(n) => n.get(),
            Err(_) => 4,
        };
    }

    let hidden = match hidden_opt {
        Some(v) => v,
        None => unrestricted >= 2,
    };
    let no_ignore = no_ignore_flag || unrestricted >= 1;
    let text = text_flag;
    let binary = match binary_opt {
        Some(v) => v,
        None => unrestricted >= 3,
    };

    let mut paths: Vec<String> = Vec::new();
    if help || version {
        return Ok(Config {
            patterns: patterns,
            paths: paths,
            line_number: line_number,
            word: word,
            case_mode: case_mode,
            unrestricted: unrestricted,
            hidden: hidden,
            no_ignore: no_ignore,
            text: text,
            binary: binary,
            types: types,
            anti_types: anti_types,
            globs: globs,
            fixed: fixed,
            invert: invert,
            count: count,
            count_matches: count_matches,
            files_with_matches: files_with_matches,
            files_without_match: files_without_match,
            only_matching: only_matching,
            quiet: quiet,
            with_filename: with_filename,
            max_count: max_count,
            replace: replace,
            before: before,
            after: after,
            color: color,
            threads: threads,
            files_mode: files_mode,
            line_regexp: line_regexp,
            help: help,
            version: version,
            default_path: false,
        });
    }

    if files_mode {
        let mut k = 0usize;
        while k < positions.len() {
            paths.push(positions[k].clone());
            k += 1;
        }
        if paths.is_empty() {
            paths.push(".".to_string());
            default_path = true;
        }
    } else {
        if !pattern_explicit {
            if positions.is_empty() {
                return Err("no pattern given".to_string());
            }
            patterns.push(positions[0].clone());
            let mut k = 1usize;
            while k < positions.len() {
                paths.push(positions[k].clone());
                k += 1;
            }
        } else {
            let mut k = 0usize;
            while k < positions.len() {
                paths.push(positions[k].clone());
                k += 1;
            }
        }
        if paths.is_empty() {
            paths.push(".".to_string());
            default_path = true;
        }
        if patterns.is_empty() {
            return Err("no pattern given".to_string());
        }
    }

    Ok(Config {
        patterns: patterns,
        paths: paths,
        line_number: line_number,
        word: word,
        case_mode: case_mode,
        unrestricted: unrestricted,
        hidden: hidden,
        no_ignore: no_ignore,
        text: text,
        binary: binary,
        types: types,
        anti_types: anti_types,
        globs: globs,
        fixed: fixed,
        invert: invert,
        count: count,
        count_matches: count_matches,
        files_with_matches: files_with_matches,
        files_without_match: files_without_match,
        only_matching: only_matching,
        quiet: quiet,
        with_filename: with_filename,
        max_count: max_count,
        replace: replace,
        before: before,
        after: after,
        color: color,
        threads: threads,
        files_mode: files_mode,
        line_regexp: line_regexp,
        help: help,
        version: version,
        default_path: default_path,
    })
}

fn escape_fixed(pattern: &str) -> String {
    let bytes = pattern.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let meta = b == b'\\'
            || b == b'.'
            || b == b'+'
            || b == b'*'
            || b == b'?'
            || b == b'('
            || b == b')'
            || b == b'|'
            || b == b'['
            || b == b']'
            || b == b'{'
            || b == b'}'
            || b == b'^'
            || b == b'$';
        if meta {
            out.push(b'\\');
        }
        out.push(b);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(_) => pattern.to_string(),
    }
}

pub fn build_pattern(cfg: &Config) -> Result<PatternSpec, String> {
    if cfg.patterns.is_empty() {
        return Err("no pattern given".to_string());
    }
    let mut has_upper = false;
    let mut pi = 0usize;
    while pi < cfg.patterns.len() && !has_upper {
        let bytes = cfg.patterns[pi].as_bytes();
        let mut bi = 0usize;
        while bi < bytes.len() {
            let b = bytes[bi];
            if b >= b'A' && b <= b'Z' {
                has_upper = true;
                break;
            }
            bi += 1;
        }
        pi += 1;
    }
    let case_insensitive = match cfg.case_mode {
        CaseMode::Sensitive => false,
        CaseMode::Insensitive => true,
        CaseMode::Smart => !has_upper,
    };

    let count = cfg.patterns.len();
    let need_escape = cfg.fixed && (count > 1 || cfg.line_regexp);
    let mut parts: Vec<String> = Vec::new();
    let mut k = 0usize;
    while k < count {
        if need_escape {
            parts.push(escape_fixed(&cfg.patterns[k]));
        } else {
            parts.push(cfg.patterns[k].clone());
        }
        k += 1;
    }

    let mut combined = String::new();
    if parts.len() == 1 {
        combined.push_str(&parts[0]);
    } else {
        let mut si = 0usize;
        while si < parts.len() {
            if si > 0 {
                combined.push('|');
            }
            combined.push_str("(?:");
            combined.push_str(&parts[si]);
            combined.push(')');
            si += 1;
        }
    }
    if cfg.line_regexp {
        let mut wrapped = String::new();
        wrapped.push_str("^(?:");
        wrapped.push_str(&combined);
        wrapped.push_str(")$");
        combined = wrapped;
    }
    let fixed_effective = cfg.fixed && !need_escape && count == 1;
    Ok(PatternSpec {
        pattern: combined,
        fixed: fixed_effective,
        case_insensitive: case_insensitive,
    })
}
