#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Cross-file navigation (import / include) ------------------------------------

/// A quoted template path inside `<#include "...">` or `<#import "... as ns">`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TemplateRef {
    /// Byte range of the quoted literal, including the quotes.
    pub(crate) literal: Range<usize>,
    /// Byte range of the whole directive tag (`<#import "x" as ns>`).
    pub(crate) tag: Range<usize>,
    /// The path text without the quotes.
    pub(crate) path: String,
    /// `(alias, alias_range)` for `<#import "x" as ns>`.
    pub(crate) alias: Option<(String, Range<usize>)>,
}

/// Scan import/include (and namespace) directives for their template paths.
/// Results are shared through the scan cache: these directives are consulted
/// on every completion, hover, definition and diagnostics pass.
pub(crate) fn scan_template_refs(text: &str) -> Arc<Vec<TemplateRef>> {
    cached_refs(text)
}
cached!(cached_refs, refs, Vec<TemplateRef>, |t| scan_template_refs_raw(clipped(t)));

fn scan_template_refs_raw(text: &str) -> Vec<TemplateRef> {
    let (tags, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "include" | "import" | "namespace") {
            continue;
        }
        if in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(arg) = tag.argument.clone() else { continue };
        let raw = &text[arg.clone()];
        let Some(quote_rel) = raw.find(|c| c == '"' || c == '\'') else { continue };
        let quote = raw.as_bytes()[quote_rel];
        let body_start = quote_rel + 1;
        let Some(close_rel) = raw[body_start..].find(quote as char).map(|p| body_start + p) else {
            continue;
        };
        let literal = (arg.start + quote_rel)..(arg.start + close_rel + 1);
        let path = raw[body_start..close_rel].to_string();
        let mut alias = None;
        if tag.name == "import" {
            let tail = &raw[close_rel + 1..];
            if let Some(p) = tail.find("as") {
                let after = &tail[p + 2..];
                let lead = after.len() - after.trim_start().len();
                let after = after.trim_start();
                let len = after.bytes().take_while(|c| is_ident(*c)).count();
                if len > 0 {
                    let start = arg.start + close_rel + 1 + p + 2 + lead;
                    alias = Some((after[..len].to_string(), start..(start + len)));
                }
            }
        }
        out.push(TemplateRef { tag: tag.range.clone(), literal, path, alias });
    }
    out
}

/// `alias` → template path from `<#import "path" as alias>`; later imports
/// shadow earlier ones, so callers should search from the back.
pub(crate) fn import_map(text: &str) -> Arc<Vec<(String, String)>> {
    cached_import_map(text)
}
cached!(cached_import_map, imports, Vec<(String, String)>, |t| {
    cached_refs(t)
        .iter()
        .filter_map(|r| r.alias.as_ref().map(|(a, _)| (a.clone(), r.path.clone())))
        .collect()
});

/// Directory part of an absolute path (either separator style).
pub(crate) fn parent_dir(path: &str) -> Option<&str> {
    path.rfind(['/', '\\']).map(|at| &path[..at])
}

/// Normalise separators and `.` / `..` segments without touching the filesystem.
pub(crate) fn normalize_rel_path(rel: &str) -> String {
    let s = rel.replace('\\', "/");
    let absolute = s.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let at_drive_root = parts.len() == 1 && parts[0].len() == 2 && parts[0].ends_with(':');
                if parts.last().is_some_and(|p| *p != "..") && !at_drive_root {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            _ => parts.push(seg),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Join a base directory and a template-relative path with `/`.
pub(crate) fn join_path(dir: &str, rel: &str) -> String {
    let rel = normalize_rel_path(rel);
    if rel.starts_with('/') {
        return rel;
    }
    normalize_rel_path(&format!("{}/{}", dir.trim_end_matches(['/', '\\']).replace('\\', "/"), rel))
}

/// The open project containing `doc_path`, if any. Needs `project.read`.
pub(crate) fn project_of(doc_path: &str) -> Option<Project> {
    openidea_plugin::host::project_of(doc_path)
}

/// Resolve a template path against the document directory, its ancestors
/// (import chains often reference `../`), the project root and conventional
/// template roots. Returns `(path, text)` of the first existing candidate.
pub(crate) fn read_template(doc_path: &str, rel: &str) -> Option<(String, String)> {
    if rel.is_empty() || rel.len() > 512 {
        return None;
    }
    let project = project_of(doc_path)?;
    let root = project.root().ok();
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |p: String| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };
    let mut dir = parent_dir(doc_path).map(|d| d.replace('\\', "/"));
    for _ in 0..4 {
        let Some(d) = dir else { break };
        push(join_path(&d, rel));
        dir = parent_dir(&d).map(|s| s.to_string());
    }
    if let Some(root) = &root {
        let r = root.replace('\\', "/");
        push(join_path(&r, rel));
        for base in ["templates", "src/main/resources/templates", "src/main/webapp/WEB-INF/templates"] {
            push(join_path(&r, &format!("{base}/{}", rel)));
        }
    }
    for candidate in candidates {
        if project.exists(&candidate) == Ok(true) {
            if let Ok(text) = project.read_file(&candidate) {
                if text.len() <= MAX_SYNTAX_BYTES {
                    return Some((candidate, text));
                }
            }
        }
    }
    None
}

/// The path `alias` is imported from, if this document imports it.
pub(crate) fn alias_to_path(text: &str, alias: &str) -> Option<String> {
    import_map(text).iter().rev().find(|(a, _)| a == alias).map(|(_, p)| p.clone())
}

/// Completion items for template paths inside `<#include>` / `<#import>`.
pub(crate) fn template_path_items(doc_path: &str, prefix: &str) -> Vec<CompletionItem> {
    let Some(project) = project_of(doc_path) else {
        return Vec::new();
    };
    let typed = normalize_rel_path(prefix);
    let dir_prefix = typed.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let globs: Vec<String> = if dir_prefix.is_empty() || dir_prefix.contains("..") {
        TEMPLATE_EXTENSIONS.iter().map(|ext| format!("**/*.{ext}")).collect()
    } else {
        TEMPLATE_EXTENSIONS.iter().map(|ext| format!("{dir_prefix}/*.{ext}")).collect()
    };
    let mut files: Vec<String> = Vec::new();
    for glob in &globs {
        if let Ok(list) = project.find_files(glob, 400) {
            files.extend(list);
        }
    }
    files.sort();
    files.dedup();
    let base = parent_dir(doc_path)
        .map(|d| format!("{}/", d.replace('\\', "/").trim_end_matches('/').to_string()));
    files
        .into_iter()
        .filter_map(|f| {
            let normalized = f.replace('\\', "/");
            let tail = base.as_deref()
                .and_then(|b| normalized.strip_prefix(b))
                .unwrap_or(&normalized);
            tail.starts_with(&typed).then(|| {
                let mut item = CompletionItem::new(tail, CompletionKind::File);
                item.detail = Some(normalized.clone());
                item.insert_text = tail.to_string();
                item
            })
        })
        .take(200)
        .collect()
}

/// Completion items for the macros, functions and top-level variables of
/// another template (namespace members).
pub(crate) fn lib_completion_items(lib_text: &str) -> Vec<CompletionItem> {
    let (tags, _) = &*cached_tags(lib_text);
    let mut out: Vec<CompletionItem> = Vec::new();
    for tag in tags {
        if tag.closing {
            continue;
        }
        let Some(arg) = tag.argument.clone() else { continue };
        let raw = lib_text[arg.clone()].trim_start();
        if matches!(tag.name.as_str(), "assign" | "global") {
            let name = raw
                .split(|c: char| c.is_whitespace() || c == '=')
                .next()
                .unwrap_or("");
            if name.is_empty() || !name.bytes().all(is_ident) {
                continue;
            }
            if out.iter().any(|i| i.label == name) {
                continue;
            }
            let body: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let body: String = body.chars().take(60).collect();
            let mut item = CompletionItem::new(name, CompletionKind::Variable);
            item.detail = Some(format!("<#{} {}>", tag.name, body));
            out.push(item);
            continue;
        }
        if !matches!(tag.name.as_str(), "macro" | "function") {
            continue;
        }
        let (name, rest) = match raw.find(|c: char| c.is_whitespace() || c == '(') {
            Some(at) => (&raw[..at], raw[at..].trim()),
            None => (raw, ""),
        };
        if name.is_empty() || !name.bytes().all(is_ident) {
            continue;
        }
        let kind = if tag.name == "macro" { CompletionKind::Method } else { CompletionKind::Function };
        let detail = if rest.is_empty() {
            format!("<@{}>", name)
        } else if let Some(close) = rest.find(')') {
            format!("<@{}{}>", name, rest[..=close].replace(' ', ""))
        } else {
            format!("<@{}({})>", name, rest.replace(' ', ""))
        };
        if out.iter().any(|i| i.label == name) {
            continue;
        }
        let mut item = CompletionItem::new(name, kind);
        item.detail = Some(detail);
        out.push(item);
    }
    out
}

/// When the caret is inside (or right after the opening quote of) a quoted
/// template path in `<#include>` / `<#import>` / `<#namespace>`, return the
/// typed path prefix.
pub(crate) fn template_path_prefix<'a>(text: &'a str, offset_at: usize) -> Option<&'a str> {
    if offset_at > text.len() {
        return None;
    }
    let b = text.as_bytes();
    let quote_pos = (0..offset_at).rev().find(|&i| b[i] == b'"' || b[i] == b'\'')?;
    let quote = b[quote_pos];
    let head = &text[..quote_pos];
    let directive_at = head
        .rfind("<#include")
        .into_iter()
        .chain(head.rfind("<#import"))
        .chain(head.rfind("<#namespace"))
        .max()?;
    if text[directive_at..quote_pos].contains('>') {
        return None;
    }
    // The literal must still be open at the caret: a closing quote or `>`
    // between it and the caret means we are past the path (e.g. `${ns.`).
    let inside = &text[quote_pos + 1..offset_at];
    if inside.contains(quote as char) || inside.contains('>') {
        return None;
    }
    Some(inside)
}

/// Cross-file completions: template paths inside include/import literals and
/// members of an imported namespace (`<@ns.`, `${ns.`, even after typing a
/// few letters of the member name). Empty when the context is not cross-file
/// or the project is unavailable.
pub(crate) fn cross_file_completions(doc_path: &str, text: &str, offset_at: usize) -> Vec<CompletionItem> {
    if offset_at > text.len() {
        return Vec::new();
    }
    if let Some(prefix) = template_path_prefix(text, offset_at) {
        return template_path_items(doc_path, prefix);
    }
    let b = text.as_bytes();
    // `<@ns.foo` / `${ns.foo` — member of an imported namespace, with or
    // without a partially typed member name.
    let typed_start = (0..offset_at).rev().take_while(|&i| is_ident(b[i])).last().unwrap_or(offset_at);
    let typed_end = (offset_at..text.len()).take_while(|&i| is_ident(b[i])).last().map_or(offset_at, |i| i + 1);
    if typed_start == 0 || b[typed_start - 1] != b'.' {
        return Vec::new();
    }
    let dot = typed_start - 1;
    let Some((a_start, a_end)) = word_at(&text[..dot], dot) else {
        return Vec::new();
    };
    let alias = &text[a_start..a_end];
    let Some(path) = alias_to_path(text, alias) else {
        return Vec::new();
    };
    let Some((_, lib_text)) = read_template(doc_path, &path) else {
        return Vec::new();
    };
    let typed = &text[typed_start..offset_at];
    let replace = EditorRange::new(position(text, typed_start), position(text, typed_end));
    lib_completion_items(&lib_text)
        .into_iter()
        .filter(|i| i.label.starts_with(typed))
        .map(|mut i| {
            i.replace = Some(replace);
            i
        })
        .collect()
}

pub(crate) fn directive_doc(name: &str) -> Option<&'static str> {
    let base = name.strip_prefix("end").unwrap_or(name);
    Some(match base {
        "if" => "**`<#if condition>` … `</#if>`**\n\n条件为真时输出块内内容；可配合 `<#elseif condition>`、`<#else>`。",
        "elseif" => "**`<#elseif condition>`**\n\n在前面的条件都不成立时再判断一次。",
        "else" => "**`<#else>`**\n\n前面的条件都不成立时执行的分支。",
        "list" => "**`<#list sequence as item>` … `</#list>`**\n\n遍历序列或集合。可写成 `as item, index` 同时取循环变量；`<#sep>` 输出分隔符，`<#break>` 提前结束。",
        "sep" => "**`<#sep>` … `</#sep>`**\n\n在 `<#list>` 迭代中，除最后一次外每次输出之间插入的内容。",
        "macro" => "**`<#macro name(param1, param2)>` … `</#macro>`**\n\n定义自定义指令。调用：`<@name param1=... />`，或带嵌套内容 `<@name>…</@name>`（宏内用 `<#nested>`）。",
        "function" => "**`<#function name(args)>` … `</#function>`**\n\n定义函数，用 `<#return value>` 返回结果，在表达式中调用 `${name(args)}`。",
        "assign" => "**`<#assign name = expression>`**\n\n在当前命名空间创建或替换变量。也可用块形式 `<#assign name>…</#assign>`。",
        "global" => "**`<#global name = expression>`**\n\n类似 `assign`，但变量对整个环境（所有命名空间）可见。",
        "local" => "**`<#local name = expression>`**\n\n在宏/函数内部创建局部变量。",
        "include" => "**`<#include \"path.ftl\">`**\n\n在当前输出位置插入另一个模板的输出。",
        "import" => "**`<#import \"lib.ftl\" as ns>`**\n\n导入另一个模板的命名空间，用 `ns.macroName` / `ns.var` 访问其中的宏和变量。",
        "namespace" => "**`<#namespace name = \"lib.ftl\">`**\n\n为模板创建新的命名空间。",
        "nested" => "**`<#nested>`**\n\n在宏定义内执行调用方传入的嵌套内容（`<@macro>…</@macro>` 之间的部分）。",
        "return" => "**`<#return value>`**\n\n从 `<#function>`（或宏）返回；表达式省略时返回空值。",
        "break" => "**`<#break>`**\n\n结束当前 `<#list>` 迭代。",
        "continue" => "**`<#continue>`**\n\n跳过当前迭代，进入下一次。",
        "compress" => "**`<#compress>` … `</#compress>`**\n\n去除块内多余的空白和换行。",
        "attempt" => "**`<#attempt>` … `<#recover>` … `</#attempt>`**\n\n异常处理：`attempt` 块出错时执行 `recover` 块。",
        "recover" => "**`<#recover>`**\n\n`<#attempt>` 失败时执行的分支。",
        "switch" => "**`<#switch value>` … `<#case v>` … `<#default>` … `</#switch>`**\n\n多分支选择。",
        "case" => "**`<#case value>`**\n\n`<#switch>` 的一个分支。",
        "setting" => "**`<#setting name=value>`**\n\n在模板内设置 `locale`、`number_format`、`boolean_format` 等。",
        "ftl" => "**`<#ftl output_format=\"HTML\">`**\n\n模板文件头设置，指定 `output_format`、`encoding` 等。",
        "outputFormat" => "**`<#outputFormat \"HTML\">`**\n\n设置之后输出的转义/输出格式。",
        "stop" => "**`<#stop reason>`**\n\n中止模板处理并报错，`reason` 显示在错误信息中。",
        "flush" => "**`<#flush>`**\n\n刷新输出缓冲，使已生成的内容立即发送。",
        "escape" => "**`<#escape x as ...>` … `</#escape>`**\n\n转义其内部的所有插值，如 `<#escape x as x?html>`。",
        "noescape" => "**`<#noescape>`**\n\n在 `<#escape>` 块内临时关闭转义。",
        "noparse" => "**`<#noparse>` … `</#noparse>`**\n\n原样输出块内内容，不解析其中的 FreeMarker 语法。",
        "items" => "**`<#items as item>` … `</#items>`**\n\n用于 `<#list>` 内部的分段迭代块。",
        "default" => "**`<#default>`**\n\n`<#switch>` 中没有匹配 `<#case>` 时执行的分支。",
        "visit" => "**`<#visit node>`**\n\n递归访问 XML/节点树：按节点名查找并调用同名宏（`<#macro name>`），找不到时调用 `<#fallback>`。",
        "recurse" => "**`<#recurse node>`**\n\n在 `<#visit>` 处理的节点上继续递归访问其子节点。",
        "fallback" => "**`<#fallback>`**\n\n`<#visit>` 找不到与节点名匹配的宏时输出的回退内容。",
        "t" | "lt" | "rt" | "nt" => "**`<#t>` / `<#lt>` / `<#rt>` / `<#nt>`**\n\n裁剪输出空白的控制指令：`t` 去掉行首尾空白，`lt`/`rt` 分别去掉左侧/右侧空白，`nt` 不去除。",
        "autoesc" => "**`<#autoesc>` … `</#autoesc>`**\n\n在块内启用自动转义（依据当前输出格式）。",
        "noautoesc" => "**`<#noautoesc>` … `</#noautoesc>`**\n\n在块内临时关闭自动转义。",
        _ => return None,
    })
}

pub(crate) fn builtin_doc(name: &str) -> Option<&'static str> {
    Some(match name {
        "size" | "length" => "**`?size`** — 序列、映射或字符串的元素个数（`length` 是旧别名）。",
        "upper_case" => "**`?upper_case`** — 将字符串转为大写。",
        "lower_case" => "**`?lower_case`** — 将字符串转为小写。",
        "cap_first" => "**`?cap_first`** — 把字符串第一个字母转成大写。",
        "uncap_first" => "**`?uncap_first`** — 把字符串第一个字母转成小写。",
        "capitalize" => "**`?capitalize`** — 每个单词首字母大写，其余小写。",
        "trim" => "**`?trim`** — 去掉字符串两端的空白。",
        "starts_with" => "**`?starts_with(prefix)`** — 字符串是否以指定前缀开头（布尔值）。",
        "ends_with" => "**`?ends_with(suffix)`** — 字符串是否以指定后缀结尾（布尔值）。",
        "contains" => "**`?contains(substring)`** — 字符串是否包含指定子串（布尔值）。",
        "index_of" => "**`?index_of(substring, start?)`** — 子串第一次出现的位置，找不到返回 -1。",
        "last_index_of" => "**`?last_index_of(substring)`** — 子串最后一次出现的位置，找不到返回 -1。",
        "split" => "**`?split(separator)`** — 按分隔符把字符串拆成序列。",
        "join" => "**`?join(separator)`** — 用分隔符把序列各元素连接成字符串。",
        "replace" => "**`?replace(from, to)`** — 把字符串里的 `from` 全部替换为 `to`。",
        "substring" => "**`?substring(from, to?)`** — 截取字符串的一部分。",
        "default" => "**`?default(value)`** — 值为缺失或空时返回 `value`。",
        "exists" => "**`?exists`** — 变量是否存在（布尔值）。",
        "has_content" => "**`?has_content`** — 值存在且非空（非空字符串、非空序列等，布尔值）。",
        "is_string" => "**`?is_string`** — 值是否为字符串。",
        "is_number" => "**`?is_number`** — 值是否为数字。",
        "is_boolean" => "**`?is_boolean`** — 值是否为布尔值。",
        "is_sequence" => "**`?is_sequence`** — 值是否为序列。",
        "is_hash" => "**`?is_hash`** — 值是否为映射（哈希）。",
        "is_date" => "**`?is_date`** / **`?is_datetime`** / **`?is_time`** — 值是否为日期/日期时间/时间。",
        "is_macro" => "**`?is_macro`** — 值是否为宏（自定义指令）。",
        "is_method" => "**`?is_method`** — 值是否为方法。",
        "is_null" => "**`?is_null`** — 值是否为 null。",
        "string" => "**`?string`** — 按当前格式设置把值转为字符串；可带格式参数。",
        "number" => "**`?number`** — 把字符串解析成数字。",
        "date" => "**`?date`** — 把值转成日期（可带格式）。",
        "datetime" => "**`?datetime`** — 把值转成日期时间（可带格式）。",
        "time" => "**`?time`** — 把值转成时间（可带格式）。",
        "boolean" => "**`?boolean`** — 把值转成布尔值。",
        "c" => "**`?c`** — 计算机语言格式输出（数字不带分组，日期用 ISO 形式）。",
        "html" => "**`?html`** — HTML 转义（`<`、`>`、`&`、引号等）。",
        "xml" => "**`?xml`** — XML 转义。",
        "url" => "**`?url`** — URL 编码。",
        "json_string" => "**`?json_string`** — 输出带引号的 JSON 字符串字面量。",
        "seq_contains" => "**`?seq_contains(value)`** — 序列是否包含某元素。",
        "seq_index_of" => "**`?seq_index_of(value)`** — 元素在序列中第一次出现的位置。",
        "sort" => "**`?sort`** — 对序列排序后返回新序列。",
        "sort_by" => "**`?sort_by(subVariable)`** — 按元素的某个子变量排序。",
        "reverse" => "**`?reverse`** — 反转序列。",
        "first" => "**`?first`** — 序列的第一个元素。",
        "last" => "**`?last`** — 序列的最后一个元素。",
        "min" => "**`?min`** — 序列中的最小值。",
        "max" => "**`?max`** — 序列中的最大值。",
        "round" => "**`?round`** — 四舍五入取整。",
        "floor" => "**`?floor`** — 向下取整。",
        "ceil" => "**`?ceil`** — 向上取整。",
        "abs" => "**`?abs`** — 绝对值。",
        "int" => "**`?int`** — 取整数部分。",
        "keys" => "**`?keys`** — 映射的所有键组成的序列。",
        "values" => "**`?values`** — 映射的所有值组成的序列。",
        "eval" => "**`?eval`** — 把字符串作为 FreeMarker 表达式求值。",
        "interpret" => "**`?interpret`** — 把字符串作为模板解析。",
        "new" => "**`?new`** — 实例化一个 Java 类（如 `?new()`）。",
        "chunk" => "**`?chunk(size)`** — 把序列按固定长度分块。",
        "filter" => "**`?filter(predicate)`** — 按条件过滤序列。",
        "map" => "**`?map(transformer)`** — 对序列每个元素做变换。",
        "word_wrap" => "**`?word_wrap(width)`** — 按宽度折行。",
        "matches" => "**`?matches(regex)`** — 用正则表达式匹配字符串。",
        "then" => "**`?then(a, b)`** — 类似三元表达式：布尔为真取 `a`，否则取 `b`。",
        "number_to_date" => "**`?number_to_date`** — 数字转日期。",
        "number_to_datetime" => "**`?number_to_datetime`** — 数字转日期时间。",
        "number_to_time" => "**`?number_to_time`** — 数字转时间。",
        "chop_linebreak" => "**`?chop_linebreak`** — 去掉字符串末尾的换行符（`\\n` / `\\r\\n`）。",
        "left_pad" => "**`?left_pad(length, pad?)`** — 在左侧用空格（或指定字符）填充到指定长度。",
        "right_pad" => "**`?right_pad(length, pad?)`** — 在右侧用空格（或指定字符）填充到指定长度。",
        "ensure_starts_with" => "**`?ensure_starts_with(prefix)`** — 若字符串不以指定前缀开头，则補上该前缀。",
        "remove_beginning" => "**`?remove_beginning(prefix)`** — 删除字符串开头的指定前缀（没有则原样返回）。",
        "remove_ending" => "**`?remove_ending(suffix)`** — 删除字符串末尾的指定后缀（没有则原样返回）。",
        "is_datetime" => "**`?is_datetime`** — 值是否为日期时间。",
        "is_time" => "**`?is_time`** — 值是否为时间（不含日期）。",
        "is_unknown_date_like" => "**`?is_unknown_date_like`** — 值是否为无法区分日期/时间类型的日期类值。",
        "is_temporal" => "**`?is_temporal`** — 值是否为 `java.time` 时间对象。",
        "is_node" => "**`?is_node`** — 值是否为 XML 节点。",
        "tc" => "**`?tc`** — 以计算机语言格式输出数字和日期，并把 `<`、`>` 等转义为 HTML 安全形式。",
        "xhtml" => "**`?xhtml`** — XHTML 转义（在 `?html` 基础上额外处理 `'` 等字符）。",
        "url_path" => "**`?url_path`** — URL 路径段编码（保留 `/`）。",
        "j_string" => "**`?j_string`** — 输出 Java 字符串字面量（带引号并转义）。",
        "js_string" => "**`?js_string`** — 输出 JavaScript 字符串字面量（带引号并转义）。",
        "markup" => "**`?markup`** — 把字符串标记为已转义的标记（输出格式为 HTML/XML 时不再二次转义）。",
        "no_esc" => "**`?no_esc`** — 输出时不进行转义（仅对自动转义格式有意义）。",
        "auto_esc" => "**`?auto_esc`** — 输出时使用自动转义。",
        "api" => "**`?api`** — 取得对象的 Java API（`?api.disabled()` 等；宽限期后默认禁用）。",
        "has_api" => "**`?has_api`** — 对象是否暴露了 Java API。",
        "group_by" => "**`?group_by(field)`** — 按子变量把序列分组成哈希（键为字段值）。",
        "unique" => "**`?unique`** — 去除序列中的重复元素，保留首次出现。",
        "take" => "**`?take(count)`** — 取序列的前 `count` 个元素。",
        "drop" => "**`?drop(count)`** — 丢弃序列的前 `count` 个元素。",
        "sum" => "**`?sum`** — 序列中所有数字之和。",
        "switch" => "**`?switch(case1, result1, ... , default)`** — 按值选择多个候选结果之一。",
        "seq_last_index_of" => "**`?seq_last_index_of(value)`** — 元素在序列中最后一次出现的位置，找不到返回 -1。",
        "keep_after" => "**`?keep_after(substring)`** — 保留第一次出现的指定子串之后的部分。",
        "keep_before" => "**`?keep_before(substring)`** — 保留第一次出现的指定子串之前的部分。",
        "keep_after_last" => "**`?keep_after_last(substring)`** — 保留最后一次出现的指定子串之后的部分。",
        "keep_before_last" => "**`?keep_before_last(substring)`** — 保留最后一次出现的指定子串之前的部分。",
        "iso_utc" => "**`?iso_utc`** — 以 ISO 8601 UTC 格式输出日期时间。",
        "iso_utc_noloc" => "**`?iso_utc_noloc`** — 以不带时区标记的 ISO 8601 UTC 格式输出日期时间。",
        "iso_local" => "**`?iso_local`** — 以 ISO 8601 本地时间格式输出日期时间。",
        "utc" => "**`?utc`** — 把日期时间转换为 UTC 时区输出。",
        "node_name" => "**`?node_name`** — XML 节点的名称。",
        "node_type" => "**`?node_type`** — XML 节点的类型（element、text、comment 等）。",
        "children" => "**`?children`** — XML 节点的所有子节点。",
        "parent" => "**`?parent`** — XML 节点的父节点（根节点返回自身）。",
        "ancestors" => "**`?ancestors`** — XML 节点的所有祖先节点。",
        "next_sibling" => "**`?next_sibling`** — XML 节点的下一个兄弟节点。",
        "previous_sibling" => "**`?previous_sibling`** — XML 节点的上一个兄弟节点。",
        "root" => "**`?root`** — 从 XML 节点向上找到根节点。",
        "long" => "**`?long`** — 把数字四舍五入并转为长整型（也可用于格式化）。",
        "double" => "**`?double`** — 把数字转为浮点数（也可用于格式化）。",
        _ => return None,
    })
}

