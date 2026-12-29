#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Prettier-style formatter (port of prettier-plugin-freemarker) ----
//
// Mirrors the Prettier plugin's printer: logical lines (long lines broken at
// spaces, multi-line `<@macro ... />` calls joined when they end with `/>`),
// then one pass of nesting counters for FTL blocks, JSON brackets, HTML tags
// and macro calls. Inline blocks (single-line `<#if>...</#if>`, `<tag>...</tag>`,
// `<@macro .../>`, ...) never change the counters.

/// Inline HTML tags: an opening tag whose closing tag is on the same line stays inline.
pub(crate) const INLINE_HTML_TAGS: &[&str] = &["span", "b", "i", "em", "strong", "small", "label", "a"];
/// Prettier's default print width: longer logical lines are broken at spaces.
/// The user's `printWidth` setting ([contributes.settings]) overrides this per
/// format call.
pub(crate) const PRINT_WIDTH: usize = 80;

/// The effective print width: the user's `printWidth` setting (JSON integer,
/// clamped to 40..=200) or Prettier's 80 when unset or malformed. Read per
/// format call — the host resolves project-over-global and caches it.
pub(crate) fn effective_print_width() -> usize {
    match openidea_plugin::host::setting("printWidth") {
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .or_else(|| serde_json::from_str::<usize>(v.trim()).ok())
            .map(|w| w.clamp(40, 200))
            .unwrap_or(PRINT_WIDTH),
        None => PRINT_WIDTH,
    }
}

#[derive(Default)]
pub(crate) struct FmtState {
    pub(crate) ftl: i32,
    pub(crate) json: i32,
    pub(crate) html: i32,
    pub(crate) macros: i32,
    pub(crate) pending_html_multiline: i32,
    /// One entry per open `<#switch>`: whether it already had a `<#case>`/`<#default>`.
    pub(crate) switch_stack: Vec<bool>,
}

pub(crate) fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(crate) fn find_sub(cs: &[char], pat: &str) -> Option<usize> {
    let p: Vec<char> = pat.chars().collect();
    if p.is_empty() || p.len() > cs.len() {
        return None;
    }
    (0..=cs.len() - p.len()).find(|&i| cs[i..i + p.len()] == p[..])
}

/// End index (exclusive) of a FreeMarker directive name (`[A-Za-z_][A-Za-z0-9_.-]*`) at `at`.
pub(crate) fn parse_ftl_name(cs: &[char], at: usize) -> Option<usize> {
    if at >= cs.len() {
        return None;
    }
    let c = cs[at];
    if !(c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    let mut i = at + 1;
    while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '_' || cs[i] == '.' || cs[i] == '-') {
        i += 1;
    }
    Some(i)
}

/// End index (exclusive) of an HTML tag name `[A-Za-z][A-Za-z0-9-]*` or `${...}` at `at`.
pub(crate) fn parse_tag_name(cs: &[char], at: usize) -> Option<usize> {
    if at >= cs.len() {
        return None;
    }
    if cs[at] == '$' && cs.get(at + 1) == Some(&'{') {
        let mut i = at + 2;
        while i < cs.len() && cs[i] != '}' {
            i += 1;
        }
        return (i < cs.len()).then_some(i + 1);
    }
    if !cs[at].is_ascii_alphabetic() {
        return None;
    }
    let mut i = at + 1;
    while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '-') {
        i += 1;
    }
    Some(i)
}

/// End index of `</NAME\s*>` at `at` (char index), or `None`.
pub(crate) fn match_html_close(cs: &[char], at: usize) -> Option<usize> {
    if cs.get(at) != Some(&'<') || cs.get(at + 1) != Some(&'/') {
        return None;
    }
    let mut i = parse_tag_name(cs, at + 2)?;
    while i < cs.len() && cs[i].is_whitespace() {
        i += 1;
    }
    (cs.get(i) == Some(&'>')).then_some(i + 1)
}

pub(crate) fn count_html_closing_tags(cs: &[char]) -> i32 {
    let mut count = 0;
    let mut i = 0;
    while i < cs.len() {
        if let Some(end) = match_html_close(cs, i) {
            count += 1;
            i = end;
        } else {
            i += 1;
        }
    }
    count
}

pub(crate) fn count_leading_html_closings(t: &str) -> i32 {
    let cs: Vec<char> = t.trim().chars().collect();
    let mut count = 0;
    let mut i = 0;
    while let Some(end) = match_html_close(&cs, i) {
        count += 1;
        i = end;
        while i < cs.len() && cs[i].is_whitespace() {
            i += 1;
        }
    }
    count
}

pub(crate) fn has_prefix_kw(t: &str, prefix: &str) -> bool {
    t.strip_prefix(prefix)
        .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
}

pub(crate) fn is_ftl_closing_tag(t: &str) -> bool {
    t.starts_with("</#")
}

pub(crate) fn is_else_like(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("<#") else {
        return false;
    };
    ["else", "elseif", "recover"].iter().any(|kw| {
        rest.strip_prefix(kw)
            .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
    })
}

pub(crate) fn is_case_like(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("<#") else {
        return false;
    };
    ["case", "default"].iter().any(|kw| {
        rest.strip_prefix(kw)
            .is_some_and(|r| r.chars().next().map_or(true, |c| !is_word_char(c)))
    })
}

pub(crate) fn is_ftl_block_opener(t: &str) -> bool {
    if (t.starts_with("<#assign") || t.starts_with("<#local") || t.starts_with("<#global")) && !t.contains('=') {
        return true;
    }
    ["<#if", "<#list", "<#macro", "<#function", "<#switch", "<#attempt", "<#compress", "<#escape"]
        .iter()
        .any(|p| t.starts_with(p))
}

pub(crate) fn is_html_opener(t: &str) -> bool {
    if !t.starts_with('<') {
        return false;
    }
    if ["</", "<#", "[#", "<@", "<!", "<?"].iter().any(|p| t.starts_with(p)) {
        return false;
    }
    if t.ends_with("/>") {
        return false;
    }
    let cs: Vec<char> = t.chars().collect();
    let tag_name: Option<String> = parse_tag_name(&cs, 1).map(|end| cs[1..end].iter().collect());
    let normalized = tag_name
        .as_ref()
        .filter(|n| !n.starts_with("${"))
        .map(|n| n.to_ascii_lowercase());
    if let Some(n) = normalized {
        if INLINE_HTML_TAGS.contains(&n.as_str()) {
            if let Some(gt) = cs.iter().position(|&c| c == '>') {
                let after: Vec<char> = cs[gt + 1..].to_vec();
                let pat = format!("</{n}");
                if let Some(pos) = find_sub(&after, &pat) {
                    let next = after.get(pos + pat.chars().count());
                    if next.map_or(true, |c| !is_word_char(*c)) {
                        return false;
                    }
                }
            }
            return true;
        }
    }
    true
}

pub(crate) fn is_macro_opener(t: &str) -> bool {
    if t.contains("/>") || t.contains("</@") {
        return false;
    }
    let Some(rest) = t.strip_prefix("<@") else {
        return false;
    };
    let cs: Vec<char> = rest.chars().collect();
    parse_ftl_name(&cs, 0).is_some()
}

pub(crate) fn is_macro_closing(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("</@") else {
        return false;
    };
    let cs: Vec<char> = rest.chars().collect();
    let Some(end) = parse_ftl_name(&cs, 0) else {
        return false;
    };
    cs.get(end) == Some(&'>')
}

pub(crate) fn is_inline_assign_block(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    let Some(p) = find_sub(&cs, "<#assign") else {
        return false;
    };
    let after_kw = p + 8;
    if after_kw < cs.len() && is_word_char(cs[after_kw]) {
        return false;
    }
    let Some(gt) = cs.iter().skip(after_kw).position(|&c| c == '>') else {
        return false;
    };
    let from = after_kw + gt + 1;
    find_sub(&cs[from..], "</#assign>").is_some()
}

pub(crate) fn is_inline_ftl_block(t: &str) -> bool {
    t.starts_with("<#") && t.contains("</#")
}

pub(crate) fn is_inline_html_block(t: &str) -> bool {
    if !t.starts_with('<') {
        return false;
    }
    if ["</", "<#", "<@", "<!", "<?"].iter().any(|p| t.starts_with(p)) {
        return false;
    }
    let cs: Vec<char> = t.chars().collect();
    if cs.first() != Some(&'<') {
        return false;
    }
    let Some(name_end) = parse_tag_name(&cs, 1) else {
        return false;
    };
    match cs.get(name_end) {
        Some(c) if c.is_whitespace() || *c == '>' => {}
        _ => return false,
    }
    let tag: Vec<char> = cs[1..name_end].to_vec();
    let Some(gt) = cs.iter().position(|&c| c == '>') else {
        return false;
    };
    let rest = &cs[gt + 1..];
    let mut i = 0;
    while i + 1 < rest.len() {
        if rest[i] == '<' && rest[i + 1] == '/' {
            let mut j = i + 2;
            while j < rest.len() && rest[j].is_whitespace() {
                j += 1;
            }
            if rest[j..].starts_with(&tag) {
                let mut k = j + tag.len();
                while k < rest.len() && rest[k].is_whitespace() {
                    k += 1;
                }
                if rest.get(k) == Some(&'>') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn is_inline_macro_block(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i + 1 < cs.len() {
        if cs[i] == '<' && cs[i + 1] == '@' {
            if let Some(name_end) = parse_ftl_name(&cs, i + 2) {
                let boundary = cs.get(name_end).map_or(true, |c| !is_word_char(*c));
                if boundary {
                    let name: Vec<char> = cs[i + 2..name_end].to_vec();
                    if let Some(gt_rel) = cs[name_end..].iter().position(|&c| c == '>') {
                        let mut k = name_end + gt_rel + 1;
                        while k + 2 < cs.len() {
                            if cs[k] == '<' && cs[k + 1] == '/' && cs[k + 2] == '@' {
                                let n2 = k + 3;
                                if cs[n2..].starts_with(&name) && cs.get(n2 + name.len()) == Some(&'>') {
                                    return true;
                                }
                            }
                            k += 1;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn is_self_closing_macro_line(t: &str) -> bool {
    t.starts_with("<@") && t.ends_with("/>") && !t.contains("</@")
}

pub(crate) fn is_inline_line(t: &str) -> bool {
    is_inline_assign_block(t)
        || is_inline_ftl_block(t)
        || is_inline_html_block(t)
        || is_inline_macro_block(t)
        || is_self_closing_macro_line(t)
}

pub(crate) fn contains_html_tag(cs: &[char]) -> bool {
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '<' {
            let mut j = i + 1;
            if cs.get(j) == Some(&'/') {
                j += 1;
            }
            if parse_tag_name(cs, j).is_some() {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn push_piece(trimmed: &[char], parts: &mut Vec<String>, start: &mut usize, last_breakable: &mut isize, end_index: usize) {
    let end = end_index.min(trimmed.len().saturating_sub(1));
    let piece: String = trimmed[*start..=end].iter().collect();
    let piece = piece.trim();
    if !piece.is_empty() {
        parts.push(piece.to_string());
    }
    *start = end + 1;
    while *start < trimmed.len() && trimmed[*start].is_whitespace() {
        *start += 1;
    }
    *last_breakable = -1;
}

/// Break a line longer than `print_width` at spaces outside tags/strings, or
/// between a tag and the next tag.
pub(crate) fn split_long_line(line: &str, print_width: usize) -> Vec<String> {
    let trimmed: Vec<char> = line.trim().chars().collect();
    if trimmed.len() <= print_width {
        return vec![line.trim().to_string()];
    }
    let contains_html = contains_html_tag(&trimmed);
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut last_breakable: isize = -1;
    let (mut in_single, mut in_double, mut in_tag) = (false, false, false);
    let len = trimmed.len();
    let mut i = 0usize;
    while i < len {
        let ch = trimmed[i];
        let prev = if i > 0 { Some(trimmed[i - 1]) } else { None };
        let escaped = prev == Some('\\');

        if !in_tag && !escaped && ch == '<' && !in_single && !in_double {
            in_tag = true;
        }
        if in_tag && !escaped {
            if ch == '"' && !in_single {
                in_double = !in_double;
            } else if ch == '\'' && !in_double {
                in_single = !in_single;
            }
        }
        if contains_html && !in_tag && !in_single && !in_double && ch.is_whitespace() {
            last_breakable = i as isize;
        }
        if in_tag && !in_single && !in_double && ch == '>' {
            in_tag = false;
            let mut j = i + 1;
            while j < len && trimmed[j].is_whitespace() {
                j += 1;
            }
            if j < len && trimmed[j] == '<' {
                push_piece(&trimmed, &mut parts, &mut start, &mut last_breakable, i);
                i = j;
                continue;
            }
            if contains_html {
                last_breakable = i as isize;
            }
        }
        if contains_html && (i + 1 - start) > print_width && last_breakable >= start as isize {
            let lb = last_breakable as usize;
            push_piece(&trimmed, &mut parts, &mut start, &mut last_breakable, lb);
            i = start;
            continue;
        }
        i += 1;
    }
    let tail: String = trimmed[start.min(len)..].iter().collect();
    let tail = tail.trim();
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }
    if parts.is_empty() {
        vec![trimmed.iter().collect()]
    } else {
        parts
    }
}

pub(crate) fn flush_pending(pending: &mut Option<Vec<String>>, logical: &mut Vec<String>, print_width: usize, force_split: bool) {
    let Some(parts) = pending.take() else {
        return;
    };
    let trimmed_parts: Vec<String> = parts.iter().map(|l| l.trim().to_string()).collect();
    let joined = trimmed_parts.join(" ");
    let should_join = !force_split && joined.trim_end().ends_with("/>");
    let targets: Vec<String> = if should_join { vec![joined] } else { trimmed_parts };
    for line in targets {
        let pieces = split_long_line(&line, print_width);
        if pieces.is_empty() {
            logical.push(String::new());
        } else {
            logical.extend(pieces);
        }
    }
}

/// Split/join physical lines into the logical lines the printer indents.
pub(crate) fn build_logical_lines(raw_lines: &[&str], print_width: usize) -> Vec<String> {
    let mut logical: Vec<String> = Vec::new();
    let mut pending: Option<Vec<String>> = None;
    for raw in raw_lines {
        let trimmed = raw.trim();
        if let Some(parts) = pending.as_mut() {
            parts.push(trimmed.to_string());
            if trimmed.ends_with('>') {
                let force_split = !trimmed.ends_with("/>");
                flush_pending(&mut pending, &mut logical, print_width, force_split);
            }
            continue;
        }
        if trimmed.is_empty() {
            logical.push(String::new());
            continue;
        }
        if trimmed.starts_with("<@") && !trimmed.ends_with('>') && !trimmed.contains("</@") {
            pending = Some(vec![trimmed.to_string()]);
            continue;
        }
        let pieces = split_long_line(trimmed, print_width);
        if pieces.is_empty() {
            logical.push(String::new());
        } else {
            logical.extend(pieces);
        }
    }
    flush_pending(&mut pending, &mut logical, print_width, true);
    logical
}

pub(crate) fn format_logical(logical: &[String], unit: &str, state: &mut FmtState) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for line in logical {
        let t = line.trim();
        if t.is_empty() {
            result.push(String::new());
            continue;
        }
        let cs: Vec<char> = t.chars().collect();
        let total_html_closings = count_html_closing_tags(&cs);
        let leading_html_closings = count_leading_html_closings(t);
        let html_closings_after = (total_html_closings - leading_html_closings).max(0);

        if is_inline_line(t) {
            let total = state.ftl + state.json + state.html + state.macros;
            result.push(format!("{}{}", unit.repeat(total.max(0) as usize), t));
            continue;
        }

        let json_close = t.starts_with('}') || t.starts_with(']');
        let json_open = t.ends_with('{') || t.ends_with('[');
        let self_closing = t.ends_with("/>");
        let is_case_line = is_case_like(t);
        let is_else_line = is_else_like(t);
        let ftl_close_line = is_ftl_closing_tag(t);
        let is_switch_opener = has_prefix_kw(t, "<#switch");
        let is_switch_closing = t.starts_with("</#switch>");
        let is_macro_closing_line = is_macro_closing(t) || t == "/>";
        let is_macro_opening = is_macro_opener(t);
        let is_html_opening = is_html_opener(t);

        // Pre-adjustments: dedent for the printed line.
        if is_switch_closing && !state.switch_stack.is_empty() {
            let had_case = state.switch_stack.pop().unwrap_or(false);
            if had_case && state.ftl > 0 {
                state.ftl -= 1;
            }
        }
        if ftl_close_line && state.ftl > 0 {
            state.ftl -= 1;
        }
        if is_else_line && state.ftl > 0 {
            state.ftl -= 1;
        }
        if is_case_line && state.ftl > 0 && state.switch_stack.last().copied().unwrap_or(false) {
            state.ftl -= 1;
        }
        if json_close && state.json > 0 {
            state.json -= 1;
        }
        if leading_html_closings > 0 && state.html > 0 {
            let dec = leading_html_closings.min(state.html);
            state.html -= dec;
            state.pending_html_multiline = (state.pending_html_multiline - dec).max(0);
        }
        if is_macro_closing_line && state.macros > 0 {
            state.macros -= 1;
        }

        let total = state.ftl + state.json + state.html + state.macros;
        result.push(format!("{}{}", unit.repeat(total.max(0) as usize), t));

        // Post-adjustments: depth for the following lines.
        if json_open {
            state.json += 1;
        }
        if is_ftl_block_opener(t) && !self_closing {
            state.ftl += 1;
        }
        if (is_else_line || is_case_line) && !self_closing {
            state.ftl += 1;
        }
        if is_switch_opener && !self_closing {
            state.switch_stack.push(false);
        }
        if is_case_line {
            if let Some(last) = state.switch_stack.last_mut() {
                *last = true;
            }
        }
        if is_html_opening {
            state.html += 1;
            if !t.ends_with("/>") {
                state.pending_html_multiline += 1;
            }
        }
        if is_macro_opening {
            state.macros += 1;
        }
        if html_closings_after > 0 {
            let dec = html_closings_after.min(state.html);
            state.html -= dec;
            state.pending_html_multiline = (state.pending_html_multiline - dec).max(0);
        }
        if state.pending_html_multiline > 0 && !t.starts_with('<') && t.ends_with("/>") {
            state.pending_html_multiline -= 1;
            if self_closing && state.html > 0 {
                state.html -= 1;
            }
        }
    }
    result
}

/// `indentSize` plugin setting (0 = follow editor `FormatOptions`).
pub(crate) fn effective_indent_size() -> usize {
    openidea_plugin::host::setting("indentSize")
        .and_then(|v| {
            v.trim().parse::<usize>().ok().or_else(|| serde_json::from_str::<usize>(v.trim()).ok())
        })
        .map(|n| n.clamp(0, 8))
        .unwrap_or(0)
}

/// `blankLinesAfterMacro` plugin setting (0-3 blank lines after macro blocks).
pub(crate) fn blank_lines_after_macro() -> usize {
    openidea_plugin::host::setting("blankLinesAfterMacro")
        .and_then(|v| {
            v.trim().parse::<usize>().ok().or_else(|| serde_json::from_str::<usize>(v.trim()).ok())
        })
        .map(|n| n.clamp(0, 3))
        .unwrap_or(0)
}

pub(crate) fn format_unit_with(options: &FormatOptions, indent_size: usize) -> String {
    if indent_size > 0 {
        return " ".repeat(indent_size.clamp(1, 8));
    }
    if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 8) as usize)
    } else {
        "\t".to_string()
    }
}

#[cfg(test)]
pub(crate) fn format_unit(options: &FormatOptions) -> String {
    format_unit_with(options, 0)
}

pub(crate) fn apply_blank_lines(lines: Vec<String>, count: usize) -> Vec<String> {
    if count == 0 {
        return lines;
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let is_macro_end = matches!(line.trim(), "</#macro>" | "</#function>");
        out.push(line);
        if is_macro_end {
            for _ in 0..count {
                if out.last().is_some_and(|l| !l.trim().is_empty()) {
                    out.push(String::new());
                }
            }
        }
    }
    out
}

/// Format the whole document (or the selected lines) in the Prettier style of
/// prettier-plugin-freemarker. Output uses `\n` line endings.
/// Lines inside `<pre>` / `<textarea>` keep their exact bytes (whitespace is
/// significant there). We swap them for short unique placeholders so the
/// formatter cannot re-indent or reflow them, then restore them verbatim.
pub(crate) fn protect_verbatim_lines(raw: &[&str]) -> (Vec<String>, Vec<Option<String>>) {
    let mut placeholders = Vec::with_capacity(raw.len());
    let mut saved: Vec<Option<String>> = vec![None; raw.len()];
    let mut close_tag: Option<String> = None;
    // `prettier-ignore` comment: the next non-empty line is kept byte-for-byte.
    let mut ignore_next = false;
    for (idx, line) in raw.iter().enumerate() {
        let trimmed = line.trim();
        let is_ignore_comment = trimmed == "<#-- prettier-ignore -->" || trimmed == "<!-- prettier-ignore -->";
        if ignore_next && !trimmed.is_empty() && !is_ignore_comment {
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
            ignore_next = false;
            continue;
        }
        if is_ignore_comment {
            placeholders.push((*line).to_string());
            saved[idx] = None;
            if close_tag.is_none() {
                ignore_next = true;
            }
            continue;
        }
        if let Some(close) = &close_tag {
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
            if line.to_ascii_lowercase().contains(close) {
                close_tag = None;
            }
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("<pre") && !lower.contains("</pre>") {
            close_tag = Some("</pre>".to_string());
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
        } else if lower.contains("<textarea") && !lower.contains("</textarea>") {
            close_tag = Some("</textarea>".to_string());
            placeholders.push(format!("FMVERBATIM{idx}"));
            saved[idx] = Some((*line).to_string());
        } else {
            placeholders.push((*line).to_string());
        }
    }
    (placeholders, saved)
}

pub(crate) fn restore_verbatim_lines(out: String, saved: &[Option<String>], base: usize) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(out.len());
    for (row, line) in out.split('\n').enumerate() {
        if let Some(rest) = line.trim().strip_prefix("FMVERBATIM") {
            if let Ok(idx) = rest.parse::<usize>() {
                if let Some(Some(original)) = saved.get(base + idx) {
                    if row > 0 {
                        result.push('\n');
                    }
                    result.push_str(original);
                    continue;
                }
            }
        }
        if row > 0 {
            result.push('\n');
        }
        let _ = write!(result, "{line}");
    }
    result
}

#[cfg(test)]
pub(crate) fn format_edits(text: &str, range: Option<EditorRange>, options: &FormatOptions, width: usize) -> Vec<TextEdit> {
    format_edits_with(text, range, options, width, 0, 0)
}

pub(crate) fn format_edits_with(
    text: &str,
    range: Option<EditorRange>,
    options: &FormatOptions,
    width: usize,
    indent_size: usize,
    blank_lines: usize,
) -> Vec<TextEdit> {
    format_edits_full(text, range, options, width, indent_size, blank_lines, None)
}

/// Full formatter entry point: also honours `.editorconfig`/`.prettierrc`
/// `useTabs` and the plugin settings through `use_tabs` (`None` keeps the
/// editor's `FormatOptions`).
pub(crate) fn format_edits_full(
    text: &str,
    range: Option<EditorRange>,
    options: &FormatOptions,
    width: usize,
    indent_size: usize,
    blank_lines: usize,
    use_tabs: Option<bool>,
) -> Vec<TextEdit> {
    let unit = match use_tabs {
        Some(true) => "\t".to_string(),
        Some(false) => " ".repeat(if indent_size > 0 { indent_size.clamp(1, 8) } else { options.tab_size.clamp(1, 8) as usize }),
        None => format_unit_with(options, indent_size),
    };
    let original: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let (protected_raw, saved) = protect_verbatim_lines(&original);
    let raw: Vec<&str> = protected_raw.iter().map(String::as_str).collect();
    let n = raw.len();

    let (l0, l1) = match range {
        Some(r) => {
            let l0 = (r.start.line as usize).min(n - 1);
            let mut l1 = (r.end.line as usize).min(n - 1);
            if l1 > l0 && r.end.character == 0 {
                l1 -= 1;
            }
            (l0, l1)
        }
        None => (0, n - 1),
    };
    if l0 > l1 {
        return Vec::new();
    }

    let mut starts = Vec::with_capacity(n);
    let mut offset = 0usize;
    for line in text.split('\n') {
        starts.push(offset);
        offset += line.len() + 1;
    }

    let (span_start, span_end, replacement) = if l0 == 0 && l1 == n - 1 {
        let logical = build_logical_lines(&raw, width);
        let mut state = FmtState::default();
        let out = apply_blank_lines(format_logical(&logical, &unit, &mut state), blank_lines).join("\n");
        let out = restore_verbatim_lines(out, &saved, 0);
        (0usize, text.len(), out)
    } else {
        // Run the formatter over the prefix to get the nesting state at l0.
        let prefix = build_logical_lines(&raw[..l0], width);
        let mut state = FmtState::default();
        let _ = format_logical(&prefix, &unit, &mut state);
        let slice = build_logical_lines(&raw[l0..=l1], width);
        let out = apply_blank_lines(format_logical(&slice, &unit, &mut state), blank_lines).join("\n");
        let out = restore_verbatim_lines(out, &saved, l0);
        let start = starts[l0];
        if l1 + 1 < n {
            (start, starts[l1 + 1], format!("{out}\n"))
        } else {
            (start, text.len(), out)
        }
    };
    if text[span_start..span_end] == replacement {
        return Vec::new();
    }
    vec![TextEdit {
        range: EditorRange::new(position(text, span_start), position(text, span_end)),
        text: replacement,
    }]
}

/// Byte range of the identifier-like word at `offset` (or touching it).
pub(crate) fn word_at(text: &str, offset_at: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    if offset_at > b.len() {
        return None;
    }
    let mut start = offset_at;
    while start > 0 && is_ident(b[start - 1]) {
        start -= 1;
    }
    let mut end = offset_at;
    while end < b.len() && is_ident(b[end]) {
        end += 1;
    }
    (start < end).then_some((start, end))
}

/// Find the header `<#macro name ...>` (or function/assign/global/local) of a
/// declaration named `name` in the same document; byte range of the header.
pub(crate) fn find_decl_header(text: &str, name: &str) -> Option<(usize, usize)> {
    let (tags, _) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function" | "assign" | "global" | "local") {
            continue;
        }
        let Some(arg) = &tag.argument else { continue };
        let raw = &text[arg.clone()];
        let trimmed = raw.trim_start();
        if trimmed
            .strip_prefix(name)
            .is_some_and(|rest| rest.as_bytes().first().map_or(true, |c| !is_ident(*c)))
        {
            return Some((tag.range.start, tag.range.end));
        }
    }
    None
}

/// 0-based line number of a byte offset, using a precomputed line-start table.
pub(crate) fn line_of_offset(line_starts: &[usize], at: usize) -> u32 {
    (line_starts.partition_point(|s| *s <= at) - 1) as u32
}

pub(crate) fn line_starts_of(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// First call site of a same-document macro/function, for line markers.
pub(crate) fn find_call_site(text: &str, name: &str) -> Option<(usize, usize)> {
    let (_, comments) = &*cached_tags(text);
    for call in cached_calls(text, comments).iter() {
        if call.name == name && call.ns.is_none() {
            return Some((call.name_range.start, call.name_range.end));
        }
    }
    let pat = format!("${{{name}(");
    let at = text.find(&pat)? + 2;
    Some((at, at + name.len()))
}

/// Number of references to a declaration in the current document, for code lenses
/// and lazy verification of unused-declaration refactorings.
pub(crate) fn count_references(text: &str, name: &str) -> usize {
    let (_, comments) = &*cached_tags(text);
    let mut n = cached_calls(text, comments)
        .iter()
        .filter(|c| c.name == name && c.ns.is_none())
        .count();
    for interp in cached_interps(text).iter() {
        let body = &text[interp.range.clone()];
        let b = body.as_bytes();
        let mut i = 0;
        while i + name.len() <= b.len() {
            if &body[i..i + name.len()] == name
                && (i == 0 || !is_ident(b[i - 1]))
                && (i + name.len() >= b.len() || !is_ident(b[i + name.len()]))
            {
                n += 1;
                i += name.len();
            } else {
                i += 1;
            }
        }
    }
    n.min(999)
}

/// Whole block range opened by the tag at `start`, for macro/function refactors.
pub(crate) fn block_at(tags: &[Tag], start: usize) -> Option<Range<usize>> {
    let header = tags.iter().find(|t| t.range.start == start)?;
    if header.name == "macro" || header.name == "function" {
        let mut depth = 0i32;
        for tag in tags.iter().filter(|t| t.name == header.name && t.range.start >= start) {
            if tag.closing {
                depth -= 1;
                if depth == 0 {
                    return Some(start..tag.range.end);
                }
            } else {
                depth += 1;
            }
        }
        None
    } else {
        Some(header.range.clone())
    }
}

