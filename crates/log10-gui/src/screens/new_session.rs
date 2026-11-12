//! New-session dialog body: a new root conversation in this project; the current one stays listed.
use super::dialogs_text as dt;
use crate::app::{control::ControlId, vm::NewSessionVm};
use crate::text::t;
use crate::ui::{ButtonKind, button::Button};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn NewSessionDialog(vm: ReadSignal<Rc<NewSessionVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    rsx! {
        p{class:"lead",{t(lang,dt::SESSION_NEW_BODY)}}
        if let Some(note)=vm.note{p{class:"hint",role:"status",{t(lang,note)}}}
        div{class:"modal-footer",
            Button{kind:ButtonKind::Secondary,label:t(lang,dt::MODAL_CANCEL).to_owned(),control:ControlId::NewSessionCancel}
            Button{kind:ButtonKind::Primary,label:t(lang,dt::SESSION_START).to_owned(),control:ControlId::NewSessionStart,disabled:!vm.can_start,busy:vm.busy}
        }
    }
}
