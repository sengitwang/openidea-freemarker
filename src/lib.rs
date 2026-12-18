//! FreeMarker template support for OpenIDEA.
//!
//! File detection, block comments and indentation come from
//! `languages/freemarker.toml`. This component exports a hand-written lexer as
//! the `syntax-provider` (flat highlight tokens, structure symbols and folds),
//! a completion/definition provider, hover documentation for directives and
//! built-ins, and document-highlights for same-document occurrences. None of
//! these need a language server. Offsets are UTF-8 byte offsets, as required
//! by the plugin API.

use std::ops::Range;

use openidea_plugin::diagnostics::DiagnosticsProvider;
use openidea_plugin::hover::{Hover, HoverProvider};
use openidea_plugin::inlay_hints::{InlayHint, InlayHints, InlayKind};
use openidea_plugin::language_features::{DocumentLink, FormatOptions, Highlight as DocHighlight, Injection, Injections, LanguageFeatures, Parameter, ParameterLabel, Signature, SignatureHelp};
use openidea_plugin::providers::{CodeAction, CompletionItem, CompletionKind, Document, Providers};
use openidea_plugin::semantic_tokens::{SemanticToken, SemanticTokens, TokenKind};
use openidea_plugin::syntax::{Fold, FoldKind, Highlight, Symbol, SymbolKind, SyntaxProvider, Token};
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Diagnostic, Error, Invocation, Location, Plugin, Position, Project, Range as EditorRange, Severity, TextEdit};

const MAX_SYNTAX_BYTES: usize = 256 << 10;
const MAX_SYNTAX_TOKENS: usize = 16_384;

/// FreeMarker directives (keywords after `<#` / `</#`).
const DIRECTIVES: &[&str] = &[
    "if", "else", "elseif", "list", "macro", "function", "assign", "global", "local", "include",
    "import", "namespace", "nested", "return", "break", "continue", "compress", "attempt",
    "recover", "switch", "case", "default", "setting", "outputFormat", "ftl", "stop", "flush",
    "endif", "endlist", "endmacro", "endfunction", "endcompress", "endattempt", "endswitch",
];

/// Built-ins used after `?`.
const BUILTINS: &[&str] = &[
    "size", "length", "upper_case", "lower_case", "capitalize", "trim", "default", "exists",
    "has_content", "is_string", "is_number", "is_date", "is_boolean", "is_sequence",
    "is_hash", "is_method", "is_macro", "is_node", "is_null", "date", "datetime", "time",
    "string", "number", "boolean", "c", "html", "xml", "url", "json_string", "keys", "values",
    "first", "last", "join", "sort", "reverse", "seq_contains", "seq_index_of", "chunk",
    "round", "floor", "ceil", "abs", "int", "index_of", "substring", "split", "replace",
    "matches", "starts_with", "ends_with", "contains", "word_wrap", "eval", "interpret", "new",
];

const KEYWORDS: &[&str] = &["true", "false", "null", "in", "as", "and", "or", "not", "gt", "lt", "gte", "lte", "eq", "ne"];

const SNIPPETS: &[(&str, &str)] = &[
    ("if", "<#if ${1:condition}>\n    $0\n</#if>"),
    ("else", "<#if ${1:condition}>\n    $0\n<#else>\n    \n</#if>"),
    ("list", "<#list ${1:items} as ${2:item}>\n    $0\n</#list>"),
    ("macro", "<#macro ${1:name}${2:(args)}>\n    $0\n</#macro>"),
    ("function", "<#function ${1:name}${2:(args)}>\n    $0\n<#return ${3:value}>\n</#function>"),
    ("assign", "<#assign ${1:name} = ${2:value}>"),
    ("include", "<#include \"${1:template.ftl}\">"),
    ("import", "<#import \"${1:lib.ftl}\" as ${2:ns}>"),
    ("comment", "<#-- $0 -->"),
    ("interp", "${${1:expression}}"),
    ("compress", "<#compress>\n    $0\n</#compress>"),
    ("attempt", "<#attempt>\n    $0\n<#recover>\n    \n</#attempt>"),
    ("escape", "<#escape x as x?html>\n    $0\n</#escape>"),
    ("items", "<#items as ${1:item}>\n    $0\n</#items>"),
    ("sep", "<#sep>${1:separator}</#sep>"),
    ("nested", "<#nested>"),
    ("global", "<#global ${1:name} = ${2:value}>"),
    ("local", "<#local ${1:name} = ${2:value}>"),
];

#[derive(Default)]
pub struct FreeMarker;

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

struct TokenBuilder<'a> {
    text: &'a str,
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
struct Tag {
    name: String,
    range: Range<usize>,
    name_range: Range<usize>,
    argument: Option<Range<usize>>,
    closing: bool,
}

/// Scan directive tags and comments, returning tags and comment ranges.
fn scan_tags(text: &str) -> (Vec<Tag>, Vec<Range<usize>>) {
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
fn lex(text: &str) -> Vec<Token> {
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

fn lex_expr(text: &str, start: usize, end: usize, out: &mut TokenBuilder, directive: bool) {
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

fn structure(text: &str) -> (Vec<Symbol>, Vec<Fold>) {
    if text.len() > MAX_SYNTAX_BYTES {
        return (Vec::new(), Vec::new());
    }
    let (tags, comments) = scan_tags(text);
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_at = |at: usize| (line_starts.partition_point(|start| *start <= at) - 1) as u32;

    let mut symbols: Vec<Symbol> = Vec::new();
    let mut folds: Vec<Fold> = Vec::new();
    let mut open: Vec<(String, usize, Option<usize>)> = Vec::new();

    for tag in &tags {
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
        if text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let mut tokens = lex(text);
        tokens.truncate(MAX_SYNTAX_TOKENS);
        tokens
    }

    fn outline(&mut self, _language: &str, text: &str) -> Vec<Symbol> {
        structure(text).0
    }

    fn folding(&mut self, _language: &str, text: &str) -> Vec<Fold> {
        structure(text).1
    }
}

impl Plugin for FreeMarker {
    fn run_command(&mut self, id: &str, _ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(format!("unknown command {id}")))
    }
}

// ---- Diagnostics and quick fixes -------------------------------------------------

/// Directives that open a block which must be closed with `</#name>`.
const BLOCK_TAGS: &[&str] = &[
    "if", "list", "macro", "function", "compress", "attempt", "switch", "escape", "noparse", "items",
];
/// Branch directives that only make sense inside a specific open block.
const BRANCH_TAGS: &[&str] = &["else", "elseif", "case", "default", "recover"];

#[derive(Clone, Debug)]
enum Fix {
    InsertText { text: String, at: usize },
    Remove { range: Range<usize> },
    Replace { range: Range<usize>, text: String },
}

#[derive(Clone, Debug)]
struct Problem {
    range: Range<usize>,
    severity: Severity,
    message: String,
    code: &'static str,
    fix: Option<Fix>,
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Closest candidate within a small edit distance, or `None` for a clear typo.
fn nearest<'a>(name: &str, candidates: &'a [&str]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|c| (*c, levenshtein(name, c)))
        .filter(|(_, d)| *d > 0 && *d <= 2)
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

#[derive(Clone, Debug)]
struct Interp {
    range: Range<usize>,
    body: Range<usize>,
    closed: bool,
}

/// Find `${...}` / `#{...}` expressions with brace-depth and string awareness.
/// Only ASCII marker bytes are inspected, so multi-byte UTF-8 is never sliced
/// at a non-boundary.
fn scan_interpolations(text: &str) -> Vec<Interp> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        let is_open = (b[i] == b'$' || b[i] == b'#') && b[i + 1] == b'{';
        if !is_open {
            i += 1;
            continue;
        }
        let body_start = i + 2;
        let mut j = body_start;
        let mut depth = 1u32;
        let mut quote = 0u8;
        let mut closed = false;
        while j < b.len() {
            let c = b[j];
            if quote != 0 {
                if c == b'\\' {
                    j = (j + 2).min(b.len());
                    continue;
                }
                if c == quote {
                    quote = 0;
                }
                j += 1;
                continue;
            }
            if c == b'"' || c == b'\'' {
                quote = c;
                j += 1;
                continue;
            }
            if c == b'{' {
                depth += 1;
            } else if c == b'}' {
                depth -= 1;
                if depth == 0 {
                    closed = true;
                    j += 1;
                    break;
                }
            }
            j += 1;
        }
        let body_end = if closed { j.saturating_sub(1) } else { j };
        out.push(Interp {
            range: i..j.min(b.len()),
            body: body_start..body_end.max(body_start).min(b.len()),
            closed,
        });
        i = j.max(i + 2);
    }
    out
}

fn in_comment(at: usize, comments: &[Range<usize>]) -> bool {
    comments.iter().any(|c| at >= c.start && at < c.end)
}

/// Collect all structural problems in a document. Returns byte ranges so the
/// same result can feed both diagnostics and quick fixes.
/// A macro call site `<@name ...>` outside comments: the (possibly
/// namespaced) name, its byte range, and the argument range when present.
struct MacroCall {
    /// Macro name; `ns` prefix of `<@ns.name>` calls, if any.
    ns: Option<String>,
    name: String,
    name_range: Range<usize>,
    arg: Option<Range<usize>>,
}

/// Scan macro call sites `<@name ...>` / `<@ns.name ...>` outside comments.
fn macro_calls(text: &str, comments: &[Range<usize>]) -> Vec<MacroCall> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find("<@") {
        let at = from + pos;
        from = at + 2;
        // The name starts right after `<@` and ends at a non-identifier.
        let first = match b.get(at + 2) {
            Some(c) if is_ident(*c) && !c.is_ascii_digit() => at + 2,
            _ => continue,
        };
        let mut end = first;
        while end < b.len() && is_ident(b[end]) {
            end += 1;
        }
        // `ns.name`: the member follows a dot.
        let (ns, name, name_start) = if b.get(end) == Some(&b'.') {
            let mut member = end + 1;
            while member < b.len() && is_ident(b[member]) {
                member += 1;
            }
            if member == end + 1 {
                continue;
            }
            (
                Some(text[first..end].to_string()),
                text[end + 1..member].to_string(),
                end + 1,
            )
        } else {
            (None, text[first..end].to_string(), first)
        };
        let name_range = name_start..name_start + name.len();
        if in_comment(at, comments) {
            continue;
        }
        // The argument spans to the matching `>` at nesting depth 0.
        let mut depth = 0i32;
        let mut quote = 0u8;
        let mut j = name_range.end;
        while j < b.len() {
            let c = b[j];
            if quote != 0 {
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                if c == quote {
                    quote = 0;
                }
                j += 1;
                continue;
            }
            match c {
                b'"' | b'\'' => quote = c,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'>' if depth <= 0 => break,
                _ => {}
            }
            j += 1;
        }
        let arg_end = j.min(b.len());
        let arg = if arg_end > name_range.end {
            Some(name_range.end..arg_end)
        } else {
            None
        };
        out.push(MacroCall { ns, name, name_range, arg });
    }
    out
}

/// Parameters of a `<#macro name ...>` declaration header: `(required,
/// optional)` names. Handles both `<#macro m(a, b = 1)>` and `<#macro m a b>`.
fn macro_params_decl(header: &str, name: &str) -> (Vec<String>, Vec<String>) {
    let after_name = match header.find(name).map(|p| p + name.len()) {
        Some(p) => &header[p..],
        None => return (Vec::new(), Vec::new()),
    };
    let mut required = Vec::new();
    let mut optional = Vec::new();
    let mut push = |token: &str| {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        let param = token.split('=').next().unwrap_or("").trim().to_string();
        if param.is_empty() || !param.bytes().all(is_ident) {
            return;
        }
        if token.contains('=') {
            optional.push(param);
        } else {
            required.push(param);
        }
    };
    if let Some(open) = after_name.find('(') {
        let close = after_name[open + 1..].find(')').map(|p| open + 1 + p).unwrap_or(after_name.len());
        // Split on top-level commas only (defaults may hold nested parens).
        let body = &after_name[open + 1..close];
        let mut depth = 0i32;
        let mut start = 0usize;
        let bb = body.as_bytes();
        for (i, &c) in bb.iter().enumerate() {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    push(&body[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        push(&body[start..]);
    } else {
        for token in after_name.split_whitespace() {
            // The closing `>` rides on the last token (`<#macro m a b>`).
            let token = token.split('>').next().unwrap_or(token);
            push(token);
        }
    }
    (required, optional)
}

/// Named arguments of a macro call body: `(name, name_range)` pairs. String
/// literals and nested expressions are skipped; `==` comparisons are not
/// arguments.
fn call_attrs(text: &str, arg: Range<usize>) -> Vec<(String, Range<usize>)> {
    let body = &text[arg.clone()];
    let bb = body.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut i = 0;
    while i < bb.len() {
        let c = bb[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && is_ident(c) && (i == 0 || !is_ident(bb[i - 1])) => {
                let s = i;
                let mut e = i;
                while e < bb.len() && is_ident(bb[e]) {
                    e += 1;
                }
                // `name=` (not `==`, not `name =` of a comparison expression —
                // assignment position is what counts).
                let mut j = e;
                while j < bb.len() && bb[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bb.get(j) == Some(&b'=') && bb.get(j + 1) != Some(&b'=') {
                    out.push((body[s..e].to_string(), arg.start + s..arg.start + e));
                }
                i = e;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Line index of a byte offset.
fn line_index(text: &str, at: usize) -> usize {
    text[..at].bytes().filter(|&b| b == b'\n').count()
}

/// Lines carrying a `freemarker-ignore` comment suppress problems on that
/// line and the next one: `(first_line, last_line)` inclusive pairs.
fn ignore_line_pairs(text: &str, comments: &[Range<usize>]) -> Vec<(usize, usize)> {
    comments
        .iter()
        .filter(|c| text[c.start..c.end].contains("freemarker-ignore"))
        .map(|c| {
            let line = line_index(text, c.start);
            (line, line + 1)
        })
        .collect()
}

fn problems(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    if text.len() > MAX_SYNTAX_BYTES {
        return out;
    }
    let (tags, comments) = scan_tags(text);
    let mut stack: Vec<(&str, Range<usize>)> = Vec::new();
    let mut declarations: Vec<String> = Vec::new();
    // (name, name_range, header_range, kind) for the unused-declaration check.
    let mut declared: Vec<(String, Range<usize>, Range<usize>, &str)> = Vec::new();

    for tag in &tags {
        if in_comment(tag.range.start, &comments) {
            continue;
        }
        let name = tag.name.as_str();
        if !tag.closing {
            if !name.is_empty() && !DIRECTIVES.contains(&name) {
                let suggestion = nearest(name, DIRECTIVES);
                let mut message = format!("未知的 FreeMarker 指令 `<#{name}>`");
                if let Some(s) = suggestion {
                    message.push_str(&format!("，是否输入了 `<#{s}>`？"));
                }
                out.push(Problem {
                    range: tag.name_range.clone(),
                    severity: Severity::Warning,
                    message,
                    code: "unknown-directive",
                    fix: suggestion.map(|s| Fix::Replace {
                        range: tag.name_range.clone(),
                        text: s.to_string(),
                    }),
                });
            }
            if BLOCK_TAGS.contains(&name) {
                stack.push((name, tag.range.clone()));
            }
            if name == "assign" && stack.iter().any(|(n, _)| *n == "macro" || *n == "function") {
                out.push(Problem {
                    range: tag.name_range.clone(),
                    severity: Severity::Warning,
                    message: "在宏或函数内部建议使用 `<#local>`，避免变量泄漏到命名空间".into(),
                    code: "assign-in-macro",
                    fix: Some(Fix::Replace {
                        range: tag.name_range.clone(),
                        text: "local".to_string(),
                    }),
                });
            }
            if BRANCH_TAGS.contains(&name) {
                let owner = if name == "case" || name == "default" { "switch" } else { "if" };
                if !stack.iter().any(|(open, _)| *open == owner) {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: format!("`<#{name}>` 不在 `<#{owner}>` 块内"),
                        code: "branch-outside-block",
                        fix: None,
                    });
                }
            }
            if matches!(name, "macro" | "function") {
                if let Some(arg) = &tag.argument {
                    let raw = text[arg.clone()].trim_start();
                    let decl_name = raw.split(|c: char| c.is_whitespace() || c == '=' || c == '(').next().unwrap_or("");
                    let decl = raw.split_whitespace().next().unwrap_or("");
                    if !decl.is_empty() {
                        if declarations.iter().any(|d| d == decl) {
                            out.push(Problem {
                                range: arg.clone(),
                                severity: Severity::Warning,
                                message: format!("重复定义 `{decl}`"),
                                code: "duplicate-declaration",
                                fix: None,
                            });
                        } else {
                            declarations.push(decl.to_string());
                            if decl_name.bytes().all(is_ident) {
                                let lead = text[arg.clone()].len() - raw.len();
                                let nr = (arg.start + lead)..(arg.start + lead + decl_name.len());
                                declared.push((decl_name.to_string(), nr, tag.range.clone(), name));
                            }
                        }
                    }
                }
            }
            continue;
        }

        if let Some(pos) = stack.iter().rposition(|(open, _)| *open == name) {
            stack.truncate(pos);
            continue;
        }
        out.push(Problem {
            range: tag.range.clone(),
            severity: Severity::Error,
            message: format!("多余的结束标签 `</#{name}>`"),
            code: "unexpected-close",
            fix: Some(Fix::Remove { range: tag.range.clone() }),
        });
    }

    let insert_at = text.trim_end().len();
    for (name, range) in stack {
        out.push(Problem {
            range,
            severity: Severity::Error,
            message: format!("`<#{name}>` 未闭合，缺少 `</#{name}>`"),
            code: "unclosed-block",
            fix: Some(Fix::InsertText {
                text: format!("\n</#{name}>"),
                at: insert_at,
            }),
        });
    }

    // Imports with an alias that is never used as `alias.` are dead weight;
    // the fix removes the whole directive.
    for refr in scan_template_refs(text) {
        let Some((alias, alias_range)) = refr.alias else { continue };
        let pat = format!("{alias}.");
        let mut used = false;
        let mut from = 0;
        while let Some(pos) = text[from..].find(&pat) {
            let at = from + pos;
            if !in_comment(at, &comments) && !(refr.tag.start <= at && at < refr.tag.end) {
                used = true;
                break;
            }
            from = at + pat.len();
        }
        if !used {
            out.push(Problem {
                range: alias_range,
                severity: Severity::Warning,
                message: format!("`<#import>` 的命名空间 `{alias}` 未被使用"),
                code: "unused-import",
                fix: Some(Fix::Remove { range: refr.tag.clone() }),
            });
        }
    }

    // Macro call sites: unknown macros and namespaces.
    let declared_refs: Vec<&str> = declarations.iter().map(String::as_str).collect();
    let calls = macro_calls(text, &comments);
    for call in &calls {
        if let Some(ns) = &call.ns {
            // `<@ns.name>` where `ns` was never imported.
            let imports = import_map(text);
            let known = imports.iter().any(|(a, _)| a == ns);
            if !known {
                let imported: Vec<&str> = imports.iter().map(|(a, _)| a.as_str()).collect();
                let suggestion = nearest(ns, &imported).map(str::to_string);
                let mut message = format!("命名空间 `{ns}` 未通过 `<#import>` 导入");
                if let Some(s) = &suggestion {
                    message.push_str(&format!("，是否想使用 `{s}`？"));
                }
                let ns_range = call.name_range.start.saturating_sub(ns.len() + 1)..call.name_range.start;
                out.push(Problem {
                    range: ns_range.start..call.name_range.end,
                    severity: Severity::Error,
                    message,
                    code: "unknown-namespace",
                    fix: suggestion.map(|s| Fix::Replace { range: ns_range, text: s }),
                });
            }
            continue;
        }
        if find_decl_header(text, &call.name).is_some() {
            continue;
        }
        let suggestion = nearest(&call.name, &declared_refs).map(str::to_string);
        let mut message = format!("调用了未定义的宏 `<@{}>`", call.name);
        if let Some(s) = &suggestion {
            message.push_str(&format!("，是否想调用 `<@{s}>`？"));
        }
        out.push(Problem {
            range: call.name_range.clone(),
            severity: Severity::Error,
            message,
            code: "unknown-macro-call",
            fix: suggestion.map(|s| Fix::Replace { range: call.name_range.clone(), text: s }),
        });
    }

    // Parameter checks for calls of macros declared in this document: unknown
    // call parameters and missing required ones.
    for call in &calls {
        if call.ns.is_some() {
            continue; // namespaced members are validated in their own template
        }
        let Some(arg) = &call.arg else { continue };
        let Some((h0, h1)) = find_decl_header(text, &call.name) else { continue };
        let (required, optional) = macro_params_decl(&text[h0..h1], &call.name);
        if required.is_empty() && optional.is_empty() {
            continue;
        }
        let attrs = call_attrs(text, arg.clone());
        for (name, range) in &attrs {
            if !required.iter().any(|x| x == name) && !optional.iter().any(|x| x == name) {
                out.push(Problem {
                    range: range.clone(),
                    severity: Severity::Warning,
                    message: format!("`<@{}>` 没有参数 `{}`", call.name, name),
                    code: "unknown-macro-param",
                    fix: None,
                });
            }
        }
        let missing: Vec<&str> = required
            .iter()
            .filter(|r| !attrs.iter().any(|(n, _)| n == *r))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let list = missing.join(", ");
            out.push(Problem {
                range: call.name_range.clone(),
                severity: Severity::Warning,
                message: format!("`<@{}>` 缺少必需参数 {}", call.name, list),
                code: "missing-macro-param",
                fix: None,
            });
        }
    }

    for interp in scan_interpolations(text) {
        if in_comment(interp.range.start, &comments) {
            continue;
        }
        if !interp.closed {
            out.push(Problem {
                range: interp.range.clone(),
                severity: Severity::Error,
                message: "插值表达式缺少 `}`".into(),
                code: "unclosed-interpolation",
                fix: Some(Fix::InsertText { text: "}".into(), at: interp.range.end }),
            });
            continue;
        }
        let body = &text[interp.body.clone()];
        let bb = body.as_bytes();
        let mut i = 0;
        let mut quote = 0u8;
        while i < bb.len() {
            let c = bb[i];
            if quote != 0 {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if c == quote {
                    quote = 0;
                }
                i += 1;
                continue;
            }
            if c == b'"' || c == b'\'' {
                quote = c;
                i += 1;
                continue;
            }
            if c == b'?' && i + 1 < bb.len() && bb[i + 1].is_ascii_alphabetic() {
                let s = i + 1;
                let mut e = s;
                while e < bb.len() && is_ident(bb[e]) {
                    e += 1;
                }
                let word = &body[s..e];
                let abs = interp.body.start + s..interp.body.start + e;
                if matches!(word, "eval" | "new" | "interpret") {
                    out.push(Problem {
                        range: abs,
                        severity: Severity::Warning,
                        message: format!("`?{word}` 会动态执行模板或表达式，存在注入风险，仅应对可信内容使用"),
                        code: "unsafe-builtin",
                        fix: None,
                    });
                    i = e;
                    continue;
                }
                if !BUILTINS.contains(&word) {
                    let suggestion = nearest(word, BUILTINS);
                    let mut message = format!("未知的内建函数 `?{word}`");
                    if let Some(x) = suggestion {
                        message.push_str(&format!("，是否输入了 `?{x}`？"));
                    }
                    out.push(Problem {
                        range: abs.clone(),
                        severity: Severity::Warning,
                        message,
                        code: "unknown-builtin",
                        fix: suggestion.map(|x| Fix::Replace { range: abs, text: x.to_string() }),
                    });
                }
                i = e;
                continue;
            }
            i += 1;
        }
    }

    // Macros and functions declared but never used in this document.
    for (name, name_range, header, kind) in declared {
        let used = if kind == "macro" {
            let pat = format!("<@{name}");
            let mut from = 0;
            let mut found = false;
            while let Some(pos) = text[from..].find(&pat) {
                let at = from + pos;
                let after = at + pat.len();
                if text.as_bytes().get(after).is_none_or(|c| !is_ident(*c)) {
                    found = true;
                    break;
                }
                from = at + pat.len();
            }
            found
        } else {
            let pat = format!("{name}(");
            let mut from = 0;
            let mut found = false;
            while let Some(pos) = text[from..].find(&pat) {
                let at = from + pos;
                let boundary_ok = at == 0 || {
                    let prev = text.as_bytes()[at - 1];
                    !(is_ident(prev) || prev == b'.')
                };
                if boundary_ok && !(header.start <= at && at < header.end) {
                    found = true;
                    break;
                }
                from = at + pat.len();
            }
            found
        };
        if !used {
            let what = if kind == "macro" { "宏" } else { "函数" };
            out.push(Problem {
                range: name_range,
                severity: Severity::Warning,
                message: format!("{what} `{name}` 定义后未被使用"),
                code: "unused-declaration",
                fix: None,
            });
        }
    }

    // A `freemarker-ignore` comment suppresses the problems of its own line
    // and the next one.
    let ignore = ignore_line_pairs(text, &comments);
    if !ignore.is_empty() {
        out.retain(|p| {
            let line = line_index(text, p.range.start);
            !ignore.iter().any(|(a, b)| line >= *a && line <= *b)
        });
    }
    out
}

/// `problems` plus project-aware checks that need the document path: macros
/// defined in `<#include>`d templates share the namespace, so a plain name
/// that is missing here is only "unknown" if no included template declares it
/// (at most 8 capped reads stay inside the diagnostics budget).
fn problems_in(path: &str, text: &str) -> Vec<Problem> {
    let mut out = problems(text);
    let included: Vec<String> = scan_template_refs(text)
        .into_iter()
        .filter(|r| r.alias.is_none())
        .map(|r| r.path)
        .take(8)
        .collect();
    out.retain(|p| {
        if p.code != "unknown-macro-call" || included.is_empty() {
            return true;
        }
        let name = &text[p.range.clone()];
        included
            .iter()
            .any(|rel| read_template(path, rel).is_none_or(|(_, lib)| find_decl_header(&lib, name).is_none()))
    });
    out
}

impl DiagnosticsProvider for FreeMarker {
    fn diagnostics(&mut self, doc: &Document) -> Vec<Diagnostic> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        problems_in(&doc.path, &doc.text)
            .into_iter()
            .map(|p| {
                Diagnostic::new(
                    EditorRange::new(position(&doc.text, p.range.start), position(&doc.text, p.range.end)),
                    p.severity,
                    p.message,
                )
                .code(p.code)
            })
            .collect()
    }
}

#[derive(Debug, PartialEq)]
enum Slot {
    Directive,
    Builtin,
    Plain,
    None,
}

fn slot_at(text: &str, start: usize) -> Slot {
    let before = &text[..start];

    if let Some(q) = before.rfind('?') {
        let tail = &text[q + 1..start];
        if tail.bytes().all(is_ident) {
            return Slot::Builtin;
        }
    }

    // Both `<#name` and `</#name` open a directive completion; pick the
    // nearest of the two so `</#` is not mistaken for a plain `<#`.
    let open = before.rfind("<#").map(|at| (at, 2usize));
    let close = before.rfind("</#").map(|at| (at, 3usize));
    if let Some((at, marker_len)) = open.into_iter().chain(close).max_by_key(|(at, _)| *at) {
        let last_close = before.rfind('>');
        if last_close.is_none_or(|c| c < at) {
            let tail = &text[at + marker_len..start];
            if tail.bytes().all(is_ident) {
                return Slot::Directive;
            }
        }
    }

    // Inside an interpolation (`${...}` / `#{...}`) the plain keyword and
    // declared-variable candidates apply. Check containment rather than a
    // fragile look-ahead for `}`.
    for interp in scan_interpolations(text) {
        if start > interp.range.start && start <= interp.range.end {
            return Slot::Plain;
        }
    }
    Slot::None
}

fn completion_items(text: &str, offset_at: usize, with_snippets: bool) -> Vec<CompletionItem> {
    if text.len() > 128 << 10 || offset_at > text.len() {
        return Vec::new();
    }
    let b = text.as_bytes();
    let start = (0..offset_at).rev().take_while(|&i| is_ident(b[i])).last().unwrap_or(offset_at);
    let end = (offset_at..text.len()).take_while(|&i| is_ident(b[i])).last().map_or(offset_at, |i| i + 1);
    let replace = EditorRange::new(position(text, start), position(text, end));

    let slot = slot_at(text, start);
    if slot == Slot::None {
        return Vec::new();
    }
    if !with_snippets {
        return Vec::new();
    }

    let prefix = &text[start..offset_at];
    let closing = text[..start].ends_with("</#");
    let mut items = Vec::new();
    match slot {
        Slot::Directive => {
            if closing {
                // After `</#` only block-closing directives make sense.
                for name in BLOCK_TAGS {
                    if !name.starts_with(prefix) {
                        continue;
                    }
                    let mut item = CompletionItem::new(*name, CompletionKind::Keyword);
                    item.replace = Some(replace);
                    items.push(item);
                }
            } else {
                for name in DIRECTIVES {
                    if !name.starts_with(prefix) || name.starts_with("end") {
                        continue;
                    }
                    let mut item = CompletionItem::new(*name, CompletionKind::Keyword);
                    item.replace = Some(replace);
                    items.push(item);
                }
                for (label, body) in SNIPPETS {
                    if !label.starts_with(prefix) {
                        continue;
                    }
                    let mut item = CompletionItem::new(*label, CompletionKind::Snippet);
                    item.snippet = true;
                    item.insert_text = (*body).to_string();
                    item.replace = Some(replace);
                    items.push(item);
                }
                // Directives that are only valid as branches, filtered by the
                // block currently open at the caret.
                let (tags, _) = scan_tags(text);
                let open: Vec<&str> = tags
                    .iter()
                    .filter(|t| !t.closing && t.range.start < start)
                    .map(|t| t.name.as_str())
                    .collect();
                if open.iter().any(|n| *n == "if") {
                    for name in ["else", "elseif"] {
                        if name.starts_with(prefix) && !items.iter().any(|i: &CompletionItem| i.label == name) {
                            let mut item = CompletionItem::new(name, CompletionKind::Keyword);
                            item.replace = Some(replace);
                            items.push(item);
                        }
                    }
                }
                if open.iter().any(|n| *n == "switch") {
                    for name in ["case", "default"] {
                        if name.starts_with(prefix) && !items.iter().any(|i: &CompletionItem| i.label == name) {
                            let mut item = CompletionItem::new(name, CompletionKind::Keyword);
                            item.replace = Some(replace);
                            items.push(item);
                        }
                    }
                }
            }
        }
        Slot::Builtin => {
            for name in BUILTINS {
                if !name.starts_with(prefix) {
                    continue;
                }
                let mut item = CompletionItem::new(*name, CompletionKind::Function);
                item.replace = Some(replace);
                items.push(item);
            }
        }
        Slot::Plain => {
            for word in KEYWORDS {
                if !word.starts_with(prefix) {
                    continue;
                }
                let mut item = CompletionItem::new(*word, CompletionKind::Keyword);
                item.replace = Some(replace);
                items.push(item);
            }
            for name in declared_names(text) {
                if !name.starts_with(prefix) {
                    continue;
                }
                let mut item = CompletionItem::new(&name, CompletionKind::Variable);
                item.replace = Some(replace);
                items.push(item);
            }
        }
        Slot::None => {}
    }
    items
}

impl Providers for FreeMarker {
    fn completion(&mut self, doc: &Document, at: Position, _trigger: Option<&str>) -> Vec<CompletionItem> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let items = completion_items(&doc.text, offset_at, true);
        if items.is_empty() {
            // Template paths and imported-namespace members need the project.
            cross_file_completions(&doc.path, &doc.text, offset_at)
        } else {
            items
        }
    }

    /// Alt+Enter quick fixes for the problems reported by `DiagnosticsProvider`.
    /// Only problems overlapping the current selection/caret are offered.
    fn code_actions(&mut self, doc: &Document, selection: EditorRange) -> Vec<CodeAction> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let Some(sel_start) = offset(&doc.text, selection.start) else {
            return Vec::new();
        };
        let Some(sel_end) = offset(&doc.text, selection.end) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for problem in problems_in(&doc.path, &doc.text) {
            let Some(fix) = problem.fix else {
                continue;
            };
            if problem.range.end < sel_start || problem.range.start > sel_end {
                continue;
            }
            let edit = match fix {
                Fix::InsertText { text, at } => TextEdit {
                    range: EditorRange::new(position(&doc.text, at), position(&doc.text, at)),
                    text,
                },
                Fix::Remove { range } => TextEdit {
                    range: EditorRange::new(position(&doc.text, range.start), position(&doc.text, range.end)),
                    text: String::new(),
                },
                Fix::Replace { range, text } => TextEdit {
                    range: EditorRange::new(position(&doc.text, range.start), position(&doc.text, range.end)),
                    text,
                },
            };
            out.push(CodeAction {
                title: format!("FreeMarker: {}", problem.message),
                kind: Some("quickfix".into()),
                preferred: true,
                edits: vec![(doc.path.clone(), vec![edit])],
                data: None,
            });
        }
        out
    }

    /// Go to Declaration (Ctrl+B): jump from a name to its `<#macro>`,
    /// `<#function>`, `<#assign>`, `<#global>` or `<#local>` declaration in
    /// the same document, from an imported namespace member into the
    /// importing template, or from a template path to that file. Built-ins
    /// (`?name`) and directives have no target.
    fn definition(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        if doc.language != "freemarker" || doc.text.len() > 128 << 10 {
            return Vec::new();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return Vec::new();
        };
        // Inside a template path literal: jump to the referenced file.
        for refr in scan_template_refs(&doc.text) {
            if refr.literal.start + 1 <= offset_at && offset_at <= refr.literal.end.saturating_sub(1) {
                if let Some((abs, _)) = read_template(&doc.path, &refr.path) {
                    let origin = Position { line: 0, character: 0 };
                    return vec![Location { path: abs, range: EditorRange::new(origin, origin) }];
                }
            }
        }
        let Some((start, end)) = word_at(&doc.text, offset_at) else {
            return Vec::new();
        };
        let before = &doc.text[..start];
        if before.ends_with('?') || before.ends_with("<#") || before.ends_with("</#") {
            return Vec::new();
        }
        let name = &doc.text[start..end];
        // `ns.member` — jump into the imported template.
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            if let Some((a_start, a_end)) = word_at(head, head.len()) {
                let alias = &head[a_start..a_end];
                if let Some(path) = alias_to_path(&doc.text, alias) {
                    if let Some((abs, lib_text)) = read_template(&doc.path, &path) {
                        if let Some((h0, h1)) = find_decl_header(&lib_text, name) {
                            return vec![Location {
                                path: abs,
                                range: EditorRange::new(position(&lib_text, h0), position(&lib_text, h1)),
                            }];
                        }
                    }
                }
            }
            return Vec::new();
        }
        let Some((header_start, header_end)) = find_decl_header(&doc.text, name) else {
            return Vec::new();
        };
        vec![Location {
            path: doc.path.clone(),
            range: EditorRange::new(position(&doc.text, header_start), position(&doc.text, header_end)),
        }]
    }
}

impl HoverProvider for FreeMarker {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        if doc.language != "freemarker" || doc.text.len() > 128 << 10 {
            return None;
        }
        let offset_at = offset(&doc.text, at)?;
        let (start, end) = word_at(&doc.text, offset_at)?;
        let word = &doc.text[start..end];
        let before = &doc.text[..start];
        let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
        if before.ends_with('?') {
            return builtin_doc(word).map(|md| Hover::new(md).range(range));
        }
        if before.ends_with("<#") || before.ends_with("</#") {
            return directive_doc(word).map(|md| Hover::new(md).range(range));
        }
        if before.ends_with("<@") {
            let (header_start, header_end) = find_decl_header(&doc.text, word)?;
            let header = doc.text[header_start..header_end].trim();
            let md = format!("**FreeMarker 自定义指令** `<@{word}>`\n\n```ftl\n{header}\n```");
            return Some(Hover::new(md).range(range));
        }
        // `ns.macroName` — documentation from the imported template.
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            if let Some((a_start, a_end)) = word_at(head, head.len()) {
                let alias = &head[a_start..a_end];
                if let Some(path) = alias_to_path(&doc.text, alias) {
                    if let Some((_, lib_text)) = read_template(&doc.path, &path) {
                        if let Some((h0, h1)) = find_decl_header(&lib_text, word) {
                            let header = lib_text[h0..h1].trim();
                            let md = format!("**FreeMarker 自定义指令** `<@{word}>`\n\n```ftl\n{header}\n```");
                            return Some(Hover::new(md).range(range));
                        }
                    }
                }
            }
            return None;
        }
        None
    }
}

// ---- Context-aware completion helpers, signatures and inlay hints -----------------

/// Names declared in the document, for completions inside interpolations.
fn declared_names(text: &str) -> Vec<String> {
    let (tags, _) = scan_tags(text);
    let mut out = Vec::new();
    for tag in tags {
        if tag.closing {
            continue;
        }
        if !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local") {
            continue;
        }
        let Some(arg) = tag.argument else { continue; };
        let raw = &text[arg];
        let name = raw.trim_start().split(|c: char| c.is_whitespace() || c == '=' || c == '(').next().unwrap_or("");
        if name.is_empty() || !name.bytes().all(is_ident) {
            continue;
        }
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// Common built-in function signatures: `(name, parameters)`.
const BUILTIN_SIGNATURES: &[(&str, &[&str])] = &[
    ("replace", &["old", "new"]),
    ("substring", &["start", "end"]),
    ("split", &["separator"]),
    ("join", &["separator"]),
    ("seq_index_of", &["value"]),
    ("seq_contains", &["value"]),
    ("index_of", &["substring"]),
    ("matches", &["regex"]),
    ("chunk", &["size"]),
    ("round", &["minimum", "maximum", "roundingMode"]),
    ("word_wrap", &["width"]),
    ("default", &["value"]),
];

/// Extract formal parameter names from `<#macro name(a, b) ...>` / `<#function ...>`.
fn macro_parameters(text: &str, name: &str) -> Option<Vec<String>> {
    let (header_start, header_end) = find_decl_header(text, name)?;
    let header = &text[header_start..header_end];
    let open = header.find('(')?;
    let close = header[open + 1..].find(')').map(|p| open + 1 + p)?;
    let params = header[open + 1..close]
        .split(',')
        .map(|p| {
            p.trim()
                .split('=')
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .filter(|p| !p.is_empty())
        .collect();
    let _ = header_end;
    Some(params)
}

/// Build signature help for `?builtin(...)` or `<@macro ...>` at the caret.
fn signature_help_at(text: &str, offset_at: usize) -> Option<SignatureHelp> {
    let before = &text[..offset_at];
    let (start, end, params, label, docs): (usize, usize, Vec<String>, String, Option<String>) =
        if let Some(q) = before.rfind('?') {
            let tail = &text[q + 1..];
            let name_len = tail.bytes().take_while(|c| is_ident(*c)).count();
            if name_len == 0 {
                return None;
            }
            let name = &tail[..name_len];
            let (_, params) = BUILTIN_SIGNATURES.iter().find(|(n, _)| *n == name)?;
            let open = q + 1 + name_len;
            if text.as_bytes().get(open) != Some(&b'(') {
                return None;
            }
            let close = text[open + 1..].find(')').map(|p| open + 1 + p).unwrap_or(text.len());
            if offset_at > close {
                return None;
            }
            (
                open + 1,
                close,
                params.iter().map(|p| (*p).to_string()).collect(),
                format!("?{name}({})", params.join(", ")),
                None,
            )
        } else if let Some(at) = before.rfind("<@") {
            let tail = &text[at + 2..];
            let name_len = tail.bytes().take_while(|c| is_ident(*c)).count();
            if name_len == 0 {
                return None;
            }
            let name = &tail[..name_len];
            let params = macro_parameters(text, name)?;
            let open = at + 2 + name_len;
            let close = text[open..].find('>').map(|p| open + p).unwrap_or(text.len());
            if offset_at > close {
                return None;
            }
            (
                open,
                close,
                params.clone(),
                format!("<@{name}({})>", params.join(", ")),
                Some(format!("在 `{}` 中定义的自定义指令", find_decl_header(text, name).map_or("本文件", |_| "本文件"))),
            )
        } else {
            return None;
        };

    let active = text[start..offset_at.min(end)].bytes().filter(|c| *c == b',').count() as u32;
    Some(SignatureHelp {
        signatures: vec![Signature {
            label,
            documentation: docs,
            parameters: params
                .into_iter()
                .map(|p| Parameter {
                    label: ParameterLabel::Text(p),
                    documentation: None,
                })
                .collect(),
        }],
        active_signature: 0,
        active_parameter: active.min(usize::MAX as u32),
    })
}

/// Inlay hints: show the source list of a loop variable and the formal name
/// for positional macro arguments.
fn inlay_hints_at(text: &str, range: EditorRange) -> Vec<InlayHint> {
    let mut out = Vec::new();
    let start = offset(text, range.start).unwrap_or(0);
    let end = offset(text, range.end).unwrap_or(text.len());

    // `<#list xs as item>` → hint `xs` after `item`.
    let mut from = 0;
    while let Some(pos) = text[from..].find("<#list") {
        let at = from + pos;
        let after = at + 6;
        let Some(gt) = text[after..].find('>').map(|p| after + p) else { break; };
        let body = &text[after..gt];
        if let Some(as_at) = body.find(" as ") {
            let names = body[as_at + 4..].trim();
            let source = body[..as_at].trim();
            let name = names.split_whitespace().next().unwrap_or("");
            if !name.is_empty() && !source.is_empty() {
                let hint_at = after + as_at + 4 + names.find(name).unwrap_or(0) + name.len();
                if (start..=end).contains(&hint_at) {
                    out.push(
                        InlayHint::new(position(text, hint_at), format!(" ← {source}"))
                            .tooltip(format!("来自 `{source}`")),
                    );
                }
            }
        }
        from = gt + 1;
    }

    // `<@macro 1, 2/>` → hint parameter names before positional arguments.
    let (tags, _) = scan_tags(text);
    let mut from = 0;
    while let Some(pos) = text[from..].find("<@") {
        let at = from + pos;
        let tail = &text[at + 2..];
        let name_len = tail.bytes().take_while(|c| is_ident(*c)).count();
        if name_len == 0 {
            from = at + 2;
            continue;
        }
        let name = &tail[..name_len];
        let Some(params) = macro_parameters(text, name) else {
            from = at + 2 + name_len;
            continue;
        };
        let args_start = at + 2 + name_len;
        let gt = text[args_start..].find('>').map(|p| args_start + p).unwrap_or(text.len());
        let args = &text[args_start..gt];
        for (idx, arg) in args.split(',').enumerate() {
            if idx >= params.len() || arg.trim().is_empty() || arg.contains('=') {
                continue;
            }
            let lead = arg.len() - arg.trim_start().len();
            let hint_at = args_start + arg[..lead].len();
            if (start..=end).contains(&hint_at) {
                out.push(
                    InlayHint::new(position(text, hint_at), format!("{}: ", params[idx]))
                        .kind(InlayKind::Parameter),
                );
            }
        }
        from = gt + 1;
    }

    // `</#list>` deep in nesting → hint naming the matching opening tag.
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |at: usize| line_starts.partition_point(|s| *s <= at) - 1;
    let mut open: Vec<&Tag> = Vec::new();
    for tag in &tags {
        if tag.closing {
            if let Some(pos) = open.iter().rposition(|t| t.name == tag.name) {
                let open_tag = open.remove(pos);
                let hint_at = tag.range.end;
                if (start..=end).contains(&hint_at)
                    && line_of(open_tag.range.start) != line_of(hint_at)
                {
                    let raw = &text[open_tag.range.clone()];
                    let trimmed = raw.trim();
                    let label = if trimmed.len() > 40 {
                        let mut cut = 40;
                        while !trimmed.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        format!("{}…", &trimmed[..cut])
                    } else {
                        trimmed.to_string()
                    };
                    out.push(
                        InlayHint::new(position(text, hint_at), format!(" ← {label}"))
                            .tooltip(format!("与 `{label}` 配对")),
                    );
                }
            }
            continue;
        }
        let self_closing = text[tag.range.clone()].trim_end().ends_with("/>");
        if BLOCK_TAGS.contains(&tag.name.as_str()) && !self_closing {
            open.push(tag);
        }
    }
    out
}

// ---- Selection ranges and embedded-language injections --------------------------

/// Find the smallest FTL block whose range contains `at`.
fn enclosing_block(text: &str, at: usize) -> Option<Range<usize>> {
    let (tags, _) = scan_tags(text);
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut best: Option<(usize, usize, usize)> = None;
    for tag in &tags {
        if tag.closing {
            if let Some(pos) = stack.iter().rposition(|(name, _)| name == &tag.name) {
                let (_, start) = stack.remove(pos);
                if start <= at && at <= tag.range.end {
                    let span = tag.range.end - start;
                    if best.as_ref().is_none_or(|(s, _, _)| span < *s) {
                        best = Some((span, start, tag.range.end));
                    }
                }
            }
        } else if BLOCK_TAGS.contains(&tag.name.as_str()) {
            stack.push((tag.name.clone(), tag.range.start));
        }
    }
    best.map(|(_, start, end)| start..end)
}

/// Find an HTML element whose open/close tags surround `at`; only ASCII tag
/// names are parsed, so slicing never happens inside a multi-byte character.
fn html_tag_range(text: &str, at: usize) -> Option<Range<usize>> {
    let b = text.as_bytes();
    let mut last_open: Option<(usize, usize, String)> = None;
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] != b'<' || i > at {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if b.get(j) == Some(&b'/') || b.get(j) == Some(&b'!') {
            i += 1;
            continue;
        }
        let name_start = j;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-') {
            j += 1;
        }
        if j == name_start {
            i += 1;
            continue;
        }
        let name = text[name_start..j].to_ascii_lowercase();
        let gt = text[j..].find('>').map(|p| j + p)?;
        if b.get(gt.saturating_sub(1)) == Some(&b'/') {
            i = gt + 1;
            continue;
        }
        if gt <= at {
            last_open = Some((i, gt + 1, name));
        }
        i = gt + 1;
    }
    let (open_start, open_end, name) = last_open?;
    if name.starts_with('#') || DIRECTIVES.contains(&name.as_str()) {
        return None;
    }
    let close = format!("</{name}>");
    let close_at = text[open_end..].find(&close).map(|p| open_end + p);
    match close_at {
        Some(c) => Some(open_start..(c + close.len()).min(text.len())),
        None => Some(open_start..open_end),
    }
}

/// Ranges of `<script>` / `<style>` element bodies for syntax injection.
fn embedded_ranges(text: &str, tag: &str, comments: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    while from + open.len() <= text.len() {
        let Some(rel) = text[from..].find(&open) else { break; };
        let at = from + rel;
        let after = at + open.len();
        let boundary = text.as_bytes().get(after).is_some_and(|c| c.is_ascii_whitespace() || *c == b'>');
        let Some(gt_rel) = text[after..].find('>') else { break; };
        let gt = after + gt_rel;
        let self_closing = gt > 0 && text.as_bytes()[gt - 1] == b'/';
        if boundary && !self_closing && !in_comment(at, comments) {
            let close_at = text[gt + 1..].find(&close).map(|p| gt + 1 + p);
            if let Some(c) = close_at {
                out.push((gt + 1)..c);
            }
        }
        from = gt + 1;
    }
    out
}

impl Injections for FreeMarker {
    fn injections(&mut self, doc: &Document) -> Vec<Injection> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let (_, comments) = scan_tags(&doc.text);
        let mut out = Vec::new();
        for (tag, language) in [("script", "javascript"), ("style", "css")] {
            for range in embedded_ranges(&doc.text, tag, &comments) {
                out.push(Injection {
                    range: EditorRange::new(position(&doc.text, range.start), position(&doc.text, range.end)),
                    language: language.into(),
                });
            }
        }
        out
    }
}

impl LanguageFeatures for FreeMarker {
    /// Clickable template paths inside `<#include>` / `<#import>` /
    /// `<#namespace>` literals.
    fn document_links(&mut self, doc: &Document) -> Vec<DocumentLink> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        scan_template_refs(&doc.text)
            .into_iter()
            .map(|r| {
                let target = read_template(&doc.path, &r.path)
                    .map(|(abs, _)| abs)
                    .unwrap_or_else(|| r.path.clone());
                DocumentLink {
                    range: EditorRange::new(
                        position(&doc.text, r.literal.start),
                        position(&doc.text, r.literal.end),
                    ),
                    target,
                }
            })
            .collect()
    }

    /// Parameter hints for `?builtin(...)` and `<@macro ...>` calls.
    fn signature_help(&mut self, doc: &Document, at: Position) -> Option<SignatureHelp> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return None;
        }
        signature_help_at(&doc.text, offset(&doc.text, at)?)
    }

    /// Expand selection (Ctrl+W) from the identifier outwards: word →
    /// interpolation / FTL tag → enclosing directive block → HTML element.
    fn selection_ranges(&mut self, doc: &Document, at: Position) -> Vec<EditorRange> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let Some(off) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let text = &doc.text;
        let mut ranges: Vec<EditorRange> = Vec::new();
        let mut push = |range: Range<usize>| {
            if range.start < range.end && range.end <= text.len() {
                ranges.push(EditorRange::new(position(text, range.start), position(text, range.end)));
            }
        };
        if let Some((start, end)) = word_at(text, off) {
            push(start..end);
        }
        for interp in scan_interpolations(text) {
            if off >= interp.range.start && off <= interp.range.end {
                push(interp.range.clone());
                break;
            }
        }
        let (tags, _) = scan_tags(text);
        for tag in &tags {
            if off >= tag.range.start && off <= tag.range.end {
                push(tag.range.clone());
                break;
            }
        }
        if let Some(range) = enclosing_block(text, off) {
            push(range);
        }
        if let Some(range) = html_tag_range(text, off) {
            push(range);
        }
        ranges.dedup_by_key(|r| (r.start.line, r.start.character, r.end.line, r.end.character));
        ranges
    }

    /// Highlight every whole-word occurrence of the identifier at the caret
    /// in the same document (Ctrl+Shift+F7), like an LSP's documentHighlights.
    fn document_highlights(&mut self, doc: &Document, at: Position) -> Vec<DocHighlight> {
        if doc.language != "freemarker" || doc.text.len() > 128 << 10 {
            return Vec::new();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let Some((start, end)) = word_at(&doc.text, offset_at) else {
            return Vec::new();
        };
        let word = &doc.text[start..end];
        if word.len() < 2 {
            return Vec::new();
        }
        let bytes = doc.text.as_bytes();
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(pos) = doc.text[from..].find(word) {
            let s = from + pos;
            let e = s + word.len();
            let left_ok = s == 0 || !is_ident(bytes[s - 1]);
            let right_ok = e >= bytes.len() || !is_ident(bytes[e]);
            if left_ok && right_ok {
                out.push(DocHighlight {
                    range: EditorRange::new(position(&doc.text, s), position(&doc.text, e)),
                    kind: "text".into(),
                });
                if out.len() >= 1000 {
                    break;
                }
            }
            from = e;
        }
        out
    }

    /// Re-indent lines by block-directive nesting: whole document or the
    /// selected lines. Selected in Settings › Editor › Code Style › Formatter ›
    /// Plugin Formatters (freemarker → FreeMarker), Reformat Code and
    /// format-on-save use this instead of a language server.
    fn format(
        &mut self,
        doc: &Document,
        range: Option<EditorRange>,
        options: FormatOptions,
    ) -> Result<Vec<TextEdit>, Error> {
        if doc.language != "freemarker" {
            return Ok(Vec::new());
        }
        // Large documents: fall back to selection-only formatting instead of
        // refusing outright; the selection itself stays within the safe cap.
        if doc.text.len() > MAX_SYNTAX_BYTES {
            let within_cap = range.is_some_and(|r| {
                let a = offset(&doc.text, r.start).unwrap_or(0);
                let b = offset(&doc.text, r.end).unwrap_or(doc.text.len());
                b.saturating_sub(a) <= MAX_SYNTAX_BYTES
            });
            if !within_cap {
                return Err(Error::Invalid("FreeMarker 文档超过 256 KiB：请选中一段后格式化".into()));
            }
        }
        Ok(format_edits(&doc.text, range, &options, effective_print_width()))
    }
}

// ---- Prettier-style formatter (port of prettier-plugin-freemarker) ----
//
// Mirrors the Prettier plugin's printer: logical lines (long lines broken at
// spaces, multi-line `<@macro ... />` calls joined when they end with `/>`),
// then one pass of nesting counters for FTL blocks, JSON brackets, HTML tags
// and macro calls. Inline blocks (single-line `<#if>...</#if>`, `<tag>...</tag>`,
// `<@macro .../>`, ...) never change the counters.

/// Inline HTML tags: an opening tag whose closing tag is on the same line stays inline.
const INLINE_HTML_TAGS: &[&str] = &["span", "b", "i", "em", "strong", "small", "label", "a"];
/// Prettier's default print width: longer logical lines are broken at spaces.
/// The user's `printWidth` setting ([contributes.settings]) overrides this per
/// format call.
const PRINT_WIDTH: usize = 80;

/// The effective print width: the user's `printWidth` setting (JSON integer,
/// clamped to 40..=200) or Prettier's 80 when unset or malformed. Read per
/// format call — the host resolves project-over-global and caches it.
fn effective_print_width() -> usize {
    match openidea_plugin::host::setting("printWidth") {
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .or_else(|| serde_json::from_str::<usize>(v.trim()).ok())
            .map(|w| w.clamp(40, 200))
            .unwrap_or(PRINT_WIDTH),
        None => PRINT_WIDTH,
    }
}

#[derive(Default)]
struct FmtState {
    ftl: i32,
    json: i32,
    html: i32,
    macros: i32,
    pending_html_multiline: i32,
    /// One entry per open `<#switch>`: whether it already had a `<#case>`/`<#default>`.
    switch_stack: Vec<bool>,
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn find_sub(cs: &[char], pat: &str) -> Option<usize> {
    let p: Vec<char> = pat.chars().collect();
    if p.is_empty() || p.len() > cs.len() {
        return None;
    }
    (0..=cs.len() - p.len()).find(|&i| cs[i..i + p.len()] == p[..])
}

/// End index (exclusive) of a FreeMarker directive name (`[A-Za-z_][A-Za-z0-9_.-]*`) at `at`.
fn parse_ftl_name(cs: &[char], at: usize) -> Option<usize> {
    if at >= cs.len() {
        return None;
    }
    let c = cs[at];
    if !(c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    let mut i = at + 1;
    while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '_' || cs[i] == '.' || cs[i] == '-') {
        i += 1;
    }
    Some(i)
}

/// End index (exclusive) of an HTML tag name `[A-Za-z][A-Za-z0-9-]*` or `${...}` at `at`.
fn parse_tag_name(cs: &[char], at: usize) -> Option<usize> {
    if at >= cs.len() {
        return None;
    }
    if cs[at] == '$' && cs.get(at + 1) == Some(&'{') {
        let mut i = at + 2;
        while i < cs.len() && cs[i] != '}' {
            i += 1;
        }
        return (i < cs.len()).then_some(i + 1);
    }
    if !cs[at].is_ascii_alphabetic() {
        return None;
    }
    let mut i = at + 1;
    while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '-') {
        i += 1;
    }
    Some(i)
}

/// End index of `</NAME\s*>` at `at` (char index), or `None`.
fn match_html_close(cs: &[char], at: usize) -> Option<usize> {
    if cs.get(at) != Some(&'<') || cs.get(at + 1) != Some(&'/') {
        return None;
    }
    let mut i = parse_tag_name(cs, at + 2)?;
    while i < cs.len() && cs[i].is_whitespace() {
        i += 1;
    }
    (cs.get(i) == Some(&'>')).then_some(i + 1)
}

fn count_html_closing_tags(cs: &[char]) -> i32 {
    let mut count = 0;
    let mut i = 0;
    while i < cs.len() {
        if let Some(end) = match_html_close(cs, i) {
            count += 1;
            i = end;
        } else {
            i += 1;
        }
    }
    count
}

fn count_leading_html_closings(t: &str) -> i32 {
    let cs: Vec<char> = t.trim().chars().collect();
    let mut count = 0;
    let mut i = 0;
    while let Some(end) = match_html_close(&cs, i) {
        count += 1;
        i = end;
        while i < cs.len() && cs[i].is_whitespace() {
            i += 1;
        }
    }
    count
}

fn has_prefix_kw(t: &str, prefix: &str) -> bool {
    t.strip_prefix(prefix)
        .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
}

fn is_ftl_closing_tag(t: &str) -> bool {
    t.starts_with("</#")
}

fn is_else_like(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("<#") else {
        return false;
    };
    ["else", "elseif", "recover"].iter().any(|kw| {
        rest.strip_prefix(kw)
            .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
    })
}

fn is_case_like(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("<#") else {
        return false;
    };
    ["case", "default"].iter().any(|kw| {
        rest.strip_prefix(kw)
            .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
    })
}

fn is_ftl_block_opener(t: &str) -> bool {
    if (t.starts_with("<#assign") || t.starts_with("<#local") || t.starts_with("<#global")) && !t.contains('=') {
        return true;
    }
    ["<#if", "<#list", "<#macro", "<#function", "<#switch", "<#attempt", "<#compress", "<#escape"]
        .iter()
        .any(|p| t.starts_with(p))
}

fn is_html_opener(t: &str) -> bool {
    if !t.starts_with('<') {
        return false;
    }
    if ["</", "<#", "[#", "<@", "<!", "<?"].iter().any(|p| t.starts_with(p)) {
        return false;
    }
    if t.ends_with("/>") {
        return false;
    }
    let cs: Vec<char> = t.chars().collect();
    let tag_name: Option<String> = parse_tag_name(&cs, 1).map(|end| cs[1..end].iter().collect());
    let normalized = tag_name
        .as_ref()
        .filter(|n| !n.starts_with("${"))
        .map(|n| n.to_ascii_lowercase());
    if let Some(n) = normalized {
        if INLINE_HTML_TAGS.contains(&n.as_str()) {
            if let Some(gt) = cs.iter().position(|&c| c == '>') {
                let after: Vec<char> = cs[gt + 1..].to_vec();
                let pat = format!("</{n}");
                if let Some(pos) = find_sub(&after, &pat) {
                    let next = after.get(pos + pat.chars().count());
                    if next.map_or(true, |c| !is_word_char(*c)) {
                        return false;
                    }
                }
            }
            return true;
        }
    }
    true
}

fn is_macro_opener(t: &str) -> bool {
    if t.contains("/>") || t.contains("</@") {
        return false;
    }
    let Some(rest) = t.strip_prefix("<@") else {
        return false;
    };
    let cs: Vec<char> = rest.chars().collect();
    parse_ftl_name(&cs, 0).is_some()
}

fn is_macro_closing(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("</@") else {
        return false;
    };
    let cs: Vec<char> = rest.chars().collect();
    let Some(end) = parse_ftl_name(&cs, 0) else {
        return false;
    };
    cs.get(end) == Some(&'>')
}

fn is_inline_assign_block(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    let Some(p) = find_sub(&cs, "<#assign") else {
        return false;
    };
    let after_kw = p + 8;
    if after_kw < cs.len() && is_word_char(cs[after_kw]) {
        return false;
    }
    let Some(gt) = cs.iter().skip(after_kw).position(|&c| c == '>') else {
        return false;
    };
    let from = after_kw + gt + 1;
    find_sub(&cs[from..], "</#assign>").is_some()
}

fn is_inline_ftl_block(t: &str) -> bool {
    t.starts_with("<#") && t.contains("</#")
}

fn is_inline_html_block(t: &str) -> bool {
    if !t.starts_with('<') {
        return false;
    }
    if ["</", "<#", "<@", "<!", "<?"].iter().any(|p| t.starts_with(p)) {
        return false;
    }
    let cs: Vec<char> = t.chars().collect();
    if cs.first() != Some(&'<') {
        return false;
    }
    let Some(name_end) = parse_tag_name(&cs, 1) else {
        return false;
    };
    match cs.get(name_end) {
        Some(c) if c.is_whitespace() || *c == '>' => {}
        _ => return false,
    }
    let tag: Vec<char> = cs[1..name_end].to_vec();
    let Some(gt) = cs.iter().position(|&c| c == '>') else {
        return false;
    };
    let rest = &cs[gt + 1..];
    let mut i = 0;
    while i + 1 < rest.len() {
        if rest[i] == '<' && rest[i + 1] == '/' {
            let mut j = i + 2;
            while j < rest.len() && rest[j].is_whitespace() {
                j += 1;
            }
            if rest[j..].starts_with(&tag) {
                let mut k = j + tag.len();
                while k < rest.len() && rest[k].is_whitespace() {
                    k += 1;
                }
                if rest.get(k) == Some(&'>') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn is_inline_macro_block(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i + 1 < cs.len() {
        if cs[i] == '<' && cs[i + 1] == '@' {
            if let Some(name_end) = parse_ftl_name(&cs, i + 2) {
                let boundary = cs.get(name_end).map_or(true, |c| !is_word_char(*c));
                if boundary {
                    let name: Vec<char> = cs[i + 2..name_end].to_vec();
                    if let Some(gt_rel) = cs[name_end..].iter().position(|&c| c == '>') {
                        let mut k = name_end + gt_rel + 1;
                        while k + 2 < cs.len() {
                            if cs[k] == '<' && cs[k + 1] == '/' && cs[k + 2] == '@' {
                                let n2 = k + 3;
                                if cs[n2..].starts_with(&name) && cs.get(n2 + name.len()) == Some(&'>') {
                                    return true;
                                }
                            }
                            k += 1;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn is_self_closing_macro_line(t: &str) -> bool {
    t.starts_with("<@") && t.ends_with("/>") && !t.contains("</@")
}

fn is_inline_line(t: &str) -> bool {
    is_inline_assign_block(t)
        || is_inline_ftl_block(t)
        || is_inline_html_block(t)
        || is_inline_macro_block(t)
        || is_self_closing_macro_line(t)
}

fn contains_html_tag(cs: &[char]) -> bool {
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '<' {
            let mut j = i + 1;
            if cs.get(j) == Some(&'/') {
                j += 1;
            }
            if parse_tag_name(cs, j).is_some() {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn push_piece(trimmed: &[char], parts: &mut Vec<String>, start: &mut usize, last_breakable: &mut isize, end_index: usize) {
    let end = end_index.min(trimmed.len().saturating_sub(1));
    let piece: String = trimmed[*start..=end].iter().collect();
    let piece = piece.trim();
    if !piece.is_empty() {
        parts.push(piece.to_string());
    }
    *start = end + 1;
    while *start < trimmed.len() && trimmed[*start].is_whitespace() {
        *start += 1;
    }
    *last_breakable = -1;
}

/// Break a line longer than `print_width` at spaces outside tags/strings, or
/// between a tag and the next tag.
fn split_long_line(line: &str, print_width: usize) -> Vec<String> {
    let trimmed: Vec<char> = line.trim().chars().collect();
    if trimmed.len() <= print_width {
        return vec![line.trim().to_string()];
    }
    let contains_html = contains_html_tag(&trimmed);
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut last_breakable: isize = -1;
    let (mut in_single, mut in_double, mut in_tag) = (false, false, false);
    let len = trimmed.len();
    let mut i = 0usize;
    while i < len {
        let ch = trimmed[i];
        let prev = if i > 0 { Some(trimmed[i - 1]) } else { None };
        let escaped = prev == Some('\\');

        if !in_tag && !escaped && ch == '<' && !in_single && !in_double {
            in_tag = true;
        }
        if in_tag && !escaped {
            if ch == '"' && !in_single {
                in_double = !in_double;
            } else if ch == '\'' && !in_double {
                in_single = !in_single;
            }
        }
        if contains_html && !in_tag && !in_single && !in_double && ch.is_whitespace() {
            last_breakable = i as isize;
        }
        if in_tag && !in_single && !in_double && ch == '>' {
            in_tag = false;
            let mut j = i + 1;
            while j < len && trimmed[j].is_whitespace() {
                j += 1;
            }
            if j < len && trimmed[j] == '<' {
                push_piece(&trimmed, &mut parts, &mut start, &mut last_breakable, i);
                i = j;
                continue;
            }
            if contains_html {
                last_breakable = i as isize;
            }
        }
        if contains_html && (i + 1 - start) > print_width && last_breakable >= start as isize {
            let lb = last_breakable as usize;
            push_piece(&trimmed, &mut parts, &mut start, &mut last_breakable, lb);
            i = start;
            continue;
        }
        i += 1;
    }
    let tail: String = trimmed[start.min(len)..].iter().collect();
    let tail = tail.trim();
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }
    if parts.is_empty() {
        vec![trimmed.iter().collect()]
    } else {
        parts
    }
}

fn flush_pending(pending: &mut Option<Vec<String>>, logical: &mut Vec<String>, print_width: usize, force_split: bool) {
    let Some(parts) = pending.take() else {
        return;
    };
    let trimmed_parts: Vec<String> = parts.iter().map(|l| l.trim().to_string()).collect();
    let joined = trimmed_parts.join(" ");
    let should_join = !force_split && joined.trim_end().ends_with("/>");
    let targets: Vec<String> = if should_join { vec![joined] } else { trimmed_parts };
    for line in targets {
        let pieces = split_long_line(&line, print_width);
        if pieces.is_empty() {
            logical.push(String::new());
        } else {
            logical.extend(pieces);
        }
    }
}

/// Split/join physical lines into the logical lines the printer indents.
fn build_logical_lines(raw_lines: &[&str], print_width: usize) -> Vec<String> {
    let mut logical: Vec<String> = Vec::new();
    let mut pending: Option<Vec<String>> = None;
    for raw in raw_lines {
        let trimmed = raw.trim();
        if let Some(parts) = pending.as_mut() {
            parts.push(trimmed.to_string());
            if trimmed.ends_with('>') {
                let force_split = !trimmed.ends_with("/>");
                flush_pending(&mut pending, &mut logical, print_width, force_split);
            }
            continue;
        }
        if trimmed.is_empty() {
            logical.push(String::new());
            continue;
        }
        if trimmed.starts_with("<@") && !trimmed.ends_with('>') && !trimmed.contains("</@") {
            pending = Some(vec![trimmed.to_string()]);
            continue;
        }
        let pieces = split_long_line(trimmed, print_width);
        if pieces.is_empty() {
            logical.push(String::new());
        } else {
            logical.extend(pieces);
        }
    }
    flush_pending(&mut pending, &mut logical, print_width, true);
    logical
}

fn format_logical(logical: &[String], unit: &str, state: &mut FmtState) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for line in logical {
        let t = line.trim();
        if t.is_empty() {
            result.push(String::new());
            continue;
        }
        let cs: Vec<char> = t.chars().collect();
        let total_html_closings = count_html_closing_tags(&cs);
        let leading_html_closings = count_leading_html_closings(t);
        let html_closings_after = (total_html_closings - leading_html_closings).max(0);

        if is_inline_line(t) {
            let total = state.ftl + state.json + state.html + state.macros;
            result.push(format!("{}{}", unit.repeat(total.max(0) as usize), t));
            continue;
        }

        let json_close = t.starts_with('}') || t.starts_with(']');
        let json_open = t.ends_with('{') || t.ends_with('[');
        let self_closing = t.ends_with("/>");
        let is_case_line = is_case_like(t);
        let is_else_line = is_else_like(t);
        let ftl_close_line = is_ftl_closing_tag(t);
        let is_switch_opener = has_prefix_kw(t, "<#switch");
        let is_switch_closing = t.starts_with("</#switch>");
        let is_macro_closing_line = is_macro_closing(t) || t == "/>";
        let is_macro_opening = is_macro_opener(t);
        let is_html_opening = is_html_opener(t);

        // Pre-adjustments: dedent for the printed line.
        if is_switch_closing && !state.switch_stack.is_empty() {
            let had_case = state.switch_stack.pop().unwrap_or(false);
            if had_case && state.ftl > 0 {
                state.ftl -= 1;
            }
        }
        if ftl_close_line && state.ftl > 0 {
            state.ftl -= 1;
        }
        if is_else_line && state.ftl > 0 {
            state.ftl -= 1;
        }
        if is_case_line && state.ftl > 0 && state.switch_stack.last().copied().unwrap_or(false) {
            state.ftl -= 1;
        }
        if json_close && state.json > 0 {
            state.json -= 1;
        }
        if leading_html_closings > 0 && state.html > 0 {
            let dec = leading_html_closings.min(state.html);
            state.html -= dec;
            state.pending_html_multiline = (state.pending_html_multiline - dec).max(0);
        }
        if is_macro_closing_line && state.macros > 0 {
            state.macros -= 1;
        }

        let total = state.ftl + state.json + state.html + state.macros;
        result.push(format!("{}{}", unit.repeat(total.max(0) as usize), t));

        // Post-adjustments: depth for the following lines.
        if json_open {
            state.json += 1;
        }
        if is_ftl_block_opener(t) && !self_closing {
            state.ftl += 1;
        }
        if (is_else_line || is_case_line) && !self_closing {
            state.ftl += 1;
        }
        if is_switch_opener && !self_closing {
            state.switch_stack.push(false);
        }
        if is_case_line {
            if let Some(last) = state.switch_stack.last_mut() {
                *last = true;
            }
        }
        if is_html_opening {
            state.html += 1;
            if !t.ends_with("/>") {
                state.pending_html_multiline += 1;
            }
        }
        if is_macro_opening {
            state.macros += 1;
        }
        if html_closings_after > 0 {
            let dec = html_closings_after.min(state.html);
            state.html -= dec;
            state.pending_html_multiline = (state.pending_html_multiline - dec).max(0);
        }
        if state.pending_html_multiline > 0 && !t.starts_with('<') && t.ends_with("/>") {
            state.pending_html_multiline -= 1;
            if self_closing && state.html > 0 {
                state.html -= 1;
            }
        }
    }
    result
}

fn format_unit(options: &FormatOptions) -> String {
    if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 8) as usize)
    } else {
        "\t".to_string()
    }
}

/// Format the whole document (or the selected lines) in the Prettier style of
/// prettier-plugin-freemarker. Output uses `\n` line endings.
/// Lines inside `<pre>` / `<textarea>` keep their exact bytes (whitespace is
/// significant there). We swap them for short unique placeholders so the
/// formatter cannot re-indent or reflow them, then restore them verbatim.
fn protect_verbatim_lines(raw: &[&str]) -> (Vec<String>, Vec<Option<String>>) {
    let mut placeholders = Vec::with_capacity(raw.len());
    let mut saved: Vec<Option<String>> = vec![None; raw.len()];
    let mut close_tag: Option<String> = None;
    for (idx, line) in raw.iter().enumerate() {
        if let Some(close) = &close_tag {
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
            if line.to_ascii_lowercase().contains(close) {
                close_tag = None;
            }
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("<pre") && !lower.contains("</pre>") {
            close_tag = Some("</pre>".to_string());
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
        } else if lower.contains("<textarea") && !lower.contains("</textarea>") {
            close_tag = Some("</textarea>".to_string());
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
        } else {
            placeholders.push((*line).to_string());
        }
    }
    (placeholders, saved)
}

fn restore_verbatim_lines(out: String, saved: &[Option<String>], base: usize) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(out.len());
    for (row, line) in out.split('\n').enumerate() {
        if let Some(rest) = line.trim().strip_prefix("FMVERBATIM") {
            if let Ok(idx) = rest.parse::<usize>() {
                if let Some(Some(original)) = saved.get(base + idx) {
                    if row > 0 {
                        result.push('\n');
                    }
                    result.push_str(original);
                    continue;
                }
            }
        }
        if row > 0 {
            result.push('\n');
        }
        let _ = write!(result, "{line}");
    }
    result
}

fn format_edits(text: &str, range: Option<EditorRange>, options: &FormatOptions, width: usize) -> Vec<TextEdit> {
    let unit = format_unit(options);
    let original: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let (protected_raw, saved) = protect_verbatim_lines(&original);
    let raw: Vec<&str> = protected_raw.iter().map(String::as_str).collect();
    let n = raw.len();

    let (l0, l1) = match range {
        Some(r) => {
            let l0 = (r.start.line as usize).min(n - 1);
            let mut l1 = (r.end.line as usize).min(n - 1);
            if l1 > l0 && r.end.character == 0 {
                l1 -= 1;
            }
            (l0, l1)
        }
        None => (0, n - 1),
    };
    if l0 > l1 {
        return Vec::new();
    }

    let mut starts = Vec::with_capacity(n);
    let mut offset = 0usize;
    for line in text.split('\n') {
        starts.push(offset);
        offset += line.len() + 1;
    }

    let (span_start, span_end, replacement) = if l0 == 0 && l1 == n - 1 {
        let logical = build_logical_lines(&raw, width);
        let mut state = FmtState::default();
        let out = format_logical(&logical, &unit, &mut state).join("\n");
        let out = restore_verbatim_lines(out, &saved, 0);
        (0usize, text.len(), out)
    } else {
        // Run the formatter over the prefix to get the nesting state at l0.
        let prefix = build_logical_lines(&raw[..l0], width);
        let mut state = FmtState::default();
        let _ = format_logical(&prefix, &unit, &mut state);
        let slice = build_logical_lines(&raw[l0..=l1], width);
        let out = format_logical(&slice, &unit, &mut state).join("\n");
        let out = restore_verbatim_lines(out, &saved, l0);
        let start = starts[l0];
        if l1 + 1 < n {
            (start, starts[l1 + 1], format!("{out}\n"))
        } else {
            (start, text.len(), out)
        }
    };
    if text[span_start..span_end] == replacement {
        return Vec::new();
    }
    vec![TextEdit {
        range: EditorRange::new(position(text, span_start), position(text, span_end)),
        text: replacement,
    }]
}

/// Byte range of the identifier-like word at `offset` (or touching it).
fn word_at(text: &str, offset_at: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    if offset_at > b.len() {
        return None;
    }
    let mut start = offset_at;
    while start > 0 && is_ident(b[start - 1]) {
        start -= 1;
    }
    let mut end = offset_at;
    while end < b.len() && is_ident(b[end]) {
        end += 1;
    }
    (start < end).then_some((start, end))
}

/// Find the header `<#macro name ...>` (or function/assign/global/local) of a
/// declaration named `name` in the same document; byte range of the header.
fn find_decl_header(text: &str, name: &str) -> Option<(usize, usize)> {
    for kw in ["macro", "function", "assign", "global", "local"] {
        let pat = format!("<#{kw}");
        let mut from = 0;
        while let Some(pos) = text[from..].find(&pat) {
            let at = from + pos;
            let after_kw = at + pat.len();
            if text.as_bytes().get(after_kw).is_some_and(|c| c.is_ascii_whitespace()) {
                let rest = text[after_kw..].trim_start();
                if let Some(after_name) = rest.strip_prefix(name) {
                    let whole = after_name.as_bytes().first().map_or(true, |c| !is_ident(*c));
                    if whole {
                        if let Some(gt) = text[at..].find('>') {
                            return Some((at, at + gt + 1));
                        }
                    }
                }
            }
            from = at + pat.len();
        }
    }
    None
}

// ---- Cross-file navigation (import / include) ------------------------------------

/// A quoted template path inside `<#include "...">` or `<#import "... as ns">`.
#[derive(Debug, PartialEq)]
struct TemplateRef {
    /// Byte range of the quoted literal, including the quotes.
    literal: Range<usize>,
    /// Byte range of the whole directive tag (`<#import "x" as ns>`).
    tag: Range<usize>,
    /// The path text without the quotes.
    path: String,
    /// `(alias, alias_range)` for `<#import "x" as ns>`.
    alias: Option<(String, Range<usize>)>,
}

/// Scan import/include (and namespace) directives for their template paths.
fn scan_template_refs(text: &str) -> Vec<TemplateRef> {
    let (tags, comments) = scan_tags(text);
    let mut out = Vec::new();
    for tag in tags {
        if tag.closing || !matches!(tag.name.as_str(), "include" | "import" | "namespace") {
            continue;
        }
        if in_comment(tag.range.start, &comments) {
            continue;
        }
        let Some(arg) = tag.argument else { continue };
        let raw = &text[arg.clone()];
        let Some(quote_rel) = raw.find(|c| c == '"' || c == '\'') else { continue };
        let quote = raw.as_bytes()[quote_rel];
        let body_start = quote_rel + 1;
        let Some(close_rel) = raw[body_start..].find(quote as char).map(|p| body_start + p) else {
            continue;
        };
        let literal = (arg.start + quote_rel)..(arg.start + close_rel + 1);
        let path = raw[body_start..close_rel].to_string();
        let mut alias = None;
        if tag.name == "import" {
            let tail = &raw[close_rel + 1..];
            if let Some(p) = tail.find("as") {
                let after = &tail[p + 2..];
                let lead = after.len() - after.trim_start().len();
                let after = after.trim_start();
                let len = after.bytes().take_while(|c| is_ident(*c)).count();
                if len > 0 {
                    let start = arg.start + close_rel + 1 + p + 2 + lead;
                    alias = Some((after[..len].to_string(), start..(start + len)));
                }
            }
        }
        out.push(TemplateRef { tag: tag.range.clone(), literal, path, alias });
    }
    out
}

/// `alias` → template path from `<#import "path" as alias>`; later imports
/// shadow earlier ones, so callers should search from the back.
fn import_map(text: &str) -> Vec<(String, String)> {
    scan_template_refs(text)
        .into_iter()
        .filter_map(|r| r.alias.map(|(a, _)| (a, r.path)))
        .collect()
}

/// Directory part of an absolute path (either separator style).
fn parent_dir(path: &str) -> Option<&str> {
    path.rfind(['/', '\\']).map(|at| &path[..at])
}

/// Join a base directory and a template-relative path with `/`.
fn join_path(dir: &str, rel: &str) -> String {
    if rel.starts_with('/') {
        return rel.replace('\\', "/");
    }
    format!("{}/{}", dir.trim_end_matches(['/', '\\']), rel.replace('\\', "/"))
}

/// The open project containing `doc_path`, if any. Needs `project.read`.
fn project_of(doc_path: &str) -> Option<Project> {
    openidea_plugin::host::project_of(doc_path)
}

/// Resolve a template path against the document directory, then the project
/// root, reading the first candidate that exists. Returns `(path, text)`.
fn read_template(doc_path: &str, rel: &str) -> Option<(String, String)> {
    if rel.is_empty() || rel.len() > 512 {
        return None;
    }
    let project = project_of(doc_path)?;
    let root = project.root().ok();
    let mut candidates: Vec<String> = Vec::new();
    if let Some(dir) = parent_dir(doc_path) {
        candidates.push(join_path(dir, rel));
    }
    if let Some(root) = &root {
        candidates.push(join_path(root, rel));
    }
    for candidate in candidates {
        if project.exists(&candidate) == Ok(true) {
            if let Ok(text) = project.read_file(&candidate) {
                if text.len() <= MAX_SYNTAX_BYTES {
                    return Some((candidate, text));
                }
            }
        }
    }
    None
}

/// The path `alias` is imported from, if this document imports it.
fn alias_to_path(text: &str, alias: &str) -> Option<String> {
    import_map(text).into_iter().rev().find(|(a, _)| a == alias).map(|(_, p)| p)
}

/// Completion items for template paths inside `<#include>` / `<#import>`.
fn template_path_items(doc_path: &str, prefix: &str) -> Vec<CompletionItem> {
    let Some(project) = project_of(doc_path) else {
        return Vec::new();
    };
    let mut files: Vec<String> = Vec::new();
    for glob in ["**/*.ftl", "**/*.ftlh", "**/*.ftl.html"] {
        if let Ok(list) = project.find_files(glob, 50) {
            files.extend(list);
        }
    }
    files.sort();
    files.dedup();
    let base = parent_dir(doc_path).map(|d| format!("{}/", d.trim_end_matches(['/', '\\'])));
    files
        .into_iter()
        .filter(|f| {
            let tail = base.as_deref().and_then(|b| f.strip_prefix(b)).unwrap_or(f);
            tail.starts_with(prefix)
        })
        .map(|f| {
            let tail = base.as_deref().and_then(|b| f.strip_prefix(b)).unwrap_or(&f);
            let mut item = CompletionItem::new(tail, CompletionKind::File);
            item.detail = Some(f.clone());
            item.insert_text = tail.to_string();
            item
        })
        .collect()
}

/// Completion items for the macros and functions of another template.
fn lib_completion_items(lib_text: &str) -> Vec<CompletionItem> {
    let (tags, _) = scan_tags(lib_text);
    let mut out: Vec<CompletionItem> = Vec::new();
    for tag in tags {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") {
            continue;
        }
        let Some(arg) = tag.argument else { continue };
        let raw = lib_text[arg.clone()].trim_start();
        let (name, rest) = match raw.find(|c: char| c.is_whitespace() || c == '(') {
            Some(at) => (&raw[..at], raw[at..].trim()),
            None => (raw, ""),
        };
        if name.is_empty() || !name.bytes().all(is_ident) {
            continue;
        }
        let kind = if tag.name == "macro" { CompletionKind::Method } else { CompletionKind::Function };
        let detail = if rest.is_empty() {
            format!("<@{}>", name)
        } else if rest.starts_with('(') {
            format!("<@{}{}", name, rest)
        } else {
            format!("<@{}({})>", name, rest.replace(' ', ""))
        };
        if out.iter().any(|i| i.label == name) {
            continue;
        }
        let mut item = CompletionItem::new(name, kind);
        item.detail = Some(detail);
        out.push(item);
    }
    out
}

/// Cross-file completions: template paths inside include/import literals and
/// members of an imported namespace (`<@ns.` / `${ns.`). Empty when the
/// context is not cross-file or the project is unavailable.
fn cross_file_completions(doc_path: &str, text: &str, offset_at: usize) -> Vec<CompletionItem> {
    if offset_at > text.len() {
        return Vec::new();
    }
    // Inside (or right after the open quote of) a template path literal.
    let b = text.as_bytes();
    if let Some(quote_pos) = (0..offset_at.min(b.len())).rev().find(|&i| b[i] == b'"' || b[i] == b'\'') {
        // The quote opens a path when the enclosing directive is include/import.
        let head = &text[..quote_pos];
        let directive_at = head
            .rfind("<#include")
            .into_iter()
            .chain(head.rfind("<#import"))
            .chain(head.rfind("<#namespace"))
            .max();
        if let Some(at) = directive_at {
            if !text[at..quote_pos].contains('>') {
                let prefix = &text[quote_pos + 1..offset_at];
                return template_path_items(doc_path, prefix);
            }
        }
    }
    // `<@ns.` / `${ns.` — members of an imported namespace.
    let before = &text[..offset_at];
    if before.ends_with('.') {
        let head = &before[..before.len() - 1];
        if let Some((a_start, a_end)) = word_at(head, head.len()) {
            let alias = &head[a_start..a_end];
            if let Some(path) = alias_to_path(text, alias) {
                if let Some((_, lib_text)) = read_template(doc_path, &path) {
                    let typed = {
                        let s = (0..offset_at).rev().take_while(|&i| is_ident(b[i])).count();
                        let at = offset_at - s;
                        &text[at..offset_at]
                    };
                    return lib_completion_items(&lib_text)
                        .into_iter()
                        .filter(|i| i.label.starts_with(typed))
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

fn directive_doc(name: &str) -> Option<&'static str> {
    let base = name.strip_prefix("end").unwrap_or(name);
    Some(match base {
        "if" => "**`<#if condition>` … `</#if>`**\n\n条件为真时输出块内内容；可配合 `<#elseif condition>`、`<#else>`。",
        "elseif" => "**`<#elseif condition>`**\n\n在前面的条件都不成立时再判断一次。",
        "else" => "**`<#else>`**\n\n前面的条件都不成立时执行的分支。",
        "list" => "**`<#list sequence as item>` … `</#list>`**\n\n遍历序列或集合。可写成 `as item, index` 同时取循环变量；`<#sep>` 输出分隔符，`<#break>` 提前结束。",
        "sep" => "**`<#sep>` … `</#sep>`**\n\n在 `<#list>` 迭代中，除最后一次外每次输出之间插入的内容。",
        "macro" => "**`<#macro name(param1, param2)>` … `</#macro>`**\n\n定义自定义指令。调用：`<@name param1=... />`，或带嵌套内容 `<@name>…</@name>`（宏内用 `<#nested>`）。",
        "function" => "**`<#function name(args)>` … `</#function>`**\n\n定义函数，用 `<#return value>` 返回结果，在表达式中调用 `${name(args)}`。",
        "assign" => "**`<#assign name = expression>`**\n\n在当前命名空间创建或替换变量。也可用块形式 `<#assign name>…</#assign>`。",
        "global" => "**`<#global name = expression>`**\n\n类似 `assign`，但变量对整个环境（所有命名空间）可见。",
        "local" => "**`<#local name = expression>`**\n\n在宏/函数内部创建局部变量。",
        "include" => "**`<#include \"path.ftl\">`**\n\n在当前输出位置插入另一个模板的输出。",
        "import" => "**`<#import \"lib.ftl\" as ns>`**\n\n导入另一个模板的命名空间，用 `ns.macroName` / `ns.var` 访问其中的宏和变量。",
        "namespace" => "**`<#namespace name = \"lib.ftl\">`**\n\n为模板创建新的命名空间。",
        "nested" => "**`<#nested>`**\n\n在宏定义内执行调用方传入的嵌套内容（`<@macro>…</@macro>` 之间的部分）。",
        "return" => "**`<#return value>`**\n\n从 `<#function>`（或宏）返回；表达式省略时返回空值。",
        "break" => "**`<#break>`**\n\n结束当前 `<#list>` 迭代。",
        "continue" => "**`<#continue>`**\n\n跳过当前迭代，进入下一次。",
        "compress" => "**`<#compress>` … `</#compress>`**\n\n去除块内多余的空白和换行。",
        "attempt" => "**`<#attempt>` … `<#recover>` … `</#attempt>`**\n\n异常处理：`attempt` 块出错时执行 `recover` 块。",
        "recover" => "**`<#recover>`**\n\n`<#attempt>` 失败时执行的分支。",
        "switch" => "**`<#switch value>` … `<#case v>` … `<#default>` … `</#switch>`**\n\n多分支选择。",
        "case" => "**`<#case value>`**\n\n`<#switch>` 的一个分支。",
        "setting" => "**`<#setting name=value>`**\n\n在模板内设置 `locale`、`number_format`、`boolean_format` 等。",
        "ftl" => "**`<#ftl output_format=\"HTML\">`**\n\n模板文件头设置，指定 `output_format`、`encoding` 等。",
        "outputFormat" => "**`<#outputFormat \"HTML\">`**\n\n设置之后输出的转义/输出格式。",
        "stop" => "**`<#stop reason>`**\n\n中止模板处理并报错，`reason` 显示在错误信息中。",
        "flush" => "**`<#flush>`**\n\n刷新输出缓冲，使已生成的内容立即发送。",
        "escape" => "**`<#escape x as ...>` … `</#escape>`**\n\n转义其内部的所有插值，如 `<#escape x as x?html>`。",
        "noescape" => "**`<#noescape>`**\n\n在 `<#escape>` 块内临时关闭转义。",
        "noparse" => "**`<#noparse>` … `</#noparse>`**\n\n原样输出块内内容，不解析其中的 FreeMarker 语法。",
        "items" => "**`<#items as item>` … `</#items>`**\n\n用于 `<#list>` 内部的分段迭代块。",
        _ => return None,
    })
}

fn builtin_doc(name: &str) -> Option<&'static str> {
    Some(match name {
        "size" | "length" => "**`?size`** — 序列、映射或字符串的元素个数（`length` 是旧别名）。",
        "upper_case" => "**`?upper_case`** — 将字符串转为大写。",
        "lower_case" => "**`?lower_case`** — 将字符串转为小写。",
        "cap_first" => "**`?cap_first`** — 把字符串第一个字母转成大写。",
        "uncap_first" => "**`?uncap_first`** — 把字符串第一个字母转成小写。",
        "capitalize" => "**`?capitalize`** — 每个单词首字母大写，其余小写。",
        "trim" => "**`?trim`** — 去掉字符串两端的空白。",
        "starts_with" => "**`?starts_with(prefix)`** — 字符串是否以指定前缀开头（布尔值）。",
        "ends_with" => "**`?ends_with(suffix)`** — 字符串是否以指定后缀结尾（布尔值）。",
        "contains" => "**`?contains(substring)`** — 字符串是否包含指定子串（布尔值）。",
        "index_of" => "**`?index_of(substring, start?)`** — 子串第一次出现的位置，找不到返回 -1。",
        "last_index_of" => "**`?last_index_of(substring)`** — 子串最后一次出现的位置，找不到返回 -1。",
        "split" => "**`?split(separator)`** — 按分隔符把字符串拆成序列。",
        "join" => "**`?join(separator)`** — 用分隔符把序列各元素连接成字符串。",
        "replace" => "**`?replace(from, to)`** — 把字符串里的 `from` 全部替换为 `to`。",
        "substring" => "**`?substring(from, to?)`** — 截取字符串的一部分。",
        "default" => "**`?default(value)`** — 值为缺失或空时返回 `value`。",
        "exists" => "**`?exists`** — 变量是否存在（布尔值）。",
        "has_content" => "**`?has_content`** — 值存在且非空（非空字符串、非空序列等，布尔值）。",
        "is_string" => "**`?is_string`** — 值是否为字符串。",
        "is_number" => "**`?is_number`** — 值是否为数字。",
        "is_boolean" => "**`?is_boolean`** — 值是否为布尔值。",
        "is_sequence" => "**`?is_sequence`** — 值是否为序列。",
        "is_hash" => "**`?is_hash`** — 值是否为映射（哈希）。",
        "is_date" => "**`?is_date`** / **`?is_datetime`** / **`?is_time`** — 值是否为日期/日期时间/时间。",
        "is_macro" => "**`?is_macro`** — 值是否为宏（自定义指令）。",
        "is_method" => "**`?is_method`** — 值是否为方法。",
        "is_null" => "**`?is_null`** — 值是否为 null。",
        "string" => "**`?string`** — 按当前格式设置把值转为字符串；可带格式参数。",
        "number" => "**`?number`** — 把字符串解析成数字。",
        "date" => "**`?date`** — 把值转成日期（可带格式）。",
        "datetime" => "**`?datetime`** — 把值转成日期时间（可带格式）。",
        "time" => "**`?time`** — 把值转成时间（可带格式）。",
        "boolean" => "**`?boolean`** — 把值转成布尔值。",
        "c" => "**`?c`** — 计算机语言格式输出（数字不带分组，日期用 ISO 形式）。",
        "html" => "**`?html`** — HTML 转义（`<`、`>`、`&`、引号等）。",
        "xml" => "**`?xml`** — XML 转义。",
        "url" => "**`?url`** — URL 编码。",
        "json_string" => "**`?json_string`** — 输出带引号的 JSON 字符串字面量。",
        "seq_contains" => "**`?seq_contains(value)`** — 序列是否包含某元素。",
        "seq_index_of" => "**`?seq_index_of(value)`** — 元素在序列中第一次出现的位置。",
        "sort" => "**`?sort`** — 对序列排序后返回新序列。",
        "sort_by" => "**`?sort_by(subVariable)`** — 按元素的某个子变量排序。",
        "reverse" => "**`?reverse`** — 反转序列。",
        "first" => "**`?first`** — 序列的第一个元素。",
        "last" => "**`?last`** — 序列的最后一个元素。",
        "min" => "**`?min`** — 序列中的最小值。",
        "max" => "**`?max`** — 序列中的最大值。",
        "round" => "**`?round`** — 四舍五入取整。",
        "floor" => "**`?floor`** — 向下取整。",
        "ceil" => "**`?ceil`** — 向上取整。",
        "abs" => "**`?abs`** — 绝对值。",
        "int" => "**`?int`** — 取整数部分。",
        "keys" => "**`?keys`** — 映射的所有键组成的序列。",
        "values" => "**`?values`** — 映射的所有值组成的序列。",
        "eval" => "**`?eval`** — 把字符串作为 FreeMarker 表达式求值。",
        "interpret" => "**`?interpret`** — 把字符串作为模板解析。",
        "new" => "**`?new`** — 实例化一个 Java 类（如 `?new()`）。",
        "chunk" => "**`?chunk(size)`** — 把序列按固定长度分块。",
        "filter" => "**`?filter(predicate)`** — 按条件过滤序列。",
        "map" => "**`?map(transformer)`** — 对序列每个元素做变换。",
        "word_wrap" => "**`?word_wrap(width)`** — 按宽度折行。",
        "matches" => "**`?matches(regex)`** — 用正则表达式匹配字符串。",
        "then" => "**`?then(a, b)`** — 类似三元表达式：布尔为真取 `a`，否则取 `b`。",
        "number_to_date" => "**`?number_to_date`** — 数字转日期。",
        "number_to_datetime" => "**`?number_to_datetime`** — 数字转日期时间。",
        "number_to_time" => "**`?number_to_time`** — 数字转时间。",
        _ => return None,
    })
}

// ---- Rename (plugin API 1.21) and file actions ------------------------------------

use openidea_plugin::file_actions::{FileAction, FileOperation, FileActions};
use openidea_plugin::providers::PrepareRename;
use openidea_plugin::RenameProvider;

/// Whether every byte of `name` can appear in an identifier.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_ident) && !name.as_bytes()[0].is_ascii_digit()
}

/// Edits replacing every whole-word occurrence of `name` in `text` that is not
/// a member access (not preceded by `.`) and not already the new name.
fn rename_word_edits(text: &str, name: &str, new_name: &str) -> Vec<TextEdit> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(name) {
        let at = from + pos;
        from = at + name.len();
        let end = at + name.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        let boundary_after = end == b.len() || !is_ident(b[end]);
        if !boundary_before || !boundary_after {
            continue;
        }
        if at > 0 && b[at - 1] == b'.' {
            continue; // member access `x.name`, not this symbol
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        });
    }
    out
}

/// Edits replacing every `alias.` member-access prefix with `new_alias.`.
fn rename_alias_edits(text: &str, alias: &str, new_alias: &str, skip: Range<usize>) -> Vec<TextEdit> {
    let b = text.as_bytes();
    let pat = format!("{alias}.");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(&pat) {
        let at = from + pos;
        from = at + pat.len();
        let end = at + alias.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        if !boundary_before || (skip.start <= at && at < skip.end) {
            continue;
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_alias.to_string(),
        });
    }
    out
}

impl RenameProvider for FreeMarker {
    /// Names a renameable symbol at `at`: a macro/function/assignment declared
    /// here, a macro call site, an import alias, or a namespace member.
    fn prepare_rename(&mut self, doc: &Document, at: Position) -> Option<PrepareRename> {
        if doc.language != "freemarker" || doc.text.len() > 128 << 10 {
            return None;
        }
        let offset_at = offset(&doc.text, at)?;
        let (start, end) = word_at(&doc.text, offset_at)?;
        let name = &doc.text[start..end];
        if !valid_name(name) {
            return None;
        }
        let before = &doc.text[..start];
        if before.ends_with('?') || before.ends_with("<#") || before.ends_with("</#") {
            return None; // built-ins and directives are not renameable
        }
        if before.ends_with('.') {
            // `ns.member`: the member lives in the imported template.
            let head = &before[..before.len() - 1];
            let (a0, a1) = word_at(head, head.len())?;
            let alias = &head[a0..a1];
            let path = alias_to_path(&doc.text, alias)?;
            let (_, lib) = read_template(&doc.path, &path)?;
            find_decl_header(&lib, name)?;
        } else if find_decl_header(&doc.text, name).is_none() && alias_to_path(&doc.text, name).is_none() {
            return None;
        }
        let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
        Some(PrepareRename { range, placeholder: Some(name.to_string()) })
    }

    /// Cross-file rename: a same-document symbol renames every whole-word
    /// occurrence here; an import alias renames the directive and every
    /// `alias.` use; a namespace member renames the declaration, its call
    /// sites in the imported template, and every `ns.member` use here.
    fn rename(&mut self, doc: &Document, at: Position, new_name: &str) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        if doc.language != "freemarker" || doc.text.len() > 128 << 10 {
            return Ok(Vec::new());
        }
        if !valid_name(new_name) {
            return Err(Error::Invalid(format!("`{new_name}` 不是合法的 FreeMarker 标识符")));
        }
        let Some(offset_at) = offset(&doc.text, at) else { return Ok(Vec::new()) };
        let Some((start, end)) = word_at(&doc.text, offset_at) else { return Ok(Vec::new()) };
        let name = doc.text[start..end].to_string();
        if name == new_name {
            return Ok(Vec::new());
        }
        let before = &doc.text[..start];

        // `ns.member` — rename inside the imported template and every
        // `ns.member` use in the importing document.
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            let Some((a0, a1)) = word_at(head, head.len()) else { return Ok(Vec::new()) };
            let alias = &head[a0..a1];
            let Some(path) = alias_to_path(&doc.text, alias) else { return Ok(Vec::new()) };
            let Some((abs, lib)) = read_template(&doc.path, &path) else { return Ok(Vec::new()) };
            let lib_edits = rename_word_edits(&lib, &name, new_name);
            if lib_edits.is_empty() {
                return Ok(Vec::new());
            }
            let doc_edits = rename_alias_member_edits(&doc.text, alias, &name, new_name);
            return Ok(vec![(abs, lib_edits), (doc.path.clone(), doc_edits)]);
        }

        // Import alias — rename the directive's alias and all `alias.` uses.
        if find_decl_header(&doc.text, &name).is_none() {
            if let Some((alias_range, tag_range)) = import_alias_range(&doc.text, &name) {
                let mut edits = vec![TextEdit {
                    range: EditorRange::new(position(&doc.text, alias_range.start), position(&doc.text, alias_range.end)),
                    text: new_name.to_string(),
                }];
                edits.extend(rename_alias_edits(&doc.text, &name, new_name, tag_range));
                return Ok(vec![(doc.path.clone(), edits)]);
            }
        }

        // Same-document symbol: every whole-word occurrence.
        let edits = rename_word_edits(&doc.text, &name, new_name);
        Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] })
    }
}

/// Edits replacing every `alias.member` occurrence with `alias.new_name`.
fn rename_alias_member_edits(text: &str, alias: &str, member: &str, new_member: &str) -> Vec<TextEdit> {
    let pat = format!("{alias}.{member}");
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(&pat) {
        let at = from + pos;
        from = at + pat.len();
        let member_start = at + alias.len() + 1;
        let member_end = member_start + member.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        let boundary_after = member_end == b.len() || !is_ident(b[member_end]);
        if !boundary_before || !boundary_after {
            continue;
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, member_start), position(text, member_end)),
            text: new_member.to_string(),
        });
    }
    out
}

/// The alias range and whole-tag range of the `<#import ... as alias>`
/// directive that binds `alias`, when this document imports it.
fn import_alias_range(text: &str, alias: &str) -> Option<(Range<usize>, Range<usize>)> {
    scan_template_refs(text).into_iter().find_map(|r| {
        r.alias.and_then(|(a, ar)| (a == alias).then(|| (ar, r.tag)))
    })
}

impl FileActions for FreeMarker {
    /// On a `<#macro name ...>` block header: offer to extract the block into
    /// its own template file. The edits are computed when the user picks the
    /// action, so the file layout is decided then, not when listing.
    fn file_actions(&mut self, doc: &Document, selection: EditorRange) -> Vec<FileAction> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let Some(sel_start) = offset(&doc.text, selection.start) else { return Vec::new() };
        let (tags, comments) = scan_tags(&doc.text);
        for tag in &tags {
            if tag.closing || tag.name != "macro" || !tag.range.contains(&sel_start) || in_comment(tag.range.start, &comments) {
                continue;
            }
            let Some(arg) = &tag.argument else { continue };
            let raw = doc.text[arg.clone()].trim_start();
            let name = raw.split(|c: char| c.is_whitespace() || c == '=' || c == '(').next().unwrap_or("");
            if !valid_name(name) {
                continue;
            }
            let Some(block) = block_range(&tags, tag) else { continue };
            return vec![FileAction {
                title: format!("FreeMarker: 提取宏 `{name}` 到独立文件 macros/{name}.ftl"),
                kind: Some("refactor".into()),
                preferred: false,
                operations: Vec::new(),
                edits: Vec::new(),
                open: None,
                data: Some(
                    serde_json::json!({ "name": name, "start": block.start, "end": block.end })
                        .to_string(),
                ),
            }];
        }
        Vec::new()
    }

    /// Creates `macros/<name>.ftl` with the macro block and replaces the block
    /// with `<#import "macros/<name>.ftl">` — without an alias the import
    /// merges into the current namespace, so every `<@name>` call site keeps
    /// working unchanged.
    fn resolve_file_action(&mut self, doc: &Document, action: FileAction) -> Result<FileAction, Error> {
        let Some(data) = &action.data else { return Ok(action) };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { return Ok(action) };
        let (Some(name), Some(s), Some(e)) = (
            v.get("name").and_then(|x| x.as_str()).map(str::to_owned),
            v.get("start").and_then(|x| x.as_u64()).map(|x| x as usize),
            v.get("end").and_then(|x| x.as_u64()).map(|x| x as usize),
        ) else {
            return Ok(action);
        };
        if e > doc.text.len() || s >= e || !valid_name(&name) {
            return Err(Error::Invalid("宏块定位失败，请重试".into()));
        }
        let block_text = doc.text[s..e].trim_end().to_string();
        let rel = format!("macros/{name}.ftl");
        let abs = match parent_dir(&doc.path) {
            Some(dir) => join_path(dir, &rel),
            None => return Err(Error::Invalid("文档不在项目目录内".into())),
        };
        let import = format!("<#import \"{rel}\">");
        let mut action = action;
        action.operations = vec![FileOperation::Create { path: abs.clone(), text: format!("{block_text}\n"), overwrite: false }];
        action.edits = vec![(doc.path.clone(), vec![TextEdit {
            range: EditorRange::new(position(&doc.text, s), position(&doc.text, e)),
            text: import,
        }])];
        action.open = Some(abs);
        action.data = None;
        Ok(action)
    }
}

/// Byte range of the whole block opened by `header` (a `<#macro>` tag),
/// including its closing tag. `None` for self-closing calls.
fn block_range(tags: &[Tag], header: &Tag) -> Option<Range<usize>> {
    let mut depth = 0i32;
    for tag in tags.iter().filter(|t| t.name == "macro" && t.range.start >= header.range.start) {
        if tag.closing {
            depth -= 1;
            if depth == 0 {
                return Some(header.range.start..tag.range.end);
            }
        } else {
            depth += 1;
        }
    }
    None
}

impl InlayHints for FreeMarker {
    fn inlay_hints(&mut self, doc: &Document, range: EditorRange) -> Vec<InlayHint> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        inlay_hints_at(&doc.text, range)
    }
}

impl SemanticTokens for FreeMarker {
    /// Fine-grained token colouring from the hand-written lexer, merged with
    /// the theme's TextMate grammar (semantic wins where they overlap).
    fn semantic_tokens(&mut self, doc: &Document) -> Vec<SemanticToken> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        lex(&doc.text)
            .into_iter()
            .filter_map(|t| {
                let kind = match t.kind {
                    Highlight::Tag | Highlight::Keyword => TokenKind::Keyword,
                    Highlight::Comment => TokenKind::Comment,
                    Highlight::String => TokenKind::String,
                    Highlight::Number => TokenKind::Number,
                    Highlight::Variable => TokenKind::Variable,
                    Highlight::FunctionCall => TokenKind::Function,
                    Highlight::Operator => TokenKind::Operator,
                    _ => return None,
                };
                Some(SemanticToken::new(
                    EditorRange::new(
                        position(&doc.text, t.range.start),
                        position(&doc.text, t.range.end),
                    ),
                    kind,
                ))
            })
            .take(65_536)
            .collect()
    }
}

openidea_plugin::register_plugin!(FreeMarker, providers, syntax, hover, diagnostics, language_features, injections, inlay_hints, semantic_tokens, rename, file_actions);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_delimiters() {
        let text = "<#-- c -->\n<#if user.active>\n${user.name?upper_case}\n</#if>";
        let tokens = lex(text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Comment));
        assert!(tokens.iter().any(|t| t.kind == Highlight::Keyword));
        assert!(tokens.iter().any(|t| t.kind == Highlight::FunctionCall));
        assert!(tokens.iter().any(|t| t.kind == Highlight::FunctionCall && text[t.range.clone()].contains("upper_case")));
        assert!(tokens.iter().any(|t| t.kind == Highlight::Variable && &text[t.range.clone()] == "name"));
    }

    #[test]
    fn strings_and_numbers() {
        let text = "<#assign x = 42><#if x == \"a'b\">ok</#if>";
        let tokens = lex(text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Number && &text[t.range.clone()] == "42"));
        assert!(tokens.iter().any(|t| t.kind == Highlight::String));
    }

    #[test]
    fn structure_and_folding() {
        let text = "<#macro box>\n  hi\n</#macro>";
        let (symbols, folds) = structure(text);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "box");
        assert!(folds.iter().any(|f| f.kind == FoldKind::Region));
    }

    #[test]
    fn comment_folding() {
        let text = "<#-- a\nb\nc -->";
        let (_, folds) = structure(text);
        assert!(folds.iter().any(|f| f.kind == FoldKind::Comment));
    }

    #[test]
    fn completion_directives() {
        let text = "<#i";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "if"), "{items:?}");
        assert!(items.iter().all(|i| i.label.starts_with("i")));
        assert!(items.iter().any(|i| i.snippet));
    }

    #[test]
    fn completion_builtins() {
        let text = "${user.name?up";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "upper_case"));
        assert!(!items.iter().any(|i| i.label == "if"));
    }

    #[test]
    fn no_completion_in_plain_text() {
        let text = "hello world";
        let items = completion_items(text, text.len(), true);
        assert!(items.is_empty());
    }

    fn doc(text: &str) -> Document {
        Document {
            path: "C:/proj/t.ftl".into(),
            language: "freemarker".into(),
            version: 0,
            text: text.into(),
        }
    }

    #[test]
    fn hover_knows_directives_and_builtins() {
        let text = "<#if user.active>${user.name?upper_case}</#if>";
        let mut p = FreeMarker;
        let at = text.find("if").unwrap();
        let h = p.hover(&doc(text), position(text, at)).expect("directive hover");
        assert!(h.markdown.contains("<#if"));
        assert!(h.markdown.contains("</#if>"));
        let up = text.find("upper_case").unwrap();
        let h = p.hover(&doc(text), position(text, up)).expect("builtin hover");
        assert!(h.markdown.contains("upper_case"));
        let v = text.find("active").unwrap();
        assert!(p.hover(&doc(text), position(text, v)).is_none());
    }

    #[test]
    fn hover_on_macro_call_shows_its_header() {
        let text = "<#macro box(w, h)>x</#macro>\n<@box w=1 h=2/>";
        let mut p = FreeMarker;
        let at = text.rfind("box").unwrap();
        let h = p.hover(&doc(text), position(text, at)).expect("macro hover");
        assert!(h.markdown.contains("<#macro box(w, h)>"));
    }

    #[test]
    fn definition_jumps_to_declaration() {
        let text = "<#macro box(w, h)>x</#macro>\n<@box w=1 h=2/>";
        let mut p = FreeMarker;
        let at = text.rfind("box").unwrap();
        let locs = p.definition(&doc(text), position(text, at));
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/t.ftl");
        assert_eq!(locs[0].range.start.line, 0);
        assert_eq!(locs[0].range.start.character, 0);
        // a built-in has no declaration to jump to
        let t2 = "${x?size}";
        let at = t2.find("size").unwrap();
        assert!(p.definition(&doc(t2), position(t2, at)).is_empty());
    }

    #[test]
    fn highlights_occurrences_in_document() {
        let text = "<#list users as item>${item}</#list>";
        let mut p = FreeMarker;
        let at = text.find("item").unwrap();
        let hs = p.document_highlights(&doc(text), position(text, at));
        assert_eq!(hs.len(), 2);
        assert!(hs.iter().all(|h| h.kind == "text"));
    }

    /// Regression: byte-wise scanning must never slice inside a multi-byte
    /// UTF-8 character, and every caret position on a char boundary must
    /// survive hover/definition/document_highlights.
    #[test]
    fn multibyte_text_does_not_panic() {
        let zh = "烫".repeat(60);
        let text = format!(
            "<#-- 中文注释 {zh} -->\n<p>{zh}</p>\n<#if x>烫${{x?upper_case}}烫</#if>\n<#macro box a>\n烫\n</#macro>\n<@box a=1/>\n<#assign y = \"烫烫\">"
        );
        let tokens = lex(&text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Comment));
        let (symbols, folds) = structure(&text);
        assert!(symbols.iter().any(|s| s.name == "box"));
        assert!(symbols.iter().any(|s| s.name == "y"));
        assert!(folds.iter().any(|f| f.kind == FoldKind::Region));
        let d = doc(&text);
        let mut p = FreeMarker;
        for (idx, _) in text.char_indices() {
            let pos = position(&text, idx);
            let _ = p.hover(&d, pos);
            let _ = p.definition(&d, pos);
            let _ = p.document_highlights(&d, pos);
        }
        let _ = completion_items(&text, text.len(), true);
    }

    fn two_spaces() -> FormatOptions {
        FormatOptions { tab_size: 2, insert_spaces: true }
    }

    fn formatted(text: &str) -> String {
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        if edits.is_empty() { text.to_string() } else { edits[0].text.clone() }
    }

    // Golden outputs produced by Prettier 3.10.3 + prettier-plugin-freemarker 1.0.2
    // (default options: tabWidth 2, printWidth 80).

    #[test]
    fn format_matches_prettier_basic() {
        let text = "<#if user>\n<p>hi</p>\n  <ul>\n<li>a</li>\n<li>b</li>\n</ul>\n</#if>";
        assert_eq!(
            formatted(text),
            "<#if user>\n  <p>hi</p>\n  <ul>\n    <li>a</li>\n    <li>b</li>\n  </ul>\n</#if>"
        );
        let once = formatted(text);
        assert!(format_edits(&once, None, &two_spaces(), PRINT_WIDTH).is_empty());
    }

    #[test]
    fn format_matches_prettier_else_macro() {
        let text = "<#macro box w>\n<#if w>\n<span>yes</span>\n<#else>\n<span>no</span>\n</#if>\n</#macro>";
        assert_eq!(
            formatted(text),
            "<#macro box w>\n  <#if w>\n    <span>yes</span>\n  <#else>\n    <span>no</span>\n  </#if>\n</#macro>"
        );
    }

    #[test]
    fn format_matches_prettier_switch_case() {
        let text = "<#switch type>\n<#case \"a\">\n<p>A</p>\n<#break>\n<#case \"b\">\n<p>B</p>\n<#default>\n<p>other</p>\n</#switch>";
        assert_eq!(
            formatted(text),
            "<#switch type>\n  <#case \"a\">\n    <p>A</p>\n    <#break>\n  <#case \"b\">\n    <p>B</p>\n  <#default>\n    <p>other</p>\n</#switch>"
        );
    }

    #[test]
    fn format_matches_prettier_long_line_split() {
        let text = "<div class=\"a\"><span class=\"very-long-class-name\">hello world this is a long text exceeding the eighty column print width for sure yes</span></div>";
        assert_eq!(
            formatted(text),
            "<div class=\"a\">\n  <span class=\"very-long-class-name\">hello world this is a long text exceeding the\n    eighty column print width for sure yes</span>\n</div>"
        );
    }

    #[test]
    fn format_matches_prettier_macro_join() {
        let text = "<@myMacro\nattr=\"value\"\nother=\"x\"\n/>\n<#assign block>\nsome content\n</#assign>\n<#-- comment -->\n<#assign x = 1>";
        assert_eq!(
            formatted(text),
            "<@myMacro attr=\"value\" other=\"x\" />\n<#assign block>\n  some content\n</#assign>\n<#-- comment -->\n<#assign x = 1>"
        );
    }

    #[test]
    fn format_matches_prettier_inline_html() {
        let text = "<ul><li>one</li><li>two</li></ul>\n<form><input type=\"text\"/><button>go</button></form>\n<p>text <a href=\"/x\">link</a> more</p>";
        assert_eq!(formatted(text), text);
    }

    #[test]
    fn format_selection_uses_document_state() {
        let text = "<#if user>\n<p>hi</p>\n</#if>";
        let range = EditorRange::new(Position { line: 1, character: 0 }, Position { line: 1, character: 9 });
        let edits = format_edits(text, Some(range), &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].text, "  <p>hi</p>\n");
        assert_eq!(edits[0].range.start.line, 1);
        assert_eq!(edits[0].range.end.line, 2);
    }

    #[test]
    fn format_respects_tabs_and_normalizes_crlf() {
        let text = "<#if x>\r\n<p>a</p>\r\n</#if>";
        let edits = format_edits(text, None, &FormatOptions { tab_size: 4, insert_spaces: false }, PRINT_WIDTH);
        assert_eq!(edits[0].text, "<#if x>\n\t<p>a</p>\n</#if>");
    }


    fn diags(text: &str) -> Vec<String> {
        let mut p = FreeMarker;
        p.diagnostics(&doc(text)).into_iter().map(|d| d.message).collect()
    }

    fn fixes(text: &str) -> Vec<CodeAction> {
        let mut p = FreeMarker;
        let end = position(text, text.len());
        p.code_actions(&doc(text), EditorRange::new(Position { line: 0, character: 0 }, end))
    }

    #[test]
    fn diagnostics_detect_unclosed_block_and_fix_it() {
        let text = "<#if x>\n<p>hi</p>";
        let d = diags(text);
        assert!(d.iter().any(|m| m.contains("未闭合") && m.contains("</#if>")), "{d:?}");
        let f = fixes(text);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].edits[0].1[0].text, "\n</#if>");
    }

    #[test]
    fn diagnostics_detect_stray_close_and_offers_removal() {
        let text = "hello\n</#if>";
        assert!(diags(text).iter().any(|m| m.contains("多余的结束标签")));
        let f = fixes(text);
        assert_eq!(f.len(), 1);
        assert!(f[0].edits[0].1[0].text.is_empty());
        assert_eq!(f[0].edits[0].1[0].range.start.line, 1);
    }

    #[test]
    fn diagnostics_detect_branch_outside_block() {
        assert!(diags("<#else>").iter().any(|m| m.contains("不在 `<#if>` 块内")));
        assert!(diags("<#case 1>").iter().any(|m| m.contains("`<#switch>`")));
        assert!(diags("<#if x><#else></#if>").is_empty());
    }

    #[test]
    fn diagnostics_suggest_directive_and_builtin_typos() {
        let d = diags("<#iff x>${a?uppercase}");
        assert!(d.iter().any(|m| m.contains("未知的 FreeMarker 指令") && m.contains("`<#if>`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("未知的内建函数") && m.contains("`?upper_case`")), "{d:?}");
        let f = fixes("<#iff x>");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].edits[0].1[0].text, "if");
    }

    #[test]
    fn diagnostics_ignore_comments_and_known_code() {
        assert!(diags("<#-- <#if x> ${a?nope} -->").is_empty());
        // A used macro and known built-ins stay clean.
        assert!(diags("<#macro box>\nhi\n</#macro>\n<@box/>\n${user.name?upper_case}").is_empty());
    }

    #[test]
    fn diagnostics_unclosed_interpolation_and_duplicate_declaration() {
        assert!(diags("${user.name").iter().any(|m| m.contains("插值表达式缺少")));
        assert!(diags("<#macro box></#macro>\n<#macro box></#macro>")
            .iter()
            .any(|m| m.contains("重复定义")));
    }

    #[test]
    fn diagnostics_flag_undefined_macro_calls_with_suggestion() {
        let text = "<#macro box></#macro>\n<@box/>\n<@bx/>\n<@ghost/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("<@bx>") && m.contains("<@box>")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("<@ghost>")), "{messages:?}");
        // A declared macro that is called stays clean.
        assert!(!messages.iter().any(|m| m.contains("<@box>）") || m.contains("调用了未定义的宏 `<@box>`")));
    }

    #[test]
    fn diagnostics_validate_macro_call_parameters() {
        let text = "<#macro box a b = 2>hi</#macro>\n<@box a=1/>\n<@box a=1 b=3 c=4/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("缺少必需参数 b")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("没有参数 `c`")), "{messages:?}");
        // Space-separated declarations and a complete call stay clean.
        let text2 = "<#macro box a b>hi</#macro>\n<@box a=1 b=2/>";
        assert!(!diags(text2).iter().any(|m| m.contains("参数")));
    }

    #[test]
    fn diagnostics_flag_unknown_import_namespace() {
        let messages = diags("<@u.box/>");
        assert!(messages.iter().any(|m| m.contains("命名空间 `u` 未通过")), "{messages:?}");
    }

    #[test]
    fn diagnostics_flag_unused_imports_with_removal_fix() {
        let text = "<#import \"lib/util.ftl\" as util>\n<p>hi</p>";
        let actions = fixes(text);
        assert!(actions.iter().any(|a| a.title.contains("`util` 未被使用")), "{actions:?}");
        // A used alias stays clean.
        let text2 = "<#import \"lib/util.ftl\" as util>\n<@util.box/>";
        assert!(!diags(text2).iter().any(|m| m.contains("未被使用")));
    }

    #[test]
    fn freemarker_ignore_comment_suppresses_lines() {
        let text = "<#macro box></#macro>\n<#-- freemarker-ignore -->\n<@ghost/>\n<@spook/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("<@spook>")), "{messages:?}");
        assert!(!messages.iter().any(|m| m.contains("<@ghost>")), "{messages:?}");
    }

    #[test]
    fn prepare_rename_targets_symbols_not_builtins() {
        let text = "<#macro box>hi</#macro>\n<@box/>\n${user.name?upper_case}";
        let mut p = FreeMarker;
        // The macro call is renameable.
        let at = position(text, text.find("@box").unwrap() + 2);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        // Built-ins after `?` are not.
        let builtin = position(text, text.find("upper_case").unwrap() + 3);
        assert!(p.prepare_rename(&doc(text), builtin).is_none());
    }

    #[test]
    fn rename_renames_whole_words_only() {
        let text = "<#macro box>hi</#macro>\n<@box/>\n<@box>deep</@box>\n${item.box}x";
        let mut p = FreeMarker;
        let at = position(text, text.find("@box").unwrap() + 2);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        let applied = apply_edits(text, &edits[0].1);
        assert_eq!(applied, "<#macro panel>hi</#macro>\n<@panel/>\n<@panel>deep</@panel>\n${item.box}x");
    }

    #[test]
    fn rename_renames_an_import_alias_in_place() {
        let text = "<#import \"lib/util.ftl\" as util>\n<@util.box/>\n${util.sep}";
        let mut p = FreeMarker;
        let at = position(text, text.find("util.").unwrap() + 2);
        let edits = p.rename(&doc(text), at, "u").unwrap();
        assert_eq!(edits.len(), 1);
        let applied = apply_edits(text, &edits[0].1);
        assert_eq!(applied, "<#import \"lib/util.ftl\" as u>\n<@u.box/>\n${u.sep}");
    }

    #[test]
    fn rename_crosses_files_for_namespace_members() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file("C:/proj/lib/util.ftl", "<#macro box>hi</#macro>\n<@box/>\n<@box>deep</@box>");
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("box").unwrap() + 1);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        assert_eq!(edits.len(), 2, "the imported template and the importer");
        let (lib_path, lib_edits) = edits.iter().find(|(path, _)| path.ends_with("util.ftl")).unwrap();
        assert_eq!(lib_path, "C:/proj/lib/util.ftl");
        let lib = mock_read(&lib_path);
        assert_eq!(apply_edits(&lib, lib_edits), "<#macro panel>hi</#macro>\n<@panel/>\n<@panel>deep</@panel>");
        let doc_edits = &edits.iter().find(|(path, _)| path.ends_with("t.ftl")).unwrap().1;
        assert_eq!(apply_edits(text, doc_edits), "<#import \"lib/util.ftl\" as u>\n<@u.panel/>");
    }

    #[test]
    fn file_action_extracts_a_macro_to_its_own_template() {
        let text = "<#assign a = 1>\n<#macro box>hi</#macro>\n<@box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("macro").unwrap() + 1);
        let mut actions = p.file_actions(&doc(text), EditorRange::new(at, at));
        assert_eq!(actions.len(), 1);
        assert!(actions[0].title.contains("提取宏 `box`"), "{actions:?}");
        let resolved = p.resolve_file_action(&doc(text), actions.remove(0)).unwrap();
        // The new file holds the block; the template imports it without an
        // alias, so `<@box/>` call sites keep working.
        match &resolved.operations[..] {
            [FileOperation::Create { path, text: created, .. }] => {
                assert!(path.ends_with("macros/box.ftl"), "{path}");
                assert_eq!(created.trim(), "<#macro box>hi</#macro>");
            }
            ops => panic!("{ops:?}"),
        }
        assert_eq!(resolved.edits.len(), 1);
        let applied = apply_edits(text, &resolved.edits[0].1);
        assert_eq!(applied, "<#assign a = 1>\n<#import \"macros/box.ftl\">\n<@box/>");
        assert_eq!(resolved.open.as_deref(), Some("C:/proj/macros/box.ftl"));
    }

    /// Applies edits by (start, end, text) on the plain text.
    fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
        let mut sorted: Vec<&TextEdit> = edits.iter().collect();
        sorted.sort_by_key(|e| (e.range.start.line, e.range.start.character));
        let mut out = text.to_string();
        for e in sorted.iter().rev() {
            let s = offset(text, e.range.start).unwrap();
            let t = offset(text, e.range.end).unwrap();
            out.replace_range(s..t, &e.text);
        }
        out
    }

    fn mock_read(path: &str) -> String {
        // The mock's files live in its state; re-read through a project.
        let project = openidea_plugin::host::project_of(path).expect("mock project");
        project.read_file(path).expect("mock file")
    }

    #[test]
    fn selection_ranges_expand_from_word_to_block() {
        let text = "<#if user>\n  ${user.name}\n</#if>";
        let at = text.rfind("user").unwrap();
        let mut p = FreeMarker;
        let ranges = p.selection_ranges(&doc(text), position(text, at));
        assert!(ranges.len() >= 3, "{ranges:?}");
        assert_eq!(ranges[0].start.character, ranges[0].end.character - 4);
        assert!(ranges.iter().any(|r| r.start.line == 1 && r.end.line == 1 && r.start.character == 2), "{ranges:?}");
        assert_eq!(ranges.last().unwrap().start.line, 0);
        assert_eq!(ranges.last().unwrap().end.line, 2);
    }

    #[test]
    fn selection_ranges_include_html_element() {
        let text = "<div class=\"x\">hello</div>";
        let at = text.find("hello").unwrap();
        let mut p = FreeMarker;
        let ranges = p.selection_ranges(&doc(text), position(text, at));
        assert!(ranges.len() >= 2, "{ranges:?}");
        let last = ranges.last().unwrap();
        assert_eq!(last.start.character, 0);
        assert_eq!(last.end.character, text.len() as u32);
    }

    #[test]
    fn injections_cover_script_and_style_bodies() {
        let text = "<#if x>\n<script>\nlet a=1;\n</script>\n<style>\np{color:red}\n</style>\n</#if>";
        let mut p = FreeMarker;
        let found = p.injections(&doc(text));
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].language, "javascript");
        assert_eq!(found[1].language, "css");
        assert_eq!(found[0].range.start.line, 1);
        assert_eq!(found[1].range.start.line, 4);
    }

    #[test]
    fn injections_ignore_commented_out_tags() {
        let text = "<#-- <script>let a=1;</script> -->";
        let mut p = FreeMarker;
        assert!(p.injections(&doc(text)).is_empty());
    }
    #[test]
    fn completion_is_context_filtered() {
        let text = "<#i";
        let items = completion_items(text, text.len(), true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.label.starts_with("i")), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
        assert!(items.iter().all(|i| !i.label.starts_with("end")));

        let text = "<#if x></#";
        let items = completion_items(text, text.len(), true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| BLOCK_TAGS.contains(&i.label.as_str())), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());

        let text = "${obj?upp}";
        let at = text.find("upp").unwrap() + 3;
        let items = completion_items(text, at, true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.label.starts_with("upp")));
    }

    #[test]
    fn completion_offers_declared_variables_and_branches() {
        let text = "<#assign total = 1>\n<#if x>\n${tot}\n</#if>";
        let at = text.find("${tot}").unwrap() + 5;
        let items = completion_items(text, at, true);
        assert!(items.iter().any(|i| i.label == "total"), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());

        let text = "<#if x><#el";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "else"));
        assert!(items.iter().any(|i| i.label == "elseif"));
        assert!(!items.iter().any(|i| i.label == "case"));
    }

    #[test]
    fn signature_help_for_builtin_and_macro() {
        let text = "${s?replace(a, b)}";
        let at = text.find("b,").unwrap_or(text.len() - 3) + 1;
        let help = signature_help_at(text, at).unwrap();
        assert!(help.signatures[0].label.contains("?replace"));
        assert_eq!(help.signatures[0].parameters.len(), 2);

        let text = "<#macro box(w, h)>hi</#macro>\n<@box 1, 2/>";
        let at = text.rfind("2/").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert!(help.signatures[0].label.contains("<@box"));
        assert_eq!(help.signatures[0].parameters.len(), 2);
    }

    #[test]
    fn inlay_hints_show_loop_source_and_macro_params() {
        let text = "<#list users as user>${user}</#list>\n<#macro box(w, h)>x</#macro>\n<@box 1, 2/>";
        let range = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let mut p = FreeMarker;
        let hints = p.inlay_hints(&doc(text), range);
        assert!(hints.iter().any(|h| h.label.contains("users")), "{hints:?}");
        assert!(hints.iter().any(|h| h.label == "w: "), "{hints:?}");
        assert!(hints.iter().any(|h| h.label == "h: "), "{hints:?}");
    }

    #[test]
    fn formatting_preserves_pre_and_textarea_whitespace() {
        let text = "<div>\n<pre>\n    keep   spaces\n</pre>\n<p>x</p>\n</div>";
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.contains("    keep   spaces"), "{:?}", edits[0].text);
        assert!(edits[0].text.contains("  <p>x</p>"));
    }

    #[test]
    fn formatting_supports_prettier_two_space_preset() {
        let text = "<#if x>\n<p>a</p>\n</#if>";
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits[0].text, "<#if x>\n  <p>a</p>\n</#if>");
        let four = format_edits(text, None, &FormatOptions { tab_size: 4, insert_spaces: true }, PRINT_WIDTH);
        assert_eq!(four[0].text, "<#if x>\n    <p>a</p>\n</#if>");
    }

    #[test]
    fn large_document_allows_selection_formatting() {
        // `format` reads the printWidth setting; a mock host returns no value,
        // so the Prettier default applies.
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&[]);
        let mut text = String::new();
        for i in 0..20000 {
            text.push_str(&format!("<p>line {i}</p>\n"));
        }
        text.push_str("<#if x>\n<p>bad</p>\n</#if>");
        assert!(text.len() > MAX_SYNTAX_BYTES);
        let last_line = (text.lines().count() - 1) as u32;
        let range = EditorRange::new(
            Position { line: last_line - 2, character: 0 },
            Position { line: last_line, character: 0 },
        );
        let mut p = FreeMarker;
        let edits = p.format(&doc(&text), Some(range), two_spaces()).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.contains("  <p>bad</p>"));
        assert!(p.format(&doc(&text), None, two_spaces()).is_err());
    }

    #[test]
    fn fuzz_random_and_multibyte_text_never_panics() {
        // Cross-file code paths consult the host; a mock with no projects
        // makes every lookup return None instead of panicking.
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        let mut state = 0x9E37_79B9u64;
        let fragments: &[&str] = &[
            "<#if x>", "</#if>", "<#list", ">", "${", "}", "<@m/>", "?", "?upp",
            "<#--", "-->", "\"", "'", "\\", " ", "\n", "烫", "你好", "😀", "<script>", "</script>",
            "<#include \"", "<#import \"", "\" as ns>", "ns.", "<#macro m>", "</#macro>", "<#assign a = 1",
            "?eval", "</#list>",
        ];
        for _ in 0..300 {
            let mut text = String::new();
            for _ in 0..20 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let idx = (state >> 33) as usize % fragments.len();
                text.push_str(fragments[idx]);
            }
            let mut p = FreeMarker;
            let _ = p.highlights("freemarker", &text);
            let _ = p.outline("freemarker", &text);
            let _ = SyntaxProvider::folding(&mut p, "freemarker", &text);
            let _ = p.diagnostics(&doc(&text));
            let _ = p.injections(&doc(&text));
            let _ = p.inlay_hints(&doc(&text), EditorRange::new(Position { line: 0, character: 0 }, position(&text, text.len())));
            let _ = p.format(&doc(&text), None, two_spaces());
            let _ = p.document_links(&doc(&text));
            let _ = SemanticTokens::semantic_tokens(&mut p, &doc(&text));
            for (i, _) in text.char_indices() {
                let pos = position(&text, i);
                let _ = p.completion(&doc(&text), pos, None);
                let _ = p.hover(&doc(&text), pos);
                let _ = p.definition(&doc(&text), pos);
                let _ = p.document_highlights(&doc(&text), pos);
                let _ = p.selection_ranges(&doc(&text), pos);
            }
        }

    // ---- Cross-file navigation ----------------------------------------------

    #[test]
    fn scans_template_refs() {
        let text = r#"<#include "common/head.ftl">
<#import  "lib/util.ftl"  as  util >
<#-- <#include "skipped.ftl"> -->
<#import "a.ftl" as x>
<#import "b.ftl" as x>"#;
        let refs = scan_template_refs(text);
        assert_eq!(refs.len(), 4, "{refs:?}");
        assert_eq!(refs[0].path, "common/head.ftl");
        assert!(refs[0].alias.is_none());
        let (alias, arange) = refs[1].alias.clone().unwrap();
        assert_eq!(alias, "util");
        assert_eq!(&text[arange.clone()], "util");
        // Comments are skipped; later imports shadow earlier ones.
        assert_eq!(alias_to_path(text, "x").as_deref(), Some("b.ftl"));
        assert_eq!(alias_to_path(text, "util").as_deref(), Some("lib/util.ftl"));
        assert!(alias_to_path(text, "nope").is_none());
        assert!(alias_to_path(text, "skipped.ftl").is_none());
    }

    #[test]
    fn template_refs_handle_quotes_and_multibyte() {
        let text = "<#include '单引号.ftl'>\n<#import \"未闭合.ftl as x>\n<#include>\n烫<#include \"好.ftl\">";
        let refs = scan_template_refs(text);
        let paths: Vec<&str> = refs.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["单引号.ftl", "好.ftl"], "{refs:?}");
    }

    #[test]
    fn path_helpers() {
        assert_eq!(parent_dir("C:/proj/a/t.ftl"), Some("C:/proj/a"));
        assert_eq!(parent_dir("C:\\proj\\t.ftl"), Some("C:\\proj"));
        assert_eq!(parent_dir("t.ftl"), None);
        assert_eq!(join_path("C:/proj", "sub/x.ftl"), "C:/proj/sub/x.ftl");
        assert_eq!(join_path("C:/proj/", "x.ftl"), "C:/proj/x.ftl");
        assert_eq!(join_path("C:/proj", "/abs/x.ftl"), "/abs/x.ftl");
        assert_eq!(join_path("C:/proj", "a\\b.ftl"), "C:/proj/a/b.ftl");
    }

    #[test]
    fn lib_completion_lists_macros_and_functions() {
        let lib = "<#macro box(w, h)>…</#macro>\n<#function fmt(v)><#return v></#function>\n<#assign cfg = 1>\n<#macro box(w, h)>dup</#macro>";
        let items = lib_completion_items(lib);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["box", "fmt"], "{items:?}");
        assert_eq!(items[0].detail.as_deref(), Some("<@box(w,h)>"));
        assert_eq!(items[1].detail.as_deref(), Some("<@fmt(v)>"));
    }

    #[test]
    fn diagnostics_unused_macro_and_function() {
        let text = "<#macro unusedM(a)>x</#macro>\n<#macro usedM>y</#macro>\n<@usedM/>\n<#function unusedF(v)>x</#function>\n${usedF(1)}";
        let p = problems(text);
        let unused: Vec<&Problem> = p.iter().filter(|x| x.code == "unused-declaration").collect();
        assert_eq!(unused.len(), 2, "{p:?}");
        assert!(unused.iter().any(|x| x.message.contains("宏") && x.message.contains("unusedM")));
        assert!(unused.iter().any(|x| x.message.contains("函数") && x.message.contains("unusedF")));
    }

    #[test]
    fn diagnostics_function_boundary_does_not_count_header() {
        // `fmt(` inside the header must not count as a use.
        let text = "<#function fmt(v)><#return fmt(v)></#function>";
        let p = problems(text);
        // Recursion inside the body IS a use; nothing reported.
        assert!(!p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
        // No call at all → reported.
        let text = "<#function fmt(v)><#return 1></#function>";
        let p = problems(text);
        assert!(p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
    }

    #[test]
    fn diagnostics_unsafe_builtins() {
        for (expr, code) in [("${x?eval}", "unsafe-builtin"), ("${x?new}", "unsafe-builtin"), ("${x?interpret}", "unsafe-builtin")] {
            let p = problems(expr);
            assert!(p.iter().any(|x| x.code == code), "{expr}: {p:?}");
        }
        let p = problems("${x?upper_case}");
        assert!(!p.iter().any(|x| x.code == "unsafe-builtin"));
    }

    #[test]
    fn diagnostics_assign_inside_macro_offers_local_fix() {
        let text = "<#macro m>\n<#assign x = 1>\n</#macro>";
        let p = problems(text);
        let hit = p.iter().find(|x| x.code == "assign-in-macro").expect("{p:?}");
        assert_eq!(hit.severity, Severity::Warning);
        assert_eq!(&text[hit.range.clone()], "assign");
        let Some(Fix::Replace { range, text: fix }) = &hit.fix else { panic!("no fix") };
        assert_eq!(&text[range.clone()], "assign");
        assert_eq!(fix, "local");
        // Top-level assign is fine.
        let p = problems("<#assign x = 1>");
        assert!(!p.iter().any(|x| x.code == "assign-in-macro"), "{p:?}");
    }

    #[test]
    fn inlay_end_tags_name_their_opening_directive() {
        let text = "<#if user.active>\n<#list xs as x>\n${x}\n</#list>\n</#if>\n</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_at(text, full);
        // Two end tags on separate lines get hints; single-line pairs don't.
        let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
        assert!(labels.iter().any(|l| l.contains("<#list")), "{hints:?}");
        assert!(labels.iter().any(|l| l.contains("<#if")), "{hints:?}");
        // Requested range limits: only hints whose position is inside.
        let line1 = EditorRange::new(Position { line: 1, character: 0 }, Position { line: 1, character: 1 });
        assert!(inlay_hints_at(text, line1).is_empty(), "{hints:?}");
        // Same-line open/close gets no hint.
        let text = "<#if x>hi</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        assert!(inlay_hints_at(text, full).is_empty());
    }

    #[test]
    fn inlay_end_tags_truncate_long_labels_safely() {
        let text = "<#if 用户.名字 = \"很长的中文内容用于测试截断逻辑是否安全不炸\">x\ny</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_at(text, full);
        if let Some(h) = hints.first() {
            assert!(h.label.len() <= 50, "{}", h.label);
        }
    }

    #[test]
    fn semantic_tokens_map_lex_kinds() {
        let text = "<#if x>\n${name?upper_case}\n</#if>";
        let mut p = FreeMarker;
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(!tokens.is_empty());
        // Directive delimiters and names are keywords.
        let first = &tokens[0];
        assert_eq!(first.kind, TokenKind::Keyword);
        assert_eq!(first.range.start.line, 0);
        assert_eq!(first.range.start.character, 0);
        // String literals inside tags.
        let text = "<#include \"a.ftl\">";
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::String), "{tokens:?}");
        // Built-ins after `?` are functions.
        let text = "${n?upper_case}";
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Function), "{tokens:?}");
        // Interpolation variables.
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Variable), "{tokens:?}");
    }

    #[test]
    fn definition_inside_import_literal_targets_other_file() {
        // Without a matching project the lookup returns nothing (no panic).
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("util").unwrap() + 2);
        assert!(p.definition(&doc(text), at).is_empty());
        // Same-document declarations still resolve.
        let text = "<#macro box>…</#macro>\n<@bo>";
        let at = position(text, text.find("bo>").unwrap() + 1);
        let targets = p.definition(&doc(text), at);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, "C:/proj/t.ftl");
    }
}
}
