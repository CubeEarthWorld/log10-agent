//! `IconButton` (design §8): 34 px round button; the label is both `aria-label` and `title`.
use super::{
    IconName,
    button::{use_click, use_focus},
    icon::Icon,
};
use crate::app::control::ControlId;
use dioxus::prelude::*;

/// `primary` is the filled round Send/Stop; `pressed` (toggle buttons) renders `aria-pressed`,
/// absent when `None`.
#[component]
pub(crate) fn IconButton(
    icon: IconName,
    label: String,
    control: ControlId,
    #[props(default)] primary: bool,
    #[props(default)] disabled: bool,
    #[props(default)] pressed: Option<bool>,
) -> Element {
    let click = use_click(&control);
    let focus = use_focus(&control);
    rsx! {button{class:"icon-btn","type":"button","data-slot":"button","data-size":"icon","data-kind":if primary{"primary"}else{"quiet"},"data-variant":if primary{"default"}else{"ghost"},"data-focus":control.key(),"data-input-dependency":control.input_dependency(),"aria-label":"{label}",title:"{label}",
        "aria-pressed":pressed.map(|on|if on{"true"}else{"false"}),disabled:disabled.then_some(true),onclick:click,onfocusin:focus,
        Icon{name:icon}
    }}
}

#[cfg(test)]
mod tests {
    use super::super::icon::testing::render;
    use super::*;
    fn app() -> Element {
        rsx! {
            IconButton{icon:IconName::Send,label:"Send".to_owned(),control:ControlId::SettingsClose,primary:true}
            IconButton{icon:IconName::Fit,label:"Fit".to_owned(),control:ControlId::CommandCard("test".into()),pressed:Some(false),disabled:true}
        }
    }
    #[test]
    fn icon_button_has_a_name_and_optional_state() {
        let html = render(app);
        assert_eq!(html.matches("aria-label=\"Send\"").count(), 1, "{html}");
        assert!(
            html.contains("title=\"Fit\"")
                && html.contains("data-kind=\"primary\"")
                && html.contains("data-kind=\"quiet\""),
            "{html}"
        );
        assert_eq!(html.matches("aria-pressed").count(), 1, "{html}");
        assert!(
            html.contains("aria-pressed=\"false\"") && html.matches("disabled=").count() == 1,
            "{html}"
        );
    }
}
