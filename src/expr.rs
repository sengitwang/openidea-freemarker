#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

// ---- Expression analysis: lexer, syntax checks, types, lambdas, builtins ----

/// Special variables supported by FreeMarker with bilingual documentation.
pub(crate) const SPECIAL_VARS: &[(&str, &str, &str)] = &[
    (".data_model", "数据模型根哈希", "The data model root hash"),
    (".globals", "全局变量哈希（<#global>/<#assign> 写入）", "Hash of global variables"),
    (".lang", "当前区域语言代码，如 zh_CN", "Current locale language tag"),
    (".locale", "当前 Locale 的字符串形式", "Current locale as a string"),
    (".locale_object", "当前 Locale 对象", "Current locale object"),
    (".main", "主命名空间哈希", "Hash of the main namespace"),
    (".namespace", "当前命名空间哈希", "Hash of the current namespace"),
    (".node", "当前 XML/HTML 节点（节点处理宏中）", "Current node in node-processing macros"),
    (".now", "当前日期时间", "Current date-time"),
    (".output_encoding", "输出字符集编码", "Output charset"),
    (".output_format", "当前输出格式（HTML/XML/XHTML/PlainText 等）", "Current output format"),
    (".auto_esc", "当前是否启用自动转义（布尔）", "Whether auto-escaping is active"),
    (".pass", "当前宏调用传入的全部参数哈希", "Hash of all arguments passed to the macro"),
    (".url_escaping_charset", "URL 转义使用的字符集", "Charset used for URL escaping"),
    (".vars", "当前命名空间变量哈希", "Hash of the current namespace variables"),
    (".version", "FreeMarker 版本字符串", "FreeMarker version string"),
    (".error", "最近一次 <#attempt> 捕获的错误（<#recover> 内）", "The error caught by <#attempt> inside <#recover>"),
    (".caller_template_name", "调用当前宏/函数的模板名", "Name of the template calling the current macro/function"),
    (".current_template_name", "当前模板名", "Name of the current template"),
    (".template_name", "当前模板名（旧别名）", "Current template name (legacy alias)"),
    (".locals", "当前宏/函数调用的局部变量哈希", "Hash of local variables of the current macro/function call"),
    (".http_request", "当前 HTTP 请求（Servlet 环境下）", "The current HTTP request (in servlet environments)"),
];

pub(crate) fn special_var_doc(name: &str, lang: Lang) -> Option<String> {
    SPECIAL_VARS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(n, zh, en)| {
            let head = lang.pick("**FreeMarker 特殊变量**", "**FreeMarker special variable**");
            format!("{head} `{n}`\n\n{}", lang.pick(zh, en))
        })
}

/// Parsed `<#ftl ...>` header attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FtlHeader {
    pub version: Option<String>,
    pub encoding: Option<String>,
    pub output_format: Option<String>,
    pub auto_esc: Option<bool>,
    pub strip_whitespace: Option<bool>,
    pub strip_text: Option<bool>,
    pub namespace_aware: Option<bool>,
    pub attributes: Vec<(String, Range<usize>, Option<String>)>,
}

pub(crate) const FTL_ATTRS: &[&str] = &[
    "version", "encoding", "output_format", "auto_esc", "strip_whitespace", "strip_text",
    "namespace_aware", "localized_lookup", "template_exception_handler", "arithmetic_engine",
    "object_wrapper", "boolean_format", "number_format", "time_zone", "url_escaping_charset",
    "auto_import", "auto_include", "incompatible_improvements", "tag_syntax", "whitespace_stripping",
];

pub(crate) fn parse_ftl_header(text: &str) -> Option<FtlHeader> {
    let (tags, comments) = &*cached_tags(text);
    let tag = tags
        .iter()
        .find(|t| !t.closing && t.name == "ftl" && !in_comment(t.range.start, comments))?;
    let arg = tag.argument.clone()?;
    let raw = &text[arg.clone()];
    let mut h = FtlHeader::default();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let ks = i;
        while i < bytes.len() && is_ident(bytes[i]) {
            i += 1;
        }
        if i == ks {
            i += 1;
            continue;
        }
        let key = raw[ks..i].to_string();
        let key_range = (arg.start + ks)..(arg.start + i);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = None;
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some(&q) = bytes.get(i) {
                if q == b'"' || q == b'\'' {
                    i += 1;
                    let vs = i;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    value = Some(raw[vs..i].to_string());
                    i = (i + 1).min(bytes.len());
                } else {
                    let vs = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b',' {
                        i += 1;
                    }
                    value = Some(raw[vs..i].to_string());
                }
            }
        }
        match key.as_str() {
            "version" => h.version = value.clone(),
            "encoding" => h.encoding = value.clone(),
            "output_format" => h.output_format = value.clone(),
            "auto_esc" => h.auto_esc = value.as_deref().map(|v| v == "true"),
            "strip_whitespace" => h.strip_whitespace = value.as_deref().map(|v| v == "true"),
            "strip_text" => h.strip_text = value.as_deref().map(|v| v == "true"),
            "namespace_aware" => h.namespace_aware = value.as_deref().map(|v| v == "true"),
            _ => {}
        }
        h.attributes.push((key, key_range, value));
    }
    Some(h)
}

/// Output format/auto-escape context inferred from file extension and `<#ftl>`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OutputContext {
    pub format: String,
    pub auto_esc: bool,
    pub explicit: bool,
}

pub(crate) fn output_context(path: &str, text: &str) -> OutputContext {
    let lower = path.to_ascii_lowercase();
    let (mut format, mut auto_esc, mut explicit) = if lower.ends_with(".ftlh") {
        ("HTML".to_string(), true, false)
    } else if lower.ends_with(".ftlx") || lower.ends_with(".ftl.xml") {
        ("XML".to_string(), true, false)
    } else {
        ("PlainText".to_string(), false, false)
    };
    if let Some(h) = parse_ftl_header(text) {
        if let Some(f) = h.output_format {
            let f = match f.to_ascii_lowercase().as_str() {
                "html" => "HTML".to_string(),
                "xml" => "XML".to_string(),
                "xhtml" => "XHTML".to_string(),
                "plaintext" | "plain" => "PlainText".to_string(),
                "rtf" => "RTF".to_string(),
                "undefined" => "Undefined".to_string(),
                _ => f,
            };
            explicit = true;
            if let Some(esc) = h.auto_esc {
                auto_esc = esc;
            } else {
                auto_esc = matches!(f.as_str(), "HTML" | "XML" | "XHTML" | "RTF");
            }
            format = f;
        } else if let Some(esc) = h.auto_esc {
            auto_esc = esc;
            explicit = true;
        }
    }
    OutputContext { format, auto_esc, explicit }
}

/// Which attributes are valid for each `<#ftl>` version. Empty means all.
pub(crate) fn ftl_attr_min_version(attr: &str) -> Option<(u16, u16, u16)> {
    match attr {
        "strip_whitespace" | "strip_text" => Some((2, 3, 25)),
        "auto_esc" | "namespace_aware" | "localized_lookup" => Some((2, 3, 24)),
        "output_format" | "auto_import" | "auto_include" | "incompatible_improvements" => Some((2, 3, 24)),
        _ => None,
    }
}

/// Builtin result type for lightweight inference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExprType {
    String,
    Number,
    Boolean,
    Sequence,
    Hash,
    Date,
    Markup,
    Node,
    Unknown,
}

impl ExprType {
    pub(crate) fn label(self, lang: Lang) -> &'static str {
        match self {
            ExprType::String => lang.pick("字符串", "string"),
            ExprType::Number => lang.pick("数字", "number"),
            ExprType::Boolean => lang.pick("布尔", "boolean"),
            ExprType::Sequence => lang.pick("序列", "sequence"),
            ExprType::Hash => lang.pick("哈希", "hash"),
            ExprType::Date => lang.pick("日期", "date"),
            ExprType::Markup => lang.pick("标记文本", "markup"),
            ExprType::Node => lang.pick("节点", "node"),
            ExprType::Unknown => lang.pick("未知", "unknown"),
        }
    }

    pub(crate) fn from_builtin(name: &str) -> ExprType {
        match name {
            "size" | "length" | "index_of" | "last_index_of" | "seq_index_of" | "seq_last_index_of" => ExprType::Number,
            "is_string" | "is_number" | "is_date" | "is_datetime" | "is_time" | "is_boolean"
            | "is_sequence" | "is_hash" | "is_method" | "is_macro" | "is_node" | "is_null"
            | "is_temporal" | "is_unknown_date_like" | "exists" | "has_content" | "contains"
            | "starts_with" | "ends_with" | "matches" | "seq_contains" | "boolean" | "auto_esc"
            | "has_api" => ExprType::Boolean,
            "upper_case" | "lower_case" | "cap_first" | "uncap_first" | "capitalize" | "trim"
            | "chop_linebreak" | "left_pad" | "right_pad" | "ensure_starts_with" | "remove_beginning"
            | "remove_ending" | "string" | "c" | "tc" | "html" | "xhtml" | "xml" | "url"
            | "url_path" | "json_string" | "j_string" | "js_string" | "join" | "substring"
            | "replace" | "keep_after" | "keep_before" | "keep_after_last" | "keep_before_last"
            | "date" | "time" | "datetime" | "iso_utc" | "iso_utc_noloc" | "iso_local" | "utc"
            | "node_name" | "node_type" | "eval" | "interpret" => ExprType::String,
            "markup" | "no_esc" => ExprType::Markup,
            "number" | "round" | "floor" | "ceil" | "abs" | "int" | "long" | "double"
            | "number_to_date" | "number_to_datetime" | "number_to_time" | "sum" | "min" | "max" => ExprType::Number,
            "keys" | "values" | "reverse" | "sort" | "sort_by" | "group_by" | "unique" | "take"
            | "drop" | "then" | "switch" | "chunk" | "filter" | "map" | "sequence" | "split"
            | "children" | "ancestors" => ExprType::Sequence,
            "first" | "last" | "api" | "new" => ExprType::Unknown,
            _ => ExprType::Unknown,
        }
    }

    pub(crate) fn accepts_builtin(self, name: &str) -> bool {
        // Type-specific builtins; `None`-returning sets are kept conservative.
        match name {
            "upper_case" | "lower_case" | "cap_first" | "uncap_first" | "capitalize" | "trim"
            | "chop_linebreak" | "left_pad" | "right_pad" | "keep_after" | "keep_before"
            | "keep_after_last" | "keep_before_last" | "matches" | "word_wrap" | "split"
            | "substring" | "replace" | "url" | "url_path" | "html" | "xhtml" | "xml"
            | "json_string" | "j_string" | "js_string" => matches!(self, ExprType::String | ExprType::Markup | ExprType::Unknown),
            "keys" | "values" | "api" | "has_api" => matches!(self, ExprType::Hash | ExprType::Unknown),
            "filter" | "map" | "sort_by" | "group_by" | "join" | "chunk" | "take" | "drop"
            | "sum" | "min" | "max" | "first" | "last" | "reverse" | "sort" | "unique"
            | "seq_contains" | "seq_index_of" | "seq_last_index_of" => {
                matches!(self, ExprType::Sequence | ExprType::Unknown)
            }
            "round" | "floor" | "ceil" | "abs" | "int" | "long" | "double" => {
                matches!(self, ExprType::Number | ExprType::Unknown)
            }
            "number" => matches!(self, ExprType::String | ExprType::Number | ExprType::Unknown),
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ETokKind {
    Ident,
    Number,
    Str,
    Punct,
    Op,
    Other,
}

#[derive(Clone, Debug)]
pub(crate) struct ETok {
    pub(crate) kind: ETokKind,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl ETok {
    pub(crate) fn text<'a>(&self, text: &'a str) -> &'a str {
        &text[self.start..self.end]
    }
}

/// Tokenize a FreeMarker expression range. Strings keep their quotes; raw
/// strings (`r"..."`, `r'...'`) are a single token including the prefix.
pub(crate) fn lex_expr_tokens(text: &str, start: usize, end: usize) -> Vec<ETok> {
    let b = text.as_bytes();
    let end = end.min(b.len());
    let mut out = Vec::new();
    let mut i = start.min(end);
    while i < end {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let raw_prefix = (c == b'r' || c == b'R')
            && i + 1 < end
            && matches!(b[i + 1], b'"' | b'\'')
            && (i == start || !is_ident(b[i - 1]));
        if c == b'"' || c == b'\'' || raw_prefix {
            let s = i;
            if raw_prefix {
                i += 1;
            }
            let quote = b[i];
            let raw = raw_prefix;
            i += 1;
            while i < end {
                if !raw && b[i] == b'\\' {
                    i = (i + 2).min(end);
                    continue;
                }
                if b[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(ETok { kind: ETokKind::Str, start: s, end: i });
            continue;
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < end && (b[i].is_ascii_digit() || b[i] == b'.' && b.get(i + 1) != Some(&b'.')) {
                if b[i] == b'.' && (i + 1 >= end || !b[i + 1].is_ascii_digit()) {
                    break;
                }
                i += 1;
            }
            if i < end && (b[i] == b'e' || b[i] == b'E') {
                let mut k = i + 1;
                if k < end && (b[k] == b'+' || b[k] == b'-') {
                    k += 1;
                }
                if k < end && b[k].is_ascii_digit() {
                    while k < end && b[k].is_ascii_digit() {
                        k += 1;
                    }
                    i = k;
                }
            }
            out.push(ETok { kind: ETokKind::Number, start: s, end: i });
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < end && is_ident(b[i]) {
                i += 1;
            }
            if i + 1 < end && b[i] == b'.' && matches!(b[i + 1], b'"' | b'\'') {
                // Legacy `"..."`? no; identifier followed by string is separate.
            }
            out.push(ETok { kind: ETokKind::Ident, start: s, end: i });
            continue;
        }
        if c == b'.' && b.get(i + 1) == Some(&b'.') {
            out.push(ETok { kind: ETokKind::Punct, start: i, end: i + 2 });
            i += 2;
            continue;
        }
        if b"()[]{}.,:".contains(&c) {
            out.push(ETok { kind: ETokKind::Punct, start: i, end: i + 1 });
            i += 1;
            continue;
        }
        if c == b'?' && b.get(i + 1) == Some(&b'?') {
            // `??` is not a FreeMarker operator; keep it together so the
            // syntax check can suggest `!`.
            out.push(ETok { kind: ETokKind::Op, start: i, end: i + 2 });
            i += 2;
            continue;
        }
        if c == b'?' {
            // `?builtin` stays one token when directly followed by an ident.
            let s = i;
            i += 1;
            if i < end && (b[i].is_ascii_alphabetic() || b[i] == b'_') {
                while i < end && is_ident(b[i]) {
                    i += 1;
                }
            }
            out.push(ETok { kind: ETokKind::Ident, start: s, end: i });
            continue;
        }
        if b"+-*/%!=<>|&".contains(&c) {
            let s = i;
            i += 1;
            while i < end && b"+-*/%!=<>|&".contains(&b[i]) {
                // Keep `..` and `.` separate, but merge operator runs.
                i += 1;
            }
            out.push(ETok { kind: ETokKind::Op, start: s, end: i });
            continue;
        }
        let mut j = i + 1;
        while j < end && !text.is_char_boundary(j) {
            j += 1;
        }
        out.push(ETok { kind: ETokKind::Other, start: i, end: j });
        i = j;
    }
    out
}

/// A `${...}` / `#{...}` interpolation written *inside* a string literal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StringInterp {
    /// Whole string literal including quotes (and raw prefix).
    pub(crate) string: Range<usize>,
    /// The interpolation (`${` through `}`).
    pub(crate) range: Range<usize>,
    /// Expression body between the braces.
    pub(crate) body: Range<usize>,
    pub(crate) legacy: bool,
    pub(crate) raw: bool,
}

/// Whether `at` is inside a string literal (returns its range) in `text`.
pub(crate) fn string_range_at(text: &str, at: usize) -> Option<(Range<usize>, bool)> {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let raw = (b[i] == b'r' || b[i] == b'R')
            && i + 1 < b.len()
            && matches!(b[i + 1], b'"' | b'\'')
            && (i == 0 || !is_ident(b[i - 1]));
        if raw || b[i] == b'"' || b[i] == b'\'' {
            let start = i;
            let mut q = i;
            if raw {
                q += 1;
            }
            let quote = b[q];
            let mut j = q + 1;
            while j < b.len() {
                if !raw && b[j] == b'\\' {
                    j = (j + 2).min(b.len());
                    continue;
                }
                if b[j] == quote {
                    j += 1;
                    break;
                }
                if !raw && b[j] == b'\n' {
                    break;
                }
                j += 1;
            }
            if at >= start && at < j {
                return Some((start..j, raw));
            }
            i = j;
            continue;
        }
        if b[i] == b'<' && i + 1 < b.len() && b[i + 1] == b'#' {
            // Skip directive tags; their quotes are expression strings that
            // are handled as expression tokens, not standalone template text.
            if let Some(gt) = find_close(text, i + 2, b'>') {
                i = gt + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// `${...}` and legacy `#{...}` interpolations embedded in non-raw string
/// literals. Raw strings (`r"..."`, `r'...'`) never interpolate.
pub(crate) fn string_interpolations(text: &str) -> Vec<StringInterp> {
    let b = text.as_bytes();
    let (tags, comments) = &*cached_tags(text);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let raw = (b[i] == b'r' || b[i] == b'R')
            && i + 1 < b.len()
            && matches!(b[i + 1], b'"' | b'\'')
            && (i == 0 || !is_ident(b[i - 1]));
        if !(raw || b[i] == b'"' || b[i] == b'\'') {
            i += 1;
            continue;
        }
        let start = i;
        let mut q = i;
        if raw {
            q += 1;
        }
        let quote = b[q];
        let mut j = q + 1;
        let mut inner: Vec<(usize, bool)> = Vec::new();
        while j < b.len() {
            if raw {
                if b[j] == quote {
                    i = j + 1;
                    break;
                }
                j += 1;
                continue;
            }
            if b[j] == b'\\' {
                j = (j + 2).min(b.len());
                continue;
            }
            if (b[j] == b'$' || b[j] == b'#') && b.get(j + 1) == Some(&b'{') {
                inner.push((j, b[j] == b'#'));
                let close = find_close(text, j + 2, b'}').unwrap_or(b.len());
                j = (close + 1).min(b.len());
                continue;
            }
            if b[j] == quote || b[j] == b'\n' {
                j = if b[j] == quote { j + 1 } else { j };
                break;
            }
            j += 1;
        }
        if j <= i {
            j = i + 1;
        }
        let end = j.min(b.len());
        let string = start..end;
        for &(at, legacy) in &inner {
            let close = find_close(text, at + 2, b'}').unwrap_or(end.saturating_sub(1));
            let body = (at + 2).min(close)..close.min(text.len());
            out.push(StringInterp {
                string: string.clone(),
                range: at..(close + 1).min(text.len()),
                body,
                legacy,
                raw: false,
            });
        }
        i = end.max(i + 1);
    }
    let _ = (tags, comments);
    out
}

/// All interpolation ranges: template-level `${}`/`#{}` from the shared
/// scanner plus those nested inside string literals.
pub(crate) fn all_interpolations(text: &str) -> Vec<Interp> {
    let mut out = (*cached_interps(text)).clone();
    for si in string_interpolations(text) {
        out.push(Interp { range: si.range, body: si.body, closed: true });
    }
    out.sort_by_key(|x| x.range.start);
    out.dedup_by_key(|x| x.range.start);
    out
}

/// Enclosing string interpolation at `at`, if any.
pub(crate) fn string_interp_at(text: &str, at: usize) -> Option<StringInterp> {
    string_interpolations(text)
        .into_iter()
        .filter(|si| si.range.start <= at && at <= si.range.end)
        .min_by_key(|si| si.string.end - si.string.start)
}

/// All interpolations (template-level and inside strings) containing `at`.
pub(crate) fn interpolation_at(text: &str, at: usize) -> Option<Interp> {
    if let Some(si) = string_interp_at(text, at) {
        return Some(Interp { range: si.range, body: si.body, closed: true });
    }
    all_interpolations(text)
        .into_iter()
        .filter(|i| i.range.start <= at && at <= i.range.end)
        .min_by_key(|i| i.range.end - i.range.start)
}

/// Raw string literal ranges (`r"..."` / `r'...'`) in `text`.
pub(crate) fn raw_string_ranges(text: &str) -> Vec<Range<usize>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < b.len() {
        if (b[i] == b'r' || b[i] == b'R')
            && matches!(b[i + 1], b'"' | b'\'')
            && (i == 0 || !is_ident(b[i - 1]))
        {
            let quote = b[i + 1];
            let mut j = i + 2;
            while j < b.len() && b[j] != quote {
                j += 1;
            }
            if j < b.len() {
                j += 1;
            }
            out.push(i..j);
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// A lambda (`x -> ...`, `(x, y) -> ...`) parameter and the expression range
/// over which it is in scope.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LambdaParam {
    pub(crate) name: String,
    pub(crate) range: Range<usize>,
    pub(crate) arrow: usize,
    /// Byte range from the arrow to the end of the enclosing argument list /
    /// expression: the parameter is visible here.
    pub(crate) scope: Range<usize>,
}

/// Find the end of a lambda body starting after `->`: stops at a top-level
/// `,` / `)` / `]` / `}` / `;` or the end of the line.
fn lambda_scope_end(text: &str, from: usize, limit: usize) -> usize {
    let b = text.as_bytes();
    let mut i = from;
    let mut depth = 0i32;
    let mut quote = 0u8;
    while i < limit {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b',' if depth == 0 => return i,
            b';' | b'\n' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    i.min(limit)
}

/// Parse all lambda arrow parameters in `text` (outside comments and string
/// literals). Supports `x -> x.name`, `(x, y) -> x + y` and nested lambdas.
pub(crate) fn lambda_params(text: &str) -> Vec<LambdaParam> {
    let (_, comments) = &*cached_tags(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if in_comment(i, comments) {
            i += 1;
            continue;
        }
        if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b'\\' {
                    j = (j + 2).min(b.len());
                    continue;
                }
                if b[j] == q {
                    j += 1;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if b[i] == b'-' && i + 1 < b.len() && b[i + 1] == b'>' {
            let arrow = i;
            // Look left past whitespace.
            let mut left = i;
            while left > 0 && b[left - 1].is_ascii_whitespace() {
                left -= 1;
            }
            let scope_end = lambda_scope_end(text, arrow + 2, b.len());
            if left > 0 && b[left - 1] == b')' {
                // Find the matching opening parenthesis.
                let mut depth = 1i32;
                let mut k = left - 1;
                while k > 0 {
                    k -= 1;
                    if b[k] == b')' {
                        depth += 1;
                    } else if b[k] == b'(' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                let member_call = k > 0 && matches!(b[k - 1], b'.' | b'?');
                if depth == 0 && b.get(k) == Some(&b'(') && !member_call {
                    let inner = &text[k + 1..left - 1];
                    for (s, e) in split_top_level(inner) {
                        let seg = &inner[s..e];
                        let trimmed = seg.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let name_len = trimmed.bytes().take_while(|c| is_ident(*c)).count();
                        if name_len == 0 || !valid_name(&trimmed[..name_len]) {
                            continue;
                        }
                        let lead = seg.len() - seg.trim_start().len();
                        let start = k + 1 + s + lead;
                        let name = trimmed[..name_len].to_string();
                        out.push(LambdaParam {
                            name,
                            range: start..start + name_len,
                            arrow,
                            scope: arrow + 2..scope_end,
                        });
                    }
                }
            } else if left > 0 {
                let end = left;
                let mut start = end;
                while start > 0 && is_ident(b[start - 1]) {
                    start -= 1;
                }
                let member_access = start > 0 && matches!(b[start - 1], b'.' | b'?');
                if start < end && !member_access && valid_name(&text[start..end]) {
                    out.push(LambdaParam {
                        name: text[start..end].to_string(),
                        range: start..end,
                        arrow,
                        scope: arrow + 2..scope_end,
                    });
                }
            }
            i = arrow + 2;
            continue;
        }
        i += 1;
    }
    out
}

/// Innermost lambda parameter visible at `at`, if any.
pub(crate) fn lambda_param_at(text: &str, at: usize) -> Option<LambdaParam> {
    lambda_params(text)
        .into_iter()
        .filter(|p| p.scope.start <= at && at <= p.scope.end)
        .max_by_key(|p| p.scope.start)
}

/// Lambda parameter declaration whose name range contains `at`.
pub(crate) fn lambda_param_decl_at(text: &str, at: usize) -> Option<LambdaParam> {
    lambda_params(text)
        .into_iter()
        .find(|p| p.range.start <= at && at <= p.range.end)
}

/// Whether `at` lies inside a string interpolation body (inside a string
/// literal). Used to allow completion/hover where ordinary text would be
/// ignored.
pub(crate) fn in_string_interpolation(text: &str, at: usize) -> bool {
    string_interp_at(text, at).is_some_and(|si| si.body.start <= at && at <= si.body.end)
}

// ---- Expression syntax diagnostics -------------------------------------------------

/// Where an expression range came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExprCtx {
    Interpolation,
    Directive(String),
    Default,
}

#[derive(Clone, Debug)]
pub(crate) struct ExprRange {
    pub(crate) range: Range<usize>,
    pub(crate) ctx: ExprCtx,
}

/// Expression ranges of a template: interpolations, string interpolations
/// and the expression part of directive arguments. Shared by syntax, type,
/// spelling and lambda checks so they agree on what is code.
pub(crate) fn expression_ranges(text: &str) -> Vec<ExprRange> {
    let mut out = Vec::new();
    for interp in all_interpolations(text) {
        if interp.body.start <= interp.body.end {
            out.push(ExprRange { range: interp.body, ctx: ExprCtx::Interpolation });
        }
    }
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        let Some(arg) = tag.argument.clone() else { continue };
        let raw = &text[arg.clone()];
        let trimmed = raw.trim_start();
        let lead = raw.len() - trimmed.len();
        let base = arg.start + lead;
        let seg = match tag.name.as_str() {
            "if" | "elseif" | "switch" | "case" | "return" | "nested" | "escape" => {
                Some((base, arg.end, tag.name.as_str()))
            }
            "assign" | "global" | "local" => raw.find('=').filter(|_| {
                // `==` is a comparison, not an assignment; the first `=` in an
                // assignment header is single and not part of `==`/`!=`/`<=`.
                let at = raw.find('=').unwrap_or(0);
                let prev = raw.as_bytes().get(at.wrapping_sub(1)).copied();
                let next = raw.as_bytes().get(at + 1).copied();
                next != Some(b'=') && !matches!(prev, Some(b'!' | b'<' | b'>' | b'='))
            }).map(|eq| (base + eq + 1, arg.end, "assign")),
            "list" => {
                let as_at = raw.find(" as ").or_else(|| raw.find(" as\t")).or_else(|| raw.find("\tas "));
                Some(match as_at {
                    Some(at) => (base, base + at, "list"),
                    None => (base, arg.end, "list"),
                })
            }
            "items" => None,
            "ftl" | "include" | "import" | "namespace" | "setting" | "visit" | "recurse" => None,
            "macro" | "function" => None,
            _ => None,
        };
        if let Some((start, end, name)) = seg {
            if start < end {
                out.push(ExprRange { range: start..end, ctx: ExprCtx::Directive(name.to_string()) });
            }
        }
    }
    out.sort_by_key(|r| r.range.start);
    out
}

/// Whether `at` lies inside any expression range.
pub(crate) fn in_expression(text: &str, at: usize) -> bool {
    expression_ranges(text).iter().any(|r| r.range.start <= at && at < r.range.end)
}

const ALLOWED_ESCAPES: &[u8] = b"nrtbflga\"'\\$#xu";

/// Check one expression range for structural syntax errors: unbalanced
/// brackets, bad operators, missing operands, malformed literals and broken
/// `?` chains. Returns byte-range problems with quick fixes where available.
pub(crate) fn check_expression_syntax(text: &str, range: Range<usize>, out: &mut Vec<Problem>) {
    let start = range.start.min(text.len());
    let end = range.end.min(text.len());
    let toks = lex_expr_tokens(text, start, end);
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut prev_operand = false;
    let mut prev_tok: Option<&ETok> = None;
    for (idx, tok) in toks.iter().enumerate() {
        let s = tok.text(text);
        match tok.kind {
            ETokKind::Str => {
                let quote = if s.starts_with(['r', 'R']) { 1 } else { 0 };
                let raw = quote == 1;
                let bytes = s.as_bytes();
                let q = bytes.get(quote).copied().unwrap_or(b'"');
                let closed = s.len() > quote + 1 && bytes.last() == Some(&q);
                if !closed {
                    out.push(Problem {
                        range: tok.start..tok.end,
                        severity: Severity::Error,
                        message: "字符串字面量未闭合".into(),
                        code: "expression-syntax",
                        fix: Some(Fix::InsertText { text: (q as char).to_string(), at: tok.end }),
                    });
                } else if !raw {
                    // Validate escape sequences in the literal body.
                    let body = &text[(tok.start + 1)..(tok.end - 1)];
                    let bb = body.as_bytes();
                    let mut k = 0;
                    while k + 1 < bb.len() {
                        if bb[k] == b'\\' {
                            let next = bb[k + 1];
                            if !ALLOWED_ESCAPES.contains(&next) {
                                let bad_at = tok.start + 1 + k;
                                out.push(Problem {
                                    range: bad_at..bad_at + 2,
                                    severity: Severity::Warning,
                                    message: format!("非法的字符串转义序列 `\\{}`", next as char),
                                    code: "expression-syntax",
                                    fix: Some(Fix::Remove { range: bad_at..bad_at + 1 }),
                                });
                            }
                            k += 2;
                            continue;
                        }
                        k += 1;
                    }
                }
                prev_operand = true;
            }
            ETokKind::Ident => {
                if s.starts_with('?') {
                    if s.len() == 1 || (analyze_prev(prev_tok, prev_operand) == PrevKind::Operator) {
                        out.push(Problem {
                            range: tok.start..tok.end,
                            severity: Severity::Error,
                            message: "`?` 后缺少内建函数名".into(),
                            code: "expression-syntax",
                            fix: None,
                        });
                    }
                    prev_operand = true;
                } else if matches!(s, "and" | "or" | "in" | "gt" | "lt" | "gte" | "lte" | "eq" | "ne") {
                    check_binary(tok, prev_operand, toks.get(idx + 1), text, out);
                    prev_operand = false;
                } else if s == "not" {
                    prev_operand = false;
                } else {
                    prev_operand = true;
                }
            }
            ETokKind::Number => prev_operand = true,
            ETokKind::Punct => match s {
                "(" | "[" | "{" => {
                    stack.push((s.as_bytes()[0], tok.start));
                    prev_operand = false;
                }
                ")" | "]" | "}" => {
                    let open = match s {
                        ")" => b'(',
                        "]" => b'[',
                        _ => b'{',
                    };
                    match stack.pop() {
                        Some((c, _)) if c == open => {}
                        Some((c, at)) => {
                            out.push(Problem {
                                range: tok.start..tok.end,
                                severity: Severity::Error,
                                message: format!("括号不匹配：`{}` 未闭合或错配", c as char),
                                code: "expression-syntax",
                                fix: None,
                            });
                            stack.push((c, at));
                        }
                        None => out.push(Problem {
                            range: tok.start..tok.end,
                            severity: Severity::Error,
                            message: format!("多余的右括号 `{s}`"),
                            code: "expression-syntax",
                            fix: Some(Fix::Remove { range: tok.start..tok.end }),
                        }),
                    }
                    prev_operand = true;
                }
                "," | ":" => prev_operand = false,
                "." => {
                    if !prev_operand {
                        out.push(Problem {
                            range: tok.start..tok.end,
                            severity: Severity::Error,
                            message: "`.` 前缺少对象".into(),
                            code: "expression-syntax",
                            fix: None,
                        });
                    }
                    if toks.get(idx + 1).is_none() {
                        out.push(Problem {
                            range: tok.start..tok.end,
                            severity: Severity::Error,
                            message: "`.` 后缺少属性名".into(),
                            code: "expression-syntax",
                            fix: None,
                        });
                    }
                    prev_operand = false;
                }
                ".." => {
                    check_binary(tok, prev_operand, toks.get(idx + 1), text, out);
                    prev_operand = false;
                }
                _ => {}
            },
            ETokKind::Op => {
                if matches!(s, "&&" | "||" | "??" | "===" | "!==" | "=>" | "<>" | "**") {
                    let hint = match s {
                        "&&" => Some("and"),
                        "||" => Some("or"),
                        "??" => Some("!"),
                        "===" => Some("=="),
                        "!==" => Some("!="),
                        _ => None,
                    };
                    out.push(Problem {
                        range: tok.start..tok.end,
                        severity: Severity::Error,
                        message: format!("FreeMarker 不支持运算符 `{s}`"),
                        code: "expression-syntax",
                        fix: hint.map(|h| Fix::Replace { range: tok.start..tok.end, text: h.to_string() }),
                    });
                    prev_operand = false;
                    continue;
                }
                if matches!(s, "!" | "+" | "-") && !prev_operand {
                    // Unary prefix operator: still expects an operand next.
                    let next_ok = toks.get(idx + 1).is_some_and(|n| {
                        matches!(n.kind, ETokKind::Ident | ETokKind::Number | ETokKind::Str)
                            || matches!(n.text(text), "(" | "[" | "{" | "!" | "+" | "-")
                    });
                    if !next_ok {
                        out.push(Problem {
                            range: tok.start..tok.end,
                            severity: Severity::Error,
                            message: format!("一元运算符 `{s}` 右侧缺少操作数"),
                            code: "expression-syntax",
                            fix: None,
                        });
                    }
                    prev_operand = false;
                } else {
                    check_binary(tok, prev_operand, toks.get(idx + 1), text, out);
                    prev_operand = false;
                }
            }
            ETokKind::Other => {
                out.push(Problem {
                    range: tok.start..tok.end,
                    severity: Severity::Error,
                    message: format!("表达式中出现非法字符 `{s}`"),
                    code: "expression-syntax",
                    fix: None,
                });
                prev_operand = false;
            }
        }
        prev_tok = Some(tok);
    }
    for (c, at) in stack {
        out.push(Problem {
            range: at..(at + 1).min(text.len()),
            severity: Severity::Error,
            message: format!("括号 `{}` 未闭合", c as char),
            code: "expression-syntax",
            fix: Some(Fix::InsertText { text: (c as char).to_string(), at: end }),
        });
    }
    let _ = end;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrevKind {
    Operand,
    Operator,
}

fn analyze_prev(prev: Option<&ETok>, prev_operand: bool) -> PrevKind {
    if prev_operand {
        return PrevKind::Operand;
    }
    if prev.is_some() {
        PrevKind::Operator
    } else {
        PrevKind::Operator
    }
}

fn check_binary(tok: &ETok, prev_operand: bool, next: Option<&ETok>, text: &str, out: &mut Vec<Problem>) {
    let op = tok.text(text);
    if !prev_operand {
        out.push(Problem {
            range: tok.start..tok.end,
            severity: Severity::Error,
            message: format!("运算符 `{op}` 左侧缺少操作数"),
            code: "expression-syntax",
            fix: None,
        });
    }
    let next_ok = next.is_some_and(|n| {
        let nt = n.text(text);
        match n.kind {
            ETokKind::Ident | ETokKind::Number | ETokKind::Str => true,
            ETokKind::Punct => matches!(nt, "(" | "[" | "{" | "."),
            ETokKind::Op => matches!(nt, "!" | "+" | "-"),
            ETokKind::Other => false,
        }
    });
    if !next_ok {
        out.push(Problem {
            range: tok.start..tok.end,
            severity: Severity::Error,
            message: format!("运算符 `{op}` 右侧缺少操作数"),
            code: "expression-syntax",
            fix: None,
        });
    }
}

// ---- Lightweight type inference ----------------------------------------------------

use std::collections::HashMap;

/// Inferred variable types for a document, keyed by variable name.
#[derive(Clone, Debug, Default)]
pub(crate) struct TypeEnv {
    pub(crate) vars: HashMap<String, ExprType>,
}

/// Infer the type of a short expression from literals, variables in `env`
/// and the trailing built-in. Deliberately conservative: unknown stays
/// `Unknown` rather than guessing.
pub(crate) fn infer_expr_type(expr: &str, env: &TypeEnv) -> ExprType {
    let mut s = expr.trim();
    if s.is_empty() {
        return ExprType::Unknown;
    }
    // Strip balanced outer parentheses.
    loop {
        if s.starts_with('(') && s.ends_with(')') && find_close(s, 1, b')') == Some(s.len() - 1) {
            s = s[1..s.len() - 1].trim();
        } else {
            break;
        }
    }
    if s.starts_with("r\"") || s.starts_with("r'") || s.starts_with('"') || s.starts_with('\'') {
        return ExprType::String;
    }
    if s == "true" || s == "false" {
        return ExprType::Boolean;
    }
    if s.starts_with('[') {
        return ExprType::Sequence;
    }
    if s.starts_with('{') {
        return ExprType::Hash;
    }
    let b = s.as_bytes();
    if b[0].is_ascii_digit()
        || ((b[0] == b'+' || b[0] == b'-' || b[0] == b'.') && b.get(1).is_some_and(|c| c.is_ascii_digit()))
    {
        return ExprType::Number;
    }
    // `base?builtin(...)` or chained builtins: use the last top-level `?`.
    if let Some(q) = find_last_builtin_marker(s) {
        let after = &s[q + 1..];
        let name_len = after.bytes().take_while(|c| is_ident(*c)).count();
        let name = &after[..name_len];
        if !name.is_empty() {
            // `?default(fallback)` takes the fallback's type.
            if name == "default" {
                let rest = after[name_len..].trim_start();
                if let Some(inner) = rest.strip_prefix('(') {
                    let end = find_close(inner, 0, b')').unwrap_or(inner.len());
                    let fallback = &inner[..end];
                    // `default` often has commas inside collections; a plain
                    // fallback still gives a useful hint.
                    if !fallback.trim().is_empty() {
                        let t = infer_expr_type(fallback, env);
                        if t != ExprType::Unknown {
                            return t;
                        }
                    }
                }
            }
            let t = ExprType::from_builtin(name);
            if t != ExprType::Unknown {
                return t;
            }
            if name == "filter" || name == "map" {
                return ExprType::Sequence;
            }
            if name == "parent" {
                return ExprType::Node;
            }
        }
        let receiver = s[..q].trim_end();
        // `expr?upper_case` keeps receiver's type only for string transforms;
        // other builtins with unknown results stay unknown.
        if receiver.ends_with("size") || receiver.ends_with("length") {
            return ExprType::Number;
        }
    }
    // Identifier lookup (ignore method calls and member chains).
    if valid_name(s) {
        if let Some(t) = env.vars.get(s) {
            return *t;
        }
    }
    ExprType::Unknown
}

/// Index of the last `?` that starts a builtin (preceded by an operand and
/// followed by an identifier), outside strings.
fn find_last_builtin_marker(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut quote = 0u8;
    let mut last = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = c;
            i += 1;
            continue;
        }
        if c == b'?' {
            if i > 0 && is_ident(b[i - 1]) && b.get(i + 1).is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_') {
                last = Some(i);
            }
        }
        i += 1;
    }
    last
}

/// Infer variable types from assignments, loop variables and parameter
/// defaults. Runs a few passes so `a` then `b = a?size` resolves.
pub(crate) fn infer_types(text: &str) -> TypeEnv {
    let mut env = TypeEnv::default();
    let (tags, comments) = &*cached_tags(text);
    for _ in 0..3 {
        for tag in tags.iter() {
            if tag.closing || in_comment(tag.range.start, comments) {
                continue;
            }
            let Some(arg) = tag.argument.clone() else { continue };
            let raw = &text[arg.clone()];
            match tag.name.as_str() {
                "assign" | "global" | "local" => {
                    let Some(eq) = raw.find('=') else { continue };
                    if raw.as_bytes().get(eq + 1) == Some(&b'=') {
                        continue;
                    }
                    let lhs = raw[..eq].trim();
                    let name = lhs.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or("");
                    if !valid_name(name) {
                        continue;
                    }
                    let rhs = raw[eq + 1..].trim();
                    let t = infer_expr_type(rhs, &env);
                    if t != ExprType::Unknown {
                        env.vars.insert(name.to_string(), t);
                    }
                    // `x = a` copies the inferred type; already covered.
                }
                "list" => {
                    let Some(as_at) = raw.find(" as ").or_else(|| raw.find(" as\t")) else { continue };
                    let source = raw[..as_at].trim();
                    let seq = infer_expr_type(source, &env);
                    if seq == ExprType::Sequence {
                        let after = raw[as_at + 4..].trim_start();
                        let name = after.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or("");
                        if valid_name(name) {
                            // A list of hashes/maps commonly yields a hash, but
                            // without element types the item is unknown unless
                            // the source is a literal sequence of literals.
                            if let Some(elem) = sequence_element_type(source, &env) {
                                env.vars.insert(name.to_string(), elem);
                            }
                        }
                        let rest = after[name.len()..].trim_start().trim_start_matches(',');
                        if let Some(idx_name) = rest.trim().split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next() {
                            if valid_name(idx_name) {
                                env.vars.insert(idx_name.to_string(), ExprType::Number);
                            }
                        }
                    }
                }
                "macro" | "function" => {
                    // Parameter defaults give parameter types; parse via
                    // header segments after the declaration name.
                    let trimmed = raw.trim_start();
                    let lead = raw.len() - trimmed.len();
                    let name_len = trimmed.bytes().take_while(|c| is_ident(*c)).count();
                    let after = &trimmed[name_len..];
                    if let Some(open) = after.find('(') {
                        let body = &after[open + 1..];
                        let close = find_close(body, 0, b')').unwrap_or(body.len());
                        for (s, e) in split_top_level(&body[..close]) {
                            let seg = &body[s..e];
                            let Some(eq) = seg.find('=') else { continue };
                            let pname = seg[..eq].trim();
                            let default = seg[eq + 1..].trim();
                            if valid_name(pname) {
                                let t = infer_expr_type(default, &env);
                                if t != ExprType::Unknown {
                                    env.vars.insert(pname.to_string(), t);
                                }
                            }
                        }
                    }
                    let _ = lead;
                }
                _ => {}
            }
        }
    }
    env
}

/// Element type of a literal sequence (`[1, 2]`, `["a"]`), when all elements
/// agree; otherwise `None`.
fn sequence_element_type(source: &str, env: &TypeEnv) -> Option<ExprType> {
    let s = source.trim();
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let mut found: Option<ExprType> = None;
    for (a, b) in split_top_level(inner) {
        let t = infer_expr_type(&inner[a..b], env);
        if t == ExprType::Unknown {
            continue;
        }
        match found {
            None => found = Some(t),
            Some(prev) if prev != t => return None,
            _ => {}
        }
    }
    found
}

/// Built-in result type for the receiver expression immediately before a
/// caret that is completing `?prefix`. `None` means "do not filter".
pub(crate) fn completion_receiver_type(text: &str, at: usize) -> Option<ExprType> {
    let before = text[..at.min(text.len())].trim_end();
    let q = before.rfind('?')?;
    let tail = &before[q + 1..];
    if !tail.bytes().all(is_ident) {
        return None;
    }
    let receiver = before[..q].trim_end();
    if receiver.is_empty() {
        return None;
    }
    // Take the trailing identifier / literal / member chain ending at q.
    let b = receiver.as_bytes();
    let mut start = b.len();
    if matches!(b[start - 1], b'"' | b'\'') {
        let quote = b[start - 1];
        let mut i = start - 1;
        while i > 0 {
            i -= 1;
            if b[i] == quote && (i == 0 || b[i - 1] != b'\\') {
                start = i;
                break;
            }
        }
        // include a raw-string prefix
        if start > 0 && matches!(b[start - 1], b'r' | b'R') {
            start -= 1;
        }
    } else if b[start - 1] == b')' || b[start - 1] == b']' {
        // Find the matching opening bracket, then step back over a call name.
        let mut depth = 0i32;
        let mut i = start;
        while i > 0 {
            i -= 1;
            match b[i] {
                b')' | b']' => depth += 1,
                b'(' | b'[' => {
                    depth -= 1;
                    if depth == 0 {
                        start = i;
                        break;
                    }
                }
                _ => {}
            }
        }
    } else {
        while start > 0 && (is_ident(b[start - 1]) || b[start - 1] == b'.' || b[start - 1] == b')' || b[start - 1] == b']') {
            start -= 1;
        }
    }
    let receiver = receiver[start..].trim();
    if receiver.is_empty() {
        return None;
    }
    let env = infer_types(text);
    let t = infer_expr_type(receiver, &env);
    (t != ExprType::Unknown).then_some(t)
}

// ---- Built-in argument / format validation ----------------------------------------

/// `(min, max)` argument counts for built-ins with optional arguments.
pub(crate) const BUILTIN_ARG_COUNTS: &[(&str, usize, usize)] = &[
    ("replace", 2, 3),
    ("substring", 1, 2),
    ("split", 1, 2),
    ("join", 1, 2),
    ("seq_index_of", 1, 2),
    ("seq_last_index_of", 1, 2),
    ("seq_contains", 1, 1),
    ("index_of", 1, 2),
    ("last_index_of", 1, 2),
    ("matches", 1, 1),
    ("chunk", 1, 1),
    ("round", 0, 3),
    ("word_wrap", 0, 2),
    ("default", 1, 1),
    ("filter", 1, 1),
    ("map", 1, 1),
    ("then", 2, 2),
    ("take", 1, 1),
    ("drop", 1, 1),
    ("sort_by", 1, 1),
    ("group_by", 1, 1),
    ("keep_after", 1, 1),
    ("keep_before", 1, 1),
    ("keep_after_last", 1, 1),
    ("keep_before_last", 1, 1),
    ("starts_with", 1, 1),
    ("ends_with", 1, 1),
    ("contains", 1, 1),
    ("ensure_starts_with", 1, 2),
    ("remove_beginning", 1, 1),
    ("remove_ending", 1, 1),
    ("left_pad", 1, 2),
    ("right_pad", 1, 2),
    ("string", 0, 2),
    ("number", 0, 2),
    ("boolean", 0, 2),
    ("date", 0, 1),
    ("time", 0, 1),
    ("datetime", 0, 1),
    ("number_to_date", 0, 1),
    ("number_to_datetime", 0, 1),
    ("number_to_time", 0, 1),
    ("children", 0, 1),
    ("api", 1, 2),
    ("has_api", 1, 1),
    ("eval", 1, 1),
    ("interpret", 0, 1),
];

fn builtin_arg_count(name: &str) -> Option<(usize, usize)> {
    BUILTIN_ARG_COUNTS.iter().find(|(n, _, _)| *n == name).map(|(_, a, b)| (*a, *b))
}

/// Validate format strings in `?string(...)`, `?number(...)`, `?replace(...)`
/// and `?split(...)` calls: unknown date-format letters, invalid replace flags
/// and clearly malformed decimal patterns. `text[args]` is the raw text
/// between the call parentheses.
pub(crate) fn check_builtin_format(name: &str, text: &str, args: Range<usize>, out: &mut Vec<Problem>) {
    let raw = &text[args.clone()];
    let segments = split_top_level(raw);
    let seg_range = |idx: usize| -> Option<Range<usize>> {
        let (s, e) = *segments.get(idx)?;
        let lead = raw[s..e].len() - raw[s..e].trim_start().len();
        Some((args.start + s + lead)..(args.start + e))
    };
    let unquote = |seg: Range<usize>| -> Option<(String, usize)> {
        let t = text[seg.clone()].trim();
        let b = t.as_bytes();
        if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
            Some((t[1..t.len() - 1].to_string(), seg.start + text[seg.clone()].len() - text[seg].trim_start().len() + 1))
        } else {
            None
        }
    };
    match name {
        "string" => {
            // Only a single string-literal argument is a date/number format.
            let Some(seg) = seg_range(0) else { return };
            let Some((fmt, base)) = unquote(seg.clone()) else { return };
            // Skip numeric-only patterns (no letters at all).
            if !fmt.bytes().any(|c| c.is_ascii_alphabetic()) {
                return;
            }
            let mut quote = false;
            let mut i = 0;
            let fb = fmt.as_bytes();
            let allowed = b"yYuMdDhHmsSEeFwWakKzZXxQqGLc";
            while i < fb.len() {
                let c = fb[i];
                if c == b'\'' {
                    quote = !quote;
                    i += 1;
                    continue;
                }
                if !quote && c.is_ascii_alphabetic() && !allowed.contains(&c) {
                    let at = base + i;
                    out.push(Problem {
                        range: at..at + 1,
                        severity: Severity::Warning,
                        message: format!("未知的日期格式字母 `{}`", c as char),
                        code: "builtin-arg",
                        fix: None,
                    });
                }
                i += 1;
            }
            if quote {
                out.push(Problem {
                    range: seg,
                    severity: Severity::Warning,
                    message: "日期格式字符串中的单引号未闭合".into(),
                    code: "builtin-arg",
                    fix: None,
                });
            }
        }
        "number" => {
            let Some(seg) = seg_range(0) else { return };
            let Some((fmt, base)) = unquote(seg.clone()) else { return };
            let fb = fmt.as_bytes();
            let allowed = b"0#.,;%E+-'";
            let mut i = 0;
            while i < fb.len() {
                let c = fb[i];
                if c.is_ascii_alphabetic() && !allowed.contains(&c) {
                    let at = base + i;
                    out.push(Problem {
                        range: at..at + 1,
                        severity: Severity::Warning,
                        message: format!("未知的数字格式字符 `{}`", c as char),
                        code: "builtin-arg",
                        fix: None,
                    });
                }
                i += 1;
            }
            if !fb.iter().any(|c| matches!(c, b'0' | b'#')) {
                out.push(Problem {
                    range: seg,
                    severity: Severity::Warning,
                    message: "数字格式模式缺少 `0` 或 `#` 占位符".into(),
                    code: "builtin-arg",
                    fix: None,
                });
            }
        }
        "replace" | "split" => {
            let idx = if name == "replace" { 2 } else { 1 };
            let Some(seg) = seg_range(idx) else { return };
            let Some((flags, base)) = unquote(seg.clone()) else { return };
            let allowed = b"irmcsf";
            let bad: Vec<usize> = flags
                .bytes()
                .enumerate()
                .filter(|(_, c)| !allowed.contains(c))
                .map(|(i, _)| i)
                .collect();
            if !bad.is_empty() {
                // One fix removes every invalid flag character; the message
                // names the first offender.
                let first = bad[0];
                let mut cleaned = flags.clone();
                for &i in bad.iter().rev() {
                    cleaned.remove(i);
                }
                let at = base + first;
                out.push(Problem {
                    range: at..at + 1,
                    severity: Severity::Warning,
                    message: format!("非法的 `?{name}` 标志 `{}`（允许 i r m c s f）", flags.as_bytes()[first] as char),
                    code: "builtin-arg",
                    fix: Some(Fix::Replace { range: (base)..(base + flags.len()), text: cleaned }),
                });
            }
        }
        _ => {}
    }
}

/// Scan `?builtin(...)` calls in expression ranges: argument counts (from
/// `BUILTIN_ARG_COUNTS`) and format strings. Also checks unknown builtins
/// only when `known` is supplied (the base diagnostics handle that already).
pub(crate) fn check_builtin_arguments(text: &str, out: &mut Vec<Problem>) {
    let ranges = expression_ranges(text);
    for er in ranges {
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        let mut i = 0;
        while i + 1 < toks.len() {
            let tok = &toks[i];
            let s = tok.text(text);
            if tok.kind == ETokKind::Ident && s.starts_with('?') && s.len() > 1 {
                let name = &s[1..];
                if toks.get(i + 1).is_some_and(|n| n.text(text) == "(") {
                    // Find matching close paren.
                    let open = &toks[i + 1];
                    let mut depth = 1i32;
                    let mut j = i + 2;
                    while j < toks.len() {
                        match toks[j].text(text) {
                            "(" => depth += 1,
                            ")" => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    if depth == 0 && j < toks.len() {
                        let args = (open.end)..toks[j].start;
                        if let Some((min, max)) = builtin_arg_count(name) {
                            let body = text[args.clone()].trim();
                            let count = if body.is_empty() { 0 } else { split_top_level(body).len() };
                            if count < min || count > max {
                                out.push(Problem {
                                    range: tok.start..tok.end,
                                    severity: Severity::Warning,
                                    message: if min == max {
                                        format!("`?{name}` 需要 {min} 个参数，实际传入 {count} 个")
                                    } else {
                                        format!("`?{name}` 需要 {min} 到 {max} 个参数，实际传入 {count} 个")
                                    },
                                    code: "builtin-arg",
                                    fix: None,
                                });
                            }
                        }
                        if matches!(name, "string" | "number" | "replace" | "split") {
                            check_builtin_format(name, text, args, out);
                        }
                    }
                }
            }
            i += 1;
        }
    }
}

/// Concrete receiver type directly before a built-in on the same expression:
/// `name?upper_case` -> type of `name` in `env`; `"x"?length` -> String.
pub(crate) fn receiver_type_before(text: &str, q_at: usize, env: &TypeEnv) -> Option<ExprType> {
    let before = text[..q_at].trim_end();
    let b = before.as_bytes();
    if b.is_empty() {
        return None;
    }
    let mut start = b.len();
    if matches!(b[start - 1], b'"' | b'\'') {
        let quote = b[start - 1];
        let mut i = start - 1;
        while i > 0 {
            i -= 1;
            if b[i] == quote && (i == 0 || b[i - 1] != b'\\') {
                start = i;
                break;
            }
        }
        if start > 0 && matches!(b[start - 1], b'r' | b'R') {
            start -= 1;
        }
    } else {
        while start > 0 && (is_ident(b[start - 1]) || b[start - 1] == b'.') {
            start -= 1;
        }
    }
    let receiver = before[start..].trim();
    let t = infer_expr_type(receiver, env);
    (t != ExprType::Unknown).then_some(t)
}

/// Built-ins that work on any type are never reported as type mismatches.
const UNIVERSAL_BUILTINS: &[&str] = &[
    "is_string", "is_number", "is_date", "is_datetime", "is_time", "is_boolean", "is_sequence",
    "is_hash", "is_method", "is_macro", "is_node", "is_null", "is_temporal", "is_unknown_date_like",
    "is_directive", "is_function", "exists", "has_content", "default", "if_exists", "string",
    "c", "upper_case", "lower_case", "cap_first", "uncap_first", "capitalize", "trim",
    "chop_linebreak", "length", "size", "eval", "interpret", "boolean", "auto_esc",
];

/// Optional type-mismatch warnings: known receiver type vs built-in.
pub(crate) fn check_type_warnings(text: &str, out: &mut Vec<Problem>) {
    let env = infer_types(text);
    let ranges = expression_ranges(text);
    for er in ranges {
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        for tok in &toks {
            let s = tok.text(text);
            if tok.kind != ETokKind::Ident || !s.starts_with('?') || s.len() <= 1 {
                continue;
            }
            let name = &s[1..];
            if UNIVERSAL_BUILTINS.contains(&name) {
                continue;
            }
            if !BUILTINS.contains(&name) {
                continue;
            }
            // The token starts one byte before the builtin name.
            if let Some(t) = receiver_type_before(text, tok.start, &env) {
                if !t.accepts_builtin(name) {
                    out.push(Problem {
                        range: tok.start + 1..tok.end,
                        severity: Severity::Warning,
                        message: format!("`?{name}` 可能不适用于 {} 类型", t.label(Lang::Zh)),
                        code: "type",
                        fix: None,
                    });
                }
            }
        }
    }
}

// ---- Version compatibility and deprecation checks ---------------------------------

/// First FreeMarker version that provides a built-in (used for target-version
/// filtering and "not available yet" warnings).
pub(crate) fn builtin_min_version(name: &str) -> Option<(u16, u16, u16)> {
    match name {
        "filter" | "map" | "flatMap" => Some((2, 3, 29)),
        "take" | "drop" | "chunk" => Some((2, 3, 29)),
        "then" | "switch" => Some((2, 3, 31)),
        "api" | "has_api" => Some((2, 3, 27)),
        "is_temporal" | "is_unknown_date_like" => Some((2, 3, 30)),
        "markup" | "no_esc" => Some((2, 3, 24)),
        _ => None,
    }
}

/// Built-ins removed/deprecated in modern FreeMarker. Returns the version
/// since which the feature is deprecated and a bilingual explanation hint.
pub(crate) fn deprecated_builtin(name: &str) -> Option<(u16, u16, u16)> {
    match name {
        "html" | "xml" | "xhtml" => Some((2, 3, 24)),
        "default" => Some((2, 3, 29)),
        _ => None,
    }
}

/// Deprecation / target-version diagnostics. `#{...}` and old escaping
/// directives get quick fixes where semantics are preserved; deprecated
/// built-ins only warn because their replacement differs.
pub(crate) fn check_version_deprecations(text: &str, cfg: &Config, out: &mut Vec<Problem>) {
    let target = cfg.target_version;
    // Legacy `#{...}` numeric interpolation.
    for interp in cached_interps(text).iter() {
        if text.as_bytes().get(interp.range.start) == Some(&b'#') && !in_comment(interp.range.start, &cached_tags(text).1) {
            out.push(Problem {
                range: interp.range.start..interp.range.start + 2,
                severity: Severity::Warning,
                message: "旧式 `#{...}` 数字插值已弃用，请改用 `${...}` 或 `?c`".into(),
                code: "deprecated",
                fix: Some(Fix::Replace {
                    range: interp.range.start..interp.range.start + 2,
                    text: "${".to_string(),
                }),
            });
        }
    }
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        match tag.name.as_str() {
            "setting" => out.push(Problem {
                range: tag.name_range.clone(),
                severity: Severity::Warning,
                message: "`<#setting>` 已弃用；请在 `<#ftl>` 头部或配置中设置区域/格式".into(),
                code: "deprecated",
                fix: None,
            }),
            "escape" | "noescape" => out.push(Problem {
                range: tag.name_range.clone(),
                severity: Severity::Warning,
                message: format!("`<#{}>` 已弃用；请改用自动转义与 `?esc`/`?no_esc`", tag.name),
                code: "deprecated",
                fix: None,
            }),
            "ftl" => {
                if let Some(h) = parse_ftl_header(text) {
                    for (key, range, _) in &h.attributes {
                        let Some((a, b, c)) = ftl_attr_min_version(key) else { continue };
                        if target < FtlVersion(a, b, c) {
                            out.push(Problem {
                                range: range.clone(),
                                severity: Severity::Warning,
                                message: format!(
                                    "`<#ftl {key}>` 需要 FreeMarker {a}.{b}.{c}，目标版本为 {}",
                                    target.label()
                                ),
                                code: "deprecated",
                                fix: None,
                            });
                        }
                        if matches!(key.as_str(), "strip_whitespace" | "strip_text") {
                            out.push(Problem {
                                range: range.clone(),
                                severity: Severity::Warning,
                                message: format!("`{key}` 已弃用，请使用 `whitespace_stripping`"),
                                code: "deprecated",
                                fix: None,
                            });
                        }
                    }
                    if let Some(v) = &h.version {
                        if let Some(ver) = FtlVersion::parse(v) {
                            if ver > target {
                                if let Some((_, range, _)) = h.attributes.iter().find(|(k, _, _)| k == "version") {
                                    out.push(Problem {
                                        range: range.clone(),
                                        severity: Severity::Warning,
                                        message: format!("模板要求的版本 {v} 高于目标版本 {}", target.label()),
                                        code: "deprecated",
                                        fix: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // Built-ins in expression ranges.
    let ranges = expression_ranges(text);
    for er in ranges {
        for tok in lex_expr_tokens(text, er.range.start, er.range.end) {
            let s = tok.text(text);
            if tok.kind != ETokKind::Ident || !s.starts_with('?') || s.len() <= 1 {
                continue;
            }
            let name = &s[1..];
            if let Some(ver) = builtin_min_version(name) {
                if target < FtlVersion(ver.0, ver.1, ver.2) {
                    out.push(Problem {
                        range: tok.start + 1..tok.end,
                        severity: Severity::Warning,
                        message: format!(
                            "`?{name}` 需要 FreeMarker {}.{}.{}，目标版本为 {}",
                            ver.0, ver.1, ver.2, target.label()
                        ),
                        code: "deprecated",
                        fix: None,
                    });
                }
            }
            if let Some((a, b, c)) = deprecated_builtin(name) {
                if target >= FtlVersion(a, b, c) {
                    let replacement = match name {
                        "html" | "xml" | "xhtml" => "自动转义（或在需要时使用 `?no_esc`）",
                        "default" => "`!` 默认值运算符",
                        _ => "",
                    };
                    out.push(Problem {
                        range: tok.start + 1..tok.end,
                        severity: Severity::Warning,
                        message: format!(
                            "`?{name}` 自 {a}.{b}.{c} 起已弃用，建议改用 {replacement}"
                        ),
                        code: "deprecated",
                        fix: None,
                    });
                }
            }
        }
    }
}

// ---- Directive argument and context validation -------------------------------------

fn valid_dotted_target(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(valid_name)
}

/// Validate per-directive argument structure and literal template paths.
pub(crate) fn check_directive_arguments(text: &str, cfg: &Config, out: &mut Vec<Problem>) {
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || in_comment(tag.range.start, comments) {
            continue;
        }
        let raw = tag.argument.as_ref().map(|a| &text[a.clone()]).unwrap_or("");
        let trimmed = raw.trim();
        let arg = tag.argument.clone();
        let missing_expr = |what: &str, at: &Tag| Problem {
            range: at.name_range.clone(),
            severity: Severity::Error,
            message: format!("`<#{}>` 缺少{what}", at.name),
            code: "directive-args",
            fix: None,
        };
        match tag.name.as_str() {
            "if" | "elseif" | "switch" | "case" => {
                if trimmed.is_empty() || trimmed == "/>" || trimmed == "/" {
                    out.push(missing_expr("表达式", tag));
                } else if tag.name == "switch" && trimmed.split_whitespace().count() == 0 {
                    out.push(missing_expr("待匹配表达式", tag));
                }
            }
            "list" => {
                let as_pos = trimmed
                    .find(" as ")
                    .or_else(|| trimmed.find(" as\t"))
                    .or_else(|| trimmed.find("\tas "));
                match as_pos {
                    None => {
                        let at = arg.as_ref().map(|a| a.end).unwrap_or(tag.name_range.end);
                        out.push(Problem {
                            range: tag.name_range.clone(),
                            severity: Severity::Warning,
                            message: "`<#list>` 缺少 `as 循环变量`".into(),
                            code: "directive-args",
                            fix: Some(Fix::InsertText { text: " as item".into(), at }),
                        });
                    }
                    Some(at) => {
                        if trimmed[..at].trim().is_empty() {
                            out.push(missing_expr("序列表达式", tag));
                        }
                        let after = trimmed[at + 4..].trim();
                        let var = after.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or("");
                        if !valid_name(var) {
                            out.push(Problem {
                                range: tag.name_range.clone(),
                                severity: Severity::Error,
                                message: "`<#list>` 的 `as` 后缺少合法的循环变量名".into(),
                                code: "directive-args",
                                fix: None,
                            });
                        }
                    }
                }
            }
            "assign" | "global" | "local" => {
                if trimmed.is_empty() {
                    out.push(missing_expr("变量名", tag));
                    continue;
                }
                let eq = trimmed.find('=');
                let lhs = match eq {
                    Some(i) if trimmed.as_bytes().get(i + 1) != Some(&b'=') => trimmed[..i].trim(),
                    _ => trimmed,
                };
                if !valid_dotted_target(lhs) {
                    let start = arg.as_ref().map(|a| a.start).unwrap_or(tag.name_range.end)
                        + (raw.len() - raw.trim_start().len());
                    let end = start + lhs.len().min(raw.trim_start().len());
                    out.push(Problem {
                        range: start..end.max(start),
                        severity: Severity::Error,
                        message: format!("非法的 `<#{}>` 赋值目标 `{lhs}`", tag.name),
                        code: "directive-args",
                        fix: None,
                    });
                } else if let (Some(i), Some(a)) = (eq, arg.as_ref()) {
                    if trimmed.as_bytes().get(i + 1) != Some(&b'=') && trimmed[i + 1..].trim().is_empty() {
                        out.push(Problem {
                            range: tag.name_range.clone(),
                            severity: Severity::Error,
                            message: format!("`<#{}>` 的 `=` 后缺少表达式", tag.name),
                            code: "directive-args",
                            fix: None,
                        });
                        let _ = a;
                    }
                }
            }
            "escape" => {
                let has_as = trimmed.find(" as ").is_some();
                let lhs = trimmed.split(" as ").next().unwrap_or("").trim();
                if trimmed.is_empty() || !has_as || lhs.is_empty() || trimmed.ends_with(" as") {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: "`<#escape>` 需要形如 `x as x?html` 的参数".into(),
                        code: "directive-args",
                        fix: None,
                    });
                }
            }
            "include" | "import" => {
                if trimmed.is_empty() {
                    out.push(missing_expr("模板路径", tag));
                } else if !(trimmed.starts_with('"') || trimmed.starts_with('\'')) {
                    let at = arg.as_ref().map(|a| a.start).unwrap_or(tag.name_range.end)
                        + (raw.len() - raw.trim_start().len());
                    // Only suggest quoting when the path has no dynamic
                    // expression syntax in it.
                    let dynamic = trimmed.contains('$') || trimmed.contains('+') || trimmed.contains('(');
                    out.push(Problem {
                        range: killed_range(at, trimmed, tag, raw),
                        severity: Severity::Warning,
                        message: format!(
                            "`<#{}>` 的模板路径应为字符串字面量{}",
                            tag.name,
                            if dynamic { "（当前是动态路径，无法静态检查）" } else { "" }
                        ),
                        code: "directive-args",
                        fix: (!dynamic && trimmed.bytes().all(|c| !c.is_ascii_whitespace() && c != b'/' && c != b'>'))
                            .then(|| Fix::Replace {
                                range: at..at + trimmed.len(),
                                text: format!("{}{}{}", '"', trimmed, '"'),
                            }),
                    });
                }
                if tag.name == "import" {
                    let has_as = trimmed.find(" as ").is_some();
                    if !has_as && !trimmed.is_empty() {
                        out.push(Problem {
                            range: tag.name_range.clone(),
                            severity: Severity::Error,
                            message: "`<#import>` 需要 `as 命名空间` 别名".into(),
                            code: "directive-args",
                            fix: None,
                        });
                    }
                }
            }
            "macro" | "function" => {
                if trimmed.is_empty() {
                    out.push(missing_expr("名称", tag));
                    continue;
                }
                let name_len = trimmed.bytes().take_while(|c| is_ident(*c)).count();
                if name_len == 0 || trimmed.as_bytes()[0].is_ascii_digit() {
                    out.push(Problem {
                        range: tag.name_range.clone(),
                        severity: Severity::Error,
                        message: format!("非法的 `<#{}>` 名称", tag.name),
                        code: "directive-args",
                        fix: None,
                    });
                }
                if let Some(open) = trimmed.find('(') {
                    let rest = &trimmed[open + 1..];
                    let close = find_close(rest, 0, b')');
                    if close.is_none() {
                        out.push(Problem {
                            range: tag.name_range.clone(),
                            severity: Severity::Error,
                            message: format!("`<#{}>` 的参数列表缺少 `)`", tag.name),
                            code: "directive-args",
                            fix: None,
                        });
                    } else if let Some(c) = close {
                        let body = &rest[..c];
                        let after = rest[c + 1..].trim();
                        if !after.is_empty() && after != "/>" && after != "/" {
                            out.push(Problem {
                                range: tag.name_range.clone(),
                                severity: Severity::Error,
                                message: format!("`<#{}>` 参数列表后存在多余内容 `{after}`", tag.name),
                                code: "directive-args",
                                fix: None,
                            });
                        }
                        for (s, e) in split_top_level(body) {
                            let seg = &body[s..e];
                            if seg.trim().is_empty() {
                                continue;
                            }
                            // A parameter is `name` or `name = default`.
                            let pname = seg.split('=').next().unwrap_or("").trim();
                            if !valid_name(pname) {
                                let base = arg.as_ref().map(|a| a.start).unwrap_or(0)
                                    + (raw.len() - raw.trim_start().len())
                                    + open
                                    + 1;
                                let lead = seg.len() - seg.trim_start().len();
                                out.push(Problem {
                                    range: (base + s + lead)..(base + e),
                                    severity: Severity::Error,
                                    message: format!("非法的参数声明 `{}`", seg.trim()),
                                    code: "directive-args",
                                    fix: None,
                                });
                            }
                        }
                    }
                }
            }
            "ftl" => {
                if let Some(h) = parse_ftl_header(text) {
                    for (key, range, value) in &h.attributes {
                        if !FTL_ATTRS.contains(&key.as_str()) {
                            let suggestion = nearest(key, FTL_ATTRS);
                            out.push(Problem {
                                range: range.clone(),
                                severity: Severity::Warning,
                                message: format!(
                                    "未知的 `<#ftl>` 属性 `{key}`{}",
                                    suggestion.map(|s| format!("，是否输入了 `{s}`？")).unwrap_or_default()
                                ),
                                code: "directive-args",
                                fix: suggestion.map(|s| Fix::Replace { range: range.clone(), text: s.to_string() }),
                            });
                            continue;
                        }
                        let is_bool = matches!(
                            key.as_str(),
                            "auto_esc" | "strip_whitespace" | "strip_text" | "namespace_aware"
                                | "localized_lookup" | "whitespace_stripping"
                        );
                        if is_bool {
                            if let Some(v) = value {
                                if v != "true" && v != "false" {
                                    out.push(Problem {
                                        range: range.clone(),
                                        severity: Severity::Warning,
                                        message: format!("`<#ftl {key}>` 的值应为 true 或 false"),
                                        code: "directive-args",
                                        fix: Some(Fix::Replace { range: range.clone(), text: key.clone() }),
                                    });
                                }
                            }
                        }
                        if key == "version" {
                            if let Some(v) = value {
                                if FtlVersion::parse(v).is_none() {
                                    out.push(Problem {
                                        range: range.clone(),
                                        severity: Severity::Warning,
                                        message: format!("非法的 `<#ftl version>` 值 `{v}`"),
                                        code: "directive-args",
                                        fix: None,
                                    });
                                }
                            }
                        }
                        if key == "output_format" {
                            if let Some(v) = value {
                                let ok = ["HTML", "XML", "XHTML", "PlainText", "RTF", "Undefined"]
                                    .iter()
                                    .any(|f| f.eq_ignore_ascii_case(v));
                                if !ok {
                                    let lower = v.to_ascii_lowercase();
                                    let canon = match lower.as_str() {
                                        "html" => Some("HTML"),
                                        "xml" => Some("XML"),
                                        "xhtml" => Some("XHTML"),
                                        "plaintext" | "plain" => Some("PlainText"),
                                        "rtf" => Some("RTF"),
                                        _ => None,
                                    };
                                    out.push(Problem {
                                        range: range.clone(),
                                        severity: Severity::Warning,
                                        message: format!("未知的输出格式 `{v}`"),
                                        code: "directive-args",
                                        fix: canon.map(|s| Fix::Replace { range: range.clone(), text: s.to_string() }),
                                    });
                                }
                            }
                        }
                    }
                }
                let _ = cfg;
            }
            _ => {}
        }
    }
}

fn killed_range(at: usize, trimmed: &str, tag: &Tag, raw: &str) -> Range<usize> {
    let end = at + trimmed.len().min(raw.len()).min(tag.range.end.saturating_sub(at));
    at..end
}

/// Context rules: `<#items>`/`<#sep>` only inside `<#list>`, `<#recover>`
/// only inside `<#attempt>`, duplicate import aliases.
pub(crate) fn check_directive_context(text: &str, out: &mut Vec<Problem>) {
    let (tags, comments) = &*cached_tags(text);
    let mut stack: Vec<(String, Range<usize>)> = Vec::new();
    let mut aliases: Vec<(String, Range<usize>)> = Vec::new();
    for tag in tags.iter() {
        if in_comment(tag.range.start, comments) {
            continue;
        }
        if tag.closing {
            if let Some(pos) = stack.iter().rposition(|(n, _)| *n == tag.name) {
                stack.truncate(pos);
            }
            continue;
        }
        let in_list = stack.iter().any(|(n, _)| n == "list");
        match tag.name.as_str() {
            "items" | "sep" if !in_list => {
                out.push(Problem {
                    range: tag.name_range.clone(),
                    severity: Severity::Error,
                    message: format!("`<#{}>` 只能在 `<#list>` 内使用", tag.name),
                    code: "directive-context",
                    fix: None,
                });
            }
            "recover" if !stack.iter().any(|(n, _)| n == "attempt") => {
                out.push(Problem {
                    range: tag.name_range.clone(),
                    severity: Severity::Error,
                    message: "`<#recover>` 只能在 `<#attempt>` 内使用".into(),
                    code: "directive-context",
                    fix: None,
                });
            }
            "import" => {
                if let Some(r) = scan_template_refs(text).iter().find(|r| r.tag == tag.range) {
                    if let Some((alias, ar)) = &r.alias {
                        if let Some((_, prev)) = aliases.iter().find(|(a, _)| a == alias) {
                            out.push(Problem {
                                range: ar.clone(),
                                severity: Severity::Warning,
                                message: format!("导入别名 `{alias}` 重复定义（先前在第 {} 行）", line_index(text, prev.start) + 1),
                                code: "directive-context",
                                fix: None,
                            });
                        } else {
                            aliases.push((alias.clone(), ar.clone()));
                        }
                    }
                }
            }
            _ => {}
        }
        if BLOCK_TAGS.contains(&tag.name.as_str())
            && !text[tag.range.clone()].trim_end().ends_with("/>")
        {
            stack.push((tag.name.clone(), tag.range.clone()));
        }
    }
}

// ---- Function call named-argument diagnostics --------------------------------------

/// Resolve parameters and header of a `<#function>` call at `name_range`.
/// Returns `(required, optional)` only when the target is a function (macros
/// are called with `<@...>` and are not checked here).
pub(crate) fn function_named_params(
    doc_path: Option<&str>,
    text: &str,
    name: &str,
    ns: Option<&str>,
) -> Option<(Vec<String>, Vec<String>)> {
    let (h0, h1) = match ns {
        Some(ns) => {
            let rel = alias_to_path(text, ns)?;
            let path = doc_path?;
            let (_, lib) = read_template(path, &rel)?;
            let (a, b) = find_decl_header(&lib, name)?;
            let header = lib[a..b].trim();
            if !header.starts_with("<#function") {
                return None;
            }
            return Some(macro_params_decl(header, name));
        }
        None => find_decl_header(text, name)?,
    };
    let header = text[h0..h1].trim();
    if !header.starts_with("<#function") {
        return None;
    }
    Some(macro_params_decl(header, name))
}

/// Check `${fn(...)}` / `${ns.fn(...)}` calls for duplicate, unknown and
/// missing named arguments. Positional arguments satisfy required parameters
/// in declaration order.
pub(crate) fn check_function_calls(doc_path: Option<&str>, text: &str, out: &mut Vec<Problem>) {
    let key = |name: &str, ns: Option<&str>| match ns {
        Some(ns) => format!("{ns}.{name}"),
        None => name.to_string(),
    };
    for er in expression_ranges(text) {
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        let mut i = 0;
        while i + 1 < toks.len() {
            let tok = &toks[i];
            let name = tok.text(text);
            if tok.kind != ETokKind::Ident
                || name.starts_with('?')
                || name.starts_with('.')
                || matches!(name, "and" | "or" | "not" | "in" | "as" | "gt" | "lt" | "gte" | "lte" | "eq" | "ne" | "true" | "false" | "null")
                || toks.get(i + 1).map(|t| t.text(text)) != Some("(")
            {
                i += 1;
                continue;
            }
            // `ns.fn(`: the identifier two tokens back is a namespace alias.
            let mut ns = None;
            if i >= 2 && toks[i - 1].text(text) == "." && toks[i - 2].kind == ETokKind::Ident {
                let candidate = toks[i - 2].text(text);
                if alias_to_path(text, candidate).is_some() {
                    ns = Some(candidate);
                } else if candidate != "this" {
                    // Unknown/member method call: not a static function target.
                    i += 1;
                    continue;
                }
            }
            // `?filter(...)` is a builtin, already tokenized starting with `?`.
            if i > 0 && toks[i - 1].text(text) == "?" {
                i += 1;
                continue;
            }
            let Some((required, optional)) = function_named_params(doc_path, text, name, ns) else {
                i += 1;
                continue;
            };
            // Locate matching `)`.
            let open = i + 1;
            let mut depth = 1i32;
            let mut j = open + 1;
            while j < toks.len() {
                match toks[j].text(text) {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 || j >= toks.len() {
                i += 1;
                continue;
            }
            let arg_range = toks[open].end..toks[j].start;
            let raw = &text[arg_range.clone()];
            let display = key(name, ns);
            let mut seen: Vec<String> = Vec::new();
            let mut positional = 0usize;
            for (s, e) in split_top_level(raw) {
                let seg = &raw[s..e];
                let trimmed = seg.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // Top-level named argument: a single `=` with identifier LHS.
                let eq = find_named_arg_eq(trimmed);
                if let Some(eq) = eq {
                    let label = trimmed[..eq].trim();
                    let lead = seg.len() - seg.trim_start().len();
                    let lstart = arg_range.start + s + lead;
                    let range = lstart..lstart + label.len();
                    if !valid_name(label) {
                        continue;
                    }
                    if seen.iter().any(|x| x == label) {
                        out.push(Problem {
                            range: range.clone(),
                            severity: Severity::Warning,
                            message: format!("`{display}` 的参数 `{label}` 重复传入"),
                            code: "function-arg",
                            fix: None,
                        });
                    } else {
                        seen.push(label.to_string());
                    }
                    if !required.iter().any(|x| x == label) && !optional.iter().any(|x| x == label) {
                        let candidates: Vec<&str> = required.iter().chain(optional.iter()).map(String::as_str).collect();
                        let suggestion = nearest(label, &candidates);
                        out.push(Problem {
                            range: range.clone(),
                            severity: Severity::Warning,
                            message: format!("`{display}` 没有参数 `{label}`"),
                            code: "function-arg",
                            fix: suggestion.map(|s| Fix::Replace { range, text: s.to_string() }),
                        });
                    }
                } else {
                    positional += 1;
                }
            }
            let missing: Vec<&str> = required
                .iter()
                .enumerate()
                .filter(|(idx, r)| *idx >= positional && !seen.iter().any(|n| n == *r))
                .map(|(_, r)| r.as_str())
                .collect();
            if !missing.is_empty() {
                out.push(Problem {
                    range: tok.start..tok.end,
                    severity: Severity::Warning,
                    message: format!("`{display}` 缺少必需参数 {}", missing.join(", ")),
                    code: "function-arg",
                    fix: None,
                });
            }
            i = open + 1;
        }
    }
}

/// Top-level single `=` separating a named argument label from its value.
fn find_named_arg_eq(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = b.get(i.wrapping_sub(1)).copied();
                let next = b.get(i + 1).copied();
                if next != Some(b'=') && !matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ---- Scoped spelling suggestions ---------------------------------------------------

/// Opt-in spelling suggestions: inside expression ranges, an identifier that
/// is a near miss (edit distance <= 2) of a visible parameter, loop variable
/// or local declaration is reported with a replacement fix. Special variables
/// (`.data_modle` -> `.data_model`) are checked as well. Data-model variables
/// that are not near any visible name are left alone, avoiding noise.
pub(crate) fn check_spelling(text: &str, out: &mut Vec<Problem>) {
    let special_names: Vec<&str> = SPECIAL_VARS.iter().map(|(n, _, _)| *n).collect();
    let mut seen: Vec<(usize, usize)> = Vec::new();
    for er in expression_ranges(text) {
        let toks = lex_expr_tokens(text, er.range.start, er.range.end);
        for (idx, tok) in toks.iter().enumerate() {
            if tok.kind != ETokKind::Ident {
                continue;
            }
            let s = tok.text(text);
            if s.starts_with('?') {
                continue;
            }
            // Special variable `.name`.
            if idx > 0 && toks[idx - 1].text(text) == "." {
                let before_dot = idx >= 2;
                let is_member = before_dot
                    && matches!(toks[idx - 2].kind, ETokKind::Ident | ETokKind::Number | ETokKind::Str)
                    || (before_dot && matches!(toks[idx - 2].text(text), ")" | "]"));
                if !is_member {
                    let full_name = format!(".{s}");
                    if special_names.contains(&full_name.as_str()) {
                        continue;
                    }
                    if let Some(sug) = nearest(&full_name, &special_names) {
                        let range = toks[idx - 1].start..tok.end;
                        if !seen.contains(&(range.start, range.end)) {
                            seen.push((range.start, range.end));
                            out.push(Problem {
                                range: range.clone(),
                                severity: Severity::Warning,
                                message: format!("未知的特殊变量 `{full_name}`，是否想用 `{sug}`？"),
                                code: "spelling",
                                fix: Some(Fix::Replace { range, text: sug.to_string() }),
                            });
                        }
                    }
                }
                continue;
            }
            if matches!(
                s,
                "true" | "false" | "null" | "and" | "or" | "not" | "in" | "as" | "gt" | "lt" | "gte" | "lte" | "eq" | "ne"
            ) {
                continue;
            }
            // Named argument label / member after a dot / call name.
            if toks.get(idx + 1).is_some_and(|n| n.text(text) == "=")
                && toks.get(idx + 2).map(|n| n.text(text)) != Some("=")
            {
                continue;
            }
            if toks.get(idx + 1).is_some_and(|n| n.text(text) == "(") {
                continue;
            }
            // Attributes / directive keywords inside nested strings are not
            // expression tokens (the lexer keeps strings whole).
            let visible: Vec<String> = declared_completions(text, tok.start)
                .into_iter()
                .map(|(name, _, _)| name)
                .chain(
                    lambda_params(text)
                        .into_iter()
                        .filter(|p| p.scope.start <= tok.start && tok.start <= p.scope.end)
                        .map(|p| p.name),
                )
                .collect();
            if visible.iter().any(|n| n == s) {
                continue;
            }
            let candidates: Vec<&str> = visible.iter().map(String::as_str).collect();
            if let Some(sug) = nearest(s, &candidates) {
                if !seen.contains(&(tok.start, tok.end)) {
                    seen.push((tok.start, tok.end));
                    out.push(Problem {
                        range: tok.start..tok.end,
                        severity: Severity::Warning,
                        message: format!("未知标识符 `{s}`，是否想用 `{sug}`？"),
                        code: "spelling",
                        fix: Some(Fix::Replace { range: tok.start..tok.end, text: sug.to_string() }),
                    });
                }
            }
        }
    }
}

// ---- Optional output-escaping / XSS diagnostics ------------------------------------

/// Describe the HTML attribute surrounding byte offset `at`:
/// `(inside_tag, attribute_name_if_inside_a_quoted_value)`.
pub(crate) fn html_attr_context(text: &str, at: usize) -> (bool, Option<String>) {
    let at = at.min(text.len());
    let head = &text[..at];
    let last_lt = head.rfind('<');
    let last_gt = head.rfind('>');
    let inside_tag = last_lt.is_some_and(|lt| last_gt.is_none_or(|gt| lt > gt));
    if !inside_tag {
        return (false, None);
    }
    let lt = last_lt.unwrap_or(0);
    let tag_head = &text[lt..at];
    // Determine whether the caret sits inside a quoted attribute value.
    let mut quote: Option<u8> = None;
    let mut quote_at = 0usize;
    for (i, &c) in tag_head.as_bytes().iter().enumerate() {
        match quote {
            None if c == b'"' || c == b'\'' => {
                quote = Some(c);
                quote_at = i;
            }
            Some(q) if c == q => quote = None,
            _ => {}
        }
    }
    if quote.is_none() {
        return (true, None);
    }
    let before = tag_head[..quote_at].trim_end();
    let before = before.strip_suffix('=').unwrap_or(before).trim_end();
    let b = before.as_bytes();
    let end = b.len();
    let mut start = end;
    while start > 0 && (b[start - 1].is_ascii_alphanumeric() || matches!(b[start - 1], b'-' | b'_' | b':' | b'@')) {
        start -= 1;
    }
    let name = before[start..].to_ascii_lowercase();
    (true, (!name.is_empty()).then_some(name))
}

fn expr_has_escape(expr: &str, names: &[&str]) -> bool {
    names.iter().any(|n| {
        expr.match_indices(&format!("?{n}")).any(|(i, _)| {
            expr.as_bytes()
                .get(i + 1 + n.len())
                .is_none_or(|c| !is_ident(*c))
        })
    })
}

fn html_present(text: &str, comments: &[Range<usize>]) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'<' && !in_comment(i, comments) && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'!') {
            return true;
        }
        i += 1;
    }
    false
}

const HTML_ESCAPES: &[&str] = &["html", "xhtml", "xml"];
const URL_ESCAPES: &[&str] = &["url", "url_path"];
const JS_ESCAPES: &[&str] = &["js_string", "json_string"];

/// Opt-in output-escaping / XSS analysis. Conservative and aware of output
/// format: `.ftlh`/`.ftlx` and `<#ftl output_format=... auto_esc=true>` are
/// auto-escaped; `.ftl` (PlainText) is unescaped, so suspicious HTML/on*/URL
/// interpolations are reported only when `xss_checks` is enabled.
pub(crate) fn check_xss(path: &str, text: &str, out: &mut Vec<Problem>) {
    let ctx = output_context(path, text);
    let (tags, comments) = &*cached_tags(text);
    let in_directive_tag = |at: usize| tags.iter().any(|t| t.range.start <= at && at < t.range.end);
    let html = output_context(path, text).format != "PlainText" || html_present(text, comments);
    // `?no_esc` misuse.
    for er in expression_ranges(text) {
        for tok in lex_expr_tokens(text, er.range.start, er.range.end) {
            if tok.text(text) != "?no_esc" {
                continue;
            }
            let (inside, attr) = html_attr_context(text, tok.start);
            let range = tok.start + 1..tok.end;
            let attr_risky = attr.as_deref().is_some_and(|a| a.starts_with("on") || matches!(a, "href" | "src" | "action" | "formaction" | "style"));
            if ctx.auto_esc || (inside && attr_risky) {
                let msg = if ctx.auto_esc {
                    "自动转义已启用时使用 `?no_esc` 会绕过转义，可能造成 XSS"
                } else {
                    "`?no_esc` 在事件/URL 属性中不安全"
                };
                out.push(Problem {
                    range,
                    severity: Severity::Warning,
                    message: msg.into(),
                    code: "xss",
                    fix: None,
                });
            }
        }
    }
    // Top-level interpolations (skip those inside directive tags).
    for interp in cached_interps(text).iter() {
        if in_comment(interp.range.start, comments) || in_directive_tag(interp.range.start) {
            continue;
        }
        let body = text.get(interp.body.clone()).unwrap_or("");
        let (inside_tag, attr) = html_attr_context(text, interp.range.start);
        let range = interp.range.clone();
        if inside_tag {
            let Some(attr) = attr else { continue };
            if attr.starts_with("on") {
                if !expr_has_escape(body, JS_ESCAPES) {
                    out.push(Problem {
                        range,
                        severity: Severity::Warning,
                        message: format!("事件属性 `{attr}` 中的插值未经 JS 转义，可能造成 XSS"),
                        code: "xss",
                        fix: None,
                    });
                }
            } else if matches!(attr.as_str(), "href" | "src" | "action" | "formaction") {
                if !ctx.auto_esc && !expr_has_escape(body, URL_ESCAPES) && !expr_has_escape(body, JS_ESCAPES) {
                    out.push(Problem {
                        range,
                        severity: Severity::Warning,
                        message: format!("URL 属性 `{attr}` 中的插值未经 `?url` 转义"),
                        code: "xss",
                        fix: None,
                    });
                }
            } else if !ctx.auto_esc && !expr_has_escape(body, HTML_ESCAPES) && !expr_has_escape(body, JS_ESCAPES) {
                out.push(Problem {
                    range,
                    severity: Severity::Warning,
                    message: format!("HTML 属性 `{attr}` 中的插值未经 HTML 转义"),
                    code: "xss",
                    fix: None,
                });
            }
        } else if !ctx.auto_esc && html {
            if expr_has_escape(body, HTML_ESCAPES) || expr_has_escape(body, URL_ESCAPES) || expr_has_escape(body, JS_ESCAPES) {
                continue;
            }
            if expr_has_escape(body, &["no_esc"]) {
                continue;
            }
            out.push(Problem {
                range,
                severity: Severity::Warning,
                message: "非自动转义模板（.ftl）中的 HTML 插值未转义，建议使用 `.ftlh` 或 `?html`".into(),
                code: "xss",
                fix: None,
            });
        }
    }
}

// ---- Documentation comment parameter validation ------------------------------------

/// Parse `@param name` tags out of a `<#-- ... -->` doc block.
pub(crate) fn doc_param_tags(doc_body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in doc_body.lines() {
        let line = line.trim().trim_start_matches('*').trim();
        if let Some(rest) = line.strip_prefix("@param") {
            let name = rest.trim().split(|c: char| c.is_whitespace() || c == '-').next().unwrap_or("");
            if valid_name(name) && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// Validate `@param` documentation tags against the parameters of the
/// immediately following `<#macro>`/`<#function>`. Unknown tags are errors
/// with a nearest-name replacement; undocumented parameters are reported when
/// the comment documents at least one parameter.
pub(crate) fn check_doc_params(text: &str, out: &mut Vec<Problem>) {
    let (tags, comments) = &*cached_tags(text);
    for tag in tags.iter() {
        if tag.closing || !matches!(tag.name.as_str(), "macro" | "function") || in_comment(tag.range.start, comments) {
            continue;
        }
        let before = text[..tag.range.start].trim_end();
        let Some(comment) = comments
            .iter()
            .filter(|c| c.end <= tag.range.start)
            .max_by_key(|c| c.end)
        else {
            continue;
        };
        if text[comment.end..tag.range.start].trim().is_empty() == false {
            continue;
        }
        // Must end exactly at `tag.range.start` modulo whitespace.
        let body_start = (comment.start + 4).min(comment.end);
        let body_end = comment.end.saturating_sub(3).max(body_start);
        let doc = &text[body_start..body_end];
        let documented = doc_param_tags(doc);
        if documented.is_empty() {
            continue;
        }
        let params: Vec<String> = param_ranges(text, tag).into_iter().map(|(n, _)| n).collect();
        let candidates: Vec<&str> = params.iter().map(String::as_str).collect();
        for name in &documented {
            if params.iter().any(|p| p == name) {
                continue;
            }
            // Locate `@param name` inside the comment for a precise range.
            let needle = format!("@param");
            let mut range = tag.name_range.clone();
            if let Some(at) = doc.find(&needle) {
                let after = doc[at + needle.len()..].find(name).map(|p| body_start + at + needle.len() + p);
                if let Some(start) = after {
                    range = start..start + name.len();
                }
            }
            let fix = nearest(name, &candidates).map(|s| Fix::Replace { range: range.clone(), text: s.to_string() });
            out.push(Problem {
                range,
                severity: Severity::Warning,
                message: format!("文档注释中的 `@param {name}` 不是 `<#{}>` 的参数", tag.name),
                code: "doc-params",
                fix,
            });
        }
        for p in &params {
            if !documented.iter().any(|d| d == p) {
                out.push(Problem {
                    range: tag.name_range.clone(),
                    severity: Severity::Info,
                    message: format!("文档注释缺少 `@param {p}`"),
                    code: "doc-params",
                    fix: None,
                });
            }
        }
        let _ = before;
    }
}

// ---- Extended diagnostics umbrella -------------------------------------------------

/// All 0.12.0 expression/project-independent diagnostics, gated by settings.
pub(crate) fn extended_problems(doc_path: Option<&str>, text: &str, cfg: &Config) -> Vec<Problem> {
    let text = clipped_text(text);
    let mut out = Vec::new();
    if cfg.expression_checks {
        for er in expression_ranges(text) {
            check_expression_syntax(text, er.range, &mut out);
        }
        // Duplicate lambda parameter names.
        let lambdas = lambda_params(text);
        for (i, p) in lambdas.iter().enumerate() {
            if lambdas[..i].iter().any(|q| q.arrow == p.arrow && q.name == p.name) {
                out.push(Problem {
                    range: p.range.clone(),
                    severity: Severity::Warning,
                    message: format!("lambda 参数 `{}` 重复声明", p.name),
                    code: "expression-syntax",
                    fix: None,
                });
            }
        }
    }
    if cfg.directive_arg_checks {
        check_directive_arguments(text, cfg, &mut out);
        check_directive_context(text, &mut out);
    }
    if cfg.function_arg_checks {
        check_function_calls(doc_path, text, &mut out);
        check_builtin_arguments(text, &mut out);
    }
    if cfg.version_checks {
        check_version_deprecations(text, cfg, &mut out);
    }
    if cfg.type_warnings {
        check_type_warnings(text, &mut out);
    }
    if cfg.xss_checks {
        check_xss(doc_path.unwrap_or("template.ftl"), text, &mut out);
    }
    if cfg.spell_check {
        check_spelling(text, &mut out);
    }
    check_doc_params(text, &mut out);
    out
}

fn clipped_text(text: &str) -> &str {
    if text.len() <= MAX_SYNTAX_BYTES {
        return text;
    }
    let mut end = MAX_SYNTAX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
