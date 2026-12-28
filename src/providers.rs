#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

impl Providers for FreeMarker {
    fn completion(&mut self, doc: &Document, at: Position, trigger: Option<&str>) -> Vec<CompletionItem> {
        self.completion_list(doc, at, trigger).items
    }

    /// Merge local and cross-file candidates instead of treating them as
    /// mutually exclusive: `${ns.` already gets keywords and local variables
    /// from `completion_items`, so the old `if items.is_empty()` guard silently
    /// swallowed imported-namespace members.
    fn completion_list(&mut self, doc: &Document, at: Position, _trigger: Option<&str>) -> CompletionList {
        if doc.language != "freemarker" {
            return CompletionList::default();
        }
        let Some(offset_at) = offset(&doc.text, at) else {
            return CompletionList::default();
        };
        let text = clipped(&doc.text);
        let offset_at = offset_at.min(text.len());
        let extra = cross_file_completions(&doc.path, text, offset_at);
        if template_path_prefix(text, offset_at).is_some() {
            // Inside a quoted template path only file candidates apply.
            return CompletionList {
                incomplete: extra.len() >= 200,
                items: extra,
            };
        }
        let mut items = completion_items(text, offset_at, true);
        for item in extra {
            if !items.iter().any(|i| i.label == item.label && i.replace == item.replace) {
                items.push(item);
            }
        }
        CompletionList {
            incomplete: doc.text.len() > text.len(),
            items,
        }
    }

    /// API 1.26 ghost text with several variants, cycled with Show Next
    /// Inline Proposal. Offers directive/loop/interpolation skeletons and
    /// imported or local macro calls where the caret makes them useful.
    fn inline_completions(&mut self, doc: &Document, at: Position) -> Vec<InlineSuggestion> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let Some(off) = offset(&doc.text, at) else {
            return Vec::new();
        };
        let text = clipped(&doc.text);
        let off = off.min(text.len());
        if off > text.len() || template_path_prefix(text, off).is_some() {
            return Vec::new();
        }
        let b = text.as_bytes();
        let typed_start = (0..off).rev().take_while(|&i| is_ident(b[i])).last().unwrap_or(off);
        let typed_end = (off..text.len()).take_while(|&i| is_ident(b[i])).last().map_or(off, |i| i + 1);
        let replace = (typed_start..typed_end).contains(&off).then_some(EditorRange::new(
            position(text, typed_start),
            position(text, typed_end),
        ));
        let prefix = &text[typed_start..off];
        let mut out: Vec<InlineSuggestion> = Vec::new();
        let mut push = |s: &str| {
            if !out.iter().any(|x| x.insert_text == s) {
                out.push(InlineSuggestion { insert_text: s.to_string(), replace });
            }
        };
        let slot = slot_at(text, typed_start);
        match slot {
            Slot::Directive if !text[..typed_start].ends_with("</#") => {
                for (name, body) in SNIPPETS.iter().filter(|(n, _)| n.starts_with(prefix)) {
                    let suffix = &body[name.len()..];
                    push(&snippet_to_ghost(suffix));
                }
                for name in DIRECTIVES.iter().filter(|n| n.starts_with(prefix) && !n.starts_with("end")) {
                    if !SNIPPETS.iter().any(|(s, _)| s == name) {
                        push(&name[prefix.len()..]);
                    }
                }
            }
            Slot::Builtin => {
                for name in BUILTINS.iter().filter(|n| n.starts_with(prefix) && n.contains('_')) {
                    push(&name[prefix.len()..]);
                }
            }
            Slot::Plain => {
                // `<@ns.` or `<@macro` call skeletons from imports and local declarations.
                let mut names: Vec<String> = Vec::new();
                if typed_start > 0 && b[typed_start - 1] == b'.' {
                    let dot = typed_start - 1;
                    if let Some((a_start, a_end)) = word_at(&text[..dot], dot) {
                        if let Some(path) = alias_to_path(text, &text[a_start..a_end]) {
                            if let Some((_, lib)) = read_template(&doc.path, &path) {
                                names.extend(
                                    lib_completion_items(&lib)
                                        .into_iter()
                                        .filter(|i| matches!(i.kind, Some(CompletionKind::Method) | Some(CompletionKind::Function)))
                                        .map(|i| i.label),
                                );
                            }
                        }
                    }
                } else {
                    let (tags, _) = &*cached_tags(text);
                    for tag in tags {
                        if tag.closing || tag.name != "macro" {
                            continue;
                        }
                        if let Some(arg) = tag.argument.clone() {
                            let raw = text[arg].trim_start();
                            let name = raw.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
                            if valid_name(name) && !names.iter().any(|n| n == name) {
                                names.push(name.to_string());
                            }
                        }
                    }
                }
                for name in names.iter().filter(|n| n.starts_with(prefix)).take(8) {
                    push(&format!("{}/>", &name[prefix.len()..]));
                }
            }
            Slot::Directive => {}
            Slot::None => {
                // After `<@` suggest a macro call and its closing tag.
                if text[..off].ends_with("<@") {
                    push("macroName .../>");
                }
            }
        }
        out.truncate(8);
        out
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
        let text = clipped(&doc.text);
        for problem in problems_in(&doc.path, text) {
            if problem.range.end < sel_start || problem.range.start > sel_end {
                continue;
            }
            if problem.code == "unused-declaration" {
                // Heavy refactoring is resolved only when the user picks it.
                out.push(CodeAction {
                    title: format!("FreeMarker: 删除未使用的声明 `{}`", &text[problem.range.clone()]),
                    kind: Some("refactor".into()),
                    preferred: false,
                    edits: Vec::new(),
                    data: Some(format!("unused-decl:{}", problem.range.start)),
                });
            }
            let Some(fix) = problem.fix else {
                continue;
            };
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
        definition_locations(doc, at)
    }

    /// Resolve the deferred "delete unused declaration" refactoring when the
    /// user picks it: re-verify that the name is still unused and compute the
    /// whole declaration/block range at that moment (command budget, not 50 ms).
    fn resolve_code_action(&mut self, doc: &Document, mut action: CodeAction) -> Result<CodeAction, Error> {
        let Some(data) = action.data.take() else {
            return Ok(action);
        };
        let Some(pos) = data.strip_prefix("unused-decl:").and_then(|s| s.parse::<usize>().ok()) else {
            return Ok(action);
        };
        let text = clipped(&doc.text);
        let invalid = || Error::Invalid("声明定位失败或已被引用，取消删除".into());
        if pos > text.len() || !text.is_char_boundary(pos) {
            return Err(invalid());
        }
        let (start, end) = word_at(text, pos).ok_or_else(invalid)?;
        let name = &text[start..end];
        if count_references(text, name) > 0 {
            return Err(invalid());
        }
        let (header_start, header_end) = find_decl_header(text, name).ok_or_else(invalid)?;
        let (tags, _) = &*cached_tags(text);
        let mut delete_end = block_at(tags, header_start).map(|r| r.end).unwrap_or(header_end);
        if text.as_bytes().get(delete_end) == Some(&b'\n') {
            delete_end += 1;
        }
        action.edits = vec![(doc.path.clone(), vec![TextEdit {
            range: EditorRange::new(position(text, header_start), position(text, delete_end)),
            text: String::new(),
        }])];
        Ok(action)
    }

    /// Gutter markers: jump from an `<#import>`/`<#include>` line to its
    /// template, and from a macro/function declaration to its first call site.
    fn line_markers(&mut self, doc: &Document) -> Vec<LineMarker> {
        if doc.language != "freemarker" {
            return Vec::new();
        }
        let text = clipped(&doc.text);
        let line_starts = line_starts_of(text);
        let mut out = Vec::new();
        for refr in scan_template_refs(text).iter() {
            let Some((abs, _)) = read_template(&doc.path, &refr.path) else {
                continue;
            };
            let origin = Position { line: 0, character: 0 };
            out.push(LineMarker {
                line: line_of_offset(&line_starts, refr.tag.start),
                icon: Some("navigate".into()),
                tooltip: format!("跳转到模板 {}", refr.path),
                target: Some(Location { path: abs, range: EditorRange::new(origin, origin) }),
            });
        }
        let (tags, _) = &*cached_tags(text);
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
            if let Some((s, e)) = find_call_site(text, name) {
                out.push(LineMarker {
                    line: line_of_offset(&line_starts, tag.range.start),
                    icon: Some("implemented".into()),
                    tooltip: format!("`{name}` 的调用处"),
                    target: Some(Location {
                        path: doc.path.clone(),
                        range: EditorRange::new(position(text, s), position(text, e)),
                    }),
                });
            }
        }
        out
    }
}

/// Documentation comment (`<#-- ... -->`) immediately preceding a declaration.
fn decl_doc_before(text: &str, decl_start: usize) -> Option<String> {
    let head = text[..decl_start].trim_end();
    let body = head.strip_suffix("-->")?;
    let open = body.rfind("<#--")?;
    let doc = body[open + 4..].trim();
    if doc.is_empty() {
        None
    } else {
        Some(doc.to_string())
    }
}

/// Hover card for a macro, function or variable declaration found at
/// `text[h0..h1]`, including a preceding `<#-- ... -->` documentation comment.
fn decl_hover_md(text: &str, h0: usize, h1: usize, word: &str, ns: Option<&str>) -> String {
    let header = text[h0..h1].trim();
    let (kind, target) = if header.starts_with("<#function") {
        (
            "FreeMarker 自定义函数",
            match ns {
                Some(ns) => format!("{ns}.{word}(...)"),
                None => format!("{word}(...)"),
            },
        )
    } else if header.starts_with("<#macro") {
        (
            "FreeMarker 自定义指令",
            match ns {
                Some(ns) => format!("<@{ns}.{word}>"),
                None => format!("<@{word}>"),
            },
        )
    } else if ns.is_some() {
        ("FreeMarker 命名空间变量", format!("{}.{word}", ns.unwrap_or_default()))
    } else if header.starts_with("<#global") {
        ("FreeMarker 全局变量", word.to_string())
    } else if header.starts_with("<#local") {
        ("FreeMarker 局部变量", word.to_string())
    } else {
        ("FreeMarker 变量", word.to_string())
    };
    let mut md = format!("**{kind}** `{target}`\n\n```ftl\n{header}\n```");
    if let Some(doc) = decl_doc_before(text, h0) {
        md.push_str("\n\n");
        md.push_str(&doc);
    }
    md
}

impl HoverProvider for FreeMarker {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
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
            let (h0, h1) = find_decl_header(&doc.text, word)?;
            let md = decl_hover_md(&doc.text, h0, h1, word, None);
            return Some(Hover::new(md).range(range));
        }
        // `ns.member` — documentation from the imported template (macro,
        // function or namespace variable).
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            if let Some((a_start, a_end)) = word_at(head, head.len()) {
                let alias = &head[a_start..a_end];
                if let Some(path) = alias_to_path(&doc.text, alias) {
                    if let Some((_, lib_text)) = read_template(&doc.path, &path) {
                        if let Some((h0, h1)) = find_decl_header(&lib_text, word) {
                            let md = decl_hover_md(&lib_text, h0, h1, word, Some(alias));
                            return Some(Hover::new(md).range(range));
                        }
                    }
                }
            }
            return None;
        }
        // Loop variables and macro/function parameters visible at the caret.
        if let Some(binding) = scope_bindings_at(&doc.text, offset_at).into_iter().find(|b| b.name == word) {
            let header = doc.text[binding.header_range.clone()].trim();
            let (kind, target) = match (binding.kind, binding.function) {
                (ScopeKind::Loop, _) => ("FreeMarker 循环变量", word.to_string()),
                (ScopeKind::Param, true) => ("FreeMarker 函数参数", word.to_string()),
                (ScopeKind::Param, false) => ("FreeMarker 宏参数", word.to_string()),
            };
            let md = format!("**{kind}** `{target}`\n\n```ftl\n{header}\n```");
            return Some(Hover::new(md).range(range));
        }
        // A local declaration named in an expression: `${fmt(1)}`,
        // `${total}`, or its own `<#macro>` / `<#function>` / `<#assign>` header.
        if let Some((h0, h1)) = find_decl_header(&doc.text, word) {
            let md = decl_hover_md(&doc.text, h0, h1, word, None);
            return Some(Hover::new(md).range(range));
        }
        None
    }
}

/// Escape text for HTML inside a rendered documentation comment.
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Minimal inline Markdown (`**bold**`, `` `code` ``) for FTL doc comments.
pub(crate) fn inline_md_to_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                out.push_str("<strong>");
                out.push_str(&after[..end]);
                out.push_str("</strong>");
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.push_str("<code>");
                out.push_str(&after[..end]);
                out.push_str("</code>");
                rest = &after[end + 1..];
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// API 1.25: render `<#-- ... -->` as a rich documentation card when the
/// editor's "Render Documentation Comments" feature is enabled.
impl RenderedDocProvider for FreeMarker {
    fn render(&mut self, doc: &RenderedDoc) -> Option<String> {
        if doc.language != "freemarker" || !doc.text.trim_start().starts_with("<#--") {
            return None;
        }
        let body = doc.text
            .trim()
            .strip_prefix("<#--")
            .and_then(|s| s.strip_suffix("-->"))
            .unwrap_or(&doc.text)
            .trim();
        if body.is_empty() {
            return None;
        }
        let mut html = String::from("<div class=\"ftl-doc\"><div class=\"ftl-doc-head\">FreeMarker 注释</div>");
        for line in body.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            html.push_str("<p>");
            html.push_str(&inline_md_to_html(&html_escape(line)));
            html.push_str("</p>");
        }
        html.push_str("</div>");
        Some(html)
    }
}

