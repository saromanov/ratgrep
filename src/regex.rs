use crate::unicode::*;
use std::simd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone)]
struct RawClass {
    ranges: Vec<(u32, u32)>,
    neg: bool,
    unicode: bool,
    ci: bool,
}

#[derive(Clone)]
enum Node {
    Empty,
    Lit { cp: u32, unicode: bool, ci: bool },
    Class(RawClass),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { inner: Box<Node>, min: u32, max: Option<u32>, greedy: bool },
    Assert(u8),
}

#[derive(Clone, Copy)]
struct Flags {
    ci: bool,
    unicode: bool,
    dotall: bool,
    multiline: bool,
}

const A_START_TEXT: u8 = 0;
const A_END_TEXT: u8 = 1;
const A_START_LINE: u8 = 2;
const A_END_LINE: u8 = 3;
const A_WORD_U: u8 = 4;
const A_NWORD_U: u8 = 5;
const A_WORD_B: u8 = 6;
const A_NWORD_B: u8 = 7;

struct Parser {
    pat: Vec<u8>,
    pos: usize,
    saw_multi: bool,
}

fn norm_ranges(mut r: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    r.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut i = 0usize;
    while i < r.len() {
        let mut a = r[i].0;
        let mut b = r[i].1;
        if a > 0x10FFFF {
            i += 1;
            continue;
        }
        if b > 0x10FFFF {
            b = 0x10FFFF;
        }
        if a <= b {
            if let Some(last) = out.last() {
                if a <= last.1.saturating_add(1) {
                    if b > last.1 {
                        let la = last.0;
                        out.pop();
                        out.push((la, b));
                    }
                    i += 1;
                    continue;
                }
            }
            out.push((a, b));
        }
        i += 1;
    }
    out
}

fn vec_contains(ranges: &[(u32, u32)], cp: u32) -> bool {
    let mut lo = 0usize;
    let mut hi = ranges.len();
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        let a = ranges[mid].0;
        let b = ranges[mid].1;
        if cp < a {
            hi = mid;
        } else if cp > b {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    false
}

fn complement_ranges(ranges: &[(u32, u32)], max: u32, skip_surrogates: bool) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut cur: u32 = 0;
    let mut i = 0usize;
    while i < ranges.len() {
        let a = ranges[i].0;
        let b = ranges[i].1;
        if cur < a {
            push_gap(&mut out, cur, a - 1, skip_surrogates);
        }
        if b >= max {
            cur = max;
            break;
        }
        if b >= cur {
            cur = b + 1;
        }
        i += 1;
    }
    if cur <= max {
        push_gap(&mut out, cur, max, skip_surrogates);
    }
    out
}

fn push_gap(out: &mut Vec<(u32, u32)>, a: u32, b: u32, skip_surrogates: bool) {
    if a > b {
        return;
    }
    if !skip_surrogates {
        out.push((a, b));
        return;
    }
    if a <= 0xD7FF {
        let e = if b < 0xD7FF { b } else { 0xD7FF };
        if a <= e {
            out.push((a, e));
        }
    }
    if b >= 0xE000 {
        let s = if a > 0xE000 { a } else { 0xE000 };
        if s <= b {
            out.push((s, b));
        }
    }
}

fn expand_ci(ranges: &[(u32, u32)], unicode: bool) -> Vec<(u32, u32)> {
    let mut out = norm_ranges(ranges.to_vec());
    let mut pass = 0usize;
    while pass < 4 {
        let mut adds: Vec<(u32, u32)> = Vec::new();
        let mut i = 0usize;
        while i < FOLD_PAIRS.len() {
            let a = FOLD_PAIRS[i].0;
            let b = FOLD_PAIRS[i].1;
            if !unicode && (a > 0x7F || b > 0x7F) {
                i += 1;
                continue;
            }
            let ha = vec_contains(&out, a);
            let hb = vec_contains(&out, b);
            if ha && !hb {
                adds.push((b, b));
            } else if hb && !ha {
                adds.push((a, a));
            }
            i += 1;
        }
        if adds.is_empty() {
            break;
        }
        let mut k = 0usize;
        while k < adds.len() {
            out.push(adds[k]);
            k += 1;
        }
        out = norm_ranges(out);
        pass += 1;
    }
    out
}

fn char_class(kind: u8, unicode: bool) -> Vec<(u32, u32)> {
    let t: &[(u32, u32)] = match kind {
        0 => {
            if unicode {
                WORD
            } else {
                return vec![(48, 57), (65, 90), (95, 95), (97, 122)];
            }
        }
        1 => {
            if unicode {
                DIGITS
            } else {
                return vec![(48, 57)];
            }
        }
        _ => {
            if unicode {
                WHITESPACE
            } else {
                return vec![(9, 13), (32, 32)];
            }
        }
    };
    t.to_vec()
}

fn hex_val(b: u8) -> Option<u32> {
    if b >= b'0' && b <= b'9' {
        return Some((b - b'0') as u32);
    }
    if b >= b'a' && b <= b'f' {
        return Some((b - b'a' + 10) as u32);
    }
    if b >= b'A' && b <= b'F' {
        return Some((b - b'A' + 10) as u32);
    }
    None
}

fn encode_utf8(cp: u32, out: &mut Vec<u8>) {
    if cp < 0x80 {
        out.push(cp as u8);
    } else if cp < 0x800 {
        out.push((0xC0 | (cp >> 6)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    } else if cp < 0x10000 {
        out.push((0xE0 | (cp >> 12)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    } else {
        out.push((0xF0 | (cp >> 18)) as u8);
        out.push((0x80 | ((cp >> 12) & 0x3F)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    }
}

impl Parser {
    fn peek(&self) -> Option<u8> {
        if self.pos < self.pat.len() {
            Some(self.pat[self.pos])
        } else {
            None
        }
    }

    fn next_cp(&mut self) -> Result<u32, String> {
        if self.pos >= self.pat.len() {
            return Err(String::from("unexpected end of pattern"));
        }
        let (cp, len) = decode_utf8(&self.pat, self.pos);
        if cp == INVALID {
            self.pos += 1;
            return Err(String::from("invalid utf-8 in pattern"));
        }
        self.pos += len;
        Ok(cp)
    }

    fn parse_hex(&mut self, braced: bool) -> Result<u32, String> {
        let mut val: u32 = 0;
        let mut digits = 0usize;
        if braced {
            if self.peek() != Some(b'{') {
                return Err(String::from("expected {"));
            }
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b == b'}' {
                    break;
                }
                match hex_val(b) {
                    Some(v) => {
                        val = val * 16 + v;
                        digits += 1;
                        self.pos += 1;
                    }
                    None => return Err(String::from("bad hex escape")),
                }
            }
            if self.peek() != Some(b'}') || digits == 0 {
                return Err(String::from("bad hex escape"));
            }
            self.pos += 1;
        } else {
            while digits < 2 {
                match self.peek() {
                    Some(b) => match hex_val(b) {
                        Some(v) => {
                            val = val * 16 + v;
                            digits += 1;
                            self.pos += 1;
                        }
                        None => return Err(String::from("bad hex escape")),
                    },
                    None => return Err(String::from("bad hex escape")),
                }
            }
        }
        if val > 0x10FFFF {
            return Err(String::from("codepoint out of range"));
        }
        Ok(val)
    }

    fn parse_hex_n(&mut self, count: usize) -> Result<u32, String> {
        let mut val: u32 = 0;
        let mut digits = 0usize;
        while digits < count {
            match self.peek() {
                Some(b) => match hex_val(b) {
                    Some(v) => {
                        val = val * 16 + v;
                        digits += 1;
                        self.pos += 1;
                    }
                    None => return Err(String::from("bad hex escape")),
                },
                None => return Err(String::from("bad hex escape")),
            }
        }
        if val > 0x10FFFF {
            return Err(String::from("codepoint out of range"));
        }
        Ok(val)
    }

    fn parse_prop(&mut self, neg: bool, flags: &Flags) -> Result<RawClass, String> {
        let mut name = String::new();
        if self.peek() == Some(b'{') {
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b == b'}' {
                    break;
                }
                name.push(b as char);
                self.pos += 1;
            }
            if self.peek() != Some(b'}') {
                return Err(String::from("unclosed property"));
            }
            self.pos += 1;
        } else {
            match self.peek() {
                Some(b) => {
                    name.push(b as char);
                    self.pos += 1;
                }
                None => return Err(String::from("missing property name")),
            }
        }
        match named_class(&name) {
            Some(t) => Ok(RawClass {
                ranges: t.to_vec(),
                neg,
                unicode: flags.unicode,
                ci: flags.ci,
            }),
            None => Err(String::from("unknown unicode property")),
        }
    }

    fn parse_escape_class(&mut self, flags: &Flags) -> Result<Option<RawClass>, String> {
        let b = match self.peek() {
            Some(x) => x,
            None => return Err(String::from("trailing backslash")),
        };
        self.pos += 1;
        match b {
            b'w' => Ok(Some(RawClass { ranges: char_class(0, flags.unicode), neg: false, unicode: flags.unicode, ci: flags.ci })),
            b'W' => Ok(Some(RawClass { ranges: char_class(0, flags.unicode), neg: true, unicode: flags.unicode, ci: flags.ci })),
            b'd' => Ok(Some(RawClass { ranges: char_class(1, flags.unicode), neg: false, unicode: flags.unicode, ci: flags.ci })),
            b'D' => Ok(Some(RawClass { ranges: char_class(1, flags.unicode), neg: true, unicode: flags.unicode, ci: flags.ci })),
            b's' => Ok(Some(RawClass { ranges: char_class(2, flags.unicode), neg: false, unicode: flags.unicode, ci: flags.ci })),
            b'S' => Ok(Some(RawClass { ranges: char_class(2, flags.unicode), neg: true, unicode: flags.unicode, ci: flags.ci })),
            b'p' => Ok(Some(self.parse_prop(false, flags)?)),
            b'P' => Ok(Some(self.parse_prop(true, flags)?)),
            _ => {
                self.pos -= 1;
                Ok(None)
            }
        }
    }

    fn parse_escape_cp(&mut self) -> Result<u32, String> {
        let b = match self.peek() {
            Some(x) => x,
            None => return Err(String::from("trailing backslash")),
        };
        self.pos += 1;
        match b {
            b'n' => Ok(10),
            b'r' => Ok(13),
            b't' => Ok(9),
            b'f' => Ok(12),
            b'v' => Ok(11),
            b'a' => Ok(7),
            b'b' => Ok(8),
            b'0' => Ok(0),
            b'x' => {
                if self.peek() == Some(b'{') {
                    self.parse_hex(true)
                } else {
                    self.parse_hex(false)
                }
            }
            b'u' => {
                if self.peek() == Some(b'{') {
                    self.parse_hex(true)
                } else {
                    self.parse_hex_n(4)
                }
            }
            b'U' => {
                if self.peek() == Some(b'{') {
                    self.parse_hex(true)
                } else {
                    self.parse_hex_n(8)
                }
            }
            _ => {
                if b < 0x80 {
                    Ok(b as u32)
                } else {
                    self.pos -= 1;
                    self.next_cp()
                }
            }
        }
    }

    fn parse_class(&mut self, flags: &Flags) -> Result<RawClass, String> {
        self.pos += 1;
        let mut neg = false;
        if self.peek() == Some(b'^') {
            neg = true;
            self.pos += 1;
        }
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut first = true;
        loop {
            let b = match self.peek() {
                Some(x) => x,
                None => return Err(String::from("unclosed character class")),
            };
            if b == b']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            if b == b']' {
                self.pos += 1;
                ranges.push((b']' as u32, b']' as u32));
                continue;
            }
            let mut item_class: Option<RawClass> = None;
            let mut item_cp: Option<u32> = None;
            if b == b'\\' {
                self.pos += 1;
                match self.parse_escape_class(flags)? {
                    Some(c) => item_class = Some(c),
                    None => {
                        let cp = self.parse_escape_cp()?;
                        item_cp = Some(cp);
                    }
                }
            } else {
                let cp = self.next_cp()?;
                item_cp = Some(cp);
            }
            if let Some(c) = item_class {
                let mut i = 0usize;
                while i < c.ranges.len() {
                    ranges.push(c.ranges[i]);
                    i += 1;
                }
                continue;
            }
            let cp = item_cp.unwrap();
            let mut is_range = false;
            if self.peek() == Some(b'-') && self.pos + 1 < self.pat.len() && self.pat[self.pos + 1] != b']' {
                let save = self.pos;
                self.pos += 1;
                let b2 = match self.peek() {
                    Some(x) => x,
                    None => return Err(String::from("unclosed character class")),
                };
                let mut end_cp: Option<u32> = None;
                if b2 == b'\\' {
                    self.pos += 1;
                    if self.parse_escape_class(flags)?.is_some() {
                        self.pos = save;
                        ranges.push((cp, cp));
                    } else {
                        end_cp = Some(self.parse_escape_cp()?);
                    }
                } else if b2 == b'[' {
                    self.pos = save;
                    ranges.push((cp, cp));
                } else {
                    end_cp = Some(self.next_cp()?);
                }
                if let Some(ec) = end_cp {
                    if ec < cp {
                        return Err(String::from("invalid class range"));
                    }
                    ranges.push((cp, ec));
                    is_range = true;
                }
            }
            if !is_range {
                ranges.push((cp, cp));
            }
        }
        Ok(RawClass {
            ranges: norm_ranges(ranges),
            neg,
            unicode: flags.unicode,
            ci: flags.ci,
        })
    }

    fn parse_group(&mut self, flags: &mut Flags) -> Result<Node, String> {
        self.pos += 1;
        let saved = *flags;
        if self.peek() == Some(b'?') {
            self.pos += 1;
            if self.peek() == Some(b':') {
                self.pos += 1;
                let inner = self.parse_alt(flags)?;
                if self.peek() != Some(b')') {
                    return Err(String::from("unclosed group"));
                }
                self.pos += 1;
                *flags = saved;
                return Ok(inner);
            }
            if self.peek() == Some(b'P') || self.peek() == Some(b'<') {
                if self.peek() == Some(b'P') {
                    self.pos += 1;
                    if self.peek() == Some(b'<') {
                        self.pos += 1;
                    }
                } else {
                    self.pos += 1;
                }
                while let Some(b) = self.peek() {
                    if b == b'>' {
                        break;
                    }
                    self.pos += 1;
                }
                if self.peek() == Some(b'>') {
                    self.pos += 1;
                }
                let inner = self.parse_alt(flags)?;
                if self.peek() != Some(b')') {
                    return Err(String::from("unclosed group"));
                }
                self.pos += 1;
                *flags = saved;
                return Ok(inner);
            }
            let mut neg = false;
            let mut saw = false;
            loop {
                match self.peek() {
                    Some(c) => {
                        if c == b'-' {
                            neg = true;
                            self.pos += 1;
                        } else if c == b'i' {
                            flags.ci = !neg;
                            saw = true;
                            self.pos += 1;
                        } else if c == b'u' {
                            flags.unicode = !neg;
                            saw = true;
                            self.pos += 1;
                        } else if c == b's' {
                            flags.dotall = !neg;
                            saw = true;
                            self.pos += 1;
                        } else if c == b'm' {
                            flags.multiline = !neg;
                            if !neg {
                                self.saw_multi = true;
                            }
                            saw = true;
                            self.pos += 1;
                        } else if c == b'x' {
                            saw = true;
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    None => return Err(String::from("unclosed group")),
                }
            }
            if !saw {
                return Err(String::from("unsupported group syntax"));
            }
            if self.peek() == Some(b':') {
                self.pos += 1;
                let inner = self.parse_alt(flags)?;
                if self.peek() != Some(b')') {
                    return Err(String::from("unclosed group"));
                }
                self.pos += 1;
                *flags = saved;
                return Ok(inner);
            }
            if self.peek() == Some(b')') {
                self.pos += 1;
                return Ok(Node::Empty);
            }
            return Err(String::from("unsupported group syntax"));
        }
        let inner = self.parse_alt(flags)?;
        if self.peek() != Some(b')') {
            return Err(String::from("unclosed group"));
        }
        self.pos += 1;
        *flags = saved;
        Ok(inner)
    }

    fn parse_atom(&mut self, flags: &mut Flags) -> Result<Node, String> {
        let b = match self.peek() {
            Some(x) => x,
            None => return Ok(Node::Empty),
        };
        match b {
            b'*' | b'+' | b'?' => Err(String::from("dangling quantifier")),
            b'(' => self.parse_group(flags),
            b'[' => {
                let c = self.parse_class(flags)?;
                Ok(Node::Class(c))
            }
            b'.' => {
                self.pos += 1;
                let ranges = if flags.dotall {
                    vec![(0, 0x10FFFF)]
                } else if flags.unicode {
                    vec![(0, 9), (11, 0x10FFFF)]
                } else {
                    vec![(0, 9), (11, 0xFF)]
                };
                Ok(Node::Class(RawClass { ranges, neg: false, unicode: flags.unicode, ci: false }))
            }
            b'^' => {
                self.pos += 1;
                if flags.multiline {
                    Ok(Node::Assert(A_START_LINE))
                } else {
                    Ok(Node::Assert(A_START_TEXT))
                }
            }
            b'$' => {
                self.pos += 1;
                if flags.multiline {
                    Ok(Node::Assert(A_END_LINE))
                } else {
                    Ok(Node::Assert(A_END_TEXT))
                }
            }
            b'\\' => {
                self.pos += 1;
                let nb = match self.peek() {
                    Some(x) => x,
                    None => return Err(String::from("trailing backslash")),
                };
                match nb {
                    b'b' => {
                        self.pos += 1;
                        if flags.unicode {
                            Ok(Node::Assert(A_WORD_U))
                        } else {
                            Ok(Node::Assert(A_WORD_B))
                        }
                    }
                    b'B' => {
                        self.pos += 1;
                        if flags.unicode {
                            Ok(Node::Assert(A_NWORD_U))
                        } else {
                            Ok(Node::Assert(A_NWORD_B))
                        }
                    }
                    b'A' => {
                        self.pos += 1;
                        Ok(Node::Assert(A_START_TEXT))
                    }
                    b'z' | b'Z' => {
                        self.pos += 1;
                        Ok(Node::Assert(A_END_TEXT))
                    }
                    _ => {
                        if let Some(c) = self.parse_escape_class(flags)? {
                            Ok(Node::Class(c))
                        } else {
                            let cp = self.parse_escape_cp()?;
                            Ok(Node::Lit { cp, unicode: flags.unicode, ci: flags.ci })
                        }
                    }
                }
            }
            _ => {
                let cp = self.next_cp()?;
                Ok(Node::Lit { cp, unicode: flags.unicode, ci: flags.ci })
            }
        }
    }

    fn parse_piece(&mut self, flags: &mut Flags) -> Result<Node, String> {
        let atom = self.parse_atom(flags)?;
        let b = match self.peek() {
            Some(x) => x,
            None => return Ok(atom),
        };
        let mut min: u32 = 0;
        let mut max: Option<u32> = None;
        let mut has_q = false;
        match b {
            b'*' => {
                self.pos += 1;
                min = 0;
                max = None;
                has_q = true;
            }
            b'+' => {
                self.pos += 1;
                min = 1;
                max = None;
                has_q = true;
            }
            b'?' => {
                self.pos += 1;
                min = 0;
                max = Some(1);
                has_q = true;
            }
            b'{' => {
                let save = self.pos;
                self.pos += 1;
                let mut d1 = 0usize;
                let mut v1: u64 = 0;
                while let Some(c) = self.peek() {
                    if c >= b'0' && c <= b'9' {
                        v1 = v1 * 10 + (c - b'0') as u64;
                        d1 += 1;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if d1 == 0 {
                    self.pos = save;
                    return Ok(atom);
                }
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    min = v1 as u32;
                    max = Some(min);
                    has_q = true;
                } else if self.peek() == Some(b',') {
                    self.pos += 1;
                    let mut d2 = 0usize;
                    let mut v2: u64 = 0;
                    while let Some(c) = self.peek() {
                        if c >= b'0' && c <= b'9' {
                            v2 = v2 * 10 + (c - b'0') as u64;
                            d2 += 1;
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if self.peek() != Some(b'}') {
                        self.pos = save;
                        return Ok(atom);
                    }
                    self.pos += 1;
                    min = v1 as u32;
                    if d2 == 0 {
                        max = None;
                    } else {
                        if v2 < v1 {
                            return Err(String::from("invalid repetition range"));
                        }
                        max = Some(v2 as u32);
                    }
                    has_q = true;
                } else {
                    self.pos = save;
                    return Ok(atom);
                }
            }
            _ => {}
        }
        if !has_q {
            return Ok(atom);
        }
        let mut greedy = true;
        if self.peek() == Some(b'?') {
            self.pos += 1;
            greedy = false;
        }
        Ok(Node::Repeat { inner: Box::new(atom), min, max, greedy })
    }

    fn parse_concat(&mut self, flags: &mut Flags) -> Result<Node, String> {
        let mut items: Vec<Node> = Vec::new();
        loop {
            match self.peek() {
                None => break,
                Some(b')') => break,
                Some(b'|') => break,
                _ => {}
            }
            let p = self.parse_piece(flags)?;
            match &p {
                Node::Empty => {}
                _ => items.push(p),
            }
        }
        if items.is_empty() {
            Ok(Node::Empty)
        } else if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(Node::Concat(items))
        }
    }

    fn parse_alt(&mut self, flags: &mut Flags) -> Result<Node, String> {
        let mut branches: Vec<Node> = Vec::new();
        branches.push(self.parse_concat(flags)?);
        while self.peek() == Some(b'|') {
            self.pos += 1;
            branches.push(self.parse_concat(flags)?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Node::Alt(branches))
        }
    }
}

#[derive(Clone)]
struct ClassData {
    ranges: Vec<(u32, u32)>,
    neg: bool,
    byte_mode: bool,
    ascii_lo: u64,
    ascii_hi: u64,
    bytes: [u64; 4],
    blocks: Vec<u32>,
    byte_ranges: Vec<(u8, u8)>,
}

fn raw_cp_slices(ranges: &[(u32, u32)]) -> (u64, u64, [u64; 4]) {
    let mut lo: u64 = 0;
    let mut hi: u64 = 0;
    let mut bytes = [0u64; 4];
    let mut i = 0usize;
    while i < ranges.len() {
        let a = ranges[i].0;
        let b = ranges[i].1;
        let mut c = if a < 128 { a } else { 128 };
        let e = if b < 127 { b } else { 127 };
        if a < 128 {
            while c <= e {
                if c < 64 {
                    lo |= 1u64 << c;
                } else {
                    hi |= 1u64 << (c - 64);
                }
                c += 1;
            }
        }
        let ba = if a < 256 { a } else { 256 };
        if ba < 256 {
            let bb = if b < 255 { b } else { 255 };
            let mut q = ba;
            while q <= bb {
                let qb = q as u8;
                bytes[(qb >> 6) as usize] |= 1u64 << (qb & 63);
                q += 1;
            }
        }
        i += 1;
    }
    (lo, hi, bytes)
}

fn build_class(raw: &RawClass) -> ClassData {
    let mut ranges = norm_ranges(raw.ranges.clone());
    if raw.ci {
        ranges = expand_ci(&ranges, raw.unicode);
    }
    let mut neg = raw.neg;
    let byte_mode = !raw.unicode;
    if byte_mode {
        let mut clipped: Vec<(u32, u32)> = Vec::new();
        let mut i = 0usize;
        while i < ranges.len() {
            let a = ranges[i].0;
            let b = if ranges[i].1 > 0xFF { 0xFF } else { ranges[i].1 };
            if a <= 0xFF && a <= b {
                clipped.push((a, b));
            }
            i += 1;
        }
        ranges = clipped;
        if neg {
            let comp = complement_ranges(&ranges, 0xFF, false);
            ranges = comp;
            neg = false;
        }
    }
    let (ascii_lo, ascii_hi, bytes) = raw_cp_slices(&ranges);
    let mut blocks: Vec<u32> = Vec::new();
    let mut idx = 0usize;
    let mut b = 0u32;
    while b <= 256 {
        let start = b << 8;
        while idx < ranges.len() && ranges[idx].1 < start {
            idx += 1;
        }
        blocks.push(idx as u32);
        b += 1;
    }
    let mut byte_ranges: Vec<(u8, u8)> = Vec::new();
    {
        let mut i = 0usize;
        while i < ranges.len() {
            let a = ranges[i].0;
            let b = ranges[i].1;
            if a > 0xFF {
                i += 1;
                continue;
            }
            let ae = a as u8;
            let be = if b > 0xFF { 0xFFu32 } else { b } as u8;
            if let Some(last) = byte_ranges.last() {
                if ae <= last.1.saturating_add(1) {
                    if be > last.1 {
                        let la = last.0;
                        byte_ranges.pop();
                        byte_ranges.push((la, be));
                    }
                    i += 1;
                    continue;
                }
            }
            byte_ranges.push((ae, be));
            i += 1;
        }
    }
    ClassData { ranges, neg, byte_mode, ascii_lo, ascii_hi, bytes, blocks, byte_ranges }
}

impl ClassData {
    #[inline(always)]
    fn raw_ascii(&self, b: u8) -> bool {
        if b < 64 {
            ((self.ascii_lo >> (b as u32)) & 1) != 0
        } else {
            ((self.ascii_hi >> ((b - 64) as u32)) & 1) != 0
        }
    }

    #[inline(always)]
    fn raw_cp(&self, cp: u32) -> bool {
        if cp < 128 {
            return self.raw_ascii(cp as u8);
        }
        if cp <= 0x10FFFF {
            if cp < 65536 {
                let blk = (cp >> 8) as usize;
                let i0 = self.blocks[blk] as usize;
                let i1 = self.blocks[blk + 1] as usize;
                let mut i = i0;
                while i < i1 {
                    let a = self.ranges[i].0;
                    let b = self.ranges[i].1;
                    if cp >= a && cp <= b {
                        return true;
                    }
                    if a > cp {
                        break;
                    }
                    i += 1;
                }
                return false;
            }
            return vec_contains(&self.ranges, cp);
        }
        false
    }

    #[inline(always)]
    fn contains_cp(&self, cp: u32) -> bool {
        if cp > 0x10FFFF {
            return false;
        }
        let r = self.raw_cp(cp);
        if self.neg {
            !r
        } else {
            r
        }
    }

    #[inline(always)]
    fn contains_byte(&self, b: u8) -> bool {
        let r = ((self.bytes[(b >> 6) as usize] >> ((b & 63) as u32)) & 1) != 0;
        if self.neg {
            !r
        } else {
            r
        }
    }

    fn matches_newline(&self) -> bool {
        if self.byte_mode {
            self.contains_byte(10)
        } else {
            self.contains_cp(10)
        }
    }
}

#[derive(Clone)]
enum CNode {
    Empty,
    Lit { cp: u32, unicode: bool, ci: bool },
    Class(usize),
    Concat(Vec<CNode>),
    Alt(Vec<CNode>),
    Repeat { inner: Box<CNode>, min: u32, max: Option<u32>, greedy: bool },
    Assert(u8),
}

fn lower_node(n: Node, classes: &mut Vec<ClassData>) -> CNode {
    match n {
        Node::Empty => CNode::Empty,
        Node::Lit { cp, unicode, ci } => CNode::Lit { cp, unicode, ci },
        Node::Class(c) => {
            let data = build_class(&c);
            let id = classes.len();
            classes.push(data);
            CNode::Class(id)
        }
        Node::Concat(v) => {
            let mut out: Vec<CNode> = Vec::new();
            for x in v {
                out.push(lower_node(x, classes));
            }
            CNode::Concat(out)
        }
        Node::Alt(v) => {
            let mut out: Vec<CNode> = Vec::new();
            for x in v {
                out.push(lower_node(x, classes));
            }
            CNode::Alt(out)
        }
        Node::Repeat { inner, min, max, greedy } => CNode::Repeat {
            inner: Box::new(lower_node(*inner, classes)),
            min,
            max,
            greedy,
        },
        Node::Assert(k) => CNode::Assert(k),
    }
}


fn face_remove_nl(ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut i = 0usize;
    while i < ranges.len() {
        let a = ranges[i].0;
        let b = ranges[i].1;
        if b < 10 || a > 10 {
            out.push((a, b));
        } else {
            if a < 10 {
                out.push((a, 9));
            }
            if b > 10 {
                out.push((11, b));
            }
        }
        i += 1;
    }
    norm_ranges(out)
}

fn face_add_nl(ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut i = 0usize;
    while i < ranges.len() {
        out.push(ranges[i]);
        i += 1;
    }
    out.push((10, 10));
    norm_ranges(out)
}

fn apply_line_mode(n: Node) -> Node {
    match n {
        Node::Empty => Node::Empty,
        Node::Lit { cp, unicode, ci } => {
            if cp == 10 {
                Node::Class(RawClass {
                    ranges: Vec::new(),
                    neg: false,
                    unicode,
                    ci: false,
                })
            } else {
                Node::Lit { cp, unicode, ci }
            }
        }
        Node::Class(c) => {
            let ranges = if c.neg { face_add_nl(c.ranges) } else { face_remove_nl(c.ranges) };
            Node::Class(RawClass {
                ranges,
                neg: c.neg,
                unicode: c.unicode,
                ci: c.ci,
            })
        }
        Node::Concat(mut v) => {
            let mut out: Vec<Node> = Vec::new();
            while let Some(x) = v.pop() {
                out.push(apply_line_mode(x));
            }
            out.reverse();
            Node::Concat(out)
        }
        Node::Alt(mut v) => {
            let mut out: Vec<Node> = Vec::new();
            while let Some(x) = v.pop() {
                out.push(apply_line_mode(x));
            }
            out.reverse();
            Node::Alt(out)
        }
        Node::Repeat { inner, min, max, greedy } => Node::Repeat {
            inner: Box::new(apply_line_mode(*inner)),
            min,
            max,
            greedy,
        },
        Node::Assert(k) => Node::Assert(k),
    }
}

fn bytes_have_nl(b: &[u8]) -> bool {
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == 10 {
            return true;
        }
        i += 1;
    }
    false
}

#[derive(Clone, Copy)]
enum Inst {
    Byte(u8, u8, usize),
    Branches(usize, usize),
    Split(usize, usize),
    Assert(u8, usize),
    Match,
    Fail,
}

struct Program {
    insts: Vec<Inst>,
    branches: Vec<(u8, u8, usize)>,
    start: usize,
}

struct Compiler<'a> {
    insts: Vec<Inst>,
    branches: Vec<(u8, u8, usize)>,
    classes: &'a [ClassData],
}

const MAX_NFA_STATES: usize = 200000;

fn utf8_encode_range(lo: u32, hi: u32, out: &mut Vec<Vec<(u8, u8)>>) {
    if lo < 0x80 {
        let e = if hi < 0x7F { hi } else { 0x7F };
        if lo <= e {
            out.push(vec![(lo as u8, e as u8)]);
        }
    }
    if hi >= 0x80 && lo <= 0x7FF {
        let a = if lo < 0x80 { 0x80 } else { lo };
        let b = if hi > 0x7FF { 0x7FF } else { hi };
        if a <= b {
            let mut la = [0u8; 2];
            let mut ha = [0u8; 2];
            encode_utf8_slice(a, &mut la);
            encode_utf8_slice(b, &mut ha);
            split_utf8_bytes(&la, &ha, out);
        }
    }
    if hi >= 0x800 && lo <= 0xFFFF {
        let a = if lo < 0x800 { 0x800 } else { lo };
        let b = if hi > 0xFFFF { 0xFFFF } else { hi };
        if a <= b {
            if a <= 0xD7FF {
                let e = if b < 0xD7FF { b } else { 0xD7FF };
                if a <= e {
                    let mut la = [0u8; 3];
                    let mut ha = [0u8; 3];
                    encode_utf8_slice(a, &mut la);
                    encode_utf8_slice(e, &mut ha);
                    split_utf8_bytes(&la, &ha, out);
                }
            }
            if b >= 0xE000 {
                let s = if a > 0xE000 { a } else { 0xE000 };
                if s <= b {
                    let mut la = [0u8; 3];
                    let mut ha = [0u8; 3];
                    encode_utf8_slice(s, &mut la);
                    encode_utf8_slice(b, &mut ha);
                    split_utf8_bytes(&la, &ha, out);
                }
            }
        }
    }
    if hi >= 0x10000 {
        let a = if lo < 0x10000 { 0x10000 } else { lo };
        let b = if hi > 0x10FFFF { 0x10FFFF } else { hi };
        if a <= b {
            let mut la = [0u8; 4];
            let mut ha = [0u8; 4];
            encode_utf8_slice(a, &mut la);
            encode_utf8_slice(b, &mut ha);
            split_utf8_bytes(&la, &ha, out);
        }
    }
}

fn encode_utf8_slice(cp: u32, out: &mut [u8]) {
    if out.len() == 1 {
        out[0] = cp as u8;
    } else if out.len() == 2 {
        out[0] = (0xC0 | (cp >> 6)) as u8;
        out[1] = (0x80 | (cp & 0x3F)) as u8;
    } else if out.len() == 3 {
        out[0] = (0xE0 | (cp >> 12)) as u8;
        out[1] = (0x80 | ((cp >> 6) & 0x3F)) as u8;
        out[2] = (0x80 | (cp & 0x3F)) as u8;
    } else {
        out[0] = (0xF0 | (cp >> 18)) as u8;
        out[1] = (0x80 | ((cp >> 12) & 0x3F)) as u8;
        out[2] = (0x80 | ((cp >> 6) & 0x3F)) as u8;
        out[3] = (0x80 | (cp & 0x3F)) as u8;
    }
}

fn split_utf8_bytes(lo: &[u8], hi: &[u8], out: &mut Vec<Vec<(u8, u8)>>) {
    let n = lo.len();
    if n == 1 {
        out.push(vec![(lo[0], hi[0])]);
        return;
    }
    if lo[0] == hi[0] {
        let mut sub: Vec<Vec<(u8, u8)>> = Vec::new();
        split_utf8_bytes(&lo[1..], &hi[1..], &mut sub);
        let mut i = 0usize;
        while i < sub.len() {
            let mut v: Vec<(u8, u8)> = Vec::new();
            v.push((lo[0], lo[0]));
            let mut j = 0usize;
            while j < sub[i].len() {
                v.push(sub[i][j]);
                j += 1;
            }
            out.push(v);
            i += 1;
        }
        return;
    }
    let mut lo_is_min = true;
    let mut hi_is_max = true;
    let mut i = 1usize;
    while i < n {
        if lo[i] != 0x80 {
            lo_is_min = false;
        }
        if hi[i] != 0xBF {
            hi_is_max = false;
        }
        i += 1;
    }
    let mut mid_lo: u16 = lo[0] as u16;
    let mut mid_hi: u16 = hi[0] as u16;
    if !lo_is_min {
        let mut sub: Vec<Vec<(u8, u8)>> = Vec::new();
        let maxs = max_suffix(n - 1);
        split_utf8_bytes(&lo[1..], &maxs, &mut sub);
        let mut k = 0usize;
        while k < sub.len() {
            let mut v: Vec<(u8, u8)> = Vec::new();
            v.push((lo[0], lo[0]));
            let mut j = 0usize;
            while j < sub[k].len() {
                v.push(sub[k][j]);
                j += 1;
            }
            out.push(v);
            k += 1;
        }
        mid_lo = lo[0] as u16 + 1;
    }
    if !hi_is_max {
        let mut sub: Vec<Vec<(u8, u8)>> = Vec::new();
        let mins = min_suffix(n - 1);
        split_utf8_bytes(&mins, &hi[1..], &mut sub);
        let mut k = 0usize;
        while k < sub.len() {
            let mut v: Vec<(u8, u8)> = Vec::new();
            v.push((hi[0], hi[0]));
            let mut j = 0usize;
            while j < sub[k].len() {
                v.push(sub[k][j]);
                j += 1;
            }
            out.push(v);
            k += 1;
        }
        mid_hi = hi[0] as u16 - 1;
    }
    if mid_lo <= mid_hi {
        let mut v: Vec<(u8, u8)> = Vec::new();
        v.push((mid_lo as u8, mid_hi as u8));
        let mut j = 0usize;
        while j < n - 1 {
            v.push((0x80, 0xBF));
            j += 1;
        }
        out.push(v);
    }
}

fn max_suffix(n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    let mut i = 0usize;
    while i < n {
        v.push(0xBF);
        i += 1;
    }
    v
}

fn min_suffix(n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    let mut i = 0usize;
    while i < n {
        v.push(0x80);
        i += 1;
    }
    v
}

fn encode_pending_key(pending: &[Vec<(u8, u8)>]) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    while i < pending.len() {
        let s = &pending[i];
        let mut k: Vec<u8> = Vec::new();
        k.push(s.len() as u8);
        let mut j = 0usize;
        while j < s.len() {
            k.push(s[j].0);
            k.push(s[j].1);
            j += 1;
        }
        parts.push(k);
        i += 1;
    }
    parts.sort_by(|a, b| a.cmp(b));
    let mut out: Vec<u8> = Vec::new();
    let mut p = 0usize;
    while p < parts.len() {
        let mut q = 0usize;
        while q < parts[p].len() {
            out.push(parts[p][q]);
            q += 1;
        }
        out.push(0xFF);
        out.push(0xFF);
        p += 1;
    }
    out
}

impl<'a> Compiler<'a> {
    fn add(&mut self, i: Inst) -> usize {
        let id = self.insts.len();
        self.insts.push(i);
        id
    }

    fn byte_ranges_state(&mut self, ranges: &[(u8, u8)], next: usize) -> usize {
        if ranges.is_empty() {
            return self.add(Inst::Fail);
        }
        if ranges.len() == 1 {
            return self.add(Inst::Byte(ranges[0].0, ranges[0].1, next));
        }
        let start = self.branches.len();
        let mut i = 0usize;
        while i < ranges.len() {
            self.branches.push((ranges[i].0, ranges[i].1, next));
            i += 1;
        }
        self.add(Inst::Branches(start, ranges.len()))
    }

    fn utf8_trie_state(&mut self, eff_ranges: &[(u32, u32)], next: usize) -> Result<usize, String> {
        let mut seqs: Vec<Vec<(u8, u8)>> = Vec::new();
        let mut i = 0usize;
        while i < eff_ranges.len() {
            utf8_encode_range(eff_ranges[i].0, eff_ranges[i].1, &mut seqs);
            i += 1;
        }
        if seqs.is_empty() {
            return Ok(self.add(Inst::Fail));
        }
        let mut memo: Vec<(Vec<u8>, usize)> = Vec::new();
        let r = self.trie_build(seqs, next, &mut memo)?;
        Ok(r)
    }

    fn trie_build(
        &mut self,
        pending: Vec<Vec<(u8, u8)>>,
        next: usize,
        memo: &mut Vec<(Vec<u8>, usize)>,
    ) -> Result<usize, String> {
        let mut non_empty: Vec<Vec<(u8, u8)>> = Vec::new();
        let mut has_empty = false;
        let mut i = 0usize;
        while i < pending.len() {
            if pending[i].is_empty() {
                has_empty = true;
            } else {
                non_empty.push(pending[i].clone());
            }
            i += 1;
        }
        if non_empty.is_empty() {
            return Ok(next);
        }
        let key = encode_pending_key(&non_empty);
        let mut mi = 0usize;
        while mi < memo.len() {
            if memo[mi].0 == key {
                let id = memo[mi].1;
                if has_empty {
                    return Ok(self.add(Inst::Split(next, id)));
                }
                return Ok(id);
            }
            mi += 1;
        }
        let mut cuts_u: Vec<u32> = Vec::new();
        cuts_u.push(0);
        cuts_u.push(256);
        let mut pi = 0usize;
        while pi < non_empty.len() {
            let r = non_empty[pi][0];
            cuts_u.push(r.0 as u32);
            cuts_u.push(r.1 as u32 + 1);
            pi += 1;
        }
        cuts_u.sort_by(|a, b| a.cmp(b));
        let mut cuts: Vec<u32> = Vec::new();
        let mut ci = 0usize;
        while ci < cuts_u.len() {
            if ci == 0 || cuts_u[ci] != cuts_u[ci - 1] {
                cuts.push(cuts_u[ci]);
            }
            ci += 1;
        }
        let mut edges: Vec<(u8, u8, usize)> = Vec::new();
        let mut k = 0usize;
        while k + 1 < cuts.len() {
            let a = cuts[k];
            let b = cuts[k + 1] - 1;
            if a > b {
                k += 1;
                continue;
            }
            let mut active: Vec<Vec<(u8, u8)>> = Vec::new();
            let mut q = 0usize;
            while q < non_empty.len() {
                let r = non_empty[q][0];
                if (r.0 as u32) <= a && a <= (r.1 as u32) {
                    let mut tail: Vec<(u8, u8)> = Vec::new();
                    let mut j = 1usize;
                    while j < non_empty[q].len() {
                        tail.push(non_empty[q][j]);
                        j += 1;
                    }
                    active.push(tail);
                }
                q += 1;
            }
            if !active.is_empty() {
                let child = self.trie_build(active, next, memo)?;
                let la = a as u8;
                let lb = b as u8;
                if let Some(last) = edges.last() {
                    if last.2 == child && last.1 < 255 && last.1 + 1 == la {
                        let pa = last.0;
                        edges.pop();
                        edges.push((pa, lb, child));
                    } else {
                        edges.push((la, lb, child));
                    }
                } else {
                    edges.push((la, lb, child));
                }
            }
            k += 1;
        }
        if self.insts.len() > MAX_NFA_STATES {
            return Err(String::from("regex too large"));
        }
        let id = if edges.is_empty() {
            self.add(Inst::Fail)
        } else if edges.len() == 1 {
            self.add(Inst::Byte(edges[0].0, edges[0].1, edges[0].2))
        } else {
            let start = self.branches.len();
            let mut e = 0usize;
            while e < edges.len() {
                self.branches.push(edges[e]);
                e += 1;
            }
            self.add(Inst::Branches(start, edges.len()))
        };
        memo.push((key, id));
        if has_empty {
            Ok(self.add(Inst::Split(next, id)))
        } else {
            Ok(id)
        }
    }

    fn compile_class(&mut self, id: usize, next: usize) -> Result<usize, String> {
        let cd = &self.classes[id];
        if cd.byte_mode {
            let br = cd.byte_ranges.clone();
            return Ok(self.byte_ranges_state(&br, next));
        }
        let eff = if cd.neg {
            complement_ranges(&cd.ranges, 0x10FFFF, true)
        } else {
            cd.ranges.clone()
        };
        self.utf8_trie_state(&eff, next)
    }

    fn compile_lit(&mut self, cp: u32, unicode: bool, ci: bool, next: usize) -> Result<usize, String> {
        if unicode {
            let mut ranges = vec![(cp, cp)];
            if ci {
                ranges = expand_ci(&ranges, true);
            }
            return self.utf8_trie_state(&ranges, next);
        }
        let mut bytes: Vec<u8> = Vec::new();
        encode_utf8(cp, &mut bytes);
        let mut cur = next;
        let mut i = bytes.len();
        while i > 0 {
            i -= 1;
            let mut bb = bytes[i];
            if ci && bb < 0x80 {
                if bb >= b'a' && bb <= b'z' {
                    let ranges = vec![(bb - 32, bb - 32), (bb, bb)];
                    cur = self.byte_ranges_state(&ranges, cur);
                    continue;
                }
                if bb >= b'A' && bb <= b'Z' {
                    let ranges = vec![(bb, bb), (bb + 32, bb + 32)];
                    cur = self.byte_ranges_state(&ranges, cur);
                    continue;
                }
            }
            cur = self.add(Inst::Byte(bb, bb, cur));
        }
        Ok(cur)
    }

    fn compile_node(&mut self, node: &CNode, next: usize) -> Result<usize, String> {
        if self.insts.len() > MAX_NFA_STATES {
            return Err(String::from("regex too large"));
        }
        match node {
            CNode::Empty => Ok(next),
            CNode::Assert(k) => Ok(self.add(Inst::Assert(*k, next))),
            CNode::Lit { cp, unicode, ci } => self.compile_lit(*cp, *unicode, *ci, next),
            CNode::Class(id) => {
                let cid = *id;
                self.compile_class(cid, next)
            }
            CNode::Concat(v) => {
                let mut cur = next;
                let mut i = v.len();
                while i > 0 {
                    i -= 1;
                    cur = self.compile_node(&v[i], cur)?;
                }
                Ok(cur)
            }
            CNode::Alt(v) => {
                let mut cur = self.add(Inst::Fail);
                let mut i = v.len();
                while i > 0 {
                    i -= 1;
                    let bstart = self.compile_node(&v[i], next)?;
                    cur = self.add(Inst::Split(bstart, cur));
                }
                Ok(cur)
            }
            CNode::Repeat { inner, min, max, greedy } => {
                let mi = *min as usize;
                let ma = match max {
                    Some(m) => Some(*m as usize),
                    None => None,
                };
                if mi > 1000 || ma.unwrap_or(0) > 1000 {
                    return Err(String::from("repetition too large"));
                }
                let mut cur = next;
                match ma {
                    None => {
                        let loop_idx = self.add(Inst::Fail);
                        let bstart = self.compile_node(inner, loop_idx)?;
                        if *greedy {
                            self.insts[loop_idx] = Inst::Split(bstart, next);
                        } else {
                            self.insts[loop_idx] = Inst::Split(next, bstart);
                        }
                        cur = loop_idx;
                        let mut c = 0usize;
                        while c < mi {
                            cur = self.compile_node(inner, cur)?;
                            c += 1;
                        }
                    }
                    Some(maxv) => {
                        let mut c = mi;
                        let mut lazy = !*greedy;
                        while c < maxv {
                            let bstart = self.compile_node(inner, cur)?;
                            if lazy {
                                cur = self.add(Inst::Split(cur, bstart));
                            } else {
                                cur = self.add(Inst::Split(bstart, cur));
                            }
                            c += 1;
                        }
                        let mut m = 0usize;
                        while m < mi {
                            cur = self.compile_node(inner, cur)?;
                            m += 1;
                        }
                    }
                }
                Ok(cur)
            }
        }
    }
}

fn compile_program(
    root: &CNode,
    classes: &[ClassData],
) -> Result<Program, String> {
    let mut c = Compiler { insts: Vec::new(), branches: Vec::new(), classes };
    let match_idx = c.add(Inst::Match);
    let start = c.compile_node(root, match_idx)?;
    Ok(Program { insts: c.insts, branches: c.branches, start })
}

fn compile_prefix_seq(
    nodes: &[CNode],
    classes: &[ClassData],
) -> Result<Program, String> {
    let mut c = Compiler { insts: Vec::new(), branches: Vec::new(), classes };
    let match_idx = c.add(Inst::Match);
    let mut cur = match_idx;
    let mut i = nodes.len();
    while i > 0 {
        i -= 1;
        cur = c.compile_node(&nodes[i], cur)?;
    }
    Ok(Program { insts: c.insts, branches: c.branches, start: cur })
}

enum RevAct {
    Eps(usize),
    Byte(u8, u8, usize),
    Ass(u8, usize),
}

fn reverse_program(fwd: &Program, fwd_start: usize) -> Program {
    let n = fwd.insts.len();
    let mut incoming: Vec<Vec<RevAct>> = Vec::new();
    let mut i = 0usize;
    while i < n {
        incoming.push(Vec::new());
        i += 1;
    }
    let mut s = 0usize;
    while s < n {
        match fwd.insts[s] {
            Inst::Byte(lo, hi, t) => incoming[t].push(RevAct::Byte(lo, hi, s)),
            Inst::Branches(start, len) => {
                let mut k = 0usize;
                while k < len {
                    let e = fwd.branches[start + k];
                    incoming[e.2].push(RevAct::Byte(e.0, e.1, s));
                    k += 1;
                }
            }
            Inst::Split(a, b) => {
                incoming[a].push(RevAct::Eps(s));
                incoming[b].push(RevAct::Eps(s));
            }
            Inst::Assert(k, t) => incoming[t].push(RevAct::Ass(k, s)),
            Inst::Match => {}
            Inst::Fail => {}
        }
        s += 1;
    }
    let mut insts: Vec<Inst> = Vec::new();
    let mut k = 0usize;
    while k < n {
        insts.push(Inst::Fail);
        k += 1;
    }
    let accept_state = insts.len();
    insts.push(Inst::Match);
    let branches: Vec<(u8, u8, usize)> = Vec::new();
    let mut f = 0usize;
    while f < n {
        let acts = &incoming[f];
        let mut entries: Vec<usize> = Vec::new();
        let mut ai = 0usize;
        while ai < acts.len() {
            match acts[ai] {
                RevAct::Eps(t) => entries.push(t),
                RevAct::Byte(lo, hi, t) => {
                    let id = insts.len();
                    insts.push(Inst::Byte(lo, hi, t));
                    entries.push(id);
                }
                RevAct::Ass(kind, t) => {
                    let id = insts.len();
                    insts.push(Inst::Assert(kind, t));
                    entries.push(id);
                }
            }
            ai += 1;
        }
        if f == fwd_start {
            if entries.is_empty() {
                insts[f] = Inst::Split(accept_state, accept_state);
            } else {
                let mut cur = entries[entries.len() - 1];
                if entries.len() > 1 {
                    let last = entries[entries.len() - 1];
                    cur = insts.len();
                    insts.push(Inst::Split(last, last));
                    let mut q = entries.len() - 1;
                    while q > 0 {
                        q -= 1;
                        let e = entries[q];
                        let nid = insts.len();
                        insts.push(Inst::Split(e, cur));
                        cur = nid;
                    }
                }
                insts[f] = Inst::Split(accept_state, cur);
            }
            f += 1;
            continue;
        }
        if entries.is_empty() {
            insts[f] = Inst::Fail;
            f += 1;
            continue;
        }
        let mut cur;
        if entries.len() == 1 {
            let e = entries[0];
            cur = insts.len();
            insts.push(Inst::Split(e, e));
        } else {
            let last = entries[entries.len() - 1];
            cur = insts.len();
            insts.push(Inst::Split(last, last));
            let mut q = entries.len() - 1;
            while q > 0 {
                q -= 1;
                let e = entries[q];
                let nid = insts.len();
                insts.push(Inst::Split(e, cur));
                cur = nid;
            }
        }
        insts[f] = insts[cur];
        f += 1;
    }
    let rev_start = fwd_match_index(fwd);
    Program { insts, branches, start: rev_start }
}

fn fwd_match_index(fwd: &Program) -> usize {
    let mut i = 0usize;
    while i < fwd.insts.len() {
        if let Inst::Match = fwd.insts[i] {
            return i;
        }
        i += 1;
    }
    0
}

#[inline(always)]
fn eval_assert(kind: u8, hay: &[u8], pos: usize) -> bool {
    match kind {
        A_START_TEXT => pos == 0,
        A_END_TEXT => pos == hay.len(),
        A_START_LINE => pos == 0 || hay[pos - 1] == b'\n',
        A_END_LINE => pos == hay.len() || hay[pos] == b'\n',
        A_WORD_U => {
            let wb = if pos == 0 {
                false
            } else {
                let (cp, l) = decode_prev(hay, pos);
                l > 0 && cp != INVALID && is_word_cp(cp)
            };
            let wa = if pos >= hay.len() {
                false
            } else {
                let (cp, l) = decode_utf8(hay, pos);
                l > 0 && cp != INVALID && is_word_cp(cp)
            };
            wb != wa
        }
        A_NWORD_U => {
            let wb = if pos == 0 {
                false
            } else {
                let (cp, l) = decode_prev(hay, pos);
                l > 0 && cp != INVALID && is_word_cp(cp)
            };
            let wa = if pos >= hay.len() {
                false
            } else {
                let (cp, l) = decode_utf8(hay, pos);
                l > 0 && cp != INVALID && is_word_cp(cp)
            };
            wb == wa
        }
        A_WORD_B => {
            let wb = pos > 0 && is_word_ascii(hay[pos - 1]);
            let wa = pos < hay.len() && is_word_ascii(hay[pos]);
            wb != wa
        }
        _ => {
            let wb = pos > 0 && is_word_ascii(hay[pos - 1]);
            let wa = pos < hay.len() && is_word_ascii(hay[pos]);
            wb == wa
        }
    }
}

fn inst_target(prog: &Program, state: usize, b: u8) -> Option<usize> {
    match prog.insts[state] {
        Inst::Byte(lo, hi, t) => {
            if b >= lo && b <= hi {
                Some(t)
            } else {
                None
            }
        }
        Inst::Branches(start, len) => {
            let mut i = 0usize;
            while i < len {
                let e = prog.branches[start + i];
                if b >= e.0 && b <= e.1 {
                    return Some(e.2);
                }
                i += 1;
            }
            None
        }
        _ => None,
    }
}

fn add_thread(
    prog: &Program,
    state: usize,
    start: usize,
    pos: usize,
    hay: &[u8],
    list: &mut Vec<(usize, usize)>,
    seen: &mut [usize],
    cut: &mut bool,
) {
    if *cut {
        return;
    }
    if state >= prog.insts.len() {
        return;
    }
    if seen[state] == pos {
        return;
    }
    seen[state] = pos;
    match prog.insts[state] {
        Inst::Split(a, b) => {
            add_thread(prog, a, start, pos, hay, list, seen, cut);
            add_thread(prog, b, start, pos, hay, list, seen, cut);
        }
        Inst::Assert(k, n) => {
            if eval_assert(k, hay, pos) {
                add_thread(prog, n, start, pos, hay, list, seen, cut);
            }
        }
        Inst::Byte(_, _, _) | Inst::Branches(_, _) => {
            list.push((state, start));
        }
        Inst::Match => {
            *cut = true;
        }
        Inst::Fail => {}
    }
}

fn run_nfa_unanchored(
    prog: &Program,
    hay: &[u8],
    from: usize,
    gate: Option<&[u64; 4]>,
    can_empty: bool,
) -> Option<Match> {
    let n = hay.len();
    if from > n {
        return None;
    }
    let plen = prog.insts.len();
    let mut seen: Vec<usize> = Vec::new();
    seen.resize(plen, usize::MAX);
    let mut active: Vec<(usize, usize)> = Vec::new();
    let mut next_active: Vec<(usize, usize)> = Vec::new();
    let mut best: Option<Match> = None;
    let mut pos = from;
    loop {
        if best.is_none() {
            let allow = if can_empty || pos >= n {
                true
            } else {
                match gate {
                    Some(bm) => bit_in(bm, hay[pos]),
                    None => true,
                }
            };
            if allow {
                let mut cut = false;
                add_thread(prog, prog.start, pos, pos, hay, &mut active, &mut seen, &mut cut);
                if cut {
                    best = Some(Match { start: pos, end: pos });
                }
            }
        }
        if pos >= n {
            break;
        }
        if active.is_empty() {
            if best.is_some() {
                break;
            }
            if !can_empty {
                if let Some(bm) = gate {
                    let mut np = pos + 1;
                    while np < n && !bit_in(bm, hay[np]) {
                        np += 1;
                    }
                    pos = np;
                    continue;
                }
            }
            pos += 1;
            continue;
        }
        let b = hay[pos];
        next_active.clear();
        let mut cut2 = false;
        let mut i = 0usize;
        while i < active.len() {
            if cut2 {
                break;
            }
            let (st, st_start) = active[i];
            if let Some(t) = inst_target(prog, st, b) {
                let mut c = false;
                add_thread(prog, t, st_start, pos + 1, hay, &mut next_active, &mut seen, &mut c);
                if c {
                    cut2 = true;
                    best = Some(Match { start: st_start, end: pos + 1 });
                }
            }
            i += 1;
        }
        if best.is_some() && next_active.is_empty() {
            break;
        }
        let tmp = active;
        active = next_active;
        next_active = tmp;
        next_active.clear();
        pos += 1;
    }
    best
}

fn run_nfa_anchored(prog: &Program, hay: &[u8], start: usize) -> Option<usize> {
    let n = hay.len();
    if start > n {
        return None;
    }
    let plen = prog.insts.len();
    let mut seen: Vec<usize> = Vec::new();
    seen.resize(plen, usize::MAX);
    let mut active: Vec<(usize, usize)> = Vec::new();
    let mut next_active: Vec<(usize, usize)> = Vec::new();
    let mut best: Option<usize> = None;
    let mut cut = false;
    add_thread(prog, prog.start, start, start, hay, &mut active, &mut seen, &mut cut);
    if cut {
        best = Some(start);
        if active.is_empty() {
            return best;
        }
    }
    let mut pos = start;
    while pos < n {
        if active.is_empty() {
            break;
        }
        let b = hay[pos];
        next_active.clear();
        let mut cut2 = false;
        let mut i = 0usize;
        while i < active.len() {
            if cut2 {
                break;
            }
            let (st, st_start) = active[i];
            if let Some(t) = inst_target(prog, st, b) {
                let mut c = false;
                add_thread(prog, t, st_start, pos + 1, hay, &mut next_active, &mut seen, &mut c);
                if c {
                    cut2 = true;
                    best = Some(pos + 1);
                }
            }
            i += 1;
        }
        if next_active.is_empty() {
            break;
        }
        let tmp = active;
        active = next_active;
        next_active = tmp;
        pos += 1;
    }
    best
}

fn reverse_find_start(prog: &Program, hay: &[u8], q: usize, min_start: usize) -> Option<usize> {
    let n = prog.insts.len();
    let mut qpos = q;
    if qpos > hay.len() {
        return None;
    }
    let mut seen: Vec<usize> = Vec::new();
    seen.resize(n, usize::MAX);
    let mut seeds_raw: Vec<usize> = Vec::new();
    let mut consuming: Vec<usize> = Vec::new();
    let mut next_seeds: Vec<usize> = Vec::new();
    seeds_raw.push(prog.start);
    let mut best: Option<usize> = None;
    loop {
        consuming.clear();
        let mut accepted = false;
        let mut idx = 0usize;
        while idx < seeds_raw.len() {
            rev_closure(prog, seeds_raw[idx], qpos, hay, &mut consuming, &mut seen, &mut accepted);
            idx += 1;
        }
        if accepted {
            best = Some(qpos);
        }
        if qpos <= min_start {
            break;
        }
        if consuming.is_empty() {
            break;
        }
        let b = hay[qpos - 1];
        next_seeds.clear();
        let mut i = 0usize;
        while i < consuming.len() {
            if let Some(t) = inst_target(prog, consuming[i], b) {
                next_seeds.push(t);
            }
            i += 1;
        }
        if next_seeds.is_empty() {
            break;
        }
        seeds_raw.clear();
        let mut j = 0usize;
        while j < next_seeds.len() {
            seeds_raw.push(next_seeds[j]);
            j += 1;
        }
        qpos -= 1;
    }
    best
}

fn rev_closure(
    prog: &Program,
    state: usize,
    pos: usize,
    hay: &[u8],
    consuming: &mut Vec<usize>,
    seen: &mut [usize],
    accepted: &mut bool,
) {
    if state >= prog.insts.len() || seen[state] == pos {
        return;
    }
    seen[state] = pos;
    match prog.insts[state] {
        Inst::Split(a, b) => {
            rev_closure(prog, a, pos, hay, consuming, seen, accepted);
            rev_closure(prog, b, pos, hay, consuming, seen, accepted);
        }
        Inst::Assert(k, n) => {
            if eval_assert(k, hay, pos) {
                rev_closure(prog, n, pos, hay, consuming, seen, accepted);
            }
        }
        Inst::Byte(_, _, _) | Inst::Branches(_, _) => consuming.push(state),
        Inst::Match => {
            *accepted = true;
        }
        Inst::Fail => {}
    }
}

fn bit_in(bm: &[u64; 4], b: u8) -> bool {
    ((bm[(b >> 6) as usize] >> ((b & 63) as u32)) & 1) != 0
}

fn compute_first(prog: &Program) -> ([u64; 4], bool) {
    let mut bm = [0u64; 4];
    let mut can_empty = false;
    let n = prog.insts.len();
    let mut seen: Vec<bool> = Vec::new();
    seen.resize(n, false);
    let mut stack: Vec<usize> = Vec::new();
    stack.push(prog.start);
    while let Some(s) = stack.pop() {
        if s >= n || seen[s] {
            continue;
        }
        seen[s] = true;
        match prog.insts[s] {
            Inst::Split(a, b) => {
                stack.push(a);
                stack.push(b);
            }
            Inst::Assert(_, t) => stack.push(t),
            Inst::Byte(lo, hi, _) => {
                let mut c = lo as usize;
                while c <= hi as usize {
                    bm[c >> 6] |= 1u64 << (c & 63);
                    c += 1;
                }
            }
            Inst::Branches(start, len) => {
                let mut i = 0usize;
                while i < len {
                    let e = prog.branches[start + i];
                    let mut c = e.0 as usize;
                    while c <= e.1 as usize {
                        bm[c >> 6] |= 1u64 << (c & 63);
                        c += 1;
                    }
                    i += 1;
                }
            }
            Inst::Match => can_empty = true,
            Inst::Fail => {}
        }
    }
    (bm, can_empty)
}

#[inline(always)]
fn lower_ascii(b: u8) -> u8 {
    if b >= b'A' && b <= b'Z' {
        b + 32
    } else {
        b
    }
}

fn byte_score(b: u8) -> u32 {
    if b == b' ' {
        return 600;
    }
    if b >= b'a' && b <= b'z' {
        return LOWER_FREQ[(b - b'a') as usize] as u32;
    }
    if b >= b'A' && b <= b'Z' {
        let lf = LOWER_FREQ[(b - b'A') as usize] as u32;
        return 2 + (lf >> 4);
    }
    if b >= b'0' && b <= b'9' {
        return 45;
    }
    if b >= 0x80 {
        if b < 0xC0 {
            return 12;
        }
        return 55;
    }
    if b == b'\n' || b == b'\r' || b == b'\t' {
        return 200;
    }
    if b == b'_' {
        return 30;
    }
    if b == b',' || b == b'.' || b == b'\'' || b == b'"' {
        return 60;
    }
    40
}

const LOWER_FREQ: [u8; 26] = [
    82, 15, 28, 43, 127, 22, 20, 61, 70, 2, 8, 40, 24, 67, 75, 19, 1, 60, 63, 91, 28, 10, 24, 2, 20, 1,
];

fn rarity_index(lit: &[u8]) -> usize {
    let mut best = 0usize;
    let mut bs = byte_score(lit[0]);
    let mut i = 1usize;
    while i < lit.len() {
        let s = byte_score(lit[i]);
        if s < bs {
            bs = s;
            best = i;
        }
        i += 1;
    }
    best
}

fn find_high_byte(hay: &[u8], from: usize) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if i >= n {
        return None;
    }
    let v = u8x64::splat(0x80);
    while i + 64 <= n {
        let c = u8x64::from_slice(&hay[i..i + 64]);
        let m = c.simd_ge(v).to_bitmask();
        if m != 0 {
            return Some(i + m.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i < n {
        if hay[i] >= 0x80 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn memchr_byte(hay: &[u8], from: usize, b: u8) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if i >= n {
        return None;
    }
    let v = u8x64::splat(b);
    while i + 64 <= n {
        let c = u8x64::from_slice(&hay[i..i + 64]);
        let m = c.simd_eq(v).to_bitmask();
        if m != 0 {
            return Some(i + m.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i < n {
        if hay[i] == b {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn memchr_ci_letter(hay: &[u8], from: usize, lb: u8) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if i >= n {
        return None;
    }
    let v = u8x64::splat(lb);
    let bit = u8x64::splat(0x20);
    while i + 64 <= n {
        let c = u8x64::from_slice(&hay[i..i + 64]);
        let lc = c | bit;
        let m = lc.simd_eq(v).to_bitmask();
        if m != 0 {
            return Some(i + m.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i < n {
        if lower_ascii(hay[i]) == lb {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[inline(always)]
fn bytes_eq(hay: &[u8], pos: usize, lit: &[u8]) -> bool {
    let n = lit.len();
    if pos + n > hay.len() {
        return false;
    }
    let mut i = 0usize;
    while i < n {
        if hay[pos + i] != lit[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[inline(always)]
fn bytes_ci_eq(hay: &[u8], pos: usize, lower: &[u8]) -> bool {
    let n = lower.len();
    if pos + n > hay.len() {
        return false;
    }
    let mut i = 0usize;
    while i < n {
        if lower_ascii(hay[pos + i]) != lower[i] {
            return false;
        }
        i += 1;
    }
    true
}

const LIT_EXACT: u8 = 0;
const LIT_ASCII_CI: u8 = 1;
const LIT_UNI_CI: u8 = 2;

#[derive(Clone)]
struct LitSpec {
    kind: u8,
    bytes: Vec<u8>,
    lower: Vec<u8>,
    orbits: Vec<Vec<u32>>,
    first_cps: Vec<u32>,
    first_has_ascii: bool,
    rare_k: usize,
    first_byte: u8,
    first_is_letter: bool,
    first_variants: Vec<Vec<u8>>,
    first_vlen: usize,
}

fn orbit_of(cp: u32, fold: bool) -> Vec<u32> {
    let mut o: Vec<u32> = Vec::new();
    o.push(cp);
    if !fold {
        return o;
    }
    let mut pass = 0usize;
    while pass < 3 {
        let mut added = false;
        let mut i = 0usize;
        while i < FOLD_PAIRS.len() {
            let a = FOLD_PAIRS[i].0;
            let b = FOLD_PAIRS[i].1;
            let ha = orbit_has(&o, a);
            let hb = orbit_has(&o, b);
            if ha && !hb {
                o.push(b);
                added = true;
            } else if hb && !ha {
                o.push(a);
                added = true;
            }
            i += 1;
        }
        if !added {
            break;
        }
        pass += 1;
    }
    o.sort_by(|x, y| x.cmp(y));
    o
}

#[inline(always)]
fn orbit_has(o: &[u32], cp: u32) -> bool {
    let mut i = 0usize;
    while i < o.len() {
        if o[i] == cp {
            return true;
        }
        i += 1;
    }
    false
}

fn build_lit(cps: &[(u32, bool, bool)]) -> Result<LitSpec, String> {
    let mut ci = false;
    if !cps.is_empty() {
        ci = cps[0].2;
        let mut i = 1usize;
        while i < cps.len() {
            if cps[i].2 != ci {
                return Err(String::from("mixed case flags"));
            }
            i += 1;
        }
    }
    let mut all_ascii = true;
    let mut i = 0usize;
    while i < cps.len() {
        if cps[i].0 >= 128 {
            all_ascii = false;
        }
        i += 1;
    }
    let mut bytes: Vec<u8> = Vec::new();
    i = 0usize;
    while i < cps.len() {
        encode_utf8(cps[i].0, &mut bytes);
        i += 1;
    }
    if !ci || cps.is_empty() {
        let rare_k = if bytes.len() >= 2 { rarity_index(&bytes) } else { 0 };
        let fb = if bytes.is_empty() { 0 } else { bytes[0] };
        return Ok(LitSpec {
            kind: LIT_EXACT,
            bytes,
            lower: Vec::new(),
            orbits: Vec::new(),
            first_cps: Vec::new(),
            first_has_ascii: false,
            rare_k,
            first_byte: fb,
            first_is_letter: false,
            first_variants: Vec::new(),
            first_vlen: 0,
        });
    }
    if all_ascii {
        let mut lower: Vec<u8> = Vec::new();
        i = 0usize;
        while i < bytes.len() {
            lower.push(lower_ascii(bytes[i]));
            i += 1;
        }
        let fb = bytes[0];
        let fl = (fb >= b'a' && fb <= b'z') || (fb >= b'A' && fb <= b'Z');
        let rk = if lower.len() >= 2 { rarity_index(&lower) } else { 0 };
        return Ok(LitSpec {
            kind: LIT_ASCII_CI,
            bytes,
            lower,
            orbits: Vec::new(),
            first_cps: Vec::new(),
            first_has_ascii: false,
            rare_k: rk,
            first_byte: fb,
            first_is_letter: fl,
            first_variants: Vec::new(),
            first_vlen: 0,
        });
    }
    let mut orbits: Vec<Vec<u32>> = Vec::new();
    i = 0usize;
    while i < cps.len() {
        let fold = cps[i].2 && (cps[i].0 < 128 || cps[i].1);
        orbits.push(orbit_of(cps[i].0, fold));
        i += 1;
    }
    let first_cps = orbits[0].clone();
    let mut fha = false;
    let mut j = 0usize;
    while j < first_cps.len() {
        if first_cps[j] < 128 {
            fha = true;
        }
        j += 1;
    }
    let mut first_variants: Vec<Vec<u8>> = Vec::new();
    let mut first_vlen = 0usize;
    let mut vlen_ok = true;
    let mut vi = 0usize;
    while vi < orbits[0].len() {
        let mut vb: Vec<u8> = Vec::new();
        encode_utf8(orbits[0][vi], &mut vb);
        if first_vlen == 0 {
            first_vlen = vb.len();
        } else if first_vlen != vb.len() {
            vlen_ok = false;
        }
        let mut dup = false;
        let mut di = 0usize;
        while di < first_variants.len() {
            if first_variants[di] == vb {
                dup = true;
                break;
            }
            di += 1;
        }
        if !dup {
            first_variants.push(vb);
        }
        vi += 1;
    }
    if !vlen_ok || first_vlen == 0 || first_vlen > 2 {
        first_variants = Vec::new();
        first_vlen = 0;
    }
    Ok(LitSpec {
        kind: LIT_UNI_CI,
        bytes,
        lower: Vec::new(),
        orbits,
        first_cps,
        first_has_ascii: fha,
        rare_k: 0,
        first_byte: 0,
        first_is_letter: false,
        first_variants,
        first_vlen,
    })
}

fn find_first_variants(
    hay: &[u8],
    from: usize,
    variants: &[Vec<u8>],
    vlen: usize,
) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if variants.is_empty() || vlen == 0 || i + vlen > n {
        return None;
    }
    if vlen == 1 {
        while i + 64 <= n {
            let c = u8x64::from_slice(&hay[i..i + 64]);
            let mut acc: u64 = 0;
            let mut vi = 0usize;
            while vi < variants.len() {
                acc |= c.simd_eq(u8x64::splat(variants[vi][0])).to_bitmask();
                vi += 1;
            }
            if acc != 0 {
                return Some(i + acc.trailing_zeros() as usize);
            }
            i += 64;
        }
        while i < n {
            let b = hay[i];
            let mut vi = 0usize;
            while vi < variants.len() {
                if variants[vi][0] == b {
                    return Some(i);
                }
                vi += 1;
            }
            i += 1;
        }
        return None;
    }
    while i + 65 <= n {
        let c0 = u8x64::from_slice(&hay[i..i + 64]);
        let c1 = u8x64::from_slice(&hay[i + 1..i + 65]);
        let mut acc: u64 = 0;
        let mut vi = 0usize;
        while vi < variants.len() {
            let m0 = c0.simd_eq(u8x64::splat(variants[vi][0]));
            let m1 = c1.simd_eq(u8x64::splat(variants[vi][1]));
            acc |= (m0 & m1).to_bitmask();
            vi += 1;
        }
        if acc != 0 {
            return Some(i + acc.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i + 2 <= n {
        let b0 = hay[i];
        let b1 = hay[i + 1];
        let mut vi = 0usize;
        while vi < variants.len() {
            if variants[vi][0] == b0 && variants[vi][1] == b1 {
                return Some(i);
            }
            vi += 1;
        }
        i += 1;
    }
    None
}

impl LitSpec {
    fn has_newline(&self) -> bool {
        let mut i = 0usize;
        while i < self.bytes.len() {
            if self.bytes[i] == b'\n' {
                return true;
            }
            i += 1;
        }
        false
    }

    fn find(&self, hay: &[u8], from: usize) -> Option<(usize, usize)> {
        let n = hay.len();
        if from > n {
            return None;
        }
        if self.kind == LIT_EXACT {
            let l = self.bytes.len();
            if l == 0 {
                return Some((from, from));
            }
            if l == 1 {
                let p = memchr_byte(hay, from, self.bytes[0])?;
                return Some((p, p + 1));
            }
            let k = self.rare_k;
            if from + k > n {
                return None;
            }
            let mut scan = from + k;
            loop {
                let p = memchr_byte(hay, scan, self.bytes[k])?;
                let cand = p - k;
                if cand + l <= n && bytes_eq(hay, cand, &self.bytes) {
                    return Some((cand, cand + l));
                }
                scan = p + 1;
                if scan >= n {
                    return None;
                }
            }
        }
        if self.kind == LIT_ASCII_CI {
            let l = self.bytes.len();
            if l == 0 {
                return Some((from, from));
            }
            let k = self.rare_k;
            if from + k >= n {
                if from + k == n && l > 0 {
                    return None;
                }
                return None;
            }
            let mut scan = from + k;
            loop {
                let lk = self.lower[k];
                let p = if lk >= b'a' && lk <= b'z' {
                    memchr_ci_letter(hay, scan, lk)?
                } else {
                    memchr_byte(hay, scan, self.bytes[k])?
                };
                let cand = p - k;
                if cand + l <= n && bytes_ci_eq(hay, cand, &self.lower) {
                    return Some((cand, cand + l));
                }
                scan = p + 1;
                if scan >= n {
                    return None;
                }
            }
        }
        if self.first_vlen > 0 && !self.first_variants.is_empty() {
            let mut scan = from;
            loop {
                let p = find_first_variants(hay, scan, &self.first_variants, self.first_vlen)?;
                if let Some(e) = self.match_at_bytes(hay, p) {
                    return Some((p, e));
                }
                scan = p + 1;
                if scan >= n {
                    return None;
                }
            }
        }
        let mut pos = from;
        let flen = self.orbits.len();
        loop {
            if pos >= n {
                return None;
            }
            if !self.first_has_ascii && hay[pos] < 0x80 {
                pos = find_high_byte(hay, pos)?;
            }
            if pos >= n {
                return None;
            }
            let (cp, clen) = decode_utf8(hay, pos);
            let mut ok = cp != INVALID && orbit_has(&self.orbits[0], cp);
            if ok {
                let mut p = pos + clen;
                let mut oi = 1usize;
                while oi < flen {
                    if p >= n {
                        ok = false;
                        break;
                    }
                    let (c2, l2) = decode_utf8(hay, p);
                    if c2 == INVALID || !orbit_has(&self.orbits[oi], c2) {
                        ok = false;
                        break;
                    }
                    p += l2;
                    oi += 1;
                }
                if ok {
                    return Some((pos, p));
                }
            }
            if clen == 0 {
                pos += 1;
            } else {
                pos += clen;
            }
            if pos >= n {
                return None;
            }
            if !self.first_has_ascii && hay[pos] < 0x80 {
                pos = find_high_byte(hay, pos)?;
            }
        }
    }

    #[inline]
    fn match_at_bytes(&self, hay: &[u8], pos: usize) -> Option<usize> {
        match self.kind {
            LIT_EXACT => {
                if bytes_eq(hay, pos, &self.bytes) {
                    Some(pos + self.bytes.len())
                } else {
                    None
                }
            }
            LIT_ASCII_CI => {
                if bytes_ci_eq(hay, pos, &self.lower) {
                    Some(pos + self.bytes.len())
                } else {
                    None
                }
            }
            _ => {
                let n = hay.len();
                let mut p = pos;
                let mut oi = 0usize;
                while oi < self.orbits.len() {
                    if p >= n {
                        return None;
                    }
                    let (cp, len) = decode_utf8(hay, p);
                    if cp == INVALID || !orbit_has(&self.orbits[oi], cp) {
                        return None;
                    }
                    p += len;
                    oi += 1;
                }
                Some(p)
            }
        }
    }
}

struct AltSpec {
    alts: Vec<LitSpec>,
    unicode_scan: bool,
    bm: [u64; 4],
    exact_splats: Vec<u8>,
    lower_splats: Vec<u8>,
    alt_masks: [u64; 256],
    use_masks: bool,
    rare_exact: Vec<u8>,
    rare_lower: Vec<u8>,
    rare_bm: [u64; 4],
    rare_masks: [u64; 256],
    rare_max_k: usize,
    alt_k: Vec<usize>,
    pair_lower: Vec<(u8, u8)>,
    pair_exact: Vec<(u8, u8)>,
    use_pair_scan: bool,
    first_cps: Vec<u32>,
    first_has_ascii: bool,
}

fn find_set_alt_simd(
    hay: &[u8],
    from: usize,
    exact: &[u8],
    lower: &[u8],
    bm: &[u64; 4],
) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if i >= n {
        return None;
    }
    let total = exact.len() + lower.len();
    if total > 0 && total <= 16 {
        let bit = u8x64::splat(0x20);
        while i + 64 <= n {
            let c = u8x64::from_slice(&hay[i..i + 64]);
            let mut acc: u64 = 0;
            if !lower.is_empty() {
                let lc = c | bit;
                let mut si = 0usize;
                while si < lower.len() {
                    acc |= lc.simd_eq(u8x64::splat(lower[si])).to_bitmask();
                    si += 1;
                }
            }
            if !exact.is_empty() {
                let mut si = 0usize;
                while si < exact.len() {
                    acc |= c.simd_eq(u8x64::splat(exact[si])).to_bitmask();
                    si += 1;
                }
            }
            if acc != 0 {
                return Some(i + acc.trailing_zeros() as usize);
            }
            i += 64;
        }
    }
    while i < n {
        if bit_in(bm, hay[i]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

impl AltSpec {
    fn has_newline(&self) -> bool {
        let mut i = 0usize;
        while i < self.alts.len() {
            if self.alts[i].has_newline() {
                return true;
            }
            i += 1;
        }
        false
    }

    fn find(&self, hay: &[u8], from: usize, word_ctx: &WordCtx) -> Option<Match> {
        let n = hay.len();
        if from > n {
            return None;
        }
        if !self.unicode_scan && self.use_pair_scan {
            let mut i = from;
            let bit = u8x64::splat(0x20);
            while i + 65 <= n {
                let c = u8x64::from_slice(&hay[i..i + 64]);
                let cn = u8x64::from_slice(&hay[i + 1..i + 65]);
                let mut acc: u64 = 0;
                if !self.pair_lower.is_empty() {
                    let lc = c | bit;
                    let lcn = cn | bit;
                    let mut pi = 0usize;
                    while pi < self.pair_lower.len() {
                        let pr = self.pair_lower[pi];
                        let m0 = lc.simd_eq(u8x64::splat(pr.0));
                        let m1 = lcn.simd_eq(u8x64::splat(pr.1));
                        acc |= (m0 & m1).to_bitmask();
                        pi += 1;
                    }
                }
                if !self.pair_exact.is_empty() {
                    let mut pi = 0usize;
                    while pi < self.pair_exact.len() {
                        let pr = self.pair_exact[pi];
                        let m0 = c.simd_eq(u8x64::splat(pr.0));
                        let m1 = cn.simd_eq(u8x64::splat(pr.1));
                        acc |= (m0 & m1).to_bitmask();
                        pi += 1;
                    }
                }
                while acc != 0 {
                    let p = i + acc.trailing_zeros() as usize;
                    acc &= acc - 1;
                    let mut mask = self.alt_masks[hay[p] as usize];
                    while mask != 0 {
                        let ai = mask.trailing_zeros() as usize;
                        mask &= mask - 1;
                        if let Some(e) = self.alts[ai].match_at_bytes(hay, p) {
                            let m = Match { start: p, end: e };
                            if word_ctx.ok(hay, m.start, m.end) {
                                return Some(m);
                            }
                        }
                    }
                }
                i += 64;
            }
            while i < n {
                let mut mask = self.alt_masks[hay[i] as usize];
                while mask != 0 {
                    let ai = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    if let Some(e) = self.alts[ai].match_at_bytes(hay, i) {
                        let m = Match { start: i, end: e };
                        if word_ctx.ok(hay, m.start, m.end) {
                            return Some(m);
                        }
                    }
                }
                i += 1;
            }
            return None;
        }
        if !self.unicode_scan {
            let mut scan = from;
            let mut best: Option<Match> = None;
            let mut best_alt = usize::MAX;
            loop {
                let p = match find_set_alt_simd(hay, scan, &self.rare_exact, &self.rare_lower, &self.rare_bm) {
                    Some(x) => x,
                    None => break,
                };
                let mut mask = self.rare_masks[hay[p] as usize];
                while mask != 0 {
                    let ai = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let k = self.alt_k[ai];
                    if p >= k {
                        let cand = p - k;
                        if cand >= from && cand < n {
                            if let Some(e) = self.alts[ai].match_at_bytes(hay, cand) {
                                if word_ctx.ok(hay, cand, e) {
                                    let better = match best {
                                        None => true,
                                        Some(m) => cand < m.start || (cand == m.start && ai < best_alt),
                                    };
                                    if better {
                                        best = Some(Match { start: cand, end: e });
                                        best_alt = ai;
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(m) = best {
                    if p >= m.start + self.rare_max_k {
                        break;
                    }
                }
                scan = p + 1;
                if scan >= n {
                    break;
                }
            }
            return best;
        }
        let mut pos = from;
        while pos < n {
            if !self.first_has_ascii && hay[pos] < 0x80 {
                pos = match find_high_byte(hay, pos) {
                    Some(x) => x,
                    None => return None,
                };
            }
            let (cp, clen) = decode_utf8(hay, pos);
            if cp != INVALID && vec_contains_small(&self.first_cps, cp) {
                let mut ai = 0usize;
                while ai < self.alts.len() {
                    if let Some(e) = self.alts[ai].match_at_bytes(hay, pos) {
                        let m = Match { start: pos, end: e };
                        if word_ctx.ok(hay, m.start, m.end) {
                            return Some(m);
                        }
                    }
                    ai += 1;
                }
            }
            if clen == 0 {
                pos += 1;
            } else {
                pos += clen;
            }
        }
        None
    }
}

#[inline(always)]
fn vec_contains_small(v: &[u32], x: u32) -> bool {
    if v.len() <= 16 {
        let mut i = 0usize;
        while i < v.len() {
            if v[i] == x {
                return true;
            }
            i += 1;
        }
        return false;
    }
    vec_contains_u32(v, x)
}

fn vec_contains_u32(v: &[u32], x: u32) -> bool {
    let mut lo = 0usize;
    let mut hi = v.len();
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        if v[mid] < x {
            lo = mid + 1;
        } else if v[mid] > x {
            hi = mid;
        } else {
            return true;
        }
    }
    false
}

struct RunPlan {
    ranges: Vec<(u8, u8)>,
    bm: [u64; 4],
    min: usize,
    max: Option<usize>,
    greedy: bool,
}

fn byte_in_ranges(ranges: &[(u8, u8)], b: u8) -> bool {
    if ranges.len() <= 4 {
        let mut i = 0usize;
        while i < ranges.len() {
            if b >= ranges[i].0 && b <= ranges[i].1 {
                return true;
            }
            i += 1;
        }
        return false;
    }
    let mut lo = 0usize;
    let mut hi = ranges.len();
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        if b < ranges[mid].0 {
            hi = mid;
        } else if b > ranges[mid].1 {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    false
}

fn find_run_bytes(hay: &[u8], from: usize, ranges: &[(u8, u8)], need: usize) -> Option<usize> {
    let n = hay.len();
    if need == 0 {
        return Some(from);
    }
    if from >= n || ranges.is_empty() {
        return None;
    }
    if need <= 64 && ranges.len() <= 6 {
        let mut i = from;
        let mut carry = 0usize;
        let mut run_start = from;
        while i + 64 <= n {
            let c = u8x64::from_slice(&hay[i..i + 64]);
            let mut m: u64 = 0;
            let mut ri = 0usize;
            while ri < ranges.len() {
                let lo = u8x64::splat(ranges[ri].0);
                let hi = u8x64::splat(ranges[ri].1);
                let mm = (c.simd_ge(lo) & c.simd_le(hi)).to_bitmask();
                m |= mm;
                ri += 1;
            }
            if carry > 0 {
                let k = need - carry;
                if k <= 64 {
                    let lowmask: u64 = if k >= 64 { u64::MAX } else { (1u64 << k) - 1 };
                    if (m & lowmask) == lowmask {
                        return Some(run_start);
                    }
                }
            }
            let starts = need_run_mask(m, need);
            if starts != 0 {
                return Some(i + starts.trailing_zeros() as usize);
            }
            if m == u64::MAX {
                if carry == 0 {
                    run_start = i;
                }
                carry += 64;
            } else {
                let tail = (!m).leading_zeros() as usize;
                carry = tail;
                run_start = i + 64 - tail;
            }
            i += 64;
        }
        let mut run_len = carry;
        let mut rs = if carry > 0 { run_start } else { i };
        while i < n {
            if byte_in_ranges(ranges, hay[i]) {
                if run_len == 0 {
                    rs = i;
                }
                run_len += 1;
                if run_len >= need {
                    return Some(rs);
                }
            } else {
                run_len = 0;
                rs = i + 1;
            }
            i += 1;
        }
        return None;
    }
    let mut i = from;
    let mut run_len = 0usize;
    let mut rs = from;
    while i < n {
        if byte_in_ranges(ranges, hay[i]) {
            if run_len == 0 {
                rs = i;
            }
            run_len += 1;
            if run_len >= need {
                return Some(rs);
            }
        } else {
            run_len = 0;
            rs = i + 1;
        }
        i += 1;
    }
    None
}

fn need_run_mask(m: u64, need: usize) -> u64 {
    let a2 = m & (m >> 1);
    let a4 = a2 & (a2 >> 2);
    let a8 = a4 & (a4 >> 4);
    let a16 = a8 & (a8 >> 8);
    let a32 = a16 & (a16 >> 16);
    let mut res: u64 = u64::MAX;
    let mut cnt = 0usize;
    let mut rem = need;
    if rem >= 32 {
        res &= a32 >> cnt;
        cnt += 32;
        rem -= 32;
    }
    if rem >= 16 {
        res &= a16 >> cnt;
        cnt += 16;
        rem -= 16;
    }
    if rem >= 8 {
        res &= a8 >> cnt;
        cnt += 8;
        rem -= 8;
    }
    if rem >= 4 {
        res &= a4 >> cnt;
        cnt += 4;
        rem -= 4;
    }
    if rem >= 2 {
        res &= a2 >> cnt;
        cnt += 2;
        rem -= 2;
    }
    if rem >= 1 {
        res &= m >> cnt;
    }
    res
}

impl RunPlan {
    fn has_newline(&self) -> bool {
        byte_in_ranges(&self.ranges, b'\n')
    }

    fn find_raw(&self, hay: &[u8], from: usize) -> Option<Match> {
        let a = find_run_bytes(hay, from, &self.ranges, self.min)?;
        let n = hay.len();
        if a + self.min > n {
            return None;
        }
        let mut end = a + self.min;
        if self.greedy {
            match self.max {
                Some(m) => {
                    if m > self.min {
                        let cap = if a + m > n { n } else { a + m };
                        while end < cap && byte_in_ranges(&self.ranges, hay[end]) {
                            end += 1;
                        }
                    }
                }
                None => {
                    while end < n && byte_in_ranges(&self.ranges, hay[end]) {
                        end += 1;
                    }
                }
            }
        }
        Some(Match { start: a, end })
    }
}

#[derive(Clone)]
struct Seg {
    class: ClassData,
    unicode: bool,
    min: usize,
    max: Option<usize>,
    greedy: bool,
}

struct ChainPlan {
    segs: Vec<Seg>,
    first_has_pre: bool,
    first_byte_ranges: Vec<(u8, u8)>,
}

#[inline(always)]
fn next_in_class(cls: &ClassData, unicode: bool, hay: &[u8], pos: usize) -> Option<usize> {
    let n = hay.len();
    if pos >= n {
        return None;
    }
    if !unicode {
        if cls.contains_byte(hay[pos]) {
            return Some(pos + 1);
        }
        return None;
    }
    let b = hay[pos];
    if b < 0x80 {
        if cls.raw_ascii(b) {
            return Some(pos + 1);
        }
        return None;
    }
    let (cp, len) = decode_utf8(hay, pos);
    if cp == INVALID || len == 0 {
        return None;
    }
    if cls.raw_cp(cp) {
        Some(pos + len)
    } else {
        None
    }
}

#[inline(always)]
fn seg_next(seg: &Seg, hay: &[u8], pos: usize) -> Option<usize> {
    next_in_class(&seg.class, seg.unicode, hay, pos)
}

impl ChainPlan {
    fn has_newline(&self) -> bool {
        let mut i = 0usize;
        while i < self.segs.len() {
            if self.segs[i].class.matches_newline() {
                return true;
            }
            i += 1;
        }
        false
    }

    fn match_from(&self, hay: &[u8], mut p: usize) -> Option<usize> {
        let mut si = 0usize;
        while si < self.segs.len() {
            let seg = &self.segs[si];
            let mut cnt = 0usize;
            while cnt < seg.min {
                match seg_next(seg, hay, p) {
                    Some(np) => {
                        p = np;
                        cnt += 1;
                    }
                    None => return None,
                }
            }
            let maxc = match seg.max {
                Some(m) => m,
                None => usize::MAX,
            };
            while cnt < maxc {
                match seg_next(seg, hay, p) {
                    Some(np) => {
                        p = np;
                        cnt += 1;
                    }
                    None => break,
                }
            }
            si += 1;
        }
        Some(p)
    }

    fn find_raw(&self, hay: &[u8], from: usize) -> Option<Match> {
        let n = hay.len();
        if from > n {
            return None;
        }
        if self.segs.is_empty() {
            return Some(Match { start: from, end: from });
        }
        let seg0 = &self.segs[0];
        let mut scan = from;
        while scan < n {
            let a;
            let run_end;
            let l;
            if self.first_has_pre {
                a = find_run_bytes(hay, scan, &self.first_byte_ranges, seg0.min)?;
                let mut p = a;
                let mut cnt = 0usize;
                loop {
                    match next_in_class(&seg0.class, seg0.unicode, hay, p) {
                        Some(np) => {
                            p = np;
                            cnt += 1;
                        }
                        None => break,
                    }
                }
                run_end = p;
                l = cnt;
            } else {
                match next_in_class(&seg0.class, seg0.unicode, hay, scan) {
                    Some(_) => {}
                    None => {
                        scan += 1;
                        continue;
                    }
                }
                a = scan;
                let mut p = scan;
                let mut cnt = 0usize;
                loop {
                    match next_in_class(&seg0.class, seg0.unicode, hay, p) {
                        Some(np) => {
                            p = np;
                            cnt += 1;
                        }
                        None => break,
                    }
                }
                run_end = p;
                l = cnt;
            }
            if l >= seg0.min {
                let mut cand = a;
                if let Some(m) = seg0.max {
                    if l > m {
                        let mut skip = l - m;
                        let mut q = a;
                        while skip > 0 {
                            if let Some(nq) = next_in_class(&seg0.class, seg0.unicode, hay, q) {
                                q = nq;
                                skip -= 1;
                            } else {
                                break;
                            }
                        }
                        cand = q;
                    }
                }
                if let Some(e) = self.match_from(hay, cand) {
                    return Some(Match { start: cand, end: e });
                }
            }
            if run_end <= scan {
                scan += 1;
            } else {
                scan = run_end;
            }
        }
        None
    }
}

struct WordCtx {
    word: bool,
    unicode: bool,
}

impl WordCtx {
    #[inline]
    fn ok(&self, hay: &[u8], start: usize, end: usize) -> bool {
        if !self.word {
            return true;
        }
        let wb = if start == 0 {
            false
        } else if self.unicode {
            let (cp, l) = decode_prev(hay, start);
            l > 0 && cp != INVALID && is_word_cp(cp)
        } else {
            is_word_ascii(hay[start - 1])
        };
        let wa = if end >= hay.len() {
            false
        } else if self.unicode {
            let (cp, l) = decode_utf8(hay, end);
            l > 0 && cp != INVALID && is_word_cp(cp)
        } else {
            is_word_ascii(hay[end])
        };
        !wb && !wa
    }
}

struct NfaPlan {
    prog: Program,
    pre: Prefilter,
    line_safe: bool,
}

enum Prefilter {
    Start { lit: LitSpec },
    Var { lit: LitSpec, rev: Program },
    None { bm: [u64; 4], can_empty: bool },
}

enum Plan {
    Literal(LitSpec),
    Empty,
    Never,
    Alternation(AltSpec),
    SingleClass(ClassData, Vec<(u8, u8)>, [u64; 4]),
    Run(RunPlan),
    Chain(ChainPlan),
    Nfa(NfaPlan),
}

pub struct Regex {
    plan: Plan,
    word_ctx: WordCtx,
    saw_multi: bool,
}

fn flatten_lit<'a>(node: &'a CNode, out: &mut Vec<(u32, bool, bool)>) -> bool {
    match node {
        CNode::Empty => true,
        CNode::Lit { cp, unicode, ci } => {
            out.push((*cp, *unicode, *ci));
            true
        }
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if !flatten_lit(&v[i], out) {
                    return false;
                }
                i += 1;
            }
            true
        }
        _ => false,
    }
}

fn node_nullable(n: &CNode) -> bool {
    match n {
        CNode::Empty => true,
        CNode::Lit { .. } => false,
        CNode::Class(_) => false,
        CNode::Assert(_) => true,
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if !node_nullable(&v[i]) {
                    return false;
                }
                i += 1;
            }
            true
        }
        CNode::Alt(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if node_nullable(&v[i]) {
                    return true;
                }
                i += 1;
            }
            false
        }
        CNode::Repeat { inner, min, .. } => {
            if *min == 0 {
                return true;
            }
            node_nullable(inner)
        }
    }
}

fn ast_line_safe(n: &CNode, classes: &[ClassData]) -> bool {
    match n {
        CNode::Empty => true,
        CNode::Lit { cp, .. } => *cp != 10,
        CNode::Class(id) => !classes[*id].matches_newline(),
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if !ast_line_safe(&v[i], classes) {
                    return false;
                }
                i += 1;
            }
            true
        }
        CNode::Alt(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if !ast_line_safe(&v[i], classes) {
                    return false;
                }
                i += 1;
            }
            true
        }
        CNode::Repeat { inner, max, .. } => {
            let mut zero_only = false;
            if let Some(m) = max {
                if *m == 0 {
                    zero_only = true;
                }
            }
            if zero_only {
                true
            } else {
                ast_line_safe(inner, classes)
            }
        }
        CNode::Assert(k) => {
            *k == A_WORD_U || *k == A_NWORD_U || *k == A_WORD_B || *k == A_NWORD_B
        }
    }
}

fn zero_width_only(n: &CNode) -> bool {
    match n {
        CNode::Empty => true,
        CNode::Assert(_) => true,
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                if !zero_width_only(&v[i]) {
                    return false;
                }
                i += 1;
            }
            true
        }
        _ => false,
    }
}

fn prefix_lit_collect(
    n: &CNode,
    out: &mut Vec<(u32, bool, bool)>,
) -> bool {
    match n {
        CNode::Empty => true,
        CNode::Assert(_) => true,
        CNode::Lit { cp, unicode, ci } => {
            if !out.is_empty() {
                let prev = out[0].2;
                if prev != *ci {
                    return false;
                }
            }
            out.push((*cp, *unicode, *ci));
            true
        }
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                match &v[i] {
                    CNode::Assert(_) | CNode::Empty => {
                        i += 1;
                        continue;
                    }
                    CNode::Lit { cp, unicode, ci } => {
                        if !out.is_empty() && out[0].2 != *ci {
                            return true;
                        }
                        out.push((*cp, *unicode, *ci));
                        i += 1;
                    }
                    _ => break,
                }
            }
            true
        }
        CNode::Alt(v) => {
            let mut best: Option<Vec<(u32, bool, bool)>> = None;
            let mut i = 0usize;
            while i < v.len() {
                let mut sub: Vec<(u32, bool, bool)> = Vec::new();
                if !prefix_lit_collect(&v[i], &mut sub) {
                    return true;
                }
                if sub.is_empty() {
                    return true;
                }
                match &best {
                    None => best = Some(sub),
                    Some(b) => {
                        let mut k = 0usize;
                        let m = if b.len() < sub.len() { b.len() } else { sub.len() };
                        let mut common: Vec<(u32, bool, bool)> = Vec::new();
                        while k < m && b[k].0 == sub[k].0 && b[k].1 == sub[k].1 && b[k].2 == sub[k].2 {
                            common.push(b[k]);
                            k += 1;
                        }
                        best = Some(common);
                    }
                }
                i += 1;
            }
            match best {
                Some(b) => {
                    let mut k = 0usize;
                    while k < b.len() {
                        out.push(b[k]);
                        k += 1;
                    }
                    true
                }
                None => true,
            }
        }
        CNode::Repeat { inner, min, .. } => {
            if *min == 0 {
                return true;
            }
            let mut sub: Vec<(u32, bool, bool)> = Vec::new();
            if !prefix_lit_collect(inner, &mut sub) {
                return true;
            }
            if sub.is_empty() {
                return true;
            }
            let mut k = 0usize;
            while k < sub.len() {
                out.push(sub[k]);
                k += 1;
            }
            true
        }
        _ => true,
    }
}

fn classes_disjoint(a: &ClassData, b: &ClassData) -> bool {
    if a.neg || b.neg {
        return false;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.ranges.len() && j < b.ranges.len() {
        let ra = a.ranges[i];
        let rb = b.ranges[j];
        if ra.1 < rb.0 {
            i += 1;
        } else if rb.1 < ra.0 {
            j += 1;
        } else {
            return false;
        }
    }
    true
}

fn first_byte_ranges(eff: &[(u32, u32)]) -> Vec<(u8, u8)> {
    let mut out: Vec<(u8, u8)> = Vec::new();
    let mut i = 0usize;
    while i < eff.len() {
        let lo = eff[i].0;
        let hi = eff[i].1;
        if lo < 0x80 {
            let e = if hi < 0x7F { hi } else { 0x7F };
            if lo <= e {
                out.push((lo as u8, e as u8));
            }
        }
        if hi >= 0x80 && lo <= 0x7FF {
            let a = if lo < 0x80 { 0x80 } else { lo };
            let b = if hi > 0x7FF { 0x7FF } else { hi };
            if a <= b {
                let f0 = (0xC0 | (a >> 6)) as u8;
                let f1 = (0xC0 | (b >> 6)) as u8;
                out.push((f0, f1));
            }
        }
        if hi >= 0x800 && lo <= 0xFFFF {
            let a = if lo < 0x800 { 0x800 } else { lo };
            let b = if hi > 0xFFFF { 0xFFFF } else { hi };
            if a <= b {
                let a2 = if a < 0xD800 { 0xD800 } else { a };
                if a2 <= b {
                    let f0 = (0xE0 | (a2 >> 12)) as u8;
                    let f1 = (0xE0 | (b >> 12)) as u8;
                    out.push((f0, f1));
                }
                if a < 0xD800 {
                    let b2 = if b > 0xD7FF { 0xD7FF } else { b };
                    let f0 = (0xE0 | (a >> 12)) as u8;
                    let f1 = (0xE0 | (b2 >> 12)) as u8;
                    out.push((f0, f1));
                }
            }
        }
        if hi >= 0x10000 {
            let a = if lo < 0x10000 { 0x10000 } else { lo };
            let b = if hi > 0x10FFFF { 0x10FFFF } else { hi };
            if a <= b {
                let f0 = (0xF0 | (a >> 18)) as u8;
                let f1 = (0xF0 | (b >> 18)) as u8;
                out.push((f0, f1));
            }
        }
        i += 1;
    }
    if out.is_empty() {
        return out;
    }
    out.sort_by(|x, y| x.0.cmp(&y.0));
    let mut merged: Vec<(u8, u8)> = Vec::new();
    let mut k = 0usize;
    while k < out.len() {
        if let Some(last) = merged.last() {
            if out[k].0 <= last.1.saturating_add(1) {
                if out[k].1 > last.1 {
                    let la = last.0;
                    merged.pop();
                    merged.push((la, out[k].1));
                }
                k += 1;
                continue;
            }
        }
        merged.push(out[k]);
        k += 1;
    }
    merged
}

fn ranges_to_bitmap(ranges: &[(u8, u8)]) -> [u64; 4] {
    let mut bm = [0u64; 4];
    let mut i = 0usize;
    while i < ranges.len() {
        let mut c = ranges[i].0 as usize;
        while c <= ranges[i].1 as usize {
            bm[c >> 6] |= 1u64 << (c & 63);
            c += 1;
        }
        i += 1;
    }
    bm
}

impl Regex {
    pub fn new(pattern: &str, case_insensitive: bool, word: bool, fixed: bool) -> Result<Regex, String> {
        Regex::new_mode(pattern, case_insensitive, word, fixed, false)
    }

    pub fn new_line(pattern: &str, case_insensitive: bool, word: bool, fixed: bool) -> Result<Regex, String> {
        Regex::new_mode(pattern, case_insensitive, word, fixed, true)
    }

    fn new_mode(
        pattern: &str,
        case_insensitive: bool,
        word: bool,
        fixed: bool,
        line_mode: bool,
    ) -> Result<Regex, String> {
        if fixed {
            let pat_bytes = pattern.as_bytes();
            if line_mode && bytes_have_nl(pat_bytes) {
                return Ok(Regex {
                    plan: Plan::Never,
                    word_ctx: WordCtx { word, unicode: true },
                    saw_multi: false,
                });
            }
            let mut cps: Vec<(u32, bool, bool)> = Vec::new();
            let (has_nonascii, _) = pattern_scan_cps(pat_bytes, &mut cps, case_insensitive);
            if cps.is_empty() {
                return Ok(Regex {
                    plan: Plan::Empty,
                    word_ctx: WordCtx { word, unicode: true },
                    saw_multi: false,
                });
            }
            let lit = build_lit(&cps)?;
            return Ok(Regex {
                plan: Plan::Literal(lit),
                word_ctx: WordCtx { word, unicode: true },
                saw_multi: false,
            });
        }
        let mut parser = Parser { pat: pattern.as_bytes().to_vec(), pos: 0, saw_multi: false };
        let mut flags = Flags { ci: case_insensitive, unicode: true, dotall: false, multiline: false };
        let node0 = parser.parse_alt(&mut flags)?;
        if parser.pos < parser.pat.len() {
            return Err(String::from("unexpected )"));
        }
        let word_unicode = flags.unicode;
        let node = if line_mode { apply_line_mode(node0) } else { node0 };
        let mut classes: Vec<ClassData> = Vec::new();
        let root = lower_node(node, &mut classes);
        let plan = build_plan(&root, &classes, word_unicode)?;
        let saw_multi = parser.saw_multi;
        Ok(Regex {
            plan,
            word_ctx: WordCtx { word, unicode: word_unicode },
            saw_multi,
        })
    }

    pub fn find_at(&self, hay: &[u8], start: usize) -> Option<Match> {
        if start > hay.len() {
            return None;
        }
        let mut from = start;
        loop {
            let m = self.find_raw(hay, from)?;
            if self.word_ctx.ok(hay, m.start, m.end) {
                return Some(m);
            }
            if m.start >= hay.len() {
                return None;
            }
            let mut next = m.start + 1;
            if self.word_ctx.word && m.start < hay.len() {
                let first_word = if self.word_ctx.unicode {
                    let (cp, l) = decode_utf8(hay, m.start);
                    l > 0 && cp != INVALID && is_word_cp(cp)
                } else {
                    is_word_ascii(hay[m.start])
                };
                if first_word {
                    let before_word = if self.word_ctx.unicode {
                        if m.start == 0 {
                            false
                        } else {
                            let (cp, l) = decode_prev(hay, m.start);
                            l > 0 && cp != INVALID && is_word_cp(cp)
                        }
                    } else {
                        m.start > 0 && is_word_ascii(hay[m.start - 1])
                    };
                    if before_word {
                        let mut p = m.start;
                        if self.word_ctx.unicode {
                            while p < hay.len() {
                                let (cp, l) = decode_utf8(hay, p);
                                if l == 0 || cp == INVALID || !is_word_cp(cp) {
                                    break;
                                }
                                p += l;
                            }
                        } else {
                            while p < hay.len() && is_word_ascii(hay[p]) {
                                p += 1;
                            }
                        }
                        if p > next {
                            next = p;
                        }
                    }
                }
            }
            from = next;
            if from > hay.len() {
                return None;
            }
        }
    }

    pub fn find(&self, hay: &[u8]) -> Option<Match> {
        self.find_at(hay, 0)
    }

    pub fn is_match(&self, hay: &[u8]) -> bool {
        self.find_at(hay, 0).is_some()
    }

    pub fn line_fast(&self) -> bool {
        if self.saw_multi {
            return false;
        }
        match &self.plan {
            Plan::Empty => false,
            Plan::Never => true,
            Plan::Literal(lit) => !lit.bytes.is_empty() && !lit.has_newline(),
            Plan::Alternation(alt) => !alt.has_newline(),
            Plan::SingleClass(cls, _, _) => !cls.matches_newline(),
            Plan::Run(run) => !run.has_newline(),
            Plan::Chain(chain) => !chain.has_newline(),
            Plan::Nfa(nfa) => nfa.line_safe,
        }
    }

    fn find_raw(&self, hay: &[u8], from: usize) -> Option<Match> {
        match &self.plan {
            Plan::Empty => Some(Match { start: from, end: from }),
            Plan::Never => None,
            Plan::Literal(lit) => {
                let (s, e) = lit.find(hay, from)?;
                Some(Match { start: s, end: e })
            }
            Plan::Alternation(alt) => alt.find(hay, from, &self.word_ctx),
            Plan::SingleClass(cls, fbr, fbm) => find_single_class(cls, fbr, fbm, hay, from),
            Plan::Run(run) => run.find_raw(hay, from),
            Plan::Chain(chain) => chain.find_raw(hay, from),
            Plan::Nfa(nfa) => find_nfa(nfa, hay, from),
        }
    }
}

fn pattern_scan_cps(bytes: &[u8], cps: &mut Vec<(u32, bool, bool)>, ci: bool) -> (bool, usize) {
    let mut pos = 0usize;
    let mut nonascii = false;
    while pos < bytes.len() {
        let (cp, len) = decode_utf8(bytes, pos);
        if cp == INVALID {
            pos += 1;
            continue;
        }
        if cp >= 128 {
            nonascii = true;
        }
        cps.push((cp, true, ci));
        pos += len;
    }
    (nonascii, pos)
}

fn find_byte_candidates(
    hay: &[u8],
    from: usize,
    ranges: &[(u8, u8)],
    bm: &[u64; 4],
) -> Option<usize> {
    let n = hay.len();
    let mut i = from;
    if i >= n {
        return None;
    }
    if ranges.len() > 0 && ranges.len() <= 6 {
        while i + 64 <= n {
            let c = u8x64::from_slice(&hay[i..i + 64]);
            let mut m: u64 = 0;
            let mut ri = 0usize;
            while ri < ranges.len() {
                let lo = u8x64::splat(ranges[ri].0);
                let hi = u8x64::splat(ranges[ri].1);
                m |= (c.simd_ge(lo) & c.simd_le(hi)).to_bitmask();
                ri += 1;
            }
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 64;
        }
    }
    while i < n {
        if bit_in(bm, hay[i]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_single_class(
    cls: &ClassData,
    first_ranges: &[(u8, u8)],
    first_bm: &[u64; 4],
    hay: &[u8],
    from: usize,
) -> Option<Match> {
    let n = hay.len();
    if cls.byte_mode {
        let p = find_byte_candidates(hay, from, &cls.byte_ranges, &cls.bytes)?;
        return Some(Match { start: p, end: p + 1 });
    }
    let mut pos = from;
    while pos < n {
        let p = match find_byte_candidates(hay, pos, first_ranges, first_bm) {
            Some(x) => x,
            None => return None,
        };
        let b = hay[p];
        if b < 0x80 {
            if cls.contains_cp(b as u32) {
                return Some(Match { start: p, end: p + 1 });
            }
            pos = p + 1;
            continue;
        }
        let (cp, len) = decode_utf8(hay, p);
        if cp != INVALID && len > 0 && cls.contains_cp(cp) {
            return Some(Match { start: p, end: p + len });
        }
        pos = p + 1;
    }
    None
}

fn find_nfa(nfa: &NfaPlan, hay: &[u8], from: usize) -> Option<Match> {
    match &nfa.pre {
        Prefilter::Start { lit } => {
            let mut f = from;
            loop {
                let (q, _) = lit.find(hay, f)?;
                if let Some(end) = run_nfa_anchored(&nfa.prog, hay, q) {
                    return Some(Match { start: q, end });
                }
                f = q + 1;
                if f > hay.len() {
                    return None;
                }
            }
        }
        Prefilter::Var { lit, rev } => {
            let mut f = from;
            loop {
                let (q, _) = lit.find(hay, f)?;
                let s = match reverse_find_start(rev, hay, q, f) {
                    Some(x) => x,
                    None => {
                        f = q + 1;
                        if f > hay.len() {
                            return None;
                        }
                        continue;
                    }
                };
                if let Some(end) = run_nfa_anchored(&nfa.prog, hay, s) {
                    return Some(Match { start: s, end });
                }
                f = q + 1;
                if f > hay.len() {
                    return None;
                }
            }
        }
        Prefilter::None { bm, can_empty } => {
            run_nfa_unanchored(&nfa.prog, hay, from, Some(bm), *can_empty)
        }
    }
}

fn build_plan(
    root: &CNode,
    classes: &[ClassData],
    _word_unicode: bool,
) -> Result<Plan, String> {
    let nfa_line_safe = ast_line_safe(root, classes) && !node_nullable(root);
    let mut flat: Vec<(u32, bool, bool)> = Vec::new();
    if flatten_lit(root, &mut flat) {
        if flat.is_empty() {
            return Ok(Plan::Empty);
        }
        if let Ok(lit) = build_lit(&flat) {
            return Ok(Plan::Literal(lit));
        }
    }
    if let CNode::Alt(branches) = root {
        let mut ok = true;
        let mut alts: Vec<LitSpec> = Vec::new();
        let mut bi = 0usize;
        while bi < branches.len() {
            let mut sub: Vec<(u32, bool, bool)> = Vec::new();
            if !flatten_lit(&branches[bi], &mut sub) || sub.is_empty() {
                ok = false;
                break;
            }
            match build_lit(&sub) {
                Ok(l) => alts.push(l),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
            bi += 1;
        }
        if ok && alts.len() >= 2 {
            return Ok(Plan::Alternation(build_alt(alts)));
        }
    }
    if let CNode::Class(id) = root {
        let cls = classes[*id].clone();
        if let Some(plan) = build_single_class_plan(cls) {
            return Ok(plan);
        }
    }
    if let CNode::Repeat { inner, min, max, greedy } = root {
        if *min >= 1 {
            if let CNode::Class(id) = &**inner {
                let cls = classes[*id].clone();
                if let Some(run) = build_run_plan(&cls, *min as usize, max.map(|x| x as usize), *greedy) {
                    return Ok(Plan::Run(run));
                }
            }
        }
    }
    if let Some(plan) = try_chain(root, classes)? {
        return Ok(plan);
    }
    let mut pref: Vec<(u32, bool, bool)> = Vec::new();
    prefix_lit_collect(root, &mut pref);
    let mut pref_lit: Option<LitSpec> = None;
    if !pref.is_empty() {
        if let Ok(l) = build_lit(&pref) {
            pref_lit = Some(l);
        }
    }
    let mut req_lit: Option<LitSpec> = None;
    let mut req_idx: usize = usize::MAX;
    if let CNode::Concat(v) = root {
        let mut best_i = usize::MAX;
        let mut best_len = 0usize;
        let mut i = 0usize;
        while i < v.len() {
            if let CNode::Lit { .. } = &v[i] {
                let start = i;
                let mut byte_len = 0usize;
                let mut j = i;
                let mut ci_seen: Option<bool> = None;
                let mut mixed = false;
                while j < v.len() {
                    match &v[j] {
                        CNode::Lit { cp, ci, .. } => {
                            if let Some(prev) = ci_seen {
                                if prev != *ci {
                                    mixed = true;
                                    break;
                                }
                            } else {
                                ci_seen = Some(*ci);
                            }
                            let mut tmp: Vec<u8> = Vec::new();
                            encode_utf8(*cp, &mut tmp);
                            byte_len += tmp.len();
                            j += 1;
                        }
                        CNode::Assert(_) => {
                            j += 1;
                        }
                        _ => break,
                    }
                }
                if !mixed && byte_len > best_len {
                    best_len = byte_len;
                    best_i = start;
                }
                i = if j > i { j } else { i + 1 };
                continue;
            }
            i += 1;
        }
        if best_i != usize::MAX {
            let mut cps: Vec<(u32, bool, bool)> = Vec::new();
            let mut end_i = best_i;
            while end_i < v.len() {
                match &v[end_i] {
                    CNode::Lit { cp, unicode, ci } => {
                        cps.push((*cp, *unicode, *ci));
                        end_i += 1;
                    }
                    CNode::Assert(_) => {
                        end_i += 1;
                    }
                    _ => break,
                }
            }
            if let Ok(l) = build_lit(&cps) {
                req_lit = Some(l);
                req_idx = best_i;
            }
        }
    }
    let pref_len = match &pref_lit {
        Some(l) => l.bytes.len(),
        None => 0,
    };
    let req_len = match &req_lit {
        Some(l) => l.bytes.len(),
        None => 0,
    };
    if pref_lit.is_some() && pref_len >= req_len {
        let lit = pref_lit.unwrap();
        let prog = compile_program(root, classes)?;
        return Ok(Plan::Nfa(NfaPlan {
            prog,
            pre: Prefilter::Start { lit },
            line_safe: nfa_line_safe,
        }));
    }
    if req_lit.is_some() {
        let lit = req_lit.unwrap();
        let prog = compile_program(root, classes)?;
        if let CNode::Concat(v) = root {
            let prefix_nodes = &v[0..req_idx];
            let mut zw = true;
            let mut pi = 0usize;
            while pi < prefix_nodes.len() {
                if !zero_width_only(&prefix_nodes[pi]) {
                    zw = false;
                    break;
                }
                pi += 1;
            }
            if zw {
                return Ok(Plan::Nfa(NfaPlan {
                    prog,
                    pre: Prefilter::Start { lit },
                    line_safe: nfa_line_safe,
                }));
            }
            let fwd = compile_prefix_seq(prefix_nodes, classes)?;
            let rev = reverse_prefix(&fwd);
            return Ok(Plan::Nfa(NfaPlan {
                prog,
                pre: Prefilter::Var { lit, rev },
                line_safe: nfa_line_safe,
            }));
        }
    }
    build_general(root, classes, nfa_line_safe)
}

fn build_general(root: &CNode, classes: &[ClassData], line_safe: bool) -> Result<Plan, String> {
    let prog = compile_program(root, classes)?;
    let (bm, can_empty) = compute_first(&prog);
    Ok(Plan::Nfa(NfaPlan {
        prog,
        pre: Prefilter::None { bm, can_empty },
        line_safe,
    }))
}

fn reverse_prefix(fwd: &Program) -> Program {
    let match_idx = fwd_match_index(fwd);
    reverse_program(fwd, fwd.start)
}

fn build_alt(alts: Vec<LitSpec>) -> AltSpec {
    let mut unicode_scan = false;
    let mut i = 0usize;
    while i < alts.len() {
        if alts[i].kind == LIT_UNI_CI {
            unicode_scan = true;
        }
        i += 1;
    }
    let mut bm = [0u64; 4];
    let mut exact_splats: Vec<u8> = Vec::new();
    let mut lower_splats: Vec<u8> = Vec::new();
    let mut alt_masks = [0u64; 256];
    let mut fcps: Vec<u32> = Vec::new();
    let mut fha = false;
    let use_masks = alts.len() <= 64;
    if !unicode_scan {
        i = 0;
        while i < alts.len() {
            let a = &alts[i];
            let fb = a.bytes[0];
            let mut b = 0usize;
            while b < 256 {
                let bb = b as u8;
                let hit = if a.kind == LIT_ASCII_CI {
                    lower_ascii(bb) == a.lower[0]
                } else {
                    bb == fb
                };
                if hit {
                    bm[b >> 6] |= 1u64 << (b & 63);
                    if use_masks {
                        alt_masks[b] |= 1u64 << (i as u32);
                    }
                }
                b += 1;
            }
            if a.kind == LIT_ASCII_CI && a.first_is_letter {
                if !vec_contains_u8(&lower_splats, a.lower[0]) {
                    lower_splats.push(a.lower[0]);
                }
            } else {
                if !vec_contains_u8(&exact_splats, fb) {
                    exact_splats.push(fb);
                }
            }
            i += 1;
        }
    } else {
        i = 0;
        while i < alts.len() {
            let a = &alts[i];
            match a.kind {
                LIT_UNI_CI => {
                    let mut j = 0usize;
                    while j < a.first_cps.len() {
                        fcps.push(a.first_cps[j]);
                        if a.first_cps[j] < 128 {
                            fha = true;
                        }
                        j += 1;
                    }
                }
                LIT_ASCII_CI => {
                    let (cp, _) = decode_utf8(&a.bytes, 0);
                    fcps.push(cp);
                    if cp < 128 {
                        fha = true;
                    }
                    if a.first_is_letter {
                        let other = if cp >= 97 { cp - 32 } else { cp + 32 };
                        fcps.push(other);
                    }
                }
                _ => {
                    let (cp, _) = decode_utf8(&a.bytes, 0);
                    fcps.push(cp);
                    if cp < 128 {
                        fha = true;
                    }
                }
            }
            i += 1;
        }
        fcps.sort_by(|x, y| x.cmp(y));
        let mut uniq: Vec<u32> = Vec::new();
        let mut k = 0usize;
        while k < fcps.len() {
            if k == 0 || fcps[k] != fcps[k - 1] {
                uniq.push(fcps[k]);
            }
            k += 1;
        }
        fcps = uniq;
    }
    let mut rare_exact: Vec<u8> = Vec::new();
    let mut rare_lower: Vec<u8> = Vec::new();
    let mut rare_bm = [0u64; 4];
    let mut rare_masks = [0u64; 256];
    let mut rare_max_k = 0usize;
    let mut alt_k: Vec<usize> = Vec::new();
    if !unicode_scan {
        let mut ai = 0usize;
        while ai < alts.len() {
            let a = &alts[ai];
            let k = if a.kind == LIT_ASCII_CI {
                rarity_index(&a.lower)
            } else {
                rarity_index(&a.bytes)
            };
            alt_k.push(k);
            if k > rare_max_k {
                rare_max_k = k;
            }
            if a.kind == LIT_ASCII_CI {
                let rb = a.lower[k];
                if rb >= b'a' && rb <= b'z' {
                    if !vec_contains_u8(&rare_lower, rb) {
                        rare_lower.push(rb);
                    }
                    let mut b = 0usize;
                    while b < 256 {
                        let bb = b as u8;
                        if lower_ascii(bb) == rb {
                            rare_masks[b] |= 1u64 << (ai as u32);
                            rare_bm[b >> 6] |= 1u64 << (b & 63);
                        }
                        b += 1;
                    }
                } else {
                    if !vec_contains_u8(&rare_exact, rb) {
                        rare_exact.push(rb);
                    }
                    rare_masks[rb as usize] |= 1u64 << (ai as u32);
                    rare_bm[(rb >> 6) as usize] |= 1u64 << ((rb & 63) as u32);
                }
            } else {
                let rb = a.bytes[k];
                if !vec_contains_u8(&rare_exact, rb) {
                    rare_exact.push(rb);
                }
                rare_masks[rb as usize] |= 1u64 << (ai as u32);
                rare_bm[(rb >> 6) as usize] |= 1u64 << ((rb & 63) as u32);
            }
            ai += 1;
        }
    }
    let mut pair_lower: Vec<(u8, u8)> = Vec::new();
    let mut pair_exact: Vec<(u8, u8)> = Vec::new();
    let mut use_pair_scan = !unicode_scan && alts.len() > 0;
    if use_pair_scan {
        let mut ai = 0usize;
        while ai < alts.len() {
            let a = &alts[ai];
            if a.bytes.len() < 2 {
                use_pair_scan = false;
                break;
            }
            if a.kind == LIT_ASCII_CI {
                let b0 = a.bytes[0];
                let b1 = a.bytes[1];
                let l0 = (b0 >= b'a' && b0 <= b'z') || (b0 >= b'A' && b0 <= b'Z');
                let l1 = (b1 >= b'a' && b1 <= b'z') || (b1 >= b'A' && b1 <= b'Z');
                if !l0 || !l1 {
                    use_pair_scan = false;
                    break;
                }
                let pr = (lower_ascii(b0), lower_ascii(b1));
                if !vec_contains_pair(&pair_lower, pr) {
                    pair_lower.push(pr);
                }
            } else {
                let pr = (a.bytes[0], a.bytes[1]);
                if !vec_contains_pair(&pair_exact, pr) {
                    pair_exact.push(pr);
                }
            }
            ai += 1;
        }
    }
    AltSpec {
        alts,
        unicode_scan,
        bm,
        exact_splats,
        lower_splats,
        alt_masks,
        use_masks,
        rare_exact,
        rare_lower,
        rare_bm,
        rare_masks,
        rare_max_k,
        alt_k,
        pair_lower,
        pair_exact,
        use_pair_scan,
        first_cps: fcps,
        first_has_ascii: fha,
    }
}

fn vec_contains_u8(v: &[u8], x: u8) -> bool {
    let mut i = 0usize;
    while i < v.len() {
        if v[i] == x {
            return true;
        }
        i += 1;
    }
    false
}

fn vec_contains_pair(v: &[(u8, u8)], x: (u8, u8)) -> bool {
    let mut i = 0usize;
    while i < v.len() {
        if v[i].0 == x.0 && v[i].1 == x.1 {
            return true;
        }
        i += 1;
    }
    false
}

fn build_single_class_plan(cls: ClassData) -> Option<Plan> {
    if cls.byte_mode {
        let ranges = cls.byte_ranges.clone();
        if !ranges.is_empty() && ranges.len() <= 8 {
            let bm = ranges_to_bitmap(&ranges);
            return Some(Plan::SingleClass(cls, ranges, bm));
        }
        let bm = ranges_to_bitmap(&ranges);
        return Some(Plan::SingleClass(cls, Vec::new(), bm));
    }
    let eff = if cls.neg {
        complement_ranges(&cls.ranges, 0x10FFFF, true)
    } else {
        cls.ranges.clone()
    };
    let fbr = first_byte_ranges(&eff);
    let bm = ranges_to_bitmap(&fbr);
    Some(Plan::SingleClass(cls, fbr, bm))
}

fn build_run_plan(cls: &ClassData, min: usize, max: Option<usize>, greedy: bool) -> Option<RunPlan> {
    if cls.neg && !cls.byte_mode {
        return None;
    }
    if !cls.byte_mode {
        let mut all_ascii = true;
        let mut i = 0usize;
        while i < cls.ranges.len() {
            if cls.ranges[i].1 >= 128 {
                all_ascii = false;
                break;
            }
            i += 1;
        }
        if !all_ascii {
            return None;
        }
    }
    if cls.byte_ranges.is_empty() {
        return None;
    }
    let bm = ranges_to_bitmap(&cls.byte_ranges);
    Some(RunPlan {
        ranges: cls.byte_ranges.clone(),
        bm,
        min,
        max,
        greedy,
    })
}

fn try_chain(root: &CNode, classes: &[ClassData]) -> Result<Option<Plan>, String> {
    let mut segs: Vec<Seg> = Vec::new();
    match root {
        CNode::Concat(v) => {
            let mut i = 0usize;
            while i < v.len() {
                match chain_seg(&v[i], classes) {
                    Some(s) => segs.push(s),
                    None => return Ok(None),
                }
                i += 1;
            }
        }
        _ => match chain_seg(root, classes) {
            Some(s) => segs.push(s),
            None => return Ok(None),
        },
    }
    if segs.is_empty() {
        return Ok(None);
    }
    let mut i = 0usize;
    while i < segs.len() {
        if !segs[i].greedy {
            return Ok(None);
        }
        if segs[i].min == 0 {
            return Ok(None);
        }
        if segs[i].unicode && segs[i].class.neg {
            return Ok(None);
        }
        if !segs[i].unicode && segs[i].class.neg {
            return Ok(None);
        }
        i += 1;
    }
    i = 0;
    while i + 1 < segs.len() {
        if !classes_disjoint(&segs[i].class, &segs[i + 1].class) {
            return Ok(None);
        }
        i += 1;
    }
    let seg0 = &segs[0];
    let mut first_has_pre = false;
    let mut first_byte_ranges: Vec<(u8, u8)> = Vec::new();
    if !seg0.class.neg {
        if !seg0.unicode {
            if !seg0.class.byte_ranges.is_empty() {
                first_has_pre = true;
                first_byte_ranges = seg0.class.byte_ranges.clone();
            }
        } else {
            let mut all_ascii = true;
            let mut i0 = 0usize;
            while i0 < seg0.class.ranges.len() {
                if seg0.class.ranges[i0].1 >= 128 {
                    all_ascii = false;
                    break;
                }
                i0 += 1;
            }
            if all_ascii && !seg0.class.byte_ranges.is_empty() {
                first_has_pre = true;
                first_byte_ranges = seg0.class.byte_ranges.clone();
            }
        }
    }
    Ok(Some(Plan::Chain(ChainPlan { segs, first_has_pre, first_byte_ranges })))
}

fn chain_seg(n: &CNode, classes: &[ClassData]) -> Option<Seg> {
    match n {
        CNode::Class(id) => {
            let cls = classes[*id].clone();
            let byte_mode = cls.byte_mode;
            Some(Seg { class: cls, unicode: !byte_mode, min: 1, max: Some(1), greedy: true })
        }
        CNode::Repeat { inner, min, max, greedy } => {
            if *min == 0 {
                return None;
            }
            match &**inner {
                CNode::Class(id) => {
                    let cls = classes[*id].clone();
                    let byte_mode = cls.byte_mode;
                    Some(Seg {
                        class: cls,
                        unicode: !byte_mode,
                        min: *min as usize,
                        max: max.map(|x| x as usize),
                        greedy: *greedy,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}
