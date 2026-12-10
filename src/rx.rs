//! Small helpers so the rule compiler can use JavaScript-style regexes inline.
//! Patterns are compiled once and cached for the life of the process.

use fancy_regex::Regex;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

fn cache() -> &'static RwLock<HashMap<&'static str, &'static Regex>> {
    static CACHE: OnceLock<RwLock<HashMap<&'static str, &'static Regex>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Returns the compiled regex for a static pattern. Panics on an invalid pattern (a programming error).
pub fn rx(pattern: &'static str) -> &'static Regex {
    if let Some(r) = cache().read().unwrap().get(pattern) {
        return r;
    }
    let compiled: &'static Regex = Box::leak(Box::new(
        Regex::new(pattern).unwrap_or_else(|e| panic!("bad regex {pattern}: {e}")),
    ));
    cache().write().unwrap().insert(pattern, compiled);
    compiled
}

/// `re.test(s)`
pub fn test(pattern: &'static str, s: &str) -> bool {
    rx(pattern).is_match(s).unwrap_or(false)
}

/// `re.exec(s)`: capture groups, index 0 is the whole match; `None` for groups that did not take part.
pub fn exec(pattern: &'static str, s: &str) -> Option<Vec<Option<String>>> {
    let caps = rx(pattern).captures(s).ok()??;
    Some((0..caps.len()).map(|i| caps.get(i).map(|m| m.as_str().to_string())).collect())
}

/// Length in bytes of a match anchored at the start of `s` (pattern should start with `^`).
pub fn match_len(pattern: &'static str, s: &str) -> Option<usize> {
    let m = rx(pattern).find(s).ok()??;
    if m.start() == 0 {
        Some(m.end())
    } else {
        None
    }
}

/// `s.replace(re, with)` for a non-global regex: replaces the first match only, no `$` expansion.
pub fn replace1(pattern: &'static str, s: &str, with: &str) -> String {
    match rx(pattern).find(s) {
        Ok(Some(m)) => {
            let mut out = String::with_capacity(s.len());
            out.push_str(&s[..m.start()]);
            out.push_str(with);
            out.push_str(&s[m.end()..]);
            out
        }
        _ => s.to_string(),
    }
}

/// `s.split(re)`
pub fn split(pattern: &'static str, s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in rx(pattern).find_iter(s).flatten() {
        if m.end() == m.start() {
            continue;
        }
        out.push(s[last..m.start()].to_string());
        last = m.end();
    }
    out.push(s[last..].to_string());
    out
}

/// JavaScript `cleanText`: collapse whitespace runs to one space and trim.
pub fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Previous character before byte index `i`.
pub fn prev_char(s: &str, i: usize) -> Option<char> {
    s[..i].chars().next_back()
}
