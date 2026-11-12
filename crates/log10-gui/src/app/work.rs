//! Work panes (todo, Log forest, Layer) and the `/command` palette: the documents the Host serves on
//! demand, their view models and the one function that decides which CLI commands the WebView may
//! run. Plain data and pure functions; the reducer half is `reduce/work.rs`.
//!
//! Every document is read-only here. Edits go back to the Host as closed ops (the same todo
//! operations the model's tool uses; session ops as `/command` lines checked by `classify`).
//! Nothing in this file answers an approval, grants, or relaxes configuration: commands that take
//! human input (`/config`, `/run`, `/ext`, ...) are refused and left to the native screens.
use super::{
    control::ControlId,
    state::{AppState, Draft, RequestTag, RowKind},
};
use crate::text::{Lang, Msg};
use serde_json::{Value, json};
use std::rc::Rc;

// ---------------------------------------------------------------- documents

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TodoState {
    Pending,
    InProgress,
    Done,
}
impl TodoState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pending" => Self::Pending,
            "in_progress" => Self::InProgress,
            "done" => Self::Done,
            _ => return None,
        })
    }
    /// The state a click moves an item to.
    pub fn next(self) -> Self {
        match self {
            Self::Pending => Self::InProgress,
            Self::InProgress => Self::Done,
            Self::Done => Self::Pending,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoItem {
    pub id: String,
    pub text: String,
    pub state: TodoState,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoPage {
    pub lists: Vec<TodoList>,
    pub from: usize,
    pub next: usize,
    pub more: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoList {
    pub id: String,
    pub title: String,
    pub held: bool,
    pub items: Vec<TodoItem>,
}
/// One Log entry of the forest page the Host serves (at most 128, newest ids).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TreeNode {
    pub id: u64,
    pub parent: Option<u64>,
    pub kind: RowKind,
    pub summary: String,
    /// An inner call (`meta.within`, D-L58/D-FLOW27): shown under its outer, not counted as a model call.
    pub inner: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Tree {
    pub nodes: Vec<TreeNode>,
    pub older: bool,
    pub head: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingLand {
    pub id: String,
}
/// The layer: the working diff (sandbox mode only) and the landings still waiting for an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Layer {
    pub diff: Option<String>,
    pub pending: Vec<PendingLand>,
}

/// A document and whether it must be read again. A fresh document is stale until first read.
#[derive(Clone, Debug)]
pub(crate) struct Doc<T> {
    pub data: Option<T>,
    pub stale: bool,
}
impl<T> Default for Doc<T> {
    fn default() -> Self {
        Self {
            data: None,
            stale: true,
        }
    }
}

/// What the palette shows after a run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaletteOut {
    Text(Rc<String>),
    Refused(Msg),
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Palette {
    pub line: Draft,
    pub out: Option<PaletteOut>,
}

/// Everything the work panes and the palette keep. The documents are re-read when the conversation
/// moves (`touch`) or after an edit, never polled.
#[derive(Clone, Debug, Default)]
pub(crate) struct Work {
    pub todo: Doc<TodoPage>,
    pub tree: Doc<Tree>,
    pub layer: Doc<Layer>,
    pub tree_sel: Option<u64>,
    pub tab: Option<String>,
    /// The one todo text box: a new item or list title, or the text of the item being edited.
    pub input: Draft,
    pub editing: Option<(String, String)>,
    pub palette: Palette,
}
impl Work {
    pub fn touch(&mut self) {
        self.todo.stale = true;
        self.tree.stale = true;
        self.layer.stale = true;
    }
    /// The list the tab strip shows: the chosen tab if it still exists, else the first.
    pub fn active_list(&self) -> Option<&TodoList> {
        let lists = &self.todo.data.as_ref()?.lists;
        self.tab
            .as_deref()
            .and_then(|tab| lists.iter().find(|list| list.id == tab))
            .or_else(|| lists.first())
    }
}

/// A todo edit: the closed set of the model tool's five operations (spec/std.md「work」).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TodoEdit {
    ListCreate {
        list: String,
        title: String,
    },
    ListHold {
        list: String,
        held: bool,
    },
    ListDelete {
        list: String,
    },
    ItemSet {
        list: String,
        item: String,
        text: Option<String>,
        state: Option<TodoState>,
    },
    ItemRemove {
        list: String,
        item: String,
    },
}
impl TodoEdit {
    /// The arguments `log10_std::tools::work::todo_ops` takes, so the person and the model share one validation.
    pub fn args(&self) -> Value {
        match self {
            Self::ListCreate { list, title } => {
                json!({"op":"list_create","list":list,"title":title})
            }
            Self::ListHold { list, held } => json!({"op":"list_hold","list":list,"held":held}),
            Self::ListDelete { list } => json!({"op":"list_delete","list":list}),
            Self::ItemSet {
                list,
                item,
                text,
                state,
            } => {
                let mut args = json!({"op":"item_set","list":list,"item":item});
                if let Some(text) = text {
                    args["text"] = json!(text);
                }
                if let Some(state) = state {
                    args["state"] = json!(state.name());
                }
                args
            }
            Self::ItemRemove { list, item } => json!({"op":"item_remove","list":list,"item":item}),
        }
    }
}
/// An unused id of the form `<prefix><n>`.
pub(crate) fn fresh_id<'a>(prefix: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: std::collections::BTreeSet<_> = taken.collect();
    (1..=taken.len() + 1)
        .map(|next| format!("{prefix}{next}"))
        .find(|id| !taken.contains(id.as_str()))
        .expect("a finite set has a free id")
}

// ---------------------------------------------------------------- the palette's closed command set

/// How a `/command` line runs. `Switch` moves the conversation; `Native` and `Human` wait on the
/// native Approver in the native task (so they never share the actor loop with other requests).
/// `Human` is a human command of the CLI: the actor runs it only from the native window (BoundScreen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Direct,
    Switch,
    Native,
    Human,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    NotCommand,
    /// The CLI behaviour belongs to the terminal (`/quit`).
    Terminal,
    Parse(String),
}
/// The single routing of a `/command` line, used by the reducer. Routing is by command name;
/// the Host checks the line again.
/// shortcut: name-based routing of the legacy CLI command set; G2 replaces it with the new Host's commands.
pub(crate) fn classify(line: &str) -> Result<Class, Refusal> {
    let line = line.trim_start();
    let Some(rest) = line.strip_prefix('/') else {
        return Err(Refusal::NotCommand);
    };
    let name = rest.split_whitespace().next().unwrap_or("");
    Ok(match name {
        "new" | "resume" | "fork" | "rewind" | "archive" => Class::Switch,
        "land" | "delete" => Class::Native,
        "sessions" | "status" | "state" | "config" => Class::Direct,
        "quit" | "exit" => return Err(Refusal::Terminal),
        "" => return Err(Refusal::Parse("empty command".into())),
        name if entries().iter().any(|e| e.name.trim_start_matches('/') == name) => Class::Human,
        name => return Err(Refusal::Parse(format!("unknown command /{name}"))),
    })
}
/// A line typed in the composer is a command, not a message.
pub(crate) fn is_command(text: &str) -> bool {
    text.trim_start().starts_with('/')
}

/// The commands the palette offers: name, usage and a short description in both languages.
pub(crate) struct Entry {
    pub name: &'static str,
    pub usage: &'static str,
    pub about: Msg,
}
pub(crate) fn entries() -> &'static [Entry] {
    &crate::screens::palette_text::ENTRIES
}

/// Candidates for what has been typed: every command whose name starts with the first word.
pub(crate) fn candidates(line: &str) -> Vec<usize> {
    let word = line
        .trim_start()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("");
    let typing = !line
        .trim_start()
        .trim_start_matches('/')
        .contains(char::is_whitespace);
    entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| !typing || entry.name.starts_with(word))
        .map(|(index, _)| index)
        .collect()
}

// ---------------------------------------------------------------- view models

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoItemVm {
    pub id: String,
    pub text: String,
    pub state: TodoState,
    pub editing: bool,
    pub next: ControlId,
    pub edit: ControlId,
    pub remove: ControlId,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoTabVm {
    pub id: String,
    pub title: String,
    pub held: bool,
    pub selected: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoVm {
    pub lang: Lang,
    pub loaded: bool,
    pub from: usize,
    pub more: bool,
    pub tabs: Vec<TodoTabVm>,
    pub list: Option<String>,
    pub held: bool,
    pub items: Vec<TodoItemVm>,
    pub input_len: usize,
    pub editing: bool,
    pub can_edit: bool,
}
/// One row of the Log forest: indentation steps, and whether it is the shown head or a leaf.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TreeRowVm {
    pub id: u64,
    pub depth: u16,
    pub kind: RowKind,
    pub summary: String,
    pub leaf: bool,
    pub head: bool,
    pub selected: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TreeVm {
    pub lang: Lang,
    pub loaded: bool,
    pub rows: Vec<TreeRowVm>,
    pub older: bool,
    pub selected: Option<u64>,
    pub can_switch: bool,
    pub can_resume: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerVm {
    pub lang: Lang,
    pub loaded: bool,
    pub sandbox: bool,
    pub diff: Option<String>,
    pub pending: Vec<PendingLand>,
    pub can_land: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaletteVm {
    pub lang: Lang,
    pub line_len: usize,
    pub candidates: Vec<usize>,
    pub out: Option<PaletteOut>,
    pub busy: bool,
    pub can_run: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorkVm {
    pub todo: TodoVm,
    pub tree: TreeVm,
    pub layer: LayerVm,
    pub palette: PaletteVm,
}

/// Indentation of a forest: a node is one step deeper than its parent only when the parent has
/// several children and it is not the first of them, so a straight conversation stays one column.
pub(crate) fn forest(
    nodes: &[TreeNode],
    head: Option<u64>,
    selected: Option<u64>,
) -> Vec<TreeRowVm> {
    use std::collections::BTreeMap;
    let mut children: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for node in nodes {
        if let Some(parent) = node.parent {
            children.entry(parent).or_default().push(node.id);
        }
    }
    let mut depth: BTreeMap<u64, u16> = BTreeMap::new();
    nodes
        .iter()
        .map(|node| {
            let base = node
                .parent
                .and_then(|parent| depth.get(&parent).copied())
                .unwrap_or(0);
            let siblings = node.parent.and_then(|parent| children.get(&parent));
            let step =
                siblings.is_some_and(|list| list.len() > 1 && list.first() != Some(&node.id));
            let level = (base + u16::from(step)).min(12);
            depth.insert(node.id, level);
            TreeRowVm {
                id: node.id,
                depth: level,
                kind: node.kind,
                summary: node.summary.clone(),
                leaf: !children.contains_key(&node.id),
                head: head == Some(node.id),
                selected: selected == Some(node.id),
            }
        })
        .collect()
}

/// Human history contains messages and one entry per adjacent tool turn, never ledger noise.
fn curated(
    nodes: &[TreeNode],
    head: Option<u64>,
    selected: Option<u64>,
    lang: Lang,
) -> Vec<TreeRowVm> {
    let mut out: Vec<TreeRowVm> = Vec::new();
    let mut calls = 0;
    let inner: std::collections::BTreeSet<u64> = nodes
        .iter()
        .filter(|node| node.inner)
        .map(|node| node.id)
        .collect();
    for row in forest(nodes, head, selected) {
        if !matches!(
            row.kind,
            RowKind::User
                | RowKind::Assistant
                | RowKind::Peer
                | RowKind::ToolUse
                | RowKind::ToolResult
        ) {
            continue;
        }
        if matches!(row.kind, RowKind::ToolUse | RowKind::ToolResult) {
            calls += usize::from(row.kind == RowKind::ToolUse && !inner.contains(&row.id));
            if let Some(last) = out
                .last_mut()
                .filter(|r| matches!(r.kind, RowKind::ToolUse | RowKind::ToolResult))
            {
                last.id = row.id;
                last.head |= row.head;
                last.selected |= row.selected;
                last.summary = crate::compat::transcript::heading(calls.max(1), lang == Lang::Ja);
                continue;
            }
        } else {
            calls = 0;
        }
        out.push(row);
    }
    out
}

// ---------------------------------------------------------------- projection

/// The work panes and the palette as view models (pure; documents not yet read are `loaded:false`).
pub(crate) fn select(state: &AppState) -> WorkVm {
    let lang = state.lang();
    let w = &state.work;
    let facts = &state.host.facts;
    use super::reduce::busy;
    let idle = state.host.ready && !facts.running;
    let list = w.active_list();
    let todo = TodoVm {
        lang,
        loaded: w.todo.data.is_some(),
        from: w.todo.data.as_ref().map_or(0, |p| p.from),
        more: w.todo.data.as_ref().is_some_and(|p| p.more),
        tabs: w
            .todo
            .data
            .iter()
            .flat_map(|p| &p.lists)
            .map(|l| TodoTabVm {
                id: l.id.clone(),
                title: l.title.clone(),
                held: l.held,
                selected: list.is_some_and(|a| a.id == l.id),
            })
            .collect(),
        list: list.map(|l| l.id.clone()),
        held: list.is_some_and(|l| l.held),
        items: list
            .map(|l| {
                l.items
                    .iter()
                    .map(|i| {
                        let key = |list: &TodoList| (list.id.clone(), i.id.clone());
                        let (l, item) = key(l);
                        TodoItemVm {
                            id: i.id.clone(),
                            text: i.text.clone(),
                            state: i.state,
                            editing: w.editing.as_ref() == Some(&(l.clone(), item.clone())),
                            next: ControlId::TodoItemState {
                                list: l.clone(),
                                item: item.clone(),
                            },
                            edit: ControlId::TodoItemEdit {
                                list: l.clone(),
                                item: item.clone(),
                            },
                            remove: ControlId::TodoItemRemove { list: l, item },
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        input_len: w.input.text.len(),
        editing: w.editing.is_some(),
        can_edit: idle && !busy(state, |t| matches!(t, RequestTag::TodoEdit(_))),
    };
    let tree = w.tree.data.clone().unwrap_or_default();
    let moving = busy(state, |t| {
        matches!(t, RequestTag::NewSession | RequestTag::Resume(_))
    });
    let can_switch = idle && facts.queue == 0 && !moving;
    let tree_vm = TreeVm {
        lang,
        loaded: w.tree.data.is_some(),
        rows: curated(&tree.nodes, tree.head, w.tree_sel, lang),
        older: tree.older,
        selected: w.tree_sel,
        can_switch,
        can_resume: can_switch
            && w.tree_sel
                .is_some_and(|id| tree.nodes.iter().any(|n| n.id == id) && tree.head != Some(id)),
    };
    let layer = w.layer.data.clone().unwrap_or_default();
    let layer_vm = LayerVm {
        lang,
        loaded: w.layer.data.is_some(),
        sandbox: facts.sandbox,
        diff: layer.diff,
        can_land: facts.sandbox && !facts.running,
        pending: layer.pending,
    };
    let palette = PaletteVm {
        lang,
        line_len: w.palette.line.text.len(),
        candidates: candidates(&w.palette.line.text),
        out: w.palette.out.clone(),
        busy: busy(state, |t| matches!(t, RequestTag::Line(_))),
        can_run: !w.palette.line.text.trim().is_empty(),
    };
    WorkVm {
        todo,
        tree: tree_vm,
        layer: layer_vm,
        palette,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: u64, parent: Option<u64>) -> TreeNode {
        TreeNode {
            id,
            parent,
            kind: RowKind::User,
            summary: "User message".into(),
            inner: false,
        }
    }
    #[test]
    fn curated_history_pairs_tools_and_omits_ledger_noise() {
        let kinds = [
            RowKind::User,
            RowKind::ToolUse,
            RowKind::ToolUse,
            RowKind::Other,
            RowKind::ToolResult,
            RowKind::ToolResult,
            RowKind::Assistant,
        ];
        let nodes: Vec<_> = kinds
            .into_iter()
            .enumerate()
            .map(|(i, kind)| TreeNode {
                id: i as u64 + 1,
                parent: Some(i as u64),
                kind,
                summary: format!("row {i}"),
                inner: false,
            })
            .collect();
        let rows = curated(&nodes, Some(7), Some(3), Lang::Ja);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].id, 6);
        assert!(rows[1].selected);
        assert_eq!(rows[1].summary, "ツールを2回使用");
        assert_eq!(rows[2].kind, RowKind::Assistant);
        let mut nodes = nodes;
        nodes[2].inner = true;
        assert_eq!(
            curated(&nodes, Some(7), Some(3), Lang::Ja)[1].summary,
            "ツールを1回使用",
            "an inner call of an outer `@` call is not a model call (D-FLOW27)"
        );
    }
    #[test]
    fn the_palette_routes_every_cli_command() {
        assert_eq!(classify("/tree"), Ok(Class::Direct));
        assert_eq!(classify("  /rename my plan"), Ok(Class::Direct));
        assert_eq!(classify("/fork 7"), Ok(Class::Switch));
        assert_eq!(classify("/new"), Ok(Class::Switch));
        assert_eq!(classify("/delete 3"), Ok(Class::Native));
        assert_eq!(classify("/land"), Ok(Class::Native));
        for human in [
            "/config mode \"auto\"",
            "/mode auto",
            "/model x",
            "/run bash {}",
            "/ext enable x",
            "/export f",
            "/approver revoke",
            "/provider example env:EXAMPLE_KEY",
            "/plugin list",
            "/plugin enable example",
            "/mcp list",
            "/mcp add x cmd",
            "/mcp add x --env A=b cmd",
            "/skill list",
            "/skill add dir",
            "/models refresh example",
            "/sandbox setup",
        ] {
            assert_eq!(classify(human), Ok(Class::Human), "{human}");
        }
        assert_eq!(classify("/quit"), Err(Refusal::Terminal));
        assert!(
            matches!(classify("/provider example raw-key"), Err(Refusal::Parse(e)) if e.contains("Settings")),
            "a raw key is never a command argument"
        );
        assert_eq!(classify("hello"), Err(Refusal::NotCommand));
        assert!(matches!(classify("/nope"), Err(Refusal::Parse(_))));
        assert!(matches!(classify("/tree extra"), Err(Refusal::Parse(_))));
    }
    #[test]
    fn every_palette_entry_is_a_command_the_palette_runs() {
        for entry in entries() {
            let line = format!("/{}", entry.name);
            assert!(
                !matches!(
                    classify(&line),
                    Err(Refusal::Terminal | Refusal::NotCommand)
                ),
                "{line} is offered but refused"
            );
            assert!(entry.usage.starts_with(&line));
        }
        assert_eq!(candidates("/"), (0..entries().len()).collect::<Vec<_>>());
        assert!(
            candidates("/tr")
                .iter()
                .all(|i| entries()[*i].name.starts_with("tr"))
                && !candidates("/tr").is_empty()
        );
        assert_eq!(
            candidates("/tree "),
            (0..entries().len()).collect::<Vec<_>>(),
            "once arguments start, nothing is filtered"
        );
    }
    #[test]
    fn todo_edits_are_the_model_tools_operations_and_ids_are_fresh() {
        let edit = TodoEdit::ItemSet {
            list: "a".into(),
            item: "i2".into(),
            text: Some("write".into()),
            state: Some(TodoState::InProgress),
        };
        assert_eq!(
            edit.args(),
            json!({"op":"item_set","list":"a","item":"i2","text":"write","state":"in_progress"})
        );
        assert_eq!(
            TodoEdit::ListHold {
                list: "a".into(),
                held: true
            }
            .args()["op"],
            "list_hold"
        );
        assert_eq!(
            fresh_id("i", ["i1", "i7", "i18446744073709551615"].into_iter()),
            "i2"
        );
        assert_eq!(fresh_id("l", std::iter::empty()), "l1");
        assert_eq!(TodoState::Done.next(), TodoState::Pending);
    }
    #[test]
    fn a_forest_indents_only_at_branches() {
        // 1-2-3 straight; 2 also has child 4 (a fork); 4-5 continues.
        let rows = forest(
            &[
                node(1, None),
                node(2, Some(1)),
                node(3, Some(2)),
                node(4, Some(2)),
                node(5, Some(4)),
            ],
            Some(3),
            Some(5),
        );
        assert_eq!(
            rows.iter().map(|r| r.depth).collect::<Vec<_>>(),
            [0, 0, 0, 1, 1]
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.leaf)
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            [3, 5]
        );
        assert!(rows[2].head && rows[4].selected);
        assert_eq!(
            forest(&[node(9, Some(2))], None, None)[0].depth,
            0,
            "a parent outside the page is a root"
        );
    }
}
