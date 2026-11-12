//! Presentation only: turn boundaries, call/result pairing and short tool text (vendored from the
//! legacy `log10_cli::host::tui::transcript`).
    use super::labels::{self, locale, t, tf};
    use serde_json::Value;
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Tool {
        pub call: String,
        pub name: String,
        pub failed: bool,
        /// `meta.within` of an inner call's tool_use: the outer call it runs under (D-L58, D-FLOW27).
        pub within: Option<String>,
        /// `meta.flow.count` of an outer `@` call's result: how many concrete calls it expanded to.
        pub flow: Option<u32>,
    }
    #[derive(Clone, Copy)]
    pub enum Record<'a> {
        Text,
        Barrier,
        Call(&'a str),
        AnchorCall(&'a str),
        Result(&'a str),
    }
    #[derive(Debug, PartialEq, Eq)]
    pub struct Item {
        pub call: Option<usize>,
        pub result: Option<usize>,
    }
    #[derive(Debug, PartialEq, Eq)]
    pub struct Turn {
        pub range: std::ops::Range<usize>,
        pub tools: Vec<Item>,
    }
    /// User messages and approval anchors break a turn. Assistant prose stays outside its tool fold.
    pub fn turns<'a, T>(rows: &'a [T], kind: impl Fn(&'a T) -> Record<'a>) -> Vec<Turn> {
        let mut turns = Vec::new();
        let mut start = 0;
        while start < rows.len() {
            let mut end = start + 1;
            if !matches!(kind(&rows[start]), Record::Barrier | Record::AnchorCall(_)) {
                while end < rows.len() && !matches!(kind(&rows[end]), Record::Barrier) {
                    let anchor = matches!(kind(&rows[end]), Record::AnchorCall(_));
                    end += 1;
                    if anchor {
                        break;
                    }
                }
            }
            let mut tools: Vec<Item> = Vec::new();
            for i in start..end {
                match kind(&rows[i]){
                Record::Call(_)|Record::AnchorCall(_)=>tools.push(Item{call:Some(i),result:None}),
                Record::Result(id)=>if let Some(item)=tools.iter_mut().find(|item|item.result.is_none()&&item.call.is_some_and(|at|matches!(kind(&rows[at]),Record::Call(call)|Record::AnchorCall(call) if call==id))){item.result=Some(i);}else{tools.push(Item{call:None,result:Some(i)});},
                _=>{}
            }
            }
            turns.push(Turn {
                range: start..end,
                tools,
            });
            start = end;
        }
        turns
    }
    pub fn failure_tail(text: &str) -> Vec<String> {
        let lines: Vec<_> = text
            .lines()
            .filter(|line| !line.trim().is_empty() && !matches!(line.trim(), "stdout:" | "stderr:"))
            .collect();
        let mut out = Vec::new();
        if let Some(exit) = lines.iter().find(|line| line.starts_with("[exit ")) {
            out.push(short(exit));
        }
        for line in lines.iter().skip(lines.len().saturating_sub(3)) {
            let line = short(line);
            if !out.contains(&line) {
                out.push(line);
            }
        }
        out
    }
    pub fn count(turn: &Turn) -> usize {
        turn.tools.iter().filter(|item| item.call.is_some()).count()
    }
    /// Display order of a turn's tools: every call the model wrote, each followed depth-first by
    /// the inner calls it dispatched (`within`). `calls[i]`/`within[i]` describe `turn.tools[i]`.
    /// An inner call whose outer is outside the turn stays at depth 0 where it is. Returns
    /// `(item index, depth)`; every item appears exactly once.
    pub fn nest(calls: &[Option<&str>], within: &[Option<&str>]) -> Vec<(usize, usize)> {
        let n = calls.len();
        let parent: Vec<Option<usize>> = (0..n)
            .map(|i| {
                within
                    .get(i)
                    .copied()
                    .flatten()
                    .and_then(|outer| (0..n).find(|&j| j != i && calls[j] == Some(outer)))
            })
            .collect();
        let mut out = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        fn visit(
            at: usize,
            depth: usize,
            parent: &[Option<usize>],
            seen: &mut [bool],
            out: &mut Vec<(usize, usize)>,
        ) {
            if seen[at] {
                return;
            }
            seen[at] = true;
            out.push((at, depth));
            for child in (0..parent.len()).filter(|&c| parent[c] == Some(at)) {
                visit(child, depth + 1, parent, seen, out);
            }
        }
        for i in 0..n {
            if parent[i].is_none() {
                visit(i, 0, &parent, &mut seen, &mut out);
            }
        }
        // A malformed cycle of `within` cannot hide a call: the rest stay visible at depth 0.
        for i in 0..n {
            if !seen[i] {
                visit(i, 0, &parent, &mut seen, &mut out);
            }
        }
        out
    }
    /// The calls of a nested turn that the model wrote itself (depth 0): the "N tools" heading.
    pub fn top_count(turn: &Turn, nested: &[(usize, usize)]) -> usize {
        nested
            .iter()
            .filter(|(at, depth)| *depth == 0 && turn.tools[*at].call.is_some())
            .count()
    }
    /// The `@` summary of a call: `×N` once its result records the expansion (`meta.flow`),
    /// `@` while it runs, nothing for an ordinary call.
    pub fn flow_note(args: &str, flow: Option<u32>) -> Option<String> {
        if let Some(n) = flow {
            return Some(format!("×{n}"));
        }
        let value = serde_json::from_str::<Value>(args).ok()?;
        let inner = if value.get("op").is_some_and(|op| op == "call") {
            value.get("args")
        } else {
            Some(&value)
        };
        inner
            .and_then(|v| v.get("@"))
            .map(|_| "@".to_owned())
    }
    /// The approval notice for calls derived by `@` (Core `Notice::FlowDerived`): the referenced
    /// call numbers and the outer `@` text, both from the signed screen. `None` for other notices.
    pub fn flow_notice(id: &str, ja: bool) -> Option<String> {
        let value = serde_json::from_str::<Value>(id).ok()?;
        let flow = value.get("flow_derived")?;
        let from = flow
            .get("from")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_u64)
                    .take(32)
                    .map(|k| format!("#{k}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let outer: String =
            super::sanitize_field(flow.get("outer").and_then(Value::as_str).unwrap_or(""))
                .chars()
                .take(super::QUOTE_CHARS)
                .collect();
        let lead = if ja {
            if from.is_empty() {
                "この呼び出しは同じ応答の前の結果から作られました".to_owned()
            } else {
                format!("この呼び出しは同じ応答の前の結果（{from}）から作られました")
            }
        } else if from.is_empty() {
            "These calls were derived from earlier results of this response".to_owned()
        } else {
            format!("These calls were derived from earlier results of this response ({from})")
        };
        Some(if outer.is_empty() {
            lead
        } else {
            format!("{lead}: @ {outer}")
        })
    }
    pub fn heading(n: usize, ja: bool) -> String {
        if n == 0 {
            t(locale(ja), labels::RESULTS).into()
        } else {
            tf(locale(ja), labels::TOOL_COUNT, &[("n", &n.to_string())])
        }
    }
    pub fn running(verb: &str, target: &str, ja: bool) -> String {
        format!("{} · {verb} {target}", t(locale(ja), labels::USING))
            .trim_end()
            .to_owned()
    }
    fn short(text: &str) -> String {
        super::fit_cols(&super::sanitize_field(text), 80)
    }
    /// Only call arguments and actual result bytes contribute to the overview.
    pub fn line(
        name: &str,
        args: &str,
        result: Option<&str>,
        failed: bool,
        ja: bool,
    ) -> (String, String, String) {
        let lang = locale(ja);
        let value = serde_json::from_str::<Value>(args).ok();
        let delegated = name == "tool_search" && value.as_ref().is_some_and(|v| v["op"] == "call");
        let name = if delegated {
            value
                .as_ref()
                .and_then(|v| v["name"].as_str())
                .unwrap_or(name)
        } else {
            name
        };
        let value = if delegated {
            value.as_ref().and_then(|v| v.get("args"))
        } else {
            value.as_ref()
        };
        // An MCP tool is `<server>__<tool>` (core ext names): show both parts, not the joined id.
        let verb = match name.split_once("__") {
            Some((server, tool)) => format!(
                "{} › {}",
                labels::name(lang, server),
                labels::name(lang, tool)
            ),
            None => labels::name(lang, name),
        };
        let target = value
            .as_ref()
            .and_then(|v| {
                [
                    "path",
                    "file_path",
                    "command",
                    "query",
                    "pattern",
                    "url",
                    "input",
                    "name",
                    "skill",
                    "title",
                    "text",
                    "list",
                    "op",
                ]
                .iter()
                .find_map(|key| v.get(*key).and_then(Value::as_str))
            })
            .map(short)
            .unwrap_or_default();
        let target = if matches!(name, "tool_search" | "search" | "grep") && !target.is_empty() {
            format!("\"{target}\"")
        } else {
            target
        };
        let note = if failed {
            t(lang, labels::FAILED).into()
        } else if let Some(result) = result {
            match serde_json::from_str::<Value>(result) {
                Ok(Value::Array(items)) => {
                    tf(lang, labels::COUNT, &[("n", &items.len().to_string())])
                }
                _ if result.is_empty() => String::new(),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        (verb, target, note)
    }
