#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Bilingual documentation and the offline reference manual -------------------------

fn en_directive(base: &str) -> Option<&'static str> {
    Some(match base {
        "if" => "**`<#if condition>` … `</#if>`**\n\nOutputs the block when the condition is true. Optional `<#elseif condition>` and `<#else>` branches follow.",
        "elseif" => "**`<#elseif condition>`**\n\nEvaluates another condition when earlier branches were false.",
        "else" => "**`<#else>`**\n\nFallback branch when no preceding condition was true.",
        "list" => "**`<#list sequence as item>` … `</#list>`**\n\nIterates a sequence or collection. `as item, index` also exposes the 1-based counter; `<#sep>` prints separators and `<#break>` ends the loop.",
        "sep" => "**`<#sep>` … `</#sep>`**\n\nInside `<#list>`, outputs its body between iterations (not after the last one).",
        "macro" => "**`<#macro name(param1, param2)>` … `</#macro>`**\n\nDeclares a custom directive called as `<@name param1=... />` or with nested content `<@name>…</@name>` that the macro renders with `<#nested>`.",
        "function" => "**`<#function name(args)>` … `</#function>`**\n\nDeclares a function returning a value with `<#return value>`, called in expressions as `${name(args)}`.",
        "assign" => "**`<#assign name = expression>`**\n\nCreates or replaces a variable in the current namespace. Block form `<#assign name>…</#assign>` captures output.",
        "global" => "**`<#global name = expression>`**\n\nLike `assign`, but visible from every namespace.",
        "local" => "**`<#local name = expression>`**\n\nCreates a local variable inside a macro or function.",
        "include" => "**`<#include \"path.ftl\">`**\n\nRenders another template in place.",
        "import" => "**`<#import \"lib.ftl\" as ns>`**\n\nImports another template as a namespace; access its macros and variables as `ns.macroName` / `ns.var`.",
        "namespace" => "**`<#namespace name = \"lib.ftl\">`**\n\nCreates a new namespace from a template.",
        "nested" => "**`<#nested>`**\n\nInside a macro, renders the nested content passed by the caller.",
        "return" => "**`<#return value>`**\n\nReturns from a `<#function>` (or macro); omit the value to return nothing.",
        "break" => "**`<#break>`**\n\nLeaves the current `<#list>` iteration.",
        "continue" => "**`<#continue>`**\n\nSkips to the next iteration of the current loop.",
        "compress" => "**`<#compress>` … `</#compress>`**\n\nRemoves redundant whitespace and line breaks from the block output.",
        "attempt" => "**`<#attempt>` … `<#recover>` … `</#attempt>`**\n\nError handling: runs `<#recover>` if the attempted block throws.",
        "recover" => "**`<#recover>`**\n\nBranch of `<#attempt>` executed after an error.",
        "switch" => "**`<#switch value>` … `<#case v>` … `<#default>` … `</#switch>`**\n\nMulti-way branch.",
        "case" => "**`<#case value>`**\n\nOne branch of `<#switch>`.",
        "default" => "**`<#default>`**\n\nBranch of `<#switch>` used when no case matched.",
        "setting" => "**`<#setting name=value>`**\n\nSets template settings such as `locale`, `number_format` or `boolean_format`.",
        "ftl" => "**`<#ftl output_format=\"HTML\">`**\n\nTemplate header settings: `output_format`, `encoding`, `auto_esc`, `version` and so on.",
        "outputFormat" => "**`<#outputFormat \"HTML\">`**\n\nChanges the output format for the following output.",
        "stop" => "**`<#stop reason>`**\n\nAborts template processing with an error message.",
        "flush" => "**`<#flush>`**\n\nFlushes the output buffer.",
        "escape" => "**`<#escape x as ...>` … `</#escape>`**\n\nEscapes every interpolation inside the block, e.g. `<#escape x as x?html>`.",
        "noescape" => "**`<#noescape>`**\n\nTemporarily disables escaping inside `<#escape>`.",
        "noparse" => "**`<#noparse>` … `</#noparse>`**\n\nOutputs the block literally without parsing FreeMarker syntax.",
        "items" => "**`<#items as item>` … `</#items>`**\n\nSegmented iteration block used inside `<#list>`.",
        "visit" => "**`<#visit node>`**\n\nRecursively visits an XML/node tree, calling a macro named after the node or `<#fallback>`.",
        "recurse" => "**`<#recurse node>`**\n\nContinues recursive visiting into the children of the node.",
        "fallback" => "**`<#fallback>`**\n\nFallback output when `<#visit>` finds no matching macro.",
        "t" | "lt" | "rt" | "nt" => "**`<#t>` / `<#lt>` / `<#rt>` / `<#nt>`**\n\nWhitespace trimming directives: `t` trims both sides, `lt`/`rt` the left/right, `nt` neither.",
        "autoesc" => "**`<#autoesc>` … `</#autoesc>`**\n\nEnables auto-escaping for the block according to the output format.",
        "noautoesc" => "**`<#noautoesc>` … `</#noautoesc>`**\n\nTemporarily disables auto-escaping.",
        _ => return None,
    })
}

fn en_builtin(name: &str) -> Option<&'static str> {
    Some(match name {
        "size" | "length" => "Number of elements in a sequence/hash or characters in a string (`length` is the legacy alias).",
        "upper_case" => "Converts the string to upper case.",
        "lower_case" => "Converts the string to lower case.",
        "cap_first" => "Upper-cases the first letter.",
        "uncap_first" => "Lower-cases the first letter.",
        "capitalize" => "Capitalises every word and lower-cases the rest.",
        "trim" => "Removes leading and trailing whitespace.",
        "chop_linebreak" => "Removes a trailing line break.",
        "left_pad" | "right_pad" => "Pads the string to a width with the given character (default space).",
        "ensure_starts_with" => "Prefixes the string when it does not already start with the given prefix.",
        "remove_beginning" | "remove_ending" => "Removes a prefix/suffix if present.",
        "default" | "!" => "Fallback value when the expression is missing.",
        "exists" | "??" => "Whether the variable exists.",
        "has_content" => "Checks that a value exists and is not empty.",
        "is_string" | "is_number" | "is_date" | "is_datetime" | "is_time" | "is_boolean" | "is_sequence" | "is_hash"
        | "is_method" | "is_macro" | "is_node" | "is_null" | "is_temporal" | "is_unknown_date_like" => "Type test returning a boolean.",
        "date" | "datetime" | "time" => "Converts the value to a date/datetime/time value.",
        "string" => "Formats the value as a string, optionally with a number or date/time format.",
        "number" => "Parses or formats a number with a numeric format pattern.",
        "boolean" => "Converts the value to a boolean, optionally with custom true/false strings.",
        "c" => "Computer (machine) format: numbers without grouping and booleans as true/false.",
        "tc" | "pc" => "Computer format for dates (with/without time zone).",
        "html" | "xhtml" | "xml" => "HTML/XML-escapes the string (deprecated in favour of auto-escaping).",
        "url" | "url_path" => "Percent-encodes the string for URLs / URL path segments.",
        "json_string" | "js_string" | "j_string" => "Escapes the string for JSON / JavaScript string literals.",
        "markup" | "no_esc" => "Marks the value as trusted markup so auto-escaping is bypassed.",
        "auto_esc" => "Whether auto-escaping is currently active for this value.",
        "api" | "has_api" => "Accesses a Java value through the FreeMarker API interface.",
        "keys" | "values" => "Keys or values of a hash.",
        "first" | "last" => "First or last element of a sequence.",
        "join" => "Joins a sequence of strings with a separator.",
        "sort" | "sort_by" | "group_by" | "unique" | "reverse" => "Sorts, groups, de-duplicates or reverses a sequence.",
        "take" | "drop" => "Takes or skips the first N sequence elements.",
        "sum" | "min" | "max" => "Aggregates sequence elements.",
        "then" | "switch" => "Functional chaining of the receiver value.",
        "seq_contains" | "seq_index_of" | "seq_last_index_of" => "Searches a sequence for a value / index.",
        "chunk" => "Splits a sequence into fixed-size chunks.",
        "filter" | "map" | "flatMap" => "Filters or transforms a sequence with a lambda.",
        "round" | "floor" | "ceil" | "abs" | "int" | "long" | "double" => "Numeric rounding or conversion.",
        "number_to_date" | "number_to_datetime" | "number_to_time" => "Converts a millisecond number to a date/time.",
        "index_of" | "last_index_of" | "substring" => "String search / extraction.",
        "split" => "Splits a string by a separator, optionally with regex flags.",
        "replace" => "Replaces occurrences; optional flags i/r/m/c/s/f control regex, first-only, and case matching.",
        "matches" => "Tests the string against a regex.",
        "starts_with" | "ends_with" | "contains" => "String prefix/suffix/substring tests.",
        "word_wrap" => "Wraps the string at a width.",
        "keep_after" | "keep_before" | "keep_after_last" | "keep_before_last" => "Keeps the part of the string after/before a separator.",
        "iso_utc" | "iso_utc_noloc" | "iso_local" | "utc" => "Formats/parses ISO 8601 date-times (with UTC/local adjustments).",
        "node_name" | "node_type" | "children" | "parent" | "ancestors" | "next_sibling" | "previous_sibling" | "root" => "XML node navigation.",
        "eval" | "interpret" | "new" => "Evaluates a string as a template/expression or constructs a Java object (high-risk; use only with trusted input).",
        _ => return None,
    })
}

/// Documentation markdown for a directive in the configured language.
pub(crate) fn directive_doc_lang(name: &str, lang: Lang) -> Option<String> {
    let base = name.strip_prefix("end").unwrap_or(name);
    match lang {
        Lang::Zh => directive_doc(name).map(str::to_string),
        Lang::En => en_directive(base).map(|s| s.to_string()),
    }
}

/// Documentation markdown for a built-in in the configured language.
pub(crate) fn builtin_doc_lang(name: &str, lang: Lang) -> Option<String> {
    match lang {
        Lang::Zh => builtin_doc(name).map(str::to_string),
        Lang::En => en_builtin(name).map(|s| format!("**`?{name}`** — {s}")),
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Render a small subset of the markdown used by the docs (bold, inline
/// code, paragraphs) into safe HTML for the offline reference page.
pub(crate) fn doc_markdown_to_html(md: &str) -> String {
    let mut out = String::new();
    for paragraph in md.split("\n\n") {
        out.push_str("<p>");
        let mut rest = paragraph;
        while !rest.is_empty() {
            if let Some(i) = rest.find("**") {
                out.push_str(&inline_code_or_text(&rest[..i]));
                rest = &rest[i + 2..];
                if let Some(j) = rest.find("**") {
                    out.push_str("<strong>");
                    out.push_str(&inline_code_or_text(&rest[..j]));
                    out.push_str("</strong>");
                    rest = &rest[j + 2..];
                    continue;
                }
            } else {
                out.push_str(&inline_code_or_text(rest));
                break;
            }
        }
        out.push_str("</p>");
    }
    out
}

fn inline_code_or_text(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        if let Some(i) = rest.find('`') {
            out.push_str(&html_escape(&rest[..i]).replace('\n', "<br>"));
            rest = &rest[i + 1..];
            if let Some(j) = rest.find('`') {
                out.push_str("<code>");
                out.push_str(&html_escape(&rest[..j]));
                out.push_str("</code>");
                rest = &rest[j + 1..];
                continue;
            }
        }
        out.push_str(&html_escape(rest).replace('\n', "<br>"));
        break;
    }
    out
}

/// The offline, self-contained bilingual FreeMarker reference manual shown in
/// the FreeMarker Reference view / Web Tab. No external scripts or network.
pub(crate) fn reference_html(lang: Lang) -> String {
    let zh = lang == Lang::Zh;
    let mut h = String::with_capacity(64 * 1024);
    h.push_str("<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    h.push_str(&format!("<title>{}</title>", if zh { "FreeMarker 参考手册" } else { "FreeMarker Reference Manual" }));
    h.push_str("<style>:root{color-scheme:light dark}body{font:14px/1.55 system-ui,sans-serif;margin:0;padding:16px 24px;max-width:1100px}h1{font-size:22px}h2{margin-top:28px;border-bottom:1px solid #8884;padding-bottom:4px}h3{font-size:15px;margin:18px 0 4px}code{font-family:ui-monospace,Consolas,monospace;background:#8881;padding:1px 4px;border-radius:3px}.entry{padding:6px 0;border-bottom:1px solid #8882}.entry strong{display:block}pre{background:#8881;padding:10px;border-radius:6px;overflow:auto}input{padding:6px 10px;width:320px;max-width:100%;margin-bottom:8px}.tag{font-size:11px;opacity:.65;margin-left:6px}</style></head><body>");
    h.push_str(&format!(
        "<h1>{}</h1><p>{}</p><input id=\"q\" placeholder=\"{}\" oninput=\"for(const e of document.querySelectorAll('.entry')){{const t=e.textContent.toLowerCase();e.style.display=t.includes(this.value.toLowerCase())?'':'none'}}\">",
        if zh { "FreeMarker 参考手册（离线）" } else { "FreeMarker Reference Manual (offline)" },
        if zh { "指令、内置函数、特殊变量与 <#ftl> 头部设置速查。完全离线，无网络请求。" } else { "Cheatsheet for directives, built-ins, special variables and the <#ftl> header. Fully offline, no network access." },
        if zh { "筛选…" } else { "Filter…" },
    ));
    h.push_str(&format!("<h2>{}</h2>", if zh { "指令" } else { "Directives" }));
    for name in DIRECTIVES.iter().filter(|n| !n.starts_with("end")) {
        let doc = directive_doc_lang(name, lang).unwrap_or_else(|| format!("`<#{name}>`"));
        h.push_str(&format!(
            "<div class=\"entry\" id=\"dir-{name}\"><span class=\"tag\">&lt;#{name}&gt;</span>{}</div>",
            doc_markdown_to_html(&doc)
        ));
    }
    h.push_str(&format!("<h2>{}</h2>", if zh { "内置函数" } else { "Built-ins" }));
    for name in BUILTINS {
        let doc = builtin_doc_lang(name, lang).unwrap_or_else(|| format!("`?{name}`"));
        h.push_str(&format!(
            "<div class=\"entry\" id=\"bi-{name}\"><span class=\"tag\">?{name}</span>{}</div>",
            doc_markdown_to_html(&doc)
        ));
    }
    h.push_str(&format!("<h2>{}</h2>", if zh { "特殊变量" } else { "Special variables" }));
    for (name, zh_doc, en_doc) in SPECIAL_VARS.iter() {
        h.push_str(&format!(
            "<div class=\"entry\"><span class=\"tag\">`{name}`</span><p>{}</p></div>",
            html_escape(if zh { zh_doc } else { en_doc })
        ));
    }
    h.push_str(&format!("<h2>&lt;#ftl&gt; {}</h2>", if zh { "头部设置" } else { "header settings" }));
    for attr in FTL_ATTRS {
        let desc = ftl_attr_doc(attr, lang);
        h.push_str(&format!(
            "<div class=\"entry\"><span class=\"tag\">{attr}</span><p>{}</p></div>",
            html_escape(&desc)
        ));
    }
    h.push_str(&format!("<h2>{}</h2>", if zh { "示例" } else { "Examples" }));
    let examples: &[(&str, &str)] = &[
        (
            if zh { "循环与分隔符" } else { "Loop with separator" },
            "<#list items as item>\n  ${item}<#sep>, </#sep>\n</#list>",
        ),
        (
            if zh { "带文档注释的宏" } else { "Macro with doc comment" },
            "<#--\n  Renders a card.\n  @param title card heading\n  @param body card body\n-->\n<#macro card title body=\"\">\n  <div class=\"card\"><h3>${title}</h3><p>${body}</p><div><#nested></div></div>\n</#macro>",
        ),
        (
            if zh { "导入并使用命名空间" } else { "Import and use a namespace" },
            "<#import \"macros/ui.ftl\" as ui>\n<@ui.card title=\"Hello\">Body</@ui.card>",
        ),
        (
            if zh { "异常处理" } else { "Error handling" },
            "<#attempt>\n  <#include \"partials/missing.ftl\">\n<#recover>\n  ${.error}\n</#attempt>",
        ),
        (
            if zh { "自动转义 HTML" } else { "Auto-escaped HTML" },
            "<#ftl output_format=\"HTML\" auto_esc=true>\n<p>${user.name}</p>",
        ),
        (
            if zh { "Lambda 过滤与映射" } else { "Lambdas: filter and map" },
            "<#list users?filter(u -> u.active)?map(u -> u.name) as name>\n  ${name}\n</#list>",
        ),
    ];
    for (title, code) in examples {
        h.push_str(&format!("<h3>{}</h3><pre><code>{}</code></pre>", html_escape(title), html_escape(code)));
    }
    h.push_str("</body></html>");
    h
}

pub(crate) fn ftl_attr_doc(attr: &str, lang: Lang) -> String {
    let zh = lang == Lang::Zh;
    match attr {
        "version" => if zh { "模板要求的 FreeMarker 版本，例如 2.3.32。" } else { "FreeMarker version required by the template, e.g. 2.3.32." },
        "encoding" => if zh { "模板源文件编码，例如 UTF-8。" } else { "Encoding of the template source, e.g. UTF-8." },
        "output_format" => if zh { "输出格式：HTML、XML、XHTML、PlainText、RTF、Undefined。" } else { "Output format: HTML, XML, XHTML, PlainText, RTF or Undefined." },
        "auto_esc" => if zh { "是否启用自动转义（true/false），默认为 true（PlainText 除外）。" } else { "Enable auto-escaping (true/false); defaults to true except for PlainText." },
        "strip_whitespace" | "strip_text" => if zh { "已弃用的空白裁除开关，请使用 whitespace_stripping。" } else { "Deprecated whitespace stripping flag; use whitespace_stripping." },
        "whitespace_stripping" => if zh { "裁除模板行首尾空白的模式（true/false）。" } else { "Whitespace-stripping mode (true/false)." },
        "namespace_aware" => if zh { "模板查找时是否考虑命名空间（true/false）。" } else { "Whether template lookup is namespace-aware (true/false)." },
        "localized_lookup" => if zh { "是否按区域设置查找本地化模板（true/false）。" } else { "Whether template lookup is locale-aware (true/false)." },
        "attributes" => if zh { "自定义模板属性（映射）。" } else { "Custom template attributes (a hash)." },
        "auto_import" => if zh { "自动导入的模板映射，例如 {\"/lib.ftl\": \"lib\"}。" } else { "Templates imported automatically, e.g. {\"/lib.ftl\": \"lib\"}." },
        "auto_include" => if zh { "自动包含的模板列表。" } else { "Templates included automatically." },
        "incompatible_improvements" => if zh { "启用较新版本默认行为的兼容级别。" } else { "Compatibility level enabling newer default behaviours." },
        _ => "",
    }.to_string()
}

/// Doc comment template generated above a macro/function declaration.
pub(crate) fn doc_comment_skeleton(kind: &str, name: &str, params: &[String], lang: Lang) -> String {
    let zh = lang == Lang::Zh;
    let mut out = String::from("<#--\n");
    out.push_str(&format!("  {} `{name}`\n", if zh { "说明" } else { "Describe" }));
    if !params.is_empty() {
        out.push('\n');
        for p in params {
            out.push_str(&format!("  @param {p} {}\n", if zh { "参数说明" } else { "parameter description" }));
        }
    }
    let _ = kind;
    out.push_str("-->\n");
    out
}
