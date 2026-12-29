//! 0.12.0 regression tests: settings/i18n, extended diagnostics, expression
//! analysis, CSS custom properties, decorations, refactors, workspace tools,
//! commands, MCP and metadata. These tests exercise the pure helpers directly
//! and the host-facing providers through the SDK mock host.

use super::*;
use crate::diagnostics::Fix;
use openidea_plugin::commit::{CommitChecks, CommitProblem};
use openidea_plugin::indexing::{Document as IndexDocument, DocumentIndexer};
use openidea_plugin::mock::MockHost;
use openidea_plugin::project_view::{NativeNode, NodeKind, ProjectionKind, ProjectViewProvider};
use openidea_plugin::search::{SearchProvider, SearchTarget};
use openidea_plugin::syntax_decorations::{
    SyntaxDecorationRequest, SyntaxDecorations, SyntaxDocument, SyntaxNode,
};
use openidea_plugin::views::{Body, ViewEvent, Views};
use openidea_plugin::{CommitChange, CommitDraft, McpProvider};

// ---- Shared helpers ---------------------------------------------------------------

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

fn doc_at(path: &str, text: &str) -> Document {
    Document { path: path.into(), language: "freemarker".into(), version: 0, text: text.into() }
}

fn mock_project(caps: &[&str]) -> MockHost {
    let m = MockHost::install().with_capabilities(caps);
    m.set_project_root(Some("C:/proj"));
    m
}

fn mock_read(path: &str) -> String {
    openidea_plugin::host::project_of(path).expect("mock project").read_file(path).expect("mock file")
}

fn cfg_with(f: impl FnOnce(&mut Config)) -> Config {
    let mut c = Config::default();
    f(&mut c);
    c
}

fn msgs(probs: &[Problem]) -> Vec<&str> {
    probs.iter().map(|p| p.message.as_str()).collect()
}

fn any_msg(probs: &[Problem], needle: &str) -> bool {
    probs.iter().any(|p| p.message.contains(needle))
}

// ---- Settings, project config, localization --------------------------------------

#[test]
fn config_versions_defaults_and_helpers() {
    assert_eq!(FtlVersion::parse("2.3.32"), Some(FtlVersion(2, 3, 32)));
    assert_eq!(FtlVersion::parse(" 2.3 "), Some(FtlVersion(2, 3, 0)));
    assert_eq!(FtlVersion::parse("3"), Some(FtlVersion(3, 0, 0)));
    assert_eq!(FtlVersion::parse("2.3.32.1"), Some(FtlVersion(2, 3, 32)));
    assert_eq!(FtlVersion::parse("2.x.1"), None);
    assert_eq!(FtlVersion::parse(""), None);
    assert_eq!(FtlVersion(2, 3, 32).label(), "2.3.32");
    assert_eq!(FtlVersion::default(), FtlVersion(2, 3, 32));

    let c = Config::default();
    assert_eq!(c.lang, Lang::Zh);
    assert_eq!(c.print_width, 80);
    assert_eq!(c.indent_size, 0);
    assert_eq!(c.use_tabs, None);
    assert_eq!(c.blank_lines_after_macro, 0);
    assert!(c.read_project_config && c.ignore_aware && c.rainbow && c.css_vars && c.commit_warn_only);
    assert!(!c.version_checks && !c.expression_checks && !c.directive_arg_checks);
    assert!(!c.function_arg_checks && !c.type_warnings && !c.xss_checks && !c.spell_check);
    assert_eq!(c.target_version, FtlVersion(2, 3, 32));
    assert_eq!(c.source, "defaults");
    assert_eq!(c.effective_indent(), None);
    assert_eq!(cfg_with(|c| c.indent_size = 4).effective_indent(), Some(4));
    assert_eq!(Config::default().t("中", "en"), "中");
    assert_eq!(cfg_with(|c| c.lang = Lang::En).t("中", "en"), "en");
    assert_eq!(Lang::En.pick_owned("zh".into(), "en".into()), "en");
    assert_eq!(SUPER_SETTING_KEYS.len(), SETTING_KEYS.len());
}

// Mirror of manifest coverage; 17 keys are wired in `settings/*.json`.
const SUPER_SETTING_KEYS: &[&str] = &[
    "printWidth", "indentSize", "blankLinesAfterMacro", "language", "targetVersion",
    "versionChecks", "expressionChecks", "directiveArgChecks", "functionArgChecks", "typeWarnings",
    "xssChecks", "spellCheck", "rainbowBrackets", "cssVariables", "commitWarnOnly",
    "readProjectConfig", "ignoreAware",
];

#[test]
fn config_loads_host_settings_and_clamps_ranges() {
    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("C:/proj"));
    mock.set_setting("printWidth", "250");
    mock.set_setting("indentSize", "-3");
    mock.set_setting("blankLinesAfterMacro", "9");
    mock.set_setting("language", "\"en\"");
    mock.set_setting("targetVersion", "\"2.3.24\"");
    mock.set_setting("versionChecks", "true");
    mock.set_setting("expressionChecks", "true");
    mock.set_setting("directiveArgChecks", "true");
    mock.set_setting("functionArgChecks", "true");
    mock.set_setting("typeWarnings", "true");
    mock.set_setting("xssChecks", "true");
    mock.set_setting("spellCheck", "true");
    mock.set_setting("rainbowBrackets", "false");
    mock.set_setting("cssVariables", "false");
    mock.set_setting("commitWarnOnly", "false");
    mock.set_setting("readProjectConfig", "false");
    mock.set_setting("ignoreAware", "false");
    let c = Config::load();
    assert_eq!(c.lang, Lang::En);
    assert_eq!(c.print_width, 200);
    assert_eq!(c.indent_size, 0);
    assert_eq!(c.blank_lines_after_macro, 3);
    assert_eq!(c.target_version, FtlVersion(2, 3, 24));
    assert!(c.version_checks && c.expression_checks && c.directive_arg_checks);
    assert!(c.function_arg_checks && c.type_warnings && c.xss_checks && c.spell_check);
    assert!(!c.rainbow && !c.css_vars && !c.commit_warn_only && !c.read_project_config && !c.ignore_aware);
    assert_eq!(c.source, "settings");

    // Invalid/out-of-range values are ignored or clamped.
    mock.set_setting("printWidth", "10");
    mock.set_setting("indentSize", "20");
    mock.set_setting("blankLinesAfterMacro", "-4");
    mock.set_setting("targetVersion", "\"not-a-version\"");
    mock.set_setting("language", "\"zh-cn\"");
    let c = Config::load();
    assert_eq!(c.print_width, 40);
    assert_eq!(c.indent_size, 8);
    assert_eq!(c.blank_lines_after_macro, 0);
    assert_eq!(c.target_version, FtlVersion(2, 3, 32));
    assert_eq!(c.lang, Lang::Zh);
}

#[test]
fn config_project_files_and_formatter_precedence() {
    // Pure .editorconfig parsing with section matching and clamps.
    let ec = "root = true\n[*.ftlh]\nindent_size = 9\nmax_line_length = 1000\n[*.ftl]\nindent_size = 3\nindent_style = tab\nmax_line_length = 999\n";
    let mut c = Config::default();
    apply_editorconfig(&mut c, ec, "", "templates/page.ftl");
    assert_eq!(c.indent_size, 3);
    assert_eq!(c.use_tabs, Some(true));
    assert_eq!(c.print_width, 200);
    assert_eq!(c.source, "editorconfig");
    let mut c = Config::default();
    apply_editorconfig(&mut c, ec, "", "templates/page.ftlh");
    assert_eq!(c.indent_size, 0, "out-of-range indent_size is ignored");
    assert_eq!(c.print_width, 200);
    // tab_width fallback only when no indent_size was seen.
    let mut c = Config::default();
    apply_editorconfig(&mut c, "[*.ftl]\ntab_width = 6\n", "", "a.ftl");
    assert_eq!(c.indent_size, 6);
    // `.prettierrc` overrides `.editorconfig`.
    let mut c = Config::default();
    apply_prettierrc(&mut c, "{\"printWidth\": 120, \"tabWidth\": 2, \"useTabs\": false, \"blankLinesAfterMacro\": 2}");
    assert_eq!(c.print_width, 120);
    assert_eq!(c.indent_size, 2);
    assert_eq!(c.use_tabs, Some(false));
    assert_eq!(c.blank_lines_after_macro, 2);
    // plugin-prefixed aliases and invalid JSON.
    apply_prettierrc(&mut c, "{\"freemarkerPrintWidth\": 55, \"freemarkerIndentSize\": 7, \"freemarkerBlankLinesAfterMacro\": 1}");
    assert_eq!(c.print_width, 55);
    assert_eq!(c.indent_size, 7);
    assert_eq!(c.blank_lines_after_macro, 1);
    apply_prettierrc(&mut c, "{not json");
    assert_eq!(c.print_width, 55);
    // merge_formatter_config: defaults < editorconfig < prettierrc < settings.
    let base = cfg_with(|c| c.print_width = 70);
    let merged = merge_formatter_config(
        base,
        Some("[*.ftl]\nindent_size = 4\nmax_line_length = 90\n"),
        Some("{\"printWidth\": 100, \"tabWidth\": 2}"),
        Some(60),
    );
    assert_eq!(merged.print_width, 60);
    assert_eq!(merged.indent_size, 2);
    assert_eq!(merged.source, "settings");
    let merged = merge_formatter_config(
        Config::default(),
        Some("[*.ftl]\nindent_size = 4\nmax_line_length = 90\n"),
        Some("{\"printWidth\": 100}"),
        None,
    );
    assert_eq!(merged.print_width, 100);
    assert_eq!(merged.indent_size, 4);
    assert_eq!(merged.source, "prettierrc");

    // Host project files are read relative to the document path.
    let mock = mock_project(&["project.read"]);
    mock.add_file("C:/proj/.editorconfig", "[*.ftl]\nindent_size = 4\nmax_line_length = 90\n");
    mock.add_file("C:/proj/.prettierrc", "{\"printWidth\": 110, \"tabWidth\": 2}");
    let loaded = Config::load_for("C:/proj/templates/page.ftl");
    assert_eq!(loaded.print_width, 110);
    assert_eq!(loaded.indent_size, 2);
    assert_eq!(loaded.source, "prettierrc");
    // readProjectConfig=false suppresses project files.
    mock.set_setting("readProjectConfig", "false");
    let loaded = Config::load_for("C:/proj/templates/page.ftl");
    assert_eq!(loaded.print_width, 80);
    assert_eq!(loaded.indent_size, 0);
}

#[test]
fn diagnostic_localization_keeps_detail_suffix() {
    assert_eq!(
        localize_diagnostic(Lang::Zh, "unknown-directive", "未知的 FreeMarker 指令：`iff`"),
        "未知的 FreeMarker 指令：`iff`"
    );
    assert_eq!(
        localize_diagnostic(Lang::En, "unknown-directive", "未知的 FreeMarker 指令: foo"),
        "Unknown FreeMarker directive: foo"
    );
    assert_eq!(localize_diagnostic(Lang::En, "missing-template", "模板不存在"), "Template not found");
    assert_eq!(localize_diagnostic(Lang::En, "mystery", "原样消息: x"), "原样消息: x");
}

// ---- Expression lexer, syntax checks, interpolations, lambdas ---------------------

#[test]
fn expression_lexer_handles_raw_strings_numbers_builtins_and_ranges() {
    let text = r#"r"abc" 1.5e-3 0..5 x?upper_case 'q'"#;
    let toks = lex_expr_tokens(text, 0, text.len());
    let texts: Vec<&str> = toks.iter().map(|t| t.text(text)).collect();
    assert_eq!(texts, vec![r#"r"abc""#, "1.5e-3", "0", "..", "5", "x", "?upper_case", "'q'"]);
    assert_eq!(toks[0].kind, ETokKind::Str);
    assert_eq!(toks[1].kind, ETokKind::Number);
    assert_eq!(toks[3].kind, ETokKind::Punct);
    assert_eq!(toks[6].kind, ETokKind::Ident);
}

fn syntax_probs(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    check_expression_syntax(text, 0..text.len(), &mut out);
    out
}

#[test]
fn expression_syntax_brackets_operators_operands_and_literals() {
    let p = syntax_probs("(a");
    assert!(any_msg(&p, "括号 `(` 未闭合"), "{:?}", msgs(&p));
    assert!(matches!(p[0].fix, Some(Fix::InsertText { .. })));
    let p = syntax_probs("a)");
    assert!(any_msg(&p, "多余的右括号 `)`"));
    assert!(matches!(p[0].fix, Some(Fix::Remove { .. })));
    let p = syntax_probs("[a)");
    assert!(any_msg(&p, "括号不匹配"), "{:?}", msgs(&p));

    for (op, fix) in [("&&", Some("and")), ("||", Some("or")), ("??", Some("!")), ("===", Some("==")), ("!==", Some("!="))] {
        let text = format!("a {op} b");
        let p = syntax_probs(&text);
        assert!(any_msg(&p, "不支持运算符"), "{op}: {:?}", msgs(&p));
        assert!(matches!(&p[0].fix, Some(Fix::Replace { text, .. }) if Some(text.as_str()) == fix), "{op}: {:?}", p[0].fix);
    }
    for op in ["<>", "**"] {
        let p = syntax_probs(&format!("a {op} b"));
        assert!(any_msg(&p, "不支持运算符"), "{op}");
        assert!(p[0].fix.is_none(), "{op}");
    }
    let p = syntax_probs("a +");
    assert!(any_msg(&p, "右侧缺少操作数"), "{:?}", msgs(&p));
    let p = syntax_probs("a and");
    assert!(any_msg(&p, "右侧缺少操作数"));
    let p = syntax_probs("and a");
    assert!(any_msg(&p, "左侧缺少操作数"));
    let p = syntax_probs("!");
    assert!(any_msg(&p, "一元运算符 `!` 右侧缺少操作数"), "{:?}", msgs(&p));
    let p = syntax_probs(".a");
    assert!(any_msg(&p, "`.` 前缺少对象"), "{:?}", msgs(&p));
    let p = syntax_probs("a.");
    assert!(any_msg(&p, "`.` 后缺少属性名"), "{:?}", msgs(&p));
    let p = syntax_probs("?");
    assert!(any_msg(&p, "`?` 后缺少内建函数名"), "{:?}", msgs(&p));
    let p = syntax_probs("\"abc");
    assert!(any_msg(&p, "字符串字面量未闭合"));
    assert!(matches!(p[0].fix, Some(Fix::InsertText { .. })));
    let p = syntax_probs(r#""a\qb""#);
    assert!(any_msg(&p, "非法的字符串转义序列 `\\q`"), "{:?}", msgs(&p));
    assert!(matches!(p[0].fix, Some(Fix::Remove { .. })));
    let p = syntax_probs(r#"r"a\qb""#);
    assert!(p.is_empty(), "raw strings skip escape validation: {:?}", msgs(&p));
    let p = syntax_probs("a @ b");
    assert!(any_msg(&p, "非法字符 `@`"));
}

#[test]
fn string_interpolations_nested_raw_and_lookup_helpers() {
    let text = r#""a ${x + 1} b #{n} c""#;
    let interps = string_interpolations(text);
    assert_eq!(interps.len(), 2, "{interps:?}");
    assert_eq!(&text[interps[0].body.clone()], "x + 1");
    assert!(!interps[0].legacy && !interps[0].raw);
    assert_eq!(&text[interps[1].body.clone()], "n");
    assert!(interps[1].legacy);
    assert_eq!(&text[interps[0].string.clone()], text);
    // Nested interpolation inside a string passed to a call.
    let nested = r#""${outer + fn("${inner}")}""#;
    let ni = string_interpolations(nested);
    assert_eq!(ni.len(), 1);
    assert!(nested[ni[0].body.clone()].contains("fn(\"${inner}\")"));
    // Escaped quote does not terminate the string early; raw strings do not interpolate.
    let esc = r#""a \" ${x}""#;
    assert_eq!(string_interpolations(esc).len(), 1);
    let raw = r#"r"a ${x} b""#;
    assert!(string_interpolations(raw).is_empty());
    let mixed = r#"r"a ${x}" "${y}""#;
    let mi = string_interpolations(mixed);
    assert_eq!(mi.len(), 1);
    assert_eq!(&mixed[mi[0].body.clone()], "y");
    assert_eq!(raw_string_ranges(mixed), vec![0..9]);
    assert!(string_range_at(mixed, 2).unwrap().1);
    assert!(!string_range_at(mixed, 13).unwrap().1);

    // Lookup helpers work on interpolation bodies, including inside strings.
    assert!(string_interp_at(mixed, mi[0].body.start).is_some());
    assert!(interpolation_at(text, interps[0].body.start).is_some());
    assert!(in_string_interpolation(text, interps[0].body.start));
    assert!(!in_string_interpolation(text, 0));
    let all = all_interpolations(text);
    assert!(all.iter().any(|i| i.body == interps[0].body));
    assert!(interpolation_regions(text).contains(&interps[0].body));
}

#[test]
fn lambda_params_scopes_shadowing_and_literal_skips() {
    let text = r#"${xs?map(x -> x.name)} ${ys?map((a, b) -> a + b)}"#;
    let ps = lambda_params(text);
    assert_eq!(ps.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["x", "a", "b"]);
    assert!(text[ps[0].scope.clone()].contains("x.name"));
    assert!(lambda_param_at(text, text.find("x.name").unwrap() + 2).is_some());
    assert!(lambda_param_at(text, text.find("-> x").unwrap() + 3).is_some());
    // At the declaration itself, decl lookup finds the parameter.
    let decl_at = text.find("x ->").unwrap();
    assert_eq!(lambda_param_decl_at(text, decl_at + 1).unwrap().name, "x");
    assert!(lambda_param_at(text, decl_at + 1).is_none());

    // Nested lambdas: the inner parameter shadows while in scope.
    let nested = r#"${xs?map(x -> x?filter(x -> x > 0))}"#;
    let np = lambda_params(nested);
    assert_eq!(np.len(), 2);
    assert_eq!(np[0].name, "x");
    assert_eq!(np[1].name, "x");
    let first_ref = nested.find("x?filter").unwrap();
    let inner_ref = nested.rfind("x > 0").unwrap();
    assert_eq!(lambda_param_at(nested, first_ref).unwrap().scope.start, np[0].scope.start);
    assert_eq!(lambda_param_at(nested, inner_ref).unwrap().scope.start, np[1].scope.start);

    // Arrows in comments/strings and attribute access are not parameters.
    let ignored = r#"<#-- y -> y --> ${"z -> z"} ${obj.x -> obj.x}"#;
    assert!(lambda_params(ignored).is_empty(), "{:?}", lambda_params(ignored));

    let cfg = cfg_with(|c| c.expression_checks = true);
    let p = extended_problems(None, "a?map((x, x) -> x)", &cfg);
    assert!(any_msg(&p, "lambda 参数 `x` 重复声明"), "{:?}", msgs(&p));
}

// ---- Types, built-in arguments, version compatibility ------------------------------

fn probs_of(text: &str, f: impl FnOnce(&str, &mut Vec<Problem>)) -> Vec<Problem> {
    let mut out = Vec::new();
    f(text, &mut out);
    out
}

#[test]
fn types_inference_labels_and_receiver_helpers() {
    let env = infer_types(
        "<#assign s = \"hi\"><#assign n = 1><#assign b = s?size><#assign seq = [1, 2]><#assign h = {\"a\": 1}><#list seq as item>${item}</#list><#macro m(x=2, y=\"a\")></#macro>",
    );
    assert_eq!(env.vars.get("s"), Some(&ExprType::String));
    assert_eq!(env.vars.get("n"), Some(&ExprType::Number));
    assert_eq!(env.vars.get("b"), Some(&ExprType::Number));
    assert_eq!(env.vars.get("seq"), Some(&ExprType::Sequence));
    assert_eq!(env.vars.get("h"), Some(&ExprType::Hash));
    // A loop over a named sequence has unknown element type unless the
    // element type can be inferred from a literal sequence.
    assert!(!env.vars.contains_key("item"));
    let literal = infer_types("<#list [1, 2] as item></#list>");
    assert_eq!(literal.vars.get("item"), Some(&ExprType::Number));
    assert_eq!(env.vars.get("x"), Some(&ExprType::Number));
    assert_eq!(env.vars.get("y"), Some(&ExprType::String));
    // Mixed literal lists do not guess an element type.
    let mixed = infer_types("<#list [1, \"a\"] as it></#list>");
    assert!(!mixed.vars.contains_key("it"));

    let empty = TypeEnv::default();
    assert_eq!(infer_expr_type("", &empty), ExprType::Unknown);
    assert_eq!(infer_expr_type("( \"x\" )", &empty), ExprType::String);
    assert_eq!(infer_expr_type("r\"raw\"", &empty), ExprType::String);
    assert_eq!(infer_expr_type("-1.5", &empty), ExprType::Number);
    assert_eq!(infer_expr_type("true", &empty), ExprType::Boolean);
    assert_eq!(infer_expr_type("[1, 2]", &empty), ExprType::Sequence);
    assert_eq!(infer_expr_type("{a: 1}", &empty), ExprType::Hash);
    assert_eq!(infer_expr_type("s?upper_case", &env), ExprType::String);
    assert_eq!(infer_expr_type("s?size", &env), ExprType::Number);
    assert_eq!(infer_expr_type("s?default(1)", &env), ExprType::Number);
    assert_eq!(infer_expr_type("n?filter(x -> true)", &empty), ExprType::Sequence);
    assert_eq!(infer_expr_type("node?parent", &empty), ExprType::Node);
    assert_eq!(infer_expr_type("unknown_var", &env), ExprType::Unknown);
    assert_eq!(infer_expr_type("s?no_such", &env), ExprType::Unknown);

    for (t, zh, en) in [
        (ExprType::String, "字符串", "string"),
        (ExprType::Number, "数字", "number"),
        (ExprType::Boolean, "布尔", "boolean"),
        (ExprType::Sequence, "序列", "sequence"),
        (ExprType::Hash, "哈希", "hash"),
        (ExprType::Date, "日期", "date"),
        (ExprType::Markup, "标记文本", "markup"),
        (ExprType::Node, "节点", "node"),
        (ExprType::Unknown, "未知", "unknown"),
    ] {
        assert_eq!(t.label(Lang::Zh), zh);
        assert_eq!(t.label(Lang::En), en);
    }
    assert_eq!(ExprType::from_builtin("size"), ExprType::Number);
    assert_eq!(ExprType::from_builtin("upper_case"), ExprType::String);
    assert_eq!(ExprType::from_builtin("keys"), ExprType::Sequence);
    assert_eq!(ExprType::from_builtin("no_esc"), ExprType::Markup);
    assert_eq!(ExprType::from_builtin("first"), ExprType::Unknown);
    assert!(ExprType::String.accepts_builtin("upper_case"));
    assert!(!ExprType::Number.accepts_builtin("upper_case"));
    assert!(ExprType::Hash.accepts_builtin("keys"));
    assert!(!ExprType::Sequence.accepts_builtin("keys"));
    assert!(ExprType::Sequence.accepts_builtin("filter"));
    assert!(!ExprType::Number.accepts_builtin("filter"));
    assert!(ExprType::Unknown.accepts_builtin("map"));
    assert!(ExprType::Number.accepts_builtin("round"));
    assert!(!ExprType::String.accepts_builtin("round"));
    assert!(ExprType::String.accepts_builtin("number"));
    assert!(ExprType::Boolean.accepts_builtin("anything_else"));

    // Receiver of `?prefix` completions.
    let text = "<#assign s = \"x\">${s?up";
    assert_eq!(completion_receiver_type(text, text.len()), Some(ExprType::String));
    let lit = "${(\"abc\")?";
    assert_eq!(completion_receiver_type(lit, lit.len()), Some(ExprType::String));
    let seq = "<#assign xs = [1]>\n${xs?";
    assert_eq!(completion_receiver_type(seq, seq.len()), Some(ExprType::Sequence));
    assert_eq!(completion_receiver_type("${?up", 6), None);
    assert_eq!(completion_receiver_type("plain", 5), None);
    let raw = "${r\"x\"?";
    assert_eq!(completion_receiver_type(raw, raw.len()), Some(ExprType::String));

    let before = "s?upper_case";
    assert_eq!(receiver_type_before(before, 1, &env), Some(ExprType::String));
    let lit_before = "\"x\"?size";
    assert_eq!(receiver_type_before(lit_before, 3, &empty), Some(ExprType::String));
    let raw_before = "r\"x\"?size";
    assert_eq!(receiver_type_before(raw_before, 4, &empty), Some(ExprType::String));
    assert_eq!(receiver_type_before("mystery?size", 7, &env), None);
}

#[test]
fn builtin_argument_counts_and_format_checks() {
    let p = probs_of("${x?starts_with()}", |t, o| check_builtin_arguments(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].code, "builtin-arg");
    assert!(p[0].message.contains("需要 1 个参数，实际传入 0 个"), "{}", p[0].message);
    assert!(matches!(p[0].severity, Severity::Warning));

    let p = probs_of("${x?replace(\"a\")}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "需要 2 到 3 个参数，实际传入 1 个"), "{:?}", msgs(&p));

    let p = probs_of("${x?replace(\"a\", \"b\", \"g\")}", |t, o| check_builtin_arguments(t, o));
    assert_eq!(p.len(), 1);
    assert!(p[0].message.contains("非法的 `?replace` 标志 `g`"), "{}", p[0].message);
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, ""),
        other => panic!("expected replace fix, got {other:?}"),
    }
    let p = probs_of("${x?split(\" \", \"iz\")}", |t, o| check_builtin_arguments(t, o));
    assert!(p[0].message.contains("`?split` 标志 `z`"), "{}", p[0].message);
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "i"),
        other => panic!("expected replace fix, got {other:?}"),
    }
    let p = probs_of("${x?split(\" \", \"icm\")}", |t, o| check_builtin_arguments(t, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    // ?string date patterns: valid letters, invalid letter, unclosed quote, numeric-only skip.
    for ok in ["${x?string(\"yyyy-MM-dd HH:mm\")}", "${x?string(\"0.00\")}", "${x?string(\"'literal q'\")}"] {
        let p = probs_of(ok, |t, o| check_builtin_arguments(t, o));
        assert!(p.is_empty(), "{ok}: {:?}", msgs(&p));
    }
    let p = probs_of("${x?string(\"yyyy-jj\")}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "未知的日期格式字母 `j`"), "{:?}", msgs(&p));
    let p = probs_of("${x?string(\"yyyy-'\")}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "单引号未闭合"), "{:?}", msgs(&p));
    // ?number patterns.
    let p = probs_of("${x?number(\"0.00\")}", |t, o| check_builtin_arguments(t, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));
    let p = probs_of("${x?number(\"0z\")}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "未知的数字格式字符 `z`"), "{:?}", msgs(&p));
    let p = probs_of("${x?number(\"abc\")}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "缺少 `0` 或 `#` 占位符"), "{:?}", msgs(&p));
    // Non-literal arguments are ignored.
    let p = probs_of("${x?string(fmt)} ${y?replace(\"a\", \"b\", flags)}", |t, o| check_builtin_arguments(t, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));
    // `?filter` requires one argument.
    let p = probs_of("${xs?filter()}", |t, o| check_builtin_arguments(t, o));
    assert!(any_msg(&p, "`?filter` 需要 1 个参数"), "{:?}", msgs(&p));
}

#[test]
fn type_warnings_and_version_deprecations() {
    let text = "<#assign s = \"x\"><#assign n = 1>${s?round} ${n?round} ${s?upper_case} ${unknown?round} ${n?map(x -> x)}";
    let p = probs_of(text, |t, o| check_type_warnings(t, o));
    assert_eq!(p.len(), 2, "{:?}", msgs(&p));
    assert_eq!(p[0].code, "type");
    assert!(p[0].message.contains("`?round` 可能不适用于 字符串 类型"), "{}", p[0].message);
    assert!(p[1].message.contains("`?map` 可能不适用于 数字 类型"), "{}", p[1].message);
    assert!(p.iter().all(|q| q.fix.is_none()));

    // Version gates for builtins / attributes / directives.
    assert_eq!(ftl_attr_min_version("strip_whitespace"), Some((2, 3, 25)));
    assert_eq!(ftl_attr_min_version("auto_esc"), Some((2, 3, 24)));
    assert_eq!(ftl_attr_min_version("version"), None);
    assert_eq!(builtin_min_version("filter"), Some((2, 3, 29)));
    assert_eq!(builtin_min_version("then"), Some((2, 3, 31)));
    assert_eq!(builtin_min_version("size"), None);
    assert_eq!(deprecated_builtin("html"), Some((2, 3, 24)));
    assert_eq!(deprecated_builtin("default"), Some((2, 3, 29)));
    assert_eq!(deprecated_builtin("upper_case"), None);
    assert!(directive_available("autoesc", FtlVersion(2, 3, 24)));
    assert!(!directive_available("autoesc", FtlVersion(2, 3, 20)));
    assert!(!directive_available("endnoautoesc", FtlVersion(2, 3, 23)));
    assert!(directive_available("if", FtlVersion(2, 3, 20)));

    let old = cfg_with(|c| c.target_version = FtlVersion(2, 3, 20));
    let text = "#{x} <#setting locale=\"en\"> <#escape x as x?html><#noescape>${y}</#noescape></#escape>";
    let p = probs_of(text, |t, o| check_version_deprecations(t, &old, o));
    assert!(any_msg(&p, "旧式 `#{...}` 数字插值已弃用"), "{:?}", msgs(&p));
    let hash = p.iter().find(|q| q.message.contains("#{...}")).unwrap();
    match &hash.fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "${"),
        other => panic!("expected replace fix, got {other:?}"),
    }
    assert!(any_msg(&p, "`<#setting>` 已弃用"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`<#escape>` 已弃用"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`<#noescape>` 已弃用"), "{:?}", msgs(&p));
    assert!(p.iter().all(|q| q.code == "deprecated"));

    // Header attributes needing newer versions and deprecated whitespace flags.
    let text = "<#ftl strip_whitespace=true output_format=\"HTML\" auto_esc=false version=\"2.3.40\">";
    let p = probs_of(text, |t, o| check_version_deprecations(t, &old, o));
    assert!(any_msg(&p, "`<#ftl strip_whitespace>` 需要 FreeMarker 2.3.25"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`strip_whitespace` 已弃用"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`<#ftl output_format>` 需要 FreeMarker 2.3.24"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "模板要求的版本 2.3.40 高于目标版本 2.3.20"), "{:?}", msgs(&p));

    // Builtins too new and deprecated builtins.
    let p = probs_of("${xs?filter(x -> x)} ${s?html} ${v?default(\"\")}", |t, o| {
        check_version_deprecations(t, &old, o)
    });
    assert!(any_msg(&p, "`?filter` 需要 FreeMarker 2.3.29"), "{:?}", msgs(&p));
    assert!(!any_msg(&p, "`?html` 自"), "2.3.24 not deprecated for 2.3.20: {:?}", msgs(&p));
    assert!(!any_msg(&p, "`?default` 自"), "{:?}", msgs(&p));
    let new = Config::default();
    let p = probs_of("${xs?filter(x -> x)} ${s?html} ${v?default(\"\")}", |t, o| {
        check_version_deprecations(t, &new, o)
    });
    assert!(!any_msg(&p, "`?filter` 需要"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`?html` 自 2.3.24 起已弃用"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`?default` 自 2.3.29 起已弃用"), "{:?}", msgs(&p));
}

#[test]
fn filtered_builtins_respect_type_and_target_version() {
    let old = FtlVersion(2, 3, 24);
    let new = FtlVersion(2, 3, 32);
    let unfiltered = "${x?";
    assert!(!filtered_builtins(unfiltered, unfiltered.len(), old).contains(&"filter"));
    assert!(!filtered_builtins(unfiltered, unfiltered.len(), old).contains(&"then"));
    assert!(filtered_builtins(unfiltered, unfiltered.len(), old).contains(&"upper_case"));
    assert!(filtered_builtins(unfiltered, unfiltered.len(), new).contains(&"filter"));
    assert!(filtered_builtins(unfiltered, unfiltered.len(), new).contains(&"then"));
    let typed = "<#assign s = \"x\">${s?";
    let names = filtered_builtins(typed, typed.len(), new);
    assert!(names.contains(&"upper_case"));
    assert!(!names.contains(&"filter"));
    assert!(!names.contains(&"round"));
}

// ---- Directive arguments/context, function calls, spelling, XSS, docs ---------------

#[test]
fn directive_arguments_rules_and_fixes() {
    let cfg = Config::default();
    let p = probs_of("<#if></#if><#switch></#switch>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#if>` 缺少表达式"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`<#switch>` 缺少表达式"), "{:?}", msgs(&p));
    assert!(p.iter().all(|q| q.code == "directive-args" && matches!(q.severity, Severity::Error)));

    let p = probs_of("<#list items></#list>", |t, o| check_directive_arguments(t, &cfg, o));
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].message, "`<#list>` 缺少 `as 循环变量`");
    assert!(matches!(&p[0].fix, Some(Fix::InsertText { text, at }) if text == " as item" && *at == "<#list items".len()));
    let p = probs_of("<#list items as 1></#list>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#list>` 的 `as` 后缺少合法的循环变量名"), "{:?}", msgs(&p));
    let p = probs_of("<#list items as item></#list>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#assign></#assign><#assign 1 = 2><#global a = >", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#assign>` 缺少变量名"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "非法的 `<#assign>` 赋值目标 `1`"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`<#global>` 的 `=` 后缺少表达式"), "{:?}", msgs(&p));
    let p = probs_of("<#assign a.b = 1>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#escape x></#escape>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#escape>` 需要形如 `x as x?html` 的参数"), "{:?}", msgs(&p));
    let p = probs_of("<#escape x as x?html></#escape>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#include></#include>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#include>` 缺少模板路径"), "{:?}", msgs(&p));
    let p = probs_of("<#include foo.ftl>", |t, o| check_directive_arguments(t, &cfg, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert!(p[0].message.contains("`<#include>` 的模板路径应为字符串字面量"), "{}", p[0].message);
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "\"foo.ftl\""),
        other => panic!("expected quote fix, got {other:?}"),
    }
    let p = probs_of("<#include base + \".ftl\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert!(p[0].message.contains("动态路径"), "{}", p[0].message);
    assert!(p[0].fix.is_none());
    let p = probs_of("<#include \"foo.ftl\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#import \"a.ftl\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#import>` 需要 `as 命名空间` 别名"), "{:?}", msgs(&p));
    let p = probs_of("<#import \"a.ftl\" as a>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#macro></#macro><#function 1bad()></#function>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#macro>` 缺少名称"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "非法的 `<#function>` 名称"), "{:?}", msgs(&p));
    let p = probs_of("<#macro m(a>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#macro>` 的参数列表缺少 `)`"), "{:?}", msgs(&p));
    let p = probs_of("<#macro m(a) junk>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "参数列表后存在多余内容 `junk`"), "{:?}", msgs(&p));
    let p = probs_of("<#macro m(1a, b=2)></#macro>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "非法的参数声明 `1a`"), "{:?}", msgs(&p));
    let p = probs_of("<#macro m(a, b=\"x\")></#macro>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let p = probs_of("<#ftl versoin=\"2.3.32\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "未知的 `<#ftl>` 属性 `versoin`，是否输入了 `version`？"), "{:?}", msgs(&p));
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "version"),
        other => panic!("expected version fix, got {other:?}"),
    }
    let p = probs_of("<#ftl auto_esc=yes>", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "`<#ftl auto_esc>` 的值应为 true 或 false"), "{:?}", msgs(&p));
    let p = probs_of("<#ftl version=\"abc\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "非法的 `<#ftl version>` 值 `abc`"), "{:?}", msgs(&p));
    let p = probs_of("<#ftl output_format=\"plain\">", |t, o| check_directive_arguments(t, &cfg, o));
    assert!(any_msg(&p, "未知的输出格式 `plain`"), "{:?}", msgs(&p));
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "PlainText"),
        other => panic!("expected canonical format fix, got {other:?}"),
    }
    let p = probs_of("<#ftl output_format=\"HTML\" auto_esc=true whitespace_stripping=false>", |t, o| {
        check_directive_arguments(t, &cfg, o)
    });
    assert!(p.is_empty(), "{:?}", msgs(&p));
}

#[test]
fn directive_context_items_sep_recover_and_duplicate_aliases() {
    let p = probs_of("<#items as x></#items><#sep>,</#sep>", |t, o| check_directive_context(t, o));
    assert_eq!(p.len(), 2, "{:?}", msgs(&p));
    assert_eq!(p[0].message, "`<#items>` 只能在 `<#list>` 内使用");
    assert_eq!(p[1].message, "`<#sep>` 只能在 `<#list>` 内使用");
    assert!(p.iter().all(|q| q.code == "directive-context" && matches!(q.severity, Severity::Error)));
    let p = probs_of("<#recover>err</#recover>", |t, o| check_directive_context(t, o));
    assert!(any_msg(&p, "`<#recover>` 只能在 `<#attempt>` 内使用"), "{:?}", msgs(&p));
    let p = probs_of(
        "<#list xs as x><#sep>,</#sep><#items as y></#items></#list><#attempt><#recover>e</#attempt>",
        |t, o| check_directive_context(t, o),
    );
    assert!(p.is_empty(), "{:?}", msgs(&p));

    let text = "<#import \"a.ftl\" as u>\n<#import \"b.ftl\" as u>\n<#import \"c.ftl\" as v>";
    let p = probs_of(text, |t, o| check_directive_context(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].message, "导入别名 `u` 重复定义（先前在第 1 行）");
    assert!(matches!(p[0].severity, Severity::Warning));
}

#[test]
fn function_named_parameters_and_call_diagnostics() {
    let text = "<#function greet(name, title=\"Mr\")><#return name></#function>";
    assert_eq!(
        function_named_params(None, text, "greet", None),
        Some((vec!["name".into()], vec!["title".into()]))
    );
    let macro_text = "<#macro box(title)></#macro>";
    assert_eq!(function_named_params(None, macro_text, "box", None), None);
    assert_eq!(function_named_params(None, text, "missing", None), None);

    let doc = format!("{text}\n${{greet(nmae=\"x\")}} ${{greet(name=\"a\", name=\"b\")}} ${{greet(title=\"T\")}} ${{greet(\"x\")}} ${{obj.greet()}}");
    let p = probs_of(&doc, |t, o| check_function_calls(None, t, o));
    assert!(any_msg(&p, "`greet` 没有参数 `nmae`"), "{:?}", msgs(&p));
    let unknown = p.iter().find(|q| q.message.contains("nmae")).unwrap();
    match &unknown.fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "name"),
        other => panic!("expected nearest-arg fix, got {other:?}"),
    }
    assert!(any_msg(&p, "`greet` 的参数 `name` 重复传入"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "`greet` 缺少必需参数 name"), "{:?}", msgs(&p));
    assert!(p.iter().all(|q| q.code == "function-arg" && matches!(q.severity, Severity::Warning)));
    // Positional argument satisfies the required parameter; member calls are skipped.
    let positional = format!("{text}\n${{greet(\"x\")}} ${{obj.greet()}}");
    let p = probs_of(&positional, |t, o| check_function_calls(None, t, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));

    // Imported function through a namespace alias.
    let mock = mock_project(&["project.read"]);
    mock.add_file("C:/proj/lib.ftl", "<#function fmt(a, b=1)><#return a></#function>");
    let main = "<#import \"lib.ftl\" as lib>${lib.fmt(b=2)}";
    mock.add_file("C:/proj/main.ftl", main);
    assert_eq!(
        function_named_params(Some("C:/proj/main.ftl"), main, "fmt", Some("lib")),
        Some((vec!["a".into()], vec!["b".into()]))
    );
    let p = probs_of_mock(main, |t, o| check_function_calls(Some("C:/proj/main.ftl"), t, o));
    assert!(any_msg(&p, "`lib.fmt` 缺少必需参数 a"), "{:?}", msgs(&p));
    assert_eq!(function_named_params(Some("C:/proj/main.ftl"), main, "fmt", Some("nope")), None);
    drop(mock);
}

/// Runs a check while a mock host must stay installed; ensures the guard is
/// dropped afterwards by running inside its own block in the caller.
fn probs_of_mock(text: &str, f: impl FnOnce(&str, &mut Vec<Problem>)) -> Vec<Problem> {
    let mut out = Vec::new();
    f(text, &mut out);
    out
}

#[test]
fn named_argument_completions_and_macro_call_snippets() {
    let text = "<#macro box(title, body=\"\")>x</#macro><@box title=\"Hi\" ";
    let items = named_arg_completions(None, text, text.len());
    // title is already provided, body remains.
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["body"]);
    assert!(items[0].snippet);
    assert_eq!(items[0].insert_text, "body=${1:\"\"}");
    assert_eq!(items[0].kind, Some(CompletionKind::Field));
    assert_eq!(items[0].detail.as_deref(), Some("body = \"\""));

    // A partial prefix filters; typing the exact full name re-offers it.
    let partial = "<#macro box(title, body=\"\")>x</#macro><@box title=\"Hi\" titl";
    assert!(named_arg_completions(None, partial, partial.len()).is_empty());
    let full = "<#macro box(title, body=\"\")>x</#macro><@box title=\"Hi\" title";
    let items = named_arg_completions(None, full, full.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["title"]);
    assert_eq!(items[0].insert_text, "title=${1:value}");

    let fresh = "<#macro box(title, body=\"\")>x</#macro><@box ";
    let items = named_arg_completions(None, fresh, fresh.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["title", "body"]);
    assert_eq!(items[0].insert_text, "title=${1:value}");
    let dotted = "<#macro box(title)>x</#macro><@ns.box ";
    assert!(named_arg_completions(None, dotted, dotted.len()).is_empty());

    let ftext = "<#function f(a, b=1)><#return a></#function>${f(";
    let items = named_arg_completions(None, ftext, ftext.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
    assert_eq!(items[0].insert_text, "a=${1:value}$0");
    assert_eq!(items[1].insert_text, "b=${1:1}$0");
    let provided = "<#function f(a, b=1)><#return a></#function>${f(a=1, ";
    let items = named_arg_completions(None, provided, provided.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["b"]);

    assert_eq!(macro_call_snippet("<#macro hello>x</#macro>", "hello").as_deref(), Some("<@hello ${1} />$0"));
    assert_eq!(
        macro_call_snippet("<#macro card title body=\"\">x</#macro>", "card").as_deref(),
        Some("<@card title=\"${1}\" body=\"${2}\">$0</@card>")
    );
    assert_eq!(local_macro_names("<#macro a></#macro><#function b(x)></#function><#macro a></#macro><#-- <#macro c> -->"), vec!["a", "b"]);
}

#[test]
fn scoped_spelling_suggestions() {
    let text = "<#list [1, 2] as item>${itme}</#list>";
    let p = probs_of(text, |t, o| check_spelling(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].code, "spelling");
    assert_eq!(p[0].message, "未知标识符 `itme`，是否想用 `item`？");
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "item"),
        other => panic!("expected spelling fix, got {other:?}"),
    }

    let p = probs_of("${.data_modle}", |t, o| check_spelling(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].message, "未知的特殊变量 `.data_modle`，是否想用 `.data_model`？");
    match &p[0].fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, ".data_model"),
        other => panic!("expected special-var fix, got {other:?}"),
    }
    assert!(probs_of("${.data_model} ${.version}", |t, o| check_spelling(t, o)).is_empty());

    // Lambda parameters are visible inside their scope.
    let p = probs_of("${xs?map(item -> itme)}", |t, o| check_spelling(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].message, "未知标识符 `itme`，是否想用 `item`？");
    // Call names, member attributes, keywords and named-arg labels are skipped.
    let clean = "<#function printed()><#return 1></#function>${printd()} ${obj.printed} ${true} ${printed(printed=1)}";
    let p = probs_of(clean, |t, o| check_spelling(t, o));
    assert!(p.is_empty(), "{:?}", msgs(&p));
}

#[test]
fn output_context_headers_and_xss_checks() {
    let ctx = output_context("a.ftlh", "");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc, ctx.explicit), ("HTML", true, false));
    let ctx = output_context("a.ftlx", "");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc), ("XML", true));
    let ctx = output_context("a.ftl.xml", "");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc), ("XML", true));
    let ctx = output_context("a.ftl", "");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc), ("PlainText", false));
    let ctx = output_context("a.ftl", "<#ftl output_format=\"HTML\" auto_esc=false>");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc, ctx.explicit), ("HTML", false, true));
    let ctx = output_context("a.ftl", "<#ftl output_format=\"xml\">");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc, ctx.explicit), ("XML", true, true));
    let ctx = output_context("a.ftlh", "<#ftl auto_esc=false>");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc, ctx.explicit), ("HTML", false, true));
    let ctx = output_context("a.ftl", "<#ftl output_format=\"PlainText\" auto_esc=true>");
    assert_eq!((ctx.format.as_str(), ctx.auto_esc), ("PlainText", true));

    let header = parse_ftl_header("<#ftl version=\"2.3.32\" encoding='UTF-8' output_format=\"HTML\" auto_esc=false strip_whitespace=true>").unwrap();
    assert_eq!(header.version.as_deref(), Some("2.3.32"));
    assert_eq!(header.encoding.as_deref(), Some("UTF-8"));
    assert_eq!(header.output_format.as_deref(), Some("HTML"));
    assert_eq!(header.auto_esc, Some(false));
    assert_eq!(header.strip_whitespace, Some(true));
    assert_eq!(header.attributes.iter().map(|(k, _, _)| k.as_str()).collect::<Vec<_>>(), vec!["version", "encoding", "output_format", "auto_esc", "strip_whitespace"]);
    assert!(parse_ftl_header("no header").is_none());

    // html_attr_context.
    let t = "<a href=\"${x}\">";
    let at = t.find("${x}").unwrap();
    assert_eq!(html_attr_context(t, at), (true, Some("href".into())));
    let up = "<a HREF=\"${x}\">";
    assert_eq!(html_attr_context(up, up.find("${x}").unwrap()), (true, Some("href".into())));
    let outside = "<p>${x}</p>";
    assert_eq!(html_attr_context(outside, outside.find("${x}").unwrap()), (false, None));
    let unquoted = "<a ${x}>";
    assert_eq!(html_attr_context(unquoted, unquoted.find("${x}").unwrap()), (true, None));

    // Plain .ftl + HTML interpolation.
    let p = probs_of("<div>${x}</div>", |t, o| check_xss("t.ftl", t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].code, "xss");
    assert!(any_msg(&p, "非自动转义模板（.ftl）中的 HTML 插值未转义"));
    for clean in ["<div>${x?html}</div>", "<div>${x?url}</div>", "<div>${x?json_string}</div>", "<div>${x?no_esc}</div>"] {
        assert!(probs_of(clean, |t, o| check_xss("t.ftl", t, o)).is_empty(), "{clean}");
    }
    // Auto-escaped .ftlh: top-level is fine, ?no_esc is flagged.
    assert!(probs_of("<div>${x}</div>", |t, o| check_xss("t.ftlh", t, o)).is_empty());
    let p = probs_of("<div>${x?no_esc}</div>", |t, o| check_xss("t.ftlh", t, o));
    assert!(any_msg(&p, "自动转义已启用时使用 `?no_esc` 会绕过转义"), "{:?}", msgs(&p));

    // Attribute contexts in a plain template.
    let p = probs_of("<a href=\"${u}\">x</a>", |t, o| check_xss("t.ftl", t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert!(p[0].message.contains("URL 属性 `href` 中的插值未经 `?url` 转义"), "{}", p[0].message);
    assert!(probs_of("<a href=\"${u?url}\">x</a>", |t, o| check_xss("t.ftl", t, o)).is_empty());
    let p = probs_of("<button onclick=\"${u}\">x</button>", |t, o| check_xss("t.ftl", t, o));
    assert!(any_msg(&p, "事件属性 `onclick` 中的插值未经 JS 转义"), "{:?}", msgs(&p));
    assert!(probs_of("<button onclick=\"${u?js_string}\">x</button>", |t, o| check_xss("t.ftl", t, o)).is_empty());
    let p = probs_of("<div class=\"${u}\">x</div>", |t, o| check_xss("t.ftl", t, o));
    assert!(any_msg(&p, "HTML 属性 `class` 中的插值未经 HTML 转义"), "{:?}", msgs(&p));
    assert!(probs_of("<div class=\"${u?xhtml}\">x</div>", |t, o| check_xss("t.ftl", t, o)).is_empty());
    // ?no_esc in a risky attribute is unsafe even without auto-escaping.
    let p = probs_of("<a href=\"${u?no_esc}\">x</a>", |t, o| check_xss("t.ftl", t, o));
    assert!(any_msg(&p, "`?no_esc` 在事件/URL 属性中不安全"), "{:?}", msgs(&p));
    // XML header on .ftl turns auto-escape on.
    assert!(probs_of("<#ftl output_format=\"XML\"><p>${x}</p>", |t, o| check_xss("t.ftl", t, o)).is_empty());
    // A plain template without HTML markup reports nothing top-level.
    assert!(probs_of("${x}", |t, o| check_xss("t.ftl", t, o)).is_empty());
    // Interpolations inside directive tags are skipped.
    assert!(probs_of("<#if x?html></#if><div>${x?html}</div>", |t, o| check_xss("t.ftl", t, o)).is_empty());
}

#[test]
fn doc_param_tags_and_doc_comment_checks() {
    let body = "  @param title heading\n * @param title dup\n @param body\n @param 1bad\n not a tag";
    assert_eq!(doc_param_tags(body), vec!["title", "body"]);
    let text = "<#--\n  @param titel heading\n  @param ghost missing\n-->\n<#macro card title body=\"\">\n</#macro>";
    let p = probs_of(text, |t, o| check_doc_params(t, o));
    assert!(any_msg(&p, "文档注释中的 `@param titel` 不是 `<#macro>` 的参数"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "文档注释中的 `@param ghost` 不是 `<#macro>` 的参数"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "文档注释缺少 `@param body`"), "{:?}", msgs(&p));
    assert!(p.iter().all(|q| q.code == "doc-params"));
    let titel = p.iter().find(|q| q.message.contains("titel")).unwrap();
    match &titel.fix {
        Some(Fix::Replace { text, .. }) => assert_eq!(text, "title"),
        other => panic!("expected title fix, got {other:?}"),
    }
    let missing = p.iter().find(|q| q.message.contains("缺少 `@param body`")).unwrap();
    assert!(matches!(missing.severity, Severity::Info));
    assert!(p.iter().any(|q| q.message.contains("ghost") && matches!(q.severity, Severity::Warning)));

    // Comments without @param or not directly adjacent are skipped.
    let plain = "<#-- just a comment -->\n<#macro card title></#macro>";
    assert!(probs_of(plain, |t, o| check_doc_params(t, o)).is_empty());
    let separated = "<#-- @param ghost -->\n<p>x</p>\n<#macro card title></#macro>";
    assert!(probs_of(separated, |t, o| check_doc_params(t, o)).is_empty());
    let function = "<#-- @param ghost t -->\n<#function fn(title)></#function>";
    let p = probs_of(function, |t, o| check_doc_params(t, o));
    assert_eq!(p.len(), 2, "{:?}", msgs(&p));
    assert!(any_msg(&p, "`@param ghost` 不是 `<#function>` 的参数"), "{:?}", msgs(&p));
    assert!(any_msg(&p, "缺少 `@param title`"), "{:?}", msgs(&p));

    // Umbrella gating: doc params are always on; other checks follow settings.
    let cfg = Config::default();
    let p = extended_problems(None, text, &cfg);
    assert!(p.iter().any(|q| q.code == "doc-params"));
    let cfg = cfg_with(|c| c.spell_check = true);
    let p = extended_problems(None, "<#list xs as item>${itme}</#list>", &cfg);
    assert!(p.iter().any(|q| q.code == "spelling"));
    let p = extended_problems(None, "${x?starts_with()}", &cfg_with(|c| c.function_arg_checks = true));
    assert!(p.iter().any(|q| q.code == "builtin-arg"));
    let p = extended_problems(None, "<#if></#if>", &cfg_with(|c| c.directive_arg_checks = true));
    assert!(p.iter().any(|q| q.code == "directive-args"));
}

// ---- Special variables, lambdas, type hover, CSS custom properties -----------------

fn erange(text: &str, start: usize, end: usize) -> EditorRange {
    EditorRange::new(position(text, start), position(text, end))
}

#[test]
fn special_variables_completion_hover_and_docs() {
    let doc = special_var_doc(".data_model", Lang::Zh).unwrap();
    assert!(doc.contains("**FreeMarker 特殊变量** `.data_model`"), "{doc}");
    assert!(doc.contains("数据模型根哈希"), "{doc}");
    let doc = special_var_doc(".data_model", Lang::En).unwrap();
    assert!(doc.contains("**FreeMarker special variable** `.data_model`"), "{doc}");
    assert!(doc.contains("The data model root hash"), "{doc}");
    assert!(special_var_doc(".nope", Lang::Zh).is_none());

    let empty = erange("", 0, 0);
    let items = special_var_completion_items(".data", empty.clone(), Lang::Zh);
    assert!(items.iter().any(|i| i.label == ".data_model"), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
    assert!(items.iter().all(|i| i.label.starts_with(".data") && i.documentation.is_some() && i.replace.is_some()));
    let model = items.iter().find(|i| i.label == ".data_model").unwrap();
    assert_eq!(model.detail.as_deref(), Some("数据模型根哈希"));
    assert_eq!(model.kind, Some(CompletionKind::Variable));
    let items_en = special_var_completion_items(".now", empty.clone(), Lang::En);
    assert_eq!(items_en.len(), 1);
    assert_eq!(items_en[0].detail.as_deref(), Some("Current date-time"));
    assert!(special_var_completion_items("now", empty, Lang::Zh).is_empty());

    let text = "${.data_model}";
    let at = text.find("data_model").unwrap() + 3;
    let md = special_var_at(text, at).unwrap();
    assert!(md.contains("**FreeMarker 特殊变量 / special variable** `.data_model`"), "{md}");
    assert!(md.contains("数据模型根哈希") && md.contains("The data model root hash"), "{md}");
    // Caret right after the name.
    let after = text.find(".data_model").unwrap() + ".data_model".len();
    assert!(special_var_at(text, after).is_some());
    assert!(special_var_at(text, 0).is_none());
    assert!(special_var_at("${.unknown}", 5).is_none());
    let member = "x.data_model";
    assert!(special_var_at(member, member.find("data_model").unwrap() + 2).is_none());
}

#[test]
fn lambda_completion_hover_and_rename_edits() {
    let text = "${xs?map(item -> ite)}";
    let at = text.find("ite)").unwrap() + 3;
    let items = lambda_completion_items(text, at, "ite", erange(text, at, at), Lang::Zh);
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["item"]);
    assert_eq!(items[0].kind, Some(CompletionKind::Variable));
    assert_eq!(items[0].detail.as_deref(), Some("lambda 参数"));
    let en = lambda_completion_items(text, at, "i", erange(text, at, at), Lang::En);
    assert_eq!(en[0].detail.as_deref(), Some("lambda parameter"));
    assert!(lambda_completion_items(text, at, "zzz", erange(text, at, at), Lang::Zh).is_empty());

    let hover_at = text.find("item ->").unwrap() + 1;
    let md = lambda_hover_md(text, hover_at, Lang::Zh).unwrap();
    assert!(md.contains("**FreeMarker lambda 参数** `item`"), "{md}");
    assert!(md.contains("item -> …"), "{md}");
    let md_en = lambda_hover_md(text, hover_at, Lang::En).unwrap();
    assert!(md_en.contains("FreeMarker lambda parameter"), "{md_en}");
    assert!(lambda_hover_md("plain text", 3, Lang::Zh).is_none());

    let params = lambda_params(text);
    assert_eq!(params.len(), 1);
    let edits = rename_lambda_param_edits(text, &params[0], "entry");
    let renamed = apply_edits(text, &edits);
    assert_eq!(renamed, "${xs?map(entry -> ite)}");
    assert!(rename_lambda_param_edits(text, &params[0], "1bad").is_empty());

    // Member accesses are not renamed.
    let member = "${xs?map(x -> x.x)}";
    let mp = lambda_params(member);
    let renamed = apply_edits(member, &rename_lambda_param_edits(member, &mp[0], "y"));
    assert_eq!(renamed, "${xs?map(y -> y.x)}");

    // Inner shadowing is respected.
    let nested = "${xs?map(x -> x?filter(x -> x > 0) + x)}";
    let np = lambda_params(nested);
    assert_eq!(np.len(), 2);
    let outer = apply_edits(nested, &rename_lambda_param_edits(nested, &np[0], "outer"));
    assert_eq!(outer, "${xs?map(outer -> outer?filter(x -> x > 0) + outer)}");
    let inner = apply_edits(nested, &rename_lambda_param_edits(nested, &np[1], "inner"));
    assert_eq!(inner, "${xs?map(x -> x?filter(inner -> inner > 0) + x)}");
}

#[test]
fn inferred_type_hover_localizes_and_skips_unknowns() {
    let text = "<#assign name = \"x\"><#assign count = 1>\n${name} ${count} ${unknown}";
    let at = text.find("${name}").unwrap() + 4;
    let md = type_hover_md(text, at, Lang::Zh).unwrap();
    assert!(md.contains("**推断类型** `name`"), "{md}");
    assert!(md.contains("类型: `字符串`"), "{md}");
    let en = type_hover_md(text, at, Lang::En).unwrap();
    assert!(en.contains("**Inferred type** `name`"), "{en}");
    assert!(en.contains("Type: `string`"), "{en}");
    let at_count = text.find("${count}").unwrap() + 4;
    assert!(type_hover_md(text, at_count, Lang::En).unwrap().contains("`number`"));
    let at_unknown = text.find("${unknown}").unwrap() + 4;
    assert!(type_hover_md(text, at_unknown, Lang::Zh).is_none());
    // Outside expressions and on keywords/member accesses there is no type card.
    let plain = "name";
    assert!(type_hover_md(plain, 1, Lang::Zh).is_none());
    assert!(type_hover_md("${true}", 3, Lang::Zh).is_none());
    assert!(type_hover_md("<#assign ob = {}>${ob.name}", 25, Lang::Zh).is_none());
}

#[test]
fn css_custom_properties_defs_uses_colors_and_hover() {
    let text = "<style>\n:root { --brand: #ff0000; --accent: var(--brand); --none: ; --pad: 4px; }\n.a { color: var(--brand); background: var(--accent, #00f); margin: var(--pad); }\n/* --commented: #000; */\n</style>";
    let defs = css_var_defs(text);
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["--brand", "--accent", "--pad"], "{names:?}");
    assert_eq!(defs[0].value, "#ff0000");
    assert_eq!(&text[defs[0].name_range.clone()], "--brand");
    assert_eq!(&text[defs[0].value_range.clone()], "#ff0000");
    assert_eq!(&text[defs[2].name_range.clone()], "--pad");
    assert_eq!(&text[defs[2].value_range.clone()], "4px");

    let uses = css_var_uses(text);
    let unames: Vec<&str> = uses.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(unames, vec!["--brand", "--brand", "--accent", "--pad"], "{unames:?}");
    assert_eq!(&text[uses[0].range.clone()], "var(--brand)");
    assert_eq!(&text[uses[2].range.clone()], "var(--accent, #00f)");
    assert_eq!(&text[uses[1].name_range.clone()], "--brand");

    assert_eq!(css_var_lookup(&defs, "--pad").map(|d| d.value.as_str()), Some("4px"));
    assert!(css_var_lookup(&defs, "--missing").is_none());

    let (hex, color) = resolve_css_var_color(text, "--brand", 4).unwrap();
    assert_eq!(hex, "#ff0000");
    assert_eq!((color.red, color.green, color.blue, color.alpha), (1.0, 0.0, 0.0, 1.0));
    let (hex, _) = resolve_css_var_color(text, "--accent", 4).unwrap();
    assert_eq!(hex, "#ff0000");
    assert!(resolve_css_var_color(text, "--accent", 1).is_none());
    assert!(resolve_css_var_color(text, "--brand", 0).is_none());
    assert!(resolve_css_var_color(text, "--pad", 4).is_none());
    assert!(resolve_css_var_color(text, "--nope", 4).is_none());

    let infos = css_var_color_infos(text);
    assert_eq!(infos.len(), 3, "{:?}", infos.iter().map(|i| &i.range).collect::<Vec<_>>());
    assert!(infos.iter().all(|i| (i.red, i.green, i.blue) == (1.0, 0.0, 0.0)));
    let use_range_text: Vec<&str> = infos.iter().map(|i| &text[offset(text, i.range.start).unwrap()..offset(text, i.range.end).unwrap()]).collect();
    assert_eq!(use_range_text[1], "var(--brand)");
    assert_eq!(use_range_text[2], "var(--accent, #00f)");

    let p = probs_of(&format!("{text}\n<p style=\"color: var(--ghost)\">"), |t, o| check_css_vars(t, o));
    assert_eq!(p.len(), 1, "{:?}", msgs(&p));
    assert_eq!(p[0].code, "css-var");
    assert!(matches!(p[0].severity, Severity::Hint));
    assert_eq!(p[0].message, "未定义的 CSS 自定义属性 `--ghost`");

    let comp_text = "<style>:root { --brand: #f00; --border: 1px; } .a { color: var(--b";
    let items = css_var_completion_items(comp_text, comp_text.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["--brand", "--border"]);
    assert_eq!(items[0].kind, Some(CompletionKind::Property));
    assert_eq!(items[0].detail.as_deref(), Some("#f00"));
    assert!(css_var_completion_items("color: b", 8).is_empty());
    let typed = "color: --b";
    let items = css_var_completion_items(&format!("<style>:root{{--brand:#f00}}</style>{typed}"), "<style>:root{--brand:#f00}</style>".len() + typed.len());
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["--brand"]);

    let use_at = text.rfind("var(--brand)").unwrap() + 6;
    let md = css_var_hover_md(text, use_at, Lang::Zh).unwrap();
    assert!(md.contains("**CSS `--brand`**"), "{md}");
    assert!(md.contains("--brand: #ff0000;"), "{md}");
    assert!(md.contains("解析颜色 `#ff0000`"), "{md}");
    let md_en = css_var_hover_md(text, use_at, Lang::En).unwrap();
    assert!(md_en.contains("Resolved colour `#ff0000`"), "{md_en}");
    let def_at = text.find("--pad").unwrap() + 1;
    let md = css_var_hover_md(text, def_at, Lang::En).unwrap();
    assert!(md.contains("--pad: 4px;"), "{md}");
    assert!(!md.contains("Resolved colour"), "{md}");
    let brand_def_at = text.find("--brand").unwrap() + 2;
    assert!(css_var_hover_md(text, brand_def_at, Lang::Zh).unwrap().contains("解析颜色 `#ff0000`"));
    assert!(css_var_hover_md(text, text.find("color:").unwrap(), Lang::Zh).is_none());
}

// ---- Rainbow decorations and selection refactors -----------------------------------

#[test]
fn rainbow_tokens_and_block_depth_assignment() {
    assert_eq!(rainbow_token(0), "rainbow-1");
    assert_eq!(rainbow_token(4), "rainbow-5");
    assert_eq!(rainbow_token(5), "rainbow-1");
    assert_eq!(rainbow_token(12), "rainbow-3");

    let r = |line: u32, a: u32, b: u32| {
        EditorRange::new(Position { line, character: a }, Position { line, character: b })
    };
    let node = |name: &str, range: EditorRange, parent: Option<u32>| SyntaxNode { name: name.into(), range, parent };
    let nodes = vec![
        node("directive", r(0, 0, 10), None),
        node("string", r(0, 0, 10), Some(0)),
        node("if", r(0, 1, 5), Some(1)),
        node("comment", r(0, 0, 4), Some(0)),
        node("element", r(9, 0, 5), Some(0)),
        node("if", r(0, 5, 7), Some(99)),
    ];
    assert_eq!(node_depth(&nodes, 0), 0);
    assert_eq!(node_depth(&nodes, 1), 1);
    assert_eq!(node_depth(&nodes, 2), 2);
    assert_eq!(node_depth(&nodes, 5), 0);
    assert_eq!(node_depth(&nodes, 123), 0);

    // Self-parent and cycles terminate.
    let cyc = vec![
        node("if", r(0, 0, 1), Some(0)),
        node("if", r(0, 0, 1), Some(2)),
        node("if", r(0, 0, 1), Some(1)),
    ];
    assert_eq!(node_depth(&cyc, 0), 1);
    assert!(node_depth(&cyc, 1) <= 4);

    let marks = rainbow_marks(&nodes, &[]);
    assert_eq!(marks.len(), 4, "{marks:?}");
    assert_eq!(marks[0].token, "rainbow-1");
    assert_eq!(marks[1].token, "rainbow-3");
    assert_eq!(marks[2].token, "rainbow-2");
    let filtered = rainbow_marks(&nodes, &[r(0, 0, 10)]);
    assert_eq!(filtered.len(), 3, "{filtered:?}");
    assert_eq!(filtered.iter().filter(|m| m.range.start.line == 9).count(), 0);

    let mut many: Vec<SyntaxNode> = Vec::new();
    for _ in 0..20_010 {
        many.push(node("if", r(0, 0, 1), None));
    }
    assert_eq!(rainbow_marks(&many, &[]).len(), 20_000);

    let mock = MockHost::install().with_capabilities(&["project.read"]);
    let req = SyntaxDecorationRequest {
        document: SyntaxDocument { path: "C:/proj/t.ftl".into(), language: "freemarker".into(), version: 1 },
        ranges: Vec::new(),
        nodes: nodes.clone(),
    };
    let mut p = FreeMarker;
    assert_eq!(p.syntax_decorations(&req).len(), 4);
    let other = SyntaxDecorationRequest {
        document: SyntaxDocument { path: "C:/proj/t.html".into(), language: "html".into(), version: 1 },
        ranges: Vec::new(),
        nodes: nodes.clone(),
    };
    assert!(p.syntax_decorations(&other).is_empty());
    mock.set_setting("rainbowBrackets", "false");
    assert!(p.syntax_decorations(&req).is_empty());
}

#[test]
fn wrap_extract_inline_convert_and_hints() {
    let text = "<p>hi</p>\n<p>bye</p>";
    let sel = 0..text.find('\n').unwrap();
    for (kind, zh, en, open, close) in [
        ("if", "用 <#if> 包裹选区", "Wrap selection in <#if>", "<#if condition>", "</#if>"),
        ("compress", "用 <#compress> 包裹选区", "Wrap selection in <#compress>", "<#compress>", "</#compress>"),
        ("escape", "用 <#escape> 包裹选区", "Wrap selection in <#escape>", "<#escape x as x?html>", "</#escape>"),
        ("attempt", "用 <#attempt>/<#recover> 包裹选区", "Wrap selection in <#attempt>/<#recover>", "<#attempt>", "</#attempt>"),
        ("noautoesc", "用 <#noautoesc> 包裹选区", "Wrap selection in <#noautoesc>", "<#noautoesc>", "</#noautoesc>"),
    ] {
        let (tz, te, edits) = wrap_selection(text, sel.clone(), kind).unwrap();
        assert_eq!(tz, zh);
        assert_eq!(te, en);
        let out = apply_edits(text, &edits);
        assert!(out.starts_with(&format!("{open}\n    <p>hi</p>\n")), "{kind}: {out}");
        assert!(out.ends_with(&format!("{close}\n<p>bye</p>")), "{kind}: {out}");
    }
    let (_, _, edits) = wrap_selection(text, sel.clone(), "attempt").unwrap();
    let out = apply_edits(text, &edits);
    assert!(out.contains("</#attempt>") && out.contains("<#recover>\n    \n"), "{out}");
    assert!(wrap_selection(text, sel.clone(), "bogus").is_none());
    assert!(wrap_selection(text, 0..0, "if").is_none());
    let ws = "   \n  ";
    assert!(wrap_selection(ws, 0..ws.len(), "if").is_none());
    assert!(wrap_selection(text, 99..100, "if").is_none());
    let multi = "a\n\nb";
    let (_, _, edits) = wrap_selection(multi, 0..multi.len(), "compress").unwrap();
    assert_eq!(apply_edits(multi, &edits), "<#compress>\n    a\n\n    b\n</#compress>");

    // Extract to assign.
    let text = "  <p>${x + y}</p>\n";
    let s = text.find("x + y").unwrap();
    let edits = extract_to_assign(text, s..s + 5, "total").unwrap();
    assert_eq!(apply_edits(text, &edits), "  <#assign total = x + y>\n  <p>${total}</p>\n");
    let crlf = "a\r\nb 1\r\n";
    assert!(extract_to_assign(crlf, 0..5, "v").is_none(), "multiline is rejected");
    assert!(extract_to_assign(crlf, 0..4, "v").is_none(), "spans newline");
    let edits = extract_to_assign("a 1\r\nb 1", 2..3, "v").unwrap();
    assert_eq!(apply_edits("a 1\r\nb 1", &edits), "<#assign v = 1>\r\na v\r\nb 1");
    assert!(extract_to_assign("abc", 0..1, "1bad").is_none());
    assert!(extract_to_assign("abc", 1..1, "v").is_none());
    assert!(extract_to_assign("   ", 0..3, "v").is_none());

    // Extract to macro.
    let text = "<div>hello</div>\n";
    let sel = 0.."<div>hello</div>".len();
    let edits = extract_to_macro(text, sel.clone(), "greet").unwrap();
    let out = apply_edits(text, &edits);
    assert_eq!(out, "<@greet />\n\n\n<#macro greet>\n    <div>hello</div>\n</#macro>\n");
    assert!(extract_to_macro(text, 0..1, "1bad").is_none());
    assert!(extract_to_macro("   ", 0..3, "m").is_none());
    let crlf = "a\r\nb";
    let edits = extract_to_macro(crlf, 0..1, "m").unwrap();
    let out = apply_edits(crlf, &edits);
    assert_eq!(out, "<@m />\r\nb\r\n\r\n<#macro m>\r\n    a\r\n</#macro>\r\n");

    // Inline assign.
    let text = "<#assign x = 1 + 2>\n<p>${x}</p>\n";
    let at = text.find("assign").unwrap() + 2;
    let (name, edits) = inline_assign_at(text, at).unwrap();
    assert_eq!(name, "x");
    assert_eq!(apply_edits(text, &edits), "<p>${1 + 2}</p>\n");
    let inline = "<p><#assign y = 2>${y}</p>";
    let (name, edits) = inline_assign_at(inline, inline.find("assign").unwrap()).unwrap();
    assert_eq!(name, "y");
    assert_eq!(apply_edits(inline, &edits), "<p>${2}</p>");
    assert!(inline_assign_at("<#assign z = 3>\n<p>none</p>", 3).is_none());
    assert!(inline_assign_at("<p>no assign</p>", 3).is_none());
    let shadow = "<#assign z = 1>\n<#list xs as z>${z}</#list>\n${z}";
    let (_, edits) = inline_assign_at(shadow, shadow.find("assign").unwrap()).unwrap();
    assert_eq!(apply_edits(shadow, &edits), "<#list xs as z>${z}</#list>\n${1}");
    let named = "<#assign z = 3>\n<@m z=1/>\n${z}";
    let (_, edits) = inline_assign_at(named, named.find("assign").unwrap()).unwrap();
    assert_eq!(apply_edits(named, &edits), "<@m z=1/>\n${3}");

    // Include/import conversion.
    let inc = "<#include \"macros/ui.ftl\">\n";
    let (zh, en, edits) = convert_include_import(inc, 5).unwrap();
    assert_eq!(zh, "将 <#include> 转换为 <#import ... as ui>");
    assert_eq!(en, "Convert <#include> to <#import ... as ui>");
    assert_eq!(apply_edits(inc, &edits), "<#import \"macros/ui.ftl\" as ui>\n");
    let imp = "<#import 'a/b-box.ftl' as b>\n";
    let (zh, en, edits) = convert_include_import(imp, 5).unwrap();
    assert_eq!(zh, "将 <#import> 转换为 <#include>");
    assert_eq!(en, "Convert <#import> to <#include>");
    assert_eq!(apply_edits(imp, &edits), "<#include 'a/b-box.ftl'>\n");
    assert!(convert_include_import("<p>text</p>", 3).is_none());
    assert_eq!(alias_for_template("macros/box.ftl"), "box");
    assert_eq!(alias_for_template("a/2col.ftl"), "u2col");
    assert_eq!(alias_for_template("dir/if.ftl"), "if");
    assert_eq!(alias_for_template("dir/in.ftl"), "uin");
    assert_eq!(alias_for_template("weird-name.ftl"), "weird_name");
    assert_eq!(alias_for_template("layout/base.ftlh"), "base");

    // Doc comment generation.
    let decl = "<#macro card title body=\"\">x</#macro>";
    let (title, edit) = doc_comment_edit(decl, 4, Lang::Zh).unwrap();
    assert_eq!(title, "为 `card` 生成文档注释");
    let out = apply_edits(decl, &[edit]);
    assert!(out.starts_with("<#--\n  说明 `card`\n\n  @param title 参数说明\n  @param body 参数说明\n-->\n<#macro card"), "{out}");
    let (title_en, edit) = doc_comment_edit(decl, 4, Lang::En).unwrap();
    assert_eq!(title_en, "Generate doc comment for `card`");
    let out = apply_edits(decl, &[edit]);
    assert!(out.starts_with("<#--\n  Describe `card`\n\n  @param title parameter description\n  @param body parameter description\n-->\n"), "{out}");
    let (_, edit) = doc_comment_edit("<#function f(a)></#function>", 3, Lang::En).unwrap();
    assert!(edit.text.starts_with("<#--\n  Describe `f`\n\n  @param a parameter description\n-->\n"));
    assert!(doc_comment_edit("<p>none</p>", 2, Lang::Zh).is_none());
    let skeleton = doc_comment_skeleton("macro", "m", &[], Lang::Zh);
    assert_eq!(skeleton, "<#--\n  说明 `m`\n-->\n");

    // Selection and directive hints.
    assert!(has_selection(text, &(0..3)));
    assert!(!has_selection("   ", &(0..3)));
    assert!(!has_selection("abc", &(1..1)));
    assert!(!has_selection("abc", &(0..9)));
    let hint = directive_hint("<#include \"a.ftl\">", 5, Lang::Zh).unwrap();
    assert!(hint.contains("<#import") && hint.contains("<@ns.macro>"), "{hint}");
    let hint_en = directive_hint("<#import \"a.ftl\" as a>", 5, Lang::En).unwrap();
    assert!(hint_en.contains("Hint:") && hint_en.contains("<#include>"), "{hint_en}");
    assert!(directive_hint("<p>none</p>", 2, Lang::Zh).is_none());
}

#[test]
fn bilingual_documentation_and_reference_html() {
    let zh = directive_doc_lang("if", Lang::Zh).unwrap();
    let en = directive_doc_lang("elseif", Lang::En).unwrap();
    assert!(!zh.is_empty() && zh.contains("<#if"), "{zh}");
    assert!(!en.is_empty() && en.contains("elseif") || en.contains("else if"), "{en}");
    assert_eq!(directive_doc_lang("endif", Lang::Zh), Some(directive_doc_lang("if", Lang::Zh).unwrap()));
    assert!(builtin_doc_lang("url", Lang::En).unwrap().contains("**`?url`**"));
    assert!(builtin_doc_lang("url", Lang::Zh).is_some());
    assert!(builtin_doc_lang("no_such_builtin", Lang::En).is_none());

    let html = doc_markdown_to_html("**bold** `<x>` & <script>\n\nplain");
    assert!(html.starts_with("<p>"), "{html}");
    assert!(html.contains("<strong>bold</strong>"), "{html}");
    assert!(html.contains("<code>&lt;x&gt;</code>"), "{html}");
    assert!(html.contains("&amp; &lt;script&gt;"), "{html}");
    assert!(!html.contains("<script>"), "{html}");

    let zh_ref = reference_html(Lang::Zh);
    assert!(zh_ref.contains("<!doctype html>") && zh_ref.contains("FreeMarker 参考手册"), "{}", &zh_ref[..200]);
    assert!(zh_ref.contains("id=\"dir-if\"") && zh_ref.contains("id=\"bi-filter\""), "missing entries");
    assert!(zh_ref.contains(".data_model") && zh_ref.contains("output_format"));
    assert!(!zh_ref.contains("http://") && !zh_ref.contains("https://"));
    let en_ref = reference_html(Lang::En);
    assert!(en_ref.contains("FreeMarker Reference Manual") && en_ref.contains("<h2>Directives</h2>"), "{}", &en_ref[..300]);
    assert!(!en_ref.contains("http://") && !en_ref.contains("https://"));

    let attr = ftl_attr_doc("output_format", Lang::Zh);
    assert!(attr.contains("HTML") && attr.contains("PlainText"), "{attr}");
    assert!(ftl_attr_doc("whitespace_stripping", Lang::En).contains("Whitespace-stripping"));
    assert!(ftl_attr_doc("bogus", Lang::Zh).is_empty());
}

// ---- Project helpers, auto-import, macro extraction ---------------------------------

#[test]
fn template_rewrite_helpers_auto_import_and_macro_file_plan() {
    assert_eq!(relative_path("/proj/pages", "/proj/lib/box.ftl"), "../lib/box.ftl");
    assert_eq!(relative_path("/proj/pages", "/proj/pages/box.ftl"), "box.ftl");
    assert_eq!(relative_path("C:/proj/a/b", "C:/proj/c.ftl"), "../../c.ftl");
    assert_eq!(path_key("C:\\Proj\\A.FTL/"), "c:/proj/a.ftl");

    let referrer = "/proj/pages/index.ftl";
    let text = "<#import \"../macros/box.ftl\" as b>\n<#include 'macros/box.ftl'>\n";
    let edits = template_path_edits(text, referrer, "/proj", "/proj/macros/box.ftl", "/proj/lib/box.ftl");
    assert_eq!(edits.len(), 2);
    let (updated, n) = rewrite_template_paths(text, referrer, "/proj", "/proj/macros/box.ftl", "/proj/lib/box.ftl");
    assert_eq!(n, 2);
    assert_eq!(updated, "<#import \"../lib/box.ftl\" as b>\n<#include 'lib/box.ftl'>\n");
    let (same, zero) = rewrite_template_paths(text, referrer, "/proj", "/proj/other.ftl", "/proj/new.ftl");
    assert_eq!((same.as_str(), zero), (text, 0));

    let tpl = "<#include 'box.ftl'>\n";
    let (updated, n) = rewrite_template_paths(
        tpl,
        "/proj/pages/other.ftl",
        "/proj",
        "/proj/templates/box.ftl",
        "/proj/templates/sub/box2.ftl",
    );
    assert_eq!(n, 1);
    assert_eq!(updated, "<#include 'sub/box2.ftl'>\n");

    // Auto-import for a macro call.
    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("/proj_auto"));
    mock.add_file("/proj_auto/macros/ui.ftl", "<#macro box(w)>hi</#macro>");
    mock.add_file("/proj_auto/macros/fns.ftl", "<#function fmt(x)><#return x></#function>");
    let doc = "/proj_auto/pages/page.ftl";
    let text = "<#ftl>\n<@box/>";
    let s = text.find("box").unwrap();
    let (alias, import_line, edits) = auto_import_edits(doc, text, "box", s..s + 3).unwrap();
    assert_eq!(alias, "ui");
    assert_eq!(import_line, "<#import \"../macros/ui.ftl\" as ui>");
    assert_eq!(edits.len(), 2);
    assert_eq!(
        apply_edits(text, &edits),
        "<#ftl>\n<#import \"../macros/ui.ftl\" as ui>\n<@ui.box/>"
    );
    let conflict = "<#import \"other.ftl\" as ui>\n<@box/>";
    let s = conflict.find("box").unwrap();
    let (alias, import_line, edits) = auto_import_edits(doc, conflict, "box", s..s + 3).unwrap();
    assert_eq!(alias, "ui2");
    assert_eq!(import_line, "<#import \"../macros/ui.ftl\" as ui2>");
    assert_eq!(
        apply_edits(conflict, &edits),
        "<#import \"../macros/ui.ftl\" as ui2>\n<#import \"other.ftl\" as ui>\n<@ui2.box/>"
    );
    assert!(auto_import_edits("/proj_auto/macros/ui.ftl", "<@box/>", "box", 2..5).is_none());
    assert!(auto_import_edits(doc, text, "nope", 0..3).is_none());

    // Auto-import for a bare function call.
    let ftext = "<#ftl>\n${fmt(1)}";
    let s = ftext.find("fmt").unwrap();
    let (alias, import_line, edits) = auto_import_function_edits(doc, ftext, "fmt", s..s + 3).unwrap();
    assert_eq!(alias, "fns");
    assert_eq!(import_line, "<#import \"../macros/fns.ftl\" as fns>");
    assert_eq!(
        apply_edits(ftext, &edits),
        "<#import \"../macros/fns.ftl\" as fns>\n<#ftl>\n${fns.fmt(1)}"
    );
    assert!(auto_import_function_edits(doc, "<#ftl>\n${box(1)}", "box", 10..13).is_none());
    assert!(auto_import_function_edits("/proj_auto/macros/fns.ftl", "${fmt(1)}", "fmt", 2..5).is_none());

    // Extract a macro block into a sibling template file.
    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("/proj_extract"));
    mock.add_file("/proj_extract/pages/card.ftl", "<#-- old -->\n");
    let src = "<#ftl>\n<#macro card x>\nhi\n</#macro>\n<p>body</p>\n";
    let (abs, content, edits) = extract_macro_file_plan("/proj_extract/pages/t.ftl", src, "card").unwrap();
    assert_eq!(abs, "/proj_extract/pages/card.ftl");
    assert_eq!(content, "<#-- old -->\n\n<#macro card x>\nhi\n</#macro>\n");
    assert_eq!(
        apply_edits(src, &edits),
        "<#ftl>\n<#import \"card.ftl\" as card>\n<p>body</p>\n"
    );
    assert!(extract_macro_file_plan("/proj_extract/pages/t.ftl", src, "other").is_none());

    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("/proj_extract2"));
    let src = "<#macro m>hi</#macro>\n<p/>";
    let (abs, content, edits) = extract_macro_file_plan("/proj_extract2/t.ftl", src, "m").unwrap();
    assert_eq!(abs, "/proj_extract2/m.ftl");
    assert_eq!(content, "<#macro m>hi</#macro>\n");
    assert_eq!(apply_edits(src, &edits), "<#import \"m.ftl\" as m>\n<p/>");
}

// ---- Workspace model and template rename ---------------------------------------------

#[test]
fn workspace_model_resolves_dependencies_cycles_and_callables() {
    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("/proj_ws"));
    mock.add_file(
        "/proj_ws/templates/index.ftl",
        "<#include \"partials/header.ftl\">\n<#import \"../macros/ui.ftl\" as u>\n<@u.box/>\n${u.fmt(1)}\n<#macro local>hi</#macro>\n",
    );
    mock.add_file(
        "/proj_ws/templates/partials/header.ftl",
        "<#include \"../a.ftl\">\n<#include \"../b.ftl\">\n",
    );
    mock.add_file("/proj_ws/templates/a.ftl", "<#include \"b.ftl\">\n");
    mock.add_file("/proj_ws/templates/b.ftl", "<#include \"a.ftl\">\n");
    mock.add_file("/proj_ws/templates/self.ftl", "<#include \"self.ftl\">\n");
    mock.add_file("/proj_ws/templates/layout.ftl", "<p>layout</p>\n");
    mock.add_file("/proj_ws/templates/unused.ftl", "<p>unused</p>\n");
    mock.add_file(
        "/proj_ws/macros/ui.ftl",
        "<#macro box(w)>hi</#macro>\n<#function fmt(v)><#return v></#function>",
    );

    let project = openidea_plugin::host::project_of("/proj_ws/templates/index.ftl").unwrap();
    let ws = Workspace::load(&project, 100);
    assert_eq!(ws.files.len(), 8);
    let index = ws.index_of("/PROJ_WS/TEMPLATES/INDEX.FTL").unwrap();
    let header = ws.index_of("/proj_ws/templates/partials/header.ftl").unwrap();
    let ui = ws.index_of("/proj_ws/macros/ui.ftl").unwrap();
    let a = ws.index_of("/proj_ws/templates/a.ftl").unwrap();
    let b = ws.index_of("/proj_ws/templates/b.ftl").unwrap();
    let unused = ws.index_of("/proj_ws/templates/unused.ftl").unwrap();
    let layout = ws.index_of("/proj_ws/templates/layout.ftl").unwrap();
    let slf = ws.index_of("/proj_ws/templates/self.ftl").unwrap();

    assert_eq!(ws.files[index].rel, "templates/index.ftl");
    assert_eq!(ws.resolve(index, "partials/header.ftl"), Some(header));
    assert_eq!(ws.resolve(index, "macros/ui.ftl"), Some(ui));
    assert_eq!(ws.resolve(index, "templates/a.ftl"), Some(a));
    assert_eq!(ws.resolve(index, ""), None);
    assert_eq!(ws.resolve(index, &"a".repeat(600)), None);

    let deps = ws.deps(index);
    assert_eq!(deps.len(), 2);
    assert!(deps.contains(&header) && deps.contains(&ui), "{deps:?}");
    assert!(ws.deps(ui).is_empty());
    assert_eq!(ws.reverse_deps(ui), vec![index]);
    assert!(ws.reverse_deps(header).contains(&index));
    let unused_list = ws.unused();
    assert!(unused_list.contains(&unused));
    assert!(unused_list.contains(&slf));
    assert!(!unused_list.contains(&layout));
    assert!(!unused_list.contains(&index));
    assert!(!unused_list.contains(&ui));

    let cycles = ws.cycles();
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0].len(), 2);
    assert!(cycles[0].contains(&a) && cycles[0].contains(&b));
    assert_eq!(ws.path_to(a, b), Some(vec![b, a]));
    assert_eq!(ws.path_to(a, a), Some(vec![a]));
    assert_eq!(ws.path_to(a, unused), None);

    assert!(
        ws.find_callable("box")
            .iter()
            .any(|(i, n, k, l, c)| *i == ui && n == "box" && *k == "macro" && *l == 0 && *c == 8),
        "{:?}",
        ws.callables()
    );
    assert!(
        ws.find_callable("fmt")
            .iter()
            .any(|(i, n, k, l, c)| *i == ui && n == "fmt" && *k == "function" && *l == 1 && *c == 11)
    );
    assert!(
        ws.find_callable("local")
            .iter()
            .any(|(i, n, k, l, c)| *i == index && n == "local" && *k == "macro" && *l == 4 && *c == 8)
    );
    assert!(ws.find_callable("missing").is_empty());

    let a_text = "<#include \"b.ftl\">\n";
    let probs = cycle_problems("/proj_ws/templates/a.ftl", a_text);
    assert!(
        probs.iter().any(|p| p.code == "cycle" && p.severity == Severity::Error && p.message.contains("循环依赖")),
        "{:?}",
        probs
    );
    let self_text = "<#include \"self.ftl\">\n";
    let probs = cycle_problems("/proj_ws/templates/self.ftl", self_text);
    assert!(probs.iter().any(|p| p.code == "cycle" && p.message.contains("引用自身")), "{:?}", probs);

    invalidate_workspace_cache();
    let ws2 = workspace_for(&project);
    assert_eq!(ws2.files.len(), 8);
    assert!(workspace_for_path("/proj_ws/macros/ui.ftl").is_some());
    assert!(workspace_for_path("/other/nope.ftl").is_none());
}

#[test]
fn template_rename_rewrites_references_across_project_files() {
    let mock = MockHost::install().with_capabilities(&["project.read", "project.write"]);
    mock.set_project_root(Some("/proj_ren"));
    mock.add_file("/proj_ren/macros/box.ftl", "<#macro x>hi</#macro>");
    mock.add_file("/proj_ren/pages/index.ftl", "<#import \"../macros/box.ftl\" as b>\n<@b.x/>\n");
    mock.add_file("/proj_ren/app/page.ftl", "<#import \"macros/box.ftl\" as b>\n<#macro own>y</#macro>\n");
    mock.add_file("/proj_ren/templates/view.ftl", "<#include \"box.ftl\">\n");
    mock.add_file("/proj_ren/templates/box.ftl", "<p>tpl</p>\n");

    let project = openidea_plugin::host::project_of("/proj_ren/macros/box.ftl").unwrap();
    project
        .write_file("/proj_ren/lib/box.ftl", "<#macro x>hi</#macro>")
        .unwrap();
    let (files, refs) = rename_template_files(&project, "/proj_ren/macros/box.ftl", "/proj_ren/lib/box.ftl").unwrap();
    assert_eq!((files, refs), (2, 2));
    assert_eq!(
        mock_read("/proj_ren/pages/index.ftl"),
        "<#import \"../lib/box.ftl\" as b>\n<@b.x/>\n"
    );
    assert_eq!(
        mock_read("/proj_ren/app/page.ftl"),
        "<#import \"lib/box.ftl\" as b>\n<#macro own>y</#macro>\n"
    );
    assert_eq!(mock_read("/proj_ren/macros/box.ftl"), "<#macro x>hi</#macro>");
    assert_eq!(mock_read("/proj_ren/lib/box.ftl"), "<#macro x>hi</#macro>");
    assert_eq!(mock_read("/proj_ren/templates/view.ftl"), "<#include \"box.ftl\">\n");

    let (updated, n) = rewrite_template_paths(
        "<#include \"box.ftl\">\n",
        "/proj_ren/pages/other.ftl",
        "/proj_ren",
        "/proj_ren/templates/box.ftl",
        "/proj_ren/templates/box2.ftl",
    );
    assert_eq!((updated.as_str(), n), ("<#include \"box2.ftl\">\n", 1));
}

// ---- Code actions, search, indexing and MCP -----------------------------------------

#[test]
fn providers_code_actions_for_auto_import_create_extract_and_refactors() {
    let mock = MockHost::install().with_capabilities(&["project.read", "project.write"]);
    mock.set_project_root(Some("/ca1"));
    mock.add_file("/ca1/macros/box.ftl", "<#macro box>hi</#macro>");
    mock.add_file("/ca1/macros/fns.ftl", "<#function fmt(x)><#return x></#function>");
    let mut p = FreeMarker;

    // Auto-import an undefined macro call.
    let text = "<#ftl>\n<@box/>";
    let d = doc_at("/ca1/pages/page.ftl", text);
    let s = text.find("box").unwrap();
    let caret = EditorRange::new(position(text, s), position(text, s));
    let acts = p.code_actions(&d, caret);
    let import = acts
        .iter()
        .find(|a| a.title.contains("导入") && a.kind.as_deref() == Some("quickfix"))
        .unwrap_or_else(|| panic!("auto import action missing: {:?}", acts.iter().map(|a| &a.title).collect::<Vec<_>>()));
    assert_eq!(import.edits.len(), 1);
    assert_eq!(import.edits[0].0, "/ca1/pages/page.ftl");
    assert_eq!(
        apply_edits(text, &import.edits[0].1),
        "<#ftl>\n<#import \"../macros/box.ftl\" as box>\n<@box.box/>"
    );

    // Auto-import an undefined function call.
    let ftext = "<#ftl>\n${fmt(1)}";
    let fd = doc_at("/ca1/pages/fn.ftl", ftext);
    let fs = ftext.find("fmt").unwrap();
    let acts = p.code_actions(&fd, EditorRange::new(position(ftext, fs), position(ftext, fs)));
    let fimport = acts
        .iter()
        .find(|a| a.title.contains("fmt") && a.title.contains("导入"))
        .unwrap_or_else(|| panic!("function import action missing: {:?}", acts.iter().map(|a| &a.title).collect::<Vec<_>>()));
    assert_eq!(
        apply_edits(ftext, &fimport.edits[0].1),
        "<#import \"../macros/fns.ftl\" as fns>\n<#ftl>\n${fns.fmt(1)}"
    );

    // Create a missing template.
    let mtext = "<#include \"missing.ftl\">";
    let md = doc_at("/ca1/pages/use.ftl", mtext);
    let ms = mtext.find("missing").unwrap();
    let acts = p.code_actions(&md, EditorRange::new(position(mtext, ms), position(mtext, ms + 7)));
    let create = acts
        .iter()
        .find(|a| a.data.as_deref().is_some_and(|x| x.starts_with("create-template:")))
        .unwrap_or_else(|| panic!("create-template action missing: {:?}", acts.iter().map(|a| &a.title).collect::<Vec<_>>()));
    assert!(create.title.contains("创建模板文件"), "{}", create.title);
    p.resolve_code_action(&md, create.clone()).unwrap();
    assert_eq!(mock_read("/ca1/pages/missing.ftl"), "<#-- missing -->\n");

    // Extract a macro declaration to its own file.
    let etext = "<#macro card>hi</#macro>\n<p>x</p>";
    let ed = doc_at("/ca1/pages/extract.ftl", etext);
    let es = etext.find("card").unwrap();
    let acts = p.code_actions(&ed, EditorRange::new(position(etext, es), position(etext, es)));
    let extract = acts
        .iter()
        .find(|a| a.data.as_deref() == Some("extract-macro-file:card"))
        .unwrap_or_else(|| panic!("extract-macro-file action missing: {:?}", acts.iter().map(|a| &a.title).collect::<Vec<_>>()));
    let resolved = p.resolve_code_action(&ed, extract.clone()).unwrap();
    assert_eq!(mock_read("/ca1/pages/card.ftl"), "<#macro card>hi</#macro>\n");
    assert_eq!(
        apply_edits(etext, &resolved.edits[0].1),
        "<#import \"card.ftl\" as card>\n<p>x</p>"
    );

    // Generate a documentation comment.
    let dtext = "<#macro card title>x</#macro>";
    let dd = doc_at("/ca1/pages/doc.ftl", dtext);
    let ds = dtext.find("card").unwrap();
    let acts = p.code_actions(&dd, EditorRange::new(position(dtext, ds), position(dtext, ds)));
    let docact = acts
        .iter()
        .find(|a| a.title.contains("生成文档注释"))
        .unwrap_or_else(|| panic!("doc comment action missing: {:?}", acts.iter().map(|a| &a.title).collect::<Vec<_>>()));
    let out = apply_edits(dtext, &docact.edits[0].1);
    assert!(out.starts_with("<#--\n  说明 `card`"), "{out}");
    assert!(out.contains("@param title "), "{out}");

    // Selection refactorings are offered for a partial selection only.
    let stext = "hello world";
    let sd = doc_at("/ca1/pages/sel.ftl", stext);
    let sel = EditorRange::new(Position { line: 0, character: 0 }, Position { line: 0, character: 5 });
    let acts = p.code_actions(&sd, sel);
    assert!(
        acts.iter().any(|a| a.kind.as_deref() == Some("refactor") && !a.edits.is_empty()),
        "{:?}",
        acts.iter().map(|a| &a.title).collect::<Vec<_>>()
    );
    let whole = EditorRange::new(Position { line: 0, character: 0 }, position(stext, stext.len()));
    let acts = p.code_actions(&sd, whole);
    assert!(
        acts.iter().all(|a| a.kind.as_deref() != Some("refactor")),
        "whole-document selection produced refactor actions: {:?}",
        acts.iter().map(|a| &a.title).collect::<Vec<_>>()
    );
    let other = Document { path: "/ca1/a.txt".into(), language: "text".into(), version: 0, text: stext.into() };
    assert!(p.code_actions(&other, sel).is_empty());
}

#[test]
fn search_indexing_and_mcp_tools_work_through_providers() {
    let mock = MockHost::install().with_capabilities(&["project.read"]);
    mock.set_project_root(Some("/srch"));
    mock.add_file(
        "/srch/macros/ui.ftl",
        "<#macro box(w)>hi</#macro>\n<#function fmt(v)><#return v></#function>",
    );
    mock.add_file(
        "/srch/templates/index.ftl",
        "<#import \"../macros/ui.ftl\" as u>\n<@u.box/>\n${u.fmt(1)}",
    );
    mock.add_file("/srch/pages/page.ftl", "<#include \"../macros/ui.ftl\">");
    mock.add_file(
        "/srch/symbols.ftl",
        "<#macro box(w)>hi</#macro>\n<#function fmt(v)><#return v></#function>\n<#assign count = 1>\n<#import \"macros/ui.ftl\" as u>\n",
    );
    let mut p = FreeMarker;
    let inv = mock.invocation();

    // Search Everywhere provider.
    let page = p.search("freemarker", "box", 10, &inv).unwrap();
    let hit = page
        .items
        .iter()
        .find(|i| i.description.as_deref() == Some("macros/ui.ftl"))
        .unwrap_or_else(|| panic!("macro hit missing: {:?}", page.items));
    assert!(hit.title.starts_with("box"));
    match &hit.target {
        SearchTarget::Location(loc) => assert_eq!(loc.path, "/srch/macros/ui.ftl"),
        _ => panic!("expected location target"),
    }
    let page = p.search("freemarker", "u.box", 10, &inv).unwrap();
    assert!(page.items.iter().any(|i| i.title.starts_with("box")), "{:?}", page.items);
    let page = p.search("freemarker", "index", 10, &inv).unwrap();
    assert!(page.items.iter().any(|i| i.id == "template:templates/index.ftl"));
    let page = p.search("freemarker", "", 1, &inv).unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.has_more);

    // Document indexer.
    let idoc = IndexDocument {
        path: "/srch/macros/ui.ftl".into(),
        text: "<#macro box(w)>hi</#macro>\n<#function fmt(v)><#return v></#function>\n<#assign count = 1>\n".into(),
        symbols: Vec::new(),
    };
    let edges = p.index(&idoc);
    assert!(edges.definitions.iter().any(|a| a.key == index_key("macro", "box")));
    assert!(edges.definitions.iter().any(|a| a.key == index_key("function", "fmt")));
    assert!(edges.definitions.iter().any(|a| a.key == index_key("var", "count")));
    assert!(edges
        .definitions
        .iter()
        .any(|a| a.key == "freemarker:lib:/srch/macros/ui.ftl#macro:box#"));
    assert!(edges
        .definitions
        .iter()
        .any(|a| a.key == "freemarker:lib:/srch/macros/ui.ftl#function:fmt#"));
    let box_def = edges.definitions.iter().find(|a| a.key == index_key("macro", "box")).unwrap();
    assert_eq!(box_def.range, EditorRange::new(Position { line: 0, character: 8 }, Position { line: 0, character: 11 }));
    assert!(edges.aliases.is_empty());

    let cdoc = IndexDocument {
        path: "/srch/templates/call.ftl".into(),
        text: "<#import \"../macros/ui.ftl\" as u>\n<@u.box/>\n${u.fmt(1)}\n<#macro localM>x</#macro>\n<@localM/>\n".into(),
        symbols: Vec::new(),
    };
    let edges = p.index(&cdoc);
    assert!(edges.definitions.iter().any(|a| a.key == index_key("macro", "localM")));
    let ns_box = "freemarker:ns:/srch/templates/call.ftl:u.#macro:box#";
    let ns_fmt = "freemarker:ns:/srch/templates/call.ftl:u.#function:fmt#";
    assert!(edges.references.iter().any(|a| a.key == ns_box));
    assert!(edges.references.iter().any(|a| a.key == ns_fmt));
    assert!(edges.markers.iter().any(|a| a.key == ns_box));
    assert!(edges.references.iter().any(|a| a.key == index_key("macro", "localM")));
    assert!(edges.markers.iter().any(|a| a.key == index_key("macro", "localM")));
    assert!(!edges.references.iter().any(|a| a.key == index_key("function", "fmt")));
    assert_eq!(edges.aliases.len(), 1);
    assert_eq!(edges.aliases[0].prefix, "freemarker:ns:/srch/templates/call.ftl:u.#");
    assert_eq!(edges.aliases[0].target, "freemarker:lib:/srch/macros/ui.ftl#");
    // Simulate the host's alias resolution: the namespaced key must map onto
    // the file-scoped definition key emitted above.
    let (prefix, suffix) = ns_box.split_once('#').unwrap();
    assert_eq!(format!("{prefix}#"), edges.aliases[0].prefix);
    let resolved = format!("{}{suffix}", edges.aliases[0].target);
    assert_eq!(resolved, "freemarker:lib:/srch/macros/ui.ftl#macro:box#");

    // MCP tools.
    let out = p.call("list_project_macros", "{\"query\":\"box\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let macros = v["macros"].as_array().unwrap();
    let ui_box = macros
        .iter()
        .find(|m| m["file"] == "macros/ui.ftl")
        .unwrap_or_else(|| panic!("ui.ftl macro missing: {macros:?}"));
    assert_eq!(ui_box["name"], "box");
    assert_eq!(ui_box["kind"], "macro");
    assert_eq!(ui_box["line"], 0);

    let out = p.call("tool/list_project_macros", "{\"limit\":1}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["macros"].as_array().unwrap().len(), 1);
    let out = p.call("list_project_macros", "", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["macros"].as_array().unwrap().len(), 4);
    assert!(matches!(p.call("list_project_macros", "not json", &inv), Err(Error::Invalid(ref m)) if m == "invalid JSON arguments"));
    assert!(matches!(p.call("bogus_tool", "{}", &inv), Err(Error::NotFound(ref m)) if m.contains("unknown MCP tool")));

    let out = p.call("get_template_symbols", "{\"path\":\"symbols.ftl\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let syms = v["symbols"].as_array().unwrap();
    assert_eq!(v["path"], "/srch/symbols.ftl");
    assert!(syms.iter().any(|s| s["name"] == "box"
        && s["kind"] == "macro"
        && s["signature"].as_str().is_some_and(|sig| sig.contains("box(w)"))));
    assert!(syms.iter().any(|s| s["name"] == "fmt" && s["kind"] == "function"));
    assert!(syms.iter().any(|s| s["name"] == "count" && s["kind"] == "assign"));
    assert!(syms.iter().any(|s| s["name"] == "macros/ui.ftl" && s["kind"] == "import"));
    assert!(p.call("get_template_symbols", "{\"path\":\"missing.ftl\"}", &inv).is_err());

    let out = p.call("validate_template", "{\"text\":\"<#if x>\",\"path\":\"bad.ftl\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let diags = v["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["code"] == "unclosed-block"
            && d["severity"] == "error"
            && d["message"].as_str().is_some_and(|m| m.contains("未闭合"))),
        "{:?}",
        diags
    );

    let out = p.call("resolve_import", "{\"from\":\"pages/page.ftl\",\"import\":\"../macros/ui.ftl\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["exists"], true);
    assert_eq!(v["resolved"], "/srch/macros/ui.ftl");
    let out = p.call("resolve_import", "{\"from\":\"pages/page.ftl\",\"import\":\"nope.ftl\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["exists"], false);
    assert!(v["resolved"].is_null());

    let out = p.call("explain_diagnostic", "{\"code\":\"xss\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["code"], "xss");
    assert!(v["explanation"].as_str().unwrap().contains("输出转义"), "{v}");
    let out = p.call("explain_diagnostic", "{\"code\":\"unknown-zzz\"}", &inv).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["explanation"].as_str().unwrap().contains("FreeMarker"));
}

// ---- Views, project pane, commit checks and commands --------------------------------

#[test]
fn views_project_pane_and_reference_web_tab() {
    let mock = MockHost::install().with_capabilities(&[
        "project.read",
        "events",
        "editor.read",
        "editor.write",
    ]);
    mock.set_project_root(Some("/views"));
    mock.add_file("/views/index.ftl", "<#include \"a.ftl\">");
    mock.add_file("/views/a.ftl", "<p>a</p>");
    mock.add_file("/views/unused.ftl", "<p>unused</p>");
    mock.add_file("/views/cyc1.ftl", "<#include \"cyc2.ftl\">");
    mock.add_file("/views/cyc2.ftl", "<#include \"cyc1.ftl\">");
    let mut p = FreeMarker;
    let inv = mock.invocation();

    let view = Views::render(&mut p, VIEW_EXPLORER, None, &inv).unwrap();
    let Body::Tree(items) = &view.body else { panic!("expected explorer tree") };
    assert!(items.iter().any(|i| i.key == "root" && i.label.contains("模板依赖")), "{items:?}");
    assert!(items.iter().any(|i| i.key == "unused" && i.detail.as_deref() == Some("1")));
    assert!(items.iter().any(|i| i.key == "cycles" && i.detail.as_deref() == Some("1")));
    assert!(items.iter().any(|i| i.key == "unused" && i.label == "未使用的模板" && i.parent.as_deref() == Some("root")));
    assert!(items.iter().any(|i| i.parent.as_deref() == Some("unused") && i.label == "unused.ftl"));
    assert!(items.iter().any(|i| i.key == "cycles" && i.label == "循环依赖" && i.parent.as_deref() == Some("root")));
    assert!(items.iter().any(|i| i.parent.as_deref() == Some("cycles") && i.label.contains("cyc1.ftl")));
    assert!(view.status.as_deref().unwrap().contains("5 个模板"), "{:?}", view.status);
    assert!(view.toolbar.iter().any(|b| b.id == "refresh"));

    mock.set_setting("language", "\"en\"");
    let view = Views::render(&mut p, VIEW_EXPLORER, None, &inv).unwrap();
    assert!(view.status.as_deref().unwrap().contains("5 templates"), "{:?}", view.status);
    assert!(matches!(&view.body, Body::Tree(items) if items.iter().any(|i| i.label == "Unused templates")));
    mock.set_setting("language", "\"zh\"");

    Views::handle(&mut p, VIEW_EXPLORER, ViewEvent::Button("refresh".into()), &inv).unwrap();
    assert!(mock.refreshed_views().iter().any(|v| v == VIEW_EXPLORER));
    Views::handle(&mut p, VIEW_EXPLORER, ViewEvent::Activate("file:0".into()), &inv).unwrap();
    assert!(mock.opened_locations().iter().any(|(p, l, c)| p.ends_with("/a.ftl") && *l == 0 && *c == 0));

    let rv = Views::render(&mut p, VIEW_REFERENCE, None, &inv).unwrap();
    assert!(matches!(&rv.body, Body::Html(html) if html.contains("FreeMarker")));
    assert!(rv.toolbar.iter().any(|b| b.id == "open-tab"));
    assert!(rv.toolbar.iter().any(|b| b.id == "insert-example"));
    Views::handle(&mut p, VIEW_REFERENCE, ViewEvent::Button("open-tab".into()), &inv).unwrap();
    assert!(mock.web_tabs().contains_key(&(VIEW_REFERENCE.to_string(), "reference".to_string())));

    mock.open_editor("/views/new.ftl", "freemarker", "", &[]);
    Views::handle(&mut p, VIEW_REFERENCE, ViewEvent::Button("insert-example".into()), &inv).unwrap();
    assert!(mock.editor_text().starts_with("<#-- FreeMarker example -->"), "{}", mock.editor_text());
    let fallback = Views::render(&mut p, "unknown-view", None, &inv).unwrap();
    assert!(matches!(fallback.body, Body::Message(ref m) if m == "FreeMarker"));

    // Native project pane groups unused templates into a virtual folder.
    let parent = NativeNode {
        id: "root".into(),
        path: "/views".into(),
        label: "views".into(),
        kind: NodeKind::Directory,
    };
    let children = vec![
        NativeNode { id: "f1".into(), path: "/views/unused.ftl".into(), label: "unused.ftl".into(), kind: NodeKind::File },
        NativeNode { id: "f2".into(), path: "/views/a.ftl".into(), label: "a.ftl".into(), kind: NodeKind::File },
        NativeNode { id: "d1".into(), path: "/views/sub".into(), label: "sub".into(), kind: NodeKind::Directory },
    ];
    let nodes = p.modify_children(PROJECT_PANE, &parent, &children, "{}", &inv).unwrap();
    assert_eq!(
        nodes[0].kind,
        ProjectionKind::VirtualFolder { label: "未使用模板 (1)".into(), icon: Some("folder".into()) }
    );
    assert_eq!(nodes[0].id, "__fm_unused");
    assert_eq!(nodes[1].parent.as_deref(), Some("__fm_unused"));
    assert!(nodes[2].parent.is_none());
    assert!(nodes[3].parent.is_none());
    assert_eq!(nodes.len(), 4);
    assert!(p.modify_children("other-pane", &parent, &children, "{}", &inv).is_none());
}

#[test]
fn commit_checks_report_and_prefix_advisory_problems() {
    let mock = MockHost::install().with_capabilities(&["project.read", "vcs.read"]);
    mock.set_project_root(Some("/commitd"));
    let bad_text = "<#include \"nope.ftl\">\n<#if x>";
    mock.add_file("/commitd/pages/t.ftl", bad_text);
    mock.add_file("/commitd/pages/user.ftl", "<#include \"t.ftl\">\n");
    mock.add_file("/commitd/pages/good.ftl", "<p>ok</p>");
    let mut p = FreeMarker;
    let inv = mock.invocation();
    let project = openidea_plugin::host::project_of("/commitd/pages/t.ftl").unwrap();
    let ws = Workspace::load(&project, 100);

    let zh = commit_template_problems(&project, &ws, "/commitd/pages/t.ftl", bad_text, Lang::Zh, false);
    assert!(zh.len() >= 2, "{:?}", zh);
    assert!(zh.iter().all(|p| !p.message.starts_with("警告（仅提示）")));
    let zh_warn = commit_template_problems(&project, &ws, "/commitd/pages/t.ftl", bad_text, Lang::Zh, true);
    assert!(zh_warn.iter().all(|p| p.message.starts_with("警告（仅提示）: ")), "{:?}", zh_warn);
    let en = commit_template_problems(&project, &ws, "/commitd/pages/t.ftl", bad_text, Lang::En, false);
    assert!(
        en.iter().any(|p| p.message.starts_with("Unclosed block directive")),
        "{:?}",
        en
    );
    let en_warn = commit_template_problems(&project, &ws, "/commitd/pages/t.ftl", bad_text, Lang::En, true);
    assert!(en_warn.iter().all(|p| p.message.starts_with("Warning (advisory): ")), "{:?}", en_warn);
    let clean = commit_template_problems(&project, &ws, "/commitd/pages/good.ftl", "<p>ok</p>", Lang::En, false);
    assert!(clean.is_empty(), "{:?}", clean);

    let change = CommitChange {
        repository: "/commitd".into(),
        path: "/commitd/pages/t.ftl".into(),
        old_path: None,
        status: "modified".into(),
        diff: None,
        truncated: false,
    };
    let draft = CommitDraft { revision: 1, message: "m".into(), amend: false, changes: vec![change.clone()] };
    let problems: Vec<CommitProblem> = p.check(COMMIT_CHECK_ID, &draft, &inv).unwrap();
    assert!(!problems.is_empty());
    assert!(
        problems
            .iter()
            .all(|p| p.location.as_ref().is_some_and(|l| l.path == "/commitd/pages/t.ftl")),
        "{:?}",
        problems
    );

    let mut deleted_change = change.clone();
    deleted_change.status = "deleted".into();
    let deleted = CommitDraft { revision: 2, message: String::new(), amend: false, changes: vec![deleted_change.clone()] };
    assert!(p.check(COMMIT_CHECK_ID, &deleted, &inv).unwrap().is_empty());

    let no_changes = CommitDraft { revision: 3, message: String::new(), amend: false, changes: Vec::new() };
    assert!(p.check(COMMIT_CHECK_ID, &no_changes, &inv).unwrap().is_empty());

    // Commit draft host helpers use the same `CommitDraft` type.
    mock.set_commit_draft(Some(draft.clone()));
    assert_eq!(mock.commit_draft().unwrap().revision, 1);
    mock.edit_commit_message("edited");
    assert_eq!(mock.commit_draft().unwrap().message, "edited");
    assert_eq!(mock.commit_draft().unwrap().revision, 2);
    mock.set_commit_draft(None);
    assert!(mock.commit_draft().is_none());
}

#[test]
fn action_commands_cover_navigation_refactors_create_rename_and_errors() {
    let mock = MockHost::install().with_capabilities(&[
        "project.read",
        "project.write",
        "editor.read",
        "editor.write",
        "events",
    ]);
    mock.set_project_root(Some("/cmd"));
    mock.add_file("/cmd/pages/move.ftl", "<#macro moved>hi</#macro>");
    mock.add_file("/cmd/pages/other.ftl", "<#include \"move.ftl\">\n");
    let mut p = FreeMarker;
    let inv = mock.invocation();

    // Errors without an editor / project / argument.
    assert!(matches!(p.run_command("format", &inv, None), Err(Error::Invalid(ref m)) if m == "no active editor"));
    assert!(matches!(p.run_command("check", &inv, None), Err(Error::Invalid(ref m)) if m == "no active editor"));
    assert!(matches!(p.run_command("open-template", &inv, None), Err(Error::Invalid(ref m)) if m == "missing template path"));
    assert!(matches!(p.run_command("create-template", &inv, None), Err(Error::Invalid(ref m)) if m == "missing template path"));
    assert!(matches!(p.run_command("rename-template", &inv, None), Err(Error::Invalid(ref m)) if m == "missing new template path"));
    assert!(matches!(p.run_command("go-to-declaration", &inv, Some("not json")), Err(Error::Invalid(ref m)) if m == "invalid declaration target"));
    assert!(matches!(p.run_command("bogus", &inv, None), Err(Error::NotFound(ref m)) if m == "unknown command bogus"));

    // format + check
    mock.open_editor("/cmd/pages/page.ftl", "freemarker", "<#macro m>\n<p>x</p>\n</#macro>", &[]);
    p.run_command("format", &inv, None).unwrap();
    assert!(mock.editor_text().contains("<p>x</p>"));
    mock.open_editor("/cmd/pages/bad.ftl", "freemarker", "<#if x>", &[]);
    let out = p.run_command("check", &inv, None).unwrap().unwrap();
    assert!(out.starts_with("FreeMarker:"), "{out}");
    assert!(out.contains("问题") || out.contains("no problems"));

    // wrap-selection (JSON argument)
    mock.open_editor("/cmd/pages/wrap.ftl", "freemarker", "<p>hi</p>", &[(0, 0, 0, 9)]);
    let out = p.run_command("wrap-selection", &inv, Some("{\"kind\":\"if\"}")).unwrap().unwrap();
    assert!(mock.editor_text().starts_with("<#if "), "{}", mock.editor_text());
    assert!(mock.editor_text().contains("<p>hi</p>"));
    assert!(out.contains("<#if"), "{out}");
    mock.open_editor("/cmd/pages/empty.ftl", "freemarker", "   ", &[(0, 0, 0, 3)]);
    assert!(matches!(p.run_command("wrap-selection", &inv, None), Err(Error::Invalid(ref m)) if m == "cannot wrap selection"));

    // extract-assign (JSON name)
    mock.open_editor("/cmd/pages/assign.ftl", "freemarker", "1 + 2", &[(0, 0, 0, 5)]);
    assert!(p.run_command("extract-assign", &inv, Some("{\"name\":\"total\"}")).unwrap().is_none());
    assert_eq!(mock.editor_text(), "<#assign total = 1 + 2>\ntotal");
    mock.open_editor("/cmd/pages/assign.ftl", "freemarker", "1 + 2", &[(0, 0, 0, 5)]);
    assert!(matches!(p.run_command("extract-assign", &inv, Some("{\"name\":\"1bad\"}")), Err(Error::Invalid(ref m)) if m == "invalid variable name"));

    // extract-macro
    mock.open_editor("/cmd/pages/macro.ftl", "freemarker", "<p>hello</p>", &[(0, 0, 0, 12)]);
    assert!(p.run_command("extract-macro", &inv, Some("{\"name\":\"greet\"}")).unwrap().is_none());
    assert!(mock.editor_text().contains("<@greet />"), "{}", mock.editor_text());
    assert!(mock.editor_text().contains("<#macro greet>"), "{}", mock.editor_text());
    mock.open_editor("/cmd/pages/macro.ftl", "freemarker", "<p>hello</p>", &[(0, 0, 0, 12)]);
    assert!(matches!(p.run_command("extract-macro", &inv, Some("{\"name\":\"1bad\"}")), Err(Error::Invalid(ref m)) if m == "invalid macro name"));

    // inline
    mock.open_editor("/cmd/pages/inline.ftl", "freemarker", "<#assign x = 1>\n<p>${x}</p>", &[(0, 3, 0, 3)]);
    let out = p.run_command("inline", &inv, None).unwrap().unwrap();
    assert_eq!(out, "x");
    assert_eq!(mock.editor_text(), "<p>${1}</p>");
    mock.open_editor("/cmd/pages/inline.ftl", "freemarker", "<p>none</p>", &[(0, 0, 0, 0)]);
    assert!(matches!(p.run_command("inline", &inv, None), Err(Error::Invalid(ref m)) if m == "no inlineable assignment"));

    // convert-include-import
    mock.open_editor("/cmd/pages/conv.ftl", "freemarker", "<#include \"a.ftl\">", &[(0, 5, 0, 5)]);
    let out = p.run_command("convert-include-import", &inv, None).unwrap().unwrap();
    assert_eq!(mock.editor_text(), "<#import \"a.ftl\" as a>");
    assert!(out.contains("import"), "{out}");
    mock.open_editor("/cmd/pages/conv.ftl", "freemarker", "<p>none</p>", &[(0, 0, 0, 0)]);
    assert!(matches!(p.run_command("convert-include-import", &inv, None), Err(Error::Invalid(ref m)) if m == "no include/import tag under caret"));

    // generate-doc-comment
    mock.open_editor("/cmd/pages/doc.ftl", "freemarker", "<#macro box a></#macro>", &[(0, 4, 0, 4)]);
    let out = p.run_command("generate-doc-comment", &inv, None).unwrap().unwrap();
    assert!(out.contains("box"), "{out}");
    assert!(mock.editor_text().starts_with("<#--\n  说明 `box`"), "{}", mock.editor_text());
    mock.open_editor("/cmd/pages/doc.ftl", "freemarker", "<p>none</p>", &[(0, 0, 0, 0)]);
    assert!(matches!(p.run_command("generate-doc-comment", &inv, None), Err(Error::Invalid(ref m)) if m == "no macro or function declaration"));

    // open-docs + insert-example
    p.run_command("open-docs", &inv, None).unwrap();
    assert!(mock.web_tabs().contains_key(&(VIEW_REFERENCE.to_string(), "reference".to_string())));
    mock.open_editor("/cmd/pages/ex.ftl", "freemarker", "", &[(0, 0, 0, 0)]);
    p.run_command("insert-example", &inv, Some("list")).unwrap();
    assert!(mock.editor_text().contains("<#list"), "{}", mock.editor_text());
    mock.open_editor("/cmd/pages/ex.ftl", "freemarker", "", &[(0, 0, 0, 0)]);
    p.run_command("insert-example", &inv, Some("bogus")).unwrap();
    assert!(mock.editor_text().contains("<#if condition>"), "{}", mock.editor_text());

    // create-template
    mock.open_editor("/cmd/pages/base.ftl", "freemarker", "", &[(0, 0, 0, 0)]);
    let abs = p
        .run_command("create-template", &inv, Some("{\"path\":\"sub/created.ftl\"}"))
        .unwrap()
        .unwrap();
    assert_eq!(abs, "/cmd/pages/sub/created.ftl");
    assert_eq!(mock_read("/cmd/pages/sub/created.ftl"), "<#-- created -->\n");
    assert!(matches!(p.run_command("create-template", &inv, Some("{\"path\":\"sub/created.ftl\"}")), Err(Error::Invalid(ref m)) if m == "template already exists"));

    // extract-macro-file
    mock.open_editor(
        "/cmd/pages/defs.ftl",
        "freemarker",
        "<#ftl>\n<#macro one a>hi</#macro>\n<p>x</p>",
        &[(1, 3, 1, 3)],
    );
    let abs = p
        .run_command("extract-macro-file", &inv, Some("{\"name\":\"one\"}"))
        .unwrap()
        .unwrap();
    assert_eq!(abs, "/cmd/pages/one.ftl");
    assert_eq!(mock_read("/cmd/pages/one.ftl"), "<#macro one a>hi</#macro>\n");
    assert!(
        mock.editor_text().contains("<#import \"one.ftl\" as one>"),
        "{}",
        mock.editor_text()
    );
    assert!(mock.editor_text().contains("<p>x</p>"));
    assert!(matches!(p.run_command("extract-macro-file", &inv, None), Err(Error::Invalid(ref m)) if m == "missing macro name"));
    assert!(matches!(p.run_command("extract-macro-file", &inv, Some("{\"name\":\"nope\"}")), Err(Error::Invalid(ref m)) if m == "macro not found"));

    // rename-template (writes the new file and rewrites references)
    mock.open_editor("/cmd/pages/move.ftl", "freemarker", "<#macro moved>hi</#macro>", &[]);
    let out = p
        .run_command("rename-template", &inv, Some("{\"newPath\":\"sub/moved.ftl\"}"))
        .unwrap()
        .unwrap();
    assert_eq!(mock_read("/cmd/pages/sub/moved.ftl"), "<#macro moved>hi</#macro>");
    assert_eq!(mock_read("/cmd/pages/other.ftl"), "<#include \"sub/moved.ftl\">\n");
    assert!(out.contains("已重命名模板") && out.contains("动态路径"), "{out}");

    // go-to-declaration valid path opens location.
    let arg = serde_json::json!({ "path": "/cmd/pages/move.ftl", "line": 0, "character": 12 }).to_string();
    p.run_command("go-to-declaration", &inv, Some(&arg)).unwrap();
    assert!(
        mock.revealed_ranges()
            .iter()
            .any(|r| r.start.line == 0 && r.start.character == 12),
        "{:?}",
        mock.revealed_ranges()
    );
    let arg = serde_json::json!({ "path": "/cmd/pages/other.ftl", "line": 0, "character": 4 }).to_string();
    p.run_command("go-to-declaration", &inv, Some(&arg)).unwrap();
    assert_eq!(mock.editor_text(), "<#include \"sub/moved.ftl\">\n");
}

// ---- Metadata consistency -----------------------------------------------------------

fn read_meta(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn metadata_manifest_settings_snippets_and_mcp_are_consistent() {
    let manifest = read_meta("plugin.toml");
    let cargo = read_meta("Cargo.toml");
    assert!(cargo.contains("version = \"0.12.0\""));
    assert!(manifest.contains("id = \"sengitwang.freemarker\""));
    assert!(manifest.contains("version = \"0.12.0\""));
    assert!(manifest.contains("engines.openidea = \"^1.26\""));
    assert!(manifest.contains("wasm = \"dist/plugin.wasm\""));
    assert!(manifest.contains("required = [\"project.read\", \"editor.read\", \"events\"]"));
    assert!(manifest.contains("optional = [\"project.write\", \"editor.write\", \"vcs.read\"]"));
    assert!(manifest.contains("\\n\\n中文：FreeMarker 模板语言编辑器支持"), "bilingual description");
    assert!(manifest.contains("0.12.0: 41 enhancements") && manifest.contains("0.12.0（中文）：41 项增强"), "bilingual change notes");
    assert!(manifest.contains("0.11.0: editor actions") && manifest.contains("0.11.0（中文）"));
    assert!(manifest.contains("0.4.0: rename") && manifest.contains("0.4.0（中文）"));

    let command_ids = [
        "open-template", "go-to-declaration", "format", "check", "wrap-selection",
        "extract-assign", "extract-macro", "inline", "convert-include-import", "rename-template",
        "create-template", "extract-macro-file", "generate-doc-comment", "open-docs", "insert-example",
    ];
    assert_eq!(manifest.matches("[[contributes.commands]]").count(), command_ids.len());
    for id in command_ids {
        assert!(manifest.contains(&format!("id = \"{id}\"")), "missing command {id}");
    }
    assert_eq!(manifest.matches("[[contributes.settings.pages]]").count(), 3);
    assert_eq!(manifest.matches("[[contributes.settings.pages.actions]]").count(), 3);
    assert_eq!(manifest.matches("[[contributes.menus]]").count(), 13);
    assert_eq!(manifest.matches("[[contributes.keymaps]]").count(), 5);
    assert_eq!(manifest.matches("[[contributes.views]]").count(), 2);
    assert_eq!(manifest.matches("[[contributes.projectViewPanes]]").count(), 1);
    assert_eq!(manifest.matches("[[contributes.commitChecks]]").count(), 1);
    assert_eq!(manifest.matches("[[contributes.searchCategories]]").count(), 1);
    assert_eq!(manifest.matches("[[contributes.documentIndexers]]").count(), 1);
    assert_eq!(manifest.matches("[[contributes.snippets]]").count(), 1);
    assert_eq!(manifest.matches("[[contributes.mcpTools]]").count(), 5);
    assert!(manifest.contains("filenames = [\"*.ftl.html\""));
    assert!(manifest.contains("extensions = [\"ftl\", \"ftlh\", \"ftlx\"]"));

    let kinds_line = manifest
        .lines()
        .find(|l| l.trim_start().starts_with("kinds = "))
        .expect("provider kinds");
    let provider_kinds = [
        "completion", "inline-completion", "hover", "rendered-doc", "definition", "implementation",
        "type-definition", "hover-actions", "document-highlights", "formatting", "diagnostics",
        "code-actions", "selection-ranges", "colors", "document-symbols", "gutter-actions",
        "injections", "signature-help", "inlay-hints", "document-links", "code-lenses",
        "line-markers", "semantic-tokens", "rename", "syntax-decorations",
    ];
    assert_eq!(kinds_line.matches('"').count() / 2, provider_kinds.len());
    for kind in provider_kinds {
        assert!(kinds_line.contains(&format!("\"{kind}\"")), "missing provider kind {kind}");
    }

    // Settings pages: each schema is valid JSON and keys are unique.
    let mut keys: Vec<String> = Vec::new();
    for page in ["settings/formatter.json", "settings/diagnostics.json", "settings/appearance.json"] {
        let schema: serde_json::Value = serde_json::from_str(&read_meta(page)).unwrap();
        let props = schema["properties"].as_object().unwrap_or_else(|| panic!("{page}: no properties"));
        for (key, prop) in props {
            assert!(!keys.contains(key), "duplicate setting key {key}");
            keys.push(key.clone());
            assert!(prop["type"].as_str().is_some(), "{key}: missing type");
            assert!(prop.get("title").is_some(), "{key}: missing title");
            let desc = prop["description"].as_str().unwrap_or_else(|| panic!("{key}: missing description"));
            assert!(desc.contains(" | "), "{key}: non-bilingual description");
        }
    }
    keys.sort();
    let mut expected_keys: Vec<String> = SETTING_KEYS.iter().map(|s| (*s).to_string()).collect();
    expected_keys.sort();
    assert_eq!(keys, expected_keys);
    assert_eq!(keys.len(), 17);

    // Snippets: 26 entries, each with prefix/body/bilingual description.
    let snippets: serde_json::Value = serde_json::from_str(&read_meta("snippets.json")).unwrap();
    let snips = snippets.as_object().unwrap();
    assert_eq!(snips.len(), 26);
    for key in ["if", "macro", "function", "doc-macro", "list-sep", "visit", "fallback", "noautoesc", "noparse"] {
        assert!(snips.contains_key(key), "missing snippet {key}");
    }
    for (name, snip) in snips {
        assert!(snip["prefix"].as_array().is_some_and(|a| !a.is_empty()), "{name}: prefix");
        assert!(snip["body"].as_array().is_some_and(|a| !a.is_empty()), "{name}: body");
        let desc = snip["description"].as_str().unwrap_or_default();
        assert!(desc.contains(" / "), "{name}: bilingual snippet description");
    }

    // MCP schemas: self-contained object schemas with no external refs.
    let mcp_files = [
        ("list_project_macros", vec!["query", "limit"]),
        ("get_template_symbols", vec!["path"]),
        ("validate_template", vec!["path", "text"]),
        ("resolve_import", vec!["from", "import", "path"]),
        ("explain_diagnostic", vec!["code"]),
    ];
    for (name, props_expected) in mcp_files {
        let rel = format!("mcp/{name}.json");
        let schema: serde_json::Value = serde_json::from_str(&read_meta(&rel)).unwrap();
        assert_eq!(schema["type"], "object", "{name}");
        assert_eq!(schema["additionalProperties"], false, "{name}");
        let props = schema["properties"].as_object().unwrap_or_else(|| panic!("{name}: no properties"));
        for prop in &props_expected {
            assert!(props.contains_key(*prop), "{name}: missing property {prop}");
        }
        let raw = schema.to_string();
        assert!(!raw.contains("$ref") && !raw.contains("http://") && !raw.contains("https://"), "{name}: external ref");
        assert!(manifest.contains(&format!("inputSchema = \"{rel}\"")), "manifest does not reference {rel}");
    }

    // Artifact files referenced by the manifest exist.
    for rel in [
        "icon.svg",
        "languages/freemarker.toml",
        "snippets.json",
        "settings/formatter.json",
        "settings/diagnostics.json",
        "settings/appearance.json",
        "dist/plugin.wasm",
    ] {
        let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        assert!(full.is_file(), "missing artifact {rel}");
    }
    let lang = read_meta("languages/freemarker.toml");
    assert!(lang.contains("id = \"freemarker\"") && lang.contains("extensions"));
}
