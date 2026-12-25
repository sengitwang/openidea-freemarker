#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

impl Plugin for FreeMarker {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        // API 1.25/1.26: refresh theme-aware font inline labels on open/save.
        let _ = openidea_plugin::host::subscribe(EventKind::FileOpened);
        let _ = openidea_plugin::host::subscribe(EventKind::FileSaved);
        Ok(())
    }

    fn handle_events(&mut self, events: &[Event], _ctx: &Invocation) {
        for event in events {
            let path = match event {
                Event::FileOpened(p) | Event::FileSaved(p) => p.as_str(),
                _ => continue,
            };
            if !path.ends_with(".ftl") && !path.ends_with(".ftlh") && !path.ends_with(".ftl.html") {
                continue;
            }
            self.update_end_labels(path);
        }
    }

    fn run_command(&mut self, id: &str, _ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(format!("unknown command {id}")))
    }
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
}

