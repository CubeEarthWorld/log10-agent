//! The composer's `/` list (ui.md §2): the session's tools, skills and operations filtered as
//! you type, in the order the model's own tool search ranks them (`log10_proto::rank`, the one
//! function the Host's catalog uses), each with its kind and whether it may ask.
use log10_proto::rank::{Doc, rank};
use log10_proto::{Exposure, ToolInfo};

/// Rows the list shows at most (ui.md §2).
pub(crate) const ROWS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub name: String,
    /// 道具・技能・操作, MCP or A2A (the source text; the screen translates it).
    pub kind: &'static str,
    pub summary: String,
    /// "確認あり": calling it may ask under the session's mode and rules.
    pub asks: bool,
}

/// The row's kind, from the tool's catalog group.
pub(crate) fn kind(t: &ToolInfo) -> &'static str {
    match t.group.as_str() {
        _ if t.name.starts_with("mcp__") => "MCP",
        "skills" => "技能",
        "front" => "操作",
        "a2a" => "A2A",
        _ => "道具",
    }
}

/// The name without its MCP server prefix, as the catalog's search matches it.
fn short(t: &ToolInfo) -> &str {
    t.name
        .strip_prefix("mcp__")
        .and_then(|r| r.strip_prefix(t.group.as_str()))
        .and_then(|r| r.strip_prefix("__"))
        .unwrap_or(&t.name)
}

/// The rows for `query` (the text after `/`). Empty: the operations first, then the rest in
/// list order. Else the search's ranking, then names that merely start with the text.
pub(crate) fn rows(tools: &[ToolInfo], query: &str) -> Vec<Row> {
    let shown: Vec<&ToolInfo> = tools
        .iter()
        .filter(|t| t.exposure != Exposure::Hidden)
        .collect();
    let mut picked: Vec<&ToolInfo> = if query.is_empty() {
        let (ops, rest): (Vec<&ToolInfo>, Vec<&ToolInfo>) =
            shown.iter().copied().partition(|t| kind(t) == "操作");
        ops.into_iter().chain(rest).take(ROWS).collect()
    } else {
        let docs: Vec<Doc<'_>> = shown
            .iter()
            .map(|t| Doc {
                name: &t.name,
                short: short(t),
                description: &t.summary,
            })
            .collect();
        rank(&docs, query, ROWS)
            .hits
            .into_iter()
            .filter_map(|i| shown.get(i).copied())
            .collect()
    };
    let q = query.to_lowercase();
    for t in &shown {
        if picked.len() >= ROWS {
            break;
        }
        if t.name.to_lowercase().starts_with(&q) && !picked.iter().any(|p| p.name == t.name) {
            picked.push(t);
        }
    }
    picked
        .into_iter()
        .map(|t| Row {
            name: t.name.clone(),
            kind: kind(t),
            summary: t.summary.clone(),
            asks: t.asks,
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn tool(name: &str, group: &str, summary: &str, asks: bool) -> ToolInfo {
        ToolInfo {
            name: name.into(),
            summary: summary.into(),
            exposure: Exposure::Deferred,
            loaded: false,
            group: group.into(),
            asks,
        }
    }

    #[test]
    fn the_list_ranks_like_the_search_and_labels_each_kind() {
        let tools = vec![
            tool("bash", "files", "Run a command", true),
            tool("review", "skills", "Review the diff", false),
            tool("model", "front", "Switch the model", false),
            tool("mcp__gh__issues", "gh", "List GitHub issues", true),
            tool("secret", "files", "hidden", false),
        ];
        let mut tools = tools;
        tools[4].exposure = Exposure::Hidden;
        // Empty: operations first, nothing hidden.
        let all = rows(&tools, "");
        assert_eq!(all[0].name, "model");
        assert!(all.iter().all(|r| r.name != "secret"));
        // An exact short MCP name ranks first; kinds and "may ask" come through.
        let r = rows(&tools, "issues");
        assert_eq!(
            (r[0].name.as_str(), r[0].kind, r[0].asks),
            ("mcp__gh__issues", "MCP", true)
        );
        let r = rows(&tools, "review");
        assert_eq!((r[0].name.as_str(), r[0].kind), ("review", "技能"));
        // Words of the description find a tool; a prefix is kept after the ranking.
        assert_eq!(rows(&tools, "command")[0].name, "bash");
        assert_eq!(rows(&tools, "mo")[0].name, "model");
        assert_eq!(kind(&tools[0]), "道具");
        assert!(rows(&tools, "").len() <= ROWS);
    }
}
