//! Small selectable controls shared by the screens: chip, switch, list row and tab. Each names
//! itself (`ControlId`) to the action queue; state is `aria-*`, never colour alone. All four are
//! thin wrappers over one private button body, so the wiring exists once.
use super::button::{use_click, use_focus};
use crate::app::control::ControlId;
use dioxus::prelude::*;

fn aria(on: Option<bool>) -> Option<&'static str> {
    on.map(|on| if on { "true" } else { "false" })
}

/// The one button body: control wiring plus every optional state attribute.
#[component]
fn ControlButton(
    class: String,
    control: ControlId,
    #[props(default)] slot: Option<&'static str>,
    #[props(default)] role: Option<&'static str>,
    #[props(default)] label: Option<String>,
    #[props(default)] pressed: Option<bool>,
    #[props(default)] checked: Option<bool>,
    #[props(default)] selected: Option<bool>,
    #[props(default)] expanded: Option<bool>,
    #[props(default)] current: Option<bool>,
    #[props(default)] disabled: bool,
    #[props(default)] title: String,
    #[props(default)] shortcut: Option<&'static str>,
    #[props(default)] state: String,
    #[props(default)] drag: Option<String>,
    children: Element,
) -> Element {
    let (click, focus) = (use_click(&control), use_focus(&control));
    rsx! {button{class:"{class}","type":"button",role:role,"data-slot":slot,"data-focus":control.key(),"data-input-dependency":control.input_dependency(),"data-drag":drag,
    "aria-label":label,"aria-keyshortcuts":shortcut,"aria-pressed":aria(pressed),"aria-checked":aria(checked),"aria-selected":aria(selected),"aria-expanded":aria(expanded),"aria-current":aria(current),
    title:(!title.is_empty()).then_some(title),"data-state":(!state.is_empty()).then_some(state),disabled:disabled.then_some(true),onclick:click,onfocusin:focus,{children}}}
}

/// A pill that is pressed or not (provider filter, theme choice, builder).
#[component]
pub(crate) fn Chip(
    label: String,
    control: ControlId,
    pressed: bool,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {ControlButton{class:"chip-choice",control,slot:Some("toggle"),pressed:Some(pressed),disabled,"{label}"}}
}
/// An on/off switch with an accessible name.
#[component]
pub(crate) fn Switch(
    label: String,
    control: ControlId,
    on: bool,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {ControlButton{class:"switch",control,slot:Some("switch"),role:Some("switch"),label:Some(label),checked:Some(on),disabled}}
}
/// A tab in a tablist. `drag` makes it a drag handle (session tabs reorder); `class` adds to `tab`.
#[component]
pub(crate) fn Tab(
    label: String,
    control: ControlId,
    selected: bool,
    #[props(default)] drag: Option<String>,
    #[props(default)] class: String,
    #[props(default)] title: String,
) -> Element {
    rsx! {ControlButton{class:format!("tab {class}").trim().to_owned(),control,role:Some("tab"),selected:Some(selected),drag,title,"{label}"}}
}
/// A full-width row button (navigation, project, session); `current` marks the shown one.
#[component]
pub(crate) fn RowButton(
    control: ControlId,
    class: String,
    #[props(default)] current: Option<bool>,
    #[props(default)] pressed: Option<bool>,
    #[props(default)] expanded: Option<bool>,
    #[props(default)] disabled: bool,
    #[props(default)] title: String,
    #[props(default)] shortcut: Option<&'static str>,
    #[props(default)] state: String,
    #[props(default)] role: Option<&'static str>,
    children: Element,
) -> Element {
    rsx! {ControlButton{class,control,role,pressed,expanded,current,disabled,title,shortcut,state,{children}}}
}
