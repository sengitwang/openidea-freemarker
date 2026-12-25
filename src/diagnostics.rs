#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Diagnostics and quick fixes -------------------------------------------------

/// Directives that open a block which must be closed with `</#name>`.
pub(crate) const BLOCK_TAGS: &[&str] = &[
    "if", "list", "macro", "function", "compress", "attempt", "switch", "escape", "noparse", "items",
];
/// Branch directives that only make sense inside a specific open block.
pub(crate) const BRANCH_TAGS: &[&str] = &["else", "elseif", "case", "default", "recover"];

#[derive(Clone, Debug)]
pub(crate) enum Fix {
    InsertText { text: String, at: usize },
    Remove { range: Range<usize> },
    Replace { range: Range<usize>, text: String },
}

#[derive(Clone, Debug)]
pub(crate) struct Problem {
    pub(crate) range: Range<usize>,
    pub(crate) severity: Severity,
    pub(crate) message: String,
    pub(crate) code: &'static str,
    pub(crate) fix: Option<Fix>,
}

pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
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
pub(crate) fn nearest<'a>(name: &str, candidates: &'a [&str]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|c| (*c, levenshtein(name, c)))
        .filter(|(_, d)| *d > 0 && *d <= 2)
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

#[derive(Clone, Debug)]
pub(crate) struct Interp {
    pub(crate) range: Range<usize>,
    pub(crate) body: Range<usize>,
    pub(crate) closed: bool,
}

/// Find `${...}` / `#{...}` expressions with brace-depth and string awareness.
/// Only ASCII marker bytes are inspected, so multi-byte UTF-8 is never sliced
/// at a non-boundary.
pub(crate) fn scan_interpolations(text: &str) -> Vec<Interp> {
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

pub(crate) fn in_comment(at: usize, comments: &[Range<usize>]) -> bool {
    comments.iter().any(|c| at >= c.start && at < c.end)
}

/// Collect all structural problems in a document. Returns byte ranges so the
/// same result can feed both diagnostics and quick fixes.
/// A macro call site `<@name ...>` outside comments: the (possibly
/// namespaced) name, its byte range, and the argument range when present.
pub(crate) struct MacroCall {
    /// Macro name; `ns` prefix of `<@ns.name>` calls, if any.
    pub(crate) ns: Option<String>,
    pub(crate) name: String,
    pub(crate) name_range: Range<usize>,
    pub(crate) arg: Option<Range<usize>>,
}

/// Scan macro call sites `<@name ...>` / `<@ns.name ...>` outside comments.
pub(crate) fn macro_calls(text: &str, comments: &[Range<usize>]) -> Vec<MacroCall> {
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
pub(crate) fn macro_params_decl(header: &str, name: &str) -> (Vec<String>, Vec<String>) {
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
pub(crate) fn call_attrs(text: &str, arg: Range<usize>) -> Vec<(String, Range<usize>)> {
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
pub(crate) fn line_index(text: &str, at: usize) -> usize {
    text[..at].bytes().filter(|&b| b == b'\n').count()
}

/// Lines carrying a `freemarker-ignore` comment suppress problems on that
/// line and the next one: `(first_line, last_line)` inclusive pairs.
pub(crate) fn ignore_line_pairs(text: &str, comments: &[Range<usize>]) -> Vec<(usize, usize)> {
    comments
        .iter()
        .filter(|c| text[c.start..c.end].contains("freemarker-ignore"))
        .map(|c| {
            let line = line_index(text, c.start);
            (line, line + 1)
        })
        .collect()
}

pub(crate) fn problems(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let text = clipped(text);
    let (tags, comments) = &*cached_tags(text);
    let mut stack: Vec<(&str, Range<usize>)> = Vec::new();
    let mut declarations: Vec<String> = Vec::new();
    // (name, name_range, header_range, kind) for the unused-declaration check.
    let mut declared: Vec<(String, Range<usize>, Range<usize>, &str)> = Vec::new();

    for tag in tags {
        if in_comment(tag.range.start, comments) {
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
    let calls = cached_calls(text, comments);
    let imports = import_map(text);
    for call in calls.iter() {
        if let Some(ns) = &call.ns {
            // `<@ns.name>` where `ns` was never imported.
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
    for call in calls.iter() {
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

    for interp in cached_interps(text).iter() {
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
pub(crate) fn problems_in(path: &str, text: &str) -> Vec<Problem> {
    let text = clipped(text);
    let mut out = (*cached_problems(text)).clone();
    let included: Vec<String> = scan_template_refs(text)
        .into_iter()
        .filter(|r| r.alias.is_none())
        .map(|r| r.path)
        .take(8)
        .collect();
    if included.is_empty() || !out.iter().any(|p| p.code == "unknown-macro-call") {
        return out;
    }
    // Read each included template once and harvest its declared names once,
    // instead of repeating file IO plus a full-text scan per unknown call.
    let declared: Vec<Option<Vec<String>>> = included
        .iter()
        .map(|rel| {
            read_template(path, rel)
                .map(|(_, lib)| cached_structure(&lib).0.iter().map(|s| s.name.clone()).collect())
        })
        .collect();
    out.retain(|p| {
        if p.code != "unknown-macro-call" {
            return true;
        }
        let name = &text[p.range.clone()];
        declared
            .iter()
            .any(|opt| opt.as_ref().is_none_or(|names| !names.iter().any(|n| n == name)))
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
pub(crate) enum Slot {
    Directive,
    Builtin,
    Plain,
    None,
}

pub(crate) fn slot_at(text: &str, start: usize) -> Slot {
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
            // Whitespace after the directive name is still a directive slot
            // (e.g. `<#if ` waiting for its condition).
            if tail.bytes().all(|b| is_ident(b) || b.is_ascii_whitespace()) {
                return Slot::Directive;
            }
        }
    }

    // Inside an interpolation (`${...}` / `#{...}`) the plain keyword and
    // declared-variable candidates apply. Check containment rather than a
    // fragile look-ahead for `}`.
    for interp in cached_interps(text).iter() {
        if start > interp.range.start && start <= interp.range.end {
            return Slot::Plain;
        }
    }
    Slot::None
}

/// Turn a snippet body into plain ghost text for inline proposals.
pub(crate) fn snippet_to_ghost(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        if let Some(open) = tail.strip_prefix('{') {
            if let Some(end) = open.find('}') {
                let inner = &open[..end];
                out.push_str(inner.split_once(':').map(|(_, n)| n).unwrap_or(""));
                rest = &open[end + 1..];
                continue;
            }
            out.push('$');
            rest = tail;
        } else {
            let digits = tail.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 {
                out.push('$');
            }
            rest = &tail[digits..];
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn completion_items(text: &str, offset_at: usize, with_snippets: bool) -> Vec<CompletionItem> {
    if text.len() > MAX_INTERACTIVE_BYTES || offset_at > text.len() {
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
                let (tags, _) = &*cached_tags(text);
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

