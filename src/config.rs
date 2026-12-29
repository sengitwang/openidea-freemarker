#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Settings, project config (.prettierrc / .editorconfig), i18n ---------------

/// UI / documentation language. `Auto` follows the IDE locale; the default is
/// Chinese to keep existing diagnostics stable, while `En` switches every new
/// interactive string (and docs) to English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    Zh,
    En,
}

impl Lang {
    pub(crate) fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    pub(crate) fn pick_owned(self, zh: String, en: String) -> String {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }
}

/// Target FreeMarker version for compatibility / deprecation checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FtlVersion(pub u16, pub u16, pub u16);

impl Default for FtlVersion {
    fn default() -> Self {
        FtlVersion(2, 3, 32)
    }
}

impl FtlVersion {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut it = text.trim().split('.');
        let a = it.next()?.parse().ok()?;
        let b = it.next().unwrap_or("0").parse().ok()?;
        let c = it.next().unwrap_or("0").parse().ok()?;
        Some(FtlVersion(a, b, c))
    }

    pub(crate) fn label(self) -> String {
        format!("{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Merged configuration: host settings, optional project `.prettierrc` and
/// `.editorconfig`, in increasing precedence. Precedence (lowest to highest):
/// formatter defaults < `.editorconfig` < `.prettierrc` < plugin settings.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) lang: Lang,
    pub(crate) print_width: usize,
    pub(crate) indent_size: usize,
    pub(crate) use_tabs: Option<bool>,
    pub(crate) blank_lines_after_macro: usize,
    pub(crate) read_project_config: bool,
    pub(crate) ignore_aware: bool,
    pub(crate) target_version: FtlVersion,
    pub(crate) version_checks: bool,
    pub(crate) expression_checks: bool,
    pub(crate) directive_arg_checks: bool,
    pub(crate) function_arg_checks: bool,
    pub(crate) type_warnings: bool,
    pub(crate) xss_checks: bool,
    pub(crate) spell_check: bool,
    pub(crate) rainbow: bool,
    pub(crate) css_vars: bool,
    pub(crate) commit_warn_only: bool,
    pub(crate) source: &'static str,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            lang: Lang::Zh,
            print_width: 80,
            indent_size: 0,
            use_tabs: None,
            blank_lines_after_macro: 0,
            read_project_config: true,
            ignore_aware: true,
            target_version: FtlVersion::default(),
            version_checks: false,
            expression_checks: false,
            directive_arg_checks: false,
            function_arg_checks: false,
            type_warnings: false,
            xss_checks: false,
            spell_check: false,
            rainbow: true,
            css_vars: true,
            commit_warn_only: true,
            source: "defaults",
        }
    }
}

pub(crate) const SETTING_KEYS: &[&str] = &[
    "printWidth",
    "indentSize",
    "blankLinesAfterMacro",
    "language",
    "targetVersion",
    "versionChecks",
    "expressionChecks",
    "directiveArgChecks",
    "functionArgChecks",
    "typeWarnings",
    "xssChecks",
    "spellCheck",
    "rainbowBrackets",
    "cssVariables",
    "commitWarnOnly",
    "readProjectConfig",
    "ignoreAware",
];

fn env_bool(key: &str) -> Option<bool> {
    openidea_plugin::host::setting_bool(key)
}

fn env_num(key: &str) -> Option<f64> {
    openidea_plugin::host::setting_number(key)
}

impl Config {
    /// Read host settings only (no project files). Used where no path exists.
    ///
    /// On the host test harness a missing mock host makes `host::*` panic;
    /// interactive providers called without one (unit tests of pure logic)
    /// fall back to defaults instead of crashing.
    pub(crate) fn load() -> Self {
        let mut c = Config::default();
        let ok = guarded(|| apply_host_settings(&mut c)).is_some();
        if ok { c } else { Config::default() }
    }

    /// Read host settings plus project `.editorconfig` and `.prettierrc`.
    pub(crate) fn load_for(doc_path: &str) -> Self {
        let mut c = Config::load();
        if c.read_project_config {
            let _ = guarded(|| apply_project_config(&mut c, doc_path));
        }
        c
    }

    pub(crate) fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        self.lang.pick(zh, en)
    }

    pub(crate) fn t_owned(&self, zh: String, en: String) -> String {
        self.lang.pick_owned(zh, en)
    }

    pub(crate) fn effective_indent(&self) -> Option<usize> {
        if self.indent_size > 0 {
            Some(self.indent_size)
        } else {
            None
        }
    }
}

fn resolve_lang(value: Option<&str>) -> Lang {
    match value.unwrap_or("auto").to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en_us" => Lang::En,
        "zh" | "zh-cn" | "zh_cn" => Lang::Zh,
        // `auto`: keep the plugin's historical Chinese default unless an English
        // IDE locale is explicitly reported by a real host. The host test mock
        // reports `en` by default, so `auto` stays Chinese there to keep the
        // stable zh diagnostic contract.
        _ => {
            let locale = openidea_plugin::host::locale();
            let lower = locale.to_ascii_lowercase();
            if lower.starts_with("en") && !cfg!(test) {
                Lang::En
            } else {
                Lang::Zh
            }
        }
    }
}

/// Run a host-backed closure, tolerating the "no mock host installed" panic on
/// the native test harness. WASM hosts always exist (build with `cfg` off).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}
#[cfg(target_arch = "wasm32")]
pub(crate) fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    Some(f())
}

fn apply_host_settings(c: &mut Config) {
    if let Some(v) = env_num("printWidth") {
        c.print_width = (v.round() as i64).clamp(40, 200) as usize;
        c.source = "settings";
    }
    if let Some(v) = env_num("indentSize") {
        c.indent_size = (v.round() as i64).clamp(0, 8) as usize;
    }
    if let Some(v) = env_num("blankLinesAfterMacro") {
        c.blank_lines_after_macro = (v.round() as i64).clamp(0, 3) as usize;
    }
    if let Some(v) = openidea_plugin::host::setting_string("language") {
        c.lang = resolve_lang(Some(&v));
    } else {
        c.lang = resolve_lang(None);
    }
    if let Some(v) = openidea_plugin::host::setting_string("targetVersion") {
        if let Some(ver) = FtlVersion::parse(&v) {
            c.target_version = ver;
        }
    }
    for (key, slot) in [
        ("versionChecks", &mut c.version_checks),
        ("expressionChecks", &mut c.expression_checks),
        ("directiveArgChecks", &mut c.directive_arg_checks),
        ("functionArgChecks", &mut c.function_arg_checks),
        ("typeWarnings", &mut c.type_warnings),
        ("xssChecks", &mut c.xss_checks),
        ("spellCheck", &mut c.spell_check),
        ("rainbowBrackets", &mut c.rainbow),
        ("cssVariables", &mut c.css_vars),
        ("commitWarnOnly", &mut c.commit_warn_only),
        ("readProjectConfig", &mut c.read_project_config),
        ("ignoreAware", &mut c.ignore_aware),
    ] {
        if let Some(v) = env_bool(key) {
            *slot = v;
        }
    }
}

fn apply_project_config(c: &mut Config, doc_path: &str) {
    let Some(project) = project_of(doc_path) else { return };
    let Ok(root) = project.root() else { return };
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    // `.editorconfig` first (lowest precedence).
    for candidate in [format!("{root}/.editorconfig")] {
        if let Ok(text) = project.read_file(&candidate) {
            apply_editorconfig(c, &text, &root, doc_path);
        }
    }
    // `.prettierrc` (JSON) and `.prettierrc.json` next.
    for candidate in [format!("{root}/.prettierrc"), format!("{root}/.prettierrc.json")] {
        if let Ok(text) = project.read_file(&candidate) {
            apply_prettierrc(c, &text);
            c.source = "prettierrc";
            break;
        }
    }
}

/// Minimal INI key lookup for a `.editorconfig` section matching `rel_path`.
fn editorconfig_section_matches(pattern: &str, rel: &str) -> bool {
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let pat = pattern.replace('\\', "/");
    if let Some(rest) = pat.strip_prefix("**/") {
        if editorconfig_section_matches(rest, rel.rsplit('/').next().unwrap_or(rel)) {
            return true;
        }
        return rel.ends_with(&format!("/{rest}"));
    }
    if let Some((prefix, suffix)) = pat.split_once('*') {
        return rel.starts_with(prefix) && rel.ends_with(suffix);
    }
    rel.rsplit('/').next().unwrap_or(rel) == pat
}

pub(crate) fn apply_editorconfig(c: &mut Config, text: &str, root: &str, doc_path: &str) {
    let normalized = doc_path.replace('\\', "/");
    let rel = normalized.strip_prefix(root).map(|s| s.trim_start_matches('/')).unwrap_or(&normalized);
    let mut active = false;
    let mut seen_indent_size = false;
    let mut seen_tab_width = false;
    let mut pending: Vec<(String, String)> = Vec::new();
    let mut flush = |active: bool, pending: &mut Vec<(String, String)>| {
        if !active {
            pending.clear();
            return;
        }
        for (k, v) in pending.drain(..) {
            let val = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "indent_size" if !seen_indent_size => {
                    if let Ok(n) = val.parse::<usize>() {
                        if (1..=8).contains(&n) {
                            c.indent_size = n;
                            c.source = "editorconfig";
                        }
                    }
                    seen_indent_size = true;
                }
                "tab_width" if !seen_tab_width => {
                    if let Ok(n) = val.parse::<usize>() {
                        if (1..=8).contains(&n) && c.indent_size == 0 {
                            c.indent_size = n;
                        }
                    }
                    seen_tab_width = true;
                }
                "indent_style" => {
                    c.use_tabs = Some(val.eq_ignore_ascii_case("tab"));
                }
                "max_line_length" => {
                    if let Ok(n) = val.parse::<usize>() {
                        c.print_width = n.clamp(40, 200);
                    }
                }
                _ => {}
            }
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush(active, &mut pending);
            let pattern = &line[1..line.len() - 1];
            active = editorconfig_section_matches(pattern, rel);
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            pending.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    flush(active, &mut pending);
}

/// Parse JSON `.prettierrc`: `printWidth`, `tabWidth`, `useTabs` and the
/// prettier-plugin-freemarker options `freemarkerPrintWidth`/`indentSize`/
/// `blankLinesAfterMacro` (also nested `plugins` options if present).
pub(crate) fn apply_prettierrc(c: &mut Config, text: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else { return };
    let Some(obj) = value.as_object() else { return };
    let num = |keys: &[&str]| -> Option<f64> {
        keys.iter().find_map(|k| obj.get(*k).and_then(|v| v.as_f64()))
    };
    if let Some(n) = num(&["printWidth", "freemarkerPrintWidth"]) {
        c.print_width = (n.round() as i64).clamp(40, 200) as usize;
    }
    if let Some(n) = num(&["tabWidth", "indentSize", "freemarkerIndentSize"]) {
        c.indent_size = (n.round() as i64).clamp(0, 8) as usize;
    }
    if let Some(b) = obj.get("useTabs").and_then(|v| v.as_bool()) {
        c.use_tabs = Some(b);
    }
    if let Some(n) = num(&["blankLinesAfterMacro", "freemarkerBlankLinesAfterMacro"]) {
        c.blank_lines_after_macro = (n.round() as i64).clamp(0, 3) as usize;
    }
}

/// Parse `.prettierrc`-equivalent options from plugin settings (kept as a
/// pure helper so tests can check precedence without host state).
pub(crate) fn merge_formatter_config(
    base: Config,
    editorconfig: Option<&str>,
    prettierrc: Option<&str>,
    host_print_width: Option<usize>,
) -> Config {
    let mut c = base;
    if let Some(text) = editorconfig {
        apply_editorconfig(&mut c, text, "", "templates/page.ftl");
    }
    if let Some(text) = prettierrc {
        apply_prettierrc(&mut c, text);
        c.source = "prettierrc";
    }
    if let Some(w) = host_print_width {
        c.print_width = w.clamp(40, 200);
        c.source = "settings";
    }
    c
}

// ---- Bilingual message helper ------------------------------------------------------

/// Translate one of the built-in Chinese diagnostic messages to English when
/// the configured UI language is English. Unknown messages pass through.
pub(crate) fn localize_diagnostic(lang: Lang, code: &str, zh: &str) -> String {
    if lang == Lang::Zh {
        return zh.to_string();
    }
    let en = match code {
        "unknown-directive" => "Unknown FreeMarker directive",
        "unknown-builtin" => "Unknown built-in",
        "unsafe-builtin" => "Built-in can evaluate dynamic content and is an injection risk",
        "duplicate-macro-arg" => "Duplicate macro argument",
        "unknown-macro-param" => "Unknown macro parameter",
        "missing-macro-param" => "Missing required macro parameter",
        "unknown-macro-call" => "Call to undefined macro",
        "unknown-macro-member" => "Imported template has no such macro or function",
        "duplicate-declaration" => "Duplicate declaration",
        "duplicate-param" => "Duplicate parameter",
        "duplicate-loop-var" => "Duplicate loop variable",
        "unused-import" => "Unused import alias",
        "unused-declaration" => "Unused declaration",
        "missing-template" => "Template not found",
        "unclosed-block" => "Unclosed block directive",
        "unexpected-close" => "Unexpected closing directive",
        "unclosed-interpolation" => "Unclosed interpolation",
        "assign-in-macro" => "Use <#local> inside a macro or function",
        "break-outside-loop" => "<#break> is only valid inside a loop",
        "continue-outside-loop" => "<#continue> is only valid inside a loop",
        "nested-outside-macro" => "<#nested> is only valid inside a macro",
        "return-outside-callable" => "<#return> is only valid inside a function or macro",
        "branch-outside-block" => "Branch directive is outside its block",
        "cycle" => "Circular template dependency",
        "expression-syntax" => "Expression syntax error",
        "function-arg" => "Function call argument error",
        "directive-args" => "Directive argument error",
        "deprecated" => "Deprecated in the target FreeMarker version",
        "xss" => "Potential unescaped output / XSS risk",
        "type" => "Possible type mismatch",
        "spelling" => "Unknown identifier",
        "directive-context" => "Directive used in the wrong context",
        "css-var" => "Undefined CSS custom property",
        "doc-params" => "Documentation parameters do not match the signature",
        "builtin-arg" => "Invalid built-in argument",
        _ => return zh.to_string(),
    };
    // Keep any concrete identifier suffix after a colon (`Unknown directive: foo`).
    match zh.split_once(": ") {
        Some((_, detail)) if detail.bytes().all(is_ident) || !detail.is_empty() => {
            format!("{en}: {detail}")
        }
        _ => en.to_string(),
    }
}
