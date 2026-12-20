use crate::config::Config;
use crate::regex::Regex;
use crate::walk::{self, WalkOptions};
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::FileExt;
use std::simd::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;

const LARGE_THRESHOLD: u64 = 16 * 1024 * 1024;
const BLOCK_SIZE: u64 = 8 * 1024 * 1024;
const BINARY_CHECK: usize = 8192;
const ALIGN_CHUNK: usize = 4096;

struct Outcome {
    hit: bool,
    error_msg: Option<String>,
}

struct PathQueue {
    items: Vec<String>,
    done: bool,
}

struct Hit {
    rel_line: usize,
    start: usize,
    end: usize,
    spans: Vec<(usize, usize)>,
}

struct BlockResult {
    line_count: usize,
    hits: Vec<Hit>,
    hit_counts: Vec<usize>,
    matched_lines: usize,
    match_count: usize,
    data: Vec<u8>,
    error: Option<String>,
}

fn make_walk_options(cfg: &Config) -> WalkOptions {
    WalkOptions {
        hidden: cfg.hidden,
        no_ignore: cfg.no_ignore,
        globs: cfg.globs.clone(),
        types: cfg.types.clone(),
        anti_types: cfg.anti_types.clone(),
        threads: cfg.threads,
    }
}

fn write_stdout(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let mut lock = io::stdout().lock();
    let _ = lock.write_all(bytes);
}

fn append_usize(out: &mut Vec<u8>, mut n: usize) {
    if n == 0 {
        out.push(b'0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut i = 20usize;
    while n > 0 {
        i -= 1;
        tmp[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    out.extend_from_slice(&tmp[i..]);
}

fn push_path(out: &mut Vec<u8>, path: &str) {
    out.extend_from_slice(path.as_bytes());
    out.push(b'\n');
}

fn push_binary_message(out: &mut Vec<u8>, with_filename: bool, display: &str, offset: usize) {
    if with_filename {
        out.extend_from_slice(display.as_bytes());
        out.extend_from_slice(b": ");
    }
    out.extend_from_slice(b"binary file matches (found \"\\0\" byte around offset ");
    append_usize(out, offset);
    out.extend_from_slice(b")\n");
}

fn strip_leading_dot_slash(path: &str) -> String {
    let mut s = path;
    while s.len() >= 2 && s.as_bytes()[0] == b'.' && s.as_bytes()[1] == b'/' {
        s = &s[2..];
    }
    s.to_string()
}

fn strip_default_prefixes(files: &mut Vec<String>) {
    let mut i = 0usize;
    while i < files.len() {
        if files[i].starts_with("./") {
            files[i] = strip_leading_dot_slash(&files[i]);
        }
        i += 1;
    }
}

fn push_count(out: &mut Vec<u8>, path: &str, with_filename: bool, count: usize) {
    if with_filename {
        out.extend_from_slice(path.as_bytes());
        out.push(b':');
    }
    append_usize(out, count);
    out.push(b'\n');
}

fn push_prefix(out: &mut Vec<u8>, cfg: &Config, with_filename: bool, path: &str, lineno: usize, sep: u8) {
    if with_filename {
        out.extend_from_slice(path.as_bytes());
        out.push(sep);
    }
    if cfg.line_number {
        append_usize(out, lineno);
        out.push(sep);
    }
}

fn count_newlines(data: &[u8]) -> usize {
    let needle = u8x64::splat(b'\n');
    let len = data.len();
    let mut i = 0usize;
    let mut count = 0usize;
    while i + 64 <= len {
        let chunk = u8x64::from_slice(&data[i..i + 64]);
        let mask = chunk.simd_eq(needle);
        count += mask.to_bitmask().count_ones() as usize;
        i += 64;
    }
    while i < len {
        if data[i] == b'\n' {
            count += 1;
        }
        i += 1;
    }
    count
}

fn first_nul(data: &[u8]) -> Option<usize> {
    let n = if data.len() < BINARY_CHECK { data.len() } else { BINARY_CHECK };
    let zero = u8x64::splat(0u8);
    let mut i = 0usize;
    while i + 64 <= n {
        let chunk = u8x64::from_slice(&data[i..i + 64]);
        let mask = chunk.simd_eq(zero).to_bitmask();
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i < n {
        if data[i] == 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn alloc_uninit(len: usize) -> Vec<u8> {
    if len == 0 {
        return Vec::new();
    }
    let mut v: Vec<u8> = Vec::with_capacity(len);
    unsafe {
        v.set_len(len);
    }
    v
}

fn find_spans(re: &Regex, line: &[u8], spans: &mut Vec<(usize, usize)>) {
    spans.clear();
    let len = line.len();
    let mut pos = 0usize;
    loop {
        if pos > len {
            break;
        }
        match re.find_at(line, pos) {
            Some(m) => {
                let s = m.start;
                let e = m.end;
                if s < pos || e < s || e > len {
                    break;
                }
                spans.push((s, e));
                if e > s {
                    pos = e;
                } else {
                    if s >= len {
                        break;
                    }
                    pos = s + 1;
                }
            }
            None => break,
        }
    }
}

fn append_replacement(out: &mut Vec<u8>, repl: &[u8], line: &[u8], s: usize, e: usize) {
    let mut i = 0usize;
    while i < repl.len() {
        let b = repl[i];
        if b == b'$' && i + 1 < repl.len() {
            let n = repl[i + 1];
            if n == b'$' {
                out.push(b'$');
                i += 2;
                continue;
            }
            if n == b'{' {
                let mut j = i + 2usize;
                let mut val = 0usize;
                let mut digits = false;
                let mut valid = true;
                while j < repl.len() && repl[j] != b'}' {
                    let d = repl[j];
                    if d >= b'0' && d <= b'9' {
                        val = val * 10 + (d - b'0') as usize;
                        digits = true;
                    } else {
                        valid = false;
                    }
                    j += 1;
                }
                if j < repl.len() && valid && digits {
                    if val == 0 {
                        out.extend_from_slice(&line[s..e]);
                    }
                    i = j + 1;
                    continue;
                }
            }
            if n >= b'0' && n <= b'9' {
                if n == b'0' {
                    out.extend_from_slice(&line[s..e]);
                }
                i += 2;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
}

fn emit_replaced(out: &mut Vec<u8>, line: &[u8], spans: &[(usize, usize)], repl: &[u8]) {
    let mut last = 0usize;
    let mut i = 0usize;
    while i < spans.len() {
        let s = spans[i].0;
        let e = spans[i].1;
        if s < last || e > line.len() || s > e {
            i += 1;
            continue;
        }
        out.extend_from_slice(&line[last..s]);
        append_replacement(out, repl, line, s, e);
        last = e;
        i += 1;
    }
    if last < line.len() {
        out.extend_from_slice(&line[last..]);
    }
}

fn emit_line(
    out: &mut Vec<u8>,
    cfg: &Config,
    with_filename: bool,
    display: &str,
    lineno: usize,
    line: &[u8],
    spans: &[(usize, usize)],
) {
    if cfg.only_matching {
        let mut i = 0usize;
        while i < spans.len() {
            let s = spans[i].0;
            let e = spans[i].1;
            push_prefix(out, cfg, with_filename, display, lineno, b':');
            match &cfg.replace {
                Some(rep) => append_replacement(out, rep.as_bytes(), line, s, e),
                None => out.extend_from_slice(&line[s..e]),
            }
            out.push(b'\n');
            i += 1;
        }
        return;
    }
    push_prefix(out, cfg, with_filename, display, lineno, b':');
    match &cfg.replace {
        Some(rep) => emit_replaced(out, line, spans, rep.as_bytes()),
        None => out.extend_from_slice(line),
    }
    out.push(b'\n');
}

fn emit_context_line(
    out: &mut Vec<u8>,
    cfg: &Config,
    with_filename: bool,
    display: &str,
    lineno: usize,
    line: &[u8],
) {
    push_prefix(out, cfg, with_filename, display, lineno, b'-');
    out.extend_from_slice(line);
    out.push(b'\n');
}

fn search_buffer_context(
    data: &[u8],
    display: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    out: &mut Vec<u8>,
) -> bool {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut line_start = 0usize;
    while line_start < data.len() {
        let mut line_end = line_start;
        while line_end < data.len() && data[line_end] != b'\n' {
            line_end += 1;
        }
        lines.push((line_start, line_end));
        line_start = if line_end < data.len() { line_end + 1 } else { line_end };
    }
    let need_spans = cfg.replace.is_some();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut matched = false;
    let mut hit_lines = 0usize;
    let mut last_printed: Option<usize> = None;
    let mut after_remaining = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        let ls = lines[i].0;
        let le = lines[i].1;
        let line = &data[ls..le];
        let raw_hit = re.find(line).is_some();
        let is_hit = if cfg.invert { !raw_hit } else { raw_hit };
        if is_hit {
            let start_ctx = if i > cfg.before { i - cfg.before } else { 0 };
            let mut first_new = start_ctx;
            match last_printed {
                Some(p) => {
                    if start_ctx > p + 1 {
                        out.extend_from_slice(b"--\n");
                    }
                    if p + 1 > first_new {
                        first_new = p + 1;
                    }
                }
                None => {}
            }
            let mut k = first_new;
            while k < i {
                let cls = lines[k].0;
                let cle = lines[k].1;
                emit_context_line(out, cfg, with_filename, display, k + 1, &data[cls..cle]);
                last_printed = Some(k);
                k += 1;
            }
            if need_spans {
                if cfg.invert {
                    spans.clear();
                } else {
                    find_spans(re, line, &mut spans);
                }
            } else {
                spans.clear();
            }
            emit_line(out, cfg, with_filename, display, i + 1, line, &spans);
            last_printed = Some(i);
            after_remaining = cfg.after;
            matched = true;
            hit_lines += 1;
            if let Some(m) = cfg.max_count {
                if hit_lines >= m {
                    break;
                }
            }
        } else if after_remaining > 0 {
            emit_context_line(out, cfg, with_filename, display, i + 1, line);
            last_printed = Some(i);
            after_remaining -= 1;
        }
        i += 1;
    }
    matched
}

fn search_buffer_fast(
    data: &[u8],
    display: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    out: &mut Vec<u8>,
) -> bool {
    if let Some(m) = cfg.max_count {
        if m == 0 && !cfg.files_without_match {
            return false;
        }
    }
    let need_spans = cfg.only_matching || cfg.count_matches || cfg.replace.is_some();
    let stop_first = cfg.quiet || cfg.files_with_matches || cfg.files_without_match;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut matched = false;
    let mut hit_lines = 0usize;
    let mut matched_line_count = 0usize;
    let mut match_total = 0usize;
    let len = data.len();
    let mut pos = 0usize;
    let mut scan_pos = 0usize;
    let mut line_index = 0usize;
    while pos < len {
        let m = match re.find_at(data, pos) {
            Some(m) => m,
            None => break,
        };
        if m.start < pos || m.start > len {
            break;
        }
        let mut line_start = m.start;
        while line_start > 0 && data[line_start - 1] != b'\n' {
            line_start -= 1;
        }
        if cfg.line_number && line_start > scan_pos {
            line_index += count_newlines(&data[scan_pos..line_start]);
        }
        let mut line_end = m.start;
        while line_end < len && data[line_end] != b'\n' {
            line_end += 1;
        }
        if line_end < m.end {
            line_end = m.end;
        }
        let line = &data[line_start..line_end];
        matched = true;
        hit_lines += 1;
        if cfg.count {
            matched_line_count += 1;
        } else if cfg.count_matches {
            find_spans(re, line, &mut spans);
            match_total += spans.len();
        } else if !stop_first {
            if need_spans {
                find_spans(re, line, &mut spans);
            } else {
                spans.clear();
            }
            let lineno = if cfg.line_number { line_index + 1 } else { 0 };
            emit_line(out, cfg, with_filename, display, lineno, line, &spans);
        }
        if let Some(mx) = cfg.max_count {
            if hit_lines >= mx {
                break;
            }
        }
        if stop_first {
            break;
        }
        if line_end >= len {
            break;
        }
        scan_pos = line_end + 1;
        line_index += 1;
        pos = scan_pos;
    }
    if cfg.quiet {
        return matched;
    }
    if cfg.files_with_matches {
        if matched {
            push_path(out, display);
        }
        return matched;
    }
    if cfg.files_without_match {
        if !matched {
            push_path(out, display);
            return true;
        }
        return false;
    }
    if cfg.count {
        if matched_line_count > 0 {
            push_count(out, display, with_filename, matched_line_count);
            return true;
        }
        return false;
    }
    if cfg.count_matches {
        if match_total > 0 {
            push_count(out, display, with_filename, match_total);
            return true;
        }
        return false;
    }
    matched
}

fn search_buffer(
    data: &[u8],
    display: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    out: &mut Vec<u8>,
) -> bool {
    let ctx_mode = (cfg.before > 0 || cfg.after > 0)
        && !cfg.only_matching
        && !cfg.count
        && !cfg.count_matches
        && !cfg.files_with_matches
        && !cfg.files_without_match
        && !cfg.quiet;
    if ctx_mode {
        return search_buffer_context(data, display, with_filename, cfg, re, out);
    }
    if !cfg.invert && re.line_fast() {
        return search_buffer_fast(data, display, with_filename, cfg, re, out);
    }
    if let Some(m) = cfg.max_count {
        if m == 0 && !cfg.files_without_match {
            return false;
        }
    }
    let need_spans = cfg.only_matching || cfg.count_matches || cfg.replace.is_some();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut matched = false;
    let mut hit_lines = 0usize;
    let mut matched_line_count = 0usize;
    let mut match_total = 0usize;
    let mut line_start = 0usize;
    let mut lineno = 0usize;
    while line_start < data.len() {
        let mut line_end = line_start;
        while line_end < data.len() && data[line_end] != b'\n' {
            line_end += 1;
        }
        let line = &data[line_start..line_end];
        lineno += 1;
        let raw_hit = re.find(line).is_some();
        let is_hit = if cfg.invert { !raw_hit } else { raw_hit };
        if is_hit {
            matched = true;
            hit_lines += 1;
            if cfg.quiet || cfg.files_with_matches || cfg.files_without_match {
                break;
            }
            if cfg.count {
                matched_line_count += 1;
            } else if cfg.count_matches {
                if cfg.invert {
                    match_total += 1;
                } else {
                    find_spans(re, line, &mut spans);
                    match_total += spans.len();
                }
            } else {
                if need_spans {
                    if cfg.invert {
                        spans.clear();
                        if cfg.only_matching {
                            spans.push((0, line.len()));
                        }
                    } else {
                        find_spans(re, line, &mut spans);
                    }
                } else {
                    spans.clear();
                }
                emit_line(out, cfg, with_filename, display, lineno, line, &spans);
            }
            if let Some(m) = cfg.max_count {
                if hit_lines >= m {
                    break;
                }
            }
        }
        line_start = if line_end < data.len() { line_end + 1 } else { line_end };
    }
    if cfg.quiet {
        return matched;
    }
    if cfg.files_with_matches {
        if matched {
            push_path(out, display);
        }
        return matched;
    }
    if cfg.files_without_match {
        if !matched {
            push_path(out, display);
            return true;
        }
        return false;
    }
    if cfg.count {
        if matched_line_count > 0 {
            push_count(out, display, with_filename, matched_line_count);
            return true;
        }
        return false;
    }
    if cfg.count_matches {
        if match_total > 0 {
            push_count(out, display, with_filename, match_total);
            return true;
        }
        return false;
    }
    matched
}

fn search_binary_buffer(
    data: &[u8],
    display: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    out: &mut Vec<u8>,
    nul_off: usize,
) -> bool {
    if cfg.count || cfg.count_matches || cfg.files_with_matches || cfg.files_without_match || cfg.quiet {
        return search_buffer(data, display, with_filename, cfg, re, out);
    }
    if let Some(m) = cfg.max_count {
        if m == 0 {
            return false;
        }
    }
    let len = data.len();
    let mut hit = false;
    if cfg.invert {
        let mut line_start = 0usize;
        while line_start < len {
            let mut line_end = line_start;
            while line_end < len && data[line_end] != b'\n' {
                line_end += 1;
            }
            let line = &data[line_start..line_end];
            if re.find(line).is_none() {
                hit = true;
                break;
            }
            line_start = if line_end < len { line_end + 1 } else { line_end };
        }
    } else if re.line_fast() {
        hit = re.find_at(data, 0).is_some();
    } else {
        let mut line_start = 0usize;
        while line_start < len {
            let mut line_end = line_start;
            while line_end < len && data[line_end] != b'\n' {
                line_end += 1;
            }
            let line = &data[line_start..line_end];
            if re.find(line).is_some() {
                hit = true;
                break;
            }
            line_start = if line_end < len { line_end + 1 } else { line_end };
        }
    }
    if hit {
        push_binary_message(out, with_filename, display, nul_off);
    }
    hit
}

fn align_boundary(file: &File, start_pos: u64, file_len: u64, buf: &mut [u8]) -> u64 {
    let mut pos = start_pos;
    while pos < file_len {
        let remaining = (file_len - pos) as usize;
        let want = if remaining < buf.len() { remaining } else { buf.len() };
        match file.read_at(&mut buf[..want], pos) {
            Ok(0) => return file_len,
            Ok(n) => {
                let mut i = 0usize;
                while i < n {
                    if buf[i] == b'\n' {
                        return pos + (i as u64) + 1;
                    }
                    i += 1;
                }
                pos += n as u64;
            }
            Err(_) => return file_len,
        }
    }
    file_len
}

fn compute_ranges(file: &File, size: u64) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut align_buf = vec![0u8; ALIGN_CHUNK];
    let mut start = 0u64;
    while start < size {
        let mut end = start + BLOCK_SIZE;
        if end >= size {
            end = size;
        } else {
            end = align_boundary(file, end, size, &mut align_buf[..]);
        }
        ranges.push((start, end));
        start = end;
    }
    ranges
}

fn search_block(
    file: &File,
    start: u64,
    end: u64,
    cfg: &Config,
    re: &Regex,
    want_spans: bool,
    mut data: Vec<u8>,
    collect_hits: bool,
    binary_any: bool,
) -> BlockResult {
    let len = (end - start) as usize;
    data.clear();
    if data.capacity() < len {
        data = Vec::with_capacity(len);
    }
    unsafe {
        data.set_len(len);
    }
    if let Err(e) = file.read_exact_at(&mut data, start) {
        data.clear();
        return BlockResult {
            line_count: 0,
            hits: Vec::new(),
            hit_counts: Vec::new(),
            matched_lines: 0,
            match_count: 0,
            data: data,
            error: Some(format!("{}", e)),
        };
    }
    let need_hits = collect_hits
        && !(cfg.count
            || cfg.count_matches
            || cfg.quiet
            || cfg.files_with_matches
            || cfg.files_without_match);
    let stop_first = cfg.quiet || cfg.files_with_matches || cfg.files_without_match || binary_any;
    let want_lines = cfg.line_number && !binary_any;
    let mut res = BlockResult {
        line_count: 0,
        hits: Vec::new(),
        hit_counts: Vec::new(),
        matched_lines: 0,
        match_count: 0,
        data: Vec::new(),
        error: None,
    };
    let ctx_mode = cfg.before > 0 || cfg.after > 0;
    if !cfg.invert && !ctx_mode && re.line_fast() {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut pos = 0usize;
        let mut scan_pos = 0usize;
        let mut line_index = 0usize;
        while pos < len {
            let m = match re.find_at(&data, pos) {
                Some(m) => m,
                None => break,
            };
            if m.start < pos || m.start > len {
                break;
            }
            let mut line_start = m.start;
            while line_start > 0 && data[line_start - 1] != b'\n' {
                line_start -= 1;
            }
            if line_start < scan_pos {
                line_start = scan_pos;
            }
            if want_lines && line_start > scan_pos {
                line_index += count_newlines(&data[scan_pos..line_start]);
            }
            let mut line_end = m.start;
            while line_end < len && data[line_end] != b'\n' {
                line_end += 1;
            }
            if line_end < m.end {
                line_end = m.end;
            }
            let line = &data[line_start..line_end];
            res.matched_lines += 1;
            if cfg.count_matches {
                find_spans(re, line, &mut spans);
                res.hit_counts.push(spans.len());
                res.match_count += spans.len();
            }
            if need_hits {
                let mut hit_spans: Vec<(usize, usize)> = Vec::new();
                if want_spans {
                    find_spans(re, line, &mut spans);
                    let mut si = 0usize;
                    while si < spans.len() {
                        hit_spans.push(spans[si]);
                        si += 1;
                    }
                }
                res.hits.push(Hit {
                    rel_line: if want_lines { line_index } else { 0 },
                    start: line_start,
                    end: line_end,
                    spans: hit_spans,
                });
            }
            if let Some(mx) = cfg.max_count {
                if res.matched_lines >= mx {
                    break;
                }
            }
            if stop_first {
                break;
            }
            if line_end >= len {
                break;
            }
            scan_pos = line_end + 1;
            line_index += 1;
            pos = scan_pos;
        }
        if want_lines {
            let mut lc = line_index;
            if scan_pos < len {
                lc += count_newlines(&data[scan_pos..]);
            }
            if len > 0 && data[len - 1] != b'\n' {
                lc += 1;
            }
            res.line_count = lc;
        } else {
            res.line_count = 0;
        }
    } else {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut line_start = 0usize;
        let mut rel_line = 0usize;
        while line_start < data.len() {
            let mut line_end = line_start;
            while line_end < data.len() && data[line_end] != b'\n' {
                line_end += 1;
            }
            let line = &data[line_start..line_end];
            let raw_hit = re.find(line).is_some();
            let is_hit = if cfg.invert { !raw_hit } else { raw_hit };
            if is_hit {
                res.matched_lines += 1;
                if cfg.count_matches {
                    if cfg.invert {
                        res.hit_counts.push(1);
                        res.match_count += 1;
                    } else {
                        find_spans(re, line, &mut spans);
                        res.hit_counts.push(spans.len());
                        res.match_count += spans.len();
                    }
                }
                if need_hits {
                    let mut hit_spans: Vec<(usize, usize)> = Vec::new();
                    if want_spans {
                        if cfg.invert {
                            if cfg.only_matching {
                                hit_spans.push((0, line.len()));
                            }
                        } else {
                            find_spans(re, line, &mut spans);
                            let mut si = 0usize;
                            while si < spans.len() {
                                hit_spans.push(spans[si]);
                                si += 1;
                            }
                        }
                    }
                    res.hits.push(Hit {
                        rel_line: rel_line,
                        start: line_start,
                        end: line_end,
                        spans: hit_spans,
                    });
                }
                if stop_first {
                    rel_line += 1;
                    break;
                }
            }
            rel_line += 1;
            line_start = if line_end < data.len() { line_end + 1 } else { line_end };
        }
        res.line_count = rel_line;
    }
    res.data = data;
    res
}

fn search_large_file(
    file: &File,
    size: u64,
    display: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    threads: usize,
    allow_binary: bool,
) -> Outcome {
    let mut binary_nul: Option<usize> = None;
    if !cfg.text {
        let head_len = if size < BINARY_CHECK as u64 { size as usize } else { BINARY_CHECK };
        let mut head = vec![0u8; head_len];
        if head_len > 0 {
            if let Err(e) = file.read_exact_at(&mut head, 0) {
                return Outcome {
                    hit: false,
                    error_msg: Some(format!("{}", e)),
                };
            }
        }
        match first_nul(&head) {
            Some(off) => {
                if !allow_binary {
                    return Outcome {
                        hit: false,
                        error_msg: None,
                    };
                }
                binary_nul = Some(off);
            }
            None => {}
        }
    }
    let binary_display = match binary_nul {
        Some(_) => !(cfg.count
            || cfg.count_matches
            || cfg.quiet
            || cfg.files_with_matches
            || cfg.files_without_match),
        None => false,
    };
    let ranges = compute_ranges(file, size);
    let want_spans = !binary_display
        && (cfg.only_matching || cfg.count_matches || cfg.replace.is_some());
    let nthreads = if threads < 1 { 1 } else { threads };
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    let mut base: usize = 0;
    let mut hit_line_total: usize = 0;
    let mut match_total: usize = 0;
    let mut matched = false;
    let mut error_msg: Option<String> = None;
    let mut out: Vec<u8> = Vec::new();
    let mut idx = 0usize;
    let mut stop = false;
    if let Some(m) = cfg.max_count {
        if m == 0 && !cfg.files_without_match {
            return Outcome {
                hit: false,
                error_msg: None,
            };
        }
    }
    while idx < ranges.len() && !stop {
        let batch_end = if idx + nthreads < ranges.len() { idx + nthreads } else { ranges.len() };
        let mut batch_buffers: Vec<Vec<u8>> = Vec::new();
        let mut nb = batch_end - idx;
        while nb > 0 {
            match buffers.pop() {
                Some(b) => batch_buffers.push(b),
                None => batch_buffers.push(Vec::new()),
            }
            nb -= 1;
        }
        let ranges_ref = &ranges;
        let mut biter = batch_buffers.into_iter();
        let mut results = thread::scope(move |s| {
            let mut hs = Vec::new();
            let mut k = idx;
            while k < batch_end {
                let range = ranges_ref[k];
                let buf = match biter.next() {
                    Some(b) => b,
                    None => Vec::new(),
                };
                let collect_hits = !binary_display;
                hs.push(s.spawn(move || {
                    search_block(
                        file,
                        range.0,
                        range.1,
                        cfg,
                        re,
                        want_spans,
                        buf,
                        collect_hits,
                        binary_display,
                    )
                }));
                k += 1;
            }
            let mut rs: Vec<BlockResult> = Vec::new();
            for h in hs {
                match h.join() {
                    Ok(v) => rs.push(v),
                    Err(_) => {}
                }
            }
            rs
        });
        let mut rpos = 0usize;
        while rpos < results.len() && !stop {
            let res = &mut results[rpos];
            match &res.error {
                Some(err) => {
                    if error_msg.is_none() {
                        error_msg = Some(err.clone());
                    }
                }
                None => {}
            }
            if res.matched_lines > 0 && !matched {
                matched = true;
            }
            if cfg.quiet {
                if res.matched_lines > 0 {
                    matched = true;
                    stop = true;
                }
            } else if cfg.files_with_matches {
                if res.matched_lines > 0 {
                    stop = true;
                }
            } else if cfg.files_without_match {
                if res.matched_lines > 0 {
                    stop = true;
                }
            } else if cfg.count {
                let mut add = res.matched_lines;
                let mut capped = false;
                match cfg.max_count {
                    Some(m) => {
                        let remaining = if hit_line_total >= m { 0 } else { m - hit_line_total };
                        if add >= remaining {
                            add = remaining;
                            capped = true;
                        }
                    }
                    None => {}
                }
                hit_line_total += add;
                if capped {
                    stop = true;
                }
            } else if cfg.count_matches {
                let mut ci = 0usize;
                while ci < res.hit_counts.len() {
                    match cfg.max_count {
                        Some(m) => {
                            if hit_line_total >= m {
                                stop = true;
                                break;
                            }
                        }
                        None => {}
                    }
                    match_total += res.hit_counts[ci];
                    hit_line_total += 1;
                    ci += 1;
                }
            } else if binary_display {
                if res.matched_lines > 0 {
                    matched = true;
                    stop = true;
                }
            } else {
                let data_slice: &[u8] = &res.data;
                let mut hi = 0usize;
                while hi < res.hits.len() && !stop {
                    match cfg.max_count {
                        Some(m) => {
                            if hit_line_total >= m {
                                stop = true;
                                break;
                            }
                        }
                        None => {}
                    }
                    let hit = &res.hits[hi];
                    let abs_line = base + hit.rel_line + 1;
                    let line = &data_slice[hit.start..hit.end];
                    emit_line(&mut out, cfg, with_filename, display, abs_line, line, &hit.spans);
                    hit_line_total += 1;
                    hi += 1;
                }
                if !out.is_empty() {
                    write_stdout(&out);
                    out.clear();
                }
            }
            let mut buf = std::mem::replace(&mut res.data, Vec::new());
            if buf.capacity() > 0 {
                buf.clear();
                buffers.push(buf);
            }
            base += res.line_count;
            rpos += 1;
        }
        let mut ri = rpos;
        while ri < results.len() {
            let mut buf = std::mem::replace(&mut results[ri].data, Vec::new());
            if buf.capacity() > 0 {
                buf.clear();
                buffers.push(buf);
            }
            ri += 1;
        }
        idx = batch_end;
    }
    if binary_display {
        if matched {
            let off = match binary_nul {
                Some(v) => v,
                None => 0,
            };
            let mut b: Vec<u8> = Vec::new();
            push_binary_message(&mut b, with_filename, display, off);
            write_stdout(&b);
            return Outcome {
                hit: true,
                error_msg: error_msg,
            };
        }
        return Outcome {
            hit: false,
            error_msg: error_msg,
        };
    }
    if cfg.quiet {
        return Outcome {
            hit: matched,
            error_msg: error_msg,
        };
    }
    if cfg.files_with_matches {
        if matched {
            let mut b: Vec<u8> = Vec::new();
            push_path(&mut b, display);
            write_stdout(&b);
        }
        return Outcome {
            hit: matched,
            error_msg: error_msg,
        };
    }
    if cfg.files_without_match {
        if !matched {
            let mut b: Vec<u8> = Vec::new();
            push_path(&mut b, display);
            write_stdout(&b);
            return Outcome {
                hit: true,
                error_msg: error_msg,
            };
        }
        return Outcome {
            hit: false,
            error_msg: error_msg,
        };
    }
    if cfg.count {
        if hit_line_total > 0 {
            push_count(&mut out, display, with_filename, hit_line_total);
            write_stdout(&out);
            return Outcome {
                hit: true,
                error_msg: error_msg,
            };
        }
        return Outcome {
            hit: false,
            error_msg: error_msg,
        };
    }
    if cfg.count_matches {
        if match_total > 0 {
            push_count(&mut out, display, with_filename, match_total);
            write_stdout(&out);
            return Outcome {
                hit: true,
                error_msg: error_msg,
            };
        }
        return Outcome {
            hit: false,
            error_msg: error_msg,
        };
    }
    Outcome {
        hit: matched,
        error_msg: error_msg,
    }
}

fn read_file_reusable(file: &mut File, scratch: &mut Vec<u8>) -> Result<bool, String> {
    scratch.clear();
    if scratch.capacity() < ALIGN_CHUNK * 16 {
        scratch.reserve(ALIGN_CHUNK * 16);
    }
    let mut cap = scratch.capacity();
    unsafe {
        scratch.set_len(cap);
    }
    let mut len = 0usize;
    loop {
        if len == cap {
            let old = cap;
            if scratch.len() < old {
                unsafe {
                    scratch.set_len(old);
                }
            }
            scratch.reserve(old);
            cap = scratch.capacity();
            unsafe {
                scratch.set_len(cap);
            }
        }
        let want = cap - len;
        let n = match file.read(&mut scratch[len..cap]) {
            Ok(n) => n,
            Err(e) => {
                scratch.clear();
                return Err(format!("{}", e));
            }
        };
        if n == 0 {
            unsafe {
                scratch.set_len(len);
            }
            return Ok(false);
        }
        len += n;
        if len > LARGE_THRESHOLD as usize {
            scratch.clear();
            return Ok(true);
        }
        if n < want {
            unsafe {
                scratch.set_len(len);
            }
            return Ok(false);
        }
    }
}

fn search_file_path_buf(
    path: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    threads: usize,
    allow_binary: bool,
    scratch: &mut Vec<u8>,
    check_size_first: bool,
) -> Result<bool, String> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return Err(format!("{}", e)),
    };
    if check_size_first {
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(e) => return Err(format!("{}", e)),
        };
        if meta.is_dir() {
            return Ok(false);
        }
        let size = meta.len();
        if size > LARGE_THRESHOLD {
            let outcome = search_large_file(&file, size, path, with_filename, cfg, re, threads, allow_binary);
            match outcome.error_msg {
                Some(err) => return Err(err),
                None => {}
            }
            return Ok(outcome.hit);
        }
    }
    let large = match read_file_reusable(&mut file, scratch) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if large {
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(e) => return Err(format!("{}", e)),
        };
        if meta.is_dir() {
            return Ok(false);
        }
        let size = meta.len();
        let outcome = search_large_file(&file, size, path, with_filename, cfg, re, threads, allow_binary);
        match outcome.error_msg {
            Some(err) => return Err(err),
            None => {}
        }
        return Ok(outcome.hit);
    }
    let data: &[u8] = &scratch[..];
    let mut out: Vec<u8> = Vec::new();
    if !cfg.text {
        match first_nul(data) {
            Some(off) => {
                if !allow_binary {
                    return Ok(false);
                }
                let hit = search_binary_buffer(data, path, with_filename, cfg, re, &mut out, off);
                if !out.is_empty() {
                    write_stdout(&out);
                }
                return Ok(hit);
            }
            None => {}
        }
    }
    let hit = search_buffer(data, path, with_filename, cfg, re, &mut out);
    if !out.is_empty() {
        write_stdout(&out);
    }
    Ok(hit)
}

fn search_file_path(
    path: &str,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    threads: usize,
    allow_binary: bool,
) -> Result<bool, String> {
    let mut scratch: Vec<u8> = Vec::new();
    search_file_path_buf(path, with_filename, cfg, re, threads, allow_binary, &mut scratch, true)
}

pub fn run_files(cfg: &Config) -> u8 {
    let wo = make_walk_options(cfg);
    let res = walk::collect_files(&cfg.paths, &wo);
    let mut had_error = false;
    let mut ei = 0usize;
    while ei < res.errors.len() {
        eprintln!("ratgrep: {}", res.errors[ei]);
        had_error = true;
        ei += 1;
    }
    let mut files = res.files;
    if cfg.default_path {
        strip_default_prefixes(&mut files);
    }
    let mut out: Vec<u8> = Vec::new();
    let mut fi = 0usize;
    while fi < files.len() {
        out.extend_from_slice(files[fi].as_bytes());
        out.push(b'\n');
        fi += 1;
    }
    write_stdout(&out);
    if had_error { 2 } else { 0 }
}

fn search_worker_loop(
    queue: &Mutex<PathQueue>,
    cv: &Condvar,
    waiting: &AtomicUsize,
    with_filename: bool,
    cfg: &Config,
    re: &Regex,
    allow_binary: bool,
    matched: &AtomicBool,
    had_error: &AtomicBool,
    stop: &AtomicBool,
) {
    let mut scratch: Vec<u8> = Vec::new();
    loop {
        if cfg.quiet && stop.load(Ordering::Relaxed) {
            return;
        }
        let batch: Vec<String> = {
            let mut guard = queue.lock().unwrap();
            while guard.items.is_empty() {
                if guard.done {
                    return;
                }
                waiting.fetch_add(1, Ordering::Relaxed);
                guard = cv.wait(guard).unwrap();
                waiting.fetch_sub(1, Ordering::Relaxed);
            }
            let mut b: Vec<String> = Vec::new();
            let mut k = 0usize;
            while k < 16 {
                match guard.items.pop() {
                    Some(path) => b.push(path),
                    None => break,
                }
                k += 1;
            }
            let more = !guard.items.is_empty();
            drop(guard);
            if more && waiting.load(Ordering::Relaxed) > 0 {
                cv.notify_one();
            }
            b
        };
        let mut bi = 0usize;
        while bi < batch.len() {
            if cfg.quiet && stop.load(Ordering::Relaxed) {
                return;
            }
            let path = &batch[bi];
            match search_file_path_buf(path, with_filename, cfg, re, 1, allow_binary, &mut scratch, false) {
                Ok(hit) => {
                    if hit {
                        matched.store(true, Ordering::Relaxed);
                        if cfg.quiet {
                            stop.store(true, Ordering::Relaxed);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("ratgrep: {}: {}", path, e);
                    had_error.store(true, Ordering::Relaxed);
                }
            }
            bi += 1;
        }
    }
}

pub fn run(cfg: &Config, re: &Regex) -> u8 {
    let use_stdin_default = cfg.default_path && !io::stdin().is_terminal();
    let mut paths: Vec<String> = Vec::new();
    if use_stdin_default {
        paths.push("-".to_string());
    } else {
        let mut ci = 0usize;
        while ci < cfg.paths.len() {
            paths.push(cfg.paths[ci].clone());
            ci += 1;
        }
    }
    let single_input = paths.len() == 1;
    let single_is_dir = if single_input {
        let p = &paths[0];
        if p == "-" {
            false
        } else {
            match std::fs::metadata(p) {
                Ok(m) => m.is_dir(),
                Err(_) => false,
            }
        }
    } else {
        true
    };
    let with_filename = match cfg.with_filename {
        Some(v) => v,
        None => !single_input || single_is_dir,
    };

    let mut walk_paths: Vec<String> = Vec::new();
    let mut has_stdin = false;
    let mut pi = 0usize;
    while pi < paths.len() {
        if paths[pi] == "-" {
            has_stdin = true;
        } else {
            walk_paths.push(paths[pi].clone());
        }
        pi += 1;
    }

    let had_error = AtomicBool::new(false);
    let matched = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let explicit_single = single_input && !single_is_dir && !has_stdin;
    if explicit_single {
        if !walk_paths.is_empty() {
            let wo = make_walk_options(cfg);
            let res = walk::collect_files(&walk_paths, &wo);
            let mut ei = 0usize;
            while ei < res.errors.len() {
                eprintln!("ratgrep: {}", res.errors[ei]);
                had_error.store(true, Ordering::Relaxed);
                ei += 1;
            }
            if !res.files.is_empty() {
                let path = &res.files[0];
                match search_file_path(path, with_filename, cfg, re, cfg.threads, true) {
                    Ok(hit) => {
                        if hit {
                            matched.store(true, Ordering::Relaxed);
                        }
                    }
                    Err(e) => {
                        eprintln!("ratgrep: {}: {}", path, e);
                        had_error.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
    } else if !walk_paths.is_empty() {
        let wo = make_walk_options(cfg);
        let allow_binary = cfg.binary;
        let queue = Mutex::new(PathQueue {
            items: Vec::new(),
            done: false,
        });
        let cv = Condvar::new();
        let waiting = AtomicUsize::new(0);
        let queue_ref = &queue;
        let cv_ref = &cv;
        let waiting_ref = &waiting;
        let matched_ref = &matched;
        let had_error_ref = &had_error;
        let stop_ref = &stop;
        let sink = |path: &str, _scratch: &mut Vec<u8>| {
            if cfg.quiet && stop_ref.load(Ordering::Relaxed) {
                return;
            }
            let mut display: &str = path;
            if cfg.default_path {
                while display.len() >= 2 && display.as_bytes()[0] == b'.' && display.as_bytes()[1] == b'/' {
                    display = &display[2..];
                }
            }
            let owned = display.to_string();
            let mut guard = queue_ref.lock().unwrap();
            guard.items.push(owned);
            let wake = waiting_ref.load(Ordering::Relaxed) > 0;
            drop(guard);
            if wake {
                cv_ref.notify_one();
            }
        };
        let nthreads = if cfg.threads < 1 { 1 } else { cfg.threads };
        let res = thread::scope(|s| {
            let mut hs = Vec::new();
            let mut ti = 0usize;
            while ti < nthreads {
                hs.push(s.spawn(move || {
                    search_worker_loop(
                        queue_ref,
                        cv_ref,
                        waiting_ref,
                        with_filename,
                        cfg,
                        re,
                        allow_binary,
                        matched_ref,
                        had_error_ref,
                        stop_ref,
                    )
                }));
                ti += 1;
            }
            let walk_res = walk::collect_files_with(&walk_paths, &wo, &sink);
            {
                let mut guard = queue_ref.lock().unwrap();
                guard.done = true;
                drop(guard);
            }
            cv_ref.notify_all();
            for h in hs {
                match h.join() {
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            walk_res
        });
        let mut ei = 0usize;
        while ei < res.errors.len() {
            eprintln!("ratgrep: {}", res.errors[ei]);
            had_error.store(true, Ordering::Relaxed);
            ei += 1;
        }
    }

    if has_stdin {
        let mut data: Vec<u8> = Vec::new();
        let mut stdin = io::stdin();
        match stdin.read_to_end(&mut data) {
            Ok(_) => {
                let mut out: Vec<u8> = Vec::new();
                let hit = if cfg.text {
                    search_buffer(&data, "<stdin>", with_filename, cfg, re, &mut out)
                } else {
                    match first_nul(&data) {
                        Some(off) => search_binary_buffer(&data, "<stdin>", with_filename, cfg, re, &mut out, off),
                        None => search_buffer(&data, "<stdin>", with_filename, cfg, re, &mut out),
                    }
                };
                if hit {
                    matched.store(true, Ordering::Relaxed);
                }
                if !out.is_empty() {
                    write_stdout(&out);
                }
            }
            Err(e) => {
                eprintln!("ratgrep: <stdin>: {}", e);
                had_error.store(true, Ordering::Relaxed);
            }
        }
    }

    if cfg.quiet && matched.load(Ordering::Relaxed) {
        0
    } else if had_error.load(Ordering::Relaxed) {
        2
    } else if matched.load(Ordering::Relaxed) {
        0
    } else {
        1
    }
}
