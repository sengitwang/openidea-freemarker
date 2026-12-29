#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;


pub(crate) struct TokenBuilder<'a> {
    pub(crate) text: &'a str,
    out: Vec<Token>,
    limit: usize,
}

impl<'a> TokenBuilder<'a> {
    fn new(text: &'a str, limit: usize) -> Self {
        TokenBuilder { text, out: Vec::new(), limit }
    }

    fn full(&self) -> bool {
        self.out.len() >= self.limit
    }

    fn push(&mut self, range: Range<usize>, kind: Highlight) {
        if self.full() {
            return;
        }
        if range.start < range.end && range.end <= self.text.len() {
            self.out.push(Token { range, kind });
        }
    }
}

/// Find the closing delimiter (`>` for tags, `}` for interpolations, `)` for
/// calls) starting at `start`, skipping quoted strings (with `\` escapes) and
/// anything nested inside `()` / `[]` / `{}`. Returns `None` when the document
/// ends first. A closing delimiter at bracket depth 0 always terminates, so
/// `${ {"k": 1} }` stops at the outer `}` while `${f(")")}` ignores the quoted
/// parenthesis.
pub(crate) fn find_close(text: &str, start: usize, closer: u8) -> Option<usize> {
    let b = text.as_bytes();
    let mut i = start;
    let mut quote = 0u8;
    let mut depth = 0i32;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i = (i + 2).min(b.len());
                continue;
            }
            if c == quote {
                quote = 0;
                i += 1;
                continue;
            }
            if c != b'\n' && c != b'\r' {
                i += 1;
                continue;
            }
            // FreeMarker string literals cannot span lines: an unterminated
            // literal recovers at the end of its line instead of swallowing
            // the rest of the document.
            quote = 0;
        }
        if c == closer && depth <= 0 {
            return Some(i);
        }
        match c {
            b'"' | b'\'' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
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
        let open_len = if text[i..].starts_with("</#") {
            3
        } else if text[i..].starts_with("<#") {
            2
        } else {
            0
        };
        if open_len == 0 {
            i += 1;
            continue;
        }
        let body_start = i + open_len;
        let body_end = find_close(text, body_start, b'>').unwrap_or(b.len());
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

/// Lex a whole document into flat highlight tokens (capped at `MAX_SYNTAX_TOKENS`).
pub(crate) fn lex(text: &str) -> Vec<Token> {
    lex_limited(text, MAX_SYNTAX_TOKENS)
}

/// Lex at most `limit` tokens, stopping as soon as the budget is spent so
/// semantic tokens / highlighting never allocate far more than they keep.
pub(crate) fn lex_limited(text: &str, limit: usize) -> Vec<Token> {
    let b = text.as_bytes();
    let mut out = TokenBuilder::new(text, limit);
    let mut i = 0;
    while i < b.len() && !out.full() {
        // Markers are ASCII bytes, so slicing `text[i..]` is only done at a
        // char boundary; arbitrary bytes (multi-byte UTF-8) just advance.
        let c = b[i];
        // `<@macro ...>` and `</@macro>` calls: the macro name (and an
        // optional namespace prefix) is highlighted like a function call.
        if c == b'<' && (text[i..].starts_with("<@") || text[i..].starts_with("</@")) {
            let closing = text[i..].starts_with("</@");
            let open_len = if closing { 3 } else { 2 };
            let body_start = i + open_len;
            let body_end = find_close(text, body_start, b'>').unwrap_or(b.len());
            out.push(i..body_start, Highlight::Tag);
            lex_call(text, body_start, body_end, &mut out, closing);
            if body_end < b.len() {
                out.push(body_end..(body_end + 1).min(b.len()), Highlight::Tag);
            }
            i = (body_end + 1).min(b.len());
            continue;
        }
        let (open_len, closer, directive) = if c == b'<' {
            if text[i..].starts_with("<#--") {
                let end = text[i + 4..].find("-->").map(|p| i + 4 + p + 3).unwrap_or(b.len());
                out.push(i..end, Highlight::Comment);
                i = end;
                continue;
            }
            if text[i..].starts_with("</#") {
                (3, b'>', true)
            } else if text[i..].starts_with("<#") {
                (2, b'>', true)
            } else {
                (0, 0u8, false)
            }
        } else if c == b'$' && text[i..].starts_with("${") {
            (2, b'}', false)
        } else if c == b'#' && text[i..].starts_with("#{") {
            (2, b'}', false)
        } else {
            (0, 0u8, false)
        };
        if open_len == 0 {
            i += 1;
            continue;
        }
        let body_start = i + open_len;
        let body_end = find_close(text, body_start, closer).unwrap_or(b.len());
        out.push(i..body_start, Highlight::Tag);
        lex_expr(text, body_start, body_end, &mut out, directive);
        if body_end < b.len() {
            out.push(body_end..(body_end + 1).min(b.len()), Highlight::Tag);
        }
        i = (body_end + 1).min(b.len());
    }
    out.out
}

/// Highlight a macro call tag body: `name` / `ns.name` as function calls and,
/// for opening tags, the arguments (named attribute names become keywords).
fn lex_call(text: &str, start: usize, end: usize, out: &mut TokenBuilder, closing: bool) {
    let b = text.as_bytes();
    let mut i = start;
    while i < end && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let name_start = i;
    while i < end && is_ident(b[i]) {
        i += 1;
    }
    if i > name_start {
        out.push(name_start..i, Highlight::FunctionCall);
        if !closing && i < end && b[i] == b'.' {
            out.push(i..i + 1, Highlight::Punctuation);
            i += 1;
            let member_start = i;
            while i < end && is_ident(b[i]) {
                i += 1;
            }
            if i > member_start {
                out.push(member_start..i, Highlight::FunctionCall);
            }
        }
    }
    if !closing && i < end {
        lex_expr_mode(text, i, end, out, false, true);
    }
}

pub(crate) fn lex_expr(text: &str, start: usize, end: usize, out: &mut TokenBuilder, directive: bool) {
    lex_expr_mode(text, start, end, out, directive, false);
}

/// Shared expression lexer. With `directive` the first word is the directive
/// keyword; with `named_args` an identifier starting a top-level argument
/// (`w=1`) is highlighted as a keyword.
fn lex_expr_mode(
    text: &str,
    start: usize,
    end: usize,
    out: &mut TokenBuilder,
    directive: bool,
    named_args: bool,
) {
    let b = text.as_bytes();
    let end = end.min(b.len());
    let mut i = start;
    let mut first_word = true;
    let mut depth = 0i32;
    while i < end && !out.full() {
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
            while i < end && b[i].is_ascii_digit() {
                i += 1;
            }
            // At most one fractional part (`1.5`); `1..2` leaves the dots as
            // punctuation and `1.2.3` is a number followed by `.` and another.
            if i + 1 < end && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                i += 1;
                while i < end && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            // Scientific notation (`1e-3`, `2E+5`).
            if i < end && (b[i] == b'e' || b[i] == b'E') {
                let mut k = i + 1;
                if k < end && (b[k] == b'+' || b[k] == b'-') {
                    k += 1;
                }
                if k < end && b[k].is_ascii_digit() {
                    while k < end && b[k].is_ascii_digit() {
                        k += 1;
                    }
                    i = k;
                }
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
            // Named macro-call arguments (`w=1`, `h=2`) at top level. A single
            // `=` at bracket depth 0 is an assignment to the formal parameter;
            // `==`, `!=`, `<=`, `>=` are comparisons.
            let named_attr = named_args && depth == 0 && {
                let mut j = i;
                while j < end && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                b.get(j) == Some(&b'=')
                    && b.get(j + 1) != Some(&b'=')
                    && !matches!(b.get(j.wrapping_sub(1)), Some(b'!') | Some(b'<') | Some(b'>'))
            };
            let kind = if (directive && first_word) || named_attr {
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
            // Chained built-ins (`?trim?upper_case`) are separate calls, so
            // hover / semantic tokens / signatures apply to each `?name`.
            while i < end && is_ident(b[i]) {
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
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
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
            // The name ends at whitespace, the parameter list of a macro
            // (`card(a, b)`) or an assignment operator (`x=1`).
            let token_len = name_part
                .find(|c: char| c.is_whitespace() || c == '(' || c == '=')
                .unwrap_or(name_part.len());
            if token_len == 0 {
                return None;
            }
            let name_range = (arg.start + lead)..(arg.start + lead + token_len);
            let parent = open.iter().rev().find_map(|(_, _, s)| *s);
            let is_callable = matches!(tag.name.as_str(), "macro" | "function");
            let sym_name = text[name_range.clone()].to_owned();
            symbols.push(Symbol {
                name: sym_name,
                detail: None,
                kind,
                range: tag.range.clone(),
                name_range,
                parent,
            });
            let sym_idx = symbols.len() - 1;
            // Macro/function parameters become child symbols in the structure
            // view (0.12.0, option 12).
            if is_callable {
                for (pname, prange) in param_ranges(text, tag) {
                    if symbols.len() >= 4000 {
                        break;
                    }
                    symbols.push(Symbol {
                        name: pname,
                        detail: Some(match tag.name.as_str() {
                            "function" => "function parameter".into(),
                            _ => "macro parameter".into(),
                        }),
                        kind: SymbolKind::Variable,
                        range: prange.clone(),
                        name_range: prange,
                        parent: Some(sym_idx),
                    });
                }
            }
            Some(sym_idx)
        });
        if !tag.closing && !tag.name.starts_with("end") {
            open.push((tag.name.clone(), tag.range.start, symbol));
        }
    }

    // Switch branches: each `<#case>` / `<#default>` starts a fold that ends at
    // the next branch or at `</#switch>` (option 12).
    let mut switch_stack: Vec<u32> = Vec::new();
    for tag in tags {
        let line = line_at(tag.range.start);
        if tag.name == "switch" {
            if tag.closing {
                if let Some(branch_start) = switch_stack.pop() {
                    if line > branch_start {
                        folds.push(Fold { start_line: branch_start, end_line: line, kind: FoldKind::Region });
                    }
                }
            } else {
                switch_stack.push(line);
            }
        } else if matches!(tag.name.as_str(), "case" | "default") && !tag.closing {
            if let Some(branch_start) = switch_stack.last_mut() {
                if line > *branch_start {
                    folds.push(Fold { start_line: *branch_start, end_line: line, kind: FoldKind::Region });
                }
                *branch_start = line;
            }
        }
    }

    for range in comments {
        let (start_line, end_line) = (line_at(range.start), line_at(range.end));
        if end_line > start_line {
            folds.push(Fold { start_line, end_line, kind: FoldKind::Comment });
        }
    }
    folds.sort_by_key(|f| (f.start_line, f.end_line));
    folds.dedup_by_key(|f| (f.start_line, f.end_line));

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

