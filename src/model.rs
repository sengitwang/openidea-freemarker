#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;


/// FreeMarker identifiers are ASCII letters, digits and `_`; `-` is the minus
/// operator, so `a-b` must lex as three tokens rather than one identifier.
pub(crate) fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Template file extensions handled by this plugin (single source for event
/// filtering and cross-file globs).
pub(crate) const TEMPLATE_EXTENSIONS: &[&str] = &[
    "ftl", "ftlh", "ftlx", "ftl.html", "ftl.htm", "ftl.xml", "ftl.txt", "ftl.js", "ftl.css",
    "ftl.json", "ftl.ftl",
];

/// Whether `path` is a FreeMarker template according to `TEMPLATE_EXTENSIONS`.
/// Also accepts any `.ftl.<ext>` common-template suffix (0.12.0, option 33).
pub(crate) fn is_freemarker_path(path: &str) -> bool {
    let b = path.as_bytes();
    TEMPLATE_EXTENSIONS.iter().any(|ext| {
        let suffix_len = ext.len() + 1;
        b.len() > suffix_len
            && b[b.len() - suffix_len] == b'.'
            && b[b.len() - ext.len()..].eq_ignore_ascii_case(ext.as_bytes())
    })
}

/// A UTF-8 prefix of `text` no longer than `MAX_SYNTAX_BYTES`. Oversized
/// templates are processed from the start instead of losing all highlighting,
/// structure and navigation at once.
pub(crate) fn clipped(text: &str) -> &str {
    if text.len() <= MAX_SYNTAX_BYTES {
        return text;
    }
    let mut end = MAX_SYNTAX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

