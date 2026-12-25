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

