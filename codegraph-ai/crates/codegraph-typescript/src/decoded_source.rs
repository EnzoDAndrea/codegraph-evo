// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! semantic decoding with an original UTF8 boundary map.
use crate::evidence::SourceRange;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub(crate) struct DecodedSource {
    pub text: String,
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl DecodedSource {
    fn new(offset: usize) -> Self {
        Self { text: String::new(), starts: vec![offset], ends: vec![offset] }
    }

    fn append(&mut self, text: &str, start: usize, end: usize, identity: bool) {
        *self.starts.last_mut().unwrap() = start;
        self.text.push_str(text);
        if text.is_empty() { *self.starts.last_mut().unwrap() = end; }
        for byte in 1..=text.len() {
            self.starts.push(if identity { start + byte } else if byte == text.len() { end } else { start });
            self.ends.push(if identity { start + byte } else { end });
        }
    }

    pub fn start(&self, byte: usize) -> usize { self.starts[byte] }

    pub fn range(&self, original: &str, range: &SourceRange) -> SourceRange {
        SourceRange::from_offsets(original, self.starts[range.start], self.ends[range.end])
    }

    pub fn html_attribute(original: &str, start: usize, end: usize) -> Self {
        static NAMES: OnceLock<BTreeMap<String, String>> = OnceLock::new();
        let names = NAMES.get_or_init(|| serde_json::from_str(include_str!("../grammar/html/entities.json")).unwrap());
        let mut result = Self::new(start);
        let mut at = start;
        while at < end {
            let bytes = original.as_bytes();
            if bytes[at] == b'&' {
                if let Some((last, value)) = character_reference(original, at, end, names) {
                    result.append(&value, at, last, false);
                    at = last;
                    continue;
                }
            }
            let ch = original[at..end].chars().next().unwrap();
            let mut last = at + ch.len_utf8();
            if ch == '\r' {
                if last < end && bytes[last] == b'\n' { last += 1; }
                result.append("\n", at, last, false);
            } else if ch == '\0' {
                result.append("\u{fffd}", at, last, false);
            } else {
                result.append(&original[at..last], at, last, true);
            }
            at = last;
        }
        result
    }
}

fn character_reference(source: &str, at: usize, end: usize, names: &BTreeMap<String, String>) -> Option<(usize, String)> {
    let raw = source.as_bytes();
    if at + 1 < end && raw[at + 1] == b'#' {
        let mut last = at + 2;
        let radix = if last < end && matches!(raw[last], b'x' | b'X') { last += 1; 16 } else { 10 };
        let first = last;
        let mut value = 0u32;
        while last < end {
            let Some(digit) = (raw[last] as char).to_digit(radix) else { break };
            value = value.saturating_mul(radix).saturating_add(digit);
            last += 1;
        }
        if last == first { return None; }
        if last < end && raw[last] == b';' { last += 1; }
        const C1: [u32; 32] = [0x20ac,0x81,0x201a,0x192,0x201e,0x2026,0x2020,0x2021,0x2c6,0x2030,0x160,0x2039,0x152,0x8d,0x17d,0x8f,0x90,0x2018,0x2019,0x201c,0x201d,0x2022,0x2013,0x2014,0x2dc,0x2122,0x161,0x203a,0x153,0x9d,0x17e,0x178];
        if (0x80..=0x9f).contains(&value) { value = C1[(value - 0x80) as usize]; }
        let ch = if value == 0 { '\u{fffd}' } else { char::from_u32(value).unwrap_or('\u{fffd}') };
        return Some((last, ch.to_string()));
    }
    let mut last = at + 1;
    while last < end && last - at <= 33 && raw[last].is_ascii_alphanumeric() { last += 1; }
    if last < end && raw[last] == b';' { last += 1; }
    for stop in (at + 2..=last).rev() {
        if let Some(value) = names.get(&source[at..stop]) {
            if raw[stop - 1] != b';' && stop < end && (raw[stop].is_ascii_alphanumeric() || raw[stop] == b'=') { return None; }
            return Some((stop, value.clone()));
        }
    }
    None
}
