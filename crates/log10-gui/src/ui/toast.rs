//! Toast stack: polite live region; info expires, warnings and errors stay until dismissed.
use super::{IconName, button::use_click, icon::Icon};
use crate::app::{control::ControlId, state::Severity, vm::ToastsVm};
use crate::screens::base_text as bt;
use crate::text::t;
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
fn ToastItem(
    id: u32,
    severity: Severity,
    text: String,
    detail: Option<String>,
    dismiss: String,
) -> Element {
    let click = use_click(&ControlId::ToastDismiss(id));
    let kind = match severity {
        Severity::Info => "info",
        Severity::Warn => "warn",
        Severity::Error => "error",
    };
    rsx! {div{class:"toast","data-severity":kind,role:if severity==Severity::Info{"status"}else{"alert"},
    div{class:"toast-text",span{class:"toast-title selectable","{text}"}if let Some(detail)=&detail{span{class:"toast-detail selectable","{detail}"}}}
    button{class:"icon-btn","type":"button","data-kind":"quiet","aria-label":"{dismiss}",title:"{dismiss}",onclick:click,Icon{name:IconName::Close}}}}
}
#[component]
pub(crate) fn Toasts(vm: ReadSignal<Rc<ToastsVm>>) -> Element {
    let vm = vm.read().clone();
    rsx! {div{class:"toasts","aria-live":"polite",
        for item in vm.items.iter(){ToastItem{key:"{item.id}",id:item.id,severity:item.severity,text:item.text.clone(),detail:item.detail.clone(),dismiss:t(vm.lang,bt::DISMISS).to_owned()}}
    }}
}
