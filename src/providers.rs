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
        let cfg = Config::load_for(&doc.path);
        let lang = cfg.lang;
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
        let b = text.as_bytes();
        let word_start = (0..offset_at).rev().take_while(|&i| is_ident(b[i])).last().unwrap_or(offset_at);
        let word_end = (offset_at..text.len()).take_while(|&i| is_ident(b[i])).last().map_or(offset_at, |i| i + 1);
        let replace = EditorRange::new(position(text, word_start), position(text, word_end));
        let prefix = &text[word_start..offset_at];
        let mut items = completion_items(text, offset_at, true);
        let slot = slot_at(text, word_start);
        if slot == Slot::Builtin {
            let allowed = filtered_builtins(text, offset_at, cfg.target_version);
            items.retain(|i| i.kind != Some(CompletionKind::Function) || allowed.contains(&i.label.as_str()));
        }
        if slot == Slot::Directive {
            items.retain(|i| {
                i.kind != Some(CompletionKind::Keyword)
                    || i.label.starts_with("end")
                    || directive_available(&i.label, cfg.target_version)
            });
        }
        let push = |items: &mut Vec<CompletionItem>, item: CompletionItem| {
            if !items.iter().any(|i| i.label == item.label && i.replace == item.replace) {
                items.push(item);
            }
        };
        for item in extra {
            push(&mut items, item);
        }
        // Special variables `.data_model`, `.vars`, ... (option 33).
        if word_start > 0 && b[word_start - 1] == b'.' {
            let dot = word_start - 1;
            let ok_before = dot == 0 || {
                let c = b[dot - 1];
                !(is_ident(c) || matches!(c, b'.' | b')' | b']' | b'?'))
            };
            if ok_before {
                let dot_prefix = format!(".{}", &text[word_start..offset_at]);
                let dot_replace = EditorRange::new(position(text, dot), position(text, word_end));
                for item in special_var_completion_items(&dot_prefix, dot_replace, lang) {
                    push(&mut items, item);
                }
            }
        }
        // Lambda parameters in scope (option 32).
        for item in lambda_completion_items(text, offset_at, prefix, replace.clone(), lang) {
            push(&mut items, item);
        }
        // Named arguments for `<@macro ...>` / `${fn(...)}` (options 8/19/33).
        for item in named_arg_completions(Some(&doc.path), text, offset_at) {
            push(&mut items, item);
        }
        // CSS custom properties in `var(--...)` (option 36).
        if cfg.css_vars {
            for item in css_var_completion_items(text, offset_at) {
                push(&mut items, item);
            }
        }
        // Local macro calls as snippets (option 40).
        if matches!(slot, Slot::Plain | Slot::None) && !prefix.starts_with('.') {
            for name in local_macro_names(text) {
                if !name.starts_with(prefix) {
                    continue;
                }
                let Some(snippet) = macro_call_snippet(text, &name) else { continue };
                let mut item = CompletionItem::new(&name, CompletionKind::Method);
                item.detail = Some(lang.pick("本地宏调用", "local macro call").to_string());
                item.snippet = true;
                item.insert_text = snippet;
                item.replace = Some(replace.clone());
                push(&mut items, item);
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
                if !prefix.starts_with('.') {
                    for name in local_macro_names(text) {
                        if name.starts_with(prefix) && !names.iter().any(|n| *n == name) {
                            if let Some(snip) = macro_call_snippet(text, &name) {
                                push(&snippet_to_ghost(&snip[prefix.len()..]));
                            }
                        }
                    }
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
        let cfg = Config::load_for(&doc.path);
        let lang = cfg.lang;
        let mut out: Vec<CodeAction> = Vec::new();
        let text = clipped(&doc.text);
        let sel_start = sel_start.min(text.len());
        let sel_end = sel_end.min(text.len());
        let sel = sel_start.min(sel_end)..sel_start.max(sel_end);
        for problem in problems_in_cfg(&doc.path, text, &cfg) {
            if problem.range.end < sel_start || problem.range.start > sel_end {
                continue;
            }
            if problem.code == "unknown-macro-call" {
                let name = text.get(problem.range.clone()).unwrap_or("");
                if valid_name(name) {
                    let import = guarded(|| auto_import_edits(&doc.path, text, name, problem.range.clone())).flatten();
                    if let Some((alias, import_line, edits)) = import {
                        let title = format!(
                            "FreeMarker: {}",
                            lang.pick_owned(
                                format!("导入 `{alias}` 以使用 `<@{name}>`"),
                                format!("Import `{alias}` to use `<@{name}>`"),
                            )
                        );
                        if !out.iter().any(|a| a.title == title) {
                            let _ = import_line;
                            out.push(CodeAction {
                                title,
                                kind: Some("quickfix".into()),
                                preferred: true,
                                edits: vec![(doc.path.clone(), edits)],
                                data: None,
                            });
                        }
                        continue;
                    }
                }
            }
            if problem.code == "missing-template" {
                let rel = text
                    .get(problem.range.clone())
                    .unwrap_or("")
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string();
                if !rel.is_empty() {
                    out.push(CodeAction {
                        title: format!(
                            "FreeMarker: {}",
                            lang.pick_owned(
                                format!("创建模板文件 `{rel}`"),
                                format!("Create template file `{rel}`"),
                            )
                        ),
                        kind: Some("quickfix".into()),
                        preferred: false,
                        edits: Vec::new(),
                        data: Some(format!("create-template:{rel}")),
                    });
                }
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
                title: format!("FreeMarker: {}", localize_diagnostic(lang, problem.code, &problem.message)),
                kind: Some("quickfix".into()),
                preferred: true,
                edits: vec![(doc.path.clone(), vec![edit])],
                data: None,
            });
        }

        // Auto-import for a bare undefined function call (`${fn(...)}`) (option 1).
        for (name, name_range) in undefined_function_calls(text, &doc.path, &sel) {
            let Some((alias, _line, edits)) =
                guarded(|| auto_import_function_edits(&doc.path, text, &name, name_range.clone())).flatten()
            else {
                continue;
            };
            let title = format!(
                "FreeMarker: {}",
                lang.pick_owned(
                    format!("导入 `{alias}` 以调用 `{name}(...)`"),
                    format!("Import `{alias}` to call `{name}(...)`"),
                )
            );
            if out.iter().any(|a| a.title == title) {
                continue;
            }
            out.push(CodeAction {
                title,
                kind: Some("quickfix".into()),
                preferred: true,
                edits: vec![(doc.path.clone(), edits)],
                data: None,
            });
        }

        // Selection refactorings (option 25). A whole-document selection is
        // how older callers list diagnostics fixes, so keep it out of the
        // refactoring block.
        if has_selection(text, &sel) && !(sel.start == 0 && sel.end >= text.len()) {
            for kind in ["if", "compress", "escape", "attempt", "noautoesc"] {
                if let Some((zh, en, edits)) = wrap_selection(text, sel.clone(), kind) {
                    out.push(CodeAction {
                        title: format!("FreeMarker: {}", lang.pick_owned(zh, en)),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: vec![(doc.path.clone(), edits)],
                        data: None,
                    });
                }
            }
            if let Some(edits) = extract_to_assign(text, sel.clone(), "extracted") {
                out.push(CodeAction {
                    title: format!(
                        "FreeMarker: {}",
                        lang.pick("提取为 <#assign>", "Extract to <#assign>")
                    ),
                    kind: Some("refactor".into()),
                    preferred: false,
                    edits: vec![(doc.path.clone(), edits)],
                    data: None,
                });
            }
            if let Some(edits) = extract_to_macro(text, sel.clone(), "extracted") {
                out.push(CodeAction {
                    title: format!(
                        "FreeMarker: {}",
                        lang.pick("提取为 <#macro>", "Extract to <#macro>")
                    ),
                    kind: Some("refactor".into()),
                    preferred: false,
                    edits: vec![(doc.path.clone(), edits)],
                    data: None,
                });
            }
        }
        // Caret-based refactorings: inline variable, include/import conversion, hints.
        if let Some((name, edits)) = inline_assign_at(text, sel_start) {
            out.push(CodeAction {
                title: format!(
                    "FreeMarker: {}",
                    lang.pick_owned(format!("内联变量 `{name}`"), format!("Inline variable `{name}`"))
                ),
                kind: Some("refactor".into()),
                preferred: false,
                edits: vec![(doc.path.clone(), edits)],
                data: None,
            });
        }
        if let Some((zh, en, edits)) = convert_include_import(text, sel_start) {
            out.push(CodeAction {
                title: format!("FreeMarker: {}", lang.pick_owned(zh, en)),
                kind: Some("refactor".into()),
                preferred: false,
                edits: vec![(doc.path.clone(), edits)],
                data: None,
            });
        } else if let Some(hint) = directive_hint(text, sel_start, lang) {
            out.push(CodeAction {
                title: format!("FreeMarker: {hint}"),
                kind: Some("refactor".into()),
                preferred: false,
                edits: Vec::new(),
                data: Some("hint".into()),
            });
        }
        // Doc comment generation (option 28).
        if let Some((title, edit)) = doc_comment_edit(text, sel_start, lang) {
            out.push(CodeAction {
                title: format!("FreeMarker: {title}"),
                kind: Some("refactor".into()),
                preferred: false,
                edits: vec![(doc.path.clone(), vec![edit])],
                data: None,
            });
        }
        // Extract macro declaration to its own template file (option 7, deferred).
        let (tags, comments) = &*cached_tags(text);
        for tag in tags.iter() {
            if tag.closing || tag.name != "macro" || in_comment(tag.range.start, comments) {
                continue;
            }
            if !(tag.range.start <= sel_start && sel_start <= tag.range.end) {
                continue;
            }
            if let Some(r) = tag_decl_name_range(text, tag) {
                let name = &text[r];
                if valid_name(name) {
                    out.push(CodeAction {
                        title: format!(
                            "FreeMarker: {}",
                            lang.pick_owned(
                                format!("将宏 `{name}` 提取到单独文件"),
                                format!("Extract macro `{name}` to its own file"),
                            )
                        ),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: Vec::new(),
                        data: Some(format!("extract-macro-file:{name}")),
                    });
                }
            }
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
        let text = clipped(&doc.text);
        if let Some(pos) = data.strip_prefix("unused-decl:").and_then(|s| s.parse::<usize>().ok()) {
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
            return Ok(action);
        }
        if let Some(rel) = data.strip_prefix("create-template:") {
            let rel = rel.trim();
            if rel.is_empty() {
                return Err(Error::Invalid("missing template path".into()));
            }
            let project = project_of(&doc.path).ok_or_else(|| Error::Invalid("no open project".into()))?;
            let dir = parent_dir(&doc.path).map(|d| d.replace('\\', "/")).unwrap_or_default();
            let abs = join_path(&dir, rel);
            let stem = rel.rsplit('/').next().unwrap_or(rel).split('.').next().unwrap_or(rel);
            let skeleton = format!("<#-- {stem} -->\n");
            project
                .write_file(&abs, &skeleton)
                .map_err(|_| Error::Invalid("cannot create template file".into()))?;
            invalidate_workspace_cache();
            return Ok(action);
        }
        if let Some(name) = data.strip_prefix("extract-macro-file:") {
            let (abs, content, edits) =
                extract_macro_file_plan(&doc.path, text, name).ok_or_else(|| Error::Invalid("macro not found".into()))?;
            let project = project_of(&doc.path).ok_or_else(|| Error::Invalid("no open project".into()))?;
            project
                .write_file(&abs, &content)
                .map_err(|_| Error::Invalid("cannot write macro file".into()))?;
            invalidate_workspace_cache();
            action.edits = vec![(doc.path.clone(), edits)];
            return Ok(action);
        }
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
        let cfg = Config::load_for(&doc.path);
        let lang = cfg.lang;
        let mut out = Vec::new();
        for refr in scan_template_refs(text).iter() {
            let Some((abs, _)) = read_template(&doc.path, &refr.path) else {
                continue;
            };
            let origin = Position { line: 0, character: 0 };
            out.push(LineMarker {
                line: line_of_offset(&line_starts, refr.tag.start),
                icon: Some("navigate".into()),
                tooltip: lang.pick_owned(
                    format!("跳转到模板 {}", refr.path),
                    format!("Go to template {}", refr.path),
                ),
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
                    tooltip: lang.pick_owned(
                        format!("`{name}` 的调用处"),
                        format!("Call site of `{name}`"),
                    ),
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

/// Bare undefined function calls in the selection/caret region whose name is
/// not declared locally (candidates for the auto-import quick fix).
fn undefined_function_calls(text: &str, doc_path: &str, sel: &Range<usize>) -> Vec<(String, Range<usize>)> {
    let _ = doc_path;
    let (tags, comments) = &*cached_tags(text);
    let mut local: Vec<String> = Vec::new();
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
            continue;
        }
        if let Some(r) = tag_decl_name_range(text, tag) {
            local.push(text[r].to_string());
        }
    }
    let mut out: Vec<(String, Range<usize>)> = Vec::new();
    for er in expression_ranges(text) {
        if er.range.end < sel.start || er.range.start > sel.end {
            continue;
        }
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        for i in 0..toks.len().saturating_sub(1) {
            let tok = &toks[i];
            if tok.kind != ETokKind::Ident || toks[i + 1].text(text) != "(" {
                continue;
            }
            let name = tok.text(text);
            if KEYWORDS.contains(&name) || DIRECTIVES.contains(&name) || name.starts_with('.') {
                continue;
            }
            if i > 0 {
                let prev = toks[i - 1].text(text);
                if prev == "." || prev == "?" {
                    continue;
                }
            }
            if local.iter().any(|n| n == name) {
                continue;
            }
            let nr = tok.start..tok.end;
            let hit = if sel.start == sel.end {
                nr.start <= sel.start && sel.start <= nr.end
            } else {
                nr.start < sel.end && sel.start < nr.end
            };
            if hit && !out.iter().any(|(n, r)| n == name && r == &nr) {
                out.push((name.to_string(), nr));
            }
        }
    }
    out
}

fn ftl_insert_offset(text: &str) -> usize {
    let (tags, comments) = &*cached_tags(text);
    if let Some(t) = tags.iter().find(|t| !in_comment(t.range.start, comments)) {
        if !t.closing && t.name == "ftl" {
            let mut at = t.range.end;
            if text.as_bytes().get(at) == Some(&b'\r') {
                at += 1;
            }
            if text.as_bytes().get(at) == Some(&b'\n') {
                at += 1;
            }
            return at;
        }
    }
    0
}

/// Plan for extracting `<#macro name>` into a sibling `name.ftl`: returns
/// `(new_file_abs, new_file_content, edits_for_current_document)`.
pub(crate) fn extract_macro_file_plan(
    doc_path: &str,
    text: &str,
    name: &str,
) -> Option<(String, String, Vec<TextEdit>)> {
    let text = clipped(text);
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || tag.name != "macro" || in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(r) = tag_decl_name_range(text, tag) else { continue };
        if &text[r.clone()] != name {
            continue;
        }
        let block = block_at(tags, tag.range.start).unwrap_or(tag.range.clone());
        let body = &text[tag.range.start..block.end.min(text.len())];
        let dir = parent_dir(doc_path)?.replace('\\', "/");
        let rel_name = format!("{name}.ftl");
        let abs = join_path(&dir, &rel_name);
        let existing = project_of(doc_path).and_then(|p| {
            if p.exists(&abs) == Ok(true) {
                p.read_file(&abs).ok()
            } else {
                None
            }
        });
        let content = match existing {
            Some(old) if !old.trim().is_empty() => format!("{}\n\n{}\n", old.trim_end(), body),
            _ => format!("{body}\n"),
        };
        let alias = alias_for_template(&rel_name);
        let import_line = format!("<#import \"{rel_name}\" as {alias}>");
        let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut delete_end = block.end.min(text.len());
        if text.as_bytes().get(delete_end) == Some(&b'\n') {
            delete_end += 1;
        }
        let insert_at = ftl_insert_offset(text);
        let edits = if insert_at >= tag.range.start && insert_at <= delete_end {
            vec![TextEdit {
                range: EditorRange::new(position(text, tag.range.start), position(text, delete_end)),
                text: format!("{import_line}{line_ending}"),
            }]
        } else {
            let mut edits = vec![
                TextEdit {
                    range: EditorRange::new(position(text, insert_at), position(text, insert_at)),
                    text: format!("{import_line}{line_ending}"),
                },
                TextEdit {
                    range: EditorRange::new(position(text, tag.range.start), position(text, delete_end)),
                    text: String::new(),
                },
            ];
            edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
            edits
        };
        return Some((abs, content, edits));
    }
    None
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
fn decl_hover_md(text: &str, h0: usize, h1: usize, word: &str, ns: Option<&str>, lang: Lang) -> String {
    let header = text[h0..h1].trim();
    let (kind, target) = if header.starts_with("<#function") {
        (
            lang.pick("FreeMarker 自定义函数", "FreeMarker function"),
            match ns {
                Some(ns) => format!("{ns}.{word}(...)"),
                None => format!("{word}(...)"),
            },
        )
    } else if header.starts_with("<#macro") {
        (
            lang.pick("FreeMarker 自定义指令", "FreeMarker macro"),
            match ns {
                Some(ns) => format!("<@{ns}.{word}>"),
                None => format!("<@{word}>"),
            },
        )
    } else if ns.is_some() {
        (
            lang.pick("FreeMarker 命名空间变量", "FreeMarker namespace variable"),
            format!("{}.{word}", ns.unwrap_or_default()),
        )
    } else if header.starts_with("<#global") {
        (lang.pick("FreeMarker 全局变量", "FreeMarker global variable"), word.to_string())
    } else if header.starts_with("<#local") {
        (lang.pick("FreeMarker 局部变量", "FreeMarker local variable"), word.to_string())
    } else {
        (lang.pick("FreeMarker 变量", "FreeMarker variable"), word.to_string())
    };
    let mut md = format!("**{kind}** `{target}`\n\n```ftl\n{header}\n```");
    if let Some(doc) = decl_doc_before(text, h0) {
        md.push_str("\n\n");
        md.push_str(&doc);
        // Richer doc tags: summarise `@param name description` lines.
        let mut params: Vec<String> = Vec::new();
        for line in doc.lines() {
            let t = line.trim().trim_start_matches('*').trim();
            if let Some(rest) = t.strip_prefix("@param") {
                let rest = rest.trim();
                if !rest.is_empty() {
                    params.push(rest.to_string());
                }
            }
        }
        if !params.is_empty() {
            md.push_str("\n\n");
            md.push_str(lang.pick("**参数**", "**Parameters**"));
            for p in params {
                md.push_str(&format!("\n- `{}`", p.split_whitespace().next().unwrap_or("")));
                let desc = p.split_once(char::is_whitespace).map(|(_, d)| d.trim()).unwrap_or("");
                if !desc.is_empty() {
                    md.push_str(&format!(" — {desc}"));
                }
            }
        }
    }
    md
}

impl HoverProvider for FreeMarker {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
            return None;
        }
        let offset_at = offset(&doc.text, at)?;
        let cfg = Config::load_for(&doc.path);
        let lang = cfg.lang;
        // CSS custom property definitions/uses (option 36).
        if cfg.css_vars {
            if let Some(md) = css_var_hover_md(&doc.text, offset_at, lang) {
                let range = word_at(&doc.text, offset_at)
                    .map(|(s, e)| EditorRange::new(position(&doc.text, s), position(&doc.text, e)))
                    .unwrap_or_else(|| EditorRange::new(at, at));
                return Some(Hover::new(md).range(range));
            }
        }
        let (start, end) = word_at(&doc.text, offset_at)?;
        let word = &doc.text[start..end];
        let before = &doc.text[..start];
        let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
        if before.ends_with('?') {
            return builtin_doc_lang(word, lang)
                .or_else(|| builtin_doc(word).map(str::to_string))
                .map(|md| Hover::new(md).range(range));
        }
        if before.ends_with("<#") || before.ends_with("</#") {
            return directive_doc_lang(word, lang)
                .or_else(|| directive_doc(word).map(str::to_string))
                .map(|md| Hover::new(md).range(range));
        }
        if before.ends_with("<@") {
            let (h0, h1) = find_decl_header(&doc.text, word)?;
            let md = decl_hover_md(&doc.text, h0, h1, word, None, lang);
            return Some(Hover::new(md).range(range));
        }
        // Special variables `.data_model`, `.vars`, ... (option 33).
        if let Some(md) = special_var_at(&doc.text, offset_at) {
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
                            let md = decl_hover_md(&lib_text, h0, h1, word, Some(alias), lang);
                            return Some(Hover::new(md).range(range));
                        }
                    }
                }
            }
            return None;
        }
        // Lambda parameter (option 32).
        if let Some(md) = lambda_hover_md(&doc.text, offset_at, lang) {
            return Some(Hover::new(md).range(range));
        }
        // Loop variables and macro/function parameters visible at the caret.
        if let Some(binding) = scope_bindings_at(&doc.text, offset_at).into_iter().find(|b| b.name == word) {
            let header = doc.text[binding.header_range.clone()].trim();
            let (kind, target) = match (binding.kind, binding.function) {
                (ScopeKind::Loop, _) => (lang.pick("FreeMarker 循环变量", "FreeMarker loop variable"), word.to_string()),
                (ScopeKind::Param, true) => (lang.pick("FreeMarker 函数参数", "FreeMarker function parameter"), word.to_string()),
                (ScopeKind::Param, false) => (lang.pick("FreeMarker 宏参数", "FreeMarker macro parameter"), word.to_string()),
            };
            let md = format!("**{kind}** `{target}`\n\n```ftl\n{header}\n```");
            return Some(Hover::new(md).range(range));
        }
        // A local declaration named in an expression: `${fmt(1)}`,
        // `${total}`, or its own `<#macro>` / `<#function>` / `<#assign>` header.
        if let Some((h0, h1)) = find_decl_header(&doc.text, word) {
            let md = decl_hover_md(&doc.text, h0, h1, word, None, lang);
            return Some(Hover::new(md).range(range));
        }
        // Lightweight inferred type (option 19).
        if let Some(md) = type_hover_md(&doc.text, offset_at, lang) {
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

