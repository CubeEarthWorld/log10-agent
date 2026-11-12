//! gui.project: the one non-closable pane. The project name opens the folder dialog; the sessions
//! come from the Host's history list (selecting one resumes it through the Host; each row can be
//! renamed in place, archived and, through the native Approver, deleted); settings opens from
//! the bottom.
use super::{command::SessionRow, command_layout::State, project_text as pt};
use crate::app::{
    control::{ControlId, FieldId},
    vm::{ProjectSessionVm, ProjectVm},
};
use crate::text::{Lang, t};
use crate::ui::{IconName, field::LineInput, icon::Icon, icon_button::IconButton, list::RowButton};
use dioxus::prelude::*;
use std::rc::Rc;

const COMMAND_VIEW: crate::layout::ContribId = crate::layout::ContribId("gui.command");
fn row_state(running: bool, waiting: bool) -> State {
    State::of(
        if running { "running" } else { "idle" },
        usize::from(waiting),
        0,
    )
}

#[component]
pub(crate) fn Project(vm: ReadSignal<Rc<ProjectVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    // Without a project there is one sentence and one button; nothing else is offered yet.
    if vm.workspace.is_none() {
        return rsx! {div{class:"project",
            div{class:"empty",p{{t(lang,pt::PROJECT_NO_WORKSPACE)}}RowButton{control:ControlId::ProjectName,class:"pill primary",disabled:!vm.can_open,{t(lang,pt::PROJECT_OPEN_FOLDER)}}}
            RowButton{control:ControlId::OpenSettings,class:"row-button settings-entry",Icon{name:IconName::Settings}{t(lang,pt::PROJECT_SETTINGS)}}
        }};
    }
    rsx! {div{class:"project",
        div{class:"workspace",
            RowButton{control:ControlId::ProjectName,class:"row-button",title:vm.workspace.clone().unwrap_or_default(),disabled:!vm.can_open,
                Icon{name:IconName::Folder}
                span{class:"workspace-name",{vm.name.clone().unwrap_or_else(||t(lang,pt::PROJECT_OPEN_FOLDER).to_owned())}}}}
        if !vm.archived{RowButton{control:ControlId::NewSession,class:"row-button new-conversation",disabled:!vm.can_new,Icon{name:IconName::Plus}{t(lang,pt::PROJECT_NEW_SESSION)}}}
        div{class:"sessions",
            div{class:"session-list",role:"list","aria-label":t(lang,pt::PROJECT_SESSIONS),
            for session in vm.sessions.iter(){
                div{key:"{session.head}",class:"session-item",role:"listitem",
                    if session.renaming{
                        LineInput{field:FieldId::SessionName,control:ControlId::SessionNameInput,label:t(lang,pt::PROJECT_RENAME_LABEL).to_owned()}
                        div{class:"session-actions",
                            IconButton{icon:IconName::Check,label:t(lang,pt::PROJECT_RENAME_SAVE).to_owned(),control:ControlId::SessionNameSave,primary:true,disabled:vm.name_len==0||!session.can_change}
                            IconButton{icon:IconName::Close,label:t(lang,crate::screens::base_text::CANCEL).to_owned(),control:ControlId::SessionNameCancel}}
                    }else{
                        SessionRow{control:ControlId::SessionRow(session.head),label:session.label.clone(),meta:session.meta.clone(),state:row_state(session.running,session.waiting),current:session.selected,title:session.title.clone(),disabled:session.busy,
                            trailing:rsx!{div{class:"session-actions",SessionMenu{session:session.clone(),lang,archived:vm.archived}}}}
                    }
                }
            }
            }
            if vm.sessions.is_empty(){p{class:"hint",{t(lang,if vm.archived{pt::PROJECT_NO_ARCHIVED}else{pt::PROJECT_NO_SESSIONS})}}}
            if vm.more{RowButton{control:ControlId::ListOlder,class:"row-button",{t(lang,crate::screens::session_text::HISTORY_OLDER)}}}
            if vm.paged{RowButton{control:ControlId::ListNewest,class:"row-button",{t(lang,crate::screens::session_text::HISTORY_LATEST)}}}
            RowButton{control:ControlId::ListView(!vm.archived),class:"row-button quiet",{t(lang,if vm.archived{pt::PROJECT_VIEW_ACTIVE}else{pt::PROJECT_VIEW_ARCHIVED})}}
        }
        div{class:"project-footer",
            RowButton{control:ControlId::WindowSwitch(COMMAND_VIEW),class:"row-button quiet",Icon{name:IconName::Steer}{t(lang,super::command_text::ORCHESTRATOR)}}
            RowButton{control:ControlId::OpenSettings,class:"row-button settings-entry",Icon{name:IconName::Settings}{t(lang,pt::PROJECT_SETTINGS)}}
        }
    }}
}

#[component]
pub(crate) fn SessionMenu(session: ProjectSessionVm, lang: Lang, archived: bool) -> Element {
    rsx! {details{class:"session-menu",
        summary{title:t(lang,crate::text::SESSION_OPS),"aria-label":t(lang,crate::text::SESSION_OPS),"⋯"}
        div{class:"session-menu-items",
            if archived{
                RowButton{control:ControlId::SessionUnarchive(session.head),class:"menu-item",disabled:!session.can_change,{t(lang,pt::PROJECT_UNARCHIVE)}}
                RowButton{control:ControlId::SessionDelete(session.head),class:"menu-item",disabled:!session.can_delete,{t(lang,pt::PROJECT_DELETE)}}
            }else{
                RowButton{control:ControlId::SessionRename(session.head),class:"menu-item",disabled:!session.can_change,{t(lang,pt::PROJECT_RENAME)}}
                RowButton{control:ControlId::SessionArchive(session.head),class:"menu-item",disabled:!session.can_change,{t(lang,pt::PROJECT_ARCHIVE)}}
            }
        }
    }}
}
