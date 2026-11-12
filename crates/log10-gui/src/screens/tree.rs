//! The on-demand history drawer. All branch actions use the existing idle Host admission.
use super::{session_text as stx, work_text as wt};
use crate::app::{control::ControlId, state::RowKind, work::WorkVm};
use crate::text::{Lang, t};
use crate::ui::{ButtonKind, button::Button, list::RowButton};
use dioxus::prelude::*;
use std::rc::Rc;
fn kind_text(lang: Lang, kind: RowKind) -> &'static str {
    t(
        lang,
        match kind {
            RowKind::User => wt::TREE_USER,
            RowKind::Assistant => wt::TREE_ASSISTANT,
            RowKind::ToolUse | RowKind::ToolResult => wt::TREE_TOOL,
            _ => wt::TREE_OTHER,
        },
    )
}
fn indent(depth: u16) -> String {
    format!("{}rem", f32::from(depth) * 0.9)
}
#[component]
pub(crate) fn Tree(vm: ReadSignal<Rc<WorkVm>>) -> Element {
    let vm = vm.read().clone();
    let v = &vm.tree;
    let lang = v.lang;
    rsx! {div{class:"tree",
        if !v.loaded{p{class:"hint",{t(lang,stx::HISTORY_READING)}}}
        else if v.rows.is_empty(){p{class:"hint",{t(lang,wt::TREE_EMPTY)}}}
        else{ul{class:"tree-rows",role:"list",
            for row in &v.rows{li{key:"{row.id}",class:"tree-item",padding_left:indent(row.depth),
                RowButton{control:ControlId::TreeRow(row.id),class:"tree-row",current:Some(row.selected),
                    span{class:"tree-who",{kind_text(lang,row.kind)}}span{class:"tree-name","{row.summary}"}}
                if row.selected{div{class:"tree-bar",
                    Button{kind:ButtonKind::Primary,label:t(lang,wt::TREE_RESUME).to_owned(),control:ControlId::TreeResume,disabled:!v.can_resume}
                    Button{kind:ButtonKind::Secondary,label:t(lang,wt::TREE_FORK).to_owned(),control:ControlId::TreeFork,disabled:!v.can_switch}
                    Button{kind:ButtonKind::Secondary,label:t(lang,wt::TREE_REWIND).to_owned(),control:ControlId::TreeRewind,disabled:!v.can_switch}
                }}
            }}
        }}
        if v.older{p{class:"hint",{t(lang,wt::TREE_OLDER)}}}
    }}
}
