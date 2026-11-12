//! Command: the bubble map is the list; only unseen completions and human waits sit below it.
use super::{
    command_layout::{self as layout, Kind, Node, State},
    command_text as ct,
    composer::Composer,
    session::{Message, MsgKind},
};
use crate::app::{
    control::{ControlId, DragHandle, FieldId},
    vm::{CommandVm, Phase, StatusVm},
};
use crate::text::{Lang, t};
use crate::ui::{
    IconName,
    icon::Icon,
    icon_button::IconButton,
    list::{Chip, RowButton},
};
use dioxus::prelude::*;
use crate::compat::{Record, Role, SessionView, Snapshot};
#[cfg(test)]
use crate::compat::Label;
use std::rc::Rc;
fn state_of(view: &SessionView) -> State {
    State::of(&view.status, view.pending_approvals, view.pending_lands)
}
fn state_label(lang: Lang, state: State) -> &'static str {
    t(
        lang,
        match state {
            State::Running => crate::text::RUNNING,
            State::Waiting => crate::text::WAITING,
            State::Done => crate::text::DONE,
            State::Failed => crate::text::FAILED,
            State::Idle => crate::text::IDLE,
        },
    )
}
fn session_name(snapshot: &Snapshot, view: &SessionView, lang: Lang) -> String {
    // The current Host publishes one root. The saved session name is supplied by the projection.
    let _ = snapshot;
    if view.id.contains('/') {
        if view.builder.is_empty() {
            t(lang, ct::SESSION).into()
        } else {
            view.builder.clone()
        }
    } else if view.builder.is_empty() {
        t(lang, ct::SESSION).into()
    } else if view.id.starts_with("log:") {
        view.builder.clone()
    } else {
        crate::text::name(lang, &view.builder)
    }
}
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Orchestrator => "orchestrator",
        Kind::Session => "session",
        Kind::Task => "task",
    }
}
fn side_name(side: layout::Side) -> &'static str {
    match side {
        layout::Side::Below => "below",
        layout::Side::Above => "above",
        layout::Side::Right => "right",
        layout::Side::Left => "left",
    }
}
fn px(v: f32) -> String {
    format!("{v:.1}px")
}
fn edge_style(
    a: [f32; 2],
    min: [f32; 2],
    (dx, dy): (f32, f32),
) -> (String, String, String, String) {
    (
        px(a[0] - min[0]),
        px(a[1] - min[1]),
        px(dx.hypot(dy)),
        format!("rotate({:.4}rad)", dy.atan2(dx)),
    )
}
/// `nodes` minus what the commander hides: finished sessions, dismissed (`recent`) ones and,
/// with them, everything below. A session whose owner is hidden is dropped, never re-attached to
/// the centre; parents are renumbered. (Overview rows keep reading the snapshot.)
pub(crate) fn visible_nodes(
    snapshot: &Snapshot,
    recent: &std::collections::BTreeSet<String>,
    lang: Lang,
) -> Vec<Node> {
    let mut kept: Vec<Node> = Vec::new();
    for node in nodes(snapshot, lang) {
        if kept.is_empty() {
            kept.push(node);
            continue;
        }
        if node.state == State::Done || recent.contains(&node.id) {
            continue;
        }
        let owner = match node.id.rsplit_once('/') {
            Some((owner, _)) => kept.iter().position(|n| n.id == owner),
            None => Some(0),
        };
        if let Some(parent) = owner {
            kept.push(Node {
                parent: Some(parent),
                ..node
            });
        }
    }
    kept
}
/// Every offered session, parent-first; tool calls never become graph nodes.
pub(crate) fn nodes(snapshot: &Snapshot, lang: Lang) -> Vec<Node> {
    let running = snapshot
        .sessions
        .iter()
        .any(|s| state_of(s) == State::Running);
    let mut nodes = vec![Node {
        id: "orchestrator".into(),
        parent: None,
        kind: Kind::Orchestrator,
        state: if running { State::Running } else { State::Idle },
        title: t(lang, ct::ORCHESTRATOR).into(),
    }];
    for view in &snapshot.sessions {
        let owner = view
            .id
            .rsplit_once('/')
            .and_then(|(id, _)| nodes.iter().position(|n| n.id == id))
            .unwrap_or(0);
        nodes.push(Node {
            id: view.id.clone(),
            parent: Some(owner),
            kind: if owner == 0 {
                Kind::Session
            } else {
                Kind::Task
            },
            state: state_of(view),
            title: session_name(snapshot, view, lang),
        });
    }
    nodes
}

/// What the graph draws. The reducer's bubble drag uses the same function, so a pointer position
/// and the drawn bubbles share one coordinate frame (`min` is the drawn world's corner).
pub(crate) struct Geometry {
    pub graph: Vec<Node>,
    pub centres: Vec<[f32; 2]>,
    pub labels: Vec<String>,
    pub boxes: Vec<Option<layout::Label>>,
    pub min: [f32; 2],
    pub max: [f32; 2],
}
pub(crate) fn geometry(vm: &CommandVm) -> Geometry {
    let lang = vm.lang;
    let mut graph = visible_nodes(&vm.snapshot, &vm.recent, lang);
    if vm.busy_chat {
        graph[0].state = State::Running;
    }
    for node in &mut graph {
        if let Some(name) = vm.names.get(&node.id) {
            node.title = name.clone();
        }
    }
    let mut slots = vm.slots.clone();
    layout::sync_slots(&graph, &mut slots);
    let mut centres = layout::place_sticky(&graph, &slots).centres;
    layout::pin(&graph, &mut centres, &vm.pins, vm.held.as_deref());
    let labels = crate::text::distinct_titles(
        &graph.iter().map(|n| n.title.clone()).collect::<Vec<_>>(),
        24,
    );
    // Real pixels: bubbles keep their readable radii here; the page scales the whole world to fit
    // the stage (`motion.fit`). Labels take a free side of their bubble.
    let widths: Vec<f32> = labels.iter().map(|l| layout::label_width(l)).collect();
    let boxes = layout::place_labels(&graph, &centres, &widths);
    let (min, max) = layout::frame(&graph, &centres, &boxes);
    Geometry {
        graph,
        centres,
        labels,
        boxes,
        min,
        max,
    }
}
#[component]
pub(crate) fn Command(vm: ReadSignal<Rc<CommandVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    let Geometry {
        graph,
        centres,
        labels,
        boxes,
        min,
        max,
    } = geometry(&vm);
    let (world_w, world_h) = (px(max[0] - min[0]), px(max[1] - min[1]));
    // Changes exactly when a bubble appears, goes or moves: the page glides and refits on it only.
    let rev = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (node, c) in graph.iter().zip(&centres) {
            (&node.id, c[0].to_bits(), c[1].to_bits()).hash(&mut hasher);
        }
        (
            min[0].to_bits(),
            min[1].to_bits(),
            max[0].to_bits(),
            max[1].to_bits(),
        )
            .hash(&mut hasher);
        format!("{:x}", hasher.finish())
    };
    rsx! {div{class:"command",
        // The window title bar names 指揮; this row only carries the manual start when Builders exist.
        if !vm.snapshot.builders.is_empty(){header{class:"command-heading",
            details{class:"manual-start",
                summary{title:t(lang,ct::START),"aria-label":t(lang,ct::START),"＋"}
                div{class:"manual-panel",div{class:"builders",for name in &vm.snapshot.builders{Chip{label:crate::text::name(lang,name),control:ControlId::CommandBuilder(name.clone()),pressed:vm.builder.as_deref()==Some(name.as_str())}}}
                    p{class:"hint",{t(lang,ct::MANUAL_NOTE)}}
                    RowButton{control:ControlId::CommandStart,class:"pill",disabled:vm.chat_empty||vm.builder.is_none()||!vm.connected||vm.busy_start,{t(lang,ct::START)}}
                }
            }}
        }
        div{class:"graph-stage",div{class:"graph-scroll",
            div{class:"graph-world","data-rev":"{rev}","data-origin-x":"{min[0]}","data-origin-y":"{min[1]}","data-dragging":vm.dragging.then_some("true"),"data-held":vm.held.clone(),width:"{world_w}",height:"{world_h}",role:"group","aria-label":t(lang,ct::GRAPH),
                for (index,node) in graph.iter().enumerate().skip(1){
                    {let parent=node.parent.unwrap_or(0);let (a,b)=(centres[parent],centres[index]);
                    let (left,top,span,turn)=edge_style(a,min,(b[0]-a[0],b[1]-a[1]));
                    rsx!{div{key:"{node.id}",class:"graph-edge","data-edge":"{node.id}","aria-hidden":"true",left:"{left}",top:"{top}",width:"{span}",transform:"{turn}"}}}
                }
                for (index,node) in graph.iter().enumerate(){
                    {let c=centres[index];let r=node.kind.radius();
                    // The label box is given relative to the bubble's own top-left corner.
                    let tag=boxes[index].map(|b|(px(b.x-(c[0]-r)),px(b.y-(c[1]-r)),px(b.w),side_name(b.side)));
                    rsx!{Bubble{key:"{node.id}",node:node.clone(),parent:node.parent.map(|p|graph[p].id.clone()).unwrap_or_default(),label:labels[index].clone(),tag,left:px(c[0]-min[0]),top:px(c[1]-min[1]),width:px(r*2.0),lang,offline:!vm.connected&&index==0,selected:vm.selected.as_deref()==Some(node.id.as_str())}}}
                }
            }
        }
        // In the stage and out of the flow: appearing never moves the chat below it.
        if graph.len()>1||vm.busy_chat{div{class:"graph-legend","aria-label":t(lang,ct::LEGEND),for state in [State::Running,State::Waiting,State::Failed,State::Idle]{span{"data-state":state.name(),"{state_label(lang,state)}"}}}}
        // Page-only: the page's script refits the whole graph (it also refits on a double click).
        button{class:"icon-btn fit-button","type":"button","data-slot":"button","data-size":"icon","data-kind":"quiet","data-variant":"ghost","data-fit":"true","aria-label":t(lang,ct::FIT),title:t(lang,ct::FIT),Icon{name:IconName::Fit}}
        }
        if graph.len()==1&&!vm.busy_chat{p{class:"command-empty hint",{t(lang,ct::CHAT_EMPTY)}}}
        Overview{vm:vm.clone()}
        Chat{vm:vm.clone()}
    }}
}
#[component]
fn Bubble(
    node: Node,
    parent: String,
    label: String,
    tag: Option<(String, String, String, &'static str)>,
    left: String,
    top: String,
    width: String,
    lang: Lang,
    offline: bool,
    selected: bool,
) -> Element {
    // Without a project the central bubble still stands (R8 item 7); its name says it is not connected.
    let name = if offline {
        format!("{}: {}", node.title, t(lang, ct::OFFLINE))
    } else {
        format!("{}: {}", node.title, state_label(lang, node.state))
    };
    let control = if node.kind == Kind::Orchestrator {
        ControlId::CommandRoot
    } else {
        ControlId::CommandCard(node.id.clone())
    };
    let (click, focus) = (
        crate::ui::button::use_click(&control),
        crate::ui::button::use_focus(&control),
    );
    // Individual style properties preserve the page's style-src CSP; a style string is rejected.
    rsx! {button{class:"bubble","type":"button","data-focus":control.key(),"data-parent":"{parent}","data-node":"{node.id}","data-drag":DragHandle::Bubble(node.id.clone()).to_attr(),"data-kind":kind_name(node.kind),"data-state":node.state.name(),"aria-label":"{name}","aria-current":selected,title:"{name}",left,top,width,onclick:click,onfocusin:focus,
        if let Some((x,y,w,side))=tag{span{"data-side":side,left:x,top:y,width:w,{label}}}else{span{{label}}}
    }}
}
fn needs_attention(view: &SessionView, vm: &CommandVm) -> bool {
    state_of(view) == State::Waiting || vm.recent.contains(&view.id)
}
#[component]
fn Overview(vm: Rc<CommandVm>) -> Element {
    let lang = vm.lang;
    rsx! {div{class:"overview",role:"list","aria-label":t(lang,ct::TAB_OVERVIEW),
        for view in vm.snapshot.sessions.iter().filter(|view|needs_attention(view,&vm)){SessionCard{key:"{view.id}",view:view.clone(),vm:vm.clone()}}
    }}
}

#[component]
fn SessionCard(view: SessionView, vm: Rc<CommandVm>) -> Element {
    let lang = vm.lang;
    let state = if state_of(&view) == State::Waiting {
        State::Waiting
    } else {
        State::Done
    };
    let heading = vm
        .names
        .get(&view.id)
        .cloned()
        .unwrap_or_else(|| session_name(&vm.snapshot, &view, lang));
    let label = state_label(lang, state);
    rsx! {div{class:"attention-row",role:"listitem","data-state":state.name(),
        SessionRow{control:ControlId::CommandCard(view.id.clone()),label:heading.clone(),meta:label.to_owned(),state,current:vm.selected.as_deref()==Some(view.id.as_str()),title:format!("{heading}: {label}"),class:"attention-head",
            trailing:rsx!{if state==State::Done{IconButton{control:ControlId::CommandDismiss(view.id.clone()),icon:IconName::Close,label:t(lang,ct::DISMISS).to_owned()}}}}
    }}
}
/// One session as a list row: the project list and the commander's attention rows share it. The
/// `trailing` controls sit beside the row button, not inside it.
#[component]
pub(crate) fn SessionRow(
    control: ControlId,
    label: String,
    meta: String,
    state: State,
    current: bool,
    title: String,
    #[props(default)] class: String,
    #[props(default)] disabled: bool,
    trailing: Element,
) -> Element {
    rsx! {
        RowButton{control,class:"session-row {class}",title,current:Some(current),disabled,state:state.name().to_owned(),
            span{class:"session-name","{label}"}
            if !meta.is_empty(){span{class:"session-meta","{meta}"}}
            span{class:"dot","aria-hidden":"true"}}
        {trailing}
    }
}
/// How a record of the Command conversation is drawn: what the person and the model said as
/// Markdown, a tool call as one short line, a session's output folded and as plain text, a
/// problem as an alert.
#[derive(Debug, PartialEq, Eq)]
enum LineKind {
    User,
    Reply,
    Tool,
    Observed,
    Problem,
}
fn line_kind(record: &Record) -> LineKind {
    match record.role {
        Role::User => LineKind::User,
        Role::Observation => LineKind::Observed,
        Role::Orchestrator if record.text.starts_with("[error] ") => LineKind::Problem,
        Role::Orchestrator if record.session.is_some() && record.text.starts_with("session.") => {
            LineKind::Tool
        }
        Role::Orchestrator => LineKind::Reply,
    }
}
#[component]
fn ChatLine(record: Record, lang: Lang) -> Element {
    let text = Rc::new(record.text.clone());
    match line_kind(&record) {
        LineKind::User => rsx! {Message{kind:MsgKind::User,text}},
        LineKind::Reply => rsx! {Message{kind:MsgKind::Assistant,text}},
        LineKind::Tool => {
            let short: String = record.text.chars().take(96).collect();
            rsx! {p{class:"chat-tool","data-role":"tool",title:"{record.text}","{short}"}}
        }
        LineKind::Observed => {
            let session = record.session.clone().unwrap_or_default();
            rsx! {details{class:"chat-line","data-role":"observed",summary{"{t(lang,ct::CHAT_OBSERVED)} {session}"}pre{class:"selectable","{record.text}"}}}
        }
        LineKind::Problem => {
            let shown = record.text.trim_start_matches("[error] ").to_owned();
            rsx! {p{class:"chat-line chat-problem",role:"alert","data-role":"problem","{shown}"}}
        }
    }
}
#[component]
fn Chat(vm: Rc<CommandVm>) -> Element {
    let lang = vm.lang;
    let snapshot = &vm.snapshot;
    // The commander thinks while the Host works on the chat (the same status line as a session's run).
    let status = (snapshot.busy || vm.busy_chat).then_some(StatusVm {
        phase: Phase::Thinking,
        secs: vm.busy_secs,
        tool: None,
    });
    // Typing is always possible; sending waits for a project (R8 item 10), said here rather than in a toast.
    let footer = rsx! {if !vm.connected{p{class:"hint command-offline",role:"status",{t(lang,if vm.project_open{crate::link::error_text::ORCHESTRATOR_UNAVAILABLE}else{crate::link::error_text::NO_WORKSPACE})}}}};
    rsx! {div{class:"chat",
        if snapshot.floor.is_private(){p{class:"hint lineage-notice",{t(lang,ct::PRIVATE_NOTICE)}}}
        if !snapshot.chat.is_empty(){
            // column-reverse keeps the newest line in view without script (D-CMDTURN31).
            div{class:"command-history",role:"log","aria-label":t(lang,ct::CHAT_LOG),tabindex:"0",
                div{class:"command-history-inner",
                    for (index,record) in snapshot.chat.iter().enumerate(){ChatLine{key:"{index}",record:record.clone(),lang}}
                }
            }
        }
        Composer{lang,input:Some((FieldId::CommandChat,ControlId::CommandChatInput)),label:t(lang,ct::CHAT_PH).to_owned(),placeholder:t(lang,ct::CHAT_PH).to_owned(),rows:2,disabled:false,
            send:Some((ControlId::CommandChatSend,t(lang,ct::SEND).to_owned())),send_disabled:vm.chat_empty||!vm.connected||vm.busy_chat,stop:None,status,above:rsx!{},meta:rsx!{},footer}
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graph_shows_idle_running_finished_and_nested_sessions() {
        let mut snapshot = Snapshot::default();
        assert_eq!(nodes(&snapshot, Lang::En).len(), 1);
        snapshot.sessions.push(SessionView {
            id: "s".into(),
            label: Label::PUBLIC,
            status: "idle".into(),
            builder: "coding".into(),
            model: "model".into(),
            mode: "host".into(),
            used: 0,
            queue: 0,
            pending_approvals: 0,
            pending_lands: 0,
            children: Vec::new(),
            output: None,
        });
        assert_eq!(nodes(&snapshot, Lang::En).len(), 2);
        snapshot.sessions[0].status = "running".into();
        let graph = nodes(&snapshot, Lang::En);
        assert_eq!(graph.len(), 2);
        assert_eq!(graph[1].parent, Some(0));
        assert_eq!(
            graph[0].state,
            State::Running,
            "the central Command bubble must ripple while work is running"
        );
        snapshot.sessions[0].status = "idle".into();
        let mut child = snapshot.sessions[0].clone();
        child.id = "s/1".into();
        child.status = "stopped".into();
        snapshot.sessions.push(child);
        let mut nested = snapshot.sessions[0].clone();
        nested.id = "s/1/2".into();
        nested.children.clear();
        nested.status = "running".into();
        snapshot.sessions.push(nested);
        let graph = nodes(&snapshot, Lang::En);
        assert_eq!(graph.len(), 4);
        assert_eq!(
            graph[2].state,
            State::Done,
            "retained children are real graph content"
        );
        assert_eq!(graph[3].parent, Some(2));
        assert_eq!(graph[3].state, State::Running);
        // The commander hides finished sessions and everything below them (no re-attach to the centre).
        let none = Default::default();
        let shown = visible_nodes(&snapshot, &none, Lang::En);
        assert_eq!(
            shown.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["orchestrator", "s"],
            "s/1 is finished, so s/1/2 goes with it"
        );
        let dismissed = std::iter::once("s".to_owned()).collect();
        assert_eq!(visible_nodes(&snapshot, &dismissed, Lang::En).len(), 1);
        snapshot.sessions.push(SessionView {
            id: "s/3".into(),
            status: "running".into(),
            ..snapshot.sessions[0].clone()
        });
        let shown = visible_nodes(&snapshot, &none, Lang::En);
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[2].parent, Some(1), "parents are renumbered");
        snapshot.sessions.pop();
        snapshot.sessions[0].pending_approvals = 1;
        for id in 1..=3 {
            let mut idle = snapshot.sessions[0].clone();
            idle.id = format!("log:{id}");
            idle.pending_approvals = 0;
            snapshot.sessions.push(idle);
        }
        let graph = nodes(&snapshot, Lang::En);
        assert_eq!(graph.len(), snapshot.sessions.len() + 1);
        assert_eq!(graph[1].state, State::Waiting);
        assert_eq!(
            graph
                .iter()
                .skip(1)
                .map(|node| &node.id)
                .collect::<Vec<_>>(),
            snapshot
                .sessions
                .iter()
                .map(|row| &row.id)
                .collect::<Vec<_>>(),
            "graph and list use exactly the same snapshot membership and order"
        );
    }
}
