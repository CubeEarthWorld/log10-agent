//! `Splitter` (design §8): a 1 px line with a 9 px hit area (CSS `::before`), keyboard-resizable (`tabindex=0`,
//! `aria-valuenow/min/max` in px). The page only reports pointer positions through `data-drag`.
use super::button::use_focus;
use crate::app::{
    control::{ControlId, DragHandle},
    vm::SplitVm,
};
use crate::layout::Axis;
use dioxus::prelude::*;

#[component]
pub(crate) fn Splitter(split: SplitVm) -> Element {
    let control = ControlId::Splitter(split.path.clone());
    let focus = use_focus(&control);
    let axis = if split.axis == Axis::X { "x" } else { "y" };
    let (r, handle) = (split.rect, DragHandle::Split(split.path.clone()).to_attr());
    rsx! {div{class:"splitter",role:"separator","data-axis":axis,"data-drag":handle,"data-focus":control.key(),tabindex:"0",title:"{split.label}","aria-label":"{split.label}",
    "aria-orientation":if split.axis==Axis::X{"vertical"}else{"horizontal"},"aria-valuenow":"{split.value.round()}","aria-valuemin":"{split.min.round()}","aria-valuemax":"{split.max.round()}",
    left:"{r.x}px",top:"{r.y}px",width:"{r.w}px",height:"{r.h}px",onfocusin:focus}}
}
