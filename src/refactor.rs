#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Selection refactoring: wrap / extract / inline / convert (option 25) -----------

fn indent_lines(block: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    block
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn replace_edit(text: &str, range: Range<usize>, replacement: String) -> TextEdit {
    TextEdit {
        range: EditorRange::new(position(text, range.start), position(text, range.end)),
        text: replacement,
    }
}

/// Wrap the selected block in a directive. Returns `(title_zh, title_en, edits)`.
pub(crate) fn wrap_selection(
    text: &str,
    sel: Range<usize>,
    kind: &str,
) -> Option<(String, String, Vec<TextEdit>)> {
    if sel.start > sel.end || sel.end > text.len() || !text.is_char_boundary(sel.start) || !text.is_char_boundary(sel.end) {
        return None;
    }
    let selected = &text[sel.clone()];
    if selected.trim().is_empty() {
        return None;
    }
    let body = indent_lines(selected, 4);
    let (title_zh, title_en, wrapped) = match kind {
        "if" => (
            "用 <#if> 包裹选区",
            "Wrap selection in <#if>",
            format!("<#if condition>\n{body}\n</#if>"),
        ),
        "compress" => (
            "用 <#compress> 包裹选区",
            "Wrap selection in <#compress>",
            format!("<#compress>\n{body}\n</#compress>"),
        ),
        "escape" => (
            "用 <#escape> 包裹选区",
            "Wrap selection in <#escape>",
            format!("<#escape x as x?html>\n{body}\n</#escape>"),
        ),
        "attempt" => (
            "用 <#attempt>/<#recover> 包裹选区",
            "Wrap selection in <#attempt>/<#recover>",
            format!("<#attempt>\n{body}\n<#recover>\n    \n</#attempt>"),
        ),
        "noautoesc" => (
            "用 <#noautoesc> 包裹选区",
            "Wrap selection in <#noautoesc>",
            format!("<#noautoesc>\n{body}\n</#noautoesc>"),
        ),
        _ => return None,
    };
    Some((title_zh.into(), title_en.into(), vec![replace_edit(text, sel, wrapped)]))
}

/// Extract the selected expression into `<#assign name = expr>` before its line
/// and replace the selection with `name`.
pub(crate) fn extract_to_assign(text: &str, sel: Range<usize>, name: &str) -> Option<Vec<TextEdit>> {
    if !valid_name(name) || sel.start >= sel.end || sel.end > text.len() {
        return None;
    }
    let expr = text[sel.clone()].trim().to_string();
    if expr.is_empty() || expr.contains('\n') {
        return None;
    }
    let line_start = text[..sel.start].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let indent: String = text[line_start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let insert = format!("{indent}<#assign {name} = {expr}>{newline}");
    let mut edits = vec![
        TextEdit {
            range: EditorRange::new(position(text, line_start), position(text, line_start)),
            text: insert,
        },
        replace_edit(text, sel, name.to_string()),
    ];
    edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    Some(edits)
}

/// Extract the selected block into a `<#macro name>` appended to the template
/// and replace the selection with `<@name />`.
pub(crate) fn extract_to_macro(text: &str, sel: Range<usize>, name: &str) -> Option<Vec<TextEdit>> {
    if !valid_name(name) || sel.start >= sel.end || sel.end > text.len() {
        return None;
    }
    let selected = &text[sel.clone()];
    if selected.trim().is_empty() {
        return None;
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let body = indent_lines(selected, 4);
    let def = format!("{newline}{newline}<#macro {name}>{newline}{body}{newline}</#macro>{newline}");
    let end = text.len();
    let mut edits = vec![
        TextEdit {
            range: EditorRange::new(position(text, end), position(text, end)),
            text: def,
        },
        replace_edit(text, sel, format!("<@{name} />")),
    ];
    edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    Some(edits)
}

/// Inline an `<#assign name = value>` at `at`: remove its declaration and
/// replace unshadowed `name` code occurrences with `value`.
pub(crate) fn inline_assign_at(text: &str, at: usize) -> Option<(String, Vec<TextEdit>)> {
    let text_c = clipped(text);
    let (tags, comments) = &*cached_tags(text_c);
    for tag in tags.iter() {
        if tag.closing || tag.name != "assign" || in_comment(tag.range.start, comments) {
            continue;
        }
        if !(tag.range.start <= at && at <= tag.range.end) {
            continue;
        }
        let Some(arg) = &tag.argument else { continue };
        let raw = &text_c[arg.clone()];
        let eq = raw.find('=')?;
        let lhs = raw[..eq].trim();
        if !valid_name(lhs) || raw[eq..].starts_with("==") {
            continue;
        }
        let value = raw[eq + 1..].trim();
        if value.is_empty() {
            continue;
        }
        let name = lhs.to_string();
        let mut edits: Vec<TextEdit> = Vec::new();
        // Remove the whole assignment line when it stands alone on its line.
        let line_start = text_c[..tag.range.start].rfind('\n').map(|n| n + 1).unwrap_or(0);
        let after = tag.range.end;
        let line_end = text_c[after..].find('\n').map(|n| after + n + 1).unwrap_or(text_c.len());
        let prefix_blank = text_c[line_start..tag.range.start].trim().is_empty();
        let suffix_blank = text_c[after..line_end].trim().is_empty();
        let decl_range = if prefix_blank && suffix_blank {
            line_start..line_end
        } else {
            tag.range.clone()
        };
        edits.push(replace_edit(text_c, decl_range.clone(), String::new()));
        for (s, e) in code_word_occurrences(text_c, &name) {
            if s >= decl_range.start && s < decl_range.end {
                continue;
            }
            // Do not rewrite named-argument keys or member accesses.
            if text_c[..s].trim_end().ends_with('.') || text_c[..s].trim_end().ends_with('?') {
                continue;
            }
            if text_c.as_bytes().get(e) == Some(&b'=') && text_c.as_bytes().get(e + 1) != Some(&b'=') {
                continue;
            }
            // Skip where a narrower binding shadows the name.
            let bindings = all_scope_bindings(text_c);
            if let Some(b) = innermost_binding_at(&bindings, &name, s) {
                let nr = &b.binding.name_range;
                if !(nr.start >= decl_range.start && nr.end <= decl_range.end) {
                    continue;
                }
            }
            edits.push(replace_edit(text_c, s..e, value.to_string()));
        }
        edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
        if edits.len() <= 1 {
            return None;
        }
        return Some((name, edits));
    }
    None
}

/// Convert `<#include "x">` ↔ `<#import "x" as alias>` at the tag under `at`.
pub(crate) fn convert_include_import(text: &str, at: usize) -> Option<(String, String, Vec<TextEdit>)> {
    let text_c = clipped(text);
    let (tags, comments) = &*cached_tags(text_c);
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        if !(tag.range.start <= at && at <= tag.range.end) {
            continue;
        }
        let raw = tag.argument.as_ref().map(|a| text_c[a.clone()].trim()).unwrap_or("");
        let quote = raw.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let lit_end = raw[1..].find(quote)?;
        let path = &raw[1..1 + lit_end];
        match tag.name.as_str() {
            "include" => {
                let alias = alias_for_template(path);
                let replacement = format!("<#import {quote}{path}{quote} as {alias}>");
                return Some((
                    format!("将 <#include> 转换为 <#import ... as {alias}>"),
                    format!("Convert <#include> to <#import ... as {alias}>"),
                    vec![replace_edit(text_c, tag.range.clone(), replacement)],
                ));
            }
            "import" => {
                let replacement = format!("<#include {quote}{path}{quote}>");
                return Some((
                    "将 <#import> 转换为 <#include>".into(),
                    "Convert <#import> to <#include>".into(),
                    vec![replace_edit(text_c, tag.range.clone(), replacement)],
                ));
            }
            _ => continue,
        }
    }
    None
}

/// Code-action edit generating a `<#-- ... -->` documentation comment above the
/// macro/function declaration under `at` (option 28).
pub(crate) fn doc_comment_edit(text: &str, at: usize, lang: Lang) -> Option<(String, TextEdit)> {
    let text_c = clipped(text);
    let (tags, comments) = &*cached_tags(text_c);
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
            continue;
        }
        let decl = tag_decl_name_range(text_c, tag)?;
        if !(tag.range.start <= at && at <= tag.range.end) {
            continue;
        }
        let name = text_c[decl.clone()].to_string();
        if !valid_name(&name) {
            continue;
        }
        let params = param_ranges(text_c, tag).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        let skeleton = doc_comment_skeleton(&tag.name, &name, &params, lang);
        let edit = TextEdit {
            range: EditorRange::new(position(text_c, tag.range.start), position(text_c, tag.range.start)),
            text: skeleton,
        };
        let (zh, en) = (
            format!("为 `{name}` 生成文档注释"),
            format!("Generate doc comment for `{name}`"),
        );
        return Some((lang.pick_owned(zh, en), edit));
    }
    None
}

/// True when the range spans more than whitespace (a real selection).
pub(crate) fn has_selection(text: &str, sel: &Range<usize>) -> bool {
    sel.start < sel.end
        && sel.end <= text.len()
        && !text[sel.clone()].trim().is_empty()
}

/// Surrounding `if`/`attempt`/... hint for the directive under the cursor.
pub(crate) fn directive_hint(text: &str, at: usize, lang: Lang) -> Option<String> {
    let text_c = clipped(text);
    let (tags, comments) = &*cached_tags(text_c);
    for tag in tags.iter() {
        if in_comment(tag.range.start, comments) || !(tag.range.start <= at && at <= tag.range.end) {
            continue;
        }
        let hint = match tag.name.as_str() {
            "include" => lang.pick(
                "提示：需要宏时可用 `<#import \"…\" as ns>` 导入命名空间并调用 `<@ns.macro>`。",
                "Hint: to use macros, import the template with `<#import \"…\" as ns>` and call `<@ns.macro>`.",
            ),
            "import" => lang.pick(
                "提示：`<#import>` 导入模板的宏/函数；只需要内联文本时可用 `<#include>`。",
                "Hint: `<#import>` exposes the template's macros/functions; use `<#include>` to inline its output.",
            ),
            _ => continue,
        };
        return Some(hint.to_string());
    }
    None
}
