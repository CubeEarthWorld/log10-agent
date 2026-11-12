//! The model list attached above the session composer: the enabled models only, grouped by provider (the provider first, then
//! its models). It lists what the Host reports as enabled (the approved registrations), nothing
//! observed or typed here. The arrow keys walk the rows (`web/keys.mjs`); choosing one asks the Host
//! to select that registration, and the Core config approval (the inline card) decides.
use super::{
    settings_pages::{Empty, Paging},
    settings_text as st,
};
use crate::app::{
    control::{ControlId, Direction},
    vm::PickerVm,
};
use crate::text::t;
use crate::ui::{Tone, badge::Badge, list::RowButton};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn PickerDialog(vm: ReadSignal<Rc<PickerVm>>) -> Element {
    let vm = vm.read().clone();
    let lang = vm.lang;
    let locked = vm.busy || vm.running;
    rsx! {div{class:"picker",
        if vm.loading{div{class:"skeletons","aria-busy":"true",div{class:"skeleton"}div{class:"skeleton"}}}
        else if vm.groups.is_empty(){
            Empty{text:t(lang,st::PICKER_EMPTY).to_owned(),label:t(lang,st::PICKER_ADD).to_owned(),control:ControlId::PickerAdd,disabled:vm.busy}
        }else{
            if vm.running{p{class:"hint",role:"status",{t(lang,st::PICKER_RUNNING)}}}
            div{class:"picker-list",role:"group","aria-label":t(lang,st::PICKER_LABEL),"data-listnav":"true",
                for group in vm.groups.iter(){
                    section{key:"{group.provider}",class:"picker-group",
                        h3{class:"group-title selectable",{crate::text::name(lang,&group.provider)}}
                        ul{class:"rows",
                            for row in group.rows.iter(){
                                li{key:"{row.id}",RowButton{control:ControlId::PickerRow(row.id.clone()),class:"choice",current:Some(row.selected),disabled:locked,
                                    span{class:"choice-title selectable",{crate::text::model(&row.model)}}
                                    if row.selected{Badge{text:t(lang,st::SETTINGS_SELECTED).to_owned(),tone:Tone::Accent}}}}
                            }
                        }
                    }
                }
            }
            Paging{lang,pager:vm.pager,busy:false,previous:ControlId::PickerPage(Direction::Prev),next:ControlId::PickerPage(Direction::Next)}
        }
        div{class:"picker-footer",RowButton{control:ControlId::PickerClose,class:"pill",{t(lang,super::dialogs_text::MODAL_CLOSE)}}
            RowButton{control:ControlId::PickerManage,class:"pill",{t(lang,st::PICKER_MANAGE)}}}
    }}
}
