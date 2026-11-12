//! The inline approval card's view model. The facts, the labels, the private origins and the review
//! pages come from the shared derivation (`crate::compat::approver::Card` and the verified pages);
//! this only arranges them as one plain sentence, the answers and a details body. There is no
//! origin or matching engine here: `segments` reads back the fixed `[PRIVATE a..b]…[/PRIVATE]` marks
//! the shared derivation already wrote (literal brackets in the reviewed bytes arrive escaped).
use super::{
    state::AppState,
    vm::{CardVm, Seg},
};
use crate::link::inline::Remember;
use crate::screens::session_text as stx;
use crate::text::{t, tf};

const OPEN: &str = "[PRIVATE ";
const CLOSE: &str = "[/PRIVATE]";
/// Split review text into plain runs and marked private runs. A text that merely looks like a mark
/// (no numeric range, no closing mark) stays plain.
pub(crate) fn segments(text: &str) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        let tail = &rest[at..];
        let marked = tail
            .find(']')
            .filter(|close| {
                let range = &tail[OPEN.len()..*close];
                range.split_once("..").is_some_and(|(from, to)| {
                    !from.is_empty()
                        && !to.is_empty()
                        && from.bytes().all(|b| b.is_ascii_digit())
                        && to.bytes().all(|b| b.is_ascii_digit())
                })
            })
            .and_then(|close| {
                tail[close..]
                    .find(CLOSE)
                    .map(|end| close + end + CLOSE.len())
            });
        match marked {
            Some(stop) => {
                if at > 0 {
                    out.push(Seg {
                        text: rest[..at].to_owned(),
                        private: false,
                    });
                }
                out.push(Seg {
                    text: tail[..stop].to_owned(),
                    private: true,
                });
                rest = &tail[stop..];
            }
            None => {
                out.push(Seg {
                    text: rest[..at + OPEN.len()].to_owned(),
                    private: false,
                });
                rest = &rest[at + OPEN.len()..];
            }
        }
    }
    if !rest.is_empty() {
        out.push(Seg {
            text: rest.to_owned(),
            private: false,
        });
    }
    out
}
/// `None` while the Host publishes no inline card, or this page has not begun it yet.
pub(crate) fn card(state: &AppState) -> Option<CardVm> {
    let lang = state.lang();
    let wire = state.card()?;
    let card = &wire.card;
    let ui = &state.approval;
    let (sentence, destination, badge) = crate::compat::approver::presentation(card, lang);
    let flags = badge.into_iter().collect();
    let chosen: Vec<&str> = wire
        .patterns
        .iter()
        .enumerate()
        .filter(|(index, _)| ui.chosen >> index & 1 == 1)
        .map(|(_, text)| text.as_str())
        .collect();
    let preview = ui.remember.map(|scope| {
        if chosen.is_empty() {
            t(lang, stx::PICK_PATTERNS).to_owned()
        } else {
            tf(
                lang,
                match scope {
                    Remember::Session => stx::REMEMBER_SESSION,
                    Remember::Project => stx::REMEMBER_PROJECT,
                    Remember::Global => stx::REMEMBER_GLOBAL,
                },
                &[("patterns", &chosen.join(", "))],
            )
        }
    });
    let star = chosen
        .iter()
        .any(|text| text.contains('*'))
        .then(|| t(lang, stx::REMEMBER_STAR));
    let undo = (ui.remember.is_some_and(|scope| scope != Remember::Session) && !chosen.is_empty())
        .then(|| t(lang, stx::REMEMBER_UNDO));
    let hint = Some(star.into_iter().chain(undo).collect::<Vec<_>>().join(" "))
        .filter(|text| !text.is_empty());

    Some(CardVm {
        nonce: wire.nonce.clone(),
        lang,
        sentence,
        destination,
        confirm: card.strength == "confirm",
        flags,
        notices: card
            .notices
            .iter()
            .filter(|id| id.as_str() != "full_view_required")
            .map(|id| {
                crate::compat::transcript::flow_notice(id, lang == crate::text::Lang::Ja)
                    .unwrap_or_else(|| crate::text::notice_text(lang, id))
            })
            .chain(
                state
                    .overlays
                    .iter()
                    .any(|o| o.kind == super::state::OverlayKind::Settings)
                    .then(|| t(lang, crate::text::SUSPENDED).to_owned()),
            )
            .collect(),
        origins: card.origins.clone(),
        matches: (card.matches > 0)
            .then(|| tf(lang, stx::MATCHES, &[("n", &card.matches.to_string())])),
        more: (wire.waiting > 1).then(|| {
            tf(
                lang,
                stx::MORE_WAITING,
                &[("n", &(wire.waiting - 1).to_string())],
            )
        }),
        armed: ui.armed,
        options: ui.options,
        need_review: card.full_view && !ui.reviewed,
        can_remember: !wire.patterns.is_empty(),
        can_answer: state.approval_ready(),
        group: card.group > 1,
        remember: ui.remember,
        preview,
        hint,
        patterns: wire
            .patterns
            .iter()
            .enumerate()
            .map(|(index, text)| (text.clone(), ui.chosen >> index & 1 == 1))
            .collect(),
        rows: card.rows.clone(),
        pages: wire
            .pages
            .iter()
            .map(|(title, text)| {
                let (title, text) = crate::compat::approver::presentation_page(lang, title, text);
                (title, segments(&text))
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plain_text(parts: &[Seg]) -> String {
        parts.iter().map(|seg| seg.text.as_str()).collect()
    }
    #[test]
    fn private_marks_are_read_back_and_look_alikes_stay_plain() {
        let parts = segments("head [PRIVATE 12..18]SECRET[/PRIVATE] tail");
        assert_eq!(
            parts.iter().map(|seg| seg.private).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert_eq!(parts[1].text, "[PRIVATE 12..18]SECRET[/PRIVATE]");
        assert_eq!(
            plain_text(&parts),
            "head [PRIVATE 12..18]SECRET[/PRIVATE] tail"
        );
        for text in [
            "[PRIVATE x..2]no[/PRIVATE]",
            "[PRIVATE 1..2] never closed",
            "[PRIVATE 1..]no[/PRIVATE]",
            "[PRIVATE ",
            "plain",
        ] {
            let parts = segments(text);
            assert!(parts.iter().all(|seg| !seg.private), "{text}");
            assert_eq!(plain_text(&parts), text);
        }
        let two = segments("[PRIVATE 0..1]a[/PRIVATE][PRIVATE 1..2]b[/PRIVATE]");
        assert_eq!(two.len(), 2);
        assert!(two.iter().all(|seg| seg.private));
        assert_eq!(
            plain_text(&segments("x\\u005bPRIVATE 0..6\\u005dforged")),
            "x\\u005bPRIVATE 0..6\\u005dforged"
        );
    }
    use super::super::{
        action::{Action, Effect, GuiOp, HostBody, HostMsg, Ui},
        control::{Chord, CommandId, ControlId, Epoch, FocusTarget, Region},
        keymap,
        reduce::{reduce, wake},
        state::{Facts, InlineApproval, Prefs, StatusFacts},
    };
    use crate::{
        link::inline::{Decision, MIN_SHOWN},
        layout::{Size, product_default},
    };
    use crate::compat::approver::Card;
    use std::time::Instant;
    fn state() -> AppState {
        AppState::new(
            product_default(Size { w: 1280., h: 752. }),
            Prefs::default(),
            true,
        )
    }
    #[test]
    fn an_inline_card_has_one_render_owner() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, facts(Some(wire("aa", false, 0))), now);
        assert!(super::super::select::history(&s).approval.is_some());
        assert!(super::super::select::overlays(&s).approval.is_none());
        s.overlays.push(super::super::state::Overlay {
            kind: super::super::state::OverlayKind::Settings,
            return_focus: None,
        });
        assert!(
            super::super::select::history(&s).approval.is_none(),
            "a docked inline card must not leave a native-window fallback behind"
        );
        assert!(super::super::select::overlays(&s).approval.is_some());
        s.host.facts.approval = None;
        assert!(
            super::super::select::history(&s).approval.is_some(),
            "the transport without an inline card retains its pending facts"
        );
    }
    fn wire(nonce: &str, full_view: bool, patterns: usize) -> InlineApproval {
        InlineApproval {
            nonce: nonce.into(),
            card: Card {
                kind: "exec".into(),
                strength: "ask".into(),
                subject: "cargo test".into(),
                full_view,
                ..Card::default()
            },
            pages: vec![(String::new(), "facts".into())],
            patterns: (0..patterns).map(|i| format!("p{i} *")).collect(),
            waiting: 1,
        }
    }
    fn facts(card: Option<InlineApproval>) -> Action {
        Action::Host(HostMsg {
            epoch: Epoch(0),
            body: HostBody::Facts(Box::new(StatusFacts {
                facts: Facts {
                    approval: card,
                    pending_approvals: 1,
                    ..Facts::default()
                },
                approver: true,
                input_registered: true,
                workspace: Some("/w".into()),
            })),
        })
    }
    fn ops(fx: &[Effect]) -> Vec<GuiOp> {
        fx.iter()
            .filter_map(|effect| match effect {
                Effect::Host { op, .. } => Some(op.clone()),
                _ => None,
            })
            .collect()
    }
    fn click(s: &mut AppState, control: ControlId, at: Instant) -> Vec<GuiOp> {
        ops(&reduce(s, Action::Ui(Ui::Click(control)), at))
    }
    /// The page got the card at `start`; the buttons arm after the same delay the Host demands.
    fn armed(s: &mut AppState, card: InlineApproval, start: Instant) -> Instant {
        reduce(s, facts(Some(card)), start);
        assert!(
            click(s, ControlId::ApprovalOnce, start).is_empty() && !s.approval_ready(),
            "nothing answers before the card is armed"
        );
        assert_eq!(wake(s), Some(start + MIN_SHOWN));
        let late = start + MIN_SHOWN;
        reduce(s, Action::Tick(late), late);
        assert!(s.approval_ready() && wake(s).is_none());
        late
    }
    #[test]
    fn a_card_arms_after_the_delay_answers_once_and_a_new_request_starts_fresh() {
        let (mut s, start) = (state(), Instant::now());
        let late = armed(&mut s, wire("aa", false, 0), start);
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late),
            [GuiOp::Approve {
                nonce: "aa".into(),
                decision: Decision::Once
            }]
        );
        assert!(
            click(&mut s, ControlId::ApprovalOnce, late).is_empty()
                && click(&mut s, ControlId::ApprovalDeny, late).is_empty(),
            "one answer in flight per card"
        );
        let refused = Action::Host(HostMsg {
            epoch: Epoch(0),
            body: HostBody::Reply {
                id: *s.requests.keys().next().unwrap(),
                result: Err(super::super::action::HostError::new(
                    crate::link::error_code::ErrorCode::Invalid,
                    "x",
                )),
            },
        });
        reduce(&mut s, refused, late);
        assert_eq!(
            click(&mut s, ControlId::ApprovalDeny, late),
            [GuiOp::Approve {
                nonce: "aa".into(),
                decision: Decision::Deny
            }],
            "a refused answer can be given again"
        );
        reduce(&mut s, facts(Some(wire("bb", false, 0))), late);
        assert!(
            !s.approval_ready() && s.approval.since == Some(late),
            "the next request is shown again and waits its own delay"
        );
        assert!(click(&mut s, ControlId::ApprovalOnce, late).is_empty());
        reduce(&mut s, facts(None), late);
        s.toasts.clear(); // expiring toasts are not effects
        assert!(s.card().is_none() && s.approval.since.is_none() && card(&s).is_none());
        assert_eq!(
            wake(&s),
            s.requests.values().map(|pending| pending.deadline).min(),
            "only outstanding effects can still wake the shell"
        );
    }
    #[test]
    fn the_first_key_registration_is_a_plain_card_with_its_own_sentence_and_the_same_answers() {
        let (mut s, start) = (state(), Instant::now());
        let mut registration = wire("rg", false, 0);
        registration.card = Card {
            kind: "register".into(),
            strength: "confirm".into(),
            ..Card::default()
        };
        let late = armed(&mut s, registration, start);
        assert!(
            card(&s).is_some_and(|card| card.sentence.contains("承認の鍵") && card.confirm),
            "{:?}",
            card(&s)
        );
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late),
            [GuiOp::Approve {
                nonce: "rg".into(),
                decision: Decision::Once
            }],
            "consent is given on the card, like every other answer"
        );
    }
    fn reviewed(s: &mut AppState, nonce: &str, at: Instant) {
        let fx = reduce(
            s,
            Action::Ui(Ui::Click(ControlId::ApprovalReviewed(nonce.into()))),
            at,
        );
        let id = fx
            .iter()
            .find_map(|e| match e {
                Effect::Host {
                    id,
                    op: GuiOp::Reviewed { .. },
                    ..
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        assert!(!s.approval.reviewed, "the Host receipt is required");
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: s.host.epoch,
                body: HostBody::Reply {
                    id,
                    result: Ok(super::super::action::HostReply::Ack),
                },
            }),
            at,
        );
    }
    #[test]
    fn a_full_view_request_is_answered_only_after_its_details_were_opened_and_reported() {
        let (mut s, start) = (state(), Instant::now());
        let late = armed(&mut s, wire("cc", true, 0), start);
        assert!(
            click(&mut s, ControlId::ApprovalOnce, late).is_empty(),
            "the details are still folded"
        );
        assert!(
            click(&mut s, ControlId::ApprovalOnce, late).is_empty(),
            "opening is not a completed review"
        );
        assert!(click(&mut s, ControlId::ApprovalReviewed("old".into()), late).is_empty());
        reviewed(&mut s, "cc", late);
        assert!(card(&s).is_some_and(|card| !card.need_review && card.pages.len() == 1));
        assert_eq!(click(&mut s, ControlId::ApprovalOnce, late).len(), 1);
        let (mut s, start) = (state(), Instant::now());
        let late = armed(&mut s, wire("dd", true, 0), start);
        assert_eq!(
            click(&mut s, ControlId::ApprovalDeny, late).len(),
            1,
            "denying never needs the review"
        );
    }
    #[test]
    fn a_remember_answer_follows_its_preview() {
        let remember = ControlId::ApprovalRemember;
        let (mut s, start) = (state(), Instant::now());
        assert!(click(&mut s, remember(Remember::Session), start).is_empty());
        let late = armed(&mut s, wire("ee", false, 2), start);
        assert!(
            click(&mut s, remember(Remember::Session), late).is_empty()
                && s.approval.remember == Some(Remember::Session),
            "the first press only opens the preview"
        );
        assert!(
            click(&mut s, remember(Remember::Session), late).is_empty(),
            "nothing chosen"
        );
        assert!(
            card(&s).is_some_and(|card| card.preview.as_deref()
                == Some("許可する範囲を選んでください")
                || card.preview.as_deref() == Some("Choose what to allow")),
            "{:?}",
            card(&s)
        );
        click(&mut s, ControlId::ApprovalPattern(5), late);
        assert_eq!(s.approval.chosen, 0, "a bit nobody offered");
        click(&mut s, ControlId::ApprovalPattern(1), late);
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late),
            [GuiOp::Approve {
                nonce: "ee".into(),
                decision: Decision::Remember(Remember::Session, 0b10)
            }]
        );
        let (mut none, start) = (state(), Instant::now());
        let late = armed(&mut none, wire("ff", false, 0), start);
        for scope in [Remember::Session, Remember::Project, Remember::Global] {
            assert!(
                click(&mut none, remember(scope), late).is_empty(),
                "no candidates, no remember answer"
            );
        }
    }
    #[test]
    fn the_first_press_only_previews_a_remember_choice() {
        let (mut s, start) = (state(), Instant::now());
        let late = armed(&mut s, wire("pp", false, 1), start);
        assert!(
            card(&s).is_some_and(|card| card.preview.is_none() && card.hint.is_none()),
            "nothing is previewed before a choice"
        );
        assert!(
            click(&mut s, ControlId::ApprovalRemember(Remember::Project), late).is_empty(),
            "the first press only previews"
        );
        let shown = card(&s).unwrap();
        assert_eq!(shown.remember, Some(Remember::Project));
        assert!(shown.patterns == [("p0 *".to_owned(), true)]);
        assert!(
            shown
                .preview
                .as_deref()
                .is_some_and(|text| text.contains("p0 *") && text.contains("このプロジェクト")),
            "{shown:?}"
        );
        assert!(
            shown
                .hint
                .as_deref()
                .is_some_and(|text| text.contains("設定") && text.contains("許可")),
            "saved choices say where they are removed: {shown:?}"
        );
        click(&mut s, ControlId::ApprovalRemember(Remember::Global), late);
        assert_eq!(
            s.approval.remember,
            Some(Remember::Global),
            "another scope only switches the preview"
        );
        assert!(
            card(&s)
                .unwrap()
                .preview
                .as_deref()
                .is_some_and(|text| text.contains("すべてのプロジェクト"))
        );
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late),
            [GuiOp::Approve {
                nonce: "pp".into(),
                decision: Decision::Remember(Remember::Global, 1)
            }]
        );
        let (mut session, start) = (state(), Instant::now());
        let late = armed(&mut session, wire("ss", false, 1), start);
        click(
            &mut session,
            ControlId::ApprovalRemember(Remember::Session),
            late,
        );
        assert!(
            card(&session)
                .unwrap()
                .hint
                .as_deref()
                .is_some_and(|text| !text.contains("設定")),
            "a session choice saves nothing, so it names no removal"
        );
    }
    #[test]
    fn several_same_kind_requests_are_one_card_with_all_once_or_deny_all_and_no_remember_buttons() {
        let (mut s, start) = (state(), Instant::now());
        let mut group = wire("gp", true, 0);
        group.card.group = 3;
        group.card.subject = "3 actions — review every action below".into();
        let late = armed(&mut s, group, start);
        let shown = card(&s).unwrap();
        assert!(
            shown.group && !shown.can_remember && shown.sentence.contains('3'),
            "{shown:?}"
        );
        assert!(
            click(&mut s, ControlId::ApprovalOnce, late).is_empty(),
            "every member's review is opened first"
        );
        reviewed(&mut s, "gp", late);
        assert_eq!(
            click(&mut s, ControlId::ApprovalRemember(Remember::Project), late),
            Vec::<GuiOp>::new(),
            "no candidates in a group"
        );
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late),
            [GuiOp::Approve {
                nonce: "gp".into(),
                decision: Decision::Once
            }],
            "one nonce, one answer; the signing child signs each member"
        );
    }
    #[test]
    fn the_card_stays_usable_above_dialogs_and_letters_answer_only_with_focus_on_it() {
        let (mut s, start) = (state(), Instant::now());
        let late = armed(&mut s, wire("gg", false, 1), start);
        s.overlays.push(super::super::state::Overlay {
            kind: super::super::state::OverlayKind::Settings,
            return_focus: None,
        });
        let key = |text: &str| Chord::parse(text).unwrap();
        s.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::Composer(super::super::control::SessionKey::new("a").unwrap()),
        });
        assert_eq!(
            keymap::resolve(&s, &key("a")),
            None,
            "typing a letter never answers"
        );
        assert_eq!(
            keymap::resolve(&s, &key("Ctrl+Shift+A")),
            Some(CommandId::FocusApproval),
            "the way to the card works from anywhere"
        );
        s.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::ApprovalAnchor,
        });
        assert_eq!(keymap::resolve(&s, &key("a")), Some(CommandId::ApproveOnce));
        assert_eq!(keymap::resolve(&s, &key("d")), Some(CommandId::ApproveDeny));
        assert_eq!(
            keymap::resolve(&s, &key("Escape")),
            Some(CommandId::ApproveDeny),
            "on the card Escape denies, the dialog stays"
        );
        assert_eq!(
            keymap::resolve(&s, &key("o")),
            Some(CommandId::ApproveOptions)
        );
        for key_text in ["s", "p", "g"] {
            assert_eq!(keymap::resolve(&s, &key(key_text)), None);
        }
        assert_eq!(
            click(&mut s, ControlId::ApprovalOnce, late).len(),
            1,
            "the card is owned above an open dialog"
        );
        let (mut early, start) = (state(), Instant::now());
        reduce(&mut early, facts(Some(wire("hh", false, 0))), start);
        early.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::ApprovalAnchor,
        });
        assert_eq!(keymap::resolve(&early, &key("a")), None, "not armed yet");
    }
    #[test]
    fn the_card_is_drawn_once_in_the_conversation_above_a_dialog_or_above_everything_without_one() {
        let (mut s, start) = (state(), Instant::now());
        reduce(&mut s, facts(Some(wire("ii", false, 0))), start);
        assert!(
            super::super::select::history(&s)
                .approval
                .is_some_and(|a| a.card.is_some())
                && super::super::select::overlays(&s).approval.is_none(),
            "in the conversation"
        );
        s.overlays.push(super::super::state::Overlay {
            kind: super::super::state::OverlayKind::Palette,
            return_focus: None,
        });
        assert!(
            super::super::select::history(&s)
                .approval
                .is_none_or(|a| a.card.is_none())
                && super::super::select::overlays(&s).approval.is_some(),
            "above the dialog"
        );
        s.overlays.clear();
        let pane = super::super::select::desktop(&s)
            .panes
            .iter()
            .find(|pane| pane.view.contrib.0 == "gui.session")
            .unwrap()
            .id;
        reduce(
            &mut s,
            Action::Ui(Ui::Click(ControlId::PaneMenuItem {
                pane,
                command: crate::app::control::CommandId::ClosePane(pane),
            })),
            start,
        );
        assert!(
            super::super::select::history(&s)
                .approval
                .is_none_or(|a| a.card.is_none())
                && super::super::select::overlays(&s).approval.is_some(),
            "a closed conversation window never hides a request"
        );
    }
}
