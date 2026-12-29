#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

use openidea_plugin::commit::{CommitChecks, CommitProblem};
use openidea_plugin::indexing::{Alias as IdxAlias, Anchor, Document as IdxDocument, DocumentIndexer, Edges};
use openidea_plugin::project_view::{NativeNode, NodeKind, ProjectionKind, ProjectionNode, ProjectViewProvider};
use openidea_plugin::search::{SearchItem, SearchPage, SearchProvider, SearchTarget};
use openidea_plugin::views::{
    Body, Button, TreeItem, View, ViewEvent, Viewport, Views, WebTab,
};
use openidea_plugin::McpProvider;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

// ---- Workspace model -----------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefKind {
    Include,
    Import,
    Namespace,
}

#[derive(Clone, Debug)]
pub(crate) struct WsRef {
    pub(crate) kind: RefKind,
    pub(crate) literal: String,
    pub(crate) line: u32,
    pub(crate) range: Range<usize>,
    /// Namespace alias for `<#import>` / `<#namespace>`.
    pub(crate) alias: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct WsFile {
    pub(crate) path: String,
    pub(crate) rel: String,
    pub(crate) text: String,
    pub(crate) refs: Vec<WsRef>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Workspace {
    pub(crate) root: String,
    pub(crate) files: Vec<WsFile>,
    pub(crate) index: HashMap<String, usize>,
}

/// Case-insensitive key for paths (FreeMarker projects are frequently edited
/// on Windows and case differences between `<#import>` and the filesystem are
/// common).
pub(crate) fn path_key(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

impl Workspace {
    pub(crate) fn load(project: &Project, limit: usize) -> Workspace {
        let root = project.root().unwrap_or_default().replace('\\', "/");
        let root = root.trim_end_matches('/').to_string();
        let mut discovered: Vec<String> = Vec::new();
        for ext in TEMPLATE_EXTENSIONS {
            if let Ok(list) = project.find_files(&format!("**/*.{ext}"), limit as u32) {
                discovered.extend(list);
            }
        }
        discovered.sort();
        discovered.dedup();
        let mut ws = Workspace { root: root.clone(), ..Workspace::default() };
        for path in discovered.into_iter().take(limit) {
            let normalized = path.replace('\\', "/");
            let Ok(text) = project.read_file(&normalized) else { continue };
            if text.len() > MAX_SYNTAX_BYTES {
                continue;
            }
            let rel = normalized
                .strip_prefix(&format!("{root}/"))
                .unwrap_or(&normalized)
                .to_string();
            let refs = scan_template_refs(&text)
                .iter()
                .map(|r| {
                    let kind = if text[r.tag.clone()].starts_with("<#include") {
                        RefKind::Include
                    } else if text[r.tag.clone()].starts_with("<#import") {
                        RefKind::Import
                    } else {
                        RefKind::Namespace
                    };
                    WsRef {
                        kind,
                        literal: r.path.clone(),
                        line: line_index(&text, r.tag.start) as u32,
                        range: r.literal.clone(),
                        alias: r.alias.as_ref().map(|(a, _)| a.clone()),
                    }
                })
                .collect();
            let key = path_key(&normalized);
            if ws.index.contains_key(&key) {
                continue;
            }
            let idx = ws.files.len();
            ws.index.insert(key, idx);
            ws.files.push(WsFile { path: normalized, rel, text, refs });
        }
        ws
    }

    pub(crate) fn index_of(&self, path: &str) -> Option<usize> {
        self.index.get(&path_key(path)).copied()
    }

    /// Resolve `rel` as written in file `from` to a workspace file.
    pub(crate) fn resolve(&self, from: usize, rel: &str) -> Option<usize> {
        let rel = normalize_rel_path(rel);
        if rel.is_empty() || rel.len() > 512 {
            return None;
        }
        let mut candidates: Vec<String> = Vec::new();
        let mut dir = parent_dir(&self.files[from].path).map(|d| d.replace('\\', "/"));
        for _ in 0..4 {
            let Some(d) = dir else { break };
            candidates.push(join_path(&d, &rel));
            dir = parent_dir(&d).map(|s| s.to_string());
        }
        if !self.root.is_empty() {
            candidates.push(join_path(&self.root, &rel));
            for base in ["templates", "src/main/resources/templates", "src/main/webapp/WEB-INF/templates"] {
                candidates.push(join_path(&self.root, &format!("{base}/{}", rel)));
            }
        }
        for c in candidates {
            if let Some(&idx) = self.index.get(&path_key(&c)) {
                return Some(idx);
            }
        }
        None
    }

    pub(crate) fn deps(&self, from: usize) -> Vec<usize> {
        let mut out: Vec<usize> = self.files[from]
            .refs
            .iter()
            .filter_map(|r| self.resolve(from, &r.literal))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    pub(crate) fn reverse_deps(&self, target: usize) -> Vec<usize> {
        (0..self.files.len())
            .filter(|&i| i != target && self.deps(i).contains(&target))
            .collect()
    }

    pub(crate) fn unused(&self) -> Vec<usize> {
        const ENTRY_NAMES: &[&str] = &["index", "layout", "base", "main", "header", "footer"];
        (0..self.files.len())
            .filter(|&i| self.reverse_deps(i).is_empty())
            .filter(|&i| {
                let stem = self.files[i]
                    .rel
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .split('.')
                    .next()
                    .unwrap_or("");
                !ENTRY_NAMES.iter().any(|n| n.eq_ignore_ascii_case(stem))
            })
            .collect()
    }

    /// All simple dependency cycles, canonicalised and capped.
    pub(crate) fn cycles(&self) -> Vec<Vec<usize>> {
        let mut out: Vec<Vec<usize>> = Vec::new();
        let mut seen: HashSet<Vec<usize>> = HashSet::new();
        for start in 0..self.files.len() {
            let mut path = vec![start];
            let mut on_path = vec![false; self.files.len()];
            on_path[start] = true;
            self.cycles_dfs(start, start, &mut path, &mut on_path, &mut out, &mut seen, 0);
            if out.len() >= 32 {
                break;
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn cycles_dfs(
        &self,
        start: usize,
        at: usize,
        path: &mut Vec<usize>,
        on_path: &mut [bool],
        out: &mut Vec<Vec<usize>>,
        seen: &mut HashSet<Vec<usize>>,
        depth: usize,
    ) {
        if depth > 24 || out.len() >= 32 {
            return;
        }
        for next in self.deps(at) {
            if next == start && path.len() > 1 {
                let cycle = path.clone();
                let min_pos = cycle.iter().enumerate().min_by_key(|(_, n)| **n).map(|(i, _)| i).unwrap_or(0);
                let mut rotated = cycle[min_pos..].to_vec();
                rotated.extend_from_slice(&cycle[..min_pos]);
                if seen.insert(rotated.clone()) {
                    out.push(rotated);
                }
            } else if next > start && !on_path[next] {
                on_path[next] = true;
                path.push(next);
                self.cycles_dfs(start, next, path, on_path, out, seen, depth + 1);
                path.pop();
                on_path[next] = false;
            }
        }
    }

    /// Path from `target` back to `start`, if one exists (bounded DFS).
    pub(crate) fn path_to(&self, start: usize, target: usize) -> Option<Vec<usize>> {
        fn dfs(ws: &Workspace, start: usize, at: usize, path: &mut Vec<usize>, seen: &mut HashSet<usize>) -> bool {
            if path.len() > 32 {
                return false;
            }
            for next in ws.deps(at) {
                if next == start {
                    path.push(start);
                    return true;
                }
                if seen.insert(next) {
                    path.push(next);
                    if dfs(ws, start, next, path, seen) {
                        return true;
                    }
                    path.pop();
                }
            }
            false
        }
        if start == target {
            return Some(vec![start]);
        }
        let mut path = vec![target];
        let mut seen = HashSet::new();
        seen.insert(target);
        dfs(self, start, target, &mut path, &mut seen).then_some(path)
    }

    pub(crate) fn callables(&self) -> Vec<(usize, String, &'static str, u32, u32)> {
        let mut out = Vec::new();
        for (idx, f) in self.files.iter().enumerate() {
            let (tags, comments) = &*cached_tags(&f.text);
            for tag in tags.iter() {
                if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
                    continue;
                }
                let Some(arg) = &tag.argument else { continue };
                let raw = &f.text[arg.clone()];
                let lead = raw.len() - raw.trim_start().len();
                let trimmed = raw.trim_start();
                let nlen = trimmed.bytes().take_while(|c| is_ident(*c)).count();
                let name = &trimmed[..nlen];
                if !valid_name(name) {
                    continue;
                }
                let name_at = arg.start + lead;
                let pos = position(&f.text, name_at);
                out.push((
                    idx,
                    name.to_string(),
                    if tag.name == "function" { "function" } else { "macro" },
                    pos.line,
                    pos.character,
                ));
            }
        }
        out
    }

    pub(crate) fn find_callable(&self, name: &str) -> Vec<(usize, String, &'static str, u32, u32)> {
        self.callables().into_iter().filter(|c| c.1 == name).collect()
    }
}

static WS_CACHE: Mutex<Vec<(String, u64, Arc<Workspace>)>> = Mutex::new(Vec::new());

pub(crate) fn workspace_for(project: &Project) -> Arc<Workspace> {
    let root = project.root().unwrap_or_default().replace('\\', "/");
    let generation = project.generation().unwrap_or(0);
    if let Ok(cache) = WS_CACHE.lock() {
        if let Some((_, g, ws)) = cache.iter().find(|(r, g, _)| *r == root && *g == generation) {
            let _ = g;
            return ws.clone();
        }
    }
    let ws = Arc::new(Workspace::load(project, 400));
    if let Ok(mut cache) = WS_CACHE.lock() {
        cache.retain(|(r, _, _)| *r != root);
        cache.insert(0, (root, generation, ws.clone()));
        cache.truncate(4);
    }
    ws
}

pub(crate) fn workspace_for_path(path: &str) -> Option<(Project, Arc<Workspace>)> {
    let project = project_of(path)?;
    let ws = workspace_for(&project);
    Some((project, ws))
}

// ---- Project-aware diagnostics: cycles ------------------------------------------------

/// Report `<#import>` / `<#include>` cycles on the reference that closes the
/// cycle. Each cycle is reported once per participating file.
pub(crate) fn cycle_problems(path: &str, text: &str) -> Vec<Problem> {
    let Some((_, ws)) = workspace_for_path(path) else { return Vec::new() };
    let Some(idx) = ws.index_of(path) else { return Vec::new() };
    let mut out = Vec::new();
    for r in ws.files[idx].refs.iter() {
        let Some(target) = ws.resolve(idx, &r.literal) else { continue };
        if target == idx {
            out.push(Problem {
                range: r.range.clone(),
                severity: Severity::Error,
                message: format!("模板 `{}` 通过 `<#{}>` 引用自身", ws.files[target].rel, if r.kind == RefKind::Import { "import" } else { "include" }),
                code: "cycle",
                fix: None,
            });
            continue;
        }
        if let Some(chain) = ws.path_to(idx, target) {
            if chain.len() >= 2 {
                let names: Vec<&str> = chain.iter().map(|&i| ws.files[i].rel.as_str()).collect();
                out.push(Problem {
                    range: r.range.clone(),
                    severity: Severity::Error,
                    message: format!("模板循环依赖：{}", names.join(" → ")),
                    code: "cycle",
                    fix: None,
                });
            }
        }
    }
    let _ = text;
    out
}

// ---- Template reference rewriting ------------------------------------------------------

/// Compute a relative path from directory `dir` to absolute normalized `target`.
pub(crate) fn relative_path(dir: &str, target: &str) -> String {
    let dir = normalize_rel_path(&dir.replace('\\', "/"));
    let target = normalize_rel_path(&target.replace('\\', "/"));
    let dparts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let tparts: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0;
    while common < dparts.len() && common < tparts.len() && dparts[common] == tparts[common] {
        common += 1;
    }
    let mut parts: Vec<&str> = vec![".."; dparts.len().saturating_sub(common)];
    parts.extend_from_slice(&tparts[common..]);
    parts.join("/")
}

/// Rewrite references in `text` of a referrer at `referrer_path` that resolve
/// to `old_abs`, so they point at `new_abs`. `root` is used to preserve the
/// style of root-relative references (paths that resolved from project root
/// rather than from the document directory). Returns edits and unchanged
/// dynamic refs count is always zero because only literal paths are scanned.
pub(crate) fn template_path_edits(
    text: &str,
    referrer_path: &str,
    root: &str,
    old_abs: &str,
    new_abs: &str,
) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let referrer_dir = parent_dir(referrer_path).map(|d| d.replace('\\', "/")).unwrap_or_default();
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    for r in scan_template_refs(text).iter() {
        // Only rewrite refs whose literal resolution can be matched statically.
        let candidates = [
            join_path(&referrer_dir, &r.path),
            join_path(root, &r.path),
            join_path(root, &format!("templates/{}", r.path)),
        ];
        let hit = candidates.iter().position(|c| path_key(c) == path_key(old_abs));
        if hit.is_none() {
            continue;
        }
        let new_literal = if hit == Some(0) {
            relative_path(&referrer_dir, new_abs)
        } else if hit == Some(1) {
            normalize_rel_path(new_abs.replace('\\', "/").strip_prefix(&format!("{root}/")).unwrap_or(new_abs))
        } else {
            relative_path(&join_path(root, "templates"), new_abs)
        };
        if new_literal != r.path {
            let q = text.as_bytes().get(r.literal.start).copied().unwrap_or(b'"') as char;
            out.push((r.literal.clone(), format!("{q}{new_literal}{q}")));
        }
    }
    out
}

/// Apply template path edits to one text; returned text + number of edits.
pub(crate) fn rewrite_template_paths(
    text: &str,
    referrer_path: &str,
    root: &str,
    old_abs: &str,
    new_abs: &str,
) -> (String, usize) {
    let edits = template_path_edits(text, referrer_path, root, old_abs, new_abs);
    if edits.is_empty() {
        return (text.to_string(), 0);
    }
    let mut out = text.to_string();
    for (range, replacement) in edits.into_iter().rev() {
        if range.end <= out.len() && out.is_char_boundary(range.start) && out.is_char_boundary(range.end) {
            out.replace_range(range, &replacement);
        }
    }
    (out, template_path_edits(text, referrer_path, root, old_abs, new_abs).len())
}

/// Update every template in the workspace that references `old_abs` so it
/// points at `new_abs`. Returns `(files_updated, references_updated)`.
pub(crate) fn rename_template_files(project: &Project, old_abs: &str, new_abs: &str) -> Result<(usize, usize), Error> {
    let root = project.root()?.replace('\\', "/");
    let ws = Workspace::load(project, 400);
    let mut files = 0usize;
    let mut refs = 0usize;
    for f in ws.files.iter() {
        let (updated, n) = rewrite_template_paths(&f.text, &f.path, &root, old_abs, new_abs);
        if n > 0 {
            project.write_file(&f.path, &updated)?;
            files += 1;
            refs += n;
        }
    }
    Ok((files, refs))
}

// ---- Auto-import quick fix ------------------------------------------------------------

/// Choose an import alias for a template path (`macros/box.ftl` -> `box`).
pub(crate) fn alias_for_template(rel: &str) -> String {
    let stem = rel.rsplit('/').next().unwrap_or(rel).split('.').next().unwrap_or("lib");
    let mut alias: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if alias.is_empty() || alias.as_bytes()[0].is_ascii_digit() || KEYWORDS.contains(&alias.as_str()) {
        alias.insert(0, 'u');
    }
    alias
}

/// Build edits for an undefined macro call `<@name>`: insert
/// `<#import "rel" as alias>` after the `<#ftl>` header (or at the start) and
/// rewrite the call to `<@alias.name>`. Returns `(alias, import_line, edits)`.
pub(crate) fn auto_import_edits(
    doc_path: &str,
    text: &str,
    name: &str,
    call_range: Range<usize>,
) -> Option<(String, String, Vec<TextEdit>)> {
    let (_, ws) = workspace_for_path(doc_path)?;
    let hits = ws.find_callable(name);
    let &(idx, _, _, _, _) = hits.first()?;
    let lib = &ws.files[idx];
    if path_key(&lib.path) == path_key(doc_path) {
        return None;
    }
    let dir = parent_dir(doc_path).map(|d| d.replace('\\', "/")).unwrap_or_default();
    let rel = relative_path(&dir, &lib.path);
    // Pick an alias not already imported.
    let existing: Vec<String> = import_map(text).iter().map(|(a, _)| a.clone()).collect();
    let base = alias_for_template(&rel);
    let mut alias = base.clone();
    let mut n = 2;
    while existing.iter().any(|a| a == &alias) {
        alias = format!("{base}{n}");
        n += 1;
    }
    let import_line = format!("<#import \"{rel}\" as {alias}>");
    // Insert after the `<#ftl ...>` header if present.
    let insert_at = {
        let (tags, comments) = &*cached_tags(text);
        let first = tags.iter().find(|t| !in_comment(t.range.start, comments));
        if let Some(t) = first {
            if !t.closing && t.name == "ftl" {
                let mut at = t.range.end;
                if text.as_bytes().get(at) == Some(&b'\r') {
                    at += 1;
                }
                if text.as_bytes().get(at) == Some(&b'\n') {
                    at += 1;
                }
                at
            } else {
                0
            }
        } else {
            0
        }
    };
    let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut edits = vec![
        TextEdit {
            range: EditorRange::new(position(text, insert_at), position(text, insert_at)),
            text: format!("{import_line}{line_ending}"),
        },
        TextEdit {
            range: EditorRange::new(position(text, call_range.start), position(text, call_range.end)),
            text: format!("{alias}.{name}"),
        },
    ];
    // Keep edits sorted by position for hosts that apply sequentially.
    edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    let _ = &mut n;
    Some((alias, import_line, edits))
}

/// Find an undefined function inside `${fn(...)}` / `<#if fn(...)>` and an
/// auto-import rewrite for it (`<#import ... as ns>` + `ns.fn(...)`).
pub(crate) fn auto_import_function_edits(
    doc_path: &str,
    text: &str,
    name: &str,
    name_range: Range<usize>,
) -> Option<(String, String, Vec<TextEdit>)> {
    let (_, ws) = workspace_for_path(doc_path)?;
    let hits: Vec<_> = ws.find_callable(name).into_iter().filter(|h| h.2 == "function").collect();
    let &(idx, _, _, _, _) = hits.first()?;
    let lib = &ws.files[idx];
    if path_key(&lib.path) == path_key(doc_path) {
        return None;
    }
    let dir = parent_dir(doc_path).map(|d| d.replace('\\', "/")).unwrap_or_default();
    let rel = relative_path(&dir, &lib.path);
    let existing: Vec<String> = import_map(text).iter().map(|(a, _)| a.clone()).collect();
    let base = alias_for_template(&rel);
    let mut alias = base.clone();
    let mut n = 2;
    while existing.iter().any(|a| a == &alias) {
        alias = format!("{base}{n}");
        n += 1;
    }
    let import_line = format!("<#import \"{rel}\" as {alias}>");
    let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut edits = vec![
        TextEdit {
            range: EditorRange::new(position(text, 0), position(text, 0)),
            text: format!("{import_line}{line_ending}"),
        },
        TextEdit {
            range: EditorRange::new(position(text, name_range.start), position(text, name_range.end)),
            text: format!("{alias}.{name}"),
        },
    ];
    edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    Some((alias, import_line, edits))
}

// ---- Search Everywhere provider -------------------------------------------------------

impl SearchProvider for FreeMarker {
    fn search(&mut self, _category: &str, query: &str, limit: u32, ctx: &Invocation) -> Result<SearchPage, Error> {
        let project = match ctx.project() {
            Some(p) => p,
            None => match openidea_plugin::host::projects() {
                Ok(list) => match list.into_iter().next() {
                    Some(p) => p,
                    None => return Ok(SearchPage::default()),
                },
                Err(_) => return Ok(SearchPage::default()),
            },
        };
        let ws = workspace_for(&project);
        let q = query.trim().to_lowercase();
        let limit = limit.clamp(1, 200) as usize;
        let mut items: Vec<SearchItem> = Vec::new();
        // Macros and functions first.
        for (idx, name, kind, line, character) in ws.callables() {
            if !q.is_empty() && !name.to_lowercase().contains(&q) {
                // Also match qualified `alias.member` style queries by suffix.
                if !q.ends_with(&format!(".{}", name.to_lowercase())) {
                    continue;
                }
            }
            if items.len() >= limit {
                break;
            }
            let f = &ws.files[idx];
            items.push(SearchItem {
                id: format!("callable:{}:{}:{}", f.rel, kind, name),
                title: format!("{} ({})", name, kind),
                description: Some(f.rel.clone()),
                target: SearchTarget::Location(Location {
                    path: f.path.clone(),
                    range: EditorRange::new(Position { line, character }, Position { line, character: character + name.len() as u32 }),
                }),
            });
        }
        // Templates by name.
        for f in ws.files.iter() {
            if items.len() >= limit + 20 {
                break;
            }
            if !q.is_empty() && !f.rel.to_lowercase().contains(&q) {
                continue;
            }
            items.push(SearchItem {
                id: format!("template:{}", f.rel),
                title: f.rel.clone(),
                description: Some(format!("FreeMarker template · {}", f.refs.len())),
                target: SearchTarget::Location(Location {
                    path: f.path.clone(),
                    range: EditorRange::new(Position { line: 0, character: 0 }, Position { line: 0, character: 0 }),
                }),
            });
        }
        let has_more = items.len() > limit;
        items.truncate(limit);
        Ok(SearchPage { items, has_more })
    }
}

// ---- Document indexer -----------------------------------------------------------------

pub(crate) fn index_key(kind: &str, name: &str) -> String {
    format!("freemarker:{kind}:{name}#")
}

/// Path segment used inside index keys and alias prefixes. `#` separates a key
/// from the suffix the host appends to an alias target, so it is escaped here.
fn index_scope(path: &str) -> String {
    normalize_rel_path(path).replace('#', "%23")
}

fn index_lib_key(path: &str, kind: &str, name: &str) -> String {
    format!("freemarker:lib:{}#{}:{}#", index_scope(path), kind, name)
}

fn index_ns_call_key(doc_path: &str, alias: &str, kind: &str, name: &str) -> String {
    format!("freemarker:ns:{}:{}.#{}:{}#", index_scope(doc_path), alias, kind, name)
}

/// The host resolves keys of the form `<alias-prefix-without-#><suffix>` to
/// `<alias-target><suffix>`, so an import alias target is the absolute template
/// path followed by `#` and definitions carry matching file-scoped keys.
fn resolve_index_target(doc_path: &str, literal: &str) -> String {
    let lit = literal.replace('\\', "/");
    if lit.starts_with('/') || lit.as_bytes().get(1) == Some(&b':') {
        return normalize_rel_path(&lit);
    }
    let doc = doc_path.replace('\\', "/");
    let dir = doc.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if dir.is_empty() {
        normalize_rel_path(&lit)
    } else {
        normalize_rel_path(&format!("{dir}/{lit}"))
    }
}

impl DocumentIndexer for FreeMarker {
    fn index(&mut self, doc: &IdxDocument) -> Edges {
        let mut out = Edges::default();
        let text = doc.text.as_str();
        let range_of = |start: usize, end: usize| -> EditorRange {
            EditorRange::new(position(text, start), position(text, end))
        };
        let (tags, comments) = &*cached_tags(text);
        for tag in tags.iter() {
            if in_comment(tag.range.start, comments) {
                continue;
            }
            if tag.name == "import" && !tag.closing {
                if let Some(r) = cached_refs(text).iter().find(|r| r.tag == tag.range) {
                    if let Some((alias, _)) = &r.alias {
                        out.aliases.push(IdxAlias {
                            prefix: format!("freemarker:ns:{}:{}.#", index_scope(&doc.path), alias),
                            target: format!("freemarker:lib:{}#", resolve_index_target(&doc.path, &r.path)),
                        });
                    }
                }
            }
            let Some(arg) = &tag.argument else { continue };
            let raw = &text[arg.clone()];
            let first = raw.trim_start();
            let lead = raw.len() - first.len();
            let name_len = first.bytes().take_while(|c| is_ident(*c)).count();
            let name = &first[..name_len];
            if !valid_name(name) {
                continue;
            }
            let start = arg.start + lead;
            match tag.name.as_str() {
                "macro" | "function" if !tag.closing => {
                    let kind = if tag.name == "function" { "function" } else { "macro" };
                    let range = range_of(start, start + name_len);
                    out.definitions.push(Anchor { key: index_key(kind, name), range: range.clone() });
                    out.definitions.push(Anchor {
                        key: index_lib_key(&doc.path, kind, name),
                        range,
                    });
                }
                "assign" | "global" | "local" if !tag.closing => {
                    out.definitions.push(Anchor {
                        key: index_key("var", name),
                        range: range_of(start, start + name_len),
                    });
                }
                _ => {}
            }
        }
        // Macro calls `<@name>` and `<@ns.name>`.
        for call in cached_calls(text, comments).iter() {
            let key = match &call.ns {
                Some(ns) => index_ns_call_key(&doc.path, ns, "macro", &call.name),
                None => index_key("macro", &call.name),
            };
            let anchor = Anchor { key: key.clone(), range: range_of(call.name_range.start, call.name_range.end) };
            out.references.push(anchor.clone());
            out.markers.push(anchor);
        }
        // Function calls `name(...)` and `ns.name(...)` from expressions.
        for er in expression_ranges(text) {
            let toks = lex_expr_tokens(text, er.range.start, er.range.end);
            for i in 0..toks.len() {
                let t = &toks[i];
                if t.kind != ETokKind::Ident || toks.get(i + 1).map(|n| n.text(text)) != Some("(") {
                    continue;
                }
                let name = t.text(text);
                if name.starts_with('?') || toks.get(i.wrapping_sub(1)).map(|p| p.text(text)) == Some("?") {
                    continue;
                }
                if matches!(name, "if" | "and" | "or" | "not") {
                    continue;
                }
                let mut ns = None;
                if i >= 2 && toks[i - 1].text(text) == "." && toks[i - 2].kind == ETokKind::Ident {
                    ns = Some(toks[i - 2].text(text));
                }
                let key = match ns {
                    Some(ns) if ns != "." => index_ns_call_key(&doc.path, ns, "function", name),
                    _ => index_key("function", name),
                };
                let range = range_of(t.start, t.end);
                out.references.push(Anchor { key: key.clone(), range: range.clone() });
                if ns.is_none() {
                    out.markers.push(Anchor { key, range });
                }
            }
        }
        out
    }
}

fn first_alias_path(text: &str, tag: &Tag) -> String {
    let raw = tag.argument.as_ref().map(|a| &text[a.clone()]).unwrap_or("");
    let t = raw.trim_start();
    if let Some(rest) = t.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    if let Some(rest) = t.strip_prefix('\'') {
        return rest.split('\'').next().unwrap_or("").to_string();
    }
    String::new()
}

// ---- Explorer and reference views ----------------------------------------------------

pub(crate) const VIEW_EXPLORER: &str = "freemarker-explorer";
pub(crate) const VIEW_REFERENCE: &str = "freemarker-reference";
pub(crate) const PROJECT_PANE: &str = "freemarker-templates";
pub(crate) const COMMIT_CHECK_ID: &str = "templates";

static LAST_VIEW: Mutex<Option<String>> = Mutex::new(None);

fn view_lang() -> Lang {
    Config::load().lang
}

/// Reset the workspace cache (used by the explorer refresh button).
pub(crate) fn invalidate_workspace_cache() {
    if let Ok(mut cache) = WS_CACHE.lock() {
        cache.clear();
    }
}

/// Build the include/import dependency tree for the explorer view.
pub(crate) fn explorer_view(ctx: &Invocation) -> View {
    let lang = view_lang();
    let project = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()));
    let Some(project) = project else {
        return View::message(lang.pick("未打开项目", "No project is open")).button(Button::new("refresh", lang.pick("刷新", "Refresh")).icon("refresh"));
    };
    let ws = workspace_for(&project);
    let mut items: Vec<TreeItem> = Vec::new();
    items.push(
        TreeItem::new("root", lang.pick("FreeMarker 模板依赖", "FreeMarker template dependencies"))
            .detail(&format!("{}", ws.files.len()))
            .expandable(true),
    );
    for (idx, f) in ws.files.iter().enumerate().take(120) {
        let deps = ws.deps(idx);
        let rev = ws.reverse_deps(idx).len();
        let detail = lang.pick_owned(
            format!("{} 个引用 · 被 {} 处引用", deps.len(), rev),
            format!("{} refs · referenced by {}", deps.len(), rev),
        );
        let mut file_item = TreeItem::new(&format!("file:{idx}"), &f.rel)
            .parent("root")
            .icon("file")
            .detail(&detail);
        if !deps.is_empty() {
            file_item = file_item.expandable(idx < 12);
        }
        items.push(file_item);
        for (j, r) in f.refs.iter().enumerate() {
            let target = ws.resolve(idx, &r.literal);
            let resolved = target.map(|t| ws.files[t].rel.clone()).unwrap_or_else(|| r.literal.clone());
            let kind = match r.kind {
                RefKind::Include => "include",
                RefKind::Import => "import",
                RefKind::Namespace => "namespace",
            };
            let label = format!("<#{kind}> {} (L{})", resolved, r.line + 1);
            let key = match target {
                Some(t) => format!("dep:{idx}:{j}:{t}"),
                None => format!("bad:{idx}:{j}"),
            };
            let mut child = TreeItem::new(&key, &label).parent(&format!("file:{idx}")).icon("navigate");
            if target.is_none() {
                child = child.icon("warning").detail(lang.pick("未找到模板", "Template not found"));
            }
            items.push(child);
        }
    }
    let unused = ws.unused();
    items.push(
        TreeItem::new("unused", lang.pick("未使用的模板", "Unused templates"))
            .parent("root")
            .icon("warning")
            .detail(&format!("{}", unused.len()))
            .expandable(true),
    );
    for idx in unused.iter().take(60) {
        items.push(
            TreeItem::new(&format!("file:{idx}"), &ws.files[*idx].rel)
                .parent("unused")
                .icon("file"),
        );
    }
    let cycles = ws.cycles();
    items.push(
        TreeItem::new("cycles", lang.pick("循环依赖", "Circular dependencies"))
            .parent("root")
            .icon(if cycles.is_empty() { "check" } else { "warning" })
            .detail(&format!("{}", cycles.len()))
            .expandable(true),
    );
    for (ci, cycle) in cycles.iter().enumerate().take(20) {
        let names: Vec<&str> = cycle.iter().map(|&i| ws.files[i].rel.as_str()).collect();
        let label = format!("{} → {}", names.join(" → "), names.first().copied().unwrap_or(""));
        items.push(
            TreeItem::new(&format!("cycle:{ci}:{}", cycle[0]), &label)
                .parent("cycles")
                .icon("warning"),
        );
    }
    let status = lang.pick_owned(
        format!("{} 个模板 · {} 个未使用 · {} 个循环依赖", ws.files.len(), unused.len(), cycles.len()),
        format!("{} templates · {} unused · {} cycles", ws.files.len(), unused.len(), cycles.len()),
    );
    View::new(Body::Tree(items))
        .button(Button::new("refresh", lang.pick("刷新", "Refresh")).icon("refresh"))
        .status(&status)
}

impl Views for FreeMarker {
    fn render(&mut self, view: &str, _viewport: Option<Viewport>, ctx: &Invocation) -> Result<View, Error> {
        if let Ok(mut last) = LAST_VIEW.lock() {
            *last = Some(view.to_string());
        }
        match view {
            VIEW_EXPLORER => Ok(explorer_view(ctx)),
            VIEW_REFERENCE => {
                let lang = view_lang();
                Ok(View::new(Body::Html(reference_html(lang)))
                    .button(Button::new("open-tab", lang.pick("在标签页中打开", "Open in tab")).icon("open"))
                    .button(Button::new("insert-example", lang.pick("插入示例", "Insert example")).icon("add")))
            }
            _ => Ok(View::message("FreeMarker")),
        }
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        match (view, event) {
            (VIEW_EXPLORER, ViewEvent::Button(id)) if id == "refresh" => {
                invalidate_workspace_cache();
                openidea_plugin::host::refresh_view(VIEW_EXPLORER);
            }
            (VIEW_EXPLORER, ViewEvent::Activate(key)) | (VIEW_EXPLORER, ViewEvent::Select(key)) => {
                if let Some(rest) = key.strip_prefix("file:") {
                    if let (Ok(idx), Some(project)) = (rest.parse::<usize>(), ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()))) {
                        let ws = workspace_for(&project);
                        if let Some(f) = ws.files.get(idx) {
                            openidea_plugin::host::open_location(&f.path, 0, 0)?;
                        }
                    }
                } else if let Some(rest) = key.strip_prefix("dep:") {
                    let mut parts = rest.split(':');
                    let idx = parts.next().and_then(|s| s.parse::<usize>().ok());
                    let j = parts.next().and_then(|s| s.parse::<usize>().ok());
                    let target = parts.next().and_then(|s| s.parse::<usize>().ok());
                    if let (Some(idx), Some(j), Some(t)) = (idx, j, target) {
                        if let Some(project) = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next())) {
                            let ws = workspace_for(&project);
                            if let (Some(f), Some(dep)) = (ws.files.get(idx), ws.files.get(t)) {
                                let line = f.refs.get(j).map(|r| r.line).unwrap_or(0);
                                openidea_plugin::host::open_location(&dep.path, line, 0)?;
                            }
                        }
                    }
                } else if let Some(rest) = key.strip_prefix("cycle:") {
                    let mut parts = rest.split(':');
                    let _ = parts.next();
                    if let Some(idx) = parts.next().and_then(|s| s.parse::<usize>().ok()) {
                        if let Some(project) = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next())) {
                            let ws = workspace_for(&project);
                            if let Some(f) = ws.files.get(idx) {
                                openidea_plugin::host::open_location(&f.path, 0, 0)?;
                            }
                        }
                    }
                }
            }
            (VIEW_REFERENCE, ViewEvent::Button(id)) if id == "open-tab" => {
                open_reference_tab()?;
            }
            (VIEW_REFERENCE, ViewEvent::Button(id)) if id == "insert-example" => {
                if let Some(editor) = ctx.editor() {
                    let doc = editor.document()?;
                    let snippet = "<#-- FreeMarker example -->\n<#if items??>\n    <#list items as item>\n        ${item}<#sep>, </#sep>\n    </#list>\n</#if>\n";
                    let edits = vec![TextEdit {
                        range: EditorRange::new(Position { line: 0, character: 0 }, Position { line: 0, character: 0 }),
                        text: snippet.to_string(),
                    }];
                    let _ = editor.apply_edits(doc.version, &edits);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn open_reference_tab() -> Result<(), Error> {
    let lang = view_lang();
    let title = lang.pick("FreeMarker 参考手册", "FreeMarker Reference");
    let tab = WebTab::new(VIEW_REFERENCE, "reference", title);
    match openidea_plugin::host::open_web_tab(&tab) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = openidea_plugin::host::reveal_view(VIEW_REFERENCE);
            Ok(())
        }
    }
}

// ---- Project view pane ---------------------------------------------------------------

impl ProjectViewProvider for FreeMarker {
    fn modify_children(
        &mut self,
        view_id: &str,
        _parent: &NativeNode,
        children: &[NativeNode],
        _settings: &str,
        ctx: &Invocation,
    ) -> Option<Vec<ProjectionNode>> {
        if view_id != PROJECT_PANE {
            return None;
        }
        let project = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()))?;
        let ws = workspace_for(&project);
        let unused: HashSet<String> = ws.unused().iter().map(|&i| path_key(&ws.files[i].path)).collect();
        let lang = view_lang();
        let mut out = Vec::new();
        let folder = "__fm_unused";
        let unused_children = children
            .iter()
            .filter(|c| c.kind == NodeKind::File && is_freemarker_path(&c.path) && unused.contains(&path_key(&c.path)))
            .count();
        if unused_children > 0 {
            out.push(ProjectionNode {
                id: folder.to_string(),
                parent: None,
                kind: ProjectionKind::VirtualFolder {
                    label: lang.pick_owned(format!("未使用模板 ({unused_children})"), format!("Unused templates ({unused_children})")),
                    icon: Some("folder".into()),
                },
            });
        }
        for c in children {
            let is_unused = c.kind == NodeKind::File && is_freemarker_path(&c.path) && unused.contains(&path_key(&c.path));
            out.push(ProjectionNode {
                id: c.id.clone(),
                parent: is_unused.then(|| folder.to_string()),
                kind: ProjectionKind::ExistingNode,
            });
        }
        Some(out)
    }
}

// ---- Before-commit checks ------------------------------------------------------------

/// Template checks that block or warn before commit: unresolved includes and
/// imports, undefined macro calls, missing required parameters, unclosed
/// blocks and malformed expressions. Changed templates plus templates that
/// reference them are checked.
pub(crate) fn commit_template_problems(
    _project: &Project,
    _ws: &Workspace,
    path: &str,
    text: &str,
    lang: Lang,
    warn_only: bool,
) -> Vec<CommitProblem> {
    let mut cfg = Config::default();
    cfg.lang = lang;
    cfg.expression_checks = true;
    cfg.directive_arg_checks = true;
    cfg.function_arg_checks = true;
    let mut problems: Vec<Problem> = problems_in_cfg(path, text, &cfg)
        .into_iter()
        .filter(|p| {
            matches!(
                p.code,
                "missing-template"
                    | "unknown-macro-call"
                    | "missing-macro-param"
                    | "unknown-macro-param"
                    | "unclosed-block"
                    | "unexpected-close"
                    | "unknown-macro-member"
                    | "unknown-namespace"
                    | "cycle"
                    | "expression-syntax"
                    | "directive-args"
                    | "directive-context"
                    | "function-arg"
                    | "unclosed-interpolation"
            )
        })
        .collect();
    for p in cycle_problems(path, text) {
        if !problems.iter().any(|q| q.range == p.range && q.code == p.code) {
            problems.push(p);
        }
    }
    problems.sort_by_key(|p| p.range.start);
    problems.dedup_by_key(|p| p.range.start);
    problems
        .into_iter()
        .take(40)
        .map(|p| {
            let pos = position(text, p.range.start);
            let message = localize_diagnostic(lang, p.code, &p.message);
            let message = if warn_only {
                format!("{}: {message}", lang.pick("警告（仅提示）", "Warning (advisory)"))
            } else {
                message
            };
            CommitProblem::new(message).at(Location {
                path: path.to_string(),
                range: EditorRange::new(pos, pos),
            })
        })
        .collect()
}

impl CommitChecks for FreeMarker {
    fn check(&mut self, _check: &str, draft: &openidea_plugin::CommitDraft, ctx: &Invocation) -> Result<Vec<CommitProblem>, Error> {
        let cfg = Config::load();
        let lang = cfg.lang;
        let Some(project) = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next())) else {
            return Ok(Vec::new());
        };
        let ws = workspace_for(&project);
        let mut targets: Vec<String> = Vec::new();
        for change in draft.changes.iter() {
            if matches!(change.status.as_str(), "deleted") {
                continue;
            }
            let path = change.path.replace('\\', "/");
            if is_freemarker_path(&path) {
                targets.push(path);
            } else if let Some(old) = &change.old_path {
                if is_freemarker_path(old) {
                    // Templates referencing a moved template are affected too.
                    for i in 0..ws.files.len() {
                        if ws.deps(i).iter().any(|&d| path_key(&ws.files[d].path) == path_key(old)) {
                            targets.push(ws.files[i].path.clone());
                        }
                    }
                }
            }
        }
        // Affected templates: reverse dependencies of changed templates.
        let changed_keys: Vec<String> = targets.iter().map(|p| path_key(p)).collect();
        for i in 0..ws.files.len() {
            if changed_keys.iter().any(|k| *k == path_key(&ws.files[i].path)) {
                continue;
            }
            if ws.deps(i).iter().any(|&d| changed_keys.iter().any(|k| *k == path_key(&ws.files[d].path))) {
                targets.push(ws.files[i].path.clone());
            }
        }
        targets.sort();
        targets.dedup();
        let mut out = Vec::new();
        for path in targets.into_iter().take(60) {
            let text = match project.read_file(&path) {
                Ok(t) => t,
                Err(_) => continue,
            };
            out.extend(commit_template_problems(&project, &ws, &path, &text, lang, cfg.commit_warn_only));
            if out.len() >= 60 {
                break;
            }
        }
        out.truncate(60);
        Ok(out)
    }
}

// ---- MCP / AI read-only tools --------------------------------------------------------

const MCP_MAX_OUTPUT: usize = 16 * 1024;

fn truncate_json(mut s: String) -> String {
    if s.len() > MCP_MAX_OUTPUT {
        let mut end = MCP_MAX_OUTPUT;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

fn mcp_path_arg(args: &serde_json::Value, project: &Project, key: &str) -> Option<String> {
    let raw = args.get(key).and_then(|v| v.as_str())?.trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    if normalized.contains(':') || normalized.starts_with('/') {
        return Some(normalized);
    }
    let root = project.root().ok()?.replace('\\', "/");
    Some(join_path(root.trim_end_matches('/'), &normalized))
}

fn mcp_template_symbols(text: &str) -> serde_json::Value {
    let mut out = Vec::new();
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if in_comment(tag.range.start, comments) {
            continue;
        }
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local" | "import" | "include" | "list") {
            continue;
        }
        let Some(arg) = &tag.argument else { continue };
        let raw = &text[arg.clone()];
        let trimmed = raw.trim_start();
        let lead = raw.len() - trimmed.len();
        let start = arg.start + lead;
        let name = match tag.name.as_str() {
            "import" | "include" => raw
                .find(['"', '\''])
                .and_then(|q| {
                    let after = &raw[q + 1..];
                    after.find(|c| c == '"' || c == '\'').map(|e| after[..e].to_string())
                })
                .unwrap_or_default(),
            _ => trimmed.bytes().take_while(|c| is_ident(*c)).map(|c| c as char).collect(),
        };
        if name.is_empty() {
            continue;
        }
        let pos = position(text, start);
        let end = position(text, (start + name.len()).min(text.len()));
        let mut obj = serde_json::json!({
            "name": name,
            "kind": tag.name,
            "line": pos.line,
            "character": pos.character,
            "endLine": end.line,
            "endCharacter": end.character,
        });
        if matches!(tag.name.as_str(), "macro" | "function") {
            let header = text[tag.range.clone()].trim();
            obj["signature"] = serde_json::Value::String(header.to_string());
        }
        out.push(obj);
        if out.len() >= 200 {
            break;
        }
    }
    serde_json::Value::Array(out)
}

fn explain_code(code: &str, lang: Lang) -> String {
    let (zh, en) = match code {
        "unknown-macro-call" => (
            "调用了未定义的宏。检查 `<#macro>` 声明，或通过 `<#import \"macros.ftl\" as ns>` 导入后用 `<@ns.name>` 调用。",
            "A macro call has no matching `<#macro>` declaration. Import the library with `<#import \"macros.ftl\" as ns>` and call `<@ns.name>`, or define the macro locally.",
        ),
        "unknown-macro-member" => (
            "导入的模板中没有该宏或函数。检查名称拼写与导入路径，或用悬停查看导入模板中的成员。",
            "The imported template declares no such macro or function. Check the name and import path; hover over imported members to see what is available.",
        ),
        "missing-template" => (
            "`<#import>` / `<#include>` / `<#namespace>` 指向的模板不存在。检查相对路径，或使用快速修复创建模板文件。",
            "The template referenced by `<#import>` / `<#include>` / `<#namespace>` does not exist. Fix the relative path or use the create-template quick fix.",
        ),
        "missing-macro-param" | "unknown-macro-param" => (
            "宏调用的参数与声明不一致：缺少必需参数或传入了声明中不存在的参数。",
            "The macro call arguments do not match the declaration: a required parameter is missing or an unknown parameter was passed.",
        ),
        "unknown-namespace" => (
            "使用了未导入的命名空间别名。添加 `<#import \"path\" as alias>`，或改正别名拼写。",
            "The namespace alias was not imported. Add `<#import \"path\" as alias>` or fix the alias spelling.",
        ),
        "unclosed-block" => (
            "块指令没有闭合。补上对应的 `</#if>`、`</#list>`、`</#macro>` 等结束标签。",
            "A block directive is never closed. Add the matching `</#if>`, `</#list>`, `</#macro>` and so on.",
        ),
        "unclosed-interpolation" => (
            "`${...}` 或 `#{...}` 缺少 `}`。检查表达式中的花括号是否配对。",
            "A `${...}` or `#{...}` interpolation is missing its closing `}`. Check balanced braces inside the expression.",
        ),
        "expression-syntax" => (
            "表达式语法错误：括号不配对、运算符缺少操作数、字符串未闭合或使用了 FreeMarker 不支持的运算符（如 `&&`、`||`、`===`）。",
            "Expression syntax error: unbalanced brackets, a missing operand, an unterminated string or an operator FreeMarker does not support (such as `&&`, `||`, `===`).",
        ),
        "builtin-arg" => (
            "内置函数参数数量或格式字符串不正确。日期格式使用 Java SimpleDateFormat 字母（yyyy、MM、dd、HH、mm、ss 等）；`?replace`/`?split` 标志只允许 i r m c s f。",
            "A built-in has the wrong number of arguments or an invalid format string. Date patterns use Java SimpleDateFormat letters (yyyy, MM, dd, HH, mm, ss); `?replace`/`?split` flags allow only i r m c s f.",
        ),
        "directive-args" => (
            "指令参数结构错误，例如 `<#list>` 缺少 `as`、`<#import>` 缺少 `as` 别名、`<#assign>` 目标非法或 `<#ftl>` 属性名/取值错误。",
            "A directive argument is malformed: `<#list>` without `as`, `<#import>` without an alias, an invalid `<#assign>` target or a bad `<#ftl>` attribute or value.",
        ),
        "directive-context" => (
            "指令出现在错误的上下文中：`<#items>`/`<#sep>` 只能位于 `<#list>` 内，`<#recover>` 只能位于 `<#attempt>` 内。",
            "A directive is used in the wrong context: `<#items>`/`<#sep>` belong inside `<#list>`, `<#recover>` inside `<#attempt>`.",
        ),
        "function-arg" => (
            "函数调用的命名实参与声明不匹配：缺少必需参数、重复传入或不存在的参数。",
            "Named arguments in a function call do not match the declaration: a required one is missing, one is duplicated, or an unknown name is used.",
        ),
        "deprecated" => (
            "该语法在目标 FreeMarker 版本中已弃用或尚不可用。调整目标版本设置（targetVersion），或改用推荐的现代写法。",
            "The construct is deprecated or not yet available in the configured target FreeMarker version. Adjust targetVersion or use the modern equivalent.",
        ),
        "type" => (
            "根据字面量/赋值推断出的类型与内置函数要求的类型不一致。这是可选的保守警告，可能存在动态数据导致的误报。",
            "The type inferred from literals/assignments does not match what the built-in accepts. This optional warning is conservative and may be noisy with dynamic data.",
        ),
        "xss" => (
            "输出转义风险：非自动转义模板中的 HTML 插值、事件属性（on*）中的未转义插值，或绕过自动转义的 `?no_esc`。优先使用 `.ftlh` 或 `<#ftl output_format=\"HTML\" auto_esc=true>`。",
            "Output escaping risk: unescaped HTML interpolation in a non-auto-escaped template, unescaped interpolation in an event attribute (on*), or `?no_esc` bypassing auto-escaping. Prefer `.ftlh` or `<#ftl output_format=\"HTML\" auto_esc=true>`.",
        ),
        "spelling" => (
            "表达式中的标识符与可见的循环变量、参数或局部声明很接近，可能是拼写错误。可用快速修复替换。",
            "An identifier in an expression is close to a visible loop variable, parameter or local declaration and may be misspelled. A quick fix can replace it.",
        ),
        "cycle" => (
            "模板之间存在 `<#import>`/`<#include>` 循环依赖。拆出公共宏到第三个模板，或把 import 移到不会回指的模板中。",
            "Templates form an `<#import>`/`<#include>` cycle. Extract shared macros into a third template or move the import so it does not point back.",
        ),
        "css-var" => (
            "使用了未定义的 CSS 自定义属性 `var(--x)`。请在 `:root` 或同一元素的作用域中定义该变量。",
            "The CSS custom property `var(--x)` is not defined. Define it in `:root` or in the same element scope.",
        ),
        "doc-params" => (
            "文档注释中的 `@param` 标签与紧随其后的宏/函数参数不一致。补充、删除或修正标签。",
            "`@param` tags in the documentation comment do not match the parameters of the following macro/function. Add, remove or fix the tags.",
        ),
        _ => (
            "该诊断来自 FreeMarker 插件的静态检查。将鼠标悬停在问题处可查看详细消息与快速修复。",
            "This diagnostic comes from the FreeMarker plugin's static checks. Hover the problem to see the detailed message and quick fixes.",
        ),
    };
    lang.pick(zh, en).to_string()
}

impl McpProvider for FreeMarker {
    fn call(&mut self, tool: &str, arguments: &str, ctx: &Invocation) -> Result<String, Error> {
        let name = tool.rsplit('/').next().unwrap_or(tool);
        let args: serde_json::Value = if arguments.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(arguments).map_err(|_| Error::Invalid("invalid JSON arguments".into()))?
        };
        let project = ctx.project().or_else(|| openidea_plugin::host::projects().ok().and_then(|v| v.into_iter().next()));
        let lang = Config::load().lang;
        match name {
            "list_project_macros" => {
                let Some(project) = project else {
                    return Ok(truncate_json(serde_json::json!({ "macros": [], "note": "no project open" }).to_string()));
                };
                let ws = workspace_for(&project);
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50).clamp(1, 200) as usize;
                let macros: Vec<serde_json::Value> = ws
                    .callables()
                    .into_iter()
                    .filter(|(_, name, _, _, _)| query.is_empty() || name.to_lowercase().contains(&query))
                    .take(limit)
                    .map(|(idx, name, kind, line, character)| {
                        serde_json::json!({
                            "name": name,
                            "kind": kind,
                            "file": ws.files[idx].rel,
                            "line": line,
                            "character": character,
                        })
                    })
                    .collect();
                Ok(truncate_json(serde_json::json!({ "macros": macros }).to_string()))
            }
            "get_template_symbols" => {
                let (path, text) = if let Some(arg_path) = mcp_path_arg(&args, project.as_ref().ok_or_else(|| Error::Invalid("path required".into()))?, "path") {
                    let project = project.as_ref().unwrap();
                    let text = project.read_file(&arg_path).map_err(|_| Error::NotFound(format!("template not found: {arg_path}")))?;
                    (arg_path, text)
                } else if let Some(editor) = ctx.editor() {
                    (editor.path(), editor.document()?.text)
                } else {
                    return Err(Error::Invalid("path or open editor required".into()));
                };
                let syms = mcp_template_symbols(&text);
                Ok(truncate_json(serde_json::json!({ "path": path, "symbols": syms }).to_string()))
            }
            "validate_template" => {
                let (path, text) = if let Some(raw) = args.get("text").and_then(|v| v.as_str()) {
                    (args.get("path").and_then(|v| v.as_str()).unwrap_or("inline.ftl").to_string(), raw.to_string())
                } else if let Some(arg_path) = project.as_ref().and_then(|p| mcp_path_arg(&args, p, "path")) {
                    let text = project.as_ref().unwrap().read_file(&arg_path).map_err(|_| Error::NotFound(format!("template not found: {arg_path}")))?;
                    (arg_path, text)
                } else if let Some(editor) = ctx.editor() {
                    (editor.path(), editor.document()?.text)
                } else {
                    return Err(Error::Invalid("path, text or open editor required".into()));
                };
                let mut cfg = Config::default();
                cfg.lang = lang;
                cfg.expression_checks = true;
                cfg.directive_arg_checks = true;
                cfg.function_arg_checks = true;
                cfg.version_checks = true;
                let diags: Vec<serde_json::Value> = problems_in_cfg(&path, &text, &cfg)
                    .into_iter()
                    .take(100)
                    .map(|p| {
                        let pos = position(&text, p.range.start);
                        serde_json::json!({
                            "line": pos.line,
                            "character": pos.character,
                            "severity": format!("{:?}", p.severity).to_lowercase(),
                            "code": p.code,
                            "message": localize_diagnostic(lang, p.code, &p.message),
                        })
                    })
                    .collect();
                Ok(truncate_json(serde_json::json!({ "path": path, "diagnostics": diags }).to_string()))
            }
            "resolve_import" => {
                let project = project.ok_or_else(|| Error::Invalid("no project open".into()))?;
                let rel = args.get("import").and_then(|v| v.as_str()).or_else(|| args.get("path").and_then(|v| v.as_str())).unwrap_or("");
                let from = mcp_path_arg(&args, &project, "from").or_else(|| ctx.editor().map(|e| e.path()));
                let resolved = if let Some(from) = from.as_deref() {
                    read_template(from, rel).map(|(abs, _)| abs)
                } else {
                    None
                };
                Ok(truncate_json(serde_json::json!({ "import": rel, "resolved": resolved, "exists": resolved.is_some() }).to_string()))
            }
            "explain_diagnostic" => {
                let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("");
                let explanation = explain_code(code, lang);
                Ok(truncate_json(serde_json::json!({ "code": code, "explanation": explanation }).to_string()))
            }
            _ => Err(Error::NotFound(format!("unknown MCP tool {tool}"))),
        }
    }
}
