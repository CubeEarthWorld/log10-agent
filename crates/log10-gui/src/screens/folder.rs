//! Open-folder dialog body: a path field, recent folders and the native folder dialog ("Browse").
//! The path text is a Rust-owned field echoed to the page; nothing here chooses a project.
use super::dialogs_text as dt;
use crate::app::{
    control::{ControlId, FieldId},
    vm::FolderVm,
};
use crate::text::t;
use crate::ui::{
    ButtonKind, IconName, button::Button, field::LineInput, icon::Icon, list::RowButton,
};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn FolderDialog(vm: ReadSignal<Rc<FolderVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    rsx! {
        div{class:"path-row",
            LineInput{field:FieldId::FolderPath,control:ControlId::FolderPathInput,label:t(lang,dt::FOLDER_PLACEHOLDER).to_owned(),placeholder:t(lang,dt::FOLDER_PLACEHOLDER).to_owned(),class:"path-input".to_owned(),mono:true}
            if vm.browse{Button{kind:ButtonKind::Secondary,label:t(lang,dt::FOLDER_BROWSE).to_owned(),control:ControlId::FolderBrowse,icon:Some(IconName::Folder),busy:vm.busy_browse}}
        }
        h3{class:"group-title",{t(lang,dt::FOLDER_RECENT)}}
        ul{class:"rows",
            if vm.recent.is_empty(){li{class:"hint",{t(lang,dt::FOLDER_NONE)}}}
            for (index,recent) in vm.recent.iter().enumerate(){
                li{key:"{recent.path}",RowButton{control:ControlId::FolderRecent(index),class:"choice",title:recent.path.clone(),
                    Icon{name:IconName::Folder}span{class:"choice-title path","{recent.name}"}span{class:"choice-meta path","{recent.path}"}}}
            }
        }
        if vm.has_workspace{p{class:"hint",{t(lang,dt::FOLDER_RESTART)}}}
        div{class:"modal-footer",
            Button{kind:ButtonKind::Secondary,label:t(lang,dt::MODAL_CANCEL).to_owned(),control:ControlId::FolderCancel}
            Button{kind:ButtonKind::Primary,label:t(lang,dt::FOLDER_OPEN).to_owned(),control:ControlId::FolderOpen,disabled:!vm.can_open,busy:vm.busy_open}
        }
    }
}
