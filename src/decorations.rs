#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;
#[allow(unused_imports)]
use crate::cache::*;

use openidea_plugin::syntax_decorations::{
    SyntaxDecorationRequest, SyntaxDecorations, SyntaxMark, SyntaxNode,
};

/// Rainbow token for a 0-based nesting depth (`rainbow-1` … `rainbow-5`).
pub(crate) fn rainbow_token(depth: usize) -> String {
    format!("rainbow-{}", depth % 5 + 1)
}

/// Depth of a node in the syntax snapshot, following `parent` links. Cycles
/// and out-of-range parents terminate safely.
pub(crate) fn node_depth(nodes: &[SyntaxNode], idx: usize) -> usize {
    let mut depth = 0usize;
    let mut at = nodes.get(idx).and_then(|n| n.parent);
    let mut hops = 0usize;
    while let Some(p) = at {
        let Some(parent) = nodes.get(p as usize) else { break };
        depth += 1;
        hops += 1;
        if hops > 256 || parent.parent == Some(p) || p as usize == idx {
            break;
        }
        at = parent.parent;
    }
    depth
}

/// Block-like node kinds/names that receive rainbow emphasis. The host's
/// parser names differ per grammar; accept directive markers and HTML/XML
/// element names alike while skipping comments, strings and plain text.
fn is_rainbow_node(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if n.contains("comment") || n.contains("string") || n.contains("text") || n.contains("interpolation") {
        return false;
    }
    n.contains("directive")
        || n.contains("element")
        || n.contains("tag")
        || n.starts_with("freemarker")
        || n.starts_with("ftl")
        || n.starts_with('<')
        || matches!(
            n.as_str(),
            "if" | "list" | "macro" | "function" | "assign" | "attempt" | "compress" | "escape"
                | "switch" | "block" | "call" | "pair"
        )
}

/// Pure rainbow assignment over a syntax snapshot: one mark per block-like
/// node, coloured by its nesting depth. Ranges outside `ranges` (when given)
/// are skipped.
pub(crate) fn rainbow_marks(nodes: &[SyntaxNode], ranges: &[EditorRange]) -> Vec<SyntaxMark> {
    let mut out = Vec::new();
    let range_inside = |r: &EditorRange| {
        ranges.is_empty()
            || ranges
                .iter()
                .any(|q| q.start <= r.start && r.end <= q.end)
            || ranges
                .iter()
                .any(|q| r.start <= q.end && q.start <= r.end)
    };
    for (idx, node) in nodes.iter().enumerate() {
        if out.len() >= 20_000 {
            break;
        }
        if !is_rainbow_node(&node.name) || !range_inside(&node.range) {
            continue;
        }
        let depth = node_depth(nodes, idx);
        out.push(SyntaxMark::new(node.range.clone(), rainbow_token(depth)));
    }
    out
}

impl SyntaxDecorations for FreeMarker {
    fn syntax_decorations(&mut self, request: &SyntaxDecorationRequest) -> Vec<SyntaxMark> {
        if request.document.language != "freemarker" {
            return Vec::new();
        }
        if !Config::load().rainbow {
            return Vec::new();
        }
        rainbow_marks(&request.nodes, &request.ranges)
    }
}
