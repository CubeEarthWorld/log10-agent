//! `Button` (design §8) and the two event hooks every control of this directory uses: a control
//! never mutates state, it only names itself (`ControlId`) to the action queue; the reducer
//! decides what the click or change means (R2 M6: it also drops controls outside the top overlay).
use super::{ButtonKind, IconName, icon::Icon};
use crate::app::{
    action::{Action, Ui},
    control::{ControlId, FocusTarget, Region},
    dispatch::Queue,
};
use dioxus::prelude::*;

impl ButtonKind {
    fn name(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Quiet => "quiet",
        }
    }
    fn variant(self) -> &'static str {
        match self {
            Self::Primary => "default",
            Self::Secondary => "secondary",
            Self::Quiet => "ghost",
        }
    }
}

/// `onclick` handler that reports `Ui::Click(control)`. Needs a `Queue` root context (U6.5 provides it).
pub(crate) fn use_click(control: &ControlId) -> impl FnMut(Event<MouseData>) + 'static {
    let queue = use_context::<Queue>();
    let control = control.clone();
    move |_| {
        let _ = queue.dispatch(Action::Ui(Ui::Click(control.clone())));
    }
}
/// `onfocusin` handler: the model follows real user focus (keyboard scopes depend on it).
pub(crate) fn use_focus(control: &ControlId) -> impl FnMut(Event<FocusData>) + 'static {
    let queue = use_context::<Queue>();
    let control = control.clone();
    move |_| {
        let _ = queue.dispatch(Action::Ui(Ui::Focus(FocusTarget {
            region: Region::TopBar,
            key: control.clone(),
        })));
    }
}
/// A text button. `busy` shows a spinner, keeps the width and disables the click; boolean
/// attributes are absent (never `"false"`) when off.
#[component]
pub(crate) fn Button(
    kind: ButtonKind,
    label: String,
    control: ControlId,
    #[props(default)] icon: Option<IconName>,
    #[props(default)] disabled: bool,
    #[props(default)] busy: bool,
) -> Element {
    let click = use_click(&control);
    let focus = use_focus(&control);
    rsx! {button{class:"btn","type":"button","data-slot":"button","data-variant":kind.variant(),"data-kind":kind.name(),"data-focus":control.key(),"data-input-dependency":control.input_dependency(),"aria-busy":busy.then_some("true"),disabled:(disabled||busy).then_some(true),onclick:click,onfocusin:focus,
        if let Some(name)=icon{Icon{name}}
        span{class:"btn-label","{label}"}
        if busy{span{class:"spinner","aria-hidden":"true"}}
    }}
}

#[cfg(test)]
mod tests {
    use super::super::icon::testing::render;
    use super::*;
    use crate::app::control::SessionKey;
    fn app() -> Element {
        rsx! {
            Button{kind:ButtonKind::Primary,label:"Open".to_owned(),control:ControlId::FolderOpen,icon:Some(IconName::Folder)}
            Button{kind:ButtonKind::Quiet,label:"Browse".to_owned(),control:ControlId::FolderBrowse,disabled:true}
            Button{kind:ButtonKind::Secondary,label:"Start".to_owned(),control:ControlId::Send(SessionKey::new("a").unwrap()),busy:true}
        }
    }
    #[test]
    fn button_states_are_attributes_that_are_absent_when_off() {
        let html = render(app);
        assert!(
            html.contains("data-input-dependency=\"folder-path\"")
                && html.contains("data-input-dependency=\"draft:a\""),
            "{html}"
        );
        assert!(
            html.contains("data-kind=\"primary\"")
                && html.contains("data-kind=\"quiet\"")
                && html.contains("data-kind=\"secondary\""),
            "{html}"
        );
        assert!(
            html.contains("data-variant=\"default\"")
                && html.contains("data-variant=\"ghost\"")
                && html.contains("data-variant=\"secondary\""),
            "{html}"
        );
        assert!(
            html.contains("data-focus=\"FolderOpen\"")
                && html.contains("<span class=\"btn-label\">Open</span>"),
            "{html}"
        );
        assert_eq!(
            html.matches("disabled=").count() + html.matches("disabled ").count(),
            2,
            "{html}"
        );
        assert!(
            html.contains("aria-busy=\"true\"")
                && html.matches("aria-busy").count() == 1
                && html.contains("class=\"spinner\""),
            "{html}"
        );
        assert!(
            !html.contains("=false") && !html.contains("\"false\""),
            "{html}"
        );
    }
}
