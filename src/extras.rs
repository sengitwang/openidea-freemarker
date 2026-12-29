#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- CSS custom properties: definitions, uses, resolution, completion, hover ------

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CssVarDef {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) name_range: Range<usize>,
    pub(crate) value_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CssVarUse {
    pub(crate) name: String,
    pub(crate) name_range: Range<usize>,
    /// Whole `var(--name, fallback)` call.
    pub(crate) range: Range<usize>,
}

fn is_css_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Whether `at` falls inside a `/* ... */` CSS comment (also handles an
/// unterminated comment).
fn in_css_comment(text: &str, at: usize) -> bool {
    let b = text.as_bytes();
    let end = at.min(b.len());
    let mut i = 0;
    while i + 1 < end {
        if b[i] == b'/' && b[i + 1] == b'*' {
            let Some(rel) = text[i + 2..].find("*/") else {
                return true;
            };
            let close = i + 2 + rel + 2;
            if at < close {
                return true;
            }
            i = close;
            continue;
        }
        i += 1;
    }
    false
}

/// Every `--name: value` custom property declaration in the template.
pub(crate) fn css_var_defs(text: &str) -> Vec<CssVarDef> {
    let (_, comments) = &*cached_tags(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < b.len() {
        if in_comment(i, comments) || in_css_comment(text, i) {
            i += 1;
            continue;
        }
        if b[i] == b'-'
            && b[i + 1] == b'-'
            && (i == 0 || !is_css_ident(b[i - 1]) || matches!(b[i - 1], b'(' | b',' | b':' | b';'))
            && (b[i + 2].is_ascii_alphabetic() || b[i + 2] == b'-' || b[i + 2] == b'_')
        {
            let start = i;
            let mut j = i + 2;
            while j < b.len() && is_css_ident(b[j]) {
                j += 1;
            }
            let name = text[start..j].to_string();
            let mut k = j;
            while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
                k += 1;
            }
            if b.get(k) == Some(&b':') && k + 1 < b.len() {
                let mut vs = k + 1;
                while vs < b.len() && b[vs].is_ascii_whitespace() {
                    vs += 1;
                }
                let mut ve = vs;
                while ve < b.len() && !matches!(b[ve], b';' | b'}' | b'"' | b'\'' | b'\n' | b')') && !in_comment(ve, comments) {
                    ve += 1;
                }
                let value = text[vs..ve].trim().to_string();
                if !value.is_empty() {
                    let value_end = vs + value.len();
                    out.push(CssVarDef {
                        name,
                        value,
                        name_range: start..j,
                        value_range: vs..value_end,
                    });
                }
                i = ve.max(j);
                continue;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// Every `var(--name[, fallback])` use.
pub(crate) fn css_var_uses(text: &str) -> Vec<CssVarUse> {
    let (_, comments) = &*cached_tags(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 5 <= b.len() {
        if in_comment(i, comments) || in_css_comment(text, i) {
            i += 1;
            continue;
        }
        if b[i..i + 4].eq_ignore_ascii_case(b"var(") {
            let mut j = i + 4;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if b[j..].starts_with(b"--") {
                let ns = j;
                j += 2;
                while j < b.len() && is_css_ident(b[j]) {
                    j += 1;
                }
                let name = text[ns..j].to_string();
                let close = find_close(text, i + 4, b')').map(|c| c + 1).unwrap_or(j);
                out.push(CssVarUse {
                    name,
                    name_range: ns..j,
                    range: i..close.min(text.len()),
                });
                i = close.max(j);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// First definition of `name` (later definitions may be conditional).
pub(crate) fn css_var_lookup<'a>(defs: &'a [CssVarDef], name: &str) -> Option<&'a CssVarDef> {
    defs.iter().find(|d| d.name == name)
}

/// Resolve a custom property value to a concrete colour, following nested
/// `var(...)` references up to `depth` levels. Returns `(hex, colour)`.
pub(crate) fn resolve_css_var_color(text: &str, name: &str, depth: usize) -> Option<(String, ColorInfo)> {
    if depth == 0 {
        return None;
    }
    let defs = css_var_defs(text);
    let def = css_var_lookup(&defs, name)?;
    let mut value = def.value.trim().to_string();
    // Resolve a leading/embedded `var(--other)` reference.
    if let Some(pos) = value.find("var(") {
        let rest = &value[pos + 4..];
        if let Some(inner) = rest.strip_prefix("--") {
            let len = inner.bytes().take_while(|c| is_css_ident(*c)).count();
            let other = format!("--{}", &inner[..len]);
            if let Some((hex, _)) = resolve_css_var_color(text, &other, depth - 1) {
                value = hex;
            }
        }
    }
    let synthetic = format!("<style>a{{color:{value};}}</style>");
    let cols = css_colors(&synthetic);
    let c = cols.first()?;
    let hex = format_hex_color(c.red, c.green, c.blue, c.alpha);
    let dummy = EditorRange::new(position(text, 0), position(text, 0));
    Some((
        hex,
        ColorInfo { range: dummy, red: c.red, green: c.green, blue: c.blue, alpha: c.alpha },
    ))
}

fn format_hex_color(r: f32, g: f32, b: f32, a: f32) -> String {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a < 0.999 {
        format!("#{:02x}{:02x}{:02x}{:02x}", ch(r), ch(g), ch(b), ch(a))
    } else {
        format!("#{:02x}{:02x}{:02x}", ch(r), ch(g), ch(b))
    }
}

/// ColorInfo swatches for `var(--name)` uses whose custom property resolves to
/// a concrete colour; the range covers the whole `var(...)` call so the picker
/// edits the reference rather than the definition.
pub(crate) fn css_var_color_infos(text: &str) -> Vec<ColorInfo> {
    if text.len() > MAX_SYNTAX_BYTES {
        return Vec::new();
    }
    let defs = css_var_defs(text);
    let mut out = Vec::new();
    for u in css_var_uses(text) {
        if css_var_lookup(&defs, &u.name).is_none() {
            continue;
        }
        if let Some((_, color)) = resolve_css_var_color(text, &u.name, 4) {
            out.push(ColorInfo {
                range: EditorRange::new(position(text, u.range.start), position(text, u.range.end)),
                ..color
            });
            if out.len() >= 500 {
                break;
            }
        }
    }
    out
}

/// Undefined custom property hint: `var(--x)` with no `--x:` declaration anywhere.
pub(crate) fn check_css_vars(text: &str, out: &mut Vec<Problem>) {
    let defs = css_var_defs(text);
    if defs.len() > 2000 {
        return;
    }
    for u in css_var_uses(text) {
        if css_var_lookup(&defs, &u.name).is_some() {
            continue;
        }
        out.push(Problem {
            range: u.name_range.clone(),
            severity: Severity::Hint,
            message: format!("未定义的 CSS 自定义属性 `{}`", u.name),
            code: "css-var",
            fix: None,
        });
    }
}

/// Completion for `var(--` / partial custom property names.
pub(crate) fn css_var_completion_items(text: &str, at: usize) -> Vec<CompletionItem> {
    if at > text.len() {
        return Vec::new();
    }
    let b = text.as_bytes();
    let mut start = at;
    while start > 0 && is_css_ident(b[start - 1]) {
        start -= 1;
    }
    let before = text[..start].trim_end();
    let lower = before.to_ascii_lowercase();
    let typing_name = text[start..at].starts_with("--");
    let in_var_call = if lower.ends_with("var(") {
        true
    } else {
        lower.rfind("var(").is_some_and(|p| {
            before[p..].ends_with(|c: char| c.is_ascii_whitespace() || c == '-') && !before[p..].contains(')')
        })
    };
    if !in_var_call && !typing_name {
        return Vec::new();
    }
    let prefix = &text[start..at];
    let defs = css_var_defs(text);
    let mut out = Vec::new();
    for d in defs.iter() {
        if !d.name.starts_with(prefix) || out.iter().any(|i: &CompletionItem| i.label == d.name) {
            continue;
        }
        let mut item = CompletionItem::new(&d.name, CompletionKind::Property);
        item.detail = Some(d.value.clone());
        item.replace = Some(EditorRange::new(position(text, start), position(text, at)));
        out.push(item);
        if out.len() >= 100 {
            break;
        }
    }
    out
}

/// Hover card for `var(--x)` or on a `--x:` declaration.
pub(crate) fn css_var_hover_md(text: &str, at: usize, lang: Lang) -> Option<String> {
    for u in css_var_uses(text) {
        if u.range.start <= at && at <= u.range.end {
            let defs = css_var_defs(text);
            let def = css_var_lookup(&defs, &u.name)?;
            let resolved = resolve_css_var_color(text, &u.name, 4).map(|(hex, _)| hex);
            let mut md = format!("**CSS `{}`**\n\n```css\n{}: {};\n```", u.name, def.name, def.value);
            if let Some(hex) = resolved {
                md.push_str(&format!("\n\n{} `{hex}`", lang.pick("解析颜色", "Resolved colour")));
            }
            return Some(md);
        }
    }
    for d in css_var_defs(text) {
        if d.name_range.start <= at && at <= d.name_range.end {
            let resolved = resolve_css_var_color(text, &d.name, 4).map(|(hex, _)| hex);
            let mut md = format!("**CSS `{}`**\n\n```css\n{}: {};\n```", d.name, d.name, d.value);
            if let Some(hex) = resolved {
                md.push_str(&format!("\n\n{} `{hex}`", lang.pick("解析颜色", "Resolved colour")));
            }
            return Some(md);
        }
    }
    None
}

// ---- Special variables, lambdas, string interpolation: completion / hover --------

pub(crate) fn special_var_completion_items(prefix: &str, replace: EditorRange, lang: Lang) -> Vec<CompletionItem> {
    if !prefix.starts_with('.') {
        return Vec::new();
    }
    SPECIAL_VARS
        .iter()
        .filter(|(name, _, _)| name.starts_with(prefix))
        .map(|(name, zh, en)| {
            let mut item = CompletionItem::new(*name, CompletionKind::Variable);
            item.detail = Some(lang.pick(zh, en).to_string());
            item.documentation = special_var_doc(name, lang);
            item.replace = Some(replace);
            item
        })
        .collect()
}

/// Completion items for lambda parameters visible at the caret.
pub(crate) fn lambda_completion_items(text: &str, at: usize, prefix: &str, replace: EditorRange, lang: Lang) -> Vec<CompletionItem> {
    let mut out: Vec<CompletionItem> = Vec::new();
    let mut visible: Vec<LambdaParam> = lambda_params(text)
        .into_iter()
        .filter(|p| p.scope.start <= at && at <= p.scope.end && p.name.starts_with(prefix))
        .collect();
    // Innermost first.
    visible.sort_by_key(|p| std::cmp::Reverse(p.scope.start));
    for p in visible {
        if out.iter().any(|i| i.label == p.name) {
            continue;
        }
        let mut item = CompletionItem::new(&p.name, CompletionKind::Variable);
        item.detail = Some(lang.pick("lambda 参数", "lambda parameter").to_string());
        item.replace = Some(replace.clone());
        out.push(item);
    }
    out
}

/// Hover markdown for a lambda parameter at the caret.
pub(crate) fn lambda_hover_md(text: &str, at: usize, lang: Lang) -> Option<String> {
    let p = lambda_param_at(text, at).or_else(|| lambda_param_decl_at(text, at))?;
    Some(format!(
        "**{}** `{}`\n\n```ftl\n{} -> …\n```",
        lang.pick("FreeMarker lambda 参数", "FreeMarker lambda parameter"),
        p.name,
        p.name
    ))
}

/// Hover markdown for `.special_var` at the caret.
pub(crate) fn special_var_at(text: &str, at: usize) -> Option<String> {
    let b = text.as_bytes();
    if at >= b.len() || at == 0 {
        // The caret may sit right after the name.
        let at = at.min(b.len());
        if at > 0 && b[at - 1] == b'.' {
            return None;
        }
    }
    let mut start = at.min(b.len());
    while start > 0 && is_ident(b[start - 1]) {
        start -= 1;
    }
    let mut end = at.min(b.len());
    while end < b.len() && is_ident(b[end]) {
        end += 1;
    }
    if start == 0 || b[start - 1] != b'.' {
        return None;
    }
    let mut dot = start - 1;
    // `.` must not be preceded by an identifier (that would be member access).
    if dot > 0 && is_ident(b[dot - 1]) {
        return None;
    }
    let _ = &mut dot;
    let name = &text[start - 1..end];
    SPECIAL_VARS.iter().find(|(n, _, _)| *n == name).map(|(_, zh, en)| {
        format!("**FreeMarker 特殊变量 / special variable** `{name}`\n\n{zh}\n\n{en}")
    })
}

/// Type-inference hover for an expression identifier: shows the inferred type
/// of a variable (assignments, loop variables, macro parameter defaults).
pub(crate) fn type_hover_md(text: &str, at: usize, lang: Lang) -> Option<String> {
    if !in_expression(text, at) && !in_string_interpolation(text, at) {
        return None;
    }
    let b = text.as_bytes();
    let mut start = at.min(b.len());
    while start > 0 && is_ident(b[start - 1]) {
        start -= 1;
    }
    let mut end = at.min(b.len());
    while end < b.len() && is_ident(b[end]) {
        end += 1;
    }
    if start >= end {
        return None;
    }
    let name = &text[start..end];
    if KEYWORDS.contains(&name) || DIRECTIVES.contains(&name) {
        return None;
    }
    if start > 0 && matches!(b[start - 1], b'.' | b'?') {
        return None;
    }
    let env = infer_types(text);
    let t = env.vars.get(name).copied()?;
    if t == ExprType::Unknown {
        return None;
    }
    Some(format!(
        "**{}** `{name}`\n\n{}: `{}`",
        lang.pick("推断类型", "Inferred type"),
        lang.pick("类型", "Type"),
        t.label(lang)
    ))
}

/// Named-argument completion inside `<@box ...>` and `${fn(...)}` calls.
/// Offers declared parameter names with defaults and snippet placeholders.
pub(crate) fn named_arg_completions(doc_path: Option<&str>, text: &str, at: usize) -> Vec<CompletionItem> {
    if at > text.len() || text.len() > MAX_INTERACTIVE_BYTES {
        return Vec::new();
    }
    let b = text.as_bytes();
    let mut word_start = at;
    while word_start > 0 && is_ident(b[word_start - 1]) {
        word_start -= 1;
    }
    let prefix = &text[word_start..at];
    let before = &text[..word_start];

    // `<@macro ...` or `<@ns.macro ...`.
    if let Some(lt) = before.rfind("<@") {
        let seg = &before[lt + 2..];
        // Ignore a closed tag or a cursor inside a quoted attribute value,
        // but allow completed quoted arguments before the next one.
        let mut quote = 0u8;
        let mut closed = false;
        for &c in seg.as_bytes() {
            if quote != 0 {
                if c == b'\\' {
                    continue;
                }
                if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'>' {
                closed = true;
                break;
            }
        }
        if !closed && quote == 0 {
            // Skip an optional `</@` closing tag.
            let after_name = seg.trim_start();
            let name_len = after_name.bytes().take_while(|c| is_ident(*c)).count();
            if name_len == 0 {
                return Vec::new();
            }
            let mut rest = &after_name[name_len..];
            let mut ns = None;
            let mut macro_name = after_name[..name_len].to_string();
            if let Some(after_dot) = rest.strip_prefix('.') {
                let nlen = after_dot.bytes().take_while(|c| is_ident(*c)).count();
                if nlen == 0 {
                    return Vec::new();
                }
                ns = Some(macro_name.clone());
                macro_name = after_dot[..nlen].to_string();
                rest = &after_dot[nlen..];
            }
            if rest.is_empty() || !rest.starts_with(|c: char| c.is_whitespace()) {
                return Vec::new();
            }
            // At the beginning of the next argument: just after whitespace,
            // a comma, an opening paren or `=` (the prefix word has already
            // been stripped from `before`).
            let at_arg_start = rest.ends_with(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | '='));
            if !at_arg_start {
                return Vec::new();
            }
            let params = callable_params(doc_path, text, ns.as_deref(), &macro_name, false);
            let already: Vec<String> = call_attrs(text, lt..at.min(text.len()))
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            return named_arg_items(text, &params, &already, &prefix, word_start, at, false);
        }
    }

    // `${fn(...` / `fn(...` inside an expression: the innermost unclosed `(`.
    if let Some(open) = innermost_open_paren(text, at) {
        let before_paren = text[..open].trim_end();
        let name_end = before_paren.len();
        let mut name_start = name_end;
        while name_start > 0 && is_ident(b[name_start - 1]) {
            name_start -= 1;
        }
        if name_start < name_end {
            let name = &before_paren[name_start..name_end];
            if !KEYWORDS.contains(&name) && !matches!(name, "if" | "and" | "or" | "not") {
                let mut ns = None;
                if name_start >= 1 && b[name_start - 1] == b'.' {
                    let mut a_end = name_start - 1;
                    let mut a_start = a_end;
                    while a_start > 0 && is_ident(b[a_start - 1]) {
                        a_start -= 1;
                    }
                    if a_start < a_end {
                        ns = Some(before_paren[a_start..a_end].to_string());
                        a_end = a_start;
                        let _ = a_end;
                    }
                }
                // If the expression before `(` belongs to a macro-call context
                // handled above, skip; otherwise it is a function call.
                let inner = &text[open + 1..at];
                let depth_ok = inner
                    .bytes()
                    .fold(0i32, |d, c| match c {
                        b'(' | b'[' | b'{' => d + 1,
                        b')' | b']' | b'}' => d - 1,
                        _ => d,
                    })
                    == 0;
                let last_sig = inner.trim_end().bytes().last();
                if depth_ok && last_sig.is_none_or(|c| matches!(c, b' ' | b'\t' | b'\n' | b',')) {
                    let params = callable_params(doc_path, text, ns.as_deref(), name, true);
                    if !params.is_empty() {
                        let already = named_args_before(inner);
                        return named_arg_items(text, &params, &already, &prefix, word_start, at, true);
                    }
                }
            }
        }
    }
    Vec::new()
}

fn innermost_open_paren(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let mut i = at.min(b.len());
    while i > 0 {
        i -= 1;
        match b[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' if depth == 0 => return Some(i),
            b'(' => depth -= 1,
            b'<' if i + 1 < b.len() && b[i + 1] == b'#' => return None,
            _ => {}
        }
    }
    None
}

fn named_args_before(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (s, e) in split_top_level(inner) {
        let seg = inner[s..e].trim();
        if let Some((k, _)) = seg.split_once('=') {
            let k = k.trim();
            if valid_name(k) && !seg[k.len()..].starts_with("==") {
                out.push(k.to_string());
            }
        }
    }
    out
}

/// `(name, default)` pairs of a macro/function, local or imported.
fn callable_params(
    doc_path: Option<&str>,
    text: &str,
    ns: Option<&str>,
    name: &str,
    function: bool,
) -> Vec<(String, Option<String>)> {
    let source: Option<String> = match ns {
        Some(alias) => {
            let Some(rel) = alias_to_path(text, alias) else { return Vec::new() };
            let Some(path) = doc_path else { return Vec::new() };
            read_template(path, &rel).map(|(_, lib)| lib)
        }
        None => Some(text.to_string()),
    };
    let Some(src) = source else { return Vec::new() };
    let (tags, comments) = &*cached_tags(&src);
    let want = if function { "function" } else { "macro" };
    for tag in tags.iter() {
        if tag.closing || tag.name != want || in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(decl) = tag_decl_name_range(&src, tag) else { continue };
        if &src[decl] != name {
            continue;
        }
        let Some(arg) = &tag.argument else { continue };
        let raw = &src[arg.clone()];
        let trimmed = raw.trim_start();
        let name_len = trimmed.bytes().take_while(|c| is_ident(*c)).count();
        let after = &trimmed[name_len..];
        if let Some(open) = after.find('(') {
            if let Some(c) = after.rfind(')') {
                if c > open {
                    let inner = &after[open + 1..c];
                    return split_top_level(inner)
                        .into_iter()
                        .filter_map(|(s, e)| {
                            let seg = inner[s..e].trim();
                            if seg.is_empty() {
                                return None;
                            }
                            let (pname, default) = match seg.split_once('=') {
                                Some((n, d)) => (n.trim(), Some(d.trim().to_string())),
                                None => (seg, None),
                            };
                            valid_name(pname).then(|| (pname.to_string(), default))
                        })
                        .collect();
                }
            }
        }
        // Bare form `<#macro m a b=1>`: whitespace/comma separated names with
        // optional defaults.
        let b = after.as_bytes();
        let mut i = 0;
        let mut out = Vec::new();
        while i < b.len() {
            while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',' || b[i] == b'/') {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
            let ns = i;
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            if i == ns {
                i += 1;
                continue;
            }
            let pname = &after[ns..i];
            if !valid_name(pname) {
                continue;
            }
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut default = None;
            if b.get(i) == Some(&b'=') {
                i += 1;
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                let ds = i;
                if let Some(&q) = b.get(i) {
                    if q == b'"' || q == b'\'' {
                        i += 1;
                        while i < b.len() {
                            if b[i] == b'\\' {
                                i = (i + 2).min(b.len());
                                continue;
                            }
                            if b[i] == q {
                                i += 1;
                                break;
                            }
                            i += 1;
                        }
                    } else {
                        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b',' {
                            i += 1;
                        }
                    }
                }
                default = Some(after[ds..i].trim().to_string());
            }
            out.push((pname.to_string(), default));
        }
        return out;
    }
    Vec::new()
}

fn named_arg_items(
    text: &str,
    params: &[(String, Option<String>)],
    already: &[String],
    prefix: &str,
    word_start: usize,
    at: usize,
    parenthesized: bool,
) -> Vec<CompletionItem> {
    let replace = EditorRange::new(position(text, word_start), position(text, at));
    let mut out = Vec::new();
    for (name, default) in params {
        if !name.starts_with(prefix) {
            continue;
        }
        // Do not re-offer an argument that is already present, unless the user
        // is currently typing that very name.
        if already.iter().any(|a| a == name) && name != prefix {
            continue;
        }
        let mut item = CompletionItem::new(name, CompletionKind::Field);
        item.replace = Some(replace.clone());
        let placeholder = default.clone().unwrap_or_else(|| "value".to_string());
        item.insert_text = format!("{name}=${{1:{placeholder}}}");
        if parenthesized {
            item.insert_text.push_str("$0");
        }
        item.snippet = true;
        item.detail = Some(match default {
            Some(d) => format!("{name} = {d}"),
            None => name.clone(),
        });
        out.push(item);
    }
    out
}

/// Snippet body for calling a local macro: `<@name p1="$1" p2="$2">$0</@name>`.
pub(crate) fn macro_call_snippet(text: &str, macro_name: &str) -> Option<String> {
    let params = callable_params(None, text, None, macro_name, false);
    if params.is_empty() {
        return Some(format!("<@{macro_name} ${{1}} />$0"));
    }
    let mut snippet = format!("<@{macro_name}");
    for (idx, (p, _)) in params.iter().enumerate() {
        snippet.push_str(&format!(" {p}=\"${{{}}}\"", idx + 1));
    }
    snippet.push_str(">$0</@");
    snippet.push_str(macro_name);
    snippet.push('>');
    Some(snippet)
}

/// Local macro names declared in the document (in order, deduplicated).
pub(crate) fn local_macro_names(text: &str) -> Vec<String> {
    let (tags, comments) = &*cached_tags(text);
    let mut out: Vec<String> = Vec::new();
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
            continue;
        }
        if let Some(r) = tag_decl_name_range(text, tag) {
            let name = text[r].to_string();
            if valid_name(&name) && !out.iter().any(|n| *n == name) {
                out.push(name);
            }
        }
    }
    out
}

/// Built-in names allowed for a `?prefix` completion: type-filtered by the
/// receiver's inferred type and version-filtered by `target_version`.
pub(crate) fn filtered_builtins(text: &str, at: usize, target_version: FtlVersion) -> Vec<&'static str> {
    let receiver = completion_receiver_type(text, at);
    BUILTINS
        .iter()
        .copied()
        .filter(|name| {
            if let Some(t) = receiver {
                if !t.accepts_builtin(name) {
                    return false;
                }
            }
            match builtin_min_version(name) {
                Some((a, b, c)) => FtlVersion(a, b, c) <= target_version,
                None => true,
            }
        })
        .collect()
}

/// Version-filtered directives (legacy removals and version-gated additions).
pub(crate) fn directive_available(name: &str, target: FtlVersion) -> bool {
    let base = name.strip_prefix("end").unwrap_or(name);
    match base {
        "autoesc" | "noautoesc" => target >= FtlVersion(2, 3, 24),
        _ => true,
    }
}

/// String interpolation body ranges (inside strings) used to extend code
/// regions for rename / highlights / rename lookups.
pub(crate) fn interpolation_regions(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = string_interpolations(text).into_iter().map(|si| si.body).collect();
    out.sort_by_key(|r| r.start);
    out
}

/// Edits renaming a lambda parameter inside its scope only, respecting inner
/// shadowing: collects occurrences of `target.name` inside `target.scope`
/// that resolve to this parameter (innermost lambda wins).
pub(crate) fn rename_lambda_param_edits(text: &str, target: &LambdaParam, new_name: &str) -> Vec<TextEdit> {
    if !valid_name(new_name) {
        return Vec::new();
    }
    let all = lambda_params(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let scope = target.scope.clone();
    let push = |at: usize, end: usize, out: &mut Vec<TextEdit>| {
        out.push(TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        });
    };
    // Declaration itself.
    push(target.range.start, target.range.end, &mut out);
    let mut i = scope.start;
    let end = scope.end.min(text.len());
    while i + target.name.len() <= end {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            let q = c;
            i += 1;
            while i < end {
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if is_ident(c)
            && (i == 0 || !is_ident(b[i - 1]))
            && text[i..i + target.name.len()] == *target.name
            && (i + target.name.len() == b.len() || !is_ident(b[i + target.name.len()]))
        {
            let at = i;
            let len = target.name.len();
            // Inner lambda shadowing: innermost parameter visible at `at`.
            let shadowed = all
                .iter()
                .filter(|p| p.scope.start <= at && at < p.scope.end && p.name == target.name)
                .max_by_key(|p| p.scope.start)
                .is_some_and(|p| p.arrow != target.arrow || p.range != target.range);
            let is_self = at == target.range.start;
            let preceded_by_dot = at > 0 && (b[at - 1] == b'.' || b[at - 1] == b'?');
            if (is_self || !shadowed) && !preceded_by_dot && !is_self_decl_of_other(&all, at, target) {
                push(at, at + len, &mut out);
            }
            i += len;
            continue;
        }
        i += 1;
    }
    out.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    out.dedup_by(|a, b| a.range == b.range);
    out
}

fn is_self_decl_of_other(all: &[LambdaParam], at: usize, target: &LambdaParam) -> bool {
    all.iter().any(|p| p.range.start == at && (p.arrow != target.arrow || p.range != target.range))
}
