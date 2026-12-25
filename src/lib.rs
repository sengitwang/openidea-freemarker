//! FreeMarker template support for OpenIDEA (0.5.0, plugin API 1.26).
//!
//! File detection, block comments and indentation come from
//! `languages/freemarker.toml`. The implementation is split into focused
//! modules (`model`, `cache`, `syntax`, `plugin`, `diagnostics`, `providers`,
//! `features`, `formatter`, `crossfile`, `navigation`). It exports a
//! hand-written lexer as `syntax-provider`, completion / inline suggestions /
//! code actions / line markers / definitions via `providers`, hover and
//! rendered documentation, diagnostics, language features (formatting, code
//! lenses, document links, highlights, injections), rename, file actions,
//! inlay hints and semantic tokens. No language server is needed. Offsets are
//! UTF-8 byte offsets, as required by the plugin API.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use openidea_plugin::diagnostics::DiagnosticsProvider;
use openidea_plugin::hover::{Hover, HoverProvider};
use openidea_plugin::inlay_hints::{InlayHint, InlayHints, InlayKind};
use openidea_plugin::language_features::{CodeLens, DocumentLink, FormatOptions, Highlight as DocHighlight, Injection, Injections, LanguageFeatures, Parameter, ParameterLabel, Signature, SignatureHelp};
use openidea_plugin::providers::{CodeAction, CompletionItem, CompletionKind, CompletionList, Document, InlineSuggestion, LineMarker, Providers};
use openidea_plugin::rendered_doc::{RenderedDoc, RenderedDocProvider};
use openidea_plugin::semantic_tokens::{SemanticToken, SemanticTokens, TokenKind};
use openidea_plugin::syntax::{Fold, FoldKind, Highlight, Symbol, SymbolKind, SyntaxProvider, Token};
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Appearance, Context, DecorationColors, DecorationFont, DecorationFontFamily, DecorationFontWeight, Diagnostic, Error, Event, EventKind, FontInlineLabel, Invocation, Location, Plugin, Position, Project, Range as EditorRange, Severity, TextEdit};

/// Ceiling for a single document's syntax/cross-file processing. Raised in 0.5.0
/// so real-world report/email templates (often 300 KiB - 1 MiB) no longer lose
/// highlighting, navigation and formatting silently.
const MAX_SYNTAX_BYTES: usize = 2 << 20;
/// Cap for interactive providers (completion, definition, hover, highlights).
const MAX_INTERACTIVE_BYTES: usize = 1 << 20;
const MAX_SYNTAX_TOKENS: usize = 131_072;

/// FreeMarker directives (keywords after `<#` / `</#`), FreeMarker 2.3.32.
const DIRECTIVES: &[&str] = &[
    "if", "else", "elseif", "list", "macro", "function", "assign", "global", "local", "include",
    "import", "namespace", "nested", "return", "break", "continue", "compress", "attempt",
    "recover", "switch", "case", "default", "setting", "outputFormat", "ftl", "stop", "flush",
    "escape", "noparse", "visit", "recurse", "fallback", "t", "lt", "rt", "nt", "items", "sep",
    "autoesc", "noautoesc", "endif", "endlist", "endmacro", "endfunction", "endcompress",
    "endattempt", "endswitch", "endescape", "endnoparse", "endautoesc", "enditems",
];

/// Built-ins used after `?` (core + 2.3.29 - 2.3.32 additions).
const BUILTINS: &[&str] = &[
    "size", "length", "upper_case", "lower_case", "capitalize", "trim", "default", "exists",
    "has_content", "is_string", "is_number", "is_date", "is_boolean", "is_sequence",
    "is_hash", "is_method", "is_macro", "is_node", "is_null", "is_temporal", "date", "datetime",
    "time", "string", "number", "boolean", "c", "tc", "html", "xml", "url", "json_string",
    "keys", "values", "first", "last", "join", "sort", "sort_by", "group_by", "unique",
    "take", "drop", "sum", "then", "switch", "reverse", "seq_contains", "seq_index_of",
    "chunk", "round", "floor", "ceil", "abs", "int", "long", "double", "index_of",
    "substring", "split", "replace", "matches", "starts_with", "ends_with", "contains",
    "word_wrap", "keep_after", "keep_before", "keep_after_last", "keep_before_last",
    "iso_utc", "iso_utc_noloc", "iso_local", "utc", "node_name", "node_type", "children",
    "parent", "ancestors", "next_sibling", "previous_sibling", "root", "markup", "no_esc",
    "auto_esc", "api", "has_api", "eval", "interpret", "new",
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
];

#[derive(Default)]
pub struct FreeMarker;

#[macro_use]
mod cache;
#[allow(unused_imports)]
use cache::*;
mod model;
mod syntax;
mod plugin;
mod diagnostics;
mod providers;
mod features;
mod formatter;
mod crossfile;
mod navigation;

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

openidea_plugin::register_plugin!(FreeMarker, providers, completion_list, inline_completions, syntax, hover, rendered_doc, diagnostics, language_features, injections, inlay_hints, semantic_tokens, rename, file_actions);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::file_actions::{FileOperation, FileActions};
    use openidea_plugin::RenameProvider;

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
        let at = position(text, text.find("util.").unwrap() + 2);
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
        assert_eq!(labels, vec!["box", "fmt"], "{items:?}");
        assert_eq!(items[0].detail.as_deref(), Some("<@box(w,h)>"));
        assert_eq!(items[1].detail.as_deref(), Some("<@fmt(v)>"));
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
}
