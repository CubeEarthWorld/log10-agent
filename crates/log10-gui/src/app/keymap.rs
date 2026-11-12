//! The keyboard map (design §6, R2 M6/M10). A chord resolves in the innermost active scope: the
//! top overlay, a focused splitter, the focused composer, then global. Composer chords are active
//! only while focus is in the composer, so Enter still activates buttons elsewhere. IME
//! composition never reaches here (the page does not intercept it).
use super::{
    control::{Chord, CommandId, ControlId, ControlScope, Scope, SplitKey},
    state::AppState,
};

struct Binding {
    chord: &'static str,
    scope: Scope,
    command: CommandId,
}
const fn bind(chord: &'static str, scope: Scope, command: CommandId) -> Binding {
    Binding {
        chord,
        scope,
        command,
    }
}
const BINDINGS: &[Binding] = &[
    bind("Escape", Scope::Overlay, CommandId::CloseOverlay),
    bind("Ctrl+Shift+A", Scope::Overlay, CommandId::FocusApproval),
    bind("Enter", Scope::Overlay, CommandId::RunPalette),
    bind("Enter", Scope::Composer, CommandId::Send),
    bind("Ctrl+Enter", Scope::Composer, CommandId::Steer),
    bind("Escape", Scope::Composer, CommandId::Stop),
    bind("Enter", Scope::Rename, CommandId::RenameSave),
    bind("Escape", Scope::Rename, CommandId::RenameCancel),
    bind(
        "ArrowLeft",
        Scope::Splitter,
        CommandId::Split(SplitKey::Dec),
    ),
    bind("ArrowUp", Scope::Splitter, CommandId::Split(SplitKey::Dec)),
    bind(
        "ArrowRight",
        Scope::Splitter,
        CommandId::Split(SplitKey::Inc),
    ),
    bind(
        "ArrowDown",
        Scope::Splitter,
        CommandId::Split(SplitKey::Inc),
    ),
    bind(
        "Shift+ArrowLeft",
        Scope::Splitter,
        CommandId::Split(SplitKey::SnapDec),
    ),
    bind(
        "Shift+ArrowUp",
        Scope::Splitter,
        CommandId::Split(SplitKey::SnapDec),
    ),
    bind(
        "Shift+ArrowRight",
        Scope::Splitter,
        CommandId::Split(SplitKey::SnapInc),
    ),
    bind(
        "Shift+ArrowDown",
        Scope::Splitter,
        CommandId::Split(SplitKey::SnapInc),
    ),
    bind("Home", Scope::Splitter, CommandId::Split(SplitKey::Min)),
    bind("End", Scope::Splitter, CommandId::Split(SplitKey::Max)),
    bind("a", Scope::Approval, CommandId::ApproveOnce),
    bind("o", Scope::Approval, CommandId::ApproveOptions),
    bind("d", Scope::Approval, CommandId::ApproveDeny),
    bind("Escape", Scope::Approval, CommandId::ApproveDeny),
    bind("Escape", Scope::Global, CommandId::DragCancel),
    bind("Ctrl+Shift+A", Scope::Global, CommandId::FocusApproval),
    bind("Ctrl+,", Scope::Global, CommandId::OpenSettings),
    bind("Ctrl+O", Scope::Global, CommandId::OpenFolder),
    bind("Ctrl+N", Scope::Global, CommandId::NewSession),
    bind("Ctrl+T", Scope::Global, CommandId::NewTab),
    bind("Ctrl+W", Scope::Global, CommandId::CloseTab),
    bind("Ctrl+Tab", Scope::Global, CommandId::NextTab),
    bind("Ctrl+Shift+Tab", Scope::Global, CommandId::PrevTab),
    bind("Ctrl+K", Scope::Global, CommandId::OpenPalette),
];

/// The scopes active now, innermost first.
fn scopes(state: &AppState) -> Vec<Scope> {
    let mut scopes = Vec::new();
    // Plain letters answer only while focus is on the card's own controls, never while typing.
    if state
        .focus
        .as_ref()
        .is_some_and(|target| target.key.scope() == ControlScope::Approval)
    {
        scopes.push(Scope::Approval);
    }
    if !state.overlays.is_empty() {
        scopes.push(Scope::Overlay);
        return scopes;
    }
    match state.focus.as_ref().map(|target| &target.key) {
        Some(ControlId::Splitter(_)) => scopes.push(Scope::Splitter),
        // D-GKEY31: the Command text field is a composer too: the same chords, one path.
        Some(ControlId::Composer(_) | ControlId::CommandChatInput) => scopes.push(Scope::Composer),
        Some(ControlId::SessionNameInput) => scopes.push(Scope::Rename),
        _ => {}
    }
    scopes.push(Scope::Global);
    scopes
}
fn enabled(state: &AppState, command: CommandId) -> bool {
    match command {
        // Escape stops the conversation's run; the Command chat has no run of its own to stop.
        CommandId::Stop => state.host.facts.running && !command_chat_focused(state),
        CommandId::ApproveOnce | CommandId::ApproveDeny => state.approval_ready(),
        CommandId::FocusApproval => state.card().is_some(),
        CommandId::RunPalette => {
            state
                .overlays
                .last()
                .is_some_and(|o| o.kind == super::state::OverlayKind::Palette)
                && state
                    .focus
                    .as_ref()
                    .is_some_and(|f| f.key == ControlId::PaletteInput)
        }
        CommandId::DragCancel => state.drag.is_some() || state.pane_menu.is_some(),
        _ => true,
    }
}
pub(crate) fn command_chat_focused(state: &AppState) -> bool {
    state
        .focus
        .as_ref()
        .is_some_and(|f| f.key == ControlId::CommandChatInput)
}
/// The command a chord runs in the current focus, if any.
pub(crate) fn resolve(state: &AppState, chord: &Chord) -> Option<CommandId> {
    let text = chord.to_attr();
    for scope in scopes(state) {
        if let Some(binding) = BINDINGS
            .iter()
            .find(|b| b.scope == scope && b.chord == text && enabled(state, b.command))
        {
            return Some(binding.command);
        }
    }
    None
}
/// The chords the page must intercept now (at most 64), sent as `values.keys` when they change.
pub(crate) fn active_chords(state: &AppState) -> Vec<Chord> {
    let scopes = scopes(state);
    let mut out: Vec<Chord> = Vec::new();
    for binding in BINDINGS {
        if !scopes.contains(&binding.scope) || !enabled(state, binding.command) {
            continue;
        }
        if let Some(chord) = Chord::parse(binding.chord)
            && !out.contains(&chord)
        {
            out.push(chord);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::state::OverlayKind;
    use super::super::{
        control::{FocusTarget, Region, SessionKey},
        state::Prefs,
    };
    use super::*;
    use crate::layout::{Size, product_default};
    fn state() -> AppState {
        AppState::new(
            product_default(Size { w: 800., h: 600. }),
            Prefs::default(),
            true,
        )
    }
    #[test]
    fn bindings_are_unique_per_scope_and_parse() {
        for (i, a) in BINDINGS.iter().enumerate() {
            assert!(Chord::parse(a.chord).is_some(), "{}", a.chord);
            assert!(
                BINDINGS[i + 1..]
                    .iter()
                    .all(|b| !(b.scope == a.scope && b.chord == a.chord)),
                "duplicate {} in {:?}",
                a.chord,
                a.scope
            );
        }
        assert!(active_chords(&state()).len() <= 64);
    }
    #[test]
    fn enter_is_the_composers_only_while_it_has_focus_and_escape_stops_only_while_running() {
        let mut s = state();
        let enter = Chord::parse("Enter").unwrap();
        let esc = Chord::parse("Escape").unwrap();
        assert_eq!(resolve(&s, &enter), None);
        s.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::Composer(SessionKey::new("a").unwrap()),
        });
        assert_eq!(resolve(&s, &enter), Some(CommandId::Send));
        assert_eq!(resolve(&s, &esc), None);
        s.host.facts.running = true;
        assert_eq!(resolve(&s, &esc), Some(CommandId::Stop));
        s.overlays.push(super::super::state::Overlay {
            kind: OverlayKind::Settings,
            return_focus: None,
        });
        assert_eq!(resolve(&s, &esc), Some(CommandId::CloseOverlay));
        assert_eq!(resolve(&s, &enter), None);
    }
    #[test]
    fn ctrl_tab_and_ctrl_shift_tab_resolve_in_global_and_stop_at_overlays() {
        let mut s = state();
        let next = Chord::parse("Ctrl+Tab").unwrap();
        let prev = Chord::parse("Ctrl+Shift+Tab").unwrap();
        assert_eq!(resolve(&s, &next), Some(CommandId::NextTab));
        assert_eq!(resolve(&s, &prev), Some(CommandId::PrevTab));
        assert!(active_chords(&s).contains(&next));
        assert!(active_chords(&s).contains(&prev));
        s.overlays.push(super::super::state::Overlay {
            kind: OverlayKind::Settings,
            return_focus: None,
        });
        assert_eq!(resolve(&s, &next), None);
        assert_eq!(resolve(&s, &prev), None);
        assert!(!active_chords(&s).contains(&next));
        assert!(!active_chords(&s).contains(&prev));
    }
}
