#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;


pub(crate) struct TokenBuilder<'a> {
    pub(crate) text: &'a str,
    out: Vec<Token>,
}

impl<'a> TokenBuilder<'a> {
    fn push(&mut self, range: Range<usize>, kind: Highlight) {
        if range.start < range.end && range.end <= self.text.len() {
            self.out.push(Token { range, kind });
        }
    }
}

/// A parsed FreeMarker tag, used for structure view and folding.
#[derive(Clone)]
pub(crate) struct Tag {
    pub(crate) name: String,
    pub(crate) range: Range<usize>,
    pub(crate) name_range: Range<usize>,
    pub(crate) argument: Option<Range<usize>>,
    pub(crate) closing: bool,
}

/// Scan directive tags and comments, returning tags and comment ranges.
pub(crate) fn scan_tags(text: &str) -> (Vec<Tag>, Vec<Range<usize>>) {
    let b = text.as_bytes();
    let mut tags = Vec::new();
    let mut comments = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // Only ASCII marker bytes can begin a tag/comment; never slice at a
        // byte inside a multi-byte UTF-8 character (would panic).
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if text[i..].starts_with("<#--") {
            let s = i;
            let end = text[i + 4..].find("-->").map(|p| i + 4 + p + 3).unwrap_or(b.len());
            comments.push(s..end);
            i = end;
            continue;
        }
        let (open_len, closer) = if text[i..].starts_with("</#") {
            (3, ">")
        } else if text[i..].starts_with("<#") {
            (2, ">")
        } else {
            (0, "")
        };
        if open_len == 0 {
            i += 1;
            continue;
        }
        let body_start = i + open_len;
        let body_end = text[body_start..].find(closer).map(|p| body_start + p).unwrap_or(b.len());
        let mut j = body_start;
        while j < body_end && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let name_start = j;
        while j < body_end && is_ident(b[j]) {
            j += 1;
        }
        if j > name_start {
            let raw_name = text[name_start..j].to_string();
            // FreeMarker closes with `</#name>`; some templates also use
            // `<#endname>`. Normalise both to the bare tag name.
            let (name, closing) = if open_len == 3 {
                (raw_name, true)
            } else if let Some(stripped) = raw_name.strip_prefix("end") {
                (stripped.to_string(), true)
            } else {
                (raw_name, false)
            };
            let mut k = j;
            while k < body_end && b[k].is_ascii_whitespace() {
                k += 1;
            }
            let argument = if k < body_end {
                Some(k..body_end)
            } else {
                None
            };
            tags.push(Tag {
                name,
                range: i..(body_end + 1).min(b.len()),
                name_range: name_start..j,
                argument,
                closing,
            });
        }
        i = (body_end + 1).min(b.len());
    }
    (tags, comments)
}

/// Lex a whole document into flat highlight tokens.
pub(crate) fn lex(text: &str) -> Vec<Token> {
    let b = text.as_bytes();
    let mut out = TokenBuilder { text, out: Vec::new() };
    let mut i = 0;
    while i < b.len() {
        // Markers are ASCII bytes, so slicing `text[i..]` is only done at a
        // char boundary; arbitrary bytes (multi-byte UTF-8) just advance.
        let c = b[i];
        let (open_len, closer, directive) = if c == b'<' {
            if text[i..].starts_with("<#--") {
                let end = text[i + 4..].find("-->").map(|p| i + 4 + p + 3).unwrap_or(b.len());
                out.push(i..end, Highlight::Comment);
                i = end;
                continue;
            }
            if text[i..].starts_with("</#") {
                (3, ">", true)
            } else if text[i..].starts_with("<#") {
                (2, ">", true)
            } else {
                (0, "", false)
            }
        } else if c == b'$' && text[i..].starts_with("${") {
            (2, "}", false)
        } else if c == b'#' && text[i..].starts_with("#{") {
            (2, "}", false)
        } else {
            (0, "", false)
        };
        if open_len == 0 {
            i += 1;
            continue;
        }
        let body_start = i + open_len;
        let body_end = text[body_start..].find(closer).map(|p| body_start + p).unwrap_or(b.len());
        out.push(i..body_start, Highlight::Tag);
        lex_expr(text, body_start, body_end, &mut out, directive);
        if body_end < b.len() {
            out.push(body_end..(body_end + closer.len()).min(b.len()), Highlight::Tag);
        }
        i = (body_end + closer.len()).min(b.len());
    }
    out.out
}

pub(crate) fn lex_expr(text: &str, start: usize, end: usize, out: &mut TokenBuilder, directive: bool) {
    let b = text.as_bytes();
    let mut i = start;
    let mut first_word = true;
    while i < end {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' {
            let quote = c;
            let s = i;
            i += 1;
            while i < end {
                if b[i] == b'\\' {
                    i = (i + 2).min(end);
                    continue;
                }
                if b[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(s..i.min(end), Highlight::String);
            first_word = false;
            continue;
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < end && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            out.push(s..i, Highlight::Number);
            first_word = false;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < end && is_ident(b[i]) {
                i += 1;
            }
            let word = &text[s..i];
            let kind = if directive && first_word {
                Highlight::Keyword
            } else if DIRECTIVES.contains(&word) || KEYWORDS.contains(&word) {
                Highlight::Keyword
            } else {
                Highlight::Variable
            };
            out.push(s..i, kind);
            first_word = false;
            continue;
        }
        if c == b'?' {
            let s = i;
            i += 1;
            while i < end && (is_ident(b[i]) || b[i] == b'?') {
                i += 1;
            }
            if i > s + 1 {
                out.push(s..i, Highlight::FunctionCall);
            } else {
                out.push(s..i, Highlight::Operator);
            }
            first_word = false;
            continue;
        }
        if b"()[]{}.,;:".contains(&c) {
            out.push(i..i + 1, Highlight::Punctuation);
            i += 1;
            continue;
        }
        if b"=!<>+-*/%|&".contains(&c) {
            let s = i;
            i += 1;
            while i < end && b"=!<>+-*/%|&".contains(&b[i]) {
                i += 1;
            }
            out.push(s..i, Highlight::Operator);
            first_word = false;
            continue;
        }
        i += 1;
    }
}

pub(crate) fn structure(text: &str) -> (Vec<Symbol>, Vec<Fold>) {
    let text = clipped(text);
    let (tags, comments) = &*cached_tags(text);
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_at = |at: usize| (line_starts.partition_point(|start| *start <= at) - 1) as u32;

    let mut symbols: Vec<Symbol> = Vec::new();
    let mut folds: Vec<Fold> = Vec::new();
    let mut open: Vec<(String, usize, Option<usize>)> = Vec::new();

    for tag in tags {
        if tag.closing {
            if let Some(at) = open.iter().rposition(|(n, _, _)| *n == tag.name) {
                let (_, start, symbol) = open[at];
                open.truncate(at);
                let (start_line, end_line) = (line_at(start), line_at(tag.range.start));
                if end_line > start_line {
                    folds.push(Fold { start_line, end_line, kind: FoldKind::Region });
                }
                if let Some(symbol) = symbol {
                    symbols[symbol].range.end = tag.range.end;
                }
            }
            continue;
        }

        let kind = match tag.name.as_str() {
            "macro" | "function" => Some(SymbolKind::Function),
            "assign" | "global" | "local" => Some(SymbolKind::Field),
            "include" | "import" | "namespace" => Some(SymbolKind::Module),
            _ => None,
        };
        let symbol = kind.zip(tag.argument.clone()).and_then(|(kind, arg)| {
            let raw = &text[arg.clone()];
            let lead = raw.len() - raw.trim_start().len();
            let name_part = raw.trim_start();
            let token_len = name_part.find(char::is_whitespace).unwrap_or(name_part.len());
            if token_len == 0 {
                return None;
            }
            let name_range = (arg.start + lead)..(arg.start + lead + token_len);
            let parent = open.iter().rev().find_map(|(_, _, s)| *s);
            symbols.push(Symbol {
                name: text[name_range.clone()].to_owned(),
                detail: None,
                kind,
                range: tag.range.clone(),
                name_range,
                parent,
            });
            Some(symbols.len() - 1)
        });
        if !tag.closing && !tag.name.starts_with("end") {
            open.push((tag.name.clone(), tag.range.start, symbol));
        }
    }

    for range in comments {
        let (start_line, end_line) = (line_at(range.start), line_at(range.end));
        if end_line > start_line {
            folds.push(Fold { start_line, end_line, kind: FoldKind::Comment });
        }
    }

    (symbols, folds)
}

impl SyntaxProvider for FreeMarker {
    fn highlights(&mut self, _language: &str, text: &str) -> Vec<Token> {
        let mut tokens = lex(clipped(text));
        tokens.truncate(MAX_SYNTAX_TOKENS);
        tokens
    }

    fn outline(&mut self, _language: &str, text: &str) -> Vec<Symbol> {
        cached_structure(text).0.clone()
    }

    fn folding(&mut self, _language: &str, text: &str) -> Vec<Fold> {
        cached_structure(text).1.clone()
    }
}

