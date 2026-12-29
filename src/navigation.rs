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

/// Whether `at` falls inside one of the ordered, non-overlapping `ranges`.
fn covered_by<T>(items: &[T], range_of: impl Fn(&T) -> Range<usize>, at: usize) -> bool {
    let i = items.partition_point(|it| range_of(it).start <= at);
    i > 0 && at < range_of(&items[i - 1]).end
}

/// Byte ranges where identifier renames / references apply: directive tags
/// (`<#...>`, `</#...>`), macro call tags (`<@...>`, `</@...>`) and
/// interpolations (`${...}`, `#{...}`). Comments and plain template text are
/// excluded.
pub(crate) fn code_regions(text: &str) -> Vec<Range<usize>> {
    let (tags, comments) = &*cached_tags(text);
    let interps = cached_interps(text);
    let mut regions: Vec<Range<usize>> = Vec::new();
    for tag in tags.iter() {
        if tag.range.end <= text.len() {
            regions.push(tag.range.clone());
        }
    }
    for interp in interps.iter() {
        if !in_comment(interp.range.start, comments) && interp.range.end <= text.len() {
            regions.push(interp.range.clone());
        }
    }
    // Interpolations nested inside string literals: only the `${...}` /
    // `#{...}` body is code; the surrounding literal stays plain text.
    for si in string_interpolations(text) {
        if !in_comment(si.range.start, comments)
            && si.body.start < si.body.end
            && si.body.end <= text.len()
            && text.is_char_boundary(si.body.start)
            && text.is_char_boundary(si.body.end)
        {
            regions.push(si.body.clone());
        }
    }
    // Macro call tags from the cached call scanner. Calls never live inside a
    // directive tag or interpolation, so those (e.g. `<@box/>` inside a
    // string literal of `<#assign>`) are skipped.
    for call in cached_calls(text, comments).iter() {
        let ns_len = call.ns.as_ref().map_or(0, |ns| ns.len() + 1);
        let start = call.name_range.start.saturating_sub(2 + ns_len);
        if covered_by(&tags, |t| t.range.clone(), start) || covered_by(&interps, |x| x.range.clone(), start) {
            continue;
        }
        let end = call.arg.as_ref().map_or(call.name_range.end, |a| a.end);
        regions.push(start..end.min(text.len()));
    }
    // Closing macro tags `</@name>` are not call sites; find them directly.
    let mut from = 0;
    while let Some(pos) = text[from..].find("</@") {
        let at = from + pos;
        from = at + 3;
        if in_comment(at, comments)
            || covered_by(&tags, |t| t.range.clone(), at)
            || covered_by(&interps, |x| x.range.clone(), at)
        {
            continue;
        }
        let end = find_close(text, at + 3, b'>').map(|e| e + 1).unwrap_or(text.len());
        regions.push(at..end.min(text.len()));
        from = end.max(at + 3);
    }
    regions.sort_by_key(|r| r.start);
    regions
}

/// Every whole-word occurrence of `name` that is real code: inside directive
/// tags, macro call tags or interpolations, outside string literals and
/// comments. Member accesses (`x.name`) are included; callers decide what to
/// keep.
pub(crate) fn code_word_occurrences(text: &str, name: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if name.is_empty() || !name.is_ascii() {
        return out;
    }
    let nb = name.as_bytes();
    let b = text.as_bytes();
    for region in code_regions(text) {
        let end = region.end.min(b.len());
        let mut quote = 0u8;
        let mut i = region.start;
        while i < end {
            let c = b[i];
            if quote != 0 {
                if c == b'\\' {
                    i = (i + 2).min(end);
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
            if i + nb.len() <= end
                && &b[i..i + nb.len()] == nb
                && (i == 0 || !is_ident(b[i - 1]))
                && (i + nb.len() == b.len() || !is_ident(b[i + nb.len()]))
            {
                out.push((i, i + nb.len()));
                i += nb.len();
                continue;
            }
            i += 1;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Edits replacing every whole-word `name` in real code that is not a member
/// access (not preceded by `.`). Comments, string literals and plain template
/// text are left untouched.
pub(crate) fn rename_word_edits(text: &str, name: &str, new_name: &str) -> Vec<TextEdit> {
    let b = text.as_bytes();
    code_word_occurrences(text, name)
        .into_iter()
        .filter(|(at, _)| !(*at > 0 && b[at - 1] == b'.'))
        .map(|(at, end)| TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        })
        .collect()
}

/// Edits replacing every `alias.` member-access prefix with `new_alias.`
/// inside real code (not comments, strings or plain text).
pub(crate) fn rename_alias_edits(text: &str, alias: &str, new_alias: &str, skip: Range<usize>) -> Vec<TextEdit> {
    let b = text.as_bytes();
    code_word_occurrences(text, alias)
        .into_iter()
        .filter(|(at, end)| {
            b.get(*end) == Some(&b'.')
                && !(*at > 0 && b[at - 1] == b'.')
                && !(skip.start <= *at && *at < skip.end)
        })
        .map(|(at, end)| TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_alias.to_string(),
        })
        .collect()
}

fn is_tag_decl_name_range(text: &str, start: usize, end: usize) -> bool {
    let (tags, _) = &*cached_tags(text);
    tags.iter().any(|t| {
        tag_decl_name_range(text, t).is_some_and(|r| r.start == start && r.end == end)
    })
}

impl RenameProvider for FreeMarker {
    /// Names a renameable symbol at `at`: a macro/function/assignment declared
    /// here, a loop variable or parameter, a macro call site, an import alias,
    /// or a namespace member.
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
        // Only identifiers in real code (tags, calls, interpolations) are
        // renameable; comments, strings and plain template text are not.
        if !code_word_occurrences(&doc.text, name).iter().any(|(s, e)| *s == start && *e == end) {
            return None;
        }
        // Lambda/arrow-function parameters are scoped to their arrow body.
        if let Some(p) = lambda_param_decl_at(&doc.text, offset_at).or_else(|| {
            lambda_param_at(&doc.text, offset_at).filter(|p| p.name == name && p.scope.start <= start)
        }) {
            if p.name == name {
                let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
                return Some(PrepareRename { range, placeholder: Some(p.name) });
            }
        }
        if before.ends_with('.') {
            // `ns.member`: the member lives in the imported template.
            let head = &before[..before.len() - 1];
            let (a0, a1) = word_at(head, head.len())?;
            let alias = &head[a0..a1];
            let path = alias_to_path(&doc.text, alias)?;
            let (_, lib) = read_template(&doc.path, &path)?;
            find_decl_header(&lib, name)?;
        } else if macro_param_for_named_arg(&doc.text, start, end).is_none()
            && (is_macro_call_name(&doc.text, start)
                || is_tag_decl_name_range(&doc.text, start, end)
                || !scope_bindings_at(&doc.text, offset_at).iter().any(|b| b.name == name))
            && find_decl_header(&doc.text, name).is_none()
            && import_alias_range(&doc.text, name).is_none()
        {
            return None;
        }
        let range = EditorRange::new(position(&doc.text, start), position(&doc.text, end));
        Some(PrepareRename { range, placeholder: Some(name.to_string()) })
    }

    /// Cross-file rename: loop variables and macro/function parameters rename
    /// only inside their block (updating named arguments for macro
    /// parameters); document declarations skip occurrences shadowed by a local
    /// binding; an import alias renames the directive and every `alias.` use;
    /// a namespace member renames inside the imported template and every
    /// `ns.member` use here.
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
        if !code_word_occurrences(&doc.text, &name).iter().any(|(s, e)| *s == start && *e == end) {
            return Ok(Vec::new());
        }
        let before = &doc.text[..start];
        if before.ends_with('?') || before.ends_with("<#") || before.ends_with("</#") {
            return Ok(Vec::new());
        }

        // `ns.member` — rename inside the declaring template and every
        // `ns.member` use across importers in the workspace.
        if before.ends_with('.') {
            let head = &before[..before.len() - 1];
            let Some((a0, a1)) = word_at(head, head.len()) else { return Ok(Vec::new()) };
            let alias = &head[a0..a1];
            if let Some(edits) = cross_project_member_rename(&doc.path, &doc.text, alias, &name, new_name) {
                return Ok(edits);
            }
            let Some(path) = alias_to_path(&doc.text, alias) else { return Ok(Vec::new()) };
            let Some((abs, lib)) = read_template(&doc.path, &path) else { return Ok(Vec::new()) };
            let lib_edits = rename_word_edits(&lib, &name, new_name);
            if lib_edits.is_empty() {
                return Ok(Vec::new());
            }
            let doc_edits = rename_alias_member_edits(&doc.text, alias, &name, new_name);
            return Ok(vec![(abs, lib_edits), (doc.path.clone(), doc_edits)]);
        }

        // Lambda/arrow parameter: rename only inside its arrow body, with
        // shadowing-aware occurrence collection (option 32).
        if let Some(p) = lambda_param_decl_at(&doc.text, offset_at)
            .or_else(|| lambda_param_at(&doc.text, offset_at).filter(|p| p.name == name))
        {
            if p.name == name {
                let edits = rename_lambda_param_edits(&doc.text, &p, new_name);
                return Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] });
            }
        }

        // A named argument key in a call to a local macro renames that
        // macro's parameter and all of its uses.
        if let Some(param) = macro_param_for_named_arg(&doc.text, start, end) {
            let bindings = all_scope_bindings(&doc.text);
            if let Some(target) = bindings.iter().find(|b| {
                b.binding.header_range.start == param.header_range.start
                    && b.binding.name_range.start == param.name_range.start
            }) {
                let edits = rename_scope_binding_edits(&doc.text, target, &bindings, new_name);
                return Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] });
            }
            return Ok(Vec::new());
        }

        // A loop variable or parameter, unless the caret names a macro call
        // (`<@name>`) or a declaration header (`<#macro name>`).
        if !is_macro_call_name(&doc.text, start) && !is_tag_decl_name_range(&doc.text, start, end) {
            if let Some(binding) = scope_bindings_at(&doc.text, offset_at).into_iter().find(|b| b.name == name) {
                let bindings = all_scope_bindings(&doc.text);
                if let Some(target) = bindings.iter().find(|b| {
                    b.binding.header_range.start == binding.header_range.start
                        && b.binding.name_range.start == binding.name_range.start
                }) {
                    let edits = rename_scope_binding_edits(&doc.text, target, &bindings, new_name);
                    return Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] });
                }
            }
        }

        // A document declaration: renames unshadowed code occurrences.
        if let Some((header_start, header_end)) = find_decl_header(&doc.text, &name) {
            let (tags, _) = &*cached_tags(&doc.text);
            if let Some(tag) = tags
                .iter()
                .find(|t| !t.closing && t.range.start == header_start && t.range.end == header_end)
            {
                if let Some(decl_range) = tag_decl_name_range(&doc.text, tag) {
                    // Macro/function declarations rename across every template
                    // importing this file (alias-aware, shadow-safe); other
                    // declarations stay document-local.
                    if matches!(tag.name.as_str(), "macro" | "function") {
                        if let Some(edits) = cross_project_declaration_rename(
                            &doc.path,
                            &doc.text,
                            &decl_range,
                            tag.name.as_str(),
                            new_name,
                        ) {
                            return Ok(edits);
                        }
                    }
                    let edits = rename_declaration_edits(&doc.text, &decl_range, tag.name.as_str(), new_name);
                    return Ok(if edits.is_empty() { Vec::new() } else { vec![(doc.path.clone(), edits)] });
                }
            }
        }

        // Import alias — rename the directive's alias and all `alias.` uses.
        if let Some((alias_range, tag_range)) = import_alias_range(&doc.text, &name) {
            let mut edits = vec![TextEdit {
                range: EditorRange::new(position(&doc.text, alias_range.start), position(&doc.text, alias_range.end)),
                text: new_name.to_string(),
            }];
            edits.extend(rename_alias_edits(&doc.text, &name, new_name, tag_range));
            return Ok(vec![(doc.path.clone(), edits)]);
        }

        Ok(Vec::new())
    }
}

/// Edits for renaming a macro/function declaration and every alias-qualified
/// reference in importing workspace templates. Shadowed aliases are skipped.
fn workspace_rename_edits(
    ws: &Workspace,
    decl_idx: usize,
    decl_text: &str,
    decl_range: &Range<usize>,
    kind: &str,
    new_name: &str,
    live: Option<(&str, &str)>,
) -> Vec<(String, Vec<TextEdit>)> {
    let old = decl_text[decl_range.clone()].to_string();
    let decl_edits = rename_declaration_edits(decl_text, decl_range, kind, new_name);
    if decl_edits.is_empty() {
        return Vec::new();
    }
    let decl_path = ws.files[decl_idx].path.clone();
    let mut out = vec![(decl_path.clone(), decl_edits)];
    for (idx, f) in ws.files.iter().enumerate() {
        if idx == decl_idx {
            continue;
        }
        let mut aliases: Vec<String> = Vec::new();
        for r in f.refs.iter() {
            if ws.resolve(idx, &r.literal) != Some(decl_idx) {
                continue;
            }
            if let Some(alias) = &r.alias {
                if !aliases.iter().any(|a| a == alias) {
                    aliases.push(alias.clone());
                }
            }
        }
        if aliases.is_empty() {
            continue;
        }
        let live_hit = live.filter(|(p, _)| path_key(p) == path_key(&f.path));
        let text = live_hit.map(|(_, t)| t).unwrap_or(&f.text);
        let mut edits: Vec<TextEdit> = Vec::new();
        for alias in aliases {
            edits.extend(rename_alias_member_edits_shadow_safe(text, &alias, &old, new_name));
        }
        if edits.is_empty() {
            continue;
        }
        edits.sort_by_key(|e| (e.range.start.line, e.range.start.character, e.range.end.line, e.range.end.character));
        edits.dedup_by(|a, b| a.range == b.range);
        let path = live_hit.map(|(p, _)| p.to_string()).unwrap_or_else(|| f.path.clone());
        out.push((path, edits));
    }
    out
}

/// Cross-project rename for a `<#macro>` / `<#function>` declaration in the
/// current template (option 9). Returns `None` when no workspace is available.
pub(crate) fn cross_project_declaration_rename(
    doc_path: &str,
    text: &str,
    decl_range: &Range<usize>,
    kind: &str,
    new_name: &str,
) -> Option<Vec<(String, Vec<TextEdit>)>> {
    let (_, ws) = guarded(|| workspace_for_path(doc_path)).flatten()?;
    let idx = ws.index_of(doc_path)?;
    if decl_range.end > text.len() {
        return None;
    }
    let edits = workspace_rename_edits(&ws, idx, text, decl_range, kind, new_name, Some((doc_path, text)));
    (!edits.is_empty()).then_some(edits)
}

/// Cross-project rename for an `alias.member` use where `alias` imports the
/// declaring template (option 9). Returns `None` when the alias cannot be
/// resolved to a workspace callable declaration.
pub(crate) fn cross_project_member_rename(
    doc_path: &str,
    text: &str,
    alias: &str,
    member: &str,
    new_name: &str,
) -> Option<Vec<(String, Vec<TextEdit>)>> {
    let (_, ws) = guarded(|| workspace_for_path(doc_path)).flatten()?;
    let importer_idx = ws.index_of(doc_path)?;
    let rel = alias_to_path(text, alias)?;
    let decl_idx = ws.resolve(importer_idx, &rel)?;
    let lib = &ws.files[decl_idx].text;
    let (tags, comments) = &*cached_tags(lib);
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(decl_range) = tag_decl_name_range(lib, tag) else { continue };
        if &lib[decl_range.clone()] == member {
            let decl_text = if decl_idx == importer_idx { text } else { lib.as_str() };
            let edits = workspace_rename_edits(
                &ws,
                decl_idx,
                decl_text,
                &decl_range,
                tag.name.as_str(),
                new_name,
                Some((doc_path, text)),
            );
            return (!edits.is_empty()).then_some(edits);
        }
    }
    None
}

fn rename_alias_member_edits_shadow_safe(text: &str, alias: &str, member: &str, new_member: &str) -> Vec<TextEdit> {
    let bindings = all_scope_bindings(text);
    let b = text.as_bytes();
    let prefix_len = alias.len() + 1;
    code_word_occurrences(text, member)
        .into_iter()
        .filter_map(|(member_start, member_end)| {
            let at = member_start;
            if at < prefix_len
                || b[at - 1] != b'.'
                || &b[at - prefix_len..at - 1] != alias.as_bytes()
                || (at - prefix_len > 0 && is_ident(b[at - prefix_len - 1]))
            {
                return None;
            }
            // A parameter/loop variable named like the alias shadows the import.
            if innermost_binding_at(&bindings, alias, at).is_some() {
                return None;
            }
            Some(TextEdit {
                range: EditorRange::new(position(text, member_start), position(text, member_end)),
                text: new_member.to_string(),
            })
        })
        .collect()
}

/// Edits replacing every `alias.member` occurrence with `alias.new_name`
/// inside real code (not comments, strings or plain text).
pub(crate) fn rename_alias_member_edits(text: &str, alias: &str, member: &str, new_member: &str) -> Vec<TextEdit> {
    let b = text.as_bytes();
    let prefix_len = alias.len() + 1;
    code_word_occurrences(text, member)
        .into_iter()
        .filter(|(member_start, _)| {
            let at = *member_start;
            at >= prefix_len
                && b[at - 1] == b'.'
                && &b[at - prefix_len..at - 1] == alias.as_bytes()
                && (at - prefix_len == 0 || !is_ident(b[at - prefix_len - 1]))
        })
        .map(|(member_start, member_end)| TextEdit {
            range: EditorRange::new(position(text, member_start), position(text, member_end)),
            text: new_member.to_string(),
        })
        .collect()
}

/// The alias range and whole-tag range of the `<#import ... as alias>`
/// directive that binds `alias`, when this document imports it.
pub(crate) fn import_alias_range(text: &str, alias: &str) -> Option<(Range<usize>, Range<usize>)> {
    scan_template_refs(text).iter().find_map(|r| {
        r.alias
            .as_ref()
            .and_then(|(a, ar)| (a == alias).then(|| (ar.clone(), r.tag.clone())))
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

/// Byte range of the whole block opened by `header` (a block directive such
/// as `<#macro>` or `<#list>`), including its matching closing tag. `None`
/// when no closing tag follows.
pub(crate) fn block_range(tags: &[Tag], header: &Tag) -> Option<Range<usize>> {
    if header.closing {
        return None;
    }
    let mut depth = 0i32;
    for tag in tags.iter().filter(|t| t.name == header.name && t.range.start >= header.range.start) {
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

/// Declaration name range of a `<#macro>`, `<#function>`, `<#assign>`,
/// `<#global>` or `<#local>` tag's first argument token.
pub(crate) fn tag_decl_name_range(text: &str, tag: &Tag) -> Option<Range<usize>> {
    if tag.closing || !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local") {
        return None;
    }
    let arg = tag.argument.clone()?;
    let raw = &text[arg.clone()];
    let trimmed = raw.trim_start();
    let lead = raw.len() - trimmed.len();
    let len = trimmed.bytes().take_while(|b| is_ident(*b)).count();
    if len == 0 {
        return None;
    }
    let start = arg.start + lead;
    Some(start..start + len)
}

/// Byte ranges that are structural names rather than variable references:
/// directive keywords, declaration names and import aliases.
fn non_reference_ranges(text: &str) -> Vec<Range<usize>> {
    let (tags, _) = &*cached_tags(text);
    let mut out = Vec::new();
    for tag in tags.iter() {
        out.push(tag.name_range.clone());
        if let Some(r) = tag_decl_name_range(text, tag) {
            out.push(r);
        }
    }
    for refr in scan_template_refs(text).iter() {
        if let Some((_, range)) = &refr.alias {
            out.push(range.clone());
        }
    }
    out
}

/// Whether the identifier ending at `end` is followed by a single `=`
/// (a named argument key, tag attribute or assignment target, not `==`).
fn is_assignment_target(text: &str, end: usize) -> bool {
    let b = text.as_bytes();
    let mut j = end;
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    b.get(j) == Some(&b'=') && b.get(j + 1) != Some(&b'=')
}

fn is_macro_call_name(text: &str, at: usize) -> bool {
    let before = &text[..at];
    before.ends_with("<@") || before.ends_with("</@")
}

/// Whether `text[at..end]` is an expression reference to a variable or
/// parameter rather than a directive keyword, declaration name, built-in,
/// member name or named-argument key. Macro call names (`<@name>`) count only
/// when `call_names` is set.
fn expression_occurrence(
    text: &str,
    at: usize,
    end: usize,
    non_ref: &[Range<usize>],
    call_names: bool,
) -> bool {
    if is_macro_call_name(text, at) {
        return call_names;
    }
    let b = text.as_bytes();
    if at > 0 && matches!(b[at - 1], b'.' | b'?') {
        return false;
    }
    if non_ref.iter().any(|r| r.start < end && at < r.end) {
        return false;
    }
    if is_assignment_target(text, end) {
        return false;
    }
    true
}

/// If `text[start..end]` is the named argument key of a call to a macro
/// declared in this document, return that macro's parameter binding.
pub(crate) fn macro_param_for_named_arg(text: &str, start: usize, end: usize) -> Option<ScopeBinding> {
    if start >= end || end > text.len() {
        return None;
    }
    let name = &text[start..end];
    if !valid_name(name) {
        return None;
    }
    let (tags, comments) = &*cached_tags(text);
    let macro_name = cached_calls(text, comments).iter().find_map(|call| {
        if call.ns.is_some() {
            return None;
        }
        let arg = call.arg.as_ref()?;
        if !(arg.start <= start && end <= arg.end) {
            return None;
        }
        call_attrs(text, arg.clone())
            .into_iter()
            .any(|(attr, r)| attr == name && r.start == start && r.end == end)
            .then(|| call.name.clone())
    })?;
    let (h0, h1) = find_decl_header(text, &macro_name)?;
    let tag = tags
        .iter()
        .find(|t| !t.closing && t.name == "macro" && t.range.start == h0 && t.range.end == h1)?;
    param_ranges(text, tag)
        .into_iter()
        .find(|(p, r)| p == name && r.start != start)
        .map(|(name, name_range)| ScopeBinding {
            name,
            kind: ScopeKind::Param,
            name_range,
            header_range: tag.range.clone(),
            function: false,
        })
}

/// Every code occurrence bound to a loop-variable or parameter declaration:
/// the declaration name, references inside its block that are not shadowed
/// by a nested binding of the same name, and (for macro parameters) named
/// arguments at local calls of that macro.
fn scope_binding_occurrences(
    text: &str,
    target: &ScopedBinding,
    bindings: &[ScopedBinding],
) -> Vec<(usize, usize)> {
    let name = target.binding.name.as_str();
    let non_ref = non_reference_ranges(text);
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for (at, end) in code_word_occurrences(text, name) {
        if at == target.binding.name_range.start && end == target.binding.name_range.end {
            hits.push((at, end));
            continue;
        }
        if !expression_occurrence(text, at, end, &non_ref, false) {
            continue;
        }
        let Some(inner) = innermost_binding_at(bindings, name, at) else { continue };
        if inner.binding.header_range.start == target.binding.header_range.start
            && inner.binding.name_range.start == target.binding.name_range.start
        {
            hits.push((at, end));
        }
    }
    // Named arguments of local macro calls follow a macro parameter.
    if target.binding.kind == ScopeKind::Param && !target.binding.function {
        let (tags, comments) = &*cached_tags(text);
        if let Some(header) = tags.iter().find(|t| {
            !t.closing && t.name == "macro" && t.range.start == target.binding.header_range.start
        }) {
            if let Some(name_range) = tag_decl_name_range(text, header) {
                let macro_name = &text[name_range];
                for call in cached_calls(text, comments).iter() {
                    if call.ns.is_some() || call.name != macro_name {
                        continue;
                    }
                    if let Some(arg) = &call.arg {
                        for (attr, range) in call_attrs(text, arg.clone()) {
                            if attr == name {
                                hits.push((range.start, range.end));
                            }
                        }
                    }
                }
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    hits
}

fn rename_scope_binding_edits(
    text: &str,
    target: &ScopedBinding,
    bindings: &[ScopedBinding],
    new_name: &str,
) -> Vec<TextEdit> {
    scope_binding_occurrences(text, target, bindings)
        .into_iter()
        .map(|(at, end)| TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        })
        .collect()
}

/// Every code occurrence of a `<#macro>`/`<#function>`/`<#assign>`/
/// `<#global>`/`<#local>` declaration: the declaration name plus unshadowed
/// references (and `<@name>` call tags for macros/functions).
fn declaration_occurrences(
    text: &str,
    decl_range: &Range<usize>,
    kind: &str,
) -> Vec<(usize, usize)> {
    let name = &text[decl_range.clone()];
    let (tags, _) = &*cached_tags(text);
    let non_ref = non_reference_ranges(text);
    let bindings = all_scope_bindings(text);
    let call_names = matches!(kind, "macro" | "function");
    // `<#local>` is visible only inside the enclosing macro/function block.
    let local_scope = if kind == "local" {
        tags.iter()
            .filter(|t| {
                !t.closing
                    && matches!(t.name.as_str(), "macro" | "function")
                    && t.range.start < decl_range.start
                    && block_range(tags, t)
                        .is_some_and(|b| b.start <= decl_range.start && decl_range.end <= b.end)
            })
            .max_by_key(|t| t.range.start)
            .and_then(|t| block_range(tags, t))
    } else {
        None
    };
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for (at, end) in code_word_occurrences(text, name) {
        if local_scope.as_ref().is_some_and(|s| !(s.start <= at && end <= s.end)) {
            continue;
        }
        if at == decl_range.start && end == decl_range.end {
            hits.push((at, end));
            continue;
        }
        if !expression_occurrence(text, at, end, &non_ref, call_names) {
            continue;
        }
        if !is_macro_call_name(text, at) && innermost_binding_at(&bindings, name, at).is_some() {
            continue;
        }
        hits.push((at, end));
    }
    hits.sort_unstable();
    hits.dedup();
    hits
}

fn rename_declaration_edits(
    text: &str,
    decl_range: &Range<usize>,
    kind: &str,
    new_name: &str,
) -> Vec<TextEdit> {
    declaration_occurrences(text, decl_range, kind)
        .into_iter()
        .map(|(at, end)| TextEdit {
            range: EditorRange::new(position(text, at), position(text, end)),
            text: new_name.to_string(),
        })
        .collect()
}

/// Ranges to highlight for the identifier `text[start..end]` (caret word):
/// scope-aware for loop variables and macro/function parameters (declaration,
/// unshadowed references and matching named arguments), shadowing-aware for
/// document declarations, alias-aware for import aliases and `ns.member`
/// accesses, and limited to real code occurrences (no comments, strings or
/// plain text). Falls back to matching code occurrences for data-model
/// variables and built-ins.
pub(crate) fn document_highlight_occurrences(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    if start >= end || end > text.len() {
        return Vec::new();
    }
    let name = &text[start..end];
    if name.len() < 2 || !name.is_ascii() || !name.bytes().all(is_ident) {
        return Vec::new();
    }
    let all_code = code_word_occurrences(text, name);
    if !all_code.iter().any(|(s, e)| *s == start && *e == end) {
        return Vec::new();
    }
    let before = &text[..start];
    let bytes = text.as_bytes();
    let mut hits: Vec<(usize, usize)> = Vec::new();

    // Lambda/arrow parameters: declaration + unshadowed occurrences in scope.
    if let Some(p) = lambda_param_decl_at(text, start)
        .or_else(|| lambda_param_at(text, start).filter(|p| p.name == name))
    {
        if p.name == name {
            let scoped: Vec<(usize, usize)> = rename_lambda_param_edits(text, &p, name)
                .into_iter()
                .filter_map(|e| Some((offset(text, e.range.start)?, offset(text, e.range.end)?)))
                .collect();
            if !scoped.is_empty() {
                return scoped;
            }
        }
    }

    if before.ends_with('?') {
        hits = all_code
            .iter()
            .copied()
            .filter(|(at, _)| *at > 0 && bytes[at - 1] == b'?')
            .collect();
    } else if before.ends_with('.') {
        // Member access `ns.member` on an import alias: highlight uses of the
        // same alias and member.
        let head = &before[..before.len() - 1];
        if let Some((a0, a1)) = word_at(head, head.len()) {
            let alias = &head[a0..a1];
            if alias_to_path(text, alias).is_some() {
                let prefix = format!("{alias}.");
                hits = all_code
                    .iter()
                    .copied()
                    .filter(|(at, _)| text[..*at].ends_with(&prefix))
                    .collect();
            }
        }
        if hits.is_empty() {
            hits = all_code
                .iter()
                .copied()
                .filter(|(at, _)| *at > 0 && bytes[at - 1] == b'.')
                .collect();
        }
    } else if let Some(param) = macro_param_for_named_arg(text, start, end) {
        let bindings = all_scope_bindings(text);
        if let Some(target) = bindings.iter().find(|b| {
            b.binding.header_range.start == param.header_range.start
                && b.binding.name_range.start == param.name_range.start
        }) {
            hits = scope_binding_occurrences(text, target, &bindings);
        }
    } else if !is_macro_call_name(text, start) && !is_tag_decl_name_range(text, start, end) {
        if let Some(binding) = scope_bindings_at(text, start).into_iter().find(|b| b.name == name) {
            let bindings = all_scope_bindings(text);
            if let Some(target) = bindings.iter().find(|b| {
                b.binding.header_range.start == binding.header_range.start
                    && b.binding.name_range.start == binding.name_range.start
            }) {
                hits = scope_binding_occurrences(text, target, &bindings);
            }
        }
    }

    if hits.is_empty() {
        if let Some((alias_range, tag_range)) = import_alias_range(text, name) {
            hits.push((alias_range.start, alias_range.end));
            for (at, end) in &all_code {
                if *at == alias_range.start && *end == alias_range.end {
                    continue;
                }
                if bytes.get(*end) == Some(&b'.')
                    && !(*at > 0 && bytes[at - 1] == b'.')
                    && !(tag_range.start <= *at && *at < tag_range.end)
                {
                    hits.push((*at, *end));
                }
            }
        }
    }

    if hits.is_empty() {
        if let Some((header_start, header_end)) = find_decl_header(text, name) {
            let (tags, _) = &*cached_tags(text);
            if let Some(tag) = tags
                .iter()
                .find(|t| !t.closing && t.range.start == header_start && t.range.end == header_end)
            {
                if let Some(decl_range) = tag_decl_name_range(text, tag) {
                    hits = declaration_occurrences(text, &decl_range, tag.name.as_str());
                }
            }
        }
    }

    if hits.is_empty() {
        let non_ref = non_reference_ranges(text);
        let bindings = all_scope_bindings(text);
        hits = all_code
            .into_iter()
            .filter(|(at, end)| {
                expression_occurrence(text, *at, *end, &non_ref, false)
                    && innermost_binding_at(&bindings, name, *at).is_none()
            })
            .collect();
    }

    hits.sort_unstable();
    hits.dedup();
    hits.truncate(1000);
    hits
}

impl InlayHints for FreeMarker {
    fn inlay_hints(&mut self, doc: &Document, range: EditorRange) -> Vec<InlayHint> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        inlay_hints_with(Some(&doc.path), &doc.text, range)
    }
}

impl SemanticTokens for FreeMarker {
    /// Fine-grained token colouring from the hand-written lexer, merged with
    /// the theme's TextMate grammar (semantic wins where they overlap).
    fn semantic_tokens(&mut self, doc: &Document) -> Vec<SemanticToken> {
        if doc.language != "freemarker" || doc.text.len() > MAX_SYNTAX_BYTES {
            return Vec::new();
        }
        let text = &doc.text;
        let mut items: Vec<(Range<usize>, TokenKind)> = lex_limited(text, 65_536)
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
                Some((t.range, kind))
            })
            .collect();

        // Semantic refinements (option 11): declaration names, parameters,
        // loop variables, import/namespace aliases and lambda parameters.
        let mut special: Vec<(Range<usize>, TokenKind)> = Vec::new();
        let (tags, comments) = &*cached_tags(text);
        for tag in tags.iter() {
            if tag.closing || in_comment(tag.range.start, comments) {
                continue;
            }
            let Some(name_range) = tag_decl_name_range(text, tag) else { continue };
            let kind = match tag.name.as_str() {
                "macro" | "function" => TokenKind::Macro,
                "assign" | "global" | "local" => TokenKind::Variable,
                _ => continue,
            };
            special.push((name_range, kind));
        }
        // Lambda parameters and their scoped references.
        for p in lambda_params(text) {
            for e in rename_lambda_param_edits(text, &p, &p.name) {
                if let (Some(s), Some(t)) = (offset(text, e.range.start), offset(text, e.range.end)) {
                    special.push((s..t, TokenKind::Parameter));
                }
            }
        }
        // Loop variables and macro/function parameters (declaration + uses).
        let bindings = all_scope_bindings(text);
        if text.len() <= 200_000 && bindings.len() <= 100 {
            for b in bindings.iter() {
                let kind = match b.binding.kind {
                    ScopeKind::Param => TokenKind::Parameter,
                    ScopeKind::Loop => TokenKind::Variable,
                };
                for (s, e) in scope_binding_occurrences(text, b, &bindings) {
                    special.push((s..e, kind));
                }
            }
        }
        // Import/namespace aliases and their `alias.` uses.
        for refr in scan_template_refs(text).iter() {
            let Some((alias, alias_range)) = &refr.alias else { continue };
            special.push((alias_range.clone(), TokenKind::Namespace));
            if text.len() <= 200_000 {
                for (at, end) in code_word_occurrences(text, alias) {
                    if at == alias_range.start && end == alias_range.end {
                        continue;
                    }
                    if text.as_bytes().get(end) == Some(&b'.') {
                        special.push((at..end, TokenKind::Namespace));
                    }
                }
            }
        }
        for (range, kind) in special {
            if range.start < range.end && range.end <= text.len() {
                items.retain(|(r, _)| !(r.start < range.end && range.start < r.end));
                items.push((range, kind));
            }
        }
        items.sort_by_key(|(r, _)| (r.start, r.end));
        items.dedup_by(|a, b| a.0 == b.0);
        items
            .into_iter()
            .take(65_536)
            .map(|(r, kind)| {
                SemanticToken::new(
                    EditorRange::new(position(text, r.start), position(text, r.end)),
                    kind,
                )
            })
            .collect()
    }
}

