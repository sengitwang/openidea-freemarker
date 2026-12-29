#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Context-aware completion helpers, signatures and inlay hints -----------------

/// Names declared in the document, for completions inside interpolations.
/// Kind of a lexically scoped local name (loop variable or macro/function
/// parameter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    Loop,
    Param,
}

/// A loop variable or parameter visible at a caret, with the range of its name
/// and of the declaring opening tag.
#[derive(Clone, Debug)]
pub(crate) struct ScopeBinding {
    pub(crate) name: String,
    pub(crate) kind: ScopeKind,
    pub(crate) name_range: Range<usize>,
    pub(crate) header_range: Range<usize>,
    pub(crate) function: bool,
}

/// Open block tags whose block contains `at`, outermost first.
fn enclosing_open_tags<'a>(
    text: &str,
    tags: &'a [Tag],
    comments: &[Range<usize>],
    at: usize,
) -> Vec<&'a Tag> {
    let mut stack: Vec<&Tag> = Vec::new();
    for tag in tags {
        if tag.range.start >= at {
            break;
        }
        if in_comment(tag.range.start, comments) {
            continue;
        }
        if tag.closing {
            if let Some(pos) = stack.iter().rposition(|t| t.name == tag.name) {
                stack.remove(pos);
            }
            continue;
        }
        let self_closing = text[tag.range.clone()].trim_end().ends_with("/>");
        if BLOCK_TAGS.contains(&tag.name.as_str()) && !self_closing {
            stack.push(tag);
        }
    }
    stack
}

/// Names and byte ranges of the loop variables in a `<#list ... as item>`
/// / `<#items as item>` header (supports the optional second index variable).
pub(crate) fn loop_var_ranges(text: &str, tag: &Tag) -> Vec<(String, Range<usize>)> {
    if !matches!(tag.name.as_str(), "list" | "items") {
        return Vec::new();
    }
    let Some(arg) = &tag.argument else { return Vec::new() };
    let raw = &text[arg.clone()];
    let Some(as_at) = keyword_at(raw, "as") else { return Vec::new() };
    let after = &raw[as_at + 2..];
    let base = arg.start + as_at + 2;
    let mut out = Vec::new();
    for (s, e) in split_top_level(after) {
        let seg = &after[s..e];
        let trimmed = seg.trim();
        if trimmed.is_empty() || trimmed.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        let name_len = trimmed.bytes().take_while(|b| is_ident(*b)).count();
        if name_len == 0 {
            continue;
        }
        let lead = seg.len() - seg.trim_start().len();
        let start = base + s + lead;
        out.push((trimmed[..name_len].to_string(), start..start + name_len));
    }
    out
}

/// Names and byte ranges of the parameters in a `<#macro ...>` /
/// `<#function ...>` header, for both `name(a, b = 1)` and bare `name a b` forms.
pub(crate) fn param_ranges(text: &str, tag: &Tag) -> Vec<(String, Range<usize>)> {
    if !matches!(tag.name.as_str(), "macro" | "function") {
        return Vec::new();
    }
    let Some(arg) = &tag.argument else { return Vec::new() };
    let raw = &text[arg.clone()];
    let trimmed = raw.trim_start();
    let lead = raw.len() - trimmed.len();
    let name_len = trimmed.bytes().take_while(|b| is_ident(*b)).count();
    if name_len == 0 {
        return Vec::new();
    }
    let after_rel = lead + name_len;
    let after = &raw[after_rel..];
    let base = arg.start + after_rel;
    let mut out = Vec::new();
    if let Some(open_rel) = after.find('(') {
        let rest = &after[open_rel + 1..];
        let close = find_close(rest, 0, b')').unwrap_or(rest.len());
        let body = &rest[..close];
        let body_base = base + open_rel + 1;
        for (s, e) in split_top_level(body) {
            let seg = &body[s..e];
            let trimmed = seg.trim();
            if trimmed.is_empty() || trimmed.as_bytes()[0].is_ascii_digit() {
                continue;
            }
            let name_len = trimmed.bytes().take_while(|b| is_ident(*b)).count();
            if name_len == 0 {
                continue;
            }
            let lead = seg.len() - seg.trim_start().len();
            let start = body_base + s + lead;
            out.push((trimmed[..name_len].to_string(), start..start + name_len));
        }
    } else {
        // Bare form `<#macro m a b>`: whitespace-separated tokens up to `>`/`/>`.
        let bytes = after.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            let s = i;
            while i < bytes.len() && is_ident(bytes[i]) {
                i += 1;
            }
            if i == s {
                break;
            }
            if bytes[s].is_ascii_digit() {
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
            out.push((after[s..i].to_string(), base + s..base + i));
            // Skip a default value attached to the bare token (`a=1`).
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
    }
    out
}

/// Loop variables and macro/function parameters visible at `at`, innermost
/// scope first.
pub(crate) fn scope_bindings_at(text: &str, at: usize) -> Vec<ScopeBinding> {
    let (tags, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    for tag in enclosing_open_tags(text, tags, comments, at).into_iter().rev() {
        if matches!(tag.name.as_str(), "list" | "items") {
            for (name, name_range) in loop_var_ranges(text, tag) {
                out.push(ScopeBinding {
                    name,
                    kind: ScopeKind::Loop,
                    name_range,
                    header_range: tag.range.clone(),
                    function: false,
                });
            }
        } else if matches!(tag.name.as_str(), "macro" | "function") {
            for (name, name_range) in param_ranges(text, tag) {
                out.push(ScopeBinding {
                    name,
                    kind: ScopeKind::Param,
                    name_range,
                    header_range: tag.range.clone(),
                    function: tag.name == "function",
                });
            }
        }
    }
    out
}

/// A scope binding together with the byte range of its enclosing block (from
/// the declaring tag through its matching closing tag, or to the end of the
/// document when the block is unclosed).
#[derive(Clone, Debug)]
pub(crate) struct ScopedBinding {
    pub(crate) binding: ScopeBinding,
    pub(crate) block: Range<usize>,
}

/// Every loop-variable and parameter binding in `text`, in declaration order.
pub(crate) fn all_scope_bindings(text: &str) -> Vec<ScopedBinding> {
    let (tags, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        let is_loop = match tag.name.as_str() {
            "list" | "items" => true,
            "macro" | "function" => false,
            _ => continue,
        };
        if text[tag.range.clone()].trim_end().ends_with("/>") {
            continue;
        }
        let vars = if is_loop { loop_var_ranges(text, tag) } else { param_ranges(text, tag) };
        if vars.is_empty() {
            continue;
        }
        let block = block_range(tags, tag).unwrap_or(tag.range.start..text.len());
        for (name, name_range) in vars {
            out.push(ScopedBinding {
                binding: ScopeBinding {
                    name,
                    kind: if is_loop { ScopeKind::Loop } else { ScopeKind::Param },
                    name_range,
                    header_range: tag.range.clone(),
                    function: tag.name == "function",
                },
                block: block.clone(),
            });
        }
    }
    out
}

/// The innermost scope binding named `name` whose block contains `at`. A
/// binding's own declaration name counts as inside it, but text earlier in
/// its header (the `<#list>` sequence expression before `as item`, or a macro
/// parameter before an earlier default) still belongs to the enclosing scope.
pub(crate) fn innermost_binding_at<'a>(
    bindings: &'a [ScopedBinding],
    name: &str,
    at: usize,
) -> Option<&'a ScopedBinding> {
    bindings
        .iter()
        .filter(|b| {
            let nr = &b.binding.name_range;
            b.binding.name == name
                && b.block.start <= at
                && at < b.block.end
                && (nr.end <= at || (nr.start <= at && at < nr.end))
        })
        .max_by_key(|b| b.binding.header_range.start)
}

/// Declared names offered in expression completion: visible loop variables and
/// parameters first, then document declarations. Each entry carries its
/// completion kind and a short kind label for the detail line.
pub(crate) fn declared_completions(
    text: &str,
    at: usize,
) -> Vec<(String, CompletionKind, Option<String>)> {
    let mut out: Vec<(String, CompletionKind, Option<String>)> = Vec::new();
    let mut push = |name: &str, kind: CompletionKind, detail: Option<String>| {
        if !name.is_empty() && !out.iter().any(|(n, _, _)| n == name) {
            out.push((name.to_string(), kind, detail));
        }
    };
    for binding in scope_bindings_at(text, at) {
        let detail = match (binding.kind, binding.function) {
            (ScopeKind::Loop, _) => "循环变量",
            (ScopeKind::Param, true) => "函数参数",
            (ScopeKind::Param, false) => "宏参数",
        };
        push(&binding.name, CompletionKind::Variable, Some(detail.to_string()));
    }
    let (tags, _) = &*cached_tags(text);
    for tag in tags {
        if tag.closing
            || !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local")
        {
            continue;
        }
        let Some(arg) = tag.argument.clone() else { continue };
        let raw = &text[arg];
        let name = raw
            .trim_start()
            .split(|c: char| c.is_whitespace() || c == '=' || c == '(')
            .next()
            .unwrap_or("");
        if name.is_empty() || !name.bytes().all(is_ident) {
            continue;
        }
        let (kind, detail) = match tag.name.as_str() {
            "macro" => (CompletionKind::Method, "自定义指令"),
            "function" => (CompletionKind::Function, "自定义函数"),
            "global" => (CompletionKind::Variable, "全局变量"),
            "local" => (CompletionKind::Variable, "局部变量"),
            _ => (CompletionKind::Variable, "变量"),
        };
        push(name, kind, Some(detail.to_string()));
    }
    out
}

/// Common built-in function signatures: `(name, parameters)`.
pub(crate) const BUILTIN_SIGNATURES: &[(&str, &[&str])] = &[
    ("replace", &["old", "new"]),
    ("substring", &["start", "end"]),
    ("split", &["separator"]),
    ("join", &["separator"]),
    ("seq_index_of", &["value"]),
    ("seq_last_index_of", &["value"]),
    ("seq_contains", &["value"]),
    ("index_of", &["substring", "start"]),
    ("last_index_of", &["substring", "start"]),
    ("matches", &["regex"]),
    ("chunk", &["size"]),
    ("round", &["minimum", "maximum", "roundingMode"]),
    ("word_wrap", &["width"]),
    ("default", &["value"]),
    ("filter", &["predicate"]),
    ("map", &["transformer"]),
    ("then", &["if_true", "if_false"]),
    ("take", &["count"]),
    ("drop", &["count"]),
    ("sort_by", &["subVariable"]),
    ("group_by", &["subVariable"]),
    ("keep_after", &["substring"]),
    ("keep_before", &["substring"]),
    ("keep_after_last", &["substring"]),
    ("keep_before_last", &["substring"]),
    ("starts_with", &["prefix"]),
    ("ends_with", &["suffix"]),
    ("contains", &["substring"]),
    ("ensure_starts_with", &["prefix"]),
    ("remove_beginning", &["prefix"]),
    ("remove_ending", &["suffix"]),
    ("left_pad", &["length", "pad"]),
    ("right_pad", &["length", "pad"]),
];

/// Extract formal parameter names from `<#macro name(a, b) ...>` / `<#function ...>`.
pub(crate) fn macro_parameters(text: &str, name: &str) -> Option<Vec<String>> {
    let (header_start, header_end) = find_decl_header(text, name)?;
    let (mut required, mut optional) = macro_params_decl(&text[header_start..header_end], name);
    if required.is_empty() && optional.is_empty() {
        // `<#macro box>` declares zero parameters; distinguish "declared with
        // no parameter list" from "not a declaration of `name`".
        return Some(Vec::new());
    }
    required.append(&mut optional);
    Some(required)
}

/// Formal parameters of a `<#function name(...)>` declaration (macros are
/// callable as `<@name>` and are not valid `${name(...)}` calls).
pub(crate) fn function_parameters(text: &str, name: &str) -> Option<Vec<String>> {
    let (header_start, header_end) = find_decl_header(text, name)?;
    let header = &text[header_start..header_end];
    if !header.trim_start().starts_with("<#function") {
        return None;
    }
    let (mut required, mut optional) = macro_params_decl(header, name);
    required.append(&mut optional);
    Some(required)
}

/// Whether `at` is inside a quoted string that starts scanning at `from`.
fn in_string_at(text: &str, from: usize, at: usize) -> bool {
    let b = text.as_bytes();
    let at = at.min(b.len());
    let mut quote = 0u8;
    let mut i = from.min(at);
    while i < at {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        }
        i += 1;
    }
    quote != 0
}

/// Start of the expression / line enclosing `at`, used to know where string
/// literal tracking has to begin.
fn expression_start(text: &str, at: usize) -> usize {
    for interp in cached_interps(text).iter() {
        if at >= interp.body.start && at <= interp.range.end {
            return interp.body.start;
        }
    }
    let (tags, _) = &*cached_tags(text);
    for tag in tags.iter() {
        if at >= tag.range.start && at <= tag.range.end {
            return tag.range.start;
        }
    }
    text[..at].rfind('\n').map_or(0, |p| p + 1)
}

/// Count commas at bracket depth 0, ignoring those inside strings.
fn top_level_commas(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut n = 0u32;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i = (i + 2).min(b.len());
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
            b',' if depth <= 0 => n += 1,
            _ => {}
        }
        i += 1;
    }
    n
}

/// Split `s` at top-level commas: byte ranges of each segment.
pub(crate) fn split_top_level(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut seg = 0usize;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i = (i + 2).min(b.len());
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
            b',' if depth <= 0 => {
                out.push((seg, i));
                seg = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push((seg, b.len()));
    out
}

/// Whether `s` contains a top-level single `=` (a named macro argument).
pub(crate) fn has_top_level_equals(s: &str) -> bool {
    let b = s.as_bytes();
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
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
            b'=' if depth <= 0
                && b.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(b[i - 1], b'=' | b'!' | b'<' | b'>')) =>
            {
                return true
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Find a whole-word keyword (`as`) at bracket depth 0 outside strings.
fn keyword_at(s: &str, keyword: &str) -> Option<usize> {
    let b = s.as_bytes();
    let kb = keyword.as_bytes();
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut i = 0;
    while i + kb.len() <= b.len() {
        let c = b[i];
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
        if depth == 0
            && &b[i..i + kb.len()] == kb
            && (i == 0 || !is_ident(b[i - 1]))
            && (i + kb.len() == b.len() || !is_ident(b[i + kb.len()]))
        {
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

struct CallSite {
    opener: usize,
    args_start: usize,
    args_end: usize,
    params: Vec<String>,
    label: String,
    docs: Option<String>,
}

/// Nearest enclosing `?builtin(...)` call whose arguments contain `caret`.
fn builtin_call_site(text: &str, caret: usize) -> Option<CallSite> {
    let (_, comments) = &*cached_tags(text);
    let mut search_end = caret.min(text.len());
    loop {
        let q = text[..search_end].rfind('?')?;
        search_end = q;
        if in_comment(q, comments) || in_string_at(text, expression_start(text, q), q) {
            continue;
        }
        let tail = &text[q + 1..];
        let name_len = tail.bytes().take_while(|c| is_ident(*c)).count();
        if name_len == 0 {
            continue;
        }
        let name = &tail[..name_len];
        let Some((_, params)) = BUILTIN_SIGNATURES.iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let open = q + 1 + name_len;
        if text.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        let close = find_close(text, open + 1, b')').unwrap_or(text.len());
        if caret < open + 1 || caret > close {
            continue;
        }
        return Some(CallSite {
            opener: q,
            args_start: open + 1,
            args_end: close,
            params: params.iter().map(|p| (*p).to_string()).collect(),
            label: format!("?{name}({})", params.join(", ")),
            docs: None,
        });
    }
}

/// Nearest enclosing `<@macro ...>` / `<@ns.macro ...>` call at `caret`.
fn macro_call_site(doc_path: Option<&str>, text: &str, caret: usize) -> Option<CallSite> {
    let (_, comments) = &*cached_tags(text);
    let b = text.as_bytes();
    let mut search_end = caret.min(text.len());
    loop {
        let at = text[..search_end].rfind("<@")?;
        search_end = at;
        if in_comment(at, comments) || in_string_at(text, expression_start(text, at), at) {
            continue;
        }
        let first = at + 2;
        let mut end = first;
        while end < b.len() && is_ident(b[end]) {
            end += 1;
        }
        if end == first {
            continue;
        }
        let (ns, name, display, after_name) = if b.get(end) == Some(&b'.') {
            let mut member_end = end + 1;
            while member_end < b.len() && is_ident(b[member_end]) {
                member_end += 1;
            }
            if member_end == end + 1 {
                continue;
            }
            let ns = &text[first..end];
            let member = &text[end + 1..member_end];
            (Some(ns), member, format!("{ns}.{member}"), member_end)
        } else {
            (None, &text[first..end], text[first..end].to_string(), end)
        };
        let close = find_close(text, after_name, b'>').unwrap_or(text.len());
        if caret < after_name || caret > close {
            continue;
        }
        let (params, docs) = match ns {
            None => match macro_parameters(text, name) {
                Some(params) => (
                    params,
                    Some(format!("在 `{}` 中定义的自定义指令", find_decl_header(text, name).map_or("本文件", |_| "本文件"))),
                ),
                None => continue,
            },
            Some(ns) => {
                let Some(path) = doc_path else { continue };
                let Some(rel) = alias_to_path(text, ns) else { continue };
                let Some((_, lib)) = read_template(path, &rel) else { continue };
                let Some(params) = macro_parameters(&lib, name) else { continue };
                (params, Some(format!("在 `{rel}` 中定义的自定义指令")))
            }
        };
        return Some(CallSite {
            opener: at,
            args_start: after_name,
            args_end: close,
            label: format!("<@{display}({})>", params.join(", ")),
            params,
            docs,
        });
    }
}

/// Nearest enclosing `name(...)` / `ns.name(...)` call where `name` is a
/// declared `<#function>` (same document or imported template). Built-in
/// `?name(...)` calls are handled by `builtin_call_site`.
fn function_call_site(doc_path: Option<&str>, text: &str, caret: usize) -> Option<CallSite> {
    let (_, comments) = &*cached_tags(text);
    let b = text.as_bytes();
    let mut search = caret.min(b.len());
    loop {
        let open = text[..search].rfind('(')?;
        search = open;
        if in_comment(open, comments) || in_string_at(text, expression_start(text, open), open) {
            continue;
        }
        let mut name_end = open;
        while name_end > 0 && b[name_end - 1].is_ascii_whitespace() {
            name_end -= 1;
        }
        if name_end == 0 || !is_ident(b[name_end - 1]) {
            continue;
        }
        let mut name_start = name_end;
        while name_start > 0 && is_ident(b[name_start - 1]) {
            name_start -= 1;
        }
        if b[name_start].is_ascii_digit() {
            continue;
        }
        // `?builtin(...)` is not a declared function call.
        if name_start > 0 && b[name_start - 1] == b'?' {
            continue;
        }
        let (ns, name) = if name_start > 0 && b[name_start - 1] == b'.' {
            let dot = name_start - 1;
            let mut alias_start = dot;
            while alias_start > 0 && is_ident(b[alias_start - 1]) {
                alias_start -= 1;
            }
            if alias_start == dot {
                continue;
            }
            (Some(&text[alias_start..dot]), &text[name_start..name_end])
        } else {
            (None, &text[name_start..name_end])
        };
        let close = find_close(text, open + 1, b')').unwrap_or(b.len());
        if caret > close {
            continue;
        }
        let (params, display, docs) = match ns {
            None => {
                let Some(params) = function_parameters(text, name) else { continue };
                (
                    params,
                    name.to_string(),
                    Some("在本文件中定义的自定义函数".to_string()),
                )
            }
            Some(ns) => {
                let Some(path) = doc_path else { continue };
                let Some(rel) = alias_to_path(text, ns) else { continue };
                let Some((_, lib)) = read_template(path, &rel) else { continue };
                let Some(params) = function_parameters(&lib, name) else { continue };
                (params, format!("{ns}.{name}"), Some(format!("在 `{rel}` 中定义的自定义函数")))
            }
        };
        let label = format!("{display}({})", params.join(", "));
        return Some(CallSite {
            opener: open,
            args_start: open + 1,
            args_end: close,
            params,
            label,
            docs,
        });
    }
}

/// Build signature help for `?builtin(...)`, `<@macro ...>` or a declared
/// function call at the caret.
pub(crate) fn signature_help_at(text: &str, offset_at: usize) -> Option<SignatureHelp> {
    signature_help_with(None, text, offset_at)
}

pub(crate) fn signature_help_with(doc_path: Option<&str>, text: &str, offset_at: usize) -> Option<SignatureHelp> {
    if offset_at > text.len() {
        return None;
    }
    // Pick whichever call opened most recently: an earlier `?xxx` or closed
    // call in the document must not shadow the call the caret is actually in.
    let builtin = builtin_call_site(text, offset_at);
    let mac = macro_call_site(doc_path, text, offset_at);
    let func = function_call_site(doc_path, text, offset_at);
    let site = [builtin, mac, func].into_iter().flatten().max_by_key(|s| s.opener)?;
    let active = top_level_commas(&text[site.args_start..offset_at.min(site.args_end)]);
    let active_parameter = active.min(site.params.len().saturating_sub(1) as u32);
    Some(SignatureHelp {
        signatures: vec![Signature {
            label: site.label,
            documentation: site.docs,
            parameters: site
                .params
                .into_iter()
                .map(|p| Parameter {
                    label: ParameterLabel::Text(p),
                    documentation: None,
                })
                .collect(),
        }],
        active_signature: 0,
        active_parameter,
    })
}

/// Inlay hints: show the source list of a loop variable and the formal name
/// for positional macro arguments.
pub(crate) fn inlay_hints_at(text: &str, range: EditorRange) -> Vec<InlayHint> {
    inlay_hints_with(None, text, range)
}

pub(crate) fn inlay_hints_with(doc_path: Option<&str>, text: &str, range: EditorRange) -> Vec<InlayHint> {
    let mut out = Vec::new();
    let start = offset(text, range.start).unwrap_or(0);
    let end = offset(text, range.end).unwrap_or(text.len());
    let (tags, comments) = &*cached_tags(text);

    // `<#list xs as item>` → hint `← xs` after `item`.
    for tag in tags.iter() {
        if tag.closing || tag.name != "list" || in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(arg) = &tag.argument else { continue };
        let raw = &text[arg.clone()];
        let Some(as_at) = keyword_at(raw, "as") else { continue };
        let source = raw[..as_at].trim();
        let names_raw = &raw[as_at + 2..];
        let names = names_raw.trim_start();
        let name_len = names.bytes().take_while(|b| is_ident(*b)).count();
        if source.is_empty() || name_len == 0 {
            continue;
        }
        let name_start = arg.start + as_at + 2 + (names_raw.len() - names.len());
        let hint_at = name_start + name_len;
        if (start..=end).contains(&hint_at) {
            out.push(
                InlayHint::new(position(text, hint_at), format!(" ← {source}"))
                    .tooltip(format!("来自 `{source}`")),
            );
        }
    }

    // `<@macro 1, 2/>` / `<@ns.macro 1, 2/>` → hint parameter names before
    // positional arguments. Uses the cached call scanner, so comments and
    // strings (e.g. `<#-- <@box 1/> -->`) never produce hints.
    for call in cached_calls(text, comments).iter() {
        let Some(arg) = &call.arg else { continue };
        let params = match &call.ns {
            None => macro_parameters(text, &call.name),
            Some(ns) => doc_path
                .and_then(|p| alias_to_path(text, ns).and_then(|rel| read_template(p, &rel)))
                .and_then(|(_, lib)| macro_parameters(&lib, &call.name)),
        };
        let Some(params) = params else { continue };
        for (idx, (seg_start, seg_end)) in split_top_level(&text[arg.clone()]).into_iter().enumerate() {
            if idx >= params.len() {
                break;
            }
            let seg = &text[arg.start + seg_start..arg.start + seg_end];
            let trimmed = seg.trim();
            if trimmed.is_empty() || trimmed == "/" || has_top_level_equals(trimmed) {
                continue;
            }
            let lead = seg.len() - seg.trim_start().len();
            let hint_at = arg.start + seg_start + lead;
            if (start..=end).contains(&hint_at) {
                out.push(
                    InlayHint::new(position(text, hint_at), format!("{}: ", params[idx]))
                        .kind(InlayKind::Parameter),
                );
            }
        }
    }

    // `?builtin(arg1, arg2)` → hint parameter names before positional
    // arguments using the built-in signature table (option 12).
    for er in expression_ranges(text) {
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        let mut i = 0;
        while i + 1 < toks.len() {
            let tok_text = toks[i].text(text);
            if toks[i].kind == ETokKind::Ident
                && tok_text.len() > 1
                && tok_text.starts_with('?')
                && toks[i + 1].text(text) == "("
            {
                let name = &tok_text[1..];
                if let Some((_, params)) = BUILTIN_SIGNATURES.iter().find(|(n, _)| *n == name) {
                    if !params.is_empty() && params[0] != "..." {
                        let open = toks[i + 1].end;
                        let close = find_close(text, open, b')').unwrap_or(er.range.end);
                        let inner = &text[open..close.min(text.len())];
                        for (idx, (s, e)) in split_top_level(inner).into_iter().enumerate() {
                            if idx >= params.len() {
                                break;
                            }
                            let seg = &inner[s..e];
                            let trimmed = seg.trim();
                            if trimmed.is_empty() || seg.contains('=') || seg.contains("->") {
                                continue;
                            }
                            let lead = seg.len() - seg.trim_start().len();
                            let hint_at = open + s + lead;
                            if (start..=end).contains(&hint_at) {
                                out.push(
                                    InlayHint::new(position(text, hint_at), format!("{}: ", params[idx]))
                                        .kind(InlayKind::Parameter),
                                );
                            }
                        }
                    }
                }
                i += 2;
                continue;
            }
            i += 1;
        }
    }

    // `</#list>` deep in nesting → hint naming the matching opening tag.
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |at: usize| line_starts.partition_point(|s| *s <= at) - 1;
    let mut open: Vec<&Tag> = Vec::new();
    for tag in tags.iter() {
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
pub(crate) fn enclosing_block(text: &str, at: usize) -> Option<Range<usize>> {
    let (tags, _) = &*cached_tags(text);
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut best: Option<(usize, usize, usize)> = None;
    for tag in tags.iter() {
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
pub(crate) fn html_tag_range(text: &str, at: usize) -> Option<Range<usize>> {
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
pub(crate) fn embedded_ranges(text: &str, tag: &str, comments: &[Range<usize>]) -> Vec<Range<usize>> {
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
        let (_, comments) = &*cached_tags(&doc.text);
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
            .iter()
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
        signature_help_with(Some(&doc.path), &doc.text, offset(&doc.text, at)?)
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
        for interp in cached_interps(text).iter() {
            if off >= interp.range.start && off <= interp.range.end {
                push(interp.range.clone());
                break;
            }
        }
        let (tags, _) = &*cached_tags(text);
        for tag in tags.iter() {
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
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
            return Vec::new();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let Some((start, end)) = word_at(&doc.text, offset_at) else {
            return Vec::new();
        };
        document_highlight_occurrences(&doc.text, start, end)
            .into_iter()
            .map(|(s, e)| DocHighlight {
                range: EditorRange::new(position(&doc.text, s), position(&doc.text, e)),
                kind: "text".into(),
            })
            .collect()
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
                return Err(Error::Invalid("FreeMarker 文档超过 2 MiB：请选中一段后格式化".into()));
            }
        }
        let cfg = Config::load_for(&doc.path);
        Ok(format_edits_full(
            &doc.text,
            range,
            &options,
            if cfg.source == "settings" || cfg.print_width != 80 { cfg.print_width } else { effective_print_width() },
            if cfg.indent_size > 0 { cfg.indent_size } else { effective_indent_size() },
            if cfg.blank_lines_after_macro > 0 { cfg.blank_lines_after_macro } else { blank_lines_after_macro() },
            cfg.use_tabs,
        ))
    }

    /// Reference counts above `<#macro>` / `<#function>` declarations.
    fn code_lenses(&mut self, doc: &Document) -> Vec<CodeLens> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let text = clipped(&doc.text);
        let (tags, _) = &*cached_tags(text);
        let line_starts = line_starts_of(text);
        let mut out = Vec::new();
        for tag in tags.iter() {
            if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") {
                continue;
            }
            let Some(arg) = &tag.argument else { continue };
            let raw = text[arg.clone()].trim_start();
            let name = raw.split(|c: char| c.is_whitespace() || c == '=' || c == '(').next().unwrap_or("");
            if !valid_name(name) {
                continue;
            }
            let count = count_references(text, name);
            let line = line_of_offset(&line_starts, tag.range.start);
            // Clickable call-site lens: jump to the first call (option 6).
            let (command, argument) = match find_call_site(text, name) {
                Some((s, _e)) => {
                    let pos = position(text, s);
                    (
                        COMMAND_GO_TO_DECLARATION.to_string(),
                        Some(location_argument(&doc.path, pos.line, pos.character)),
                    )
                }
                None => (String::new(), None),
            };
            out.push(CodeLens {
                range: EditorRange::new(Position { line, character: 0 }, Position { line, character: 0 }),
                title: format!("{count} reference{}", if count == 1 { "" } else { "s" }),
                command,
                argument,
            });
        }
        out
    }

    /// CSS colour swatches in `<style>` blocks and `style="..."` attributes,
    /// plus resolved `var(--custom-property)` references (option 36).
    fn colors(&mut self, doc: &Document) -> Vec<ColorInfo> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let mut out = css_colors(&doc.text);
        if Config::load_for(&doc.path).css_vars {
            let vars = css_var_color_infos(&doc.text);
            out.extend(vars);
            out.sort_by_key(|c| {
                (
                    c.range.start.line,
                    c.range.start.character,
                    c.range.end.line,
                    c.range.end.character,
                )
            });
            out.dedup_by(|a, b| a.range == b.range);
            out.truncate(2500);
        }
        out
    }

    /// Replacement strings offered when the user picks another colour.
    fn color_presentations(&mut self, _doc: &Document, color: ColorInfo) -> Vec<String> {
        css_color_presentations(&color)
    }

    /// Structure view (API 1.10): same declarations as the syntax outline,
    /// with signature/value details and parent nesting for macros/functions.
    fn document_symbols(&mut self, doc: &Document) -> Vec<DocumentSymbol> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let text = clipped(&doc.text);
        let (symbols, _) = &*cached_structure(text);
        let (tags, _) = &*cached_tags(text);
        let mut out = Vec::new();
        for sym in symbols.iter().take(4000) {
            let tag = tags.iter().find(|t| {
                !t.closing
                    && t.range.start <= sym.name_range.start
                    && sym.name_range.end <= t.range.end
                    && t.argument
                        .as_ref()
                        .is_some_and(|a| a.start <= sym.name_range.start && sym.name_range.start <= a.end)
            });
            let kind = match tag.map(|t| t.name.as_str()) {
                Some("macro") => "macro",
                Some("function") => "function",
                Some("include" | "import" | "namespace") => "module",
                _ => "field",
            };
            let detail = tag.map(|t| symbol_detail(text, t, &sym.name)).unwrap_or_default();
            out.push(DocumentSymbol {
                name: sym.name.clone(),
                detail,
                kind: kind.to_string(),
                range: EditorRange::new(position(text, sym.range.start), position(text, sym.range.end)),
                selection_range: EditorRange::new(
                    position(text, sym.name_range.start),
                    position(text, sym.name_range.end),
                ),
                parent: sym.parent.map(|p| p as u32),
            });
        }
        out
    }

    /// Go to Implementation: macros/functions are concrete definitions, so
    /// this resolves like Go to Declaration (including imported members and
    /// scoped bindings).
    fn implementation(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        definition_locations(doc, at)
    }

    /// Go to Type Definition: an import alias or template path resolves to
    /// the imported template, `alias.member` to the member declaration (or
    /// the imported template when the member is not declared there), and
    /// everything else falls back to the normal declaration target.
    fn type_definition(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
            return Vec::new();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let origin = Position { line: 0, character: 0 };
        let file_at = |abs: String| Location { path: abs, range: EditorRange::new(origin, origin) };
        for refr in scan_template_refs(&doc.text).iter() {
            if refr.alias.is_none() {
                continue;
            }
            let on_path =
                refr.literal.start + 1 <= offset_at && offset_at <= refr.literal.end.saturating_sub(1);
            let on_alias = refr
                .alias
                .as_ref()
                .is_some_and(|(_, r)| r.start <= offset_at && offset_at < r.end);
            if on_path || on_alias {
                if let Some((abs, _)) = read_template(&doc.path, &refr.path) {
                    return vec![file_at(abs)];
                }
            }
        }
        let Some((start, end)) = word_at(&doc.text, offset_at) else {
            return Vec::new();
        };
        let before = &doc.text[..start];
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            if let Some((a_start, a_end)) = word_at(head, head.len()) {
                let alias = &head[a_start..a_end];
                if let Some(path) = alias_to_path(&doc.text, alias) {
                    if let Some((abs, lib)) = read_template(&doc.path, &path) {
                        let name = &doc.text[start..end];
                        return vec![match find_decl_header(&lib, name) {
                            Some((h0, h1)) => Location {
                                path: abs,
                                range: EditorRange::new(position(&lib, h0), position(&lib, h1)),
                            },
                            None => file_at(abs),
                        }];
                    }
                }
            }
        }
        if doc.text.as_bytes().get(end) == Some(&b'.') {
            if let Some(path) = alias_to_path(&doc.text, &doc.text[start..end]) {
                if let Some((abs, _)) = read_template(&doc.path, &path) {
                    return vec![file_at(abs)];
                }
            }
        }
        definition_locations(doc, at)
    }

    /// Gutter actions on macro/function call lines: clicking the navigate icon
    /// jumps to the `<#macro>` declaration in this template or the imported one.
    fn gutter_actions(&mut self, doc: &Document) -> Vec<GutterAction> {
        macro_call_gutter_actions(doc)
    }
}

/// Resolution shared by Go to Declaration, Implementation and Type Definition:
/// template paths, imported members, loop/parameter scopes and same-document
/// declarations.
pub(crate) fn definition_locations(doc: &Document, at: Position) -> Vec<Location> {
    if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
        return Vec::new();
    }
    let Some(offset_at) = offset(&doc.text, at) else {
        return Vec::new();
    };
    // Inside a template path literal: jump to the referenced file.
    for refr in scan_template_refs(&doc.text).iter() {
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
    // Loop variables and macro/function parameters shadow document
    // declarations inside their block.
    if !before.ends_with("<@") && !before.ends_with("</@") {
        if let Some(binding) = scope_bindings_at(&doc.text, offset_at).into_iter().find(|b| b.name == name) {
            return vec![Location {
                path: doc.path.clone(),
                range: EditorRange::new(
                    position(&doc.text, binding.name_range.start),
                    position(&doc.text, binding.name_range.end),
                ),
            }];
        }
    }
    let Some((header_start, header_end)) = find_decl_header(&doc.text, name) else {
        return Vec::new();
    };
    vec![Location {
        path: doc.path.clone(),
        range: EditorRange::new(position(&doc.text, header_start), position(&doc.text, header_end)),
    }]
}

fn truncate_detail(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn symbol_detail(text: &str, tag: &Tag, name: &str) -> String {
    match tag.name.as_str() {
        "macro" | "function" => {
            let (mut required, mut optional) = macro_params_decl(&text[tag.range.clone()], name);
            required.append(&mut optional);
            if required.is_empty() {
                String::new()
            } else {
                format!("({})", required.join(", "))
            }
        }
        "assign" | "global" | "local" => {
            let Some(arg) = &tag.argument else { return String::new() };
            let raw = &text[arg.clone()];
            let after = raw.trim_start().strip_prefix(name).unwrap_or(raw.trim_start()).trim_start();
            let value = after.strip_prefix('=').unwrap_or(after).trim();
            truncate_detail(value, 60)
        }
        _ => match &tag.argument {
            Some(arg) => truncate_detail(text[arg.clone()].trim(), 60),
            None => String::new(),
        },
    }
}


// ---- CSS colour previews ------------------------------------------------------------

/// All CSS named colours (lowercase, including the `gray`/`grey` aliases)
/// with their RGB values.
const CSS_NAMED_COLORS: &[(&str, u8, u8, u8)] = &[
    ("aliceblue", 240, 248, 255),
    ("antiquewhite", 250, 235, 215),
    ("aqua", 0, 255, 255),
    ("aquamarine", 127, 255, 212),
    ("azure", 240, 255, 255),
    ("beige", 245, 245, 220),
    ("bisque", 255, 228, 196),
    ("black", 0, 0, 0),
    ("blanchedalmond", 255, 235, 205),
    ("blue", 0, 0, 255),
    ("blueviolet", 138, 43, 226),
    ("brown", 165, 42, 42),
    ("burlywood", 222, 184, 135),
    ("cadetblue", 95, 158, 160),
    ("chartreuse", 127, 255, 0),
    ("chocolate", 210, 105, 30),
    ("coral", 255, 127, 80),
    ("cornflowerblue", 100, 149, 237),
    ("cornsilk", 255, 248, 220),
    ("crimson", 220, 20, 60),
    ("cyan", 0, 255, 255),
    ("darkblue", 0, 0, 139),
    ("darkcyan", 0, 139, 139),
    ("darkgoldenrod", 184, 134, 11),
    ("darkgray", 169, 169, 169),
    ("darkgreen", 0, 100, 0),
    ("darkgrey", 169, 169, 169),
    ("darkkhaki", 189, 183, 107),
    ("darkmagenta", 139, 0, 139),
    ("darkolivegreen", 85, 107, 47),
    ("darkorange", 255, 140, 0),
    ("darkorchid", 153, 50, 204),
    ("darkred", 139, 0, 0),
    ("darksalmon", 233, 150, 122),
    ("darkseagreen", 143, 188, 143),
    ("darkslateblue", 72, 61, 139),
    ("darkslategray", 47, 79, 79),
    ("darkslategrey", 47, 79, 79),
    ("darkturquoise", 0, 206, 209),
    ("darkviolet", 148, 0, 211),
    ("deeppink", 255, 20, 147),
    ("deepskyblue", 0, 191, 255),
    ("dimgray", 105, 105, 105),
    ("dimgrey", 105, 105, 105),
    ("dodgerblue", 30, 144, 255),
    ("firebrick", 178, 34, 34),
    ("floralwhite", 255, 250, 240),
    ("forestgreen", 34, 139, 34),
    ("fuchsia", 255, 0, 255),
    ("gainsboro", 220, 220, 220),
    ("ghostwhite", 248, 248, 255),
    ("gold", 255, 215, 0),
    ("goldenrod", 218, 165, 32),
    ("gray", 128, 128, 128),
    ("green", 0, 128, 0),
    ("greenyellow", 173, 255, 47),
    ("grey", 128, 128, 128),
    ("honeydew", 240, 255, 240),
    ("hotpink", 255, 105, 180),
    ("indianred", 205, 92, 92),
    ("indigo", 75, 0, 130),
    ("ivory", 255, 255, 240),
    ("khaki", 240, 230, 140),
    ("lavender", 230, 230, 250),
    ("lavenderblush", 255, 240, 245),
    ("lawngreen", 124, 252, 0),
    ("lemonchiffon", 255, 250, 205),
    ("lightblue", 173, 216, 230),
    ("lightcoral", 240, 128, 128),
    ("lightcyan", 224, 255, 255),
    ("lightgoldenrodyellow", 250, 250, 210),
    ("lightgray", 211, 211, 211),
    ("lightgreen", 144, 238, 144),
    ("lightgrey", 211, 211, 211),
    ("lightpink", 255, 182, 193),
    ("lightsalmon", 255, 160, 122),
    ("lightseagreen", 32, 178, 170),
    ("lightskyblue", 135, 206, 250),
    ("lightslategray", 119, 136, 153),
    ("lightslategrey", 119, 136, 153),
    ("lightsteelblue", 176, 196, 222),
    ("lightyellow", 255, 255, 224),
    ("lime", 0, 255, 0),
    ("limegreen", 50, 205, 50),
    ("linen", 250, 240, 230),
    ("magenta", 255, 0, 255),
    ("maroon", 128, 0, 0),
    ("mediumaquamarine", 102, 205, 170),
    ("mediumblue", 0, 0, 205),
    ("mediumorchid", 186, 85, 211),
    ("mediumpurple", 147, 112, 219),
    ("mediumseagreen", 60, 179, 113),
    ("mediumslateblue", 123, 104, 238),
    ("mediumspringgreen", 0, 250, 154),
    ("mediumturquoise", 72, 209, 204),
    ("mediumvioletred", 199, 21, 133),
    ("midnightblue", 25, 25, 112),
    ("mintcream", 245, 255, 250),
    ("mistyrose", 255, 228, 225),
    ("moccasin", 255, 228, 181),
    ("navajowhite", 255, 222, 173),
    ("navy", 0, 0, 128),
    ("oldlace", 253, 245, 230),
    ("olive", 128, 128, 0),
    ("olivedrab", 107, 142, 35),
    ("orange", 255, 165, 0),
    ("orangered", 255, 69, 0),
    ("orchid", 218, 112, 214),
    ("palegoldenrod", 238, 232, 170),
    ("palegreen", 152, 251, 152),
    ("paleturquoise", 175, 238, 238),
    ("palevioletred", 219, 112, 147),
    ("papayawhip", 255, 239, 213),
    ("peachpuff", 255, 218, 185),
    ("peru", 205, 133, 63),
    ("pink", 255, 192, 203),
    ("plum", 221, 160, 221),
    ("powderblue", 176, 224, 230),
    ("purple", 128, 0, 128),
    ("rebeccapurple", 102, 51, 153),
    ("red", 255, 0, 0),
    ("rosybrown", 188, 143, 143),
    ("royalblue", 65, 105, 225),
    ("saddlebrown", 139, 69, 19),
    ("salmon", 250, 128, 114),
    ("sandybrown", 244, 164, 96),
    ("seagreen", 46, 139, 87),
    ("seashell", 255, 245, 238),
    ("sienna", 160, 82, 45),
    ("silver", 192, 192, 192),
    ("skyblue", 135, 206, 235),
    ("slateblue", 106, 90, 205),
    ("slategray", 112, 128, 144),
    ("slategrey", 112, 128, 144),
    ("snow", 255, 250, 250),
    ("springgreen", 0, 255, 127),
    ("steelblue", 70, 130, 180),
    ("tan", 210, 180, 140),
    ("teal", 0, 128, 128),
    ("thistle", 216, 191, 216),
    ("tomato", 255, 99, 71),
    ("turquoise", 64, 224, 208),
    ("violet", 238, 130, 238),
    ("wheat", 245, 222, 179),
    ("white", 255, 255, 255),
    ("whitesmoke", 245, 245, 245),
    ("yellow", 255, 255, 0),
    ("yellowgreen", 154, 205, 50),
];

fn css_inside_expression(tags: &[Tag], interps: &[Interp], at: usize) -> bool {
    let ti = tags.partition_point(|t| t.range.start <= at);
    if ti > 0 && at < tags[ti - 1].range.end {
        return true;
    }
    let ii = interps.partition_point(|x| x.range.start <= at);
    ii > 0 && at < interps[ii - 1].range.end
}

/// CSS contexts where colour literals are meaningful: `<style>` element bodies
/// and HTML `style="..."` / `style='...'` attribute values.
fn css_context_ranges(text: &str, comments: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut ranges = embedded_ranges(text, "style", comments);
    let b = text.as_bytes();
    let (tags, _) = &*cached_tags(text);
    let interps = cached_interps(text);
    let mut i = 0;
    while i + 6 <= b.len() {
        if (b[i] == b's' || b[i] == b'S') && text[i..i + 5].eq_ignore_ascii_case("style") {
            let before_ok = i == 0 || (!is_ident(b[i - 1]) && b[i - 1] != b'-');
            let mut j = i + 5;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if before_ok && b.get(j) == Some(&b'=') {
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if let Some(&q) = b.get(j) {
                    if q == b'"' || q == b'\'' {
                        let start = j + 1;
                        if let Some(rel) = text[start..].find(q as char) {
                            let end = start + rel;
                            if !in_comment(i, comments) && !css_inside_expression(&tags, &interps, i) {
                                ranges.push(start..end);
                            }
                            i = end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    ranges.retain(|r| !in_comment(r.start, comments) && !css_inside_expression(&tags, &interps, r.start));
    ranges.sort_by_key(|r| (r.start, r.end));
    ranges.dedup();
    ranges
}

fn css_parse_channel(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.parse().ok()?;
        Some((v / 100.0).clamp(0.0, 1.0))
    } else {
        let v: f32 = s.parse().ok()?;
        Some((v / 255.0).clamp(0.0, 1.0))
    }
}

fn css_parse_alpha(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.parse().ok()?;
        Some((v / 100.0).clamp(0.0, 1.0))
    } else {
        let v: f32 = s.parse().ok()?;
        Some(v.clamp(0.0, 1.0))
    }
}

fn css_split_args(inner: &str) -> Vec<&str> {
    inner
        .split(|c: char| c.is_whitespace() || c == ',' || c == '/')
        .filter(|s| !s.is_empty())
        .collect()
}

fn css_parse_rgb(inner: &str) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let r = css_parse_channel(parts[0])?;
    let g = css_parse_channel(parts[1])?;
    let b = css_parse_channel(parts[2])?;
    let a = if parts.len() == 4 { css_parse_alpha(parts[3])? } else { 1.0 };
    Some((r, g, b, a))
}

fn css_hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0))
}

fn css_parse_hue(text: &str) -> Option<f32> {
    let t = text.trim();
    if let Some(v) = t.strip_suffix("turn").and_then(|x| x.parse::<f32>().ok()) {
        Some(v * 360.0)
    } else if let Some(v) = t.strip_suffix("grad").and_then(|x| x.parse::<f32>().ok()) {
        Some(v * 0.9)
    } else if let Some(v) = t.strip_suffix("rad").and_then(|x| x.parse::<f32>().ok()) {
        Some(v.to_degrees())
    } else {
        t.trim_end_matches("deg").trim().parse::<f32>().ok()
    }
}

fn css_parse_percent(s: &str) -> Option<f32> {
    let v: f32 = s.trim().trim_end_matches('%').parse().ok()?;
    Some((v / 100.0).clamp(0.0, 1.0))
}

fn css_parse_hsl(inner: &str) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let hue = css_parse_hue(parts[0])?;
    let s = css_parse_percent(parts[1])?;
    let l = css_parse_percent(parts[2])?;
    let a = if parts.len() == 4 { css_parse_alpha(parts[3])? } else { 1.0 };
    let (r, g, b) = css_hsl_to_rgb(hue, s, l);
    Some((r, g, b, a))
}

/// CSS Color 4 `hwb()`: hue plus whiteness and blackness percentages.
fn css_parse_hwb(inner: &str) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let hue = css_parse_hue(parts[0])?;
    let w = css_parse_percent(parts[1])?;
    let bl = css_parse_percent(parts[2])?;
    let a = if parts.len() == 4 { css_parse_alpha(parts[3])? } else { 1.0 };
    let (r, g, b) = if w + bl >= 1.0 {
        let gray = w / (w + bl);
        (gray, gray, gray)
    } else {
        let (r, g, b) = css_hsl_to_rgb(hue, 1.0, 0.5);
        let f = 1.0 - w - bl;
        (r * f + w, g * f + w, b * f + w)
    };
    Some((r, g, b, a))
}

fn css_srgb_gamma(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Convert CIE XYZ (D50, scaled 0..1) to sRGB (0..1), adapting to D65.
fn css_xyz_d50_to_srgb(x: f32, y: f32, z: f32) -> (f32, f32, f32) {
    // Bradford chromatic adaptation D50 -> D65 (CSS Color 4 sample code).
    let x65 = 0.955473421488075 * x - 0.02309845494876471 * y + 0.06325924320057072 * z;
    let y65 = -0.0283697093338637 * x + 1.0099953980813041 * y + 0.021041441191917323 * z;
    let z65 = 0.012314014864481998 * x - 0.020507649298898964 * y + 1.330365926242124 * z;
    // XYZ D65 -> linear sRGB (CSS Color 4 sample code).
    let lr = 12831.0 / 3959.0 * x65 - 329.0 / 214.0 * y65 - 1974.0 / 3959.0 * z65;
    let lg = -851781.0 / 878810.0 * x65 + 1648619.0 / 878810.0 * y65 + 36519.0 / 878810.0 * z65;
    let lb = 705.0 / 12673.0 * x65 - 2585.0 / 12673.0 * y65 + 705.0 / 667.0 * z65;
    (css_srgb_gamma(lr), css_srgb_gamma(lg), css_srgb_gamma(lb))
}

/// CIE L*a*b* (D50) to sRGB.
fn css_lab_to_srgb(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let kappa = 24389.0 / 27.0;
    let epsilon = 216.0 / 24389.0;
    let f1 = (l + 16.0) / 116.0;
    let f0 = a / 500.0 + f1;
    let f2 = f1 - b / 200.0;
    let inv = |t: f32| {
        let t3 = t * t * t;
        if t3 > epsilon { t3 } else { (116.0 * t - 16.0) / kappa }
    };
    let y = if l > kappa * epsilon {
        f1 * f1 * f1
    } else {
        l / kappa
    };
    // D50 white point used by CSS Color 4.
    let wx = 0.3457 / 0.3585;
    let wz = (1.0 - 0.3457 - 0.3585) / 0.3585;
    css_xyz_d50_to_srgb(inv(f0) * wx, y, inv(f2) * wz)
}

/// Oklab to sRGB (CSS Color 4 sample code).
fn css_oklab_to_srgb(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;
    let lr = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
    let lg = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
    let lb = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3;
    (css_srgb_gamma(lr), css_srgb_gamma(lg), css_srgb_gamma(lb))
}

/// Number or percentage where `100%` maps to `full`.
fn css_parse_number_or_percent(s: &str, full: f32) -> Option<f32> {
    let t = s.trim();
    if let Some(p) = t.strip_suffix('%') {
        Some(p.trim().parse::<f32>().ok()? / 100.0 * full)
    } else {
        t.parse::<f32>().ok()
    }
}

/// `lab()` (L 0..100, a/b 100% = 125) or `oklab()` (L 0..1, a/b 100% = 0.4).
fn css_parse_lab_like(inner: &str, l_max: f32, ab_max: f32) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let l = css_parse_number_or_percent(parts[0], l_max)?.clamp(0.0, l_max);
    let a = css_parse_number_or_percent(parts[1], ab_max)?;
    let b = css_parse_number_or_percent(parts[2], ab_max)?;
    let alpha = if parts.len() == 4 { css_parse_alpha(parts[3])? } else { 1.0 };
    Some((l, a, b, alpha))
}

/// `lch()` (L 0..100, C 100% = 150, hue angle) or `oklch()` (L 0..1,
/// C 100% = 0.4, hue angle).
fn css_parse_lch_like(inner: &str, l_max: f32, c_max: f32) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let l = css_parse_number_or_percent(parts[0], l_max)?.clamp(0.0, l_max);
    let c = css_parse_number_or_percent(parts[1], c_max)?.max(0.0);
    let h = css_parse_hue(parts[2])?;
    let alpha = if parts.len() == 4 { css_parse_alpha(parts[3])? } else { 1.0 };
    Some((l, c, h, alpha))
}

fn css_lab_srgb(l: f32, a: f32, b: f32, l_max: f32) -> (f32, f32, f32) {
    if l_max <= 1.0 {
        css_oklab_to_srgb(l, a, b)
    } else {
        css_lab_to_srgb(l, a, b)
    }
}

fn css_lab_color(inner: &str, l_max: f32, ab_max: f32) -> Option<(f32, f32, f32, f32)> {
    let (l, a, b, alpha) = css_parse_lab_like(inner, l_max, ab_max)?;
    let (r, g, bl) = css_lab_srgb(l, a, b, l_max);
    Some((r, g, bl, alpha))
}

fn css_lch_color(inner: &str, l_max: f32, c_max: f32) -> Option<(f32, f32, f32, f32)> {
    let (l, c, h, alpha) = css_parse_lch_like(inner, l_max, c_max)?;
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let (r, g, bl) = css_lab_srgb(l, a, b, l_max);
    Some((r, g, bl, alpha))
}

fn css_mat3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// XYZ D65 -> sRGB (0..1, clipped) using the CSS Color 4 sample matrices.
fn css_xyz_d65_to_srgb(x: f32, y: f32, z: f32) -> (f32, f32, f32) {
    let lr = 12831.0 / 3959.0 * x - 329.0 / 214.0 * y - 1974.0 / 3959.0 * z;
    let lg = -851781.0 / 878810.0 * x + 1648619.0 / 878810.0 * y + 36519.0 / 878810.0 * z;
    let lb = 705.0 / 12673.0 * x - 2585.0 / 12673.0 * y + 705.0 / 667.0 * z;
    (css_srgb_gamma(lr), css_srgb_gamma(lg), css_srgb_gamma(lb))
}

fn css_srgb_to_linear(c: f32) -> f32 {
    let a = c.abs();
    if a <= 0.04045 {
        c / 12.92
    } else {
        c.signum() * ((a + 0.055) / 1.055).powf(2.4)
    }
}

const CSS_DISPLAY_P3_TO_XYZ_D65: [[f32; 3]; 3] = [
    [0.4865709486482162, 0.26566769316909306, 0.1982172852343625],
    [0.2289745640697488, 0.6917385218365064, 0.079286914093745],
    [0.0, 0.04511338185890264, 1.043944368900976],
];
const CSS_A98_TO_XYZ_D65: [[f32; 3]; 3] = [
    [0.5766690429101305, 0.1855582379065463, 0.1882286462349947],
    [0.29734497525053605, 0.6273635662554661, 0.07529145849399788],
    [0.02703136138641234, 0.07068885253582723, 0.9913375368376388],
];
const CSS_PROPHOTO_TO_XYZ_D50: [[f32; 3]; 3] = [
    [0.7977604896723027, 0.13518583717574031, 0.0313493495815248],
    [0.2880711282292934, 0.7118432178101014, 0.00008565396060525902],
    [0.0, 0.0, 0.8251046025104601],
];
const CSS_REC2020_TO_XYZ_D65: [[f32; 3]; 3] = [
    [0.6369580483012914, 0.14461690358620832, 0.1688809751641721],
    [0.2627002120112671, 0.6779980715188708, 0.05930171646986196],
    [0.0, 0.028072693049087428, 1.060985057710791],
];

fn css_prophoto_decode(v: f32) -> f32 {
    let a = v.abs();
    if a <= 16.0 / 512.0 {
        v / 16.0
    } else {
        v.signum() * a.powf(1.8)
    }
}

fn css_rec2020_decode(v: f32) -> f32 {
    const ALPHA: f32 = 1.09929682680944;
    const BETA: f32 = 0.018053968510807;
    let a = v.abs();
    if a < 4.5 * BETA {
        v / 4.5
    } else {
        v.signum() * ((a + ALPHA - 1.0) / ALPHA).powf(1.0 / 0.45)
    }
}

/// CSS Color 4 `color(...)`: predefined RGB spaces (srgb, srgb-linear,
/// display-p3, a98-rgb, prophoto-rgb, rec2020) and CIE XYZ (xyz, xyz-d65,
/// xyz-d50), with fractional values, percentages and `/ alpha`.
fn css_parse_color_fn(inner: &str) -> Option<(f32, f32, f32, f32)> {
    let parts = css_split_args(inner);
    if parts.len() < 4 || parts.len() > 5 {
        return None;
    }
    let space = parts[0].to_ascii_lowercase();
    let mut channels = [0.0f32; 3];
    for (i, part) in parts[1..4].iter().enumerate() {
        channels[i] = css_parse_number_or_percent(part, 1.0)?;
    }
    let alpha = if parts.len() == 5 { css_parse_alpha(parts[4])? } else { 1.0 };
    let rgb = match space.as_str() {
        "srgb" => (
            channels[0].clamp(0.0, 1.0),
            channels[1].clamp(0.0, 1.0),
            channels[2].clamp(0.0, 1.0),
        ),
        "srgb-linear" => (
            css_srgb_gamma(channels[0]),
            css_srgb_gamma(channels[1]),
            css_srgb_gamma(channels[2]),
        ),
        "display-p3" => {
            let lin = [
                css_srgb_to_linear(channels[0]),
                css_srgb_to_linear(channels[1]),
                css_srgb_to_linear(channels[2]),
            ];
            let [x, y, z] = css_mat3(CSS_DISPLAY_P3_TO_XYZ_D65, lin);
            css_xyz_d65_to_srgb(x, y, z)
        }
        "a98-rgb" => {
            let lin = channels.map(|v| v.signum() * v.abs().powf(563.0 / 256.0));
            let [x, y, z] = css_mat3(CSS_A98_TO_XYZ_D65, lin);
            css_xyz_d65_to_srgb(x, y, z)
        }
        "prophoto-rgb" => {
            let lin = channels.map(css_prophoto_decode);
            let [x, y, z] = css_mat3(CSS_PROPHOTO_TO_XYZ_D50, lin);
            css_xyz_d50_to_srgb(x, y, z)
        }
        "rec2020" => {
            let lin = channels.map(css_rec2020_decode);
            let [x, y, z] = css_mat3(CSS_REC2020_TO_XYZ_D65, lin);
            css_xyz_d65_to_srgb(x, y, z)
        }
        "xyz" | "xyz-d65" => css_xyz_d65_to_srgb(channels[0], channels[1], channels[2]),
        "xyz-d50" => css_xyz_d50_to_srgb(channels[0], channels[1], channels[2]),
        _ => return None,
    };
    Some((rgb.0, rgb.1, rgb.2, alpha))
}

fn css_hex_color(text: &str, hash: usize, end: usize) -> Option<(f32, f32, f32, f32, usize)> {
    let b = text.as_bytes();
    let mut n = 0;
    while hash + 1 + n < end && n < 9 && b[hash + 1 + n].is_ascii_hexdigit() {
        n += 1;
    }
    let next = hash + 1 + n;
    if next < b.len() && (b[next].is_ascii_alphanumeric() || b[next] == b'_' || b[next] == b'-') {
        return None;
    }
    let digits = &text[hash + 1..hash + 1 + n];
    let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok().map(|v| v as f32 / 255.0);
    let nib = |i: usize| u8::from_str_radix(&digits[i..i + 1], 16).ok().map(|v| ((v << 4) | v) as f32 / 255.0);
    let color = match n {
        3 => (nib(0)?, nib(1)?, nib(2)?, 1.0),
        4 => (nib(0)?, nib(1)?, nib(2)?, nib(3)?),
        6 => (byte(0)?, byte(2)?, byte(4)?, 1.0),
        8 => (byte(0)?, byte(2)?, byte(4)?, byte(6)?),
        _ => return None,
    };
    Some((color.0, color.1, color.2, color.3, next))
}

fn css_named_color(name: &str) -> Option<(f32, f32, f32, f32)> {
    if name == "transparent" {
        return Some((0.0, 0.0, 0.0, 0.0));
    }
    CSS_NAMED_COLORS
        .iter()
        .find(|(n, _, _, _)| *n == name)
        .map(|(_, r, g, b)| (*r as f32 / 255.0, *g as f32 / 255.0, *b as f32 / 255.0, 1.0))
}

fn scan_css_colors(text: &str, start: usize, end: usize, out: &mut Vec<ColorInfo>) {
    let b = text.as_bytes();
    let end = end.min(b.len());
    let mut i = start;
    let mut in_value = false;
    let mut push = |s: usize, e: usize, (r, g, bl, a): (f32, f32, f32, f32)| {
        out.push(ColorInfo {
            range: EditorRange::new(position(text, s), position(text, e)),
            red: r,
            green: g,
            blue: bl,
            alpha: a,
        });
    };
    while i < end {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            // CSS comment
            match text[i + 2..end].find("*/") {
                Some(rel) => {
                    i += 2 + rel + 2;
                    continue;
                }
                None => break,
            }
        }
        if c == b'"' || c == b'\'' {
            // CSS string: skip to the matching quote.
            let quote = c;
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
            continue;
        }
        // Skip embedded FreeMarker markup so its braces do not reset the
        // declaration state.
        if c == b'<' && matches!(b.get(i + 1), Some(b'#') | Some(b'@')) && text[i..].starts_with("<#--") {
            match text[i + 4..end].find("-->") {
                Some(rel) => {
                    i += 4 + rel + 3;
                    continue;
                }
                None => break,
            }
        }
        if c == b'<' && matches!(b.get(i + 1), Some(b'#') | Some(b'@')) {
            let open_len = if text[i..].starts_with("</#") || text[i..].starts_with("</@") { 3 } else { 2 };
            let close = find_close(text, i + open_len, b'>').map(|x| x + 1).unwrap_or(end);
            i = close.min(end);
            continue;
        }
        if (c == b'$' || c == b'#') && b.get(i + 1) == Some(&b'{') {
            let close = find_close(text, i + 2, b'}').map(|x| x + 1).unwrap_or(end);
            i = close.min(end);
            continue;
        }
        match c {
            b':' => {
                in_value = true;
                i += 1;
                continue;
            }
            b';' | b'{' | b'}' => {
                in_value = false;
                i += 1;
                continue;
            }
            _ => {}
        }
        if c == b'#' && in_value {
            if let Some((r, g, bl, a, next)) = css_hex_color(text, i, end) {
                push(i, next, (r, g, bl, a));
                i = next;
                continue;
            }
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() {
            let s = i;
            while i < end && (b[i].is_ascii_alphanumeric() || b[i] == b'-') {
                i += 1;
            }
            let word = &text[s..i];
            let lower = word.to_ascii_lowercase();
            if b.get(i) == Some(&b'(') {
                let close = find_close(text, i + 1, b')').unwrap_or(end);
                if close < end || (close == end && b.get(end.saturating_sub(1)) == Some(&b')')) {
                    if in_value {
                        let parsed = match lower.as_str() {
                            "rgb" | "rgba" => css_parse_rgb(&text[i + 1..close]),
                            "hsl" | "hsla" => css_parse_hsl(&text[i + 1..close]),
                            "hwb" => css_parse_hwb(&text[i + 1..close]),
                            "lab" => css_lab_color(&text[i + 1..close], 100.0, 125.0),
                            "lch" => css_lch_color(&text[i + 1..close], 100.0, 150.0),
                            "oklab" => css_lab_color(&text[i + 1..close], 1.0, 0.4),
                            "oklch" => css_lch_color(&text[i + 1..close], 1.0, 0.4),
                            "color" => css_parse_color_fn(&text[i + 1..close]),
                            _ => None,
                        };
                        if let Some(color) = parsed {
                            push(s, (close + 1).min(end), color);
                        }
                    }
                    i = (close + 1).min(end);
                    continue;
                }
            }
            if in_value {
                let prev_ok = s == 0 || !matches!(b[s - 1], b'.' | b'#' | b'@' | b'-') && !is_ident(b[s - 1]);
                let next_ok = i >= end || !matches!(b.get(i), Some(b'-') | Some(b'(')) && !is_ident(b[i]);
                if prev_ok && next_ok {
                    if let Some(color) = css_named_color(&lower) {
                        push(s, i, color);
                    }
                }
            }
            continue;
        }
        i += 1;
    }
}

/// Find CSS colour literals in `<style>` blocks and `style="..."` attributes.
pub(crate) fn css_colors(text: &str) -> Vec<ColorInfo> {
    if text.len() > MAX_SYNTAX_BYTES {
        return Vec::new();
    }
    let (_, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    for range in css_context_ranges(text, comments) {
        if out.len() >= 2000 {
            break;
        }
        scan_css_colors(text, range.start, range.end, &mut out);
    }
    out.sort_by_key(|c| {
        (
            c.range.start.line,
            c.range.start.character,
            c.range.end.line,
            c.range.end.character,
        )
    });
    out.dedup_by(|a, b| a.range == b.range);
    out.truncate(2000);
    out
}

fn css_trim_float(v: f32) -> String {
    let mut s = format!("{v:.3}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

fn css_rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s * 100.0, l * 100.0)
}

/// Replacement strings offered by the colour picker: hex, rgb(a) and hsl(a).
pub(crate) fn css_color_presentations(color: &ColorInfo) -> Vec<String> {
    let r = (color.red.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.green.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.blue.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = color.alpha.clamp(0.0, 1.0);
    let mut out = Vec::new();
    if a >= 0.999 {
        out.push(format!("#{r:02x}{g:02x}{b:02x}"));
        out.push(format!("rgb({r}, {g}, {b})"));
    } else {
        let aa = (a * 255.0).round() as u8;
        out.push(format!("#{r:02x}{g:02x}{b:02x}{aa:02x}"));
        out.push(format!("rgba({r}, {g}, {b}, {})", css_trim_float(a)));
    }
    let (h, s, l) = css_rgb_to_hsl(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let h = (h.round() as i32) % 360;
    let h = if h < 0 { h + 360 } else { h };
    if a >= 0.999 {
        out.push(format!("hsl({h}, {}%, {}%)", (s.round() as i32).clamp(0, 100), (l.round() as i32).clamp(0, 100)));
    } else {
        out.push(format!(
            "hsla({h}, {}%, {}%, {})",
            (s.round() as i32).clamp(0, 100),
            (l.round() as i32).clamp(0, 100),
            css_trim_float(a)
        ));
    }
    out
}
