//! FreeMarker template support for OpenIDEA (0.12.0, plugin API 1.26).
//!
//! File detection, block comments and indentation come from
//! `languages/freemarker.toml`. The implementation is split into focused
//! modules (`model`, `cache`, `syntax`, `plugin`, `config`, `expr`,
//! `diagnostics`, `providers`, `features`, `formatter`, `crossfile`,
//! `navigation`, `actions`, `project`, `docs`, `extras`, `refactor`,
//! `decorations`). It exports a hand-written lexer as `syntax-provider`,
//! completion / inline suggestions / code actions / line markers / definitions
//! via `providers`, hover and rendered documentation, diagnostics (expression,
//! call-site, directive, built-in, type, version, XSS, spelling, documentation
//! and circular-import checks), language features (formatting, code lenses,
//! document links, highlights, injections, CSS color swatches, document
//! symbols, gutter actions), rename, file actions, hover actions, inlay hints,
//! semantic tokens, syntax decorations (rainbow pairing), search, project view
//! (FreeMarker Explorer), read-only MCP tools, commit checks and the reference
//! manual tab view, plus 15 commands (`open-template`, `go-to-declaration`,
//! `open-docs`, `format`, `check`, `wrap-selection`, `extract-assign`,
//! `extract-macro`, `inline`, `convert-include-import`, `rename-template`,
//! `create-template`, `extract-macro-file`, `generate-doc-comment`, ...).
//! Settings pages, bilingual strings, snippets and the document indexer are
//! declared in `plugin.toml` and the `settings/`, `mcp/`, `languages/` files.
//! No language server is needed. Offsets are UTF-8 byte offsets, as required
//! by the plugin API.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use openidea_plugin::diagnostics::DiagnosticsProvider;
use openidea_plugin::hover::{Hover, HoverProvider};
use openidea_plugin::inlay_hints::{InlayHint, InlayHints, InlayKind};
use openidea_plugin::language_features::{CodeLens, ColorInfo, DocumentLink, DocumentSymbol, FormatOptions, GutterAction, Highlight as DocHighlight, Injection, Injections, LanguageFeatures, Parameter, ParameterLabel, Signature, SignatureHelp};
use openidea_plugin::providers::{CodeAction, CompletionItem, CompletionKind, CompletionList, Document, InlineSuggestion, LineMarker, Providers};
use openidea_plugin::rendered_doc::{RenderedDoc, RenderedDocProvider};
use openidea_plugin::semantic_tokens::{SemanticToken, SemanticTokens, TokenKind};
use openidea_plugin::syntax::{Fold, FoldKind, Highlight, Symbol, SymbolKind, SyntaxProvider, Token};
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Appearance, Context, DecorationColors, DecorationFont, DecorationFontFamily, DecorationFontWeight, Diagnostic, Error, Event, EventKind, FontInlineLabel, Invocation, Location, Plugin, Position, Project, Range as EditorRange, Severity, TextEdit};
#[cfg(target_arch = "wasm32")]
use openidea_plugin::HoverActions;

/// Ceiling for a single document's syntax/cross-file processing. Raised in 0.5.0
/// so real-world report/email templates (often 300 KiB - 1 MiB) no longer lose
/// highlighting, navigation and formatting silently.
const MAX_SYNTAX_BYTES: usize = 2 << 20;
/// Cap for interactive providers (completion, definition, hover, highlights).
const MAX_INTERACTIVE_BYTES: usize = 1 << 20;
const MAX_SYNTAX_TOKENS: usize = 131_072;

/// FreeMarker directives (keywords after `<#` / `</#`), FreeMarker 2.3.32.
/// Must stay in sync with `directive_doc` (checked by a unit test).
const DIRECTIVES: &[&str] = &[
    "if", "else", "elseif", "list", "macro", "function", "assign", "global", "local", "include",
    "import", "namespace", "nested", "return", "break", "continue", "compress", "attempt",
    "recover", "switch", "case", "default", "setting", "outputFormat", "ftl", "stop", "flush",
    "escape", "noescape", "noparse", "visit", "recurse", "fallback", "t", "lt", "rt", "nt",
    "items", "sep", "autoesc", "noautoesc", "endif", "endlist", "endmacro", "endfunction",
    "endcompress", "endattempt", "endswitch", "endescape", "endnoescape", "endnoparse",
    "endautoesc", "endnoautoesc", "enditems",
];

/// Built-ins used after `?` (core + 2.3.29 - 2.3.32 additions).
/// Must stay in sync with `builtin_doc` (checked by a unit test).
const BUILTINS: &[&str] = &[
    // strings & formatting
    "size", "length", "upper_case", "lower_case", "cap_first", "uncap_first", "capitalize",
    "trim", "chop_linebreak", "left_pad", "right_pad", "ensure_starts_with",
    "remove_beginning", "remove_ending", "default", "exists", "has_content", "is_string",
    "is_number", "is_date", "is_datetime", "is_time", "is_boolean", "is_sequence", "is_hash",
    "is_method", "is_macro", "is_node", "is_null", "is_temporal", "is_unknown_date_like",
    "date", "datetime", "time", "string", "number", "boolean", "c", "tc", "html", "xhtml",
    "xml", "url", "url_path", "json_string", "j_string", "js_string", "markup", "no_esc",
    "auto_esc", "api", "has_api",
    // sequences
    "keys", "values", "first", "last", "join", "sort", "sort_by", "group_by", "unique", "take",
    "drop", "sum", "min", "max", "then", "switch", "reverse", "seq_contains", "seq_index_of",
    "seq_last_index_of", "chunk", "filter", "map",
    // numbers
    "round", "floor", "ceil", "abs", "int", "long", "double", "number_to_date",
    "number_to_datetime", "number_to_time",
    // string search & regex
    "index_of", "last_index_of", "substring", "split", "replace", "matches", "starts_with",
    "ends_with", "contains", "word_wrap", "keep_after", "keep_before", "keep_after_last",
    "keep_before_last",
    // dates
    "iso_utc", "iso_utc_noloc", "iso_local", "utc",
    // XML / nodes
    "node_name", "node_type", "children", "parent", "ancestors", "next_sibling",
    "previous_sibling", "root",
    // dynamic evaluation
    "eval", "interpret", "new",
];

const KEYWORDS: &[&str] = &["true", "false", "null", "in", "as", "and", "or", "not", "gt", "lt", "gte", "lte", "eq", "ne"];

const SNIPPETS: &[(&str, &str)] = &[
    ("if", "<#if ${1:condition}>\n    $0\n</#if>"),
    ("else", "<#if ${1:condition}>\n    $0\n<#else>\n    \n</#if>"),
    ("list", "<#list ${1:items} as ${2:item}>\n    $0\n</#list>"),
    ("macro", "<#macro ${1:name}${2:(args)}>\n    $0\n</#macro>"),
    ("function", "<#function ${1:name}${2:(args)}>\n    $0\n<#return ${3:value}>\n</#function>"),
    ("assign", "<#assign ${1:name} = ${2:value}>"),
    ("include", "<#include \"${1:template.ftl}\">"),
    ("import", "<#import \"${1:lib.ftl}\" as ${2:ns}>"),
    ("comment", "<#-- $0 -->"),
    ("interp", "${${1:expression}}"),
    ("compress", "<#compress>\n    $0\n</#compress>"),
    ("attempt", "<#attempt>\n    $0\n<#recover>\n    \n</#attempt>"),
    ("escape", "<#escape x as x?html>\n    $0\n</#escape>"),
    ("items", "<#items as ${1:item}>\n    $0\n</#items>"),
    ("sep", "<#sep>${1:separator}</#sep>"),
    ("nested", "<#nested>"),
    ("global", "<#global ${1:name} = ${2:value}>"),
    ("local", "<#local ${1:name} = ${2:value}>"),
    // 0.12.0 expanded snippets with tab stops (option 40).
    ("ftl", "<#ftl output_format=\"${1:HTML}\" auto_esc=${2:true}>$0"),
    ("doc-macro", "<#--\n  ${1:Describe the macro.}\n${2:  @param name parameter description}\n-->\n<#macro ${3:name} ${4:param}>\n    $0\n</#macro>"),
    ("list-sep", "<#list ${1:items} as ${2:item}>\n    ${3:${2}}<#sep>${4:, }</#sep>\n</#list>$0"),
    ("switch", "<#switch ${1:value}>\n    <#case ${2:first}>\n        $0\n        <#break>\n    <#default>\n        \n</#switch>"),
    ("noautoesc", "<#noautoesc>\n    $0\n</#noautoesc>"),
    ("noparse", "<#noparse>\n    $0\n</#noparse>"),
    ("visit", "<#macro ${1:node}>\n    ${2:${1}.?node_name}<#recurse ${1}.children![] />\n</#macro>"),
    ("fallback", "<#visit ${1:node}><#fallback>\n    $0\n</#visit>"),
];

#[derive(Default)]
pub struct FreeMarker;

#[macro_use]
mod cache;
#[allow(unused_imports)]
use cache::*;
mod config;
#[allow(unused_imports)]
use config::*;
mod expr;
#[allow(unused_imports)]
use expr::*;
mod model;
mod syntax;
mod plugin;
mod diagnostics;
mod providers;
mod features;
mod formatter;
mod crossfile;
mod navigation;
mod actions;
mod project;
mod docs;
mod extras;
mod refactor;
mod decorations;

#[allow(unused_imports)]
use model::*;
#[allow(unused_imports)]
use syntax::*;
#[allow(unused_imports)]
use plugin::*;
#[allow(unused_imports)]
use diagnostics::*;
#[allow(unused_imports)]
use providers::*;
#[allow(unused_imports)]
use features::*;
#[allow(unused_imports)]
use formatter::*;
#[allow(unused_imports)]
use crossfile::*;
#[allow(unused_imports)]
use navigation::*;
#[allow(unused_imports)]
use actions::*;
#[allow(unused_imports)]
use project::*;
#[allow(unused_imports)]
use docs::*;
#[allow(unused_imports)]
use extras::*;
#[allow(unused_imports)]
use refactor::*;
#[allow(unused_imports)]
use decorations::*;

openidea_plugin::register_plugin!(
    FreeMarker,
    providers,
    views,
    indexing,
    completion_list,
    inline_completions,
    syntax,
    hover,
    rendered_doc,
    diagnostics,
    language_features,
    injections,
    inlay_hints,
    semantic_tokens,
    rename,
    file_actions,
    hover_actions,
    search,
    project_view,
    mcp,
    commit_checks,
    syntax_decorations
);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::file_actions::{FileOperation, FileActions};
    use openidea_plugin::{HoverActions, RenameProvider};

    #[test]
    fn directive_and_builtin_docs_stay_in_sync() {
        let missing_directives: Vec<&str> =
            DIRECTIVES.iter().copied().filter(|d| directive_doc(d).is_none()).collect();
        assert!(missing_directives.is_empty(), "missing directive docs: {missing_directives:?}");
        let missing_builtins: Vec<&str> = BUILTINS.iter().copied().filter(|b| builtin_doc(b).is_none()).collect();
        assert!(missing_builtins.is_empty(), "missing builtin docs: {missing_builtins:?}");
        for name in BLOCK_TAGS {
            assert!(DIRECTIVES.contains(name), "block tag `{name}` missing from DIRECTIVES");
            let end = format!("end{name}");
            assert!(DIRECTIVES.contains(&end.as_str()), "closing directive `{end}` missing from DIRECTIVES");
            assert!(directive_doc(&end).is_some(), "missing directive doc for `{end}`");
        }
    }

    #[test]
    fn detects_all_delimiters() {
        let text = "<#-- c -->\n<#if user.active>\n${user.name?upper_case}\n</#if>";
        let tokens = lex(text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Comment));
        assert!(tokens.iter().any(|t| t.kind == Highlight::Keyword));
        assert!(tokens.iter().any(|t| t.kind == Highlight::FunctionCall));
        assert!(tokens.iter().any(|t| t.kind == Highlight::FunctionCall && text[t.range.clone()].contains("upper_case")));
        assert!(tokens.iter().any(|t| t.kind == Highlight::Variable && &text[t.range.clone()] == "name"));
    }

    #[test]
    fn strings_and_numbers() {
        let text = "<#assign x = 42><#if x == \"a'b\">ok</#if>";
        let tokens = lex(text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Number && &text[t.range.clone()] == "42"));
        assert!(tokens.iter().any(|t| t.kind == Highlight::String));
    }

    #[test]
    fn structure_and_folding() {
        let text = "<#macro box>\n  hi\n</#macro>";
        let (symbols, folds) = structure(text);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "box");
        assert!(folds.iter().any(|f| f.kind == FoldKind::Region));
    }

    #[test]
    fn comment_folding() {
        let text = "<#-- a\nb\nc -->";
        let (_, folds) = structure(text);
        assert!(folds.iter().any(|f| f.kind == FoldKind::Comment));
    }

    #[test]
    fn completion_directives() {
        let text = "<#i";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "if"), "{items:?}");
        assert!(items.iter().all(|i| i.label.starts_with("i")));
        assert!(items.iter().any(|i| i.snippet));
    }

    #[test]
    fn completion_builtins() {
        let text = "${user.name?up";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "upper_case"));
        assert!(!items.iter().any(|i| i.label == "if"));
    }

    #[test]
    fn no_completion_in_plain_text() {
        let text = "hello world";
        let items = completion_items(text, text.len(), true);
        assert!(items.is_empty());
    }

    fn doc(text: &str) -> Document {
        Document {
            path: "C:/proj/t.ftl".into(),
            language: "freemarker".into(),
            version: 0,
            text: text.into(),
        }
    }

    #[test]
    fn hover_knows_directives_and_builtins() {
        let text = "<#if user.active>${user.name?upper_case}</#if>";
        let mut p = FreeMarker;
        let at = text.find("if").unwrap();
        let h = p.hover(&doc(text), position(text, at)).expect("directive hover");
        assert!(h.markdown.contains("<#if"));
        assert!(h.markdown.contains("</#if>"));
        let up = text.find("upper_case").unwrap();
        let h = p.hover(&doc(text), position(text, up)).expect("builtin hover");
        assert!(h.markdown.contains("upper_case"));
        let v = text.find("active").unwrap();
        assert!(p.hover(&doc(text), position(text, v)).is_none());
    }

    #[test]
    fn hover_on_macro_call_shows_its_header() {
        let text = "<#macro box(w, h)>x</#macro>\n<@box w=1 h=2/>";
        let mut p = FreeMarker;
        let at = text.rfind("box").unwrap();
        let h = p.hover(&doc(text), position(text, at)).expect("macro hover");
        assert!(h.markdown.contains("<#macro box(w, h)>"));
    }

    #[test]
    fn definition_jumps_to_declaration() {
        let text = "<#macro box(w, h)>x</#macro>\n<@box w=1 h=2/>";
        let mut p = FreeMarker;
        let at = text.rfind("box").unwrap();
        let locs = p.definition(&doc(text), position(text, at));
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/t.ftl");
        assert_eq!(locs[0].range.start.line, 0);
        assert_eq!(locs[0].range.start.character, 0);
        // a built-in has no declaration to jump to
        let t2 = "${x?size}";
        let at = t2.find("size").unwrap();
        assert!(p.definition(&doc(t2), position(t2, at)).is_empty());
    }

    #[test]
    fn highlights_occurrences_in_document() {
        let text = "<#list users as item>${item}</#list>";
        let mut p = FreeMarker;
        let at = text.find("item").unwrap();
        let hs = p.document_highlights(&doc(text), position(text, at));
        assert_eq!(hs.len(), 2);
        assert!(hs.iter().all(|h| h.kind == "text"));
    }

    /// Regression: byte-wise scanning must never slice inside a multi-byte
    /// UTF-8 character, and every caret position on a char boundary must
    /// survive hover/definition/document_highlights.
    #[test]
    fn multibyte_text_does_not_panic() {
        let zh = "烫".repeat(60);
        let text = format!(
            "<#-- 中文注释 {zh} -->\n<p>{zh}</p>\n<#if x>烫${{x?upper_case}}烫</#if>\n<#macro box a>\n烫\n</#macro>\n<@box a=1/>\n<#assign y = \"烫烫\">"
        );
        let tokens = lex(&text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::Comment));
        let (symbols, folds) = structure(&text);
        assert!(symbols.iter().any(|s| s.name == "box"));
        assert!(symbols.iter().any(|s| s.name == "y"));
        assert!(folds.iter().any(|f| f.kind == FoldKind::Region));
        let d = doc(&text);
        let mut p = FreeMarker;
        for (idx, _) in text.char_indices() {
            let pos = position(&text, idx);
            let _ = p.hover(&d, pos);
            let _ = p.definition(&d, pos);
            let _ = p.document_highlights(&d, pos);
        }
        let _ = completion_items(&text, text.len(), true);
    }

    fn two_spaces() -> FormatOptions {
        FormatOptions { tab_size: 2, insert_spaces: true }
    }

    fn formatted(text: &str) -> String {
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        if edits.is_empty() { text.to_string() } else { edits[0].text.clone() }
    }

    // Golden outputs produced by Prettier 3.10.3 + prettier-plugin-freemarker 1.0.2
    // (default options: tabWidth 2, printWidth 80).

    #[test]
    fn format_matches_prettier_basic() {
        let text = "<#if user>\n<p>hi</p>\n  <ul>\n<li>a</li>\n<li>b</li>\n</ul>\n</#if>";
        assert_eq!(
            formatted(text),
            "<#if user>\n  <p>hi</p>\n  <ul>\n    <li>a</li>\n    <li>b</li>\n  </ul>\n</#if>"
        );
        let once = formatted(text);
        assert!(format_edits(&once, None, &two_spaces(), PRINT_WIDTH).is_empty());
    }

    #[test]
    fn format_matches_prettier_else_macro() {
        let text = "<#macro box w>\n<#if w>\n<span>yes</span>\n<#else>\n<span>no</span>\n</#if>\n</#macro>";
        assert_eq!(
            formatted(text),
            "<#macro box w>\n  <#if w>\n    <span>yes</span>\n  <#else>\n    <span>no</span>\n  </#if>\n</#macro>"
        );
    }

    #[test]
    fn format_matches_prettier_switch_case() {
        let text = "<#switch type>\n<#case \"a\">\n<p>A</p>\n<#break>\n<#case \"b\">\n<p>B</p>\n<#default>\n<p>other</p>\n</#switch>";
        assert_eq!(
            formatted(text),
            "<#switch type>\n  <#case \"a\">\n    <p>A</p>\n    <#break>\n  <#case \"b\">\n    <p>B</p>\n  <#default>\n    <p>other</p>\n</#switch>"
        );
    }

    #[test]
    fn format_matches_prettier_long_line_split() {
        let text = "<div class=\"a\"><span class=\"very-long-class-name\">hello world this is a long text exceeding the eighty column print width for sure yes</span></div>";
        assert_eq!(
            formatted(text),
            "<div class=\"a\">\n  <span class=\"very-long-class-name\">hello world this is a long text exceeding the\n    eighty column print width for sure yes</span>\n</div>"
        );
    }

    #[test]
    fn format_matches_prettier_macro_join() {
        let text = "<@myMacro\nattr=\"value\"\nother=\"x\"\n/>\n<#assign block>\nsome content\n</#assign>\n<#-- comment -->\n<#assign x = 1>";
        assert_eq!(
            formatted(text),
            "<@myMacro attr=\"value\" other=\"x\" />\n<#assign block>\n  some content\n</#assign>\n<#-- comment -->\n<#assign x = 1>"
        );
    }

    #[test]
    fn format_matches_prettier_inline_html() {
        let text = "<ul><li>one</li><li>two</li></ul>\n<form><input type=\"text\"/><button>go</button></form>\n<p>text <a href=\"/x\">link</a> more</p>";
        assert_eq!(formatted(text), text);
    }

    #[test]
    fn format_selection_uses_document_state() {
        let text = "<#if user>\n<p>hi</p>\n</#if>";
        let range = EditorRange::new(Position { line: 1, character: 0 }, Position { line: 1, character: 9 });
        let edits = format_edits(text, Some(range), &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].text, "  <p>hi</p>\n");
        assert_eq!(edits[0].range.start.line, 1);
        assert_eq!(edits[0].range.end.line, 2);
    }

    #[test]
    fn format_respects_tabs_and_normalizes_crlf() {
        let text = "<#if x>\r\n<p>a</p>\r\n</#if>";
        let edits = format_edits(text, None, &FormatOptions { tab_size: 4, insert_spaces: false }, PRINT_WIDTH);
        assert_eq!(edits[0].text, "<#if x>\n\t<p>a</p>\n</#if>");
    }


    fn diags(text: &str) -> Vec<String> {
        let mut p = FreeMarker;
        p.diagnostics(&doc(text)).into_iter().map(|d| d.message).collect()
    }

    fn fixes(text: &str) -> Vec<CodeAction> {
        let mut p = FreeMarker;
        let end = position(text, text.len());
        p.code_actions(&doc(text), EditorRange::new(Position { line: 0, character: 0 }, end))
    }

    #[test]
    fn diagnostics_detect_unclosed_block_and_fix_it() {
        let text = "<#if x>\n<p>hi</p>";
        let d = diags(text);
        assert!(d.iter().any(|m| m.contains("未闭合") && m.contains("</#if>")), "{d:?}");
        let f = fixes(text);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].edits[0].1[0].text, "\n</#if>");
    }

    #[test]
    fn diagnostics_detect_stray_close_and_offers_removal() {
        let text = "hello\n</#if>";
        assert!(diags(text).iter().any(|m| m.contains("多余的结束标签")));
        let f = fixes(text);
        assert_eq!(f.len(), 1);
        assert!(f[0].edits[0].1[0].text.is_empty());
        assert_eq!(f[0].edits[0].1[0].range.start.line, 1);
    }

    #[test]
    fn diagnostics_detect_branch_outside_block() {
        assert!(diags("<#else>").iter().any(|m| m.contains("不在 `<#if>` 块内")));
        assert!(diags("<#case 1>").iter().any(|m| m.contains("`<#switch>`")));
        assert!(diags("<#if x><#else></#if>").is_empty());
    }

    #[test]
    fn diagnostics_suggest_directive_and_builtin_typos() {
        let d = diags("<#iff x>${a?uppercase}");
        assert!(d.iter().any(|m| m.contains("未知的 FreeMarker 指令") && m.contains("`<#if>`")), "{d:?}");
        assert!(d.iter().any(|m| m.contains("未知的内建函数") && m.contains("`?upper_case`")), "{d:?}");
        let f = fixes("<#iff x>");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].edits[0].1[0].text, "if");
    }

    #[test]
    fn diagnostics_ignore_comments_and_known_code() {
        assert!(diags("<#-- <#if x> ${a?nope} -->").is_empty());
        // A used macro and known built-ins stay clean.
        assert!(diags("<#macro box>\nhi\n</#macro>\n<@box/>\n${user.name?upper_case}").is_empty());
    }

    #[test]
    fn diagnostics_unclosed_interpolation_and_duplicate_declaration() {
        assert!(diags("${user.name").iter().any(|m| m.contains("插值表达式缺少")));
        assert!(diags("<#macro box></#macro>\n<#macro box></#macro>")
            .iter()
            .any(|m| m.contains("重复定义")));
    }

    #[test]
    fn diagnostics_flag_undefined_macro_calls_with_suggestion() {
        let text = "<#macro box></#macro>\n<@box/>\n<@bx/>\n<@ghost/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("<@bx>") && m.contains("<@box>")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("<@ghost>")), "{messages:?}");
        // A declared macro that is called stays clean.
        assert!(!messages.iter().any(|m| m.contains("<@box>）") || m.contains("调用了未定义的宏 `<@box>`")));
    }

    #[test]
    fn diagnostics_validate_macro_call_parameters() {
        let text = "<#macro box a b = 2>hi</#macro>\n<@box a=1/>\n<@box a=1 b=3 c=4/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("缺少必需参数 b")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("没有参数 `c`")), "{messages:?}");
        // Space-separated declarations and a complete call stay clean.
        let text2 = "<#macro box a b>hi</#macro>\n<@box a=1 b=2/>";
        assert!(!diags(text2).iter().any(|m| m.contains("参数")));
    }

    #[test]
    fn diagnostics_flag_unknown_import_namespace() {
        let messages = diags("<@u.box/>");
        assert!(messages.iter().any(|m| m.contains("命名空间 `u` 未通过")), "{messages:?}");
    }

    #[test]
    fn diagnostics_flag_unused_imports_with_removal_fix() {
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        let text = "<#import \"lib/util.ftl\" as util>\n<p>hi</p>";
        let actions = fixes(text);
        assert!(actions.iter().any(|a| a.title.contains("`util` 未被使用")), "{actions:?}");
        // A used alias stays clean.
        let text2 = "<#import \"lib/util.ftl\" as util>\n<@util.box/>";
        assert!(!diags(text2).iter().any(|m| m.contains("未被使用")));
    }

    #[test]
    fn freemarker_ignore_comment_suppresses_lines() {
        let text = "<#macro box></#macro>\n<#-- freemarker-ignore -->\n<@ghost/>\n<@spook/>";
        let messages = diags(text);
        assert!(messages.iter().any(|m| m.contains("<@spook>")), "{messages:?}");
        assert!(!messages.iter().any(|m| m.contains("<@ghost>")), "{messages:?}");
    }

    #[test]
    fn prepare_rename_targets_symbols_not_builtins() {
        let text = "<#macro box>hi</#macro>\n<@box/>\n${user.name?upper_case}";
        let mut p = FreeMarker;
        // The macro call is renameable.
        let at = position(text, text.find("@box").unwrap() + 2);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        // Built-ins after `?` are not.
        let builtin = position(text, text.find("upper_case").unwrap() + 3);
        assert!(p.prepare_rename(&doc(text), builtin).is_none());
    }

    #[test]
    fn rename_renames_whole_words_only() {
        let text = "<#macro box>hi</#macro>\n<@box/>\n<@box>deep</@box>\n${item.box}x";
        let mut p = FreeMarker;
        let at = position(text, text.find("@box").unwrap() + 2);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        let applied = apply_edits(text, &edits[0].1);
        assert_eq!(applied, "<#macro panel>hi</#macro>\n<@panel/>\n<@panel>deep</@panel>\n${item.box}x");
    }

    #[test]
    fn rename_renames_an_import_alias_in_place() {
        let text = "<#import \"lib/util.ftl\" as util>\n<@util.box/>\n${util.sep}";
        let mut p = FreeMarker;
        let at = position(text, text.find("<@util.").unwrap() + 3);
        let edits = p.rename(&doc(text), at, "u").unwrap();
        assert_eq!(edits.len(), 1);
        let applied = apply_edits(text, &edits[0].1);
        assert_eq!(applied, "<#import \"lib/util.ftl\" as u>\n<@u.box/>\n${u.sep}");
    }

    #[test]
    fn rename_crosses_files_for_namespace_members() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file("C:/proj/lib/util.ftl", "<#macro box>hi</#macro>\n<@box/>\n<@box>deep</@box>");
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("box").unwrap() + 1);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        assert_eq!(edits.len(), 2, "the imported template and the importer");
        let (lib_path, lib_edits) = edits.iter().find(|(path, _)| path.ends_with("util.ftl")).unwrap();
        assert_eq!(lib_path, "C:/proj/lib/util.ftl");
        let lib = mock_read(&lib_path);
        assert_eq!(apply_edits(&lib, lib_edits), "<#macro panel>hi</#macro>\n<@panel/>\n<@panel>deep</@panel>");
        let doc_edits = &edits.iter().find(|(path, _)| path.ends_with("t.ftl")).unwrap().1;
        assert_eq!(apply_edits(text, doc_edits), "<#import \"lib/util.ftl\" as u>\n<@u.panel/>");
    }

    #[test]
    fn file_action_extracts_a_macro_to_its_own_template() {
        let text = "<#assign a = 1>\n<#macro box>hi</#macro>\n<@box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("macro").unwrap() + 1);
        let mut actions = p.file_actions(&doc(text), EditorRange::new(at, at));
        assert_eq!(actions.len(), 1);
        assert!(actions[0].title.contains("提取宏 `box`"), "{actions:?}");
        let resolved = p.resolve_file_action(&doc(text), actions.remove(0)).unwrap();
        // The new file holds the block; the template imports it without an
        // alias, so `<@box/>` call sites keep working.
        match &resolved.operations[..] {
            [FileOperation::Create { path, text: created, .. }] => {
                assert!(path.ends_with("macros/box.ftl"), "{path}");
                assert_eq!(created.trim(), "<#macro box>hi</#macro>");
            }
            ops => panic!("{ops:?}"),
        }
        assert_eq!(resolved.edits.len(), 1);
        let applied = apply_edits(text, &resolved.edits[0].1);
        assert_eq!(applied, "<#assign a = 1>\n<#import \"macros/box.ftl\">\n<@box/>");
        assert_eq!(resolved.open.as_deref(), Some("C:/proj/macros/box.ftl"));
    }

    /// Applies edits by (start, end, text) on the plain text.
    fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
        let mut sorted: Vec<&TextEdit> = edits.iter().collect();
        sorted.sort_by_key(|e| (e.range.start.line, e.range.start.character));
        let mut out = text.to_string();
        for e in sorted.iter().rev() {
            let s = offset(text, e.range.start).unwrap();
            let t = offset(text, e.range.end).unwrap();
            out.replace_range(s..t, &e.text);
        }
        out
    }

    fn mock_read(path: &str) -> String {
        // The mock's files live in its state; re-read through a project.
        let project = openidea_plugin::host::project_of(path).expect("mock project");
        project.read_file(path).expect("mock file")
    }

    #[test]
    fn selection_ranges_expand_from_word_to_block() {
        let text = "<#if user>\n  ${user.name}\n</#if>";
        let at = text.rfind("user").unwrap();
        let mut p = FreeMarker;
        let ranges = p.selection_ranges(&doc(text), position(text, at));
        assert!(ranges.len() >= 3, "{ranges:?}");
        assert_eq!(ranges[0].start.character, ranges[0].end.character - 4);
        assert!(ranges.iter().any(|r| r.start.line == 1 && r.end.line == 1 && r.start.character == 2), "{ranges:?}");
        assert_eq!(ranges.last().unwrap().start.line, 0);
        assert_eq!(ranges.last().unwrap().end.line, 2);
    }

    #[test]
    fn selection_ranges_include_html_element() {
        let text = "<div class=\"x\">hello</div>";
        let at = text.find("hello").unwrap();
        let mut p = FreeMarker;
        let ranges = p.selection_ranges(&doc(text), position(text, at));
        assert!(ranges.len() >= 2, "{ranges:?}");
        let last = ranges.last().unwrap();
        assert_eq!(last.start.character, 0);
        assert_eq!(last.end.character, text.len() as u32);
    }

    #[test]
    fn injections_cover_script_and_style_bodies() {
        let text = "<#if x>\n<script>\nlet a=1;\n</script>\n<style>\np{color:red}\n</style>\n</#if>";
        let mut p = FreeMarker;
        let found = p.injections(&doc(text));
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].language, "javascript");
        assert_eq!(found[1].language, "css");
        assert_eq!(found[0].range.start.line, 1);
        assert_eq!(found[1].range.start.line, 4);
    }

    #[test]
    fn injections_ignore_commented_out_tags() {
        let text = "<#-- <script>let a=1;</script> -->";
        let mut p = FreeMarker;
        assert!(p.injections(&doc(text)).is_empty());
    }
    #[test]
    fn completion_is_context_filtered() {
        let text = "<#i";
        let items = completion_items(text, text.len(), true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.label.starts_with("i")), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
        assert!(items.iter().all(|i| !i.label.starts_with("end")));

        let text = "<#if x></#";
        let items = completion_items(text, text.len(), true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| BLOCK_TAGS.contains(&i.label.as_str())), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());

        let text = "${obj?upp}";
        let at = text.find("upp").unwrap() + 3;
        let items = completion_items(text, at, true);
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.label.starts_with("upp")));
    }

    #[test]
    fn completion_offers_declared_variables_and_branches() {
        let text = "<#assign total = 1>\n<#if x>\n${tot}\n</#if>";
        let at = text.find("${tot}").unwrap() + 5;
        let items = completion_items(text, at, true);
        assert!(items.iter().any(|i| i.label == "total"), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());

        let text = "<#if x><#el";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "else"));
        assert!(items.iter().any(|i| i.label == "elseif"));
        assert!(!items.iter().any(|i| i.label == "case"));
    }

    #[test]
    fn signature_help_for_builtin_and_macro() {
        let text = "${s?replace(a, b)}";
        let at = text.find("b,").unwrap_or(text.len() - 3) + 1;
        let help = signature_help_at(text, at).unwrap();
        assert!(help.signatures[0].label.contains("?replace"));
        assert_eq!(help.signatures[0].parameters.len(), 2);

        let text = "<#macro box(w, h)>hi</#macro>\n<@box 1, 2/>";
        let at = text.rfind("2/").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert!(help.signatures[0].label.contains("<@box"));
        assert_eq!(help.signatures[0].parameters.len(), 2);
    }

    #[test]
    fn inlay_hints_show_loop_source_and_macro_params() {
        let text = "<#list users as user>${user}</#list>\n<#macro box(w, h)>x</#macro>\n<@box 1, 2/>";
        let range = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let mut p = FreeMarker;
        let hints = p.inlay_hints(&doc(text), range);
        assert!(hints.iter().any(|h| h.label.contains("users")), "{hints:?}");
        assert!(hints.iter().any(|h| h.label == "w: "), "{hints:?}");
        assert!(hints.iter().any(|h| h.label == "h: "), "{hints:?}");
    }

    #[test]
    fn formatting_preserves_pre_and_textarea_whitespace() {
        let text = "<div>\n<pre>\n    keep   spaces\n</pre>\n<p>x</p>\n</div>";
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.contains("    keep   spaces"), "{:?}", edits[0].text);
        assert!(edits[0].text.contains("  <p>x</p>"));
    }

    #[test]
    fn formatting_supports_prettier_two_space_preset() {
        let text = "<#if x>\n<p>a</p>\n</#if>";
        let edits = format_edits(text, None, &two_spaces(), PRINT_WIDTH);
        assert_eq!(edits[0].text, "<#if x>\n  <p>a</p>\n</#if>");
        let four = format_edits(text, None, &FormatOptions { tab_size: 4, insert_spaces: true }, PRINT_WIDTH);
        assert_eq!(four[0].text, "<#if x>\n    <p>a</p>\n</#if>");
    }

    #[test]
    fn large_document_allows_selection_formatting() {
        // `format` reads the printWidth setting; a mock host returns no value,
        // so the Prettier default applies.
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&[]);
        let mut text = "<p>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</p>\n".repeat(45_000);
        text.push_str("<#if x>\n<p>bad</p>\n</#if>");
        assert!(text.len() > MAX_SYNTAX_BYTES);
        let last_line = (text.lines().count() - 1) as u32;
        let range = EditorRange::new(
            Position { line: last_line - 2, character: 0 },
            Position { line: last_line, character: 0 },
        );
        let mut p = FreeMarker;
        let edits = p.format(&doc(&text), Some(range), two_spaces()).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.contains("  <p>bad</p>"));
        assert!(p.format(&doc(&text), None, two_spaces()).is_err());
    }

    #[test]
    fn fuzz_random_and_multibyte_text_never_panics() {
        // Cross-file code paths consult the host; a mock with no projects
        // makes every lookup return None instead of panicking.
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        let mut state = 0x9E37_79B9u64;
        let fragments: &[&str] = &[
            "<#if x>", "</#if>", "<#list", ">", "${", "}", "<@m/>", "?", "?upp",
            "<#--", "-->", "\"", "'", "\\", " ", "\n", "烫", "你好", "😀", "<script>", "</script>",
            "<#include \"", "<#import \"", "\" as ns>", "ns.", "<#macro m>", "</#macro>", "<#assign a = 1",
            "?eval", "</#list>",
        ];
        for _ in 0..300 {
            let mut text = String::new();
            for _ in 0..20 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let idx = (state >> 33) as usize % fragments.len();
                text.push_str(fragments[idx]);
            }
            let mut p = FreeMarker;
            let _ = p.highlights("freemarker", &text);
            let _ = p.outline("freemarker", &text);
            let _ = SyntaxProvider::folding(&mut p, "freemarker", &text);
            let _ = p.diagnostics(&doc(&text));
            let _ = p.injections(&doc(&text));
            let _ = p.inlay_hints(&doc(&text), EditorRange::new(Position { line: 0, character: 0 }, position(&text, text.len())));
            let _ = p.format(&doc(&text), None, two_spaces());
            let _ = p.document_links(&doc(&text));
            let _ = SemanticTokens::semantic_tokens(&mut p, &doc(&text));
            for (i, _) in text.char_indices() {
                let pos = position(&text, i);
                let _ = p.completion(&doc(&text), pos, None);
                let _ = p.hover(&doc(&text), pos);
                let _ = p.definition(&doc(&text), pos);
                let _ = p.document_highlights(&doc(&text), pos);
                let _ = p.selection_ranges(&doc(&text), pos);
            }
        }
    }

    // ---- Cross-file navigation ----------------------------------------------

    #[test]
    fn scans_template_refs() {
        let text = r#"<#include "common/head.ftl">
<#import  "lib/util.ftl"  as  util >
<#-- <#include "skipped.ftl"> -->
<#import "a.ftl" as x>
<#import "b.ftl" as x>"#;
        let refs = scan_template_refs(text);
        assert_eq!(refs.len(), 4, "{refs:?}");
        assert_eq!(refs[0].path, "common/head.ftl");
        assert!(refs[0].alias.is_none());
        let (alias, arange) = refs[1].alias.clone().unwrap();
        assert_eq!(alias, "util");
        assert_eq!(&text[arange.clone()], "util");
        // Comments are skipped; later imports shadow earlier ones.
        assert_eq!(alias_to_path(text, "x").as_deref(), Some("b.ftl"));
        assert_eq!(alias_to_path(text, "util").as_deref(), Some("lib/util.ftl"));
        assert!(alias_to_path(text, "nope").is_none());
        assert!(alias_to_path(text, "skipped.ftl").is_none());
    }

    #[test]
    fn template_refs_handle_quotes_and_multibyte() {
        let text = "<#include '单引号.ftl'>\n<#import \"未闭合.ftl as x>\n<#include>\n烫<#include \"好.ftl\">";
        let refs = scan_template_refs(text);
        let paths: Vec<&str> = refs.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["单引号.ftl", "好.ftl"], "{refs:?}");
    }

    #[test]
    fn path_helpers() {
        assert_eq!(parent_dir("C:/proj/a/t.ftl"), Some("C:/proj/a"));
        assert_eq!(parent_dir("C:\\proj\\t.ftl"), Some("C:\\proj"));
        assert_eq!(parent_dir("t.ftl"), None);
        assert_eq!(join_path("C:/proj", "sub/x.ftl"), "C:/proj/sub/x.ftl");
        assert_eq!(join_path("C:/proj/", "x.ftl"), "C:/proj/x.ftl");
        assert_eq!(join_path("C:/proj", "/abs/x.ftl"), "/abs/x.ftl");
        assert_eq!(join_path("C:/proj", "a\\b.ftl"), "C:/proj/a/b.ftl");
    }

    #[test]
    fn lib_completion_lists_macros_and_functions() {
        let lib = "<#macro box(w, h)>…</#macro>\n<#function fmt(v)><#return v></#function>\n<#assign cfg = 1>\n<#macro box(w, h)>dup</#macro>";
        let items = lib_completion_items(lib);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["box", "fmt", "cfg"], "{items:?}");
        assert_eq!(items[0].detail.as_deref(), Some("<@box(w,h)>"));
        assert_eq!(items[1].detail.as_deref(), Some("<@fmt(v)>"));
        assert_eq!(items[2].detail.as_deref(), Some("<#assign cfg = 1>"));
        assert_eq!(items[2].kind, Some(CompletionKind::Variable));
        let global = lib_completion_items("<#global shared = \"x\">");
        assert_eq!(global[0].label, "shared");
        assert_eq!(global[0].detail.as_deref(), Some("<#global shared = \"x\">"));
        assert_eq!(global[0].kind, Some(CompletionKind::Variable));
    }

    #[test]
    fn diagnostics_unused_macro_and_function() {
        let text = "<#macro unusedM(a)>x</#macro>\n<#macro usedM>y</#macro>\n<@usedM/>\n<#function unusedF(v)>x</#function>\n${usedF(1)}";
        let p = problems(text);
        let unused: Vec<&Problem> = p.iter().filter(|x| x.code == "unused-declaration").collect();
        assert_eq!(unused.len(), 2, "{p:?}");
        assert!(unused.iter().any(|x| x.message.contains("宏") && x.message.contains("unusedM")));
        assert!(unused.iter().any(|x| x.message.contains("函数") && x.message.contains("unusedF")));
    }

    #[test]
    fn diagnostics_function_boundary_does_not_count_header() {
        // `fmt(` inside the header must not count as a use.
        let text = "<#function fmt(v)><#return fmt(v)></#function>";
        let p = problems(text);
        // Recursion inside the body IS a use; nothing reported.
        assert!(!p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
        // No call at all → reported.
        let text = "<#function fmt(v)><#return 1></#function>";
        let p = problems(text);
        assert!(p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
    }

    #[test]
    fn diagnostics_unsafe_builtins() {
        for (expr, code) in [("${x?eval}", "unsafe-builtin"), ("${x?new}", "unsafe-builtin"), ("${x?interpret}", "unsafe-builtin")] {
            let p = problems(expr);
            assert!(p.iter().any(|x| x.code == code), "{expr}: {p:?}");
        }
        let p = problems("${x?upper_case}");
        assert!(!p.iter().any(|x| x.code == "unsafe-builtin"));
    }

    #[test]
    fn diagnostics_assign_inside_macro_offers_local_fix() {
        let text = "<#macro m>\n<#assign x = 1>\n</#macro>";
        let p = problems(text);
        let hit = p.iter().find(|x| x.code == "assign-in-macro").expect("{p:?}");
        assert_eq!(hit.severity, Severity::Warning);
        assert_eq!(&text[hit.range.clone()], "assign");
        let Some(Fix::Replace { range, text: fix }) = &hit.fix else { panic!("no fix") };
        assert_eq!(&text[range.clone()], "assign");
        assert_eq!(fix, "local");
        // Top-level assign is fine.
        let p = problems("<#assign x = 1>");
        assert!(!p.iter().any(|x| x.code == "assign-in-macro"), "{p:?}");
    }

    #[test]
    fn inlay_end_tags_name_their_opening_directive() {
        let text = "<#if user.active>\n<#list xs as x>\n${x}\n</#list>\n</#if>\n</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_at(text, full);
        // Two end tags on separate lines get hints; single-line pairs don't.
        let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
        assert!(labels.iter().any(|l| l.contains("<#list")), "{hints:?}");
        assert!(labels.iter().any(|l| l.contains("<#if")), "{hints:?}");
        // Requested range limits: only hints whose position is inside.
        let line1 = EditorRange::new(Position { line: 1, character: 0 }, Position { line: 1, character: 1 });
        assert!(inlay_hints_at(text, line1).is_empty(), "{hints:?}");
        // Same-line open/close gets no hint.
        let text = "<#if x>hi</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        assert!(inlay_hints_at(text, full).is_empty());
    }

    #[test]
    fn inlay_end_tags_truncate_long_labels_safely() {
        let text = "<#if 用户.名字 = \"很长的中文内容用于测试截断逻辑是否安全不炸\">x\ny</#if>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_at(text, full);
        if let Some(h) = hints.first() {
            assert!(h.label.len() <= 50, "{}", h.label);
        }
    }

    #[test]
    fn semantic_tokens_map_lex_kinds() {
        let text = "<#if x>\n${name?upper_case}\n</#if>";
        let mut p = FreeMarker;
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(!tokens.is_empty());
        // Directive delimiters and names are keywords.
        let first = &tokens[0];
        assert_eq!(first.kind, TokenKind::Keyword);
        assert_eq!(first.range.start.line, 0);
        assert_eq!(first.range.start.character, 0);
        // String literals inside tags.
        let text = "<#include \"a.ftl\">";
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::String), "{tokens:?}");
        // Built-ins after `?` are functions.
        let text = "${n?upper_case}";
        let tokens = SemanticTokens::semantic_tokens(&mut p, &doc(text));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Function), "{tokens:?}");
        // Interpolation variables.
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Variable), "{tokens:?}");
    }

    #[test]
    fn definition_inside_import_literal_targets_other_file() {
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        // Without a matching project the lookup returns nothing (no panic).
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("util").unwrap() + 2);
        assert!(p.definition(&doc(text), at).is_empty());
        // Same-document declarations still resolve.
        let text = "<#macro box>…</#macro>\n<@box/>";
        let at = position(text, text.find("<@box").unwrap() + 3);
        let targets = p.definition(&doc(text), at);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, "C:/proj/t.ftl");
    }

    #[test]
    fn v050_p0_p1_p2_features() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.add_project("C:/proj");
        mock.add_file("C:/proj/lib/util.ftl", "<#macro box(w, h)>x</#macro>\n<#function fmt(v)><#return v></#function>");
        let mut p = FreeMarker;

        // P0: `${ns.` and `${ns.bo` keep imported-namespace members alongside local items.
        let text = "<#import \"lib/util.ftl\" as u>\n<#assign local = 1>\n${u.";
        let at = position(text, text.len());
        let list = p.completion_list(&doc(text), at, Some("."));
        assert!(list.items.iter().any(|i| i.label == "box"), "{:?}", list.items);
        assert!(list.items.iter().any(|i| i.label == "local"));
        let text2 = "<#import \"lib/util.ftl\" as u>\n${u.bo}";
        let at2 = position(text2, text2.find("bo}").unwrap() + 2);
        let list2 = p.completion_list(&doc(text2), at2, None);
        assert!(list2.items.iter().any(|i| i.label == "box"), "{:?}", list2.items);

        // P0: oversized templates still get prefix highlighting and structure.
        let big = "<#macro m>x</#macro>\n".repeat(120_000);
        assert!(big.len() > MAX_SYNTAX_BYTES);
        assert!(!p.highlights("freemarker", &big).is_empty());
        assert!(!p.outline("freemarker", &big).is_empty());

        // P1: complete directive/builtin lists, identifier boundary, path normalisation.
        assert!(DIRECTIVES.contains(&"escape") && DIRECTIVES.contains(&"noparse") && DIRECTIVES.contains(&"visit"));
        assert!(BUILTINS.contains(&"sort_by") && BUILTINS.contains(&"group_by") && BUILTINS.contains(&"then"));
        assert!(!is_ident(b'-'));
        assert_eq!(join_path("C:/proj/a", "../b/x.ftl"), "C:/proj/b/x.ftl");
        assert_eq!(join_path("C:/proj/a", "./sub//x.ftl"), "C:/proj/a/sub/x.ftl");

        // P2: rendered doc comments.
        let rd = RenderedDoc {
            path: "C:/proj/t.ftl".into(),
            language: "freemarker".into(),
            style: "block".into(),
            start: 0,
            end: 18,
            text: "<#-- **标题** `code` -->".into(),
            html: String::new(),
        };
        let html = p.render(&rd).unwrap();
        assert!(html.contains("<strong>标题</strong>") && html.contains("<code>code</code>"), "{html}");

        // P2: multi-variant inline ghost text.
        let text = "<#if ";
        let ghosts = p.inline_completions(&doc(text), position(text, text.len()));
        assert!(ghosts.len() >= 2, "{ghosts:?}");
        assert!(ghosts.iter().any(|g| g.insert_text.contains("condition>")));

        // P2: line markers and reference code lenses.
        let text = "<#macro hello(a)>ok</#macro>\n<@hello 1/>";
        let markers = p.line_markers(&doc(text));
        assert!(markers.iter().any(|m| m.icon.as_deref() == Some("implemented") && m.line == 0), "{markers:?}");
        let lenses = p.code_lenses(&doc(text));
        assert!(lenses.iter().any(|l| l.title == "1 reference"), "{lenses:?}");

        // P2: deferred unused-declaration refactoring.
        let text = "<#macro unusedM>\n  x\n</#macro>\n";
        let action = CodeAction {
            title: "t".into(),
            kind: Some("refactor".into()),
            preferred: false,
            edits: vec![],
            data: Some(format!("unused-decl:{}", text.find("unusedM").unwrap())),
        };
        let resolved = p.resolve_code_action(&doc(text), action).unwrap();
        assert_eq!(resolved.edits.len(), 1);
        assert_eq!(resolved.edits[0].1[0].text, "");

        // P2: formatter settings (indentSize and blankLinesAfterMacro).
        let text = "<#if x>\n<p>a</p>\n</#if>";
        let edits = format_edits_with(text, None, &FormatOptions { tab_size: 2, insert_spaces: true }, PRINT_WIDTH, 4, 0);
        assert_eq!(edits[0].text, "<#if x>\n    <p>a</p>\n</#if>");
        let text = "<#macro m>\nx\n</#macro>\n<#macro n>\ny\n</#macro>";
        let edits = format_edits_with(text, None, &FormatOptions { tab_size: 2, insert_spaces: true }, PRINT_WIDTH, 0, 1);
        assert!(edits[0].text.contains("</#macro>\n\n<#macro n>"), "{:?}", edits[0].text);
    }

    // ---- 0.6.0 fixes and upgrades --------------------------------------------

    #[test]
    fn tag_scanner_skips_closers_inside_strings_and_brackets() {
        assert_eq!(find_close("(a > b) >", 0, b'>'), Some(8));
        assert_eq!(find_close("\"a > b\" >", 0, b'>'), Some(8));
        assert_eq!(find_close("{\"k\": 1} }", 0, b'}'), Some(9));
        assert_eq!(find_close("f(\")\") )", 0, b')'), Some(7));
        // An unterminated literal recovers at the end of its line.
        assert_eq!(find_close("\"open\n>", 0, b'>'), Some(6));

        let text = "<#assign s = \"a > b\">\n${ {\"k\": 1} }\n<#if (a > b)>ok</#if>";
        let (tags, _) = &*cached_tags(text);
        assert_eq!(tags.len(), 3, "{:?}", tags.iter().map(|t| (&t.name, &text[t.range.clone()])).collect::<Vec<_>>());
        assert_eq!(&text[tags[0].range.clone()], "<#assign s = \"a > b\">");
        assert_eq!(&text[tags[1].range.clone()], "<#if (a > b)>");
        let interps = cached_interps(text);
        assert_eq!(&text[interps[0].range.clone()], "${ {\"k\": 1} }");
        let tokens = lex(text);
        assert!(tokens.iter().any(|t| t.kind == Highlight::String && &text[t.range.clone()] == "\"a > b\""));
        assert!(!tokens.iter().any(|t| &text[t.range.clone()] == ">ok</#if>"));
    }

    #[test]
    fn rename_skips_comments_strings_and_plain_text() {
        let text = "<#macro box>hi</#macro>\n<#-- box -->\n<p>box</p>\n<#assign s = \"box\">\n<@box/>";
        let mut p = FreeMarker;
        let at = position(text, text.find("@box").unwrap() + 2);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#macro panel>hi</#macro>\n<#-- box -->\n<p>box</p>\n<#assign s = \"box\">\n<@panel/>"
        );
        // Caret inside a comment, a string or plain text cannot start a rename.
        let probes = [
            text.find("<#-- box").unwrap() + 6,
            text.find("\"box\"").unwrap() + 2,
            text.find("<p>box").unwrap() + 4,
        ];
        for probe in probes {
            assert!(p.prepare_rename(&doc(text), position(text, probe)).is_none(), "{probe}");
            let edits = p.rename(&doc(text), position(text, probe), "panel").unwrap();
            assert!(edits.is_empty(), "{probe}: {edits:?}");
        }
        // Member access is not renamed by a local rename.
        let text = "<#macro box>hi</#macro>\n${item.box}\n<@box/>";
        let at = position(text, text.find("@box").unwrap() + 2);
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        assert_eq!(apply_edits(text, &edits[0].1), "<#macro panel>hi</#macro>\n${item.box}\n<@panel/>");

        // Alias rename also leaves comments/plain text/strings untouched.
        let text = "<#import \"lib/util.ftl\" as util>\n<#-- util.box -->\n<p>util.box</p>\n<#assign s = \"util.x\">\n<@util.box/>";
        let at = position(text, text.find("<@util.").unwrap() + 3);
        let edits = p.rename(&doc(text), at, "u").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#import \"lib/util.ftl\" as u>\n<#-- util.box -->\n<p>util.box</p>\n<#assign s = \"util.x\">\n<@u.box/>"
        );
    }

    #[test]
    fn signature_help_picks_nearest_call_and_handles_nested_commas() {
        // An earlier `?builtin` and a later `<@macro>` must not shadow the call
        // the caret is actually inside.
        let text = "<#macro box(w, h)>hi</#macro>\n${x?upper_case}\n<@box 1, 2/>";
        let at = text.rfind("2/").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert!(help.signatures[0].label.contains("<@box("), "{:?}", help.signatures[0].label);
        assert_eq!(help.signatures[0].parameters.len(), 2);
        assert_eq!(help.active_parameter, 1);

        // Commas inside nested calls and string literals are not separators;
        // the active parameter is clamped to the declared parameter count.
        let text = "${s?replace(f(a, b), \"x, y\", c)}";
        let at = text.find("c)").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert_eq!(help.signatures[0].label, "?replace(old, new)");
        assert_eq!(help.active_parameter, 1);
        let text = "${s?replace(f(a, b), g(c, d))}";
        let at = text.find("g(c").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert_eq!(help.active_parameter, 1);
        // `)` inside a string does not close the call early.
        let text = "${s?replace(\")\", \"x\")}";
        let at = text.rfind("x").unwrap();
        let help = signature_help_at(text, at).unwrap();
        assert_eq!(help.active_parameter, 1);
    }

    #[test]
    fn signature_help_and_inlay_hints_work_for_namespace_macros() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file("C:/proj/lib/util.ftl", "<#macro box(w, h)>hi</#macro>");
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box 1, 2/>";
        let at = text.rfind("2/").unwrap();
        let help = signature_help_with(Some("C:/proj/t.ftl"), text, at).unwrap();
        assert!(help.signatures[0].label.contains("<@u.box("), "{:?}", help.signatures[0].label);
        assert_eq!(help.signatures[0].parameters.len(), 2);
        assert_eq!(help.active_parameter, 1);
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_with(Some("C:/proj/t.ftl"), text, full);
        let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
        assert!(labels.contains(&"w: "), "{hints:?}");
        assert!(labels.contains(&"h: "), "{hints:?}");
    }

    #[test]
    fn macro_params_handle_short_names_and_nested_defaults() {
        let text = "<#macro a b>hi</#macro>\n<#function f(x, y = 2, z = g(1, 2))><#return x></#function>\n<@a b=1/>\n${f(1, 2, 3)}";
        assert_eq!(macro_parameters(text, "a"), Some(vec!["b".to_string()]));
        assert_eq!(
            macro_parameters(text, "f"),
            Some(vec!["x".to_string(), "y".to_string(), "z".to_string()]),
            "nested call comma inside default must not split the parameter"
        );
        assert_eq!(macro_params_decl("<#macro a b>", "a"), (vec!["b".to_string()], Vec::new()));
        assert_eq!(
            macro_params_decl("<#function f(x, y = 2)>", "f"),
            (vec!["x".to_string()], vec!["y".to_string()])
        );
        // A name that is only a prefix of the real declaration is rejected.
        assert_eq!(macro_params_decl("<#macro ab x>", "a"), (Vec::new(), Vec::new()));
        // Short-name declaration + call validates cleanly.
        let p = problems("<#macro a b>hi</#macro>\n<@a b=1/>");
        assert!(!p.iter().any(|x| x.code == "unknown-macro-param" || x.code == "missing-macro-param"), "{p:?}");
    }

    #[test]
    fn inlay_hints_handle_comments_nested_args_and_named_args() {
        let text = "<#-- <#list xs as x> <@box 1, 2/> -->\n<#macro box(w, h)>x</#macro>\n<@box f(a, b), g(c, d)/>\n<@box w=1 h=2/>";
        let full = EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()));
        let hints = inlay_hints_at(text, full);
        let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels.iter().filter(|l| **l == "w: ").count(), 1, "{hints:?}");
        assert_eq!(labels.iter().filter(|l| **l == "h: ").count(), 1, "{hints:?}");
        assert!(!labels.iter().any(|l| l.contains(" ← ")), "{hints:?}");

        // `as` inside a string literal is not the list alias keyword.
        let text = "<#list map[\"a as b\"] as item>${item}</#list>";
        let hints = inlay_hints_at(text, full_range(text));
        assert!(hints.iter().any(|h| h.label == " ← map[\"a as b\"]"), "{hints:?}");
    }

    fn full_range(text: &str) -> EditorRange {
        EditorRange::new(Position { line: 0, character: 0 }, position(text, text.len()))
    }

    #[test]
    fn lex_highlights_macro_call_tags_and_named_args() {
        let text = "<@box w=1 h=(a==b)>hi</@box>";
        let tokens = lex(text);
        let funcs: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::FunctionCall)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(funcs, vec!["box", "box"]);
        let keywords: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::Keyword)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(keywords, vec!["w", "h"]);
        // `==` is a comparison, not a named argument.
        let text = "<@box x==1/>";
        let tokens = lex(text);
        assert!(!tokens.iter().any(|t| t.kind == Highlight::Keyword), "{tokens:?}");
        // Namespaced calls highlight both namespace and member.
        let text = "<@ns.box a=1/>";
        let tokens = lex(text);
        let funcs: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::FunctionCall)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(funcs, vec!["ns", "box"]);
        let keywords: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::Keyword)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(keywords, vec!["a"]);
    }

    #[test]
    fn diagnostics_check_imported_members_and_missing_templates() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file(
            "C:/proj/lib/util.ftl",
            "<#macro box(w, h)>hi</#macro>\n<#function fmt(v)><#return v></#function>",
        );

        let good = "<#import \"lib/util.ftl\" as u>\n<@u.box/>\n${u.fmt(1)}";
        let messages = diags(good);
        assert!(
            !messages.iter().any(|m| m.contains("没有宏或函数") || m.contains("不存在")),
            "{messages:?}"
        );

        let typo = "<#import \"lib/util.ftl\" as u>\n<@u.bx/>";
        let messages = diags(typo);
        assert!(
            messages.iter().any(|m| m.contains("没有宏或函数 `bx`") && m.contains("<@u.box>")),
            "{messages:?}"
        );
        let actions = fixes(typo);
        let fix = actions.iter().find(|a| a.title.contains("没有宏或函数 `bx`")).expect("member fix");
        assert_eq!(fix.edits[0].1[0].text, "box");
        assert_eq!(fix.edits[0].1[0].range.start.line, 1);

        // A missing include/import target is reported on the path literal.
        let missing = "<#include \"lib/nope.ftl\">";
        let found = problems_in("C:/proj/t.ftl", missing);
        let hit = found.iter().find(|p| p.code == "missing-template").expect("missing-template");
        assert_eq!(hit.severity, Severity::Warning);
        assert_eq!(&missing[hit.range.clone()], "\"lib/nope.ftl\"");
    }

    #[test]
    fn diagnostics_unused_detection_ignores_comments_strings_and_plain_text() {
        let _mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        let text = "<#import \"lib/util.ftl\" as util>\n<#-- util.box -->\n<p>util.box</p>\n<#assign s = \"util.box\">";
        let actions = fixes(text);
        assert!(actions.iter().any(|a| a.title.contains("`util` 未被使用")), "{actions:?}");
        let used = "<#import \"lib/util.ftl\" as util>\n<#assign s = util.x>";
        assert!(!diags(used).iter().any(|m| m.contains("未被使用")));

        let text = "<#function f(x)><#return x></#function>\n<#-- f(1) -->\n<p>f(1)</p>\n<#assign s = \"f(1)\">";
        let p = problems(text);
        assert!(p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
        let used = "<#function f(x)><#return x></#function>\n${f(1)}";
        let p = problems(used);
        assert!(!p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");

        // `<@box/>` inside a string in a tag is not a real macro use.
        let text = "<#macro ghost>hi</#macro>\n<#assign s = \"<@ghost/>\">";
        let p = problems(text);
        assert!(p.iter().any(|x| x.code == "unused-declaration"), "{p:?}");
        assert!(!p.iter().any(|x| x.code == "unknown-macro-call"), "{p:?}");
    }

    #[test]
    fn lexing_honors_token_budget_and_template_paths() {
        let text = "<#if x>${x?upper_case}</#if>".repeat(10);
        let tokens = lex_limited(&text, 25);
        assert_eq!(tokens.len(), 25);
        assert!(tokens.iter().all(|t| t.range.end <= text.len() && t.range.start < t.range.end));
        assert!(lex(&text).len() > 25);

        for p in ["a.ftl", "dir/B.FTL", "x.ftlh", "x.FTLH", "x.ftl.html"] {
            assert!(is_freemarker_path(p), "{p}");
        }
        for p in ["a.html", "a.ftl.bak", "ftl", ".ftl", "a.ftl/"] {
            assert!(!is_freemarker_path(p), "{p}");
        }
    }

    #[test]
    fn live_document_labels_refresh_and_path_subscriptions() {
        let mock = openidea_plugin::mock::MockHost::install()
            .with_capabilities(&["events", "project.read", "editor.read"]);
        mock.set_project_root(Some("C:/proj"));
        let text = "<#if x>\n<p>hi</p>\n</#if>\n";
        mock.add_file("C:/proj/t.ftl", text);
        let mut p = FreeMarker;
        Plugin::activate(&mut p, &Context::default()).unwrap();
        let subs = mock.path_subscriptions();
        let expected: Vec<String> = TEMPLATE_EXTENSIONS
            .iter()
            .map(|ext| format!("**/*.{ext}"))
            .collect();
        assert_eq!(
            subs.get("document-changed").cloned().unwrap_or_default(),
            expected,
            "{subs:?}"
        );
        assert!(subs.contains_key("files-changed"), "{subs:?}");

        // Newer host: project root plus project-relative path in the event.
        let change = openidea_plugin::DocumentChanged {
            path: "t.ftl".into(),
            project: Some("C:/proj".into()),
            base_version: 0,
            version: 1,
            changes: Vec::new(),
        };
        Plugin::handle_events(&mut p, &[Event::DocumentChanged(change)], &mock.invocation());
        let labels = mock.font_labels();
        let set = labels
            .iter()
            .find(|((id, path), _)| id == "freemarker.end-tags" && path.ends_with("/t.ftl"))
            .map(|(_, labels)| labels.clone())
            .unwrap_or_else(|| panic!("no labels for t.ftl: {:?}", labels.keys().collect::<Vec<_>>()));
        assert!(set.iter().any(|l| l.text == "\u{21d0}if"), "{set:?}");

        // Older host without `project`: resolved through the open editor.
        mock.open_editor("C:/proj/t.ftl", "freemarker", text, &[]);
        let old = openidea_plugin::DocumentChanged {
            path: "t.ftl".into(),
            project: None,
            base_version: 1,
            version: 2,
            changes: Vec::new(),
        };
        Plugin::handle_events(&mut p, &[Event::DocumentChanged(old)], &mock.invocation());
        assert!(mock
            .font_labels()
            .keys()
            .any(|(id, path)| id == "freemarker.end-tags" && path.ends_with("/t.ftl")));

        // Non-template documents are filtered out before refreshing labels.
        mock.add_file("C:/proj/page.html", "<#if x>\n</#if>");
        let html = openidea_plugin::DocumentChanged {
            path: "page.html".into(),
            project: Some("C:/proj".into()),
            base_version: 0,
            version: 1,
            changes: Vec::new(),
        };
        Plugin::handle_events(&mut p, &[Event::DocumentChanged(html)], &mock.invocation());
        assert!(!mock
            .font_labels()
            .keys()
            .any(|(id, path)| id == "freemarker.end-tags" && path.ends_with("/page.html")));
    }

    #[test]
    fn diagnostics_check_builtins_in_tag_arguments_and_imported_macro_params() {
        let text = "<#if x?uppercase>hi</#if>";
        let p = problems(text);
        let hit = p.iter().find(|x| x.code == "unknown-builtin").expect("tag builtin");
        assert!(hit.message.contains("uppercase") && hit.message.contains("upper_case"), "{:?}", hit);
        assert_eq!(&text[hit.range.clone()], "uppercase");
        let Some(Fix::Replace { range, text: fix }) = &hit.fix else { panic!("builtin fix") };
        assert_eq!(&text[range.clone()], "uppercase");
        assert_eq!(fix, "upper_case");

        let text = "<#assign a = x?uppercase>";
        let p = problems(text);
        assert!(
            p.iter().any(|x| x.code == "unknown-builtin" && &text[x.range.clone()] == "uppercase"),
            "{p:?}"
        );
        let text = "<#macro box label></#macro>\n<@box label=x?uppercase/>";
        let p = problems(text);
        assert!(
            p.iter().any(|x| x.code == "unknown-builtin" && &text[x.range.clone()] == "uppercase"),
            "{p:?}"
        );
        // Strings and comments are still ignored.
        let p = problems("<#assign s = \"x?uppercase\">\n<#-- <#if y?nope></#if> -->");
        assert!(!p.iter().any(|x| x.code == "unknown-builtin"), "{p:?}");
        // Unsafe built-ins are flagged in tags too, once per occurrence.
        let text = "<#if x?eval>hi</#if>\n${y?eval}";
        let p = problems(text);
        assert_eq!(p.iter().filter(|x| x.code == "unsafe-builtin").count(), 2, "{p:?}");

        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file("C:/proj/lib/ui.ftl", "<#macro card(title, tone = \"info\")>x</#macro>");

        let missing = "<#import \"lib/ui.ftl\" as ui>\n<@ui.card tone=\"ok\"/>";
        let p = problems_in("C:/proj/t.ftl", missing);
        let hit = p.iter().find(|x| x.code == "missing-macro-param").expect("missing param");
        assert_eq!(&missing[hit.range.clone()], "card");
        assert!(hit.message.contains("<@ui.card>") && hit.message.contains("title"), "{:?}", hit);

        let unknown = "<#import \"lib/ui.ftl\" as ui>\n<@ui.card bad=1 title=\"a\"/>";
        let p = problems_in("C:/proj/t.ftl", unknown);
        let hit = p.iter().find(|x| x.code == "unknown-macro-param").expect("unknown param");
        assert_eq!(&unknown[hit.range.clone()], "bad");
        assert!(hit.message.contains("<@ui.card>") && hit.message.contains("bad"), "{:?}", hit);

        let ok = "<#import \"lib/ui.ftl\" as ui>\n<@ui.card \"a\"/>\n<@ui.card title=\"a\" tone=\"ok\"/>";
        let p = problems_in("C:/proj/t.ftl", ok);
        assert!(
            !p.iter().any(|x| x.code == "missing-macro-param" || x.code == "unknown-macro-param"),
            "{p:?}"
        );

        let ignored = "<#import \"lib/ui.ftl\" as ui>\n<#-- freemarker-ignore -->\n<@ui.card tone=\"ok\"/>";
        let p = problems_in("C:/proj/t.ftl", ignored);
        assert!(!p.iter().any(|x| x.code == "missing-macro-param"), "{p:?}");
    }

    #[test]
    fn function_hover_signature_help_and_namespace_variables() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        let lib = "<#-- 格式化数字 -->\n<#function fmt(v, digits = 2)><#return v></#function>\n<#-- 库版本 -->\n<#assign version = \"1.0\">\n<#global build = 7>\n<#-- 卡片 -->\n<#macro card(title)>x</#macro>";
        mock.add_file("C:/proj/lib/util.ftl", lib);
        let mut p = FreeMarker;

        let local = "<#-- 本地格式化 -->\n<#function local_fmt(v)><#return v></#function>\n${local_fmt(1)}";
        let at = position(&local, local.rfind("local_fmt").unwrap() + 2);
        let h = p.hover(&doc(local), at).expect("local function hover");
        assert!(
            h.markdown.contains("自定义函数")
                && h.markdown.contains("<#function local_fmt(v)>")
                && h.markdown.contains("本地格式化"),
            "{}",
            h.markdown
        );
        let at = local.rfind("1)").unwrap();
        let help = signature_help_with(Some("C:/proj/t.ftl"), local, at).expect("local function signature");
        assert_eq!(help.signatures[0].label, "local_fmt(v)");
        assert_eq!(help.signatures[0].parameters.len(), 1);
        assert!(help.signatures[0]
            .documentation
            .as_deref()
            .unwrap_or("")
            .contains("自定义函数"));

        let text = "<#import \"lib/util.ftl\" as u>\n${u.fmt(12, 3)}\n${u.version} ${u.build}";
        let at = position(&text, text.find("fmt").unwrap() + 1);
        let h = p.hover(&doc(text), at).expect("namespace function hover");
        assert!(
            h.markdown.contains("自定义函数")
                && h.markdown.contains("<#function fmt(v, digits = 2)>")
                && h.markdown.contains("格式化数字"),
            "{}",
            h.markdown
        );
        let at = text.find("version").unwrap() + 2;
        let h = p.hover(&doc(text), position(&text, at)).expect("namespace variable hover");
        assert!(
            h.markdown.contains("命名空间变量")
                && h.markdown.contains("<#assign version = \"1.0\">")
                && h.markdown.contains("库版本"),
            "{}",
            h.markdown
        );
        let at = text.find("build").unwrap();
        let h = p.hover(&doc(text), position(&text, at)).expect("namespace global hover");
        assert!(
            h.markdown.contains("命名空间变量") && h.markdown.contains("<#global build = 7>"),
            "{}",
            h.markdown
        );
        let at = text.find("3)").unwrap();
        let help = signature_help_with(Some("C:/proj/t.ftl"), text, at).expect("namespace function signature");
        assert_eq!(help.signatures[0].label, "u.fmt(v, digits)");
        assert_eq!(help.signatures[0].parameters.len(), 2);
        assert_eq!(help.active_parameter, 1);
        let docs = help.signatures[0].documentation.as_deref().unwrap_or("");
        assert!(docs.contains("lib/util.ftl") && docs.contains("自定义函数"), "{docs}");

        // Namespace completion includes <#assign>/<#global> variables too.
        let comp = "<#import \"lib/util.ftl\" as u>\n${u.";
        let list = p.completion_list(&doc(comp), position(&comp, comp.len()), Some("."));
        for name in ["fmt", "version", "build", "card"] {
            assert!(
                list.items.iter().any(|i| i.label == name),
                "missing {name}: {:?}",
                list.items
            );
        }
        let ver = list.items.iter().find(|i| i.label == "version").unwrap();
        assert_eq!(ver.kind, Some(CompletionKind::Variable));
        assert_eq!(ver.detail.as_deref(), Some("<#assign version = \"1.0\">"));

        // Imported macro hover still identifies directives and shows docs.
        let call = "<#import \"lib/util.ftl\" as u>\n<@u.card title=\"a\"/>";
        let at = call.find("card").unwrap();
        let h = p.hover(&doc(call), position(&call, at)).expect("namespace macro hover");
        assert!(
            h.markdown.contains("自定义指令")
                && h.markdown.contains("<#macro card(title)>")
                && h.markdown.contains("卡片"),
            "{}",
            h.markdown
        );
    }

    #[test]
    fn css_color_previews_and_presentations() {
        let mut p = FreeMarker;
        let text = "<style>\n.a {\n  color: #ff0000;\n  background: rgba(0, 128, 255, 0.5);\n  border: 1px solid red;\n  outline-color: hsl(120, 100%, 50%);\n  content: \"blue\";\n  fill: ${fill};\n}\n</style>\n<p style=\"color: #0f08; background: blue\">x</p>";
        let d = doc(text);
        let colors = p.colors(&d);
        assert_eq!(colors.len(), 6, "{colors:?}");
        let range_of = |start: usize, len: usize| {
            EditorRange::new(position(text, start), position(text, start + len))
        };
        let find = |needle: &str, start: usize| -> &ColorInfo {
            let range = range_of(start, needle.len());
            colors
                .iter()
                .find(|c| c.range == range)
                .unwrap_or_else(|| panic!("no color for {needle} at {start}: {colors:?}"))
        };

        let red = find("#ff0000", text.find("#ff0000").unwrap());
        assert!(
            (red.red - 1.0).abs() < 0.01
                && red.green.abs() < 0.01
                && red.blue.abs() < 0.01
                && (red.alpha - 1.0).abs() < 0.01
        );
        let rgba_text = "rgba(0, 128, 255, 0.5)";
        let rgba = find(rgba_text, text.find(rgba_text).unwrap());
        assert!(
            rgba.red.abs() < 0.01
                && (rgba.green - 128.0 / 255.0).abs() < 0.01
                && (rgba.blue - 1.0).abs() < 0.01
                && (rgba.alpha - 0.5).abs() < 0.01
        );
        let named = find("red", text.find("solid red").unwrap() + 6);
        assert!((named.red - 1.0).abs() < 0.01 && named.green.abs() < 0.01 && named.blue.abs() < 0.01);
        let hsl_text = "hsl(120, 100%, 50%)";
        let hsl = find(hsl_text, text.find(hsl_text).unwrap());
        assert!(hsl.red.abs() < 0.01 && (hsl.green - 1.0).abs() < 0.01 && hsl.blue.abs() < 0.01);
        let inline_hex = find("#0f08", text.find("#0f08").unwrap());
        assert!(
            inline_hex.red.abs() < 0.01
                && (inline_hex.green - 1.0).abs() < 0.01
                && inline_hex.blue.abs() < 0.01
                && (inline_hex.alpha - 136.0 / 255.0).abs() < 0.01
        );
        let inline_blue = find("blue", text.find("background: blue").unwrap() + 12);
        assert!(inline_blue.red.abs() < 0.01 && inline_blue.green.abs() < 0.01 && (inline_blue.blue - 1.0).abs() < 0.01);

        // Only real CSS contexts are scanned: not comments, strings or plain text.
        assert!(p.colors(&doc("<#-- <style>.a{color:red}</style> -->")).is_empty());
        assert!(p.colors(&doc("<p>color: red; background: #fff</p>")).is_empty());

        let red_pres = p.color_presentations(
            &d,
            ColorInfo { range: range_of(0, 0), red: 1.0, green: 0.0, blue: 0.0, alpha: 1.0 },
        );
        assert_eq!(red_pres, vec!["#ff0000", "rgb(255, 0, 0)", "hsl(0, 100%, 50%)"]);
        let alpha_pres = p.color_presentations(
            &d,
            ColorInfo { range: range_of(0, 0), red: 0.0, green: 128.0 / 255.0, blue: 1.0, alpha: 0.5 },
        );
        assert_eq!(alpha_pres[0], "#0080ff80");
        assert_eq!(alpha_pres[1], "rgba(0, 128, 255, 0.5)");
        assert_eq!(alpha_pres[2], "hsla(210, 100%, 50%, 0.5)");
    }

    // ---- 0.8.0 additions -----------------------------------------------------

    #[test]
    fn completion_inside_tag_expressions_and_scoped_bindings() {
        let text = "<#macro card(title, tone = \"info\")>\n  ${ti}\n</#macro>\n<#list users as user, idx>\n  ${us}\n</#list>\n<#assign total = 1>\n<#if to";
        let at = text.find("${ti").unwrap() + 5;
        let items = completion_items(text, at, true);
        let title = items
            .iter()
            .find(|i| i.label == "title")
            .unwrap_or_else(|| panic!("missing macro param: {items:?}"));
        assert_eq!(title.kind, Some(CompletionKind::Variable));
        assert_eq!(title.detail.as_deref(), Some("宏参数"));
        let at = text.find("${us").unwrap() + 5;
        let items = completion_items(text, at, true);
        let user = items
            .iter()
            .find(|i| i.label == "user")
            .unwrap_or_else(|| panic!("missing loop var: {items:?}"));
        assert_eq!(user.detail.as_deref(), Some("循环变量"));
        assert!(items.iter().any(|i| i.label == "idx"), "{items:?}");
        // A loop variable is not offered once its `<#list>` block closed.
        let closed = "<#list users as user, idx>${user}</#list>\n${us";
        let items = completion_items(closed, closed.len(), true);
        assert!(!items.iter().any(|i| i.label == "user" || i.label == "idx"), "{items:?}");

        // Directive arguments are expression slots, both right after `<#if `
        // and while typing a name.
        for text in ["<#assign total = 1>\n<#if ", "<#assign total = 1>\n<#if to"] {
            let items = completion_items(text, text.len(), true);
            assert!(
                items.iter().any(|i| i.label == "total"),
                "{text:?}: {:?}",
                items.iter().map(|i| &i.label).collect::<Vec<_>>()
            );
        }
        for text in ["<#assign total = 1>\n<#if ", "<#assign total = 1>\n<#if tr"] {
            let items = completion_items(text, text.len(), true);
            assert!(items.iter().any(|i| i.label == "true"), "{text:?}: {items:?}");
        }
        // The typed prefix filters both keywords and variables.
        let text = "<#assign total = 1>\n<#if to";
        let items = completion_items(text, text.len(), true);
        assert!(!items.iter().any(|i| i.label == "true"), "{items:?}");
        // Macro-call attributes are expressions too.
        let text = "<#macro box(title)></#macro>\n<#assign total = 1>\n<@box title=to";
        let items = completion_items(text, text.len(), true);
        assert!(items.iter().any(|i| i.label == "total"), "{items:?}");
        // Right after `<@` only local macros are candidates.
        let text = "<#macro card(title)></#macro>\n<@ca";
        let items = completion_items(text, text.len(), true);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].label, "card");
        assert_eq!(items[0].kind, Some(CompletionKind::Method));

        // Imported namespace members complete inside directive arguments too.
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        mock.add_file("C:/proj/lib/util.ftl", "<#assign cfg = 1>");
        let text = "<#import \"lib/util.ftl\" as u>\n<#if u.c";
        let mut p = FreeMarker;
        let list = p.completion_list(&doc(text), position(text, text.len()), None);
        assert!(list.items.iter().any(|i| i.label == "cfg"), "{:?}", list.items);
    }

    #[test]
    fn scoped_bindings_hover_and_definition() {
        let mut p = FreeMarker;
        let text = "<#-- 卡片 -->\n<#macro card(title, tone = \"info\")>\n  <p>${title}</p>\n</#macro>\n<#assign total = 1>\n${total}";
        let at = text.rfind("title").unwrap() + 2;
        let h = p.hover(&doc(text), position(text, at)).expect("param hover");
        assert!(
            h.markdown.contains("宏参数") && h.markdown.contains("<#macro card(title, tone = \"info\")>"),
            "{}",
            h.markdown
        );
        let locs = p.definition(&doc(text), position(text, at));
        assert_eq!(locs.len(), 1, "{locs:?}");
        let param_at = text.find("title").unwrap();
        assert_eq!(locs[0].range.start, position(text, param_at));
        assert_eq!(locs[0].range.end, position(text, param_at + "title".len()));

        let text = "<#list users as user, idx>\n  ${user} ${idx}\n</#list>";
        let at = text.rfind("idx").unwrap() + 1;
        let h = p.hover(&doc(text), position(text, at)).expect("loop hover");
        assert!(
            h.markdown.contains("循环变量") && h.markdown.contains("<#list users as user, idx>"),
            "{}",
            h.markdown
        );
        let locs = p.definition(&doc(text), position(text, at));
        assert_eq!(locs.len(), 1, "{locs:?}");
        assert_eq!(locs[0].range.start, position(text, text.find("idx").unwrap()));

        let text = "<#assign total = 1>\n${total}";
        let at = text.rfind("total").unwrap() + 1;
        let h = p.hover(&doc(text), position(text, at)).expect("variable hover");
        assert!(
            h.markdown.contains("FreeMarker 变量") && h.markdown.contains("<#assign total = 1>"),
            "{}",
            h.markdown
        );
        let text = "<#macro box(w, h)>x</#macro>";
        let at = text.find("box").unwrap() + 1;
        let h = p.hover(&doc(text), position(text, at)).expect("macro decl hover");
        assert!(h.markdown.contains("自定义指令") && h.markdown.contains("<#macro box(w, h)>"), "{}", h.markdown);
        // `<@box/>` still targets the macro declaration, not a parameter of
        // the same name in an outer scope.
        let text = "<#macro box(box)>${box}</#macro>\n<@box/>";
        let at = text.rfind("box").unwrap() + 1;
        let locs = p.definition(&doc(text), position(text, at));
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].range.start, position(text, text.find("<#macro box").unwrap()));
    }

    #[test]
    fn lexer_splits_chained_builtins_and_numbers() {
        let text = "${s?trim?upper_case}";
        let tokens = lex(text);
        let funcs: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::FunctionCall)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(funcs, vec!["?trim", "?upper_case"]);

        let text = "<#assign x = 1.5 + 2e3 + 1.2.3>";
        let tokens = lex(text);
        let nums: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == Highlight::Number)
            .map(|t| &text[t.range.clone()])
            .collect();
        assert_eq!(nums, vec!["1.5", "2e3", "1.2", "3"]);
    }

    #[test]
    fn document_symbols_include_details_and_nesting() {
        let text = "<#macro card(title, tone = \"info\")>\n  <#assign label = title>\n</#macro>\n<#import \"lib/util.ftl\" as u>\n<#assign count = 1>";
        let mut p = FreeMarker;
        let syms = p.document_symbols(&doc(text));
        let card_idx = syms.iter().position(|s| s.name == "card").expect("card symbol");
        assert_eq!(syms[card_idx].kind, "macro");
        assert_eq!(syms[card_idx].detail, "(title, tone)");
        assert_eq!(syms[card_idx].parent, None);
        let label = syms.iter().find(|s| s.name == "label").expect("label symbol");
        assert_eq!(label.kind, "field");
        assert_eq!(label.detail, "title");
        assert_eq!(label.parent, Some(card_idx as u32));
        let import = syms.iter().find(|s| s.name.contains("util.ftl")).expect("import symbol");
        assert_eq!(import.kind, "module");
        assert_eq!(import.detail, "\"lib/util.ftl\" as u");
        let count = syms.iter().find(|s| s.name == "count").expect("count symbol");
        assert_eq!(count.detail, "1");
        for s in &syms {
            let rs = offset(text, s.range.start).unwrap();
            let re = offset(text, s.range.end).unwrap();
            let ss = offset(text, s.selection_range.start).unwrap();
            let se = offset(text, s.selection_range.end).unwrap();
            assert!(rs <= ss && ss < se && se <= re, "{s:?}");
            if let Some(parent) = s.parent {
                assert!((parent as usize) < syms.iter().position(|x| std::ptr::eq(x, s)).unwrap());
            }
        }
        let mut other = doc("x");
        other.language = "plaintext".into();
        assert!(p.document_symbols(&other).is_empty());
    }

    #[test]
    fn css_colors_support_modern_syntax_units_and_transparent() {
        let mut p = FreeMarker;
        let text = "<style>.a { color: rgb(255 0 0 / 50%); background: hsl(0.5turn, 100%, 50%); border-color: transparent; outline-color: hsl(180deg, 100%, 50%); }</style>";
        let d = doc(text);
        let colors = p.colors(&d);
        assert_eq!(colors.len(), 4, "{colors:?}");
        let find = |needle: &str| -> &ColorInfo {
            let start = text.find(needle).unwrap();
            let range = EditorRange::new(position(text, start), position(text, start + needle.len()));
            colors.iter().find(|c| c.range == range).unwrap_or_else(|| panic!("no color for {needle}: {colors:?}"))
        };
        let rgb = find("rgb(255 0 0 / 50%)");
        assert!((rgb.red - 1.0).abs() < 0.01 && rgb.green.abs() < 0.01 && rgb.blue.abs() < 0.01);
        assert!((rgb.alpha - 0.5).abs() < 0.01);
        for needle in ["hsl(0.5turn, 100%, 50%)", "hsl(180deg, 100%, 50%)"] {
            let cyan = find(needle);
            assert!(cyan.red.abs() < 0.01 && (cyan.green - 1.0).abs() < 0.01 && (cyan.blue - 1.0).abs() < 0.01);
            assert!((cyan.alpha - 1.0).abs() < 0.01);
        }
        let transparent = find("transparent");
        assert!(transparent.alpha.abs() < 0.01);
        assert!(transparent.red.abs() < 0.01 && transparent.green.abs() < 0.01 && transparent.blue.abs() < 0.01);
    }

    // ---- 0.9.0 additions -----------------------------------------------------

    #[test]
    fn rename_loop_variables_is_scope_aware() {
        let text = "<#list items as item>\n  ${item}\n  <#list item.children as item>${item}</#list>\n</#list>\n${item}\n<#-- item -->";
        let mut p = FreeMarker;
        let at = position(text, text.find("${item}").unwrap() + 2);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "entry").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#list items as entry>\n  ${entry}\n  <#list entry.children as item>${item}</#list>\n</#list>\n${item}\n<#-- item -->"
        );

        // Renaming the inner shadowing variable touches only the inner block.
        let inner_use = text.find("${item}</#list>").unwrap() + 2;
        let at = position(text, inner_use);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "child").unwrap();
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#list items as item>\n  ${item}\n  <#list item.children as child>${child}</#list>\n</#list>\n${item}\n<#-- item -->"
        );

        // Renaming from the declaration header works too, including `#items`
        // with its optional second index variable.
        let at = position(text, text.find("as item>").unwrap() + 4);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let items = "<#items users as u, idx>${u}${idx}</#items>";
        let at = position(items, items.find("u}").unwrap());
        let edits = p.rename(&doc(items), at, "user").unwrap();
        assert_eq!(apply_edits(items, &edits[0].1), "<#items users as user, idx>${user}${idx}</#items>");
        let at = position(items, items.find("idx}").unwrap());
        let edits = p.rename(&doc(items), at, "i").unwrap();
        assert_eq!(apply_edits(items, &edits[0].1), "<#items users as u, i>${u}${i}</#items>");

        // Outside the block the variable is not a renameable symbol.
        let text = "<#list items as item>${item}</#list>\n${item}";
        let at = position(text, text.rfind("item").unwrap());
        assert!(p.prepare_rename(&doc(text), at).is_none());
        assert!(p.rename(&doc(text), at, "x").unwrap().is_empty());
    }

    #[test]
    fn rename_macro_parameters_and_shadowed_declarations() {
        let text = "<#macro box(title=\"hi\", size=1)>${title}${size}</#macro>\n<@box title=\"a\" size=2/>\n<#list xs as title>${title}</#list>\n<#-- title -->";
        let mut p = FreeMarker;
        let at = position(text, text.find("${title}").unwrap() + 2);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "heading").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#macro box(heading=\"hi\", size=1)>${heading}${size}</#macro>\n<@box heading=\"a\" size=2/>\n<#list xs as title>${title}</#list>\n<#-- title -->"
        );

        // Caret on a named argument renames the macro parameter it feeds.
        let at = position(text, text.find("title=\"a\"").unwrap() + 1);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "heading").unwrap();
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#macro box(heading=\"hi\", size=1)>${heading}${size}</#macro>\n<@box heading=\"a\" size=2/>\n<#list xs as title>${title}</#list>\n<#-- title -->"
        );

        // A function parameter works the same way (positional call sites are
        // untouched, references inside `${...}` are renamed).
        let text = "<#function scale(value, factor=2)>${value * factor}</#function>\n${scale(1, 3)}";
        let at = position(text, text.find("factor=").unwrap() + 2);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "k").unwrap();
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#function scale(value, k=2)>${value * k}</#function>\n${scale(1, 3)}"
        );

        // Renaming the macro declaration skips variables shadowed by a loop
        // variable, but still renames `<@box>` call tags.
        let text = "<#macro box>${box}<@box/></#macro>\n<#list xs as box>${box}<@box/></#list>\n${box}";
        let at = position(text, text.find("macro box").unwrap() + 6);
        assert!(p.prepare_rename(&doc(text), at).is_some());
        let edits = p.rename(&doc(text), at, "panel").unwrap();
        assert_eq!(
            apply_edits(text, &edits[0].1),
            "<#macro panel>${panel}<@panel/></#macro>\n<#list xs as box>${box}<@panel/></#list>\n${panel}"
        );
    }

    #[test]
    fn diagnostics_flag_duplicate_params_and_duplicate_named_arguments() {
        let text = "<#macro box(title, title)>x</#macro>\n<@box title=\"a\" title=\"b\"/>";
        let found = problems_in("C:/proj/t.ftl", text);
        let dup_param = found.iter().find(|d| d.code == "duplicate-param").expect("duplicate-param");
        assert_eq!(&text[dup_param.range.clone()], "title");
        assert!(dup_param.message.contains("title"), "{}", dup_param.message);
        let dup_arg = found
            .iter()
            .find(|d| d.code == "duplicate-macro-arg")
            .expect("duplicate-macro-arg");
        assert_eq!(&text[dup_arg.range.clone()], "title");
        assert_eq!(position(text, dup_arg.range.start).line, 1);
        assert!(dup_arg.message.contains("title"), "{}", dup_arg.message);
        // Distinct parameter names and call arguments stay clean.
        let clean = "<#macro box(title, size)>x</#macro>\n<@box title=\"a\" size=\"b\"/>";
        assert!(diags(clean).is_empty(), "{:?}", diags(clean));
    }

    #[test]
    fn css_colors_cover_named_palette_and_hwb() {
        let mut p = FreeMarker;
        let text = "<style>.a { color: rebeccapurple; background: hwb(0 100% 0%); border-color: hwb(0deg 0% 0% / 25%); outline-color: cornflowerblue; }</style>";
        let d = doc(text);
        let colors = p.colors(&d);
        assert_eq!(colors.len(), 4, "{colors:?}");
        let find = |needle: &str| -> &ColorInfo {
            let start = text.find(needle).unwrap();
            let range = EditorRange::new(position(text, start), position(text, start + needle.len()));
            colors
                .iter()
                .find(|c| c.range == range)
                .unwrap_or_else(|| panic!("no color for {needle}: {colors:?}"))
        };
        let purple = find("rebeccapurple");
        assert!(
            (purple.red - 0.4).abs() < 0.01
                && (purple.green - 0.2).abs() < 0.01
                && (purple.blue - 0.6).abs() < 0.01
        );
        let white = find("hwb(0 100% 0%)");
        assert!(
            (white.red - 1.0).abs() < 0.01
                && (white.green - 1.0).abs() < 0.01
                && (white.blue - 1.0).abs() < 0.01
        );
        let red = find("hwb(0deg 0% 0% / 25%)");
        assert!(
            (red.red - 1.0).abs() < 0.01
                && red.green.abs() < 0.01
                && red.blue.abs() < 0.01
                && (red.alpha - 0.25).abs() < 0.01
        );
        let cornflower = find("cornflowerblue");
        assert!((cornflower.red - 100.0 / 255.0).abs() < 0.01);

        // Named colours match whole words, case-insensitively.
        let text = "<style>.b { color: DarkGreen; background: red-ish; }</style>";
        let d = doc(text);
        let colors = p.colors(&d);
        assert_eq!(colors.len(), 1, "{colors:?}");
        assert!((colors[0].green - 100.0 / 255.0).abs() < 0.01);
        assert_eq!(p.color_presentations(&d, colors[0].clone())[0], "#006400");
    }

    // ---- 0.10.0 additions ----------------------------------------------------

    #[test]
    fn document_highlights_respect_scope_and_code_regions() {
        let mut p = FreeMarker;
        let text = "<#list items as item>\n  ${item}\n  <#list item.children as item>${item}</#list>\n  ${item}\n</#list>\n<#-- item -->\n<p>item</p>\n${item}";
        let d = doc(text);
        let mut starts = |at: usize| -> Vec<usize> {
            p.document_highlights(&d, position(text, at))
                .iter()
                .map(|h| offset(text, h.range.start).unwrap())
                .collect()
        };
        let outer_decl = text.find("as item>").unwrap() + 3;
        let inner_expr = text.find("item.children").unwrap();
        let outer_use1 = text.find("${item}").unwrap() + 2;
        let inner_decl = text.find("as item>${item}").unwrap() + 3;
        let inner_use = text.find("${item}</#list>").unwrap() + 2;
        let outer_use2 = text.find("  ${item}\n</#list>").unwrap() + 4;
        let outside_use = text.rfind("${item}").unwrap() + 2;
        // Outer loop variable: declaration, the outer reference in the inner
        // header, and the two unshadowed body uses (not the inner binding).
        assert_eq!(starts(outer_use1), vec![outer_decl, outer_use1, inner_expr, outer_use2]);
        // Inner shadowing variable: only its own declaration and use.
        assert_eq!(starts(inner_use), vec![inner_decl, inner_use]);
        // Comments, plain text and out-of-scope uses are not highlighted.
        assert!(starts(text.find("<#-- item").unwrap() + 6).is_empty());
        assert!(starts(text.find("<p>item").unwrap() + 4).is_empty());
        assert_eq!(starts(outside_use), vec![outside_use]);

        // A macro declaration highlights unshadowed `${name}` references and
        // `<@name>` call tags, but call tags still count inside a shadow.
        let text = "<#macro box>${box}<@box/></#macro>\n<#list xs as box>${box}<@box/></#list>\n${box}";
        let d = doc(text);
        let at = text.find("macro box").unwrap() + 6;
        let starts: Vec<usize> = p
            .document_highlights(&d, position(text, at))
            .iter()
            .map(|h| offset(text, h.range.start).unwrap())
            .collect();
        assert_eq!(
            starts,
            vec![
                at,
                text.find("${box}<@box").unwrap() + 2,
                text.find("<@box/></#macro>").unwrap() + 2,
                text.find("<@box/></#list>").unwrap() + 2,
                text.rfind("${box}").unwrap() + 2,
            ]
        );

        // A macro parameter highlights its declaration, body references and
        // matching named arguments at call sites.
        let text = "<#macro box(title)>${title}</#macro>\n<@box title=\"a\"/>";
        let d = doc(text);
        let at = text.find("title=\"a\"").unwrap() + 1;
        let starts: Vec<usize> = p
            .document_highlights(&d, position(text, at))
            .iter()
            .map(|h| offset(text, h.range.start).unwrap())
            .collect();
        assert_eq!(
            starts,
            vec![
                text.find("title)").unwrap(),
                text.find("${title}").unwrap() + 2,
                text.find("title=\"a\"").unwrap(),
            ]
        );

        // Data-model variables only highlight real code, never comments or text.
        let text = "<#if user>${user.name}</#if>\n<#-- user -->\n<p>user</p>";
        let d = doc(text);
        let at = text.find("user>").unwrap();
        let starts: Vec<usize> = p
            .document_highlights(&d, position(text, at))
            .iter()
            .map(|h| offset(text, h.range.start).unwrap())
            .collect();
        assert_eq!(starts, vec![at, text.find("${user").unwrap() + 2]);
    }

    #[test]
    fn diagnostics_flag_duplicate_loop_variables() {
        let text = "<#list items as item, item>${item}</#list>\n<#items rows as row, row>${row}</#items>";
        let found = problems_in("C:/proj/t.ftl", text);
        let dups: Vec<_> = found.iter().filter(|d| d.code == "duplicate-loop-var").collect();
        assert_eq!(dups.len(), 2, "{found:?}");
        assert_eq!(&text[dups[0].range.clone()], "item");
        assert_eq!(&text[dups[1].range.clone()], "row");
        assert!(dups.iter().all(|d| d.severity == Severity::Warning));
        // Distinct loop variables stay clean.
        assert!(diags("<#list items as item, index>${item}${index}</#list>").is_empty());
        assert!(diags("<#items rows as row, i>${row}${i}</#items>").is_empty());
    }

    #[test]
    fn css_colors_support_lab_lch_oklab_oklch_and_color_function() {
        let mut p = FreeMarker;
        let text = "<style>.a { color: lab(100% 0 0); background: lab(50% 30 0); border-color: lch(50% 30 0deg); outline-color: oklab(1 0 0); fill: oklch(0.5 0.1 0.25turn / 50%); stroke: color(srgb 1 0.5 0 / 25%); }</style>";
        let d = doc(text);
        let colors = p.colors(&d);
        assert_eq!(colors.len(), 6, "{colors:?}");
        let find = |needle: &str| -> &ColorInfo {
            let start = text.find(needle).unwrap();
            let range = EditorRange::new(position(text, start), position(text, start + needle.len()));
            colors
                .iter()
                .find(|c| c.range == range)
                .unwrap_or_else(|| panic!("no color for {needle}: {colors:?}"))
        };
        let close = |a: f32, b: f32| (a - b).abs() < 0.02;

        let white = find("lab(100% 0 0)");
        assert!(close(white.red, 1.0) && close(white.green, 1.0) && close(white.blue, 1.0), "{white:?}");
        let lab = find("lab(50% 30 0)");
        let lch = find("lch(50% 30 0deg)");
        assert!(
            close(lab.red, lch.red) && close(lab.green, lch.green) && close(lab.blue, lch.blue),
            "{lab:?} vs {lch:?}"
        );
        assert!(lab.red > lab.green && lab.red > lab.blue, "{lab:?}");
        let gray = p.colors(&doc("<style>.g { color: lab(50% 0 0); }</style>"));
        assert_eq!(gray.len(), 1);
        assert!(close(gray[0].red, 0.466) && close(gray[0].green, 0.466) && close(gray[0].blue, 0.466), "{:?}", gray[0]);

        let okwhite = find("oklab(1 0 0)");
        assert!(close(okwhite.red, 1.0) && close(okwhite.green, 1.0) && close(okwhite.blue, 1.0), "{okwhite:?}");
        let oklch = find("oklch(0.5 0.1 0.25turn / 50%)");
        assert!(close(oklch.alpha, 0.5), "{oklch:?}");
        let eq = p.colors(&doc("<style>.b { color: oklab(0.5 0 0.1 / 50%); }</style>"));
        assert_eq!(eq.len(), 1);
        assert!(
            close(oklch.red, eq[0].red) && close(oklch.green, eq[0].green) && close(oklch.blue, eq[0].blue),
            "{oklch:?} vs {:?}",
            eq[0]
        );

        let srgb = find("color(srgb 1 0.5 0 / 25%)");
        assert!(close(srgb.red, 1.0) && close(srgb.green, 0.5) && close(srgb.blue, 0.0) && close(srgb.alpha, 0.25), "{srgb:?}");
        // Malformed color functions are ignored.
        assert!(p.colors(&doc("<style>.x { color: lab(50%); }</style>")).is_empty());
    }

    #[test]
    fn implementation_and_type_definition_resolve_macros_and_namespaces() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("C:/proj"));
        let lib = "<#macro box(w)>hi</#macro>\n<#function fmt(v)><#return v></#function>";
        mock.add_file("C:/proj/lib/util.ftl", lib);
        let mut p = FreeMarker;

        // Local macro/function: Implementation behaves like Go to Declaration.
        let local = "<#macro panel(x)>${x}</#macro>\n<@panel 1/>";
        let at = position(local, local.find("<@panel").unwrap() + 2);
        let locs = p.implementation(&doc(local), at);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/t.ftl");
        assert_eq!(offset(local, locs[0].range.start), Some(local.find("<#macro panel").unwrap()));
        // Imported member calls resolve into the imported template too.
        let text = "<#import \"lib/util.ftl\" as u>\n<@u.box/>\n${u.fmt(1)}";
        let at = position(text, text.find("u.box").unwrap() + 2);
        let locs = p.implementation(&doc(text), at);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/lib/util.ftl");
        assert_eq!(offset(lib, locs[0].range.start), Some(lib.find("<#macro box").unwrap()));

        // Type Definition: an import alias or its prefix jumps to the imported
        // template file; `alias.member` jumps to the member declaration.
        let at = position(text, text.find("as u>").unwrap() + 3);
        let locs = p.type_definition(&doc(text), at);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/lib/util.ftl");
        assert_eq!((locs[0].range.start.line, locs[0].range.start.character), (0, 0));
        let at = position(text, text.find("u.box").unwrap());
        let locs = p.type_definition(&doc(text), at);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/lib/util.ftl");
        assert_eq!((locs[0].range.start.line, locs[0].range.start.character), (0, 0));
        let at = position(text, text.find("u.fmt").unwrap() + 2);
        let locs = p.type_definition(&doc(text), at);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/lib/util.ftl");
        assert_eq!(offset(lib, locs[0].range.start), Some(lib.find("<#function fmt").unwrap()));
        // Non-namespace symbols fall back to their declaration.
        let locs = p.type_definition(&doc(local), position(local, local.find("<@panel").unwrap() + 2));
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].path, "C:/proj/t.ftl");
        assert_eq!(offset(local, locs[0].range.start), Some(local.find("<#macro panel").unwrap()));
    }

    // ---- 0.11.0 additions ----------------------------------------------------

    fn project_doc(path: &str, text: &str) -> Document {
        Document { path: path.into(), language: "freemarker".into(), version: 0, text: text.into() }
    }

    #[test]
    fn hover_actions_open_imported_and_included_templates() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("/project"));
        mock.add_file("/project/lib/util.ftl", "<#macro box>hi</#macro>");
        let mut p = FreeMarker;
        let text = "<#import \"lib/util.ftl\" as u>\n<#include\n  \"lib/util.ftl\">\n<#include \"missing.ftl\">\n<@u.box/>";
        let d = project_doc("/project/t.ftl", text);
        let actions = p.hover_actions(&d);
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert_eq!(actions[0].line, 0);
        assert_eq!((actions[0].start_line, actions[0].end_line), (0, 0));
        assert_eq!(actions[0].label, "Open template");
        assert_eq!(actions[0].command, "open-template");
        assert_eq!(actions[0].argument.as_deref(), Some("/project/lib/util.ftl"));
        assert_eq!(actions[0].icon.as_deref(), Some("navigate"));
        assert!(actions[0].tooltip.as_deref().unwrap().contains("lib/util.ftl"));
        // A multi-line include tag reveals the action on every line it spans.
        assert_eq!(actions[1].line, 1);
        assert_eq!((actions[1].start_line, actions[1].end_line), (1, 2));
        assert_eq!(actions[1].argument.as_deref(), Some("/project/lib/util.ftl"));
        // Non-FreeMarker documents get none.
        let other =
            Document { path: "/project/a.txt".into(), language: "text".into(), version: 0, text: text.into() };
        assert!(p.hover_actions(&other).is_empty());
    }

    #[test]
    fn gutter_actions_jump_from_macro_calls_to_declarations() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read"]);
        mock.set_project_root(Some("/project"));
        let lib = "<#macro box>hi</#macro>";
        mock.add_file("/project/lib/util.ftl", lib);
        let mut p = FreeMarker;
        let text = "<#macro panel(p)><#nested></#macro>\n<@panel 1/>\n<#import \"lib/util.ftl\" as u>\n  <@u.box/> <@u.box/>\n<@missing/>\n<#macro ghost></#macro>\n<@ghost/>";
        let d = project_doc("/project/t.ftl", text);
        let actions = p.gutter_actions(&d);
        assert_eq!(actions.len(), 3, "{actions:?}");
        let target = |a: &GutterAction| -> (String, u32, u32) {
            let v: serde_json::Value = serde_json::from_str(a.argument.as_deref().unwrap()).unwrap();
            (
                v["path"].as_str().unwrap().to_string(),
                v["line"].as_u64().unwrap() as u32,
                v["character"].as_u64().unwrap() as u32,
            )
        };
        // Local macro calls target the `<#macro>` header in this template.
        assert_eq!(actions[0].line, 1);
        assert_eq!(actions[0].command, "go-to-declaration");
        assert_eq!(actions[0].icon.as_deref(), Some("navigate"));
        assert_eq!(actions[0].tooltip, "Go to macro `panel`");
        assert_eq!(target(&actions[0]), ("/project/t.ftl".into(), 0, 0));
        // Two calls on one line produce one action.
        assert_eq!(actions[1].line, 3);
        assert!(actions[1].tooltip.contains("u.box"));
        assert_eq!(target(&actions[1]), ("/project/lib/util.ftl".into(), 0, 0));
        // Later local declaration; undefined macros get no action.
        assert_eq!(actions[2].line, 6);
        assert_eq!(actions[2].tooltip, "Go to macro `ghost`");
        assert_eq!(target(&actions[2]), ("/project/t.ftl".into(), 5, 0));
        let other = Document { path: "/project/a.txt".into(), language: "text".into(), version: 0, text: text.into() };
        assert!(p.gutter_actions(&other).is_empty());
    }

    #[test]
    fn action_commands_navigate_in_current_and_imported_files() {
        let mock = openidea_plugin::mock::MockHost::install().with_capabilities(&["project.read", "editor.read"]);
        mock.set_project_root(Some("/project"));
        let lib = "<#macro box>hi</#macro>";
        mock.add_file("/project/lib/util.ftl", lib);
        let text = "<#macro panel(p)><#nested></#macro>\n<@panel 1/>\n<#import \"lib/util.ftl\" as u>\n<@u.box/>";
        let d = project_doc("/project/t.ftl", text);
        mock.open_editor("/project/t.ftl", "freemarker", text, &[]);
        let mut p = FreeMarker;
        // Local target: reveal and select in the focused editor.
        let decl_pos = position(text, text.find("<#macro panel").unwrap());
        let arg = serde_json::json!({ "path": "/project/t.ftl", "line": decl_pos.line, "character": decl_pos.character })
            .to_string();
        p.run_command("go-to-declaration", &mock.invocation(), Some(&arg)).unwrap();
        assert_eq!(mock.revealed_ranges(), vec![EditorRange::new(decl_pos, decl_pos)]);
        let sel = mock.invocation().editor().unwrap().selections().unwrap();
        assert_eq!(sel, vec![EditorRange::new(decl_pos, decl_pos)]);
        // Imported target: open the imported template at the macro header.
        let lib_pos = position(lib, 0);
        let arg = serde_json::json!({ "path": "/project/lib/util.ftl", "line": lib_pos.line, "character": lib_pos.character })
            .to_string();
        p.run_command("go-to-declaration", &mock.invocation(), Some(&arg)).unwrap();
        assert_eq!(mock.invocation().editor().unwrap().path(), "/project/lib/util.ftl");
        let sel = mock.invocation().editor().unwrap().selections().unwrap();
        assert_eq!(sel, vec![EditorRange::new(lib_pos, lib_pos)]);
        // The hover action's argument opens the referenced template.
        mock.open_editor("/project/t.ftl", "freemarker", text, &[]);
        let actions = p.hover_actions(&d);
        let template_action = actions.iter().find(|a| a.command == "open-template").unwrap();
        p.run_command("open-template", &mock.invocation(), template_action.argument.as_deref()).unwrap();
        assert_eq!(mock.invocation().editor().unwrap().path(), "/project/lib/util.ftl");
        // Bad or unknown commands are reported as errors.
        assert!(p.run_command("open-template", &mock.invocation(), None).is_err());
        assert!(p.run_command("go-to-declaration", &mock.invocation(), Some("not json")).is_err());
        assert!(p.run_command("nope", &mock.invocation(), None).is_err());
    }
}

#[cfg(test)]
mod tests12;
