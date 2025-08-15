use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};

#[derive(Debug, Clone)]
pub struct Pattern {
    // Compiled regex that represents the whole pattern (literal text + {{regex}} chunks)
    pub re: Regex,
}

impl Pattern {
    pub fn find_from(&self, haystack: &str, start: usize) -> Option<(usize, usize)> {
        self.re.find_at(haystack, start).map(|m| (m.start(), m.end()))
    }
}

/// Convert a FileCheck-like pattern into a single regex:
/// - literal text is escaped
/// - `{{ ... }}` sections are injected as raw regex
/// - NO variable captures, numeric constraints, or -NEXT/N-DAG in MVP
pub fn compile_filecheck_like(src: &str) -> Result<(Pattern, String)> {
    let mut out = String::new();
    let mut i = 0;
    let bytes = src.as_bytes();

    while i < bytes.len() {
        if i + 3 <= bytes.len() && &bytes[i..i + 2] == b"{{" {
            // find closing }}
            if let Some(end) = memchr::memmem::find(&bytes[i + 2..], b"}}") {
                let inner = &src[i + 2..i + 2 + end];
                out.push_str(inner); // raw regex chunk
                i += 2 + end + 2; // skip }}
                continue;
            }
        }
        // literal char; escape it
        let ch = bytes[i] as char;
        out.push_str(&regex::escape(&ch.to_string()));
        i += 1;
    }

    // By default, we match anywhere (like FileCheck), so just compile.
    let re = RegexBuilder::new(&out)
        .multi_line(true)
        .dot_matches_new_line(true)
        .build()
        .with_context(|| format!("building regex from pattern: `{}`", src))?;

    Ok((Pattern { re }, src.to_string()))
}

pub fn find(haystack: &str, start: usize, pat: &Pattern) -> Option<(usize, usize)> {
    pat.find_from(haystack, start)
}

pub fn find_in_window(haystack: &str, ws: usize, we: usize, pat: &Pattern) -> Option<(usize, usize)> {
    let window = &haystack[ws.min(haystack.len())..we.min(haystack.len())];
    pat.re.find(window).map(|m| (ws + m.start(), ws + m.end()))
}

// tiny internal helper (no extra dep if you prefer): we used memchr::memmem for speed.
// If you don't want the extra dep, you can replace with a simple scan.
mod memchr {
    pub mod memmem {
        pub fn find(h: &[u8], needle: &[u8]) -> Option<usize> {
            if needle.is_empty() { return Some(0); }
            h.windows(needle.len()).position(|w| w == needle)
        }
    }
}
