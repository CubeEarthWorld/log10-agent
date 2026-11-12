//! The command palette dialog: a command line with suggestions, and the result text. Every CLI
//! command runs (`app::work::classify`); human commands are confirmed on the approval card.
use super::{base_text as bt, palette_text as pt};
use crate::app::{
    control::{ControlId, FieldId},
    work::{PaletteOut, WorkVm, entries},
};
use crate::text::t;
use crate::ui::{ButtonKind, button::Button, field::LineInput, list::RowButton};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub(crate) fn PaletteDialog(vm: ReadSignal<Rc<WorkVm>>) -> Element {
    let vm = vm.read().clone();
    let p = &vm.palette;
    let lang = p.lang;
    rsx! {div{class:"palette",
        div{class:"path-row",
            LineInput{field:FieldId::Palette,control:ControlId::PaletteInput,label:t(lang,pt::LABEL).to_owned()}
            Button{kind:ButtonKind::Primary,label:t(lang,pt::RUN).to_owned(),control:ControlId::PaletteRun,disabled:!p.can_run,busy:p.busy}
        }
        div{class:"palette-list",role:"list","aria-label":t(lang,pt::CANDIDATES),
            for index in p.candidates.iter().copied(){
                {let entry=&entries()[index];
                rsx!{div{key:"{entry.name}",role:"listitem",
                    RowButton{control:ControlId::PaletteCandidate(index),class:"menu-item palette-item",
                        span{class:"cmd",{entry.usage}}span{class:"meta",{t(lang,entry.about)}}}}}}
            }
        }
        if let Some(out)=&p.out{
            div{class:"palette-out",role:"status","aria-label":t(lang,pt::OUTPUT),
                match out{
                    PaletteOut::Text(text)=>rsx!{super::result::CommandResult{lang,text:text.clone()}},
                    PaletteOut::Refused(msg)=>rsx!{p{class:"hint",{t(lang,*msg)}}},
                }
            }
        }
        RowButton{control:ControlId::PaletteBrowser,class:"menu-item",{t(lang,pt::BROWSER)}}
        div{class:"modal-footer",Button{kind:ButtonKind::Quiet,label:t(lang,bt::CLOSE).to_owned(),control:ControlId::PaletteClose}}
    }}
}
