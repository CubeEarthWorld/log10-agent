//! gui.session: the bounded Core Log view and the composer. Rows keep their bodies in `Rc`, so a
//! status change or typing re-renders neither bodies nor the other region. The draft text never
//! enters the VDOM: the textarea is declared by `data-field` and its text travels in `values.fields`.
use crate::app::select::history_runs;
use crate::app::{
    control::{ControlId, FieldId, SessionKey},
    state::RowKind,
    vm::{ApprovalVm, ComposerVm, HistoryVm, PickerVm, RowVm, SendButton},
};
use crate::limits::MESSAGE_BYTES;
use dioxus::prelude::*;
use crate::compat::transcript;
use std::rc::Rc;
const TOOL_ENTRY: &str = "tool entry";
const STREAMING_ROW: &str = "streaming-reply";
const PENDING_ROW: &str = "pending-user";
use super::{
    approval::CardView, base_text as bt, composer::Composer, session_text as stx,
    settings_text as st,
};
use crate::text::{Lang, fmt_bytes, t, tf};
use crate::ui::{
    IconName,
    icon::Icon,
    icon_button::IconButton,
    list::{Chip, RowButton},
};

#[component]
pub(crate) fn Session(
    history: ReadSignal<Rc<HistoryVm>>,
    composer: ReadSignal<Rc<ComposerVm>>,
    picker: ReadSignal<Rc<PickerVm>>,
) -> Element {
    let started = !history.read().rows.is_empty()
        || composer.read().len > 0
        || history.read().pending_user.is_some();
    rsx! {div{class:"session-with-sidebar",div{class:if started{"conversation has-content"}else{"conversation"},History{vm:history},SessionComposer{vm:composer,picker}},SessionSidebar{vm:history}}}
}

mod sidebar_text {
    crate::text::catalog! {
        TITLE=("セッションのサイドパネル","Session sidebar"); BROWSER=("ブラウザ","Browser"); AGENTS=("サブエージェント","Subagents"); TASKS=("サブタスク","Subtasks");
        ADDRESS=("ブラウザのURL","Browser URL"); OPEN=("開く","Open"); RELOAD=("再読み込み","Reload");
        EMPTY_BROWSER=("サイトのURL、またはローカルHTMLの file:/// URL を入力してください。","Enter a site URL or a file:/// URL for a local HTML page.");
        EMPTY_AGENTS=("このセッションにサブエージェントはありません。","This session has no subagents.");
        EMPTY_TASKS=("このセッションに登録されたサブタスクはありません。","This session has no registered subtasks.");
    }
}
#[component]
fn SessionSidebar(vm: ReadSignal<Rc<HistoryVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    let Some(key) = vm.key.clone() else {
        return rsx! {};
    };
    let side = &vm.sidebar;
    if vm.approval.is_some()
        || side.closed
        || vm.viewer.is_none()
            && side.url.is_none()
            && side.agents.is_empty()
            && side.tasks.is_empty()
            && side.tab != 3
    {
        return rsx! {};
    }
    rsx! {aside{class:"session-sidebar","aria-label":t(lang,sidebar_text::TITLE),
        div{class:"viewer-head",
            div{span{class:"viewer-title selectable",{vm.viewer.as_ref().map(|v|v.title.clone()).unwrap_or_else(||t(lang,sidebar_text::TITLE).into())}}
                span{class:"meta viewer-kind",title:t(lang,if vm.viewer.as_ref().is_some_and(|v|v.failed){stx::RESULT_FAILED}else{stx::RESULT_VIEW}),"aria-label":t(lang,if vm.viewer.as_ref().is_some_and(|v|v.failed){stx::RESULT_FAILED}else{stx::RESULT_VIEW}),Icon{name:IconName::Eye}}}
            IconButton{icon:IconName::Close,label:t(lang,bt::CLOSE).to_owned(),control:ControlId::ViewerClose(key.clone())}
        }
        if let Some(viewer)=&vm.viewer{
            div{class:"viewer-document",tabindex:0,"data-result-entry":"{viewer.entry}","data-result-failed":viewer.failed.then_some("true"),
                for (index,text) in viewer.pages.iter().enumerate(){pre{key:"{index}",class:"viewer-page selectable",for (line_index,line) in text.split_inclusive('\n').enumerate(){
                    span{key:"{line_index}","data-failure":(viewer.failed&&failure_line(line)).then_some("true"),class:if line.starts_with('+'){"diff-add"}else if line.starts_with('-'){"diff-delete"}else{""},"{line}"}
                }}}
                if viewer.more{div{class:"viewer-more","data-load-more":"true",RowButton{control:ControlId::RowNext{session:key.clone(),entry:viewer.entry},class:"quiet",{t(lang,stx::HISTORY_READING)}}}}
            }
        }else{
            div{class:"sidebar-tabs",role:"tablist",
                for (tab,label,present) in [(0,sidebar_text::BROWSER,side.url.is_some()||side.tab==3),(1,sidebar_text::AGENTS,!side.agents.is_empty()),(2,sidebar_text::TASKS,!side.tasks.is_empty())]{if present{
                    crate::ui::list::Tab{control:ControlId::SidebarTab{session:key.clone(),tab},selected:side.tab==tab||tab==0&&side.tab==3,label:t(lang,label).to_owned()}
                }}
            }
            if side.tab==3||side.tab==0&&side.url.is_some(){
                div{class:"browser-toolbar",
                    crate::ui::field::LineInput{field:FieldId::BrowserUrl(key.clone()),control:ControlId::BrowserAddress(key.clone()),label:t(lang,sidebar_text::ADDRESS).to_owned()}
                    RowButton{control:ControlId::BrowserOpen(key.clone()),class:"pill",{t(lang,sidebar_text::OPEN)}}
                    RowButton{control:ControlId::BrowserRefresh(key.clone()),class:"pill",{t(lang,sidebar_text::RELOAD)}}
                }
                if side.url.is_none(){p{class:"hint",{t(lang,sidebar_text::EMPTY_BROWSER)}}}
                else{div{class:"session-browser-viewport","data-browser-session":"{key}","data-browser-revision":"{side.revision}","aria-label":t(lang,sidebar_text::BROWSER)}}
            }else{{let items=if side.tab==1||side.tasks.is_empty(){&side.agents}else{&side.tasks};rsx!{
                ul{class:"sidebar-status-list",for (name,status) in items.iter(){li{span{class:"selectable","{name}"}span{class:"meta","{status}"}}}}
            }}}
        }
    }}
}

fn failure_line(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.contains("error") || line.contains("failed") || line.contains("失敗")
}

fn size_text(lang: Lang, len: usize) -> String {
    format!(
        "{} / {}",
        fmt_bytes(lang, len as u64),
        fmt_bytes(lang, MESSAGE_BYTES as u64)
    )
}

#[component]
fn History(vm: ReadSignal<Rc<HistoryVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    let runs = history_runs(&vm);
    let items: Vec<(usize, usize)> = (0..runs.len())
        .flat_map(|at| runs[at].turn.range.clone().map(move |index| (at, index)))
        .collect();
    let session = vm.key.as_ref().map(|key| format!("{key:?}"));
    rsx! {section{class:"history",hidden:vm.hidden.then_some(true),"data-session":session,"data-streaming":vm.streaming.is_some().then_some("true"),"aria-label":t(lang,stx::HISTORY_LABEL),
        if vm.approval.is_some(){RowButton{control:ControlId::ApprovalJump,class:"approval-jump quiet",{t(lang,stx::APPROVAL_JUMP)}}}
        // Paging controls exist only while there is somewhere to go.
        if (vm.older||vm.latest)&&let Some(key)=vm.key.clone(){
            div{class:"history-bar",
                if vm.older{RowButton{control:ControlId::OlderRows(key.clone()),class:"quiet",{t(lang,stx::HISTORY_OLDER)}}}
                if vm.latest{RowButton{control:ControlId::LatestRows(key),class:"pill",{t(lang,stx::HISTORY_LATEST)}}}
            }
        }
        if vm.project&&vm.rows.is_empty(){p{class:"empty-start",{t(lang,crate::text::EMPTY_START)}}}
        if !vm.project{div{class:"empty",p{{t(lang,stx::EMPTY_PROJECT)}}RowButton{control:ControlId::ProjectName,class:"pill",{t(lang,super::project_text::PROJECT_OPEN_FOLDER)}}}}

        // One flat list keyed by row id, so a node follows its row however the turns regroup or the
        // page window slides. The key has to sit on the loop body's root (a `Fragment`, not an `if`
        // around it): otherwise Dioxus diffs by position and recreates every shifted row.
        for (at,index) in items{Fragment{key:"{runs[at].rows[index].id}",
            if let Some(key)=vm.key.clone(){
                {let run=&runs[at];let row=&run.rows[index];let tool=matches!(row.kind,RowKind::ToolUse|RowKind::ToolResult);rsx!{
                    if tool&&run.turn.tools.first().is_some_and(|item|item.call.or(item.result)==Some(index)){
                        ToolFold{rows:vm.rows.clone(),items:nested_items(run.rows,&run.turn),session:key.clone(),lang,selected:vm.viewer.as_ref().map(|v|v.entry)}
                    }
                    if !tool{HistoryRow{row:row.clone(),session:key.clone(),lang}}
                    if let Some(approval)=vm.approval.as_ref().filter(|a|a.after==Some(row.id)){ApprovalCard{lang,approval:approval.clone()}}
                }}
            }
        }}
        // The reply as it streams: one keyed row whose Markdown text only grows, so the
        // existing nodes are patched in place. The final Log row takes its place.
        // The message just sent, dimmed until the Host confirms it with a real row.
        if let Some(text)=vm.pending_user.clone(){Message{key:"{PENDING_ROW}",kind:MsgKind::User,text,pending:true}}
        if let Some(text)=vm.streaming.clone(){Message{key:"{STREAMING_ROW}",kind:MsgKind::Assistant,text,streaming:true}}
        if let Some(approval)=vm.approval.as_ref().filter(|approval|approval.after.is_none()){ApprovalCard{lang,approval:approval.clone()}}
    }}
}

/// One message in the log's markup, shared by the session history (pending and streaming ones)
/// and the commander's chat.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MsgKind {
    User,
    Assistant,
}
impl MsgKind {
    fn name(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Assistant => "Assistant",
        }
    }
}
#[component]
pub(crate) fn Message(
    kind: MsgKind,
    text: Rc<String>,
    #[props(default)] pending: bool,
    #[props(default)] streaming: bool,
) -> Element {
    rsx! {article{class:"log-row","data-kind":kind.name(),"data-pending":pending.then_some("true"),"data-streaming":streaming.then_some("true"),"aria-live":streaming.then_some("off"),crate::ui::markdown::Markdown{text}}}
}

/// The turn's tools in display order: each call the model wrote, then the inner calls it
/// dispatched (`within`, D-L58/D-FLOW27) with their depth. Shared with the terminal (`transcript::nest`).
pub(crate) fn nested_items(
    rows: &[RowVm],
    turn: &transcript::Turn,
) -> Vec<(Option<usize>, Option<usize>, usize)> {
    let calls: Vec<_> = turn
        .tools
        .iter()
        .map(|item| {
            item.call
                .or(item.result)
                .and_then(|at| rows[at].tool.as_ref())
                .map(|t| t.call.as_str())
        })
        .collect();
    let within: Vec<_> = turn
        .tools
        .iter()
        .map(|item| {
            item.call
                .and_then(|at| rows[at].tool.as_ref())
                .and_then(|t| t.within.as_deref())
        })
        .collect();
    transcript::nest(&calls, &within)
        .into_iter()
        .map(|(at, depth)| (turn.tools[at].call, turn.tools[at].result, depth))
        .collect()
}
#[component]
fn ToolFold(
    rows: Rc<[RowVm]>,
    items: Vec<(Option<usize>, Option<usize>, usize)>,
    session: SessionKey,
    lang: Lang,
    selected: Option<u64>,
) -> Element {
    // Progressive disclosure: the closed fold counts only the calls the model wrote.
    let count = items
        .iter()
        .filter(|(call, _, depth)| call.is_some() && *depth == 0)
        .count();
    let running = items
        .iter()
        .any(|(call, result, _)| call.is_some() && result.is_none());
    let title = items
        .iter()
        .rev()
        .find(|(call, result, _)| call.is_some() && result.is_none())
        .and_then(|(call, _, _)| *call)
        .map(|index| {
            let row = &rows[index];
            let (verb, target, _) = transcript::line(
                row.tool
                    .as_ref()
                    .map_or(t(lang, stx::TOOL_ACTION), |t| t.name.as_str()),
                row.body.as_deref().map_or("", String::as_str),
                None,
                false,
                lang == Lang::Ja,
            );
            transcript::running(&verb, &target, lang == Lang::Ja)
        })
        .unwrap_or_else(|| {
            let mut targets = Vec::new();
            for (call, _, _) in items.iter().filter(|(_, _, depth)| *depth == 0) {
                if let Some(at) = call {
                    let row = &rows[*at];
                    let (target, _, _) = transcript::line(
                        row.tool.as_ref().map_or("", |t| t.name.as_str()),
                        row.body.as_deref().map_or("", String::as_str),
                        Some(""),
                        false,
                        lang == Lang::Ja,
                    );
                    if !target.is_empty() && !targets.contains(&target) {
                        targets.push(target);
                    }
                    if targets.len() == 3 {
                        break;
                    }
                }
            }
            let heading = transcript::heading(count, lang == Lang::Ja);
            if targets.is_empty() {
                heading
            } else {
                format!("{heading} · {}", targets.join("、"))
            }
        });
    rsx! {ToolGroup{title,running,
        for (call,result,depth) in items{
            {let row=&rows[result.or(call).expect(TOOL_ENTRY)];let source=call.map(|i|&rows[i]);
            let name=source.and_then(|r|r.tool.as_ref()).or(row.tool.as_ref()).map(|t|t.name.as_str()).filter(|s|!s.is_empty()).unwrap_or(t(lang,stx::TOOL_ACTION));
            let args=source.and_then(|r|r.body.as_deref()).map_or("",String::as_str);
            let (verb,target,note)=transcript::line(name,args,result.and(row.body.as_deref()).map(String::as_str),row.tool.as_ref().is_some_and(|t|t.failed),lang==Lang::Ja);
            // An outer `@` call reads `<name> ×N` (`@` until its result); inner calls are ordinary runs under it.
            let verb=match transcript::flow_note(args,result.and(row.tool.as_ref()).and_then(|t|t.flow)){Some(flow)=>format!("{verb} {flow}"),None=>verb};
            rsx!{ToolItem{key:"{rows[call.or(result).expect(TOOL_ENTRY)].id}",control:ControlId::ViewerOpen{session:session.clone(),entry:row.id},selected:selected==Some(row.id),failed:row.tool.as_ref().is_some_and(|t|t.failed),running:result.is_none(),verb,target,note,depth,interactive:result.is_some()&&row.body.as_deref().is_some_and(|s|crate::text::has_content(s))}}}
        }
    }}
}
#[component]
pub(crate) fn ToolGroup(
    title: String,
    #[props(default)] running: bool,
    children: Element,
) -> Element {
    rsx! {details{class:"tool-fold tool-group",summary{if running{span{class:"spinner","aria-hidden":"true"}}span{class:"group-line","{title}"}}div{class:"tool-list",{children}}}}
}
#[component]
pub(crate) fn ToolItem(
    control: ControlId,
    verb: String,
    target: String,
    note: String,
    #[props(default)] selected: bool,
    #[props(default)] failed: bool,
    #[props(default)] running: bool,
    #[props(default = true)] interactive: bool,
    #[props(default)] depth: usize,
) -> Element {
    let class = if depth == 0 {
        "tool-item".to_owned()
    } else {
        format!("tool-item tool-inner tool-depth-{}", depth.min(3))
    };
    let content = rsx! {span{class:"tool-status","aria-hidden":"true",if running{span{class:"spinner"}}else{{if failed{"×"}else{""}}}}span{class:"tool-verb","{verb}"}code{"{target}"}if failed{span{class:"tool-error","{note}"}}if interactive{span{"›"}}};
    if interactive {
        rsx! {RowButton{control,class,current:Some(selected),{content}}}
    } else {
        rsx! {div{class:"{class}",{content}}}
    }
}

#[component]
fn HistoryRow(row: RowVm, session: SessionKey, lang: Lang) -> Element {
    let body = row
        .body
        .as_ref()
        .map(|text| text.as_str())
        .unwrap_or(t(lang, stx::HISTORY_READING))
        .to_owned();
    if row.kind == RowKind::Attachment {
        let path = row.label.clone();
        let title = tf(lang, stx::ATTACHED_FILE, &[("path", &path)]);
        return rsx! {details{class:"log-row tool-fold","data-kind":"Attachment",summary{span{class:"group-line","{title}"}}if row.has_body{pre{class:if row.body.is_some(){"selectable"}else{"selectable pending"},"{body}"}}}};
    }
    rsx! {article{class:"log-row","data-kind":match row.kind{RowKind::User=>"User",RowKind::Assistant=>"Assistant",RowKind::Peer=>"Peer",_=>"Observation"},
        if row.kind==RowKind::Peer{h3{"{row.label}"}}
        if row.has_body{
            if matches!(row.kind,RowKind::User|RowKind::Assistant|RowKind::Peer)&&let Some(text)=row.body.clone(){crate::ui::markdown::Markdown{text}}
            else if row.kind==RowKind::HumanOp&&row.eof&&let Some(text)=row.body.clone(){super::result::CommandResult{lang,text}}
            else{pre{class:if row.body.is_some(){"selectable"}else{"selectable pending"},"{body}"}}
            if !row.eof{RowButton{control:ControlId::ViewerOpen{session,entry:row.id},class:"quiet",{t(lang,stx::SHOW_DETAILS)}}}
        }
    }}
}

/// A pending approval at the position of its request: the inline card when the Host published one;
/// otherwise pending facts only, until its transport publishes the review.
#[component]
fn ApprovalCard(lang: Lang, approval: ApprovalVm) -> Element {
    if let Some(card) = approval.card {
        return rsx! {CardView{vm:card}};
    }
    let title = tf(lang, bt::PENDING_APPROVALS, &[("n", &approval.count)]);
    rsx! {aside{class:"approval-card",role:"status","aria-label":"{title}",
        div{class:"approval-head",
            span{class:"approval-mark","aria-hidden":"true",Icon{name:IconName::Question}}
            div{class:"approval-text",span{class:"approval-title","{title}"}span{class:"meta",{t(lang,stx::APPROVAL_NOTE)}}for text in approval.reviews{pre{class:"approval-review","{text}"}}}}
    }}
}

#[component]
fn SessionComposer(vm: ReadSignal<Rc<ComposerVm>>, picker: ReadSignal<Rc<PickerVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    let stop = vm.button == SendButton::Stop;
    let queued = tf(lang, bt::QUEUED, &[("n", &vm.queued.to_string())]);
    let size = size_text(lang, vm.len);
    // The size is noise until the limit is near.
    let near_limit = vm.len >= MESSAGE_BYTES / 10 * 8;
    let key = vm.key.clone();
    let input = key
        .clone()
        .map(|key| (FieldId::Draft(key.clone()), ControlId::Composer(key)));
    let stop_button = key
        .clone()
        .filter(|_| stop)
        .map(|key| (ControlId::Stop(key), t(lang, stx::COMPOSER_STOP).to_owned()));
    let send = key
        .clone()
        .filter(|_| !stop)
        .map(|key| (ControlId::Send(key), t(lang, stx::COMPOSER_SEND).to_owned()));
    let above = rsx! {
        if picker.read().open{div{class:"composer-picker",role:"group","aria-label":t(lang,super::settings_text::PICKER_LABEL),super::picker::PickerDialog{vm:picker}}}
        if vm.restored{p{class:"restored",role:"status",{t(lang,stx::COMPOSER_RESTORED)}}}
        // A tab switch in flight keeps the (disabled) composer; the button belongs to a really empty window.
        if key.is_none()&&!vm.switching{RowButton{control:ControlId::NewSession,class:"pill",disabled:vm.disabled,{t(lang,super::project_text::PROJECT_NEW_SESSION)}}}
    };
    let meta = rsx! {
        if vm.queued>0{span{class:"meta","{queued}"}}
        if near_limit{span{class:"meta","{size}"}}
    };
    // One quiet row under the composer (R8): permission mode, model, working folder. Each change
    // goes through the existing Host paths (a mode change is a signed config input on the approval card).
    let footer = rsx! {div{class:"composer-footer",
        div{class:"footer-modes",role:"group","aria-label":t(lang,bt::FOOTER_MODE),title:t(lang,bt::FOOTER_MODE),
            for (index,label) in [st::SETTINGS_MODE_READ_ONLY,st::SETTINGS_MODE_AUTO,st::SETTINGS_MODE_FULL_ACCESS].into_iter().enumerate(){
                Chip{key:"{index}",label:t(lang,label).to_owned(),control:ControlId::ConfigChoice{key:crate::compat::KeyId::Mode,index},pressed:vm.mode==Some(index),disabled:vm.native_busy||vm.mode.is_none()}
            }
        }
        if let Some(key)=key.clone(){
            RowButton{control:ControlId::ModelChip(key),class:"chip footer-model",expanded:Some(picker.read().open),title:t(lang,stx::COMPOSER_MODEL_TITLE).to_owned(),{vm.model.as_deref().map(crate::text::model).map(str::to_owned).unwrap_or_else(||t(lang,stx::COMPOSER_MODEL_UNSET).to_owned())}}
        }
        RowButton{control:ControlId::FooterFolder,class:"chip footer-folder",disabled:vm.folder_locked,
            title:if vm.folder_locked{t(lang,bt::FOOTER_FOLDER_LOCKED).to_owned()}else{t(lang,bt::FOOTER_FOLDER).to_owned()},
            Icon{name:IconName::Folder}{vm.folder.clone().unwrap_or_else(||t(lang,bt::FOOTER_NO_FOLDER).to_owned())}}
    }};
    rsx! {Composer{lang,input,label:t(lang,stx::COMPOSER_LABEL).to_owned(),placeholder:t(lang,stx::COMPOSER_PLACEHOLDER).to_owned(),rows:3,
    disabled:vm.disabled||vm.switching,send,send_disabled:vm.disabled||vm.switching||vm.busy_send||vm.empty,stop:stop_button,status:vm.status.clone(),above,meta,footer}}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon::testing::render;
    fn app() -> Element {
        rsx! {ApprovalCard{lang:Lang::En,approval:ApprovalVm{reviews:Vec::new(),after:None,count:"2".to_owned(),card:None}}}
    }
    #[test]
    fn without_an_inline_card_only_pending_facts_are_shown() {
        let html = render(app);
        assert!(
            html.contains("role=\"status\"")
                && html.contains("Unanswered approvals 2")
                && !html.contains("native approval window"),
            "{html}"
        );
        assert!(
            !html.contains("<button"),
            "pending facts are not an answer surface: {html}"
        );
    }
    /// D-FLOW27: the closed fold counts the model's calls; opened, the outer `@` call reads
    /// `<name> ×N` and its inner runs (`within`) follow it as ordinary, indented tool rows.
    #[test]
    fn flow_outer_row_groups_inner_runs() {
        fn rows() -> Rc<[RowVm]> {
            let row =
                |id, kind, call: &str, within: Option<&str>, flow: Option<u32>, text: &str| RowVm {
                    id,
                    kind,
                    tool: Some(transcript::Tool {
                        call: call.into(),
                        name: "read".into(),
                        failed: false,
                        within: within.map(Into::into),
                        flow,
                    }),
                    label: String::new(),
                    body: Some(Rc::new(text.into())),
                    has_body: true,
                    offset: 0,
                    next: text.len() as u64,
                    eof: true,
                };
            vec![
                row(
                    1,
                    RowKind::ToolUse,
                    "o",
                    None,
                    None,
                    r##"{"@":{"each":"#1","set":{"path":"it"}}}"##,
                ),
                row(
                    2,
                    RowKind::ToolUse,
                    "i1",
                    Some("o"),
                    None,
                    r#"{"path":"src/a.rs"}"#,
                ),
                row(3, RowKind::ToolResult, "i1", None, None, "fn a(){}"),
                row(
                    4,
                    RowKind::ToolUse,
                    "i2",
                    Some("o"),
                    None,
                    r#"{"path":"src/b.rs"}"#,
                ),
                row(5, RowKind::ToolResult, "i2", None, None, "fn b(){}"),
                row(
                    6,
                    RowKind::ToolResult,
                    "o",
                    None,
                    Some(2),
                    "[0] ok
[1] ok",
                ),
            ]
            .into()
        }
        fn app() -> Element {
            let rows = rows();
            let turn = transcript::turns(&rows[..], |r| match r.kind {
                RowKind::ToolUse => transcript::Record::Call(&r.tool.as_ref().unwrap().call),
                _ => transcript::Record::Result(&r.tool.as_ref().unwrap().call),
            })
            .remove(0);
            let items = nested_items(&rows, &turn);
            let session = SessionKey::new("s").unwrap();
            rsx! {ToolFold{rows,items,session,lang:Lang::En,selected:None}}
        }
        let html = render(app);
        assert!(
            html.contains("Used 1 tools"),
            "the closed fold counts only the outer call: {html}"
        );
        assert!(html.contains("×2"), "{html}");
        let (outer, a, b) = (
            html.find("×2").unwrap(),
            html.find("src/a.rs").unwrap(),
            html.find("src/b.rs").unwrap(),
        );
        assert!(outer < a && a < b, "inner runs follow their outer: {html}");
        assert_eq!(html.matches("tool-inner tool-depth-1").count(), 2, "{html}");
        assert!(
            !html.contains("outline") && !html.contains("\"@\""),
            "{html}"
        );
    }
    #[test]
    fn an_approval_belongs_to_the_open_tool_call_at_the_end_of_the_conversation() {
        let row = |id, kind| RowVm {
            id,
            kind,
            tool: None,
            label: String::new(),
            body: None,
            has_body: false,
            offset: 0,
            next: 0,
            eof: true,
        };
        assert_eq!(
            crate::app::select::approval_anchor(&[row(1, RowKind::User), row(2, RowKind::ToolUse)]),
            Some(2)
        );
        assert_eq!(
            crate::app::select::approval_anchor(&[
                row(2, RowKind::ToolUse),
                row(3, RowKind::ToolResult)
            ]),
            None,
            "the call already has its result: an administrative or child request"
        );
        assert_eq!(crate::app::select::approval_anchor(&[]), None);
    }

    /// A chat update must patch the DOM, never rebuild rows that already exist: a recreated
    /// `.log-row` replays its mount animation, which is the visible flash.
    mod identity {
        use super::*;
        use dioxus::dioxus_core::Mutation;
        use std::cell::Cell;
        thread_local! {static SLOT: Cell<Option<Signal<Rc<HistoryVm>>>> = const{Cell::new(None)};}
        fn app() -> Element {
            let vm = use_signal(|| {
                SLOT.with(|s| s.take());
                Rc::new(vm(&[]))
            });
            SLOT.with(|s| s.set(Some(vm)));
            rsx! {History{vm}}
        }
        fn rowvm(id: u64, kind: RowKind, call: &str) -> RowVm {
            RowVm {
                id,
                kind,
                tool: matches!(kind, RowKind::ToolUse | RowKind::ToolResult).then(|| {
                    transcript::Tool {
                        call: call.into(),
                        name: "read".into(),
                        failed: false,
                        within: None,
                        flow: None,
                    }
                }),
                label: String::new(),
                body: Some(Rc::new(format!("body {id}"))),
                has_body: true,
                offset: 0,
                next: 1,
                eof: true,
            }
        }
        fn vm(rows: &[RowVm]) -> HistoryVm {
            HistoryVm {
                lang: Lang::En,
                project: true,
                key: SessionKey::new("s"),
                rows: rows.to_vec().into(),
                older: false,
                latest: false,
                hidden: false,
                approval: None,
                viewer: None,
                sidebar: Default::default(),
                streaming: None,
                pending_user: None,
            }
        }
        /// Edits produced by moving the history from `before` to `after`.
        fn edits(before: &[RowVm], after: &[RowVm]) -> Vec<Mutation> {
            let mut dom =
                VirtualDom::new(app).with_root_context(crate::app::dispatch::Queue::default());
            dom.rebuild_in_place();
            let sig = SLOT.with(|s| s.get()).unwrap();
            dom.in_scope(ScopeId::APP, || sig.clone().set(Rc::new(vm(before))));
            dom.render_immediate_to_vec();
            dom.in_scope(ScopeId::APP, || sig.clone().set(Rc::new(vm(after))));
            dom.render_immediate_to_vec().edits
        }
        /// `.log-row` articles created by the update (each is born with its `data-kind`).
        fn created(before: &[RowVm], after: &[RowVm]) -> usize {
            edits(before, after)
                .iter()
                .filter(|m| {
                    matches!(
                        m,
                        Mutation::SetAttribute {
                            name: "data-kind",
                            ..
                        }
                    )
                })
                .count()
        }
        #[test]
        fn a_chat_update_creates_only_the_new_rows() {
            let u = rowvm(1, RowKind::User, "");
            let a = rowvm(2, RowKind::Assistant, "");
            let t1 = rowvm(3, RowKind::ToolUse, "c1");
            let r1 = rowvm(4, RowKind::ToolResult, "c1");
            let a2 = rowvm(5, RowKind::Assistant, "");
            let u2 = rowvm(6, RowKind::User, "");
            let all = [u, a, t1, r1, a2, u2];
            // Every prefix grows by one row; only a prose row is a new article (tool rows live in the fold).
            for end in 1..all.len() {
                let new = usize::from(!matches!(
                    all[end].kind,
                    RowKind::ToolUse | RowKind::ToolResult
                ));
                assert_eq!(
                    created(&all[..end], &all[..=end]),
                    new,
                    "growing to {} rows",
                    end + 1
                );
            }
            // A new head that drops the oldest row keeps the others (the page window slides in long chats).
            assert_eq!(created(&all[..4], &all[1..5]), 1);
            assert_eq!(created(&all[..2], &all[1..3]), 0);
        }
    }
}
