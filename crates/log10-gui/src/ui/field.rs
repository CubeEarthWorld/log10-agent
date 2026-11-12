//! `TextArea` (design §8): a text field declared to the bridge by `data-field`. The text lives in
//! the Rust store and travels in `values.fields`; the element has no value attribute, so typing
//! never re-renders the VDOM. Focus is reported so the keymap knows where the person is.
use super::{
    ButtonKind,
    button::{Button, use_focus},
};
use crate::app::control::{ControlId, FieldId};
use dioxus::prelude::*;

#[component]
pub(crate) fn TextArea(
    field: FieldId,
    control: ControlId,
    label: String,
    #[props(default)] placeholder: String,
    #[props(default = 1)] rows: u32,
    #[props(default)] class: String,
    #[props(default)] mono: bool,
    #[props(default)] disabled: bool,
) -> Element {
    let focus = use_focus(&control);
    rsx! {textarea{class:"field-input selectable {class}","data-slot":"textarea","data-field":field.to_attr(),"data-focus":control.key(),"aria-label":"{label}",placeholder:"{placeholder}",rows:rows as i64,spellcheck:"false",
    "data-mono":mono.then_some("true"),disabled:disabled.then_some(true),onfocusin:focus}}
}
/// A one-line text box (a name); same declaration rules.
#[component]
pub(crate) fn LineInput(
    field: FieldId,
    control: ControlId,
    label: String,
    #[props(default)] placeholder: String,
    #[props(default)] class: String,
    #[props(default)] mono: bool,
) -> Element {
    let focus = use_focus(&control);
    rsx! {input{class:"search-input selectable {class}","data-slot":"input","type":"text","data-field":field.to_attr(),"data-focus":control.key(),"aria-label":"{label}",placeholder:"{placeholder}","data-mono":mono.then_some("true"),autocomplete:"off",spellcheck:"false",onfocusin:focus}}
}
/// A one-line search box; same declaration rules. `listnav` marks it as the entry of a list the
/// arrow keys walk (`web/keys.mjs`): Down moves to the first row, Up from the first row returns here.
#[component]
pub(crate) fn SearchInput(
    field: FieldId,
    control: ControlId,
    label: String,
    #[props(default)] listnav: bool,
) -> Element {
    let focus = use_focus(&control);
    rsx! {input{class:"search-input selectable","data-slot":"input","type":"search","data-field":field.to_attr(),"data-focus":control.key(),"data-listnav-input":listnav.then_some("true"),"aria-label":"{label}",placeholder:"{label}",autocomplete:"off",spellcheck:"false",onfocusin:focus}}
}
/// A labelled one-line box of an inline form. The label stays visible (not only a placeholder);
/// the value is the Rust-held field text, reported like every declared field.
#[component]
pub(crate) fn FormInput(
    field: FieldId,
    control: ControlId,
    label: String,
    #[props(default)] mono: bool,
) -> Element {
    let focus = use_focus(&control);
    rsx! {label{class:"form-field",span{class:"form-label","{label}"}
    input{class:"form-input selectable","data-slot":"input","type":"text","data-field":field.to_attr(),"data-focus":control.key(),"aria-label":"{label}",autocomplete:"off",spellcheck:"false","data-mono":mono.then_some("true"),onfocusin:focus}}}
}
/// The API key box (D-G21): a password field whose value the page's script reads once, when the person
/// submits. It is no `data-field`: no keystroke, echo, draft, attribute or VDOM text carries it, and
/// the page empties it at the moment it sends. `form` is the one-time number Rust opened this form
/// with (the submit must name it); Show/Hide only flips the field's type in the page. The submit is
/// a plain button the page script handles, so it has no click action of its own.
#[component]
pub(crate) fn SecretInput(
    form: u64,
    label: String,
    show: String,
    hide: String,
    submit: String,
    #[props(default)] saving: bool,
    #[props(default)] disabled: bool,
    #[props(default)] cancel: Option<(ControlId, String)>,
) -> Element {
    let control = ControlId::KeyInput;
    let focus = use_focus(&control);
    rsx! {div{class:"key-form",role:"group","aria-label":"{label}",
    div{class:"form-field",span{class:"form-label","{label}"}
        span{class:"key-box",
            input{class:"form-input selectable","data-slot":"input","type":"password","data-secret":"{form}","data-focus":control.key(),"aria-label":"{label}",autocomplete:"off",spellcheck:"false",disabled:saving.then_some(true),onfocusin:focus}
            button{class:"pill key-toggle","type":"button","data-secret-toggle":"true","aria-pressed":"false",disabled:saving.then_some(true),
                span{class:"when-hidden","{show}"}span{class:"when-shown","{hide}"}}}}
    div{class:"actions",
        button{class:"btn","type":"button","data-kind":"primary","data-secret-submit":"true","aria-busy":saving.then_some("true"),disabled:(saving||disabled).then_some(true),span{class:"btn-label","{submit}"}}
        if let Some((control,text))=cancel{Button{kind:ButtonKind::Quiet,label:text,control,disabled:saving}}
    }}}
}
