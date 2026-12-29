#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

impl Plugin for FreeMarker {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        // Refresh theme-aware font inline labels on open/save, external file
        // changes, live edits and appearance/settings changes. Subscribing
        // needs the `events` capability (declared in plugin.toml).
        for kind in [EventKind::FileOpened, EventKind::FileSaved, EventKind::SettingsChanged] {
            let _ = openidea_plugin::host::subscribe(kind);
        }
        // Template path filters keep unrelated project files from waking the
        // plugin; live document edits arrive as `document-changed` and see the
        // unsaved buffer through `Project::read_file`.
        let globs: Vec<String> = TEMPLATE_EXTENSIONS.iter().map(|ext| format!("**/*.{ext}")).collect();
        let globs: Vec<&str> = globs.iter().map(String::as_str).collect();
        let _ = openidea_plugin::host::subscribe_paths("document-changed", &globs);
        if openidea_plugin::host::subscribe_paths("files-changed", &globs).is_err() {
            // Hosts without path subscriptions still get the unfiltered event.
            let _ = openidea_plugin::host::subscribe(EventKind::FilesChanged);
        }
        Ok(())
    }

    fn handle_events(&mut self, events: &[Event], _ctx: &Invocation) {
        invalidate_workspace_cache();
        for event in events {
            match event {
                // Payload-less event kinds arrive as `Other` with their name.
                Event::Other { kind, .. } if kind == "settings-changed" => self.refresh_open_labels(),
                Event::FileOpened(p) | Event::FileSaved(p) => {
                    if is_freemarker_path(p) {
                        self.update_end_labels(p);
                    }
                }
                Event::FilesChanged(changed) => {
                    let mut refreshed = 0;
                    for path in changed.created.iter().chain(changed.modified.iter()) {
                        if refreshed >= 8 {
                            break;
                        }
                        if is_freemarker_path(path) {
                            refreshed += 1;
                            self.update_end_labels(path);
                        }
                    }
                }
                Event::DocumentChanged(change) => {
                    if let Some(path) = changed_document_path(change) {
                        if is_freemarker_path(&path) {
                            // Live typing: at most a few open templates change
                            // at once, so refreshing one path is enough.
                            self.update_end_labels(&path);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn run_command(&mut self, id: &str, ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
        run_action_command(id, ctx, arg)
    }
}

/// Absolute path of the document a `DocumentChanged` event belongs to. Newer
/// hosts include the project root; older ones omit it, so fall back to the
/// open editor whose path ends with the project-relative path.
fn changed_document_path(change: &openidea_plugin::DocumentChanged) -> Option<String> {
    let rel = change.path.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.contains(':') {
        return None;
    }
    if let Some(root) = &change.project {
        let root = root.trim_end_matches(['/', '\\']);
        return Some(format!("{root}/{rel}"));
    }
    let suffix = format!("/{rel}");
    openidea_plugin::host::open_editors()
        .ok()?
        .into_iter()
        .map(|e| e.path)
        .find(|p| p.replace('\\', "/").ends_with(&suffix))
}

impl FreeMarker {
    /// Place compact, theme-aware inline labels at the end of closing directive
    /// lines using API 1.26 `set_font_labels`, so deeply nested FTL blocks show
    /// which directive they close without pushing code aside.
    fn update_end_labels(&self, path: &str) {
        let text = project_of(path)
            .and_then(|p| p.read_file(path).ok())
            .or_else(|| openidea_plugin::host::fs::read_file(path).ok());
        let Some(text) = text else { return };
        let text = clipped(&text);
        let (tags, _) = &*cached_tags(text);
        let line_starts = line_starts_of(text);
        let dark = matches!(openidea_plugin::host::appearance(), Appearance::Dark);
        let colors = DecorationColors {
            foreground: Some(if dark { "#9aa4b2".into() } else { "#64748b".into() }),
            background: Some(if dark { "#2a2f3a".into() } else { "#eef1f6".into() }),
        };
        let font = DecorationFont {
            family: Some(DecorationFontFamily::Monospace),
            size_percent: Some(85),
            weight: Some(DecorationFontWeight::Medium),
            style: None,
        };
        let mut open: Vec<&Tag> = Vec::new();
        let mut labels: Vec<FontInlineLabel> = Vec::new();
        for tag in tags.iter() {
            if tag.closing {
                if let Some(pos) = open.iter().rposition(|t| t.name == tag.name) {
                    let opener = open.remove(pos);
                    let end_line = line_of_offset(&line_starts, tag.range.end);
                    if end_line != line_of_offset(&line_starts, opener.range.start) && labels.len() < 200 {
                        let line_idx = end_line as usize;
                        let line_end = if line_idx + 1 < line_starts.len() {
                            line_starts[line_idx + 1].saturating_sub(1)
                        } else {
                            text.len()
                        };
                        let line_str = text[line_starts[line_idx]..line_end].trim_end_matches('\r');
                        let col = line_str.encode_utf16().count() as u32;
                        let label = format!("⇐{}", tag.name);
                        if label.chars().count() <= 8 {
                            labels.push(FontInlineLabel {
                                position: Position { line: end_line, character: col },
                                text: label,
                                colors: Some(colors.clone()),
                                font: Some(font.clone()),
                            });
                        }
                    }
                }
                continue;
            }
            let self_closing = text[tag.range.clone()].trim_end().ends_with("/>");
            if BLOCK_TAGS.contains(&tag.name.as_str()) && !self_closing {
                open.push(tag);
            }
        }
        let _ = openidea_plugin::host::set_font_labels(path, "freemarker.end-tags", &labels);
    }

    /// Recompute labels for every open template, e.g. after the theme changed
    /// so the slate colours match the new light/dark appearance.
    fn refresh_open_labels(&self) {
        let Ok(editors) = openidea_plugin::host::open_editors() else { return };
        for editor in editors.iter().filter(|e| is_freemarker_path(&e.path)).take(8) {
            self.update_end_labels(&editor.path);
        }
    }
}

