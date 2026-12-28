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

/// JSON argument consumed by `go-to-declaration`.
fn location_argument(path: &str, line: u32, character: u32) -> String {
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

/// Gutter actions on macro call lines: clicking the navigate icon jumps to the
/// macro declaration.
pub(crate) fn macro_call_gutter_actions(doc: &Document) -> Vec<GutterAction> {
    if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
        return Vec::new();
    }
    macro_call_targets(doc)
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
        let mut out = Vec::new();
        for refr in scan_template_refs(text).iter() {
            let Some((abs, _)) = read_template(&doc.path, &refr.path) else { continue };
            let (start_line, end_line) = line_span(&line_starts, &refr.tag);
            out.push(HoverAction {
                line: start_line,
                start_line,
                end_line,
                icon: Some("navigate".into()),
                label: "Open template".into(),
                tooltip: Some(format!("Open template `{}`", refr.path)),
                command: COMMAND_OPEN_TEMPLATE.into(),
                argument: Some(abs),
            });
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

/// Runs the navigation commands used by hover and gutter actions.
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
        _ => Err(Error::NotFound(format!("unknown command {id}"))),
    }
}
