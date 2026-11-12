//! gui.layer: the work layer of sandbox mode (in development): the diff waiting to land and the
//! landings still waiting for an answer. Requesting a landing is the same Host operation as
//! `/land`; the confirmation is entered only in the native Approver window.
use super::{session_text as stx, work_text as wt};
use crate::app::{control::ControlId, work::WorkVm};
use crate::text::t;
use crate::ui::{ButtonKind, button::Button};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn Layer(vm: ReadSignal<Rc<WorkVm>>) -> Element {
    let vm = vm.read().clone();
    let v = &vm.layer;
    let lang = v.lang;
    rsx! {div{class:"layer",
        if !v.loaded{p{class:"hint",{t(lang,stx::HISTORY_READING)}}}
        else if !v.sandbox{p{class:"hint",{t(lang,wt::LAYER_HOST)}}}
        else{
            h3{class:"group-title",{t(lang,wt::LAYER_DIFF)}}
            match &v.diff{
                Some(diff) if !diff.is_empty()=>rsx!{pre{class:"layer-diff selectable","{diff}"}},
                _=>rsx!{p{class:"hint",{t(lang,wt::LAYER_NO_DIFF)}}},
            }
            h3{class:"group-title",{t(lang,wt::LAYER_PENDING)}}
            if v.pending.is_empty(){p{class:"hint",{t(lang,wt::LAYER_NO_PENDING)}}}
            ul{class:"layer-pending",role:"list",for land in v.pending.iter(){li{key:"{land.id}",class:"selectable",{crate::text::name(lang,&land.id)}}}}
            div{class:"row-actions",
                Button{kind:ButtonKind::Primary,label:t(lang,wt::LAYER_LAND).to_owned(),control:ControlId::LayerLand,disabled:!v.can_land}
                Button{kind:ButtonKind::Quiet,label:t(lang,wt::LAYER_REFRESH).to_owned(),control:ControlId::LayerRefresh}
            }
            p{class:"hint",{t(lang,wt::LAYER_LAND_NOTE)}}
        }
    }}
}
