//! The one composer: the session's and the commander's message box. A status line sits above it
//! while a run works; the draft text never enters the VDOM (the textarea is declared by `data-field`).
use super::session_text as stx;
use crate::app::{
    control::{ControlId, FieldId},
    vm::StatusVm,
};
use crate::text::Lang;
use crate::ui::{IconName, field::TextArea, icon::Icon, icon_button::IconButton, list::RowButton};
use dioxus::prelude::*;

/// What the run is doing now: a breathing dot, the phase word (announced politely) and the elapsed
/// time (not announced). Motion is CSS only and static under reduced motion.
#[component]
pub(crate) fn StatusLine(lang: Lang, status: StatusVm) -> Element {
    let (text, phase) = stx::phase(lang, status.phase);
    rsx! {div{class:"status-line","data-phase":phase,role:"status","aria-live":"polite",title:status.tool.clone(),
        span{class:"status-dot","aria-hidden":"true"}
        span{class:"status-text","{text}"}
        if let Some(secs)=status.secs{span{class:"status-time","aria-hidden":"true",{stx::elapsed(secs)}}}
    }}
}

/// `input` is the draft field and its control (`None`: nothing to type into, `above` carries the
/// replacement). `send` / `stop` are (control, label); a stop replaces the send button.
#[component]
pub(crate) fn Composer(
    lang: Lang,
    input: Option<(FieldId, ControlId)>,
    label: String,
    placeholder: String,
    rows: u32,
    disabled: bool,
    send: Option<(ControlId, String)>,
    send_disabled: bool,
    stop: Option<(ControlId, String)>,
    status: Option<StatusVm>,
    above: Element,
    meta: Element,
    footer: Element,
) -> Element {
    rsx! {
        if let Some(status)=status{StatusLine{lang,status}}
        div{class:"composer",
            {above}
            if let Some((field,control))=input{
                TextArea{key:"{control.key()}",field,control,label,placeholder,rows,disabled}
            }
            div{class:"composer-bottom",
                {meta}
                span{class:"spacer"}
                if let Some((control,label))=stop{RowButton{control,class:"stop-button",title:label.clone(),Icon{name:IconName::Stop}{label}}}
                else if let Some((control,label))=send{IconButton{icon:IconName::Send,label,control,primary:true,disabled:send_disabled}}
            }
        }
        {footer}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::vm::Phase;
    use crate::ui::icon::testing::render;
    fn app() -> Element {
        let status = Some(StatusVm {
            phase: Phase::Reading,
            secs: Some(65),
            tool: None,
        });
        let (label, send) = ("m".to_owned(), "送信".to_owned());
        rsx! {Composer{lang:Lang::Ja,input:Some((FieldId::CommandChat,ControlId::CommandChatInput)),label,placeholder:String::new(),rows:2,disabled:false,
        send:Some((ControlId::CommandChatSend,send)),send_disabled:false,stop:None,status,above:rsx!{},meta:rsx!{},footer:rsx!{}}}
    }
    #[test]
    fn the_status_line_names_the_phase_and_hides_the_seconds_from_readers() {
        let html = render(app);
        assert!(
            html.contains("data-phase=\"reading\"")
                && html.contains("role=\"status\"")
                && html.contains("読み取り中…")
                && html.contains("status-dot")
                && html.contains("aria-hidden=\"true\">1m 05s"),
            "{html}"
        );
        assert_eq!(html.matches("class=\"composer\"").count(), 1, "{html}");
        assert!(html.find("status-line").unwrap() < html.find("class=\"composer\"").unwrap());
    }
}
