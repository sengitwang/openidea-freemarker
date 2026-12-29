#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Diagnostics and quick fixes -------------------------------------------------

/// Directives that open a block which must be closed with `</#name>`.
pub(crate) const BLOCK_TAGS: &[&str] = &[
    "if", "list", "macro", "function", "compress", "attempt", "switch", "escape", "noescape",
    "noparse", "autoesc", "noautoesc", "items",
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
    let (tags, _) = &*cached_tags(text);
    let interps = cached_interps(text);
    // `<@...` inside a directive tag or interpolation can only be string
    // content (`<#assign s = "<@box/>">`), not a macro call.
    let inside_expression = |at: usize| -> bool {
        let ti = tags.partition_point(|t| t.range.start <= at);
        if ti > 0 && at < tags[ti - 1].range.end {
            return true;
        }
        let ii = interps.partition_point(|x| x.range.start <= at);
        ii > 0 && at < interps[ii - 1].range.end
    };
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find("<@") {
        let at = from + pos;
        from = at + 2;
        if inside_expression(at) {
            continue;
        }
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
    // `header` is the whole tag (`<#macro name ...>`). Skip the directive
    // keyword first: searching for `name` from the start would match letters
    // inside `macro`/`function` for short names like `a`, `f` or `o`.
    let trimmed = header.trim_start();
    let after_kw = match trimmed.strip_prefix("<#") {
        Some(rest) => match rest.find(char::is_whitespace) {
            Some(at) => &rest[at..],
            None => "",
        },
        None => trimmed,
    }
    .trim_start();
    let after_name = match after_kw.strip_prefix(name) {
        Some(rest) if rest.as_bytes().first().is_none_or(|c| !is_ident(*c)) => rest,
        _ => return (Vec::new(), Vec::new()),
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
        let rest = &after_name[open + 1..];
        // Matching `)` is nesting- and string-aware, so default values like
        // `a = f(1)` or `s = ")"` do not end the parameter list early.
        let close = find_close(rest, 0, b')').unwrap_or(rest.len());
        let body = &rest[..close];
        // Split on top-level commas only (defaults may hold nested calls).
        for (s, e) in split_top_level(body) {
            push(&body[s..e]);
        }
    } else {
        // Bare form `<#macro m a b>`: the closing `>` / `/>` rides on the
        // last token.
        let raw = after_name.trim().trim_end_matches('/');
        let raw = raw.strip_suffix('>').unwrap_or(raw);
        for token in raw.split_whitespace() {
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

/// Check `?builtin` uses in `text[range]` outside string literals, reporting
/// unknown built-ins (with a nearest-name fix) and unsafe dynamic evaluation.
fn check_builtins(text: &str, range: Range<usize>, out: &mut Vec<Problem>) {
    let end = range.end.min(text.len());
    let b = text.as_bytes();
    let mut i = range.start.min(end);
    let mut quote = 0u8;
    while i < end {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i = (i + 2).min(end);
                continue;
            }
            if c == quote || c == b'\n' || c == b'\r' {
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
        if c == b'?' && i + 1 < end && b[i + 1].is_ascii_alphabetic() {
            let s = i + 1;
            let mut e = s;
            while e < end && is_ident(b[e]) {
                e += 1;
            }
            let word = &text[s..e];
            let abs = s..e;
            if matches!(word, "eval" | "new" | "interpret") {
                out.push(Problem {
                    range: abs,
                    severity: Severity::Warning,
                    message: format!("`?{word}` 会动态执行模板或表达式，存在注入风险，仅应对可信内容使用"),
                    code: "unsafe-builtin",
                    fix: None,
                });
            } else if !BUILTINS.contains(&word) {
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

/// Number of positional arguments in a macro call body (top-level segments
/// that are not named `w=1` arguments); the trailing `/` of a self-closing
/// call is not an argument.
pub(crate) fn positional_arg_count(text: &str, arg: &Range<usize>) -> usize {
    let raw = &text[arg.clone()];
    let body = raw.trim_end();
    let body = body.strip_suffix('/').unwrap_or(body);
    split_top_level(body)
        .into_iter()
        .filter(|(s, e)| {
            let seg = body[*s..*e].trim();
            !seg.is_empty() && !has_top_level_equals(seg)
        })
        .count()
}

/// Validate a macro call against its declared parameters: unknown named
/// arguments and missing required parameters. Positional arguments satisfy
/// the required parameters in declaration order.
fn check_call_parameters(
    call: &MacroCall,
    text: &str,
    required: &[String],
    optional: &[String],
    arg: &Range<usize>,
    out: &mut Vec<Problem>,
) {
    let label = match &call.ns {
        Some(ns) => format!("<@{ns}.{}>", call.name),
        None => format!("<@{}>", call.name),
    };
    let attrs = call_attrs(text, arg.clone());
    let mut seen: Vec<&str> = Vec::new();
    for (name, range) in &attrs {
        if seen.contains(&name.as_str()) {
            out.push(Problem {
                range: range.clone(),
                severity: Severity::Warning,
                message: format!("`{label}` 的参数 `{name}` 重复传入"),
                code: "duplicate-macro-arg",
                fix: None,
            });
        } else {
            seen.push(name.as_str());
        }
        if !required.iter().any(|x| x == name) && !optional.iter().any(|x| x == name) {
            out.push(Problem {
                range: range.clone(),
                severity: Severity::Warning,
                message: format!("`{label}` 没有参数 `{name}`"),
                code: "unknown-macro-param",
                fix: None,
            });
        }
    }
    let positional = positional_arg_count(text, arg);
    let missing: Vec<&str> = required
        .iter()
        .enumerate()
        .filter(|(idx, r)| *idx >= positional && !attrs.iter().any(|(n, _)| n == *r))
        .map(|(_, r)| r.as_str())
        .collect();
    if !missing.is_empty() {
        out.push(Problem {
            range: call.name_range.clone(),
            severity: Severity::Warning,
            message: format!("`{label}` 缺少必需参数 {}", missing.join(", ")),
            code: "missing-macro-param",
            fix: None,
        });
    }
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
                let mut seen_params: Vec<String> = Vec::new();
                for (param, p_range) in param_ranges(text, tag) {
                    if seen_params.iter().any(|p| *p == param) {
                        out.push(Problem {
                            range: p_range,
                            severity: Severity::Warning,
                            message: format!("参数 `{param}` 重复声明"),
                            code: "duplicate-param",
                            fix: None,
                        });
                    } else {
                        seen_params.push(param);
                    }
                }
            }
            if matches!(name, "list" | "items") {
                let mut seen_vars: Vec<String> = Vec::new();
                for (var, v_range) in loop_var_ranges(text, tag) {
                    if seen_vars.iter().any(|v| *v == var) {
                        out.push(Problem {
                            range: v_range,
                            severity: Severity::Warning,
                            message: format!("循环变量 `{var}` 重复声明"),
                            code: "duplicate-loop-var",
                            fix: None,
                        });
                    } else {
                        seen_vars.push(var);
                    }
                }
            }
            match name {
                "break" | "continue"
                    if !stack.iter().any(|(open, _)| *open == "list" || *open == "items") =>
                {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: format!("`<#{name}>` 只能在 `<#list>` 或 `<#items>` 内使用"),
                        code: "break-outside-loop",
                        fix: None,
                    });
                }
                "nested" if !stack.iter().any(|(open, _)| *open == "macro") => {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: "`<#nested>` 只能在 `<#macro>` 内使用".into(),
                        code: "nested-outside-macro",
                        fix: None,
                    });
                }
                "return" if !stack.iter().any(|(open, _)| *open == "macro" || *open == "function") => {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: "`<#return>` 只能在 `<#macro>` 或 `<#function>` 内使用".into(),
                        code: "return-outside-callable",
                        fix: None,
                    });
                }
                _ => {}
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
    // the fix removes the whole directive. Uses are looked up in real code
    // only (tags, calls, interpolations), never in comments or strings.
    for refr in scan_template_refs(text).iter() {
        let Some((alias, alias_range)) = refr.alias.as_ref() else { continue };
        let used = code_word_occurrences(text, alias).iter().any(|(at, end)| {
            text.as_bytes().get(*end) == Some(&b'.')
                && !(refr.tag.start <= *at && *at < refr.tag.end)
        });
        if !used {
            out.push(Problem {
                range: alias_range.clone(),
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
        check_call_parameters(call, text, &required, &optional, arg, &mut out);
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
        check_builtins(text, interp.body.clone(), &mut out);
    }

    // `?builtin` checks also cover expressions inside directive tags
    // (`<#if x?uppercase>`, `<#assign a = s?uppercas>`), skipping strings.
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        if let Some(arg) = &tag.argument {
            check_builtins(text, arg.clone(), &mut out);
        }
    }
    // Macro call tags (`<@box label=s?uppercase>`) are not in `tags`.
    for call in calls.iter() {
        if let Some(arg) = &call.arg {
            if !in_comment(arg.start, comments) {
                check_builtins(text, arg.clone(), &mut out);
            }
        }
    }

    // Macros and functions declared but never used in this document. Uses
    // are matched against the cached call / code scanner, so occurrences in
    // comments, strings and plain text do not count.
    for (name, name_range, header, kind) in declared {
        let used = if kind == "macro" {
            calls.iter().any(|c| c.ns.is_none() && c.name == name)
        } else {
            code_word_occurrences(text, &name).iter().any(|(at, end)| {
                if (header.start <= *at && *at < header.end)
                    || (*at > 0 && text.as_bytes()[at - 1] == b'.')
                {
                    return false;
                }
                let b = text.as_bytes();
                let mut j = *end;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                b.get(j) == Some(&b'(')
            })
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
    problems_in_cfg(path, text, &Config::default())
}

/// Project-aware diagnostics plus the opt-in 0.12.0 checks selected by `cfg`.
pub(crate) fn problems_in_cfg(path: &str, text: &str, cfg: &Config) -> Vec<Problem> {
    let mut out = problems_base_in(path, text);
    let text = clipped(text);
    let (_, comments) = &*cached_tags(text);
    let ignore = if cfg.ignore_aware { ignore_line_pairs(text, comments) } else { Vec::new() };
    let mut extra = extended_problems(Some(path), text, cfg);
    if !ignore.is_empty() {
        extra.retain(|p| {
            let line = line_index(text, p.range.start);
            !ignore.iter().any(|(a, b)| line >= *a && line <= *b)
        });
    }
    if cfg.css_vars {
        check_css_vars(text, &mut extra);
    }
    out.extend(extra);
    // Project-wide circular `<#import>`/`<#include>` diagnostics. Guarded so
    // pure-logic calls without a host/project never panic.
    if let Some(mut cycles) = guarded(|| cycle_problems(path, text)) {
        if !cfg.ignore_aware || ignore.is_empty() {
            out.extend(cycles);
        } else {
            cycles.retain(|p| {
                let line = line_index(text, p.range.start);
                !ignore.iter().any(|(a, b)| line >= *a && line <= *b)
            });
            out.extend(cycles);
        }
    }
    out.sort_by_key(|p| (p.range.start, p.range.end));
    out.dedup_by(|a, b| a.range == b.range && a.code == b.code);
    out
}

fn problems_base_in(path: &str, text: &str) -> Vec<Problem> {
    let text = clipped(text);
    let mut out = (*cached_problems(text)).clone();
    let refs = scan_template_refs(text);
    let included: Vec<String> = refs
        .iter()
        .filter(|r| r.alias.is_none())
        .map(|r| r.path.clone())
        .take(8)
        .collect();
    if !included.is_empty() && out.iter().any(|p| p.code == "unknown-macro-call") {
        // Read each included template once and harvest its declared names
        // once, instead of repeating file IO plus a full-text scan per
        // unknown call.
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
    }

    // Project-aware checks need the document path. Outside an open project
    // (standalone files, unit-test snippets) they are skipped so relative
    // template paths never produce noise.
    if refs.is_empty() || project_of(path).is_none() {
        return out;
    }
    let (_, comments) = &*cached_tags(text);
    let ignore = ignore_line_pairs(text, comments);
    let suppressed = |at: usize| -> bool {
        if ignore.is_empty() {
            return false;
        }
        let line = line_index(text, at);
        ignore.iter().any(|(a, b)| line >= *a && line <= *b)
    };
    // Resolve every referenced template at most once (capped at 8 reads) and
    // report references to files that cannot be found.
    let mut libs: std::collections::HashMap<String, Option<(String, String)>> = std::collections::HashMap::new();
    for refr in refs.iter() {
        if !libs.contains_key(&refr.path) {
            if libs.len() >= 8 {
                continue;
            }
            libs.insert(refr.path.clone(), read_template(path, &refr.path));
        }
        if matches!(libs.get(&refr.path), Some(None)) && !suppressed(refr.literal.start) {
            out.push(Problem {
                range: refr.literal.clone(),
                severity: Severity::Warning,
                message: format!("模板文件 `{}` 不存在或无法读取", refr.path),
                code: "missing-template",
                fix: None,
            });
        }
    }

    // `<@ns.member>`: check that the imported template actually declares the
    // macro/function (with a nearest-name suggestion) and validate its call
    // parameters against the imported declaration.
    let imports = import_map(text);
    for call in cached_calls(text, comments).iter() {
        let Some(ns) = &call.ns else { continue };
        let Some(rel) = imports.iter().rev().find(|(a, _)| a == ns).map(|(_, p)| p.clone()) else {
            continue; // unknown namespace is already reported by `problems`
        };
        let Some(Some((_, lib))) = libs.get(&rel) else { continue };
        let Some((h0, h1)) = find_decl_header(lib, &call.name) else {
            if suppressed(call.name_range.start) {
                continue;
            }
            let items = lib_completion_items(lib);
            let candidates: Vec<&str> = items
                .iter()
                .filter(|i| matches!(i.kind, Some(CompletionKind::Method) | Some(CompletionKind::Function)))
                .map(|i| i.label.as_str())
                .collect();
            let suggestion = nearest(&call.name, &candidates).map(str::to_string);
            let mut message = format!("导入的模板 `{rel}` 中没有宏或函数 `{}`", call.name);
            if let Some(s) = &suggestion {
                message.push_str(&format!("，是否想调用 `<@{ns}.{s}>`？"));
            }
            out.push(Problem {
                range: call.name_range.clone(),
                severity: Severity::Warning,
                message,
                code: "unknown-macro-member",
                fix: suggestion.map(|s| Fix::Replace { range: call.name_range.clone(), text: s }),
            });
            continue;
        };
        let Some(arg) = &call.arg else { continue };
        let (required, optional) = macro_params_decl(&lib[h0..h1], &call.name);
        if required.is_empty() && optional.is_empty() {
            continue;
        }
        let mut found = Vec::new();
        check_call_parameters(call, text, &required, &optional, arg, &mut found);
        for p in found {
            if !suppressed(p.range.start) {
                out.push(p);
            }
        }
    }
    out
}

impl DiagnosticsProvider for FreeMarker {
    fn diagnostics(&mut self, doc: &Document) -> Vec<Diagnostic> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let cfg = Config::load_for(&doc.path);
        problems_in_cfg(&doc.path, &doc.text, &cfg)
            .into_iter()
            .map(|p| {
                Diagnostic::new(
                    EditorRange::new(position(&doc.text, p.range.start), position(&doc.text, p.range.end)),
                    p.severity,
                    localize_diagnostic(cfg.lang, p.code, &p.message),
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

    let last_gt = before.rfind('>');
    // Both `<#name` and `</#name` open a directive completion; pick the
    // nearest of the two so `</#` is not mistaken for a plain `<#`.
    let dir = before
        .rfind("<#")
        .map(|at| (at, 2usize, false))
        .into_iter()
        .chain(before.rfind("</#").map(|at| (at, 3usize, true)))
        .max_by_key(|(at, _, _)| *at)
        .filter(|(at, _, _)| last_gt.is_none_or(|gt| gt < *at));
    // Macro call tags `<@name ...>` / `</@name>` are expression contexts too.
    let mac = before
        .rfind("<@")
        .map(|at| (at, 2usize))
        .into_iter()
        .chain(before.rfind("</@").map(|at| (at, 3usize)))
        .max_by_key(|(at, _)| *at)
        .filter(|(at, _)| last_gt.is_none_or(|gt| gt < *at));

    if let Some((at, marker_len, closing)) = dir {
        if mac.is_none_or(|(m, _)| at > m) {
            let tail = &text[at + marker_len..start];
            if closing {
                if tail.bytes().all(|b| is_ident(b) || b.is_ascii_whitespace()) {
                    return Slot::Directive;
                }
                return Slot::None;
            }
            let kw_len = tail.bytes().take_while(|b| is_ident(*b)).count();
            // Typing the directive keyword itself, or `<#if ` with only the
            // keyword so far (still a directive/ghost slot).
            if kw_len == tail.len()
                || (kw_len > 0 && tail.as_bytes()[kw_len..].iter().all(|b| b.is_ascii_whitespace()))
            {
                return Slot::Directive;
            }
            // After the directive keyword comes its expression arguments:
            // `<#if us`, `<#assign x = us`, `<#list it`, `<#if user.`.
            return Slot::Plain;
        }
    }
    if let Some((at, marker_len)) = mac {
        if marker_len == 3 {
            return Slot::None;
        }
        let tail = &text[at + marker_len..start];
        if tail.contains('.') {
            // `ns.member`: cross-file completion handles the candidates.
            return Slot::None;
        }
        // Bare `<@macro` names and attribute expressions (`<@box title=us`).
        return Slot::Plain;
    }

    // Inside an interpolation (`${...}` / `#{...}`) the plain keyword and
    // declared-variable candidates apply. Check containment rather than a
    // fragile look-ahead for `}`.
    for interp in cached_interps(text).iter() {
        if start > interp.range.start && start <= interp.range.end {
            return Slot::Plain;
        }
    }
    // String interpolation bodies (`"Hello ${na|}"`, legacy `#{...}`).
    for si in string_interpolations(text) {
        if si.body.start <= start && start <= si.body.end {
            return Slot::Plain;
        }
    }
    Slot::None
}

/// `<#if ` with only the keyword and whitespace typed: the popup should offer
/// expression candidates even though `slot_at` reports a directive slot.
fn plain_expression_after_directive(text: &str, start: usize) -> bool {
    let head = &text[..start];
    let Some(at) = head.rfind("<#") else { return false };
    if head.rfind('>').is_some_and(|gt| gt > at) {
        return false;
    }
    let tail = &head[at + 2..];
    let kw_len = tail.bytes().take_while(|b| is_ident(*b)).count();
    kw_len > 0 && tail.as_bytes()[kw_len..].iter().any(|b| b.is_ascii_whitespace())
}

/// `<@name` right after the opening marker: only macros make sense there.
fn macro_call_name_prefix(text: &str, start: usize) -> bool {
    let head = &text[..start];
    let Some(at) = head.rfind("<@") else { return false };
    if head.rfind('>').is_some_and(|gt| gt > at) {
        return false;
    }
    head[at + 2..].bytes().all(is_ident)
}

fn push_expression_completions(
    text: &str,
    offset_at: usize,
    start: usize,
    prefix: &str,
    replace: EditorRange,
    items: &mut Vec<CompletionItem>,
) {
    let macro_call = macro_call_name_prefix(text, start);
    if !macro_call {
        for word in KEYWORDS {
            if !word.starts_with(prefix) {
                continue;
            }
            let mut item = CompletionItem::new(*word, CompletionKind::Keyword);
            item.replace = Some(replace);
            items.push(item);
        }
    }
    for (name, kind, detail) in declared_completions(text, offset_at) {
        if !name.starts_with(prefix) {
            continue;
        }
        if macro_call && kind != CompletionKind::Method {
            continue;
        }
        if items.iter().any(|i| i.label == name) {
            continue;
        }
        let mut item = CompletionItem::new(&name, kind);
        item.detail = detail;
        item.replace = Some(replace);
        items.push(item);
    }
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
            if !closing && plain_expression_after_directive(text, start) {
                push_expression_completions(text, offset_at, start, prefix, replace, &mut items);
            } else if closing {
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
            push_expression_completions(text, offset_at, start, prefix, replace, &mut items);
        }
        Slot::None => {}
    }
    items
}

