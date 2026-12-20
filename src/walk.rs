use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::glob::{
    compile_glob, parse_gitignore_line, type_matches_any, CompiledGlob, GitRule,
};

#[derive(Clone)]
pub struct WalkOptions {
    pub hidden: bool,
    pub no_ignore: bool,
    pub globs: Vec<String>,
    pub types: Vec<String>,
    pub anti_types: Vec<String>,
    pub threads: usize,
}

pub struct WalkOutput {
    pub files: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone)]
enum EntryFast {
    Exact(String),
    Suffix(String),
    Prefix(String),
    Contains(String),
    General,
}

struct IgnoreEntry {
    rule: GitRule,
    compiled: CompiledGlob,
    fast: EntryFast,
    base: String,
}

struct WalkGlob {
    negated: bool,
    has_slash: bool,
    compiled: CompiledGlob,
}

struct RuleSet {
    rules: Vec<IgnoreEntry>,
    root_index: Arc<RuleIndex>,
}

struct WalkTask {
    abs_dir: String,
    rel_dir: String,
    display_prefix: String,
    rules: Arc<RuleSet>,
    has_neg: bool,
    ancestor_best: Option<usize>,
}

struct RuleIndex {
    root_count: usize,
    exact: HashMap<String, Vec<usize>>,
    suffix: Vec<Vec<usize>>,
    prefix: Vec<Vec<usize>>,
    unanchored_other: Vec<usize>,
    anchored_by_first: Vec<Vec<usize>>,
    anchored_other: Vec<usize>,
}

fn build_rule_index(rules: &[IgnoreEntry]) -> RuleIndex {
    let mut index = RuleIndex {
        root_count: rules.len(),
        exact: HashMap::new(),
        suffix: vec![Vec::new(); 256],
        prefix: vec![Vec::new(); 256],
        unanchored_other: Vec::new(),
        anchored_by_first: vec![Vec::new(); 256],
        anchored_other: Vec::new(),
    };
    let mut i = 0usize;
    while i < rules.len() {
        let entry = &rules[i];
        if !entry.rule.anchored {
            match &entry.fast {
                EntryFast::Exact(s) => {
                    let mut found = false;
                    match index.exact.get_mut(s.as_str()) {
                        Some(v) => {
                            v.push(i);
                            found = true;
                        }
                        None => {}
                    }
                    if !found {
                        let mut v = Vec::new();
                        v.push(i);
                        index.exact.insert(s.clone(), v);
                    }
                }
                EntryFast::Suffix(s) => {
                    if !s.is_empty() {
                        let b = s.as_bytes()[s.len() - 1] as usize;
                        index.suffix[b].push(i);
                    } else {
                        index.unanchored_other.push(i);
                    }
                }
                EntryFast::Prefix(s) => {
                    if !s.is_empty() {
                        let b = s.as_bytes()[0] as usize;
                        index.prefix[b].push(i);
                    } else {
                        index.unanchored_other.push(i);
                    }
                }
                EntryFast::Contains(_) | EntryFast::General => {
                    index.unanchored_other.push(i);
                }
            }
        } else {
            let bytes = entry.rule.pattern.as_bytes();
            if !bytes.is_empty() {
                let b = bytes[0];
                if b == b'*'
                    || b == b'?'
                    || b == b'['
                    || b == b']'
                    || b == b'{'
                    || b == b'}'
                    || b == b'\\'
                {
                    index.anchored_other.push(i);
                } else {
                    index.anchored_by_first[b as usize].push(i);
                }
            } else {
                index.anchored_other.push(i);
            }
        }
        i += 1;
    }
    index
}

fn basename_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

fn strip_dot_slash(path: &str) -> &str {
    if path.starts_with("./") {
        &path[2..]
    } else {
        path
    }
}

fn trim_trailing_slashes(path: &str) -> String {
    let mut s = path.to_string();
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

fn join_abs(dir: &str, name: &str) -> String {
    let mut s = String::with_capacity(dir.len() + 1 + name.len());
    s.push_str(dir);
    if !dir.ends_with('/') {
        s.push('/');
    }
    s.push_str(name);
    s
}

fn join_display(prefix: &str, rel: &str) -> String {
    let mut s = String::with_capacity(prefix.len() + 1 + rel.len());
    s.push_str(prefix);
    if !prefix.ends_with('/') {
        s.push('/');
    }
    s.push_str(rel);
    s
}

fn compile_walk_globs(globs: &[String]) -> Vec<WalkGlob> {
    let mut out: Vec<WalkGlob> = Vec::new();
    for raw in globs {
        let mut s: &str = raw;
        let mut negated = false;
        if s.starts_with("\\!") {
            s = &s[1..];
        } else if s.starts_with('!') {
            negated = true;
            s = &s[1..];
        }
        if s.starts_with("./") {
            s = &s[2..];
        }
        let has_slash = s.contains('/');
        let compiled = compile_glob(s);
        out.push(WalkGlob {
            negated,
            has_slash,
            compiled,
        });
    }
    out
}

fn globs_allow(
    display_path: &str,
    rel_path: &str,
    basename: &str,
    globs: &[WalkGlob],
) -> bool {
    if globs.is_empty() {
        return true;
    }
    let display_cand = strip_dot_slash(display_path);
    let rel_cand = strip_dot_slash(rel_path);
    let mut has_include = false;
    let mut included = false;
    for g in globs {
        let matched = if g.has_slash {
            g.compiled.matches(display_cand, false) || g.compiled.matches(rel_cand, false)
        } else {
            g.compiled.matches(basename, false)
        };
        if matched {
            if g.negated {
                return false;
            }
            has_include = true;
            included = true;
        } else if !g.negated {
            has_include = true;
        }
    }
    if has_include {
        included
    } else {
        true
    }
}

fn types_allow(path: &str, opts: &WalkOptions) -> bool {
    if !opts.types.is_empty() && !type_matches_any(&opts.types, path) {
        return false;
    }
    if !opts.anti_types.is_empty() && type_matches_any(&opts.anti_types, path) {
        return false;
    }
    true
}

fn has_special(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'*' || b == b'?' || b == b'[' || b == b']' || b == b'{' || b == b'}' || b == b'\\' {
            return true;
        }
        i += 1;
    }
    false
}

fn make_entry_fast(pattern: &str) -> EntryFast {
    let bytes = pattern.as_bytes();
    if !has_special(bytes) {
        return EntryFast::Exact(pattern.to_string());
    }
    if bytes.len() >= 1 && bytes[0] == b'*' {
        let rest = &pattern[1..];
        if !has_special(rest.as_bytes()) {
            return EntryFast::Suffix(rest.to_string());
        }
    }
    if bytes.len() >= 1 && bytes[bytes.len() - 1] == b'*' {
        let head = &pattern[..pattern.len() - 1];
        if !has_special(head.as_bytes()) {
            return EntryFast::Prefix(head.to_string());
        }
    }
    if bytes.len() >= 2 && bytes[0] == b'*' && bytes[bytes.len() - 1] == b'*' {
        let mid = &pattern[1..pattern.len() - 1];
        if !has_special(mid.as_bytes()) {
            return EntryFast::Contains(mid.to_string());
        }
    }
    EntryFast::General
}

fn no_slash(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            return false;
        }
        i += 1;
    }
    true
}

fn fast_entry_matches(fast: &EntryFast, text: &str) -> bool {
    match fast {
        EntryFast::Exact(s) => text == s.as_str(),
        EntryFast::Suffix(s) => {
            if text.len() < s.len() || !text.ends_with(s.as_str()) {
                return false;
            }
            no_slash(&text.as_bytes()[..text.len() - s.len()])
        }
        EntryFast::Prefix(s) => {
            if !text.starts_with(s.as_str()) {
                return false;
            }
            no_slash(&text.as_bytes()[s.len()..])
        }
        EntryFast::Contains(s) => {
            let sb = s.as_bytes();
            let tb = text.as_bytes();
            if sb.is_empty() {
                return no_slash(tb);
            }
            if tb.len() < sb.len() {
                return false;
            }
            let last = tb.len() - sb.len();
            let mut pos = 0;
            while pos <= last {
                let mut eq = true;
                let mut j = 0;
                while j < sb.len() {
                    if tb[pos + j] != sb[j] {
                        eq = false;
                        break;
                    }
                    j += 1;
                }
                if eq {
                    return no_slash(&tb[..pos]) && no_slash(&tb[pos + sb.len()..]);
                }
                pos += 1;
            }
            false
        }
        EntryFast::General => false,
    }
}

fn load_ignore_file(path: &str, base: &str, rules: &mut Vec<IgnoreEntry>) -> bool {
    let mut has_neg = false;
    match fs::read_to_string(path) {
        Ok(content) => {
            for line in content.lines() {
                if let Some(rule) = parse_gitignore_line(line) {
                    if rule.negated {
                        has_neg = true;
                    }
                    let compiled = compile_glob(&rule.pattern);
                    let fast = make_entry_fast(&rule.pattern);
                    rules.push(IgnoreEntry {
                        rule,
                        compiled,
                        fast,
                        base: base.to_string(),
                    });
                }
            }
        }
        Err(_) => {}
    }
    has_neg
}

fn clone_entry(r: &IgnoreEntry) -> IgnoreEntry {
    IgnoreEntry {
        rule: GitRule {
            pattern: r.rule.pattern.clone(),
            negated: r.rule.negated,
            dir_only: r.rule.dir_only,
            anchored: r.rule.anchored,
        },
        compiled: r.compiled.clone(),
        fast: r.fast.clone(),
        base: r.base.clone(),
    }
}

fn clone_rules(rules: &[IgnoreEntry]) -> Vec<IgnoreEntry> {
    let mut out: Vec<IgnoreEntry> = Vec::with_capacity(rules.len());
    for r in rules {
        out.push(clone_entry(r));
    }
    out
}

fn rule_matches_entry(
    entry: &IgnoreEntry,
    name: &str,
    rel_path: &str,
    is_dir: bool,
) -> bool {
    if entry.rule.dir_only && !is_dir {
        return false;
    }
    if !entry.rule.anchored {
        match entry.fast {
            EntryFast::General => return entry.compiled.matches(name, false),
            _ => return fast_entry_matches(&entry.fast, name),
        }
    }
    let sub: &str;
    if entry.base.is_empty() {
        sub = rel_path;
    } else {
        if !rel_path.starts_with(&entry.base)
            || rel_path.len() <= entry.base.len()
            || rel_path.as_bytes()[entry.base.len()] != b'/'
        {
            return false;
        }
        sub = &rel_path[entry.base.len() + 1..];
    }
    match entry.fast {
        EntryFast::General => entry.compiled.matches(sub, false),
        _ => fast_entry_matches(&entry.fast, sub),
    }
}

fn entry_matches_unanchored(entry: &IgnoreEntry, name: &str, is_dir: bool) -> bool {
    if entry.rule.dir_only && !is_dir {
        return false;
    }
    match entry.fast {
        EntryFast::General => entry.compiled.matches(name, false),
        _ => fast_entry_matches(&entry.fast, name),
    }
}

fn entry_matches_anchored_root(entry: &IgnoreEntry, rel_path: &str, is_dir: bool) -> bool {
    if entry.rule.dir_only && !is_dir {
        return false;
    }
    match entry.fast {
        EntryFast::General => entry.compiled.matches(rel_path, false),
        _ => fast_entry_matches(&entry.fast, rel_path),
    }
}

fn query_root_index(
    index: &RuleIndex,
    rules: &[IgnoreEntry],
    min_idx: usize,
    name: &str,
    rel_path: &str,
    is_dir: bool,
) -> Option<usize> {
    let mut best: Option<usize> = None;
    match index.exact.get(name) {
        Some(list) => {
            let mut j = list.len();
            while j > 0 {
                j -= 1;
                let idx = list[j];
                if idx < min_idx {
                    break;
                }
                match best {
                    Some(b) => {
                        if idx <= b {
                            break;
                        }
                    }
                    None => {}
                }
                let entry = &rules[idx];
                if entry.rule.dir_only && !is_dir {
                    continue;
                }
                best = Some(idx);
                break;
            }
        }
        None => {}
    }
    if !name.is_empty() {
        let nb = name.as_bytes();
        let last = nb[nb.len() - 1] as usize;
        let list = &index.suffix[last];
        let mut j = list.len();
        while j > 0 {
            j -= 1;
            let idx = list[j];
            if idx < min_idx {
                break;
            }
            match best {
                Some(b) => {
                    if idx <= b {
                        break;
                    }
                }
                None => {}
            }
            let entry = &rules[idx];
            if entry.rule.dir_only && !is_dir {
                continue;
            }
            if fast_entry_matches(&entry.fast, name) {
                best = Some(idx);
                break;
            }
        }
        let first = nb[0] as usize;
        let list = &index.prefix[first];
        let mut j = list.len();
        while j > 0 {
            j -= 1;
            let idx = list[j];
            if idx < min_idx {
                break;
            }
            match best {
                Some(b) => {
                    if idx <= b {
                        break;
                    }
                }
                None => {}
            }
            let entry = &rules[idx];
            if entry.rule.dir_only && !is_dir {
                continue;
            }
            if fast_entry_matches(&entry.fast, name) {
                best = Some(idx);
                break;
            }
        }
    }
    {
        let list = &index.unanchored_other;
        let mut j = list.len();
        while j > 0 {
            j -= 1;
            let idx = list[j];
            if idx < min_idx {
                break;
            }
            match best {
                Some(b) => {
                    if idx <= b {
                        break;
                    }
                }
                None => {}
            }
            if entry_matches_unanchored(&rules[idx], name, is_dir) {
                best = Some(idx);
                break;
            }
        }
    }
    if !rel_path.is_empty() {
        let fb = rel_path.as_bytes()[0] as usize;
        let list = &index.anchored_by_first[fb];
        let mut j = list.len();
        while j > 0 {
            j -= 1;
            let idx = list[j];
            if idx < min_idx {
                break;
            }
            match best {
                Some(b) => {
                    if idx <= b {
                        break;
                    }
                }
                None => {}
            }
            if entry_matches_anchored_root(&rules[idx], rel_path, is_dir) {
                best = Some(idx);
                break;
            }
        }
    }
    {
        let list = &index.anchored_other;
        let mut j = list.len();
        while j > 0 {
            j -= 1;
            let idx = list[j];
            if idx < min_idx {
                break;
            }
            match best {
                Some(b) => {
                    if idx <= b {
                        break;
                    }
                }
                None => {}
            }
            if entry_matches_anchored_root(&rules[idx], rel_path, is_dir) {
                best = Some(idx);
                break;
            }
        }
    }
    best
}

fn find_entry_match(
    rules: &[IgnoreEntry],
    index: &RuleIndex,
    ancestor_best: Option<usize>,
    name: &str,
    rel_path: &str,
    is_dir: bool,
) -> Option<usize> {
    let lower = match ancestor_best {
        Some(b) => b + 1,
        None => 0,
    };
    let nested_start = if lower > index.root_count {
        lower
    } else {
        index.root_count
    };
    let mut i = rules.len();
    while i > nested_start {
        i -= 1;
        if rule_matches_entry(&rules[i], name, rel_path, is_dir) {
            return Some(i);
        }
    }
    if lower >= index.root_count {
        return None;
    }
    query_root_index(index, rules, lower, name, rel_path, is_dir)
}

fn process_task<F>(
    task: WalkTask,
    queue: &Mutex<Vec<WalkTask>>,
    active: &AtomicUsize,
    opts: &WalkOptions,
    walk_globs: &[WalkGlob],
    sink: &F,
    scratch: &mut Vec<u8>,
    collect: bool,
    out: &mut WalkOutput,
) where
    F: Fn(&str, &mut Vec<u8>) + Sync,
{
    let WalkTask {
        abs_dir,
        rel_dir,
        display_prefix,
        rules: task_rules,
        has_neg: task_has_neg,
        ancestor_best,
    } = task;
    let rd = match fs::read_dir(&abs_dir) {
        Ok(rd) => rd,
        Err(e) => {
            out.errors.push(format!("{}: {}", abs_dir, e));
            return;
        }
    };
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for res in rd {
        match res {
            Ok(entry) => entries.push(entry),
            Err(e) => out.errors.push(format!("{}: {}", abs_dir, e)),
        }
    }
    let mut has_neg = task_has_neg;
    let mut ruleset: Arc<RuleSet> = task_rules;
    if !opts.no_ignore && !entries.is_empty() {
        let mut has_git = false;
        let mut has_ignore = false;
        let mut has_rg = false;
        for e in &entries {
            let os = e.file_name();
            if let Some(n) = os.to_str() {
                if n == ".gitignore" {
                    has_git = true;
                } else if n == ".ignore" {
                    has_ignore = true;
                } else if n == ".rgignore" {
                    has_rg = true;
                }
            }
        }
        if has_git || has_ignore || has_rg {
            let mut new_rules = clone_rules(&ruleset.rules[..]);
            let before = new_rules.len();
            let mut local_neg = false;
            if has_git {
                if load_ignore_file(
                    &join_abs(&abs_dir, ".gitignore"),
                    &rel_dir,
                    &mut new_rules,
                ) {
                    local_neg = true;
                }
            }
            if has_ignore {
                if load_ignore_file(
                    &join_abs(&abs_dir, ".ignore"),
                    &rel_dir,
                    &mut new_rules,
                ) {
                    local_neg = true;
                }
            }
            if has_rg {
                if load_ignore_file(
                    &join_abs(&abs_dir, ".rgignore"),
                    &rel_dir,
                    &mut new_rules,
                ) {
                    local_neg = true;
                }
            }
            if new_rules.len() > before {
                let new_index = if rel_dir.is_empty() {
                    Arc::new(build_rule_index(&new_rules[..]))
                } else {
                    Arc::clone(&ruleset.root_index)
                };
                ruleset = Arc::new(RuleSet {
                    rules: new_rules,
                    root_index: new_index,
                });
                if local_neg {
                    has_neg = true;
                }
            }
        }
    }
    let mut children: Vec<WalkTask> = Vec::new();
    for entry in entries {
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                out.errors
                    .push(format!("{}: {}", entry.path().display(), e));
                continue;
            }
        };
        if ft.is_symlink() {
            continue;
        }
        let is_dir = ft.is_dir();
        let is_file = ft.is_file();
        if !is_dir && !is_file {
            continue;
        }
        let os_name = entry.file_name();
        let name_lossy = os_name.to_string_lossy();
        let name: &str = &name_lossy;
        if is_dir && name == ".git" {
            continue;
        }
        if !opts.hidden && name.starts_with('.') {
            continue;
        }
        let mut rel_path = String::with_capacity(rel_dir.len() + 1 + name.len());
        if !rel_dir.is_empty() {
            rel_path.push_str(&rel_dir);
            rel_path.push('/');
        }
        rel_path.push_str(name);
        let own = find_entry_match(
            &ruleset.rules[..],
            &ruleset.root_index,
            ancestor_best,
            name,
            &rel_path,
            is_dir,
        );
        if is_dir {
            let child_best = match own {
                Some(i) => Some(i),
                None => ancestor_best,
            };
            let ignored = match child_best {
                Some(i) => !ruleset.rules[i].rule.negated,
                None => false,
            };
            if ignored && !has_neg {
                continue;
            }
            let child_abs = join_abs(&abs_dir, name);
            children.push(WalkTask {
                abs_dir: child_abs,
                rel_dir: rel_path,
                display_prefix: display_prefix.clone(),
                rules: Arc::clone(&ruleset),
                has_neg: has_neg,
                ancestor_best: child_best,
            });
        } else {
            let best = match own {
                Some(i) => Some(i),
                None => ancestor_best,
            };
            let ignored = match best {
                Some(i) => !ruleset.rules[i].rule.negated,
                None => false,
            };
            if ignored {
                continue;
            }
            if !types_allow(name, opts) {
                continue;
            }
            let mut display_owned = String::new();
            let display_path: &str = if display_prefix.is_empty() {
                &rel_path
            } else {
                display_owned = join_display(&display_prefix, &rel_path);
                &display_owned
            };
            if !globs_allow(display_path, &rel_path, name, walk_globs) {
                continue;
            }
            if collect {
                if display_prefix.is_empty() {
                    out.files.push(rel_path);
                } else {
                    out.files.push(display_owned);
                }
            } else if display_prefix.is_empty() {
                sink(&rel_path, scratch);
            } else {
                sink(&display_owned, scratch);
            }
        }
    }
    if !children.is_empty() {
        let n = children.len();
        let mut q = queue.lock().unwrap();
        for t in children {
            q.push(t);
        }
        active.fetch_add(n, Ordering::SeqCst);
    }
}

fn run_worker<F>(
    queue: &Mutex<Vec<WalkTask>>,
    active: &AtomicUsize,
    opts: &WalkOptions,
    walk_globs: &[WalkGlob],
    sink: &F,
    collect: bool,
    out: &mut WalkOutput,
    scratch: &mut Vec<u8>,
) where
    F: Fn(&str, &mut Vec<u8>) + Sync,
{
    loop {
        let task = {
            let mut q = queue.lock().unwrap();
            q.pop()
        };
        match task {
            Some(t) => {
                process_task(
                    t,
                    queue,
                    active,
                    opts,
                    walk_globs,
                    sink,
                    scratch,
                    collect,
                    out,
                );
                active.fetch_sub(1, Ordering::SeqCst);
            }
            None => {
                if active.load(Ordering::SeqCst) == 0 {
                    break;
                }
                thread::yield_now();
            }
        }
    }
}

fn explicit_file_allowed(path: &str, walk_globs: &[WalkGlob], opts: &WalkOptions) -> bool {
    if !types_allow(path, opts) {
        return false;
    }
    let base = basename_of(path);
    let norm = strip_dot_slash(path);
    globs_allow(norm, norm, base, walk_globs)
}

fn add_explicit_file<F>(
    path: &str,
    walk_globs: &[WalkGlob],
    opts: &WalkOptions,
    out: &mut WalkOutput,
    sink: &F,
    scratch: &mut Vec<u8>,
    collect: bool,
) where
    F: Fn(&str, &mut Vec<u8>) + Sync,
{
    if explicit_file_allowed(path, walk_globs, opts) {
        if collect {
            out.files.push(path.to_string());
        } else {
            sink(path, scratch);
        }
    }
}

fn collect_files_impl<F>(
    paths: &[String],
    opts: &WalkOptions,
    sink: &F,
    collect: bool,
) -> WalkOutput
where
    F: Fn(&str, &mut Vec<u8>) + Sync,
{
    let mut out = WalkOutput {
        files: Vec::new(),
        errors: Vec::new(),
    };
    let walk_globs = compile_walk_globs(&opts.globs);
    let mut main_scratch: Vec<u8> = Vec::new();
    let no_rules: Vec<IgnoreEntry> = Vec::new();
    let empty_ruleset = Arc::new(RuleSet {
        rules: Vec::new(),
        root_index: Arc::new(build_rule_index(&no_rules[..])),
    });
    let mut initial_tasks: Vec<WalkTask> = Vec::new();
    for path in paths {
        if path.is_empty() {
            continue;
        }
        let lmd = match fs::symlink_metadata(path) {
            Ok(md) => md,
            Err(e) => {
                out.errors.push(format!("{}: {}", path, e));
                continue;
            }
        };
        if lmd.file_type().is_symlink() {
            match fs::metadata(path) {
                Ok(md) => {
                    if md.is_file() {
                        add_explicit_file(
                            path,
                            &walk_globs,
                            opts,
                            &mut out,
                            sink,
                            &mut main_scratch,
                            collect,
                        );
                    }
                }
                Err(e) => {
                    out.errors.push(format!("{}: {}", path, e));
                }
            }
            continue;
        }
        if lmd.is_file() {
            add_explicit_file(
                path,
                &walk_globs,
                opts,
                &mut out,
                sink,
                &mut main_scratch,
                collect,
            );
            continue;
        }
        if lmd.is_dir() {
            let is_dot = path == "." || path == "./";
            let display_prefix = if is_dot {
                "./".to_string()
            } else {
                trim_trailing_slashes(path)
            };
            let abs_dir = if is_dot {
                ".".to_string()
            } else {
                display_prefix.clone()
            };
            initial_tasks.push(WalkTask {
                abs_dir: abs_dir,
                rel_dir: String::new(),
                display_prefix: display_prefix,
                rules: Arc::clone(&empty_ruleset),
                has_neg: false,
                ancestor_best: None,
            });
        }
    }
    if initial_tasks.is_empty() {
        return out;
    }
    let active = AtomicUsize::new(initial_tasks.len());
    let queue = Mutex::new(initial_tasks);
    let nthreads = if opts.threads > 1 { opts.threads } else { 1 };
    if nthreads <= 1 {
        let mut scratch: Vec<u8> = Vec::new();
        run_worker(
            &queue,
            &active,
            opts,
            &walk_globs,
            sink,
            collect,
            &mut out,
            &mut scratch,
        );
        return out;
    }
    let collected = Mutex::new(WalkOutput {
        files: Vec::new(),
        errors: Vec::new(),
    });
    thread::scope(|scope| {
        let mut spawned = 0usize;
        while spawned < nthreads {
            scope.spawn(|| {
                let mut local = WalkOutput {
                    files: Vec::new(),
                    errors: Vec::new(),
                };
                let mut scratch: Vec<u8> = Vec::new();
                run_worker(
                    &queue,
                    &active,
                    opts,
                    &walk_globs,
                    sink,
                    collect,
                    &mut local,
                    &mut scratch,
                );
                let mut acc = collected.lock().unwrap();
                for f in local.files {
                    acc.files.push(f);
                }
                for e in local.errors {
                    acc.errors.push(e);
                }
            });
            spawned += 1;
        }
    });
    let mut acc = collected.into_inner().unwrap();
    for f in acc.files {
        out.files.push(f);
    }
    for e in acc.errors {
        out.errors.push(e);
    }
    out
}

fn noop(_: &str, _: &mut Vec<u8>) {}

pub fn collect_files(paths: &[String], opts: &WalkOptions) -> WalkOutput {
    collect_files_impl(paths, opts, &noop, true)
}

pub fn collect_files_with<F>(
    paths: &[String],
    opts: &WalkOptions,
    sink: &F,
) -> WalkOutput
where
    F: Fn(&str, &mut Vec<u8>) + Sync,
{
    collect_files_impl(paths, opts, sink, false)
}
