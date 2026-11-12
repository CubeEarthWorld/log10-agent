//! gui.todo: the session's checklists as tabs. Items change state, edit, delete and lists hold in
//! place; each is the same operation the model's `todo` tool has, recorded at once as the person's
//! and told to the model at the next boundary. Edits wait while a run is active (the Host's rule).
use super::{session_text as stx, work_text as wt};
use crate::app::{
    control::{ControlId, Direction, FieldId},
    work::{TodoItemVm, TodoState, WorkVm},
};
use crate::text::{Lang, t, tf};
use crate::ui::{
    ButtonKind, IconName,
    button::Button,
    field::LineInput,
    icon_button::IconButton,
    list::{RowButton, Tab},
};
use dioxus::prelude::*;
use std::rc::Rc;

fn state_text(state: TodoState) -> crate::text::Msg {
    match state {
        TodoState::Pending => wt::TODO_PENDING,
        TodoState::InProgress => wt::TODO_IN_PROGRESS,
        TodoState::Done => wt::TODO_DONE,
    }
}
fn state_name(state: TodoState) -> &'static str {
    match state {
        TodoState::Pending => "pending",
        TodoState::InProgress => "in_progress",
        TodoState::Done => "done",
    }
}
/// The accessible name of an item's state button.
fn item_title(lang: Lang, item: &TodoItemVm) -> String {
    tf(
        lang,
        wt::TODO_STATE,
        &[("state", t(lang, state_text(item.state)))],
    )
}
fn mark(state: TodoState) -> &'static str {
    match state {
        TodoState::Pending => "\u{25CB}",
        TodoState::InProgress => "\u{25D0}",
        TodoState::Done => "\u{25CF}",
    }
}

#[component]
pub(crate) fn Todo(vm: ReadSignal<Rc<WorkVm>>) -> Element {
    let vm = vm.read().clone();
    let v = &vm.todo;
    let lang = v.lang;
    rsx! {div{class:"todo",
        if !v.loaded{p{class:"hint",{t(lang,stx::HISTORY_READING)}}}
        else{
            if v.tabs.is_empty(){p{class:"hint",{t(lang,wt::TODO_EMPTY)}}}
            else{
                div{class:"todo-tabs",role:"tablist","aria-label":t(lang,wt::TODO_LISTS),
                    for tab in v.tabs.iter(){
                        Tab{key:"{tab.id}",label:if tab.held{format!("{} · {}",tab.title,t(lang,wt::TODO_HELD))}else{tab.title.clone()},control:ControlId::TodoTab(tab.id.clone()),selected:tab.selected}
                    }
                }
            }
            if let Some(list)=v.list.clone(){
                div{class:"todo-list-actions",
                    IconButton{icon:if v.held{IconName::Restore}else{IconName::Archive},label:t(lang,if v.held{wt::TODO_UNHOLD}else{wt::TODO_HOLD}).to_owned(),control:ControlId::TodoHold{list:list.clone(),held:!v.held},disabled:!v.can_edit}
                    IconButton{icon:IconName::Trash,label:t(lang,wt::TODO_DELETE_LIST).to_owned(),control:ControlId::TodoDeleteList(list),disabled:!v.can_edit}
                }
                if v.items.is_empty(){p{class:"hint",{t(lang,wt::TODO_NO_ITEMS)}}}
                ul{class:"todo-items",role:"list",
                    for item in v.items.iter(){
                        li{key:"{item.id}",class:"todo-item","data-editing":item.editing.then_some("true"),
                            RowButton{control:item.next.clone(),class:"todo-state",state:state_name(item.state).to_owned(),title:item_title(lang,item),disabled:!v.can_edit,
                                span{"aria-hidden":"true",{mark(item.state)}}}
                            span{class:"todo-text selectable","data-state":state_name(item.state),"{item.text}"}
                            IconButton{icon:IconName::Pencil,label:t(lang,wt::TODO_EDIT).to_owned(),control:item.edit.clone(),disabled:!v.can_edit}
                            IconButton{icon:IconName::Trash,label:t(lang,wt::TODO_REMOVE).to_owned(),control:item.remove.clone(),disabled:!v.can_edit}
                        }
                    }
                }
            }
            div{class:"row-actions",
                Button{kind:ButtonKind::Quiet,label:t(lang,wt::TODO_PREVIOUS).to_owned(),control:ControlId::TodoPage(Direction::Prev),disabled:v.from==0}
                Button{kind:ButtonKind::Quiet,label:t(lang,wt::TODO_NEXT).to_owned(),control:ControlId::TodoPage(Direction::Next),disabled:!v.more}
            }
            div{class:"todo-input",
                LineInput{field:FieldId::TodoInput,control:ControlId::TodoInput,label:t(lang,wt::TODO_INPUT).to_owned()}
                div{class:"row-actions",
                    Button{kind:ButtonKind::Primary,label:t(lang,if v.editing{wt::TODO_SAVE}else{wt::TODO_ADD}).to_owned(),control:ControlId::TodoAdd,disabled:!v.can_edit||v.input_len==0||(v.list.is_none()&&!v.editing)}
                    if v.editing{Button{kind:ButtonKind::Quiet,label:t(lang,wt::TODO_CANCEL).to_owned(),control:ControlId::TodoCancel}}
                    else{Button{kind:ButtonKind::Secondary,label:t(lang,wt::TODO_NEW_LIST).to_owned(),control:ControlId::TodoNewList,disabled:!v.can_edit||v.input_len==0}}
                }
            }
            if !v.can_edit{p{class:"hint",{t(lang,wt::TODO_BUSY)}}}
        }
    }}
}
