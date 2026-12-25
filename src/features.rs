#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Context-aware completion helpers, signatures and inlay hints -----------------

/// Names declared in the document, for completions inside interpolations.
pub(crate) fn declared_names(text: &str) -> Vec<String> {
    let (tags, _) = &*cached_tags(text);
    let mut out = Vec::new();
    for tag in tags {
        if tag.closing {
            continue;
        }
        if !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local") {
            continue;
        }
        let Some(arg) = tag.argument.clone() else { continue; };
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
pub(crate) const BUILTIN_SIGNATURES: &[(&str, &[&str])] = &[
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
pub(crate) fn macro_parameters(text: &str, name: &str) -> Option<Vec<String>> {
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
pub(crate) fn signature_help_at(text: &str, offset_at: usize) -> Option<SignatureHelp> {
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
pub(crate) fn inlay_hints_at(text: &str, range: EditorRange) -> Vec<InlayHint> {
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
    let (tags, _) = &*cached_tags(text);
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
                return Err(Error::Invalid("FreeMarker 文档超过 2 MiB：请选中一段后格式化".into()));
            }
        }
        Ok(format_edits_with(
            &doc.text,
            range,
            &options,
            effective_print_width(),
            effective_indent_size(),
            blank_lines_after_macro(),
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
            out.push(CodeLens {
                range: EditorRange::new(Position { line, character: 0 }, Position { line, character: 0 }),
                title: format!("{count} reference{}", if count == 1 { "" } else { "s" }),
                command: String::new(),
                argument: None,
            });
        }
        out
    }
}

