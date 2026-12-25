#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Rename (plugin API 1.21) and file actions ------------------------------------

use openidea_plugin::file_actions::{FileAction, FileOperation, FileActions};
use openidea_plugin::providers::PrepareRename;
use openidea_plugin::RenameProvider;

/// Whether every byte of `name` can appear in an identifier.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_ident) && !name.as_bytes()[0].is_ascii_digit()
}

/// Edits replacing every whole-word occurrence of `name` in `text` that is not
/// a member access (not preceded by `.`) and not already the new name.
pub(crate) fn rename_word_edits(text: &str, name: &str, new_name: &str) -> Vec<TextEdit> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(name) {
        let at = from + pos;
        from = at + name.len();
        let end = at + name.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        let boundary_after = end == b.len() || !is_ident(b[end]);
        if !boundary_before || !boundary_after {
            continue;
        }
        if at > 0 && b[at - 1] == b'.' {
            continue; // member access `x.name`, not this symbol
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        });
    }
    out
}

/// Edits replacing every `alias.` member-access prefix with `new_alias.`.
pub(crate) fn rename_alias_edits(text: &str, alias: &str, new_alias: &str, skip: Range<usize>) -> Vec<TextEdit> {
    let b = text.as_bytes();
    let pat = format!("{alias}.");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(&pat) {
        let at = from + pos;
        from = at + pat.len();
        let end = at + alias.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        if !boundary_before || (skip.start <= at && at < skip.end) {
            continue;
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_alias.to_string(),
        });
    }
    out
}

impl RenameProvider for FreeMarker {
    /// Names a renameable symbol at `at`: a macro/function/assignment declared
    /// here, a macro call site, an import alias, or a namespace member.
    fn prepare_rename(&mut self, doc: &Document, at: Position) -> Option<PrepareRename> {
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
            return None;
        }
        let offset_at = offset(&doc.text, at)?;
        let (start, end) = word_at(&doc.text, offset_at)?;
        let name = &doc.text[start..end];
        if !valid_name(name) {
            return None;
        }
        let before = &doc.text[..start];
        if before.ends_with('?') || before.ends_with("<#") || before.ends_with("</#") {
            return None; // built-ins and directives are not renameable
        }
        if before.ends_with('.') {
            // `ns.member`: the member lives in the imported template.
            let head = &before[..before.len() - 1];
            let (a0, a1) = word_at(head, head.len())?;
            let alias = &head[a0..a1];
            let path = alias_to_path(&doc.text, alias)?;
            let (_, lib) = read_template(&doc.path, &path)?;
            find_decl_header(&lib, name)?;
        } else if find_decl_header(&doc.text, name).is_none() && alias_to_path(&doc.text, name).is_none() {
            return None;
        }
        let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
        Some(PrepareRename { range, placeholder: Some(name.to_string()) })
    }

    /// Cross-file rename: a same-document symbol renames every whole-word
    /// occurrence here; an import alias renames the directive and every
    /// `alias.` use; a namespace member renames the declaration, its call
    /// sites in the imported template, and every `ns.member` use here.
    fn rename(&mut self, doc: &Document, at: Position, new_name: &str) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        if doc.language != "freemarker" || doc.text.len() > MAX_INTERACTIVE_BYTES {
            return Ok(Vec::new());
        }
        if !valid_name(new_name) {
            return Err(Error::Invalid(format!("`{new_name}` 不是合法的 FreeMarker 标识符")));
        }
        let Some(offset_at) = offset(&doc.text, at) else { return Ok(Vec::new()) };
        let Some((start, end)) = word_at(&doc.text, offset_at) else { return Ok(Vec::new()) };
        let name = doc.text[start..end].to_string();
        if name == new_name {
            return Ok(Vec::new());
        }
        let before = &doc.text[..start];

        // `ns.member` — rename inside the imported template and every
        // `ns.member` use in the importing document.
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            let Some((a0, a1)) = word_at(head, head.len()) else { return Ok(Vec::new()) };
            let alias = &head[a0..a1];
            let Some(path) = alias_to_path(&doc.text, alias) else { return Ok(Vec::new()) };
            let Some((abs, lib)) = read_template(&doc.path, &path) else { return Ok(Vec::new()) };
            let lib_edits = rename_word_edits(&lib, &name, new_name);
            if lib_edits.is_empty() {
                return Ok(Vec::new());
            }
            let doc_edits = rename_alias_member_edits(&doc.text, alias, &name, new_name);
            return Ok(vec![(abs, lib_edits), (doc.path.clone(), doc_edits)]);
        }

        // Import alias — rename the directive's alias and all `alias.` uses.
        if find_decl_header(&doc.text, &name).is_none() {
            if let Some((alias_range, tag_range)) = import_alias_range(&doc.text, &name) {
                let mut edits = vec![TextEdit {
                    range: EditorRange::new(position(&doc.text, alias_range.start), position(&doc.text, alias_range.end)),
                    text: new_name.to_string(),
                }];
                edits.extend(rename_alias_edits(&doc.text, &name, new_name, tag_range));
                return Ok(vec![(doc.path.clone(), edits)]);
            }
        }

        // Same-document symbol: every whole-word occurrence.
        let edits = rename_word_edits(&doc.text, &name, new_name);
        Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] })
    }
}

/// Edits replacing every `alias.member` occurrence with `alias.new_name`.
pub(crate) fn rename_alias_member_edits(text: &str, alias: &str, member: &str, new_member: &str) -> Vec<TextEdit> {
    let pat = format!("{alias}.{member}");
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(&pat) {
        let at = from + pos;
        from = at + pat.len();
        let member_start = at + alias.len() + 1;
        let member_end = member_start + member.len();
        let boundary_before = at == 0 || !is_ident(b[at - 1]);
        let boundary_after = member_end == b.len() || !is_ident(b[member_end]);
        if !boundary_before || !boundary_after {
            continue;
        }
        out.push(TextEdit {
            range: EditorRange::new(position(text, member_start), position(text, member_end)),
            text: new_member.to_string(),
        });
    }
    out
}

/// The alias range and whole-tag range of the `<#import ... as alias>`
/// directive that binds `alias`, when this document imports it.
pub(crate) fn import_alias_range(text: &str, alias: &str) -> Option<(Range<usize>, Range<usize>)> {
    scan_template_refs(text).into_iter().find_map(|r| {
        r.alias.and_then(|(a, ar)| (a == alias).then(|| (ar, r.tag)))
    })
}

impl FileActions for FreeMarker {
    /// On a `<#macro name ...>` block header: offer to extract the block into
    /// its own template file. The edits are computed when the user picks the
    /// action, so the file layout is decided then, not when listing.
    fn file_actions(&mut self, doc: &Document, selection: EditorRange) -> Vec<FileAction> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let Some(sel_start) = offset(&doc.text, selection.start) else { return Vec::new() };
        let (tags, comments) = &*cached_tags(&doc.text);
        for tag in tags.iter() {
            if tag.closing || tag.name != "macro" || !tag.range.contains(&sel_start) || in_comment(tag.range.start, &comments) {
                continue;
            }
            let Some(arg) = &tag.argument else { continue };
            let raw = doc.text[arg.clone()].trim_start();
            let name = raw.split(|c: char| c.is_whitespace() || c == '=' || c == '(').next().unwrap_or("");
            if !valid_name(name) {
                continue;
            }
            let Some(block) = block_range(&tags, tag) else { continue };
            return vec![FileAction {
                title: format!("FreeMarker: 提取宏 `{name}` 到独立文件 macros/{name}.ftl"),
                kind: Some("refactor".into()),
                preferred: false,
                operations: Vec::new(),
                edits: Vec::new(),
                open: None,
                data: Some(
                    serde_json::json!({ "name": name, "start": block.start, "end": block.end })
                        .to_string(),
                ),
            }];
        }
        Vec::new()
    }

    /// Creates `macros/<name>.ftl` with the macro block and replaces the block
    /// with `<#import "macros/<name>.ftl">` — without an alias the import
    /// merges into the current namespace, so every `<@name>` call site keeps
    /// working unchanged.
    fn resolve_file_action(&mut self, doc: &Document, action: FileAction) -> Result<FileAction, Error> {
        let Some(data) = &action.data else { return Ok(action) };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { return Ok(action) };
        let (Some(name), Some(s), Some(e)) = (
            v.get("name").and_then(|x| x.as_str()).map(str::to_owned),
            v.get("start").and_then(|x| x.as_u64()).map(|x| x as usize),
            v.get("end").and_then(|x| x.as_u64()).map(|x| x as usize),
        ) else {
            return Ok(action);
        };
        if e > doc.text.len() || s >= e || !valid_name(&name) {
            return Err(Error::Invalid("宏块定位失败，请重试".into()));
        }
        let block_text = doc.text[s..e].trim_end().to_string();
        let rel = format!("macros/{name}.ftl");
        let abs = match parent_dir(&doc.path) {
            Some(dir) => join_path(dir, &rel),
            None => return Err(Error::Invalid("文档不在项目目录内".into())),
        };
        let import = format!("<#import \"{rel}\">");
        let mut action = action;
        action.operations = vec![FileOperation::Create { path: abs.clone(), text: format!("{block_text}\n"), overwrite: false }];
        action.edits = vec![(doc.path.clone(), vec![TextEdit {
            range: EditorRange::new(position(&doc.text, s), position(&doc.text, e)),
            text: import,
        }])];
        action.open = Some(abs);
        action.data = None;
        Ok(action)
    }
}

/// Byte range of the whole block opened by `header` (a `<#macro>` tag),
/// including its closing tag. `None` for self-closing calls.
pub(crate) fn block_range(tags: &[Tag], header: &Tag) -> Option<Range<usize>> {
    let mut depth = 0i32;
    for tag in tags.iter().filter(|t| t.name == "macro" && t.range.start >= header.range.start) {
        if tag.closing {
            depth -= 1;
            if depth == 0 {
                return Some(header.range.start..tag.range.end);
            }
        } else {
            depth += 1;
        }
    }
    None
}

impl InlayHints for FreeMarker {
    fn inlay_hints(&mut self, doc: &Document, range: EditorRange) -> Vec<InlayHint> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        inlay_hints_at(&doc.text, range)
    }
}

impl SemanticTokens for FreeMarker {
    /// Fine-grained token colouring from the hand-written lexer, merged with
    /// the theme's TextMate grammar (semantic wins where they overlap).
    fn semantic_tokens(&mut self, doc: &Document) -> Vec<SemanticToken> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        lex(&doc.text)
            .into_iter()
            .filter_map(|t| {
                let kind = match t.kind {
                    Highlight::Tag | Highlight::Keyword => TokenKind::Keyword,
                    Highlight::Comment => TokenKind::Comment,
                    Highlight::String => TokenKind::String,
                    Highlight::Number => TokenKind::Number,
                    Highlight::Variable => TokenKind::Variable,
                    Highlight::FunctionCall => TokenKind::Function,
                    Highlight::Operator => TokenKind::Operator,
                    _ => return None,
                };
                Some(SemanticToken::new(
                    EditorRange::new(
                        position(&doc.text, t.range.start),
                        position(&doc.text, t.range.end),
                    ),
                    kind,
                ))
            })
            .take(65_536)
            .collect()
    }
}

