#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

use openidea_plugin::language_features::GutterAction;
use openidea_plugin::{HoverAction, HoverActions};

/// Command that opens a template file at the start (hover action on
/// `<#import>` / `<#include>` / `<#namespace>` lines).
pub(crate) const COMMAND_OPEN_TEMPLATE: &str = "open-template";
/// Command that jumps to a declaration (`path`, `line`, `character` JSON).
pub(crate) const COMMAND_GO_TO_DECLARATION: &str = "go-to-declaration";
pub(crate) const COMMAND_FORMAT: &str = "format";
pub(crate) const COMMAND_CHECK: &str = "check";
pub(crate) const COMMAND_WRAP_SELECTION: &str = "wrap-selection";
pub(crate) const COMMAND_EXTRACT_ASSIGN: &str = "extract-assign";
pub(crate) const COMMAND_EXTRACT_MACRO: &str = "extract-macro";
pub(crate) const COMMAND_INLINE: &str = "inline";
pub(crate) const COMMAND_CONVERT_INCLUDE_IMPORT: &str = "convert-include-import";
pub(crate) const COMMAND_RENAME_TEMPLATE: &str = "rename-template";
pub(crate) const COMMAND_CREATE_TEMPLATE: &str = "create-template";
pub(crate) const COMMAND_GENERATE_DOC_COMMENT: &str = "generate-doc-comment";
pub(crate) const COMMAND_OPEN_DOCS: &str = "open-docs";
pub(crate) const COMMAND_INSERT_EXAMPLE: &str = "insert-example";
pub(crate) const COMMAND_EXTRACT_MACRO_FILE: &str = "extract-macro-file";

/// JSON argument consumed by `go-to-declaration`.
pub(crate) fn location_argument(path: &str, line: u32, character: u32) -> String {
    serde_json::json!({ "path": path, "line": line, "character": character }).to_string()
}

/// First and last line covered by `range`, inclusive.
fn line_span(line_starts: &[usize], range: &Range<usize>) -> (u32, u32) {
    let start = line_of_offset(line_starts, range.start);
    let last = if range.end > range.start { range.end - 1 } else { range.start };
    (start, line_of_offset(line_starts, last))
}

/// Header of a local `<#macro>`/`<#function>` declaration named `name`.
fn find_callable_header(text: &str, name: &str) -> Option<Range<usize>> {
    let (tags, _) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") {
            continue;
        }
        if let Some(name_range) = tag_decl_name_range(text, tag) {
            if &text[name_range] == name {
                return Some(tag.range.clone());
            }
        }
    }
    None
}

struct CallTarget {
    line: u32,
    tooltip: String,
    argument: String,
}

/// One target per line with macro call tags (`<@name>` / `<@ns.name>`):
/// local calls resolve to the `<#macro>` declaration in this template,
/// namespaced calls to the declaration in the imported template (or to the
/// imported template when the member is not declared there).
fn macro_call_targets(doc: &Document) -> Vec<CallTarget> {
    let text = &doc.text;
    let line_starts = line_starts_of(text);
    let (_, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    let mut seen_lines: Vec<u32> = Vec::new();
    for call in cached_calls(text, comments).iter() {
        let line = line_of_offset(&line_starts, call.name_range.start);
        if seen_lines.contains(&line) {
            continue;
        }
        let target = match &call.ns {
            Some(ns) => {
                let Some(rel) = alias_to_path(text, ns) else { continue };
                let Some((abs, lib)) = read_template(&doc.path, &rel) else { continue };
                match find_callable_header(&lib, &call.name) {
                    Some(header) => {
                        let pos = position(&lib, header.start);
                        let tooltip = format!("Go to macro `{ns}.{}` in {rel}", call.name);
                        (tooltip, location_argument(&abs, pos.line, pos.character))
                    }
                    None => {
                        let tooltip = format!("Open template `{rel}`");
                        (tooltip, location_argument(&abs, 0, 0))
                    }
                }
            }
            None => {
                let Some(header) = find_callable_header(text, &call.name) else { continue };
                let pos = position(text, header.start);
                let tooltip = format!("Go to macro `{}`", call.name);
                (tooltip, location_argument(&doc.path, pos.line, pos.character))
            }
        };
        seen_lines.push(line);
        out.push(CallTarget { line, tooltip: target.0, argument: target.1 });
    }
    out
}

/// Navigation targets for expression calls: `fn(...)` (local function) and
/// `ns.fn(...)` (imported function). Used by gutter and hover actions (option 5).
fn function_call_targets(doc: &Document) -> Vec<CallTarget> {
    let text = &doc.text;
    let line_starts = line_starts_of(text);
    let mut out: Vec<CallTarget> = Vec::new();
    let mut seen_lines: Vec<u32> = Vec::new();
    for er in expression_ranges(text) {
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
            let line = line_of_offset(&line_starts, tok.start);
            if seen_lines.contains(&line) {
                continue;
            }
            let mut ns = None;
            if i >= 2 && toks[i - 1].text(text) == "." && toks[i - 2].kind == ETokKind::Ident {
                ns = Some(toks[i - 2].text(text));
            } else if i > 0 {
                let prev = toks[i - 1].text(text);
                if prev == "." || prev == "?" {
                    continue;
                }
            }
            let target = match ns {
                Some(alias) => {
                    let Some(rel) = alias_to_path(text, alias) else { continue };
                    let Some((abs, lib)) = read_template(&doc.path, &rel) else { continue };
                    let Some(header) = find_callable_header(&lib, name) else { continue };
                    let pos = position(&lib, header.start);
                    (
                        format!("Go to function `{alias}.{name}`"),
                        location_argument(&abs, pos.line, pos.character),
                    )
                }
                None => {
                    let Some(header) = find_callable_header(text, name) else { continue };
                    let pos = position(text, header.start);
                    (
                        format!("Go to function `{name}`"),
                        location_argument(&doc.path, pos.line, pos.character),
                    )
                }
            };
            seen_lines.push(line);
            out.push(CallTarget {
                line,
                tooltip: target.0,
                argument: target.1,
            });
        }
    }
    out
}

/// Gutter actions on macro and expression function call lines: clicking the
/// navigate icon jumps to the declaration.
pub(crate) fn macro_call_gutter_actions(doc: &Document) -> Vec<GutterAction> {
    if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
        return Vec::new();
    }
    let mut targets = macro_call_targets(doc);
    for t in function_call_targets(doc) {
        if !targets.iter().any(|x| x.line == t.line) {
            targets.push(t);
        }
    }
    targets.sort_by_key(|t| t.line);
    targets
        .into_iter()
        .map(|t| GutterAction {
            line: t.line,
            icon: Some("navigate".into()),
            tooltip: t.tooltip,
            command: COMMAND_GO_TO_DECLARATION.into(),
            argument: Some(t.argument),
        })
        .collect()
}

impl HoverActions for FreeMarker {
    /// Hover actions (API 1.14): on every `<#import>` / `<#include>` /
    /// `<#namespace>` line whose template resolves, offer an "Open template"
    /// button (also shown in the editor context menu) that opens the
    /// referenced template.
    fn hover_actions(&mut self, doc: &Document) -> Vec<HoverAction> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let text = &doc.text;
        let line_starts = line_starts_of(text);
        let cfg = Config::load_for(&doc.path);
        let lang = cfg.lang;
        let mut out: Vec<HoverAction> = Vec::new();
        let push = |out: &mut Vec<HoverAction>, a: HoverAction| {
            if !out
                .iter()
                .any(|x| x.line == a.line && x.command == a.command && x.argument == a.argument)
            {
                out.push(a);
            }
        };
        for refr in scan_template_refs(text).iter() {
            let Some((abs, _)) = read_template(&doc.path, &refr.path) else { continue };
            let (start_line, end_line) = line_span(&line_starts, &refr.tag);
            push(
                &mut out,
                HoverAction {
                    line: start_line,
                    start_line,
                    end_line,
                    icon: Some("navigate".into()),
                    label: "Open template".into(),
                    tooltip: Some(format!("Open template `{}`", refr.path)),
                    command: COMMAND_OPEN_TEMPLATE.into(),
                    argument: Some(abs),
                },
            );
        }
        // Declaration call-site jumps and "extract macro to file" (options 6/7).
        let (tags, comments) = &*cached_tags(text);
        for tag in tags.iter() {
            if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
                continue;
            }
            let Some(decl) = tag_decl_name_range(text, tag) else { continue };
            let name = &text[decl.clone()];
            if !valid_name(name) {
                continue;
            }
            let (start_line, end_line) = line_span(&line_starts, &tag.range);
            if tag.name == "macro" {
                push(
                    &mut out,
                    HoverAction {
                        line: start_line,
                        start_line,
                        end_line,
                        icon: Some("refactor".into()),
                        label: lang.pick("提取宏到文件", "Extract macro to file").into(),
                        tooltip: Some(lang.pick_owned(
                            format!("将宏 `{name}` 提取到单独文件"),
                            format!("Extract macro `{name}` to its own file"),
                        )),
                        command: COMMAND_EXTRACT_MACRO_FILE.into(),
                        argument: Some(name.to_string()),
                    },
                );
            }
            if let Some((s, e)) = find_call_site(text, name) {
                let pos = position(text, s);
                push(
                    &mut out,
                    HoverAction {
                        line: start_line,
                        start_line,
                        end_line,
                        icon: Some("navigate".into()),
                        label: lang.pick("转到调用处", "Go to call site").into(),
                        tooltip: Some(lang.pick_owned(
                            format!("跳转到 `{name}` 的调用处"),
                            format!("Jump to a call site of `{name}`"),
                        )),
                        command: COMMAND_GO_TO_DECLARATION.into(),
                        argument: Some(location_argument(&doc.path, pos.line, pos.character)),
                    },
                );
                let _ = e;
            }
        }
        // Expression function calls `${fn(...)}` / `${ns.fn(...)}` (option 5).
        for t in function_call_targets(doc) {
            push(
                &mut out,
                HoverAction {
                    line: t.line,
                    start_line: t.line,
                    end_line: t.line,
                    icon: Some("navigate".into()),
                    label: lang.pick("转到函数定义", "Go to function").into(),
                    tooltip: Some(t.tooltip),
                    command: COMMAND_GO_TO_DECLARATION.into(),
                    argument: Some(t.argument),
                },
            );
        }
        out
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let normalize = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (a, b) = (normalize(a), normalize(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

fn open_location(ctx: &Invocation, path: &str, pos: Position) -> Result<(), Error> {
    let range = EditorRange::new(pos, pos);
    // Same document: scroll and select in the focused editor instead of
    // reopening it.
    if let Some(editor) = ctx.editor() {
        if same_path(&editor.path(), path) {
            editor.reveal(range)?;
            editor.set_selections(&[range])?;
            return Ok(());
        }
    }
    openidea_plugin::host::open_editor(path, Some(range))
}

fn expand_snippet(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        if let Some(open) = tail.strip_prefix('{') {
            if let Some(end) = open.find('}') {
                let inner = &open[..end];
                if let Some((_, def)) = inner.split_once(':') {
                    out.push_str(def);
                } else if let Some((_, def)) = inner.split_once('|') {
                    out.push_str(def);
                }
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

fn arg_kind(arg: Option<&str>, key: &str, default: &str) -> String {
    let raw = arg.unwrap_or("").trim();
    if raw.is_empty() {
        return default.to_string();
    }
    if raw.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                return s.to_string();
            }
        }
    }
    raw.split(|c: char| c == ':' || c.is_whitespace()).next().unwrap_or(default).to_string()
}

/// Runs navigation, refactoring and utility commands (options 5-7, 24-25, 28,
/// 34, 38-39).
pub(crate) fn run_action_command(
    id: &str,
    ctx: &Invocation,
    arg: Option<&str>,
) -> Result<Option<String>, Error> {
    match id {
        COMMAND_OPEN_TEMPLATE => {
            let path = arg.ok_or_else(|| Error::Invalid("missing template path".into()))?;
            open_location(ctx, path, Position { line: 0, character: 0 })?;
            Ok(None)
        }
        COMMAND_GO_TO_DECLARATION => {
            let raw = arg.ok_or_else(|| Error::Invalid("missing declaration target".into()))?;
            let value: serde_json::Value =
                serde_json::from_str(raw).map_err(|_| Error::Invalid("invalid declaration target".into()))?;
            let path = value
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| Error::Invalid("missing target path".into()))?;
            let line = value.get("line").and_then(|v| v.as_u64()).unwrap_or(0).min(u32::MAX as u64) as u32;
            let character =
                value.get("character").and_then(|v| v.as_u64()).unwrap_or(0).min(u32::MAX as u64) as u32;
            open_location(ctx, path, Position { line, character })?;
            Ok(None)
        }
        COMMAND_FORMAT => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let cfg = Config::load_for(&editor.path());
            let options = FormatOptions { tab_size: 4, insert_spaces: true };
            let edits = format_edits_full(
                &doc.text,
                None,
                &options,
                if cfg.source == "settings" || cfg.print_width != 80 { cfg.print_width } else { effective_print_width() },
                if cfg.indent_size > 0 { cfg.indent_size } else { effective_indent_size() },
                if cfg.blank_lines_after_macro > 0 { cfg.blank_lines_after_macro } else { blank_lines_after_macro() },
                cfg.use_tabs,
            );
            if !edits.is_empty() {
                editor.apply_edits(doc.version, &edits)?;
            }
            Ok(None)
        }
        COMMAND_CHECK => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let cfg = Config::load_for(&editor.path());
            let problems = problems_in_cfg(&editor.path(), &doc.text, &cfg);
            let msg = if problems.is_empty() {
                cfg.t("FreeMarker: 未发现问题", "FreeMarker: no problems").to_string()
            } else {
                let first = localize_diagnostic(cfg.lang, problems[0].code, &problems[0].message);
                cfg.t_owned(
                    format!("FreeMarker: {} 个问题（{}）", problems.len(), first),
                    format!("FreeMarker: {} problem(s) ({})", problems.len(), first),
                )
            };
            Ok(Some(msg))
        }
        COMMAND_WRAP_SELECTION => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let sel = editor
                .selections()?
                .into_iter()
                .next()
                .ok_or_else(|| Error::Invalid("no selection".into()))?;
            let a = offset(&doc.text, sel.start).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let b = offset(&doc.text, sel.end).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let kind = arg_kind(arg, "kind", "if");
            let cfg = Config::load_for(&editor.path());
            let (zh, en, edits) =
                wrap_selection(&doc.text, a.min(b)..a.max(b), &kind).ok_or_else(|| Error::Invalid("cannot wrap selection".into()))?;
            editor.apply_edits(doc.version, &edits)?;
            Ok(Some(cfg.lang.pick_owned(zh, en)))
        }
        COMMAND_EXTRACT_ASSIGN => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let sel = editor
                .selections()?
                .into_iter()
                .next()
                .ok_or_else(|| Error::Invalid("no selection".into()))?;
            let a = offset(&doc.text, sel.start).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let b = offset(&doc.text, sel.end).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let name = arg_kind(arg, "name", "extracted");
            if !valid_name(&name) {
                return Err(Error::Invalid("invalid variable name".into()));
            }
            let edits = extract_to_assign(&doc.text, a.min(b)..a.max(b), &name)
                .ok_or_else(|| Error::Invalid("cannot extract selection".into()))?;
            editor.apply_edits(doc.version, &edits)?;
            Ok(None)
        }
        COMMAND_EXTRACT_MACRO => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let sel = editor
                .selections()?
                .into_iter()
                .next()
                .ok_or_else(|| Error::Invalid("no selection".into()))?;
            let a = offset(&doc.text, sel.start).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let b = offset(&doc.text, sel.end).ok_or_else(|| Error::Invalid("invalid selection".into()))?;
            let name = arg_kind(arg, "name", "extracted");
            if !valid_name(&name) {
                return Err(Error::Invalid("invalid macro name".into()));
            }
            let edits = extract_to_macro(&doc.text, a.min(b)..a.max(b), &name)
                .ok_or_else(|| Error::Invalid("cannot extract selection".into()))?;
            editor.apply_edits(doc.version, &edits)?;
            Ok(None)
        }
        COMMAND_INLINE => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let caret = editor
                .selections()?
                .into_iter()
                .next()
                .and_then(|r| offset(&doc.text, r.start))
                .unwrap_or(0);
            let (name, edits) =
                inline_assign_at(&doc.text, caret).ok_or_else(|| Error::Invalid("no inlineable assignment".into()))?;
            editor.apply_edits(doc.version, &edits)?;
            Ok(Some(name))
        }
        COMMAND_CONVERT_INCLUDE_IMPORT => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let caret = editor
                .selections()?
                .into_iter()
                .next()
                .and_then(|r| offset(&doc.text, r.start))
                .unwrap_or(0);
            let cfg = Config::load_for(&editor.path());
            let (zh, en, edits) = convert_include_import(&doc.text, caret)
                .ok_or_else(|| Error::Invalid("no include/import tag under caret".into()))?;
            editor.apply_edits(doc.version, &edits)?;
            Ok(Some(cfg.lang.pick_owned(zh, en)))
        }
        COMMAND_GENERATE_DOC_COMMENT => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let caret = editor
                .selections()?
                .into_iter()
                .next()
                .and_then(|r| offset(&doc.text, r.start))
                .unwrap_or(0);
            let cfg = Config::load_for(&editor.path());
            let (title, edit) =
                doc_comment_edit(&doc.text, caret, cfg.lang).ok_or_else(|| Error::Invalid("no macro or function declaration".into()))?;
            editor.apply_edits(doc.version, &[edit])?;
            Ok(Some(title))
        }
        COMMAND_OPEN_DOCS => {
            open_reference_tab()?;
            Ok(None)
        }
        COMMAND_INSERT_EXAMPLE => {
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let caret = editor
                .selections()?
                .into_iter()
                .next()
                .and_then(|r| offset(&doc.text, r.start))
                .unwrap_or(doc.text.len());
            let label = arg.unwrap_or("if").trim();
            let body = SNIPPETS
                .iter()
                .find(|(name, _)| *name == label)
                .or_else(|| SNIPPETS.iter().find(|(name, _)| name.contains(label)))
                .map(|(_, b)| *b)
                .unwrap_or("<#if condition>\n    \n</#if>");
            let text = expand_snippet(body);
            let edit = TextEdit {
                range: EditorRange::new(position(&doc.text, caret), position(&doc.text, caret)),
                text,
            };
            editor.apply_edits(doc.version, &[edit])?;
            Ok(None)
        }
        COMMAND_CREATE_TEMPLATE => {
            let raw = arg.unwrap_or("").trim();
            if raw.is_empty() {
                return Err(Error::Invalid("missing template path".into()));
            }
            let rel = if raw.starts_with('{') {
                serde_json::from_str::<serde_json::Value>(raw)
                    .ok()
                    .and_then(|v| v.get("path").and_then(|x| x.as_str()).map(str::to_string))
                    .unwrap_or_default()
            } else {
                raw.to_string()
            };
            if rel.is_empty() {
                return Err(Error::Invalid("missing template path".into()));
            }
            let editor = ctx.editor();
            let base = editor
                .as_ref()
                .and_then(|e| parent_dir(&e.path()).map(|d| d.replace('\\', "/")));
            let project = ctx
                .project()
                .or_else(|| editor.as_ref().and_then(|e| project_of(&e.path())))
                .or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()))
                .ok_or_else(|| Error::Invalid("no open project".into()))?;
            let abs = if raw_abs(&rel) {
                normalize_rel_path(&rel)
            } else {
                let root = project.root().unwrap_or_default().replace('\\', "/");
                let dir = base.or_else(|| Some(root)).unwrap_or_default();
                join_path(&dir, &rel)
            };
            if project.exists(&abs) == Ok(true) {
                return Err(Error::Invalid("template already exists".into()));
            }
            let stem = rel.rsplit('/').next().unwrap_or(&rel).split('.').next().unwrap_or(&rel);
            let skeleton = format!("<#-- {stem} -->\n");
            project.write_file(&abs, &skeleton)?;
            invalidate_workspace_cache();
            Ok(Some(abs))
        }
        COMMAND_EXTRACT_MACRO_FILE => {
            let name = arg_kind(arg, "name", "");
            if !valid_name(&name) {
                return Err(Error::Invalid("missing macro name".into()));
            }
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let doc = editor.document()?;
            let (abs, content, edits) = extract_macro_file_plan(&editor.path(), &doc.text, &name)
                .ok_or_else(|| Error::Invalid("macro not found".into()))?;
            let project = ctx
                .project()
                .or_else(|| project_of(&editor.path()))
                .or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()))
                .ok_or_else(|| Error::Invalid("no open project".into()))?;
            project.write_file(&abs, &content)?;
            if !edits.is_empty() {
                editor.apply_edits(doc.version, &edits)?;
            }
            invalidate_workspace_cache();
            Ok(Some(abs))
        }
        COMMAND_RENAME_TEMPLATE => {
            let raw = arg.unwrap_or("").trim();
            let new_name = if raw.starts_with('{') {
                serde_json::from_str::<serde_json::Value>(raw)
                    .ok()
                    .and_then(|v| v.get("newPath").or_else(|| v.get("path")).and_then(|x| x.as_str()).map(str::to_string))
                    .unwrap_or_default()
            } else {
                raw.to_string()
            };
            if new_name.is_empty() {
                return Err(Error::Invalid("missing new template path".into()));
            }
            let editor = ctx.editor().ok_or_else(|| Error::Invalid("no active editor".into()))?;
            let old_abs = editor.path();
            let project = ctx
                .project()
                .or_else(|| project_of(&old_abs))
                .or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()))
                .ok_or_else(|| Error::Invalid("no open project".into()))?;
            let new_abs = if raw_abs(&new_name) {
                normalize_rel_path(&new_name)
            } else {
                let dir = parent_dir(&old_abs).map(|d| d.replace('\\', "/")).unwrap_or_default();
                join_path(&dir, &new_name)
            };
            let old_text = project.read_file(&old_abs).unwrap_or_default();
            let ws = Workspace::load(&project, 200);
            let mut dynamic = 0usize;
            for f in ws.files.iter() {
                let (tags, comments) = &*cached_tags(&f.text);
                for tag in tags.iter() {
                    if tag.closing || in_comment(tag.range.start, comments) {
                        continue;
                    }
                    if matches!(tag.name.as_str(), "include" | "import" | "namespace") {
                        if let Some(a) = &tag.argument {
                            let raw_arg = f.text[a.clone()].trim_start();
                            if !raw_arg.starts_with('"') && !raw_arg.starts_with('\'') {
                                dynamic += 1;
                            }
                        }
                    }
                }
            }
            if path_key(&old_abs) != path_key(&new_abs) {
                project.write_file(&new_abs, &old_text)?;
                let _ = rename_template_files(&project, &old_abs, &new_abs)?;
                invalidate_workspace_cache();
            }
            let cfg = Config::load();
            Ok(Some(cfg.t_owned(
                format!("已重命名模板 `{new_name}`；{} 个动态路径需手动检查", dynamic),
                format!("Renamed template to `{new_name}`; {dynamic} dynamic path(s) need manual review"),
            )))
        }
        _ => Err(Error::NotFound(format!("unknown command {id}"))),
    }
}

fn raw_abs(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/') || p.starts_with('\\') || (b.len() >= 3 && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\'))
}
