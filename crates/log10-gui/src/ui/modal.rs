//! `Modal` frame (design §8, R2 M6): scrim + dialog below the top bar, so the fact strip is never
//! covered. `top` marks the overlay the page may focus (`data-overlay-top`); the reducer, not this
//! attribute, is the authority that ignores everything else. The scrim is a button so a click on
//! it is an ordinary control.
use super::{IconName, button::use_click, icon::Icon};
use crate::app::control::ControlId;
use dioxus::prelude::*;

#[component]
pub(crate) fn Modal(
    title: String,
    kind: &'static str,
    close: ControlId,
    close_label: String,
    top: bool,
    #[props(default)] suspended: bool,
    children: Element,
) -> Element {
    let (backdrop, button) = (use_click(&close), use_click(&close));
    rsx! {div{class:"modal-root","data-slot":"dialog-overlay","data-suspended":suspended.then_some("true"),"inert":(!top).then_some("true"),"data-overlay-top":top.then_some("true"),
        button{class:"backdrop","type":"button",tabindex:"-1","aria-label":"{close_label}",onclick:backdrop}
        div{class:"modal","data-slot":"dialog-content",role:"dialog","aria-modal":"true","aria-label":"{title}","data-kind":kind,
            header{class:"modal-header",h2{"{title}"}
                button{class:"icon-btn","type":"button","data-kind":"quiet","data-focus":close.key(),"aria-label":"{close_label}",title:"{close_label}",onclick:button,Icon{name:IconName::Close}}}
            div{class:"modal-body",{children}}
        }
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon::testing::render;
    fn app() -> Element {
        rsx! {Modal{title:"t".to_owned(),kind:"settings",close:ControlId::SettingsClose,close_label:"x".to_owned(),top:false,suspended:true,"body"}}
    }
    /// `display:none` restarts the CSS mount animation when the modal is shown again; suspension
    /// must hide it by `visibility` only, so `pop-in` plays when a modal genuinely opens.
    #[test]
    fn a_suspended_modal_is_not_display_hidden() {
        let html = render(app);
        assert!(
            html.contains("data-suspended") && !html.contains(" hidden"),
            "{html}"
        );
    }
}
