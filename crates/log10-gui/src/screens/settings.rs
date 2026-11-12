//! gui.settings: the dialog body. Left, a short navigation column (base settings by genre,
//! extension-wide settings, one entry per enabled extension); right, the chosen page.
//! Every change is an id- or index-only request that the CLI Host turns into the shared Core
//! config request and its approval: the WebView never supplies values or authority.
use super::{settings_pages::PageBody, settings_text as st};
use crate::app::{
    control::ControlId,
    vm::{NavGroupVm, SettingsVm},
};
use crate::text::{Lang, t};
use crate::ui::list::RowButton;
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn SettingsDialog(vm: ReadSignal<Rc<SettingsVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    rsx! {div{class:"settings",
        nav{class:"settings-nav","aria-label":t(lang,st::SETTINGS_TITLE),
            for group in vm.base.iter().chain(vm.groups.iter()){NavGroup{key:"{group.group.id()}",group:group.clone(),lang}}
            if vm.ext_more{RowButton{control:ControlId::SettingsExtMore,class:"nav-item",{t(lang,st::SETTINGS_EXT_MORE)}}}
        }
        section{class:"settings-page",PageBody{vm:(*vm).clone()}}
    }}
}

/// A heading and its entries. A genre with one entry is just that entry; an empty extension group says so.
#[component]
fn NavGroup(group: NavGroupVm, lang: Lang) -> Element {
    if group.items.is_empty() && group.note.is_none() {
        return rsx! {};
    }
    rsx! {section{class:"nav-group","data-group":group.group.id(),

        // Only the extension list is named, so its empty note is never a loose line.
        if group.group==super::settings_catalog::Group::Extensions{h3{class:"nav-heading",{t(lang,group.group.title())}}}
        ul{class:"nav-items",
            if let Some(note)=group.note{li{class:"hint",{t(lang,note)}}}
            for item in group.items.iter(){
                li{key:"{item.label}",RowButton{control:ControlId::SettingsNav{page:item.page,ext:item.ext.clone()},class:"nav-item",current:Some(item.current),"{item.label}"}}
            }
        }
    }}
}
