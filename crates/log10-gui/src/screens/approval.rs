//! One approval surface. Only the existing Host nonce, delay, full-review and signing path can answer it.
use super::session_text as stx;
use crate::app::{control::ControlId, vm::CardVm};
use crate::link::inline::Remember;
use crate::text::t;
use crate::ui::{
    button::{use_click, use_focus},
    list::RowButton,
};
use dioxus::prelude::*;
const OPTIONS_KEY: &str = "O";
const ALLOW_KEY: &str = "A";
const DENY_KEY: &str = "D Escape";

#[component]
pub(crate) fn CardView(vm: CardVm) -> Element {
    let lang = vm.lang;
    let answer = vm.can_answer && !vm.need_review;
    let focus = use_focus(&ControlId::ApprovalAnchor);

    let saving = vm.options && vm.remember.is_some();
    let chosen = vm.patterns.iter().any(|(_, on)| *on);
    rsx! {aside{class:"approval-card",role:"alert","data-approval-nonce":"{vm.nonce}",
        p{class:"approval-sentence selectable","{vm.sentence}"}
        div{class:"approval-flags",for flag in &vm.flags{mark{class:"private-run","{flag}"}}}
        if let Some(destination)=&vm.destination{p{class:"approval-destination selectable",{t(lang,crate::text::DESTINATION)}": {destination}"}}
        for notice in &vm.notices{p{class:"hint",role:"note","{notice}"}}
        if vm.can_remember&&vm.options{div{class:"approval-options",
            if vm.options{
                div{class:"approval-scopes",role:"radiogroup","aria-label":t(lang,stx::OTHER_ALLOW),
                    for (scope,msg) in [(Remember::Session,stx::ALLOW_SESSION),(Remember::Project,stx::ALLOW_PROJECT),(Remember::Global,stx::ALLOW_GLOBAL)]{
                        ScopeChoice{control:ControlId::ApprovalRemember(scope),label:t(lang,msg).to_owned(),selected:vm.remember==Some(scope),disabled:!vm.can_answer}
                    }
                }
                if vm.remember.is_some(){div{class:"approval-patterns",role:"group","aria-label":t(lang,stx::PICK_PATTERNS),
                    for (index,(text,on)) in vm.patterns.iter().enumerate(){PatternChoice{control:ControlId::ApprovalPattern(index as u8),label:text.clone(),selected:*on}}
                }}
                if let Some(preview)=&vm.preview{p{class:"approval-preview selectable","{preview}"}}
                if let Some(hint)=&vm.hint{p{class:"hint","{hint}"}}
            }
        }}
        div{class:"approval-review",
        div{class:"approval-actions",tabindex:-1,"data-focus":ControlId::ApprovalAnchor.key(),onfocusin:focus,
            if vm.need_review{button{class:"approval-allow","type":"button","data-review-next":"true",span{{crate::compat::approver::presentation_review_action(lang)}}span{"data-review-progress":"true","(0/1)"}}}else{AnswerButton{control:ControlId::ApprovalOnce,label:t(lang,if saving{stx::SAVE_ALLOW}else if vm.group{stx::ALLOW_ALL_ONCE}else{stx::ALLOW_ONCE}).to_owned(),allow:true,disabled:!answer||saving&&!chosen,shortcut:ALLOW_KEY}}
            AnswerButton{control:ControlId::ApprovalDeny,label:t(lang,if vm.group{stx::DENY_ALL}else{stx::DENY}).to_owned(),allow:false,disabled:!vm.can_answer,shortcut:DENY_KEY}
            if !vm.need_review{span{class:"meta",{t(lang,crate::text::REVIEWED)}}}
            if vm.can_remember{RowButton{control:ControlId::ApprovalOptions,class:"quiet approval-more",expanded:Some(vm.options),title:OPTIONS_KEY.to_owned(),shortcut:Some(OPTIONS_KEY),{t(lang,stx::OTHER_ALLOW)}}}
        }
        details{class:"approval-evidence",summary{{t(lang,crate::text::DETAILS)}}div{id:"approval-full-text",ReviewBody{key:"{vm.nonce}",vm:vm.clone()}}}
        }

    }}
}
#[component]
fn AnswerButton(
    control: ControlId,
    label: String,
    allow: bool,
    disabled: bool,
    shortcut: &'static str,
) -> Element {
    let (click, focus) = (use_click(&control), use_focus(&control));
    rsx! {button{class:if allow{"approval-allow"}else{"approval-deny"},"type":"button",disabled:disabled.then_some(true),"data-focus":control.key(),title:shortcut,"aria-keyshortcuts":shortcut,"aria-disabled":if disabled{"true"}else{"false"},onclick:click,onfocusin:focus,"{label}"}}
}
#[component]
fn ScopeChoice(control: ControlId, label: String, selected: bool, disabled: bool) -> Element {
    let (click, focus) = (use_click(&control), use_focus(&control));
    rsx! {button{"type":"button",class:"scope-choice",role:"radio","aria-checked":selected,"data-focus":control.key(),disabled:disabled.then_some(true),onclick:click,onfocusin:focus,span{{if selected{"◉"}else{"○"}}}"{label}"}}
}
#[component]
fn PatternChoice(control: ControlId, label: String, selected: bool) -> Element {
    let (click, focus) = (use_click(&control), use_focus(&control));
    rsx! {button{"type":"button",class:"pattern-choice",role:"checkbox","aria-checked":selected,"data-focus":control.key(),onclick:click,onfocusin:focus,span{{if selected{"☑"}else{"☐"}}}code{"{label}"}}}
}
#[component]
pub(crate) fn ReviewBody(vm: CardVm) -> Element {
    let control = ControlId::ApprovalReviewed(vm.nonce.clone());
    let click = use_click(&control);
    rsx! {div{class:"review-document viewer-document",tabindex:0,

        for (index,(title,parts)) in vm.pages.iter().enumerate(){section{key:"{index}",
            if !title.is_empty(){h4{class:"meta selectable","{title}"}}
            pre{class:"approval-body selectable",for (at,seg) in parts.iter().enumerate(){if seg.private{mark{key:"{at}",class:"private-run","{seg.text}"}}else{span{key:"{at}","{seg.text}"}}}}
        }}
        if vm.need_review{button{class:"review-end","type":"button",tabindex:-1,"aria-hidden":"true","data-review-end":"{vm.nonce}","data-focus":control.key(),onclick:click}}
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::vm::Seg;
    use crate::text::Lang;
    use crate::ui::icon::testing::render;
    fn vm(details: bool, remember: Option<Remember>, armed: bool) -> CardVm {
        CardVm {
            nonce: "a".repeat(32),
            lang: Lang::En,
            destination: None,
            sentence: "Run this command? cargo test".into(),
            confirm: false,
            flags: vec!["Includes private data".into()],
            notices: vec!["Runs with your permissions".into()],
            origins: vec!["/w/.env".into()],
            matches: Some("Matches with private content: 1".into()),
            more: Some("1 more waiting".into()),
            armed,
            options: remember.is_some(),
            need_review: false,
            can_remember: true,
            can_answer: armed,
            group: false,
            remember,
            preview: remember.map(|_| {
                "In this project from now on, these run without asking: cargo test *".into()
            }),
            hint: remember.map(|_| "* matches anything that follows.".into()),
            patterns: vec![("cargo test *".into(), remember.is_some())],
            rows: if details {
                vec![("argv".into(), "[\"cargo\",\"test\"]".into())]
            } else {
                vec![]
            },
            pages: if details {
                vec![(
                    "".into(),
                    vec![
                        Seg {
                            text: "a ".into(),
                            private: false,
                        },
                        Seg {
                            text: "[PRIVATE 1..3]xy[/PRIVATE]".into(),
                            private: true,
                        },
                    ],
                )]
            } else {
                vec![]
            },
        }
    }
    fn closed() -> Element {
        rsx! {CardView{vm:vm(false,None,true)}}
    }
    fn opened() -> Element {
        rsx! {CardView{vm:vm(true,Some(Remember::Project),true)}}
    }
    fn early() -> Element {
        rsx! {CardView{vm:vm(false,None,false)}}
    }
    fn grouped() -> Element {
        let mut group = vm(true, None, true);
        group.group = true;
        group.can_remember = false;
        group.patterns.clear();
        group.sentence = "Allow these 3 actions?".into();
        rsx! {CardView{vm:group}}
    }
    #[test]
    fn the_card_keeps_required_facts_visible_and_scope_choices_folded() {
        let html = render(closed);
        assert!(
            html.contains("Run this command? cargo test")
                && html.contains("Includes private data")
                && !html.contains("Matches with private content: 1")
        );
        assert_eq!(
            html.matches("<button").count(),
            3,
            "allow, deny, other permissions"
        );
        assert!(
            !html.contains("role=\"radio\"")
                && !html.contains("1 more waiting")
                && !html.contains("Allow (A)")
        );
        assert!(
            html.contains("aria-keyshortcuts=\"A\"")
                && html.contains("approval-allow")
                && html.contains("approval-deny")
        );
    }
    #[test]
    fn full_review_retains_private_marks_and_the_save_preview() {
        let html = render(opened);
        assert!(html.contains("<mark class=\"private-run\">[PRIVATE 1..3]xy[/PRIVATE]</mark>"));
        assert_eq!(html.matches("role=\"radio\"").count(), 3);
        assert!(
            html.contains("Save and allow")
                && html.contains("role=\"checkbox\"")
                && html.contains("matches anything that follows")
        );
        assert!(render(early).matches("disabled=").count() >= 2);
    }
    #[test]
    fn unread_required_review_is_visible_and_cannot_allow() {
        fn unread() -> Element {
            let mut card = vm(true, None, true);
            card.need_review = true;
            card.destination = Some("example.test".into());
            card.rows = vec![
                ("host".into(), "example.test".into()),
                ("method".into(), "POST".into()),
                ("principal".into(), "model".into()),
            ];
            rsx! {CardView{vm:card}}
        }
        let html = render(unread);
        assert!(
            html.contains("review-document")
                && html.contains("data-review-end")
                && !html.contains("ApprovalDetails")
        );
        assert!(
            html.contains("data-review-next")
                && !html.contains("ApprovalOnce")
                && html.matches(" disabled=").count() == 0,
            "{html}"
        );
        assert!(
            html.contains("example.test")
                && html.contains("Review full text")
                && html.contains("(0/1)")
        );
        assert!(
            html.contains("<details class=\"approval-evidence\"")
                && !html.contains("<details open")
        );
        assert!(
            html.find("data-review-next").unwrap() < html.find("review-document").unwrap(),
            "the primary action stays before the expanding document"
        );
    }
    #[test]
    fn grouped_review_keeps_only_all_or_nothing_answers() {
        let html = render(grouped);
        assert!(!html.contains("ApprovalRemember") && !html.contains("Other permissions"));
        assert!(html.contains("Allow all once") && html.contains("Deny all"));
    }
}
