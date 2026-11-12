//! `Badge`: a short text label; the tone only adds colour, the text always says it.
use super::Tone;
use dioxus::prelude::*;

#[component]
pub(crate) fn Badge(text: String, #[props(default=Tone::Neutral)] tone: Tone) -> Element {
    let tone = match tone {
        Tone::Neutral => "neutral",
        Tone::Accent => "accent",
        Tone::Warn => "warn",
        Tone::Ok => "ok",
        Tone::Done => "done",
    };
    rsx! {span{class:"badge","data-slot":"badge","data-variant":tone,"data-tone":tone,"{text}"}}
}
