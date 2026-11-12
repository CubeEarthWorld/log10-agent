//! Reducer half of the work panes and the palette (a child of `reduce`, so it uses its helpers).
//! The documents are read when a pane is shown and stale, never polled; edits and session moves
//! go back to the Host as closed ops and the reply marks the documents stale again.
use super::*;
use crate::app::work::{Class, Palette, PaletteOut, Refusal, TodoEdit, classify, is_command};
use crate::screens::palette_text as pt;

/// Read each shown, stale document once (one request per document at a time).
pub(super) fn kick(state: &mut AppState, fx: &mut Fx) {
    if !state.host.ready || !state.visible || state.host.workspace.is_none() {
        return;
    }
    let sidebar_tasks = state
        .active()
        .and_then(|key| state.sessions.get(key))
        .is_some_and(|s| s.sidebar.tab == 2)
        && pane_shown(state, "gui.session");
    if (pane_shown(state, "gui.todo") || sidebar_tasks)
        && state.work.todo.stale
        && !busy(state, |tag| matches!(tag, RequestTag::Todos))
    {
        state.work.todo.stale = !request(
            state,
            fx,
            RequestTag::Todos,
            GuiOp::Todos {
                from: state.work.todo.data.as_ref().map_or(0, |p| p.from),
            },
        );
    }
    if pane_shown(state, "gui.tree")
        && state.work.tree.stale
        && !busy(state, |tag| matches!(tag, RequestTag::Tree))
    {
        state.work.tree.stale = !request(state, fx, RequestTag::Tree, GuiOp::Tree);
    }
    if pane_shown(state, "gui.layer")
        && state.work.layer.stale
        && !busy(state, |tag| matches!(tag, RequestTag::Layer))
    {
        state.work.layer.stale = !request(state, fx, RequestTag::Layer, GuiOp::Layer);
    }
}

// ---------------------------------------------------------------- replies

/// A todo edit was accepted: the text box is cleared only if it still holds what the edit used.
pub(super) fn edited(state: &mut AppState, version: Option<u64>) {
    state.work.todo.stale = true;
    if let Some(version) = version
        && state.work.input.version == version
    {
        state.work.input = Draft {
            text: Rc::new(String::new()),
            version: version + 1,
            restored: None,
        };
        state.work.editing = None;
    }
}
/// A `/command` line answered: show its text; anything it changed is read again.
pub(super) fn line_done(state: &mut AppState, text: String) {
    state.work.palette.out = Some(PaletteOut::Text(Rc::new(text)));
    state.work.touch();
    state.list.stale = true;
}

// ---------------------------------------------------------------- clicks

pub(super) fn click(state: &mut AppState, fx: &mut Fx, control: ControlId) {
    use ControlId as C;
    match control {
        C::TodoInput | C::PaletteInput => {}
        C::TodoPage(direction) => {
            if !busy(state, |tag| matches!(tag, RequestTag::Todos))
                && let Some(page) = &state.work.todo.data
            {
                let from = match direction {
                    Direction::Prev => page.from.saturating_sub(4),
                    Direction::Next if page.more => page.next,
                    _ => return,
                };
                state.work.todo.stale =
                    !request(state, fx, RequestTag::Todos, GuiOp::Todos { from });
                state.work.editing = None;
            }
        }
        C::TodoTab(id) => {
            state.work.tab = Some(id);
            state.work.editing = None;
        }
        C::TodoItemState { list, item } => {
            let next = state
                .work
                .todo
                .data
                .as_ref()
                .map(|p| p.lists.as_slice())
                .and_then(|lists| lists.iter().find(|l| l.id == list))
                .and_then(|l| l.items.iter().find(|i| i.id == item))
                .map(|i| i.state.next());
            if let Some(state_to) = next {
                todo_edit(
                    state,
                    fx,
                    TodoEdit::ItemSet {
                        list,
                        item,
                        text: None,
                        state: Some(state_to),
                    },
                    None,
                );
            }
        }
        C::TodoItemRemove { list, item } => {
            todo_edit(state, fx, TodoEdit::ItemRemove { list, item }, None)
        }
        C::TodoHold { list, held } => todo_edit(state, fx, TodoEdit::ListHold { list, held }, None),
        C::TodoDeleteList(list) => todo_edit(state, fx, TodoEdit::ListDelete { list }, None),
        C::TodoItemEdit { list, item } => {
            let text = state
                .work
                .todo
                .data
                .as_ref()
                .map(|p| p.lists.as_slice())
                .and_then(|lists| lists.iter().find(|l| l.id == list))
                .and_then(|l| l.items.iter().find(|i| i.id == item))
                .map(|i| i.text.clone());
            if let Some(text) = text {
                state.work.input = Draft {
                    text: Rc::new(text),
                    version: state.work.input.version + 1,
                    restored: None,
                };
                state.work.editing = Some((list, item));
                focus_to(
                    state,
                    fx,
                    FocusTarget {
                        region: Region::TopBar,
                        key: C::TodoInput,
                    },
                );
            }
        }
        C::TodoCancel => {
            state.work.editing = None;
            state.work.input = Draft {
                text: Rc::new(String::new()),
                version: state.work.input.version + 1,
                restored: None,
            };
        }
        C::TodoAdd => {
            let text = state.work.input.text.trim().to_owned();
            let version = Some(state.work.input.version);
            if text.is_empty() {
                return;
            }
            if let Some((list, item)) = state.work.editing.clone() {
                todo_edit(
                    state,
                    fx,
                    TodoEdit::ItemSet {
                        list,
                        item,
                        text: Some(text),
                        state: None,
                    },
                    version,
                );
                return;
            }
            let Some(list) = state.work.active_list() else {
                return;
            };
            let item = String::new();
            let list = list.id.clone();
            todo_edit(
                state,
                fx,
                TodoEdit::ItemSet {
                    list,
                    item,
                    text: Some(text),
                    state: None,
                },
                version,
            );
        }
        C::TodoNewList => {
            let title = state.work.input.text.trim().to_owned();
            let version = Some(state.work.input.version);
            if title.is_empty() {
                return;
            }
            let list = String::new();
            todo_edit(state, fx, TodoEdit::ListCreate { list, title }, version);
        }
        C::TreeRow(id) => state.work.tree_sel = Some(id),
        C::LayerRefresh => state.work.layer.stale = true,
        C::TreeFork => {
            if let Some(at) = state.work.tree_sel {
                switch(
                    state,
                    fx,
                    RequestTag::Resume(at),
                    GuiOp::Line {
                        line: format!("/fork {at}"),
                    },
                );
            }
        }
        // A tree row is an entry, not a conversation: "resume" here moves the head to that entry,
        // which is Rewind (plain Resume follows a conversation to its leaf, D-TABID31).
        C::TreeResume | C::TreeRewind => {
            if let Some(to) = state.work.tree_sel {
                switch(
                    state,
                    fx,
                    RequestTag::Resume(to),
                    GuiOp::Line {
                        line: format!("/rewind {to}"),
                    },
                );
            }
        }
        C::LayerLand => native(
            state,
            fx,
            RequestTag::Line(true),
            GuiOp::LineNative {
                line: "/land".into(),
            },
        ),
        C::PaletteClose => pop_overlay(state, fx),
        C::PaletteBrowser => {
            pop_overlay(state, fx);
            if let Some(key) = state.active().cloned() {
                let side = &mut state.sessions.entry(key.clone()).or_default().sidebar;
                side.tab = 3;
                side.closed = false;
                if !session_visible(state) {
                    toggle_window(state, fx, ContribId("gui.session"));
                }
                focus_to(
                    state,
                    fx,
                    FocusTarget {
                        region: Region::TopBar,
                        key: C::BrowserAddress(key),
                    },
                );
                state.rev.session += 1;
            }
        }
        C::PaletteRun => palette_run(state, fx),
        C::PaletteCandidate(index) => {
            if let Some(entry) = crate::app::work::entries().get(index) {
                let line = format!("/{} ", entry.name);
                let version = state.work.palette.line.version + 1;
                state.work.palette.line = Draft {
                    text: Rc::new(line),
                    version,
                    restored: None,
                };
                focus_to(
                    state,
                    fx,
                    FocusTarget {
                        region: Region::Overlay(state.overlays.len().saturating_sub(1) as u8),
                        key: C::PaletteInput,
                    },
                );
            }
        }
        _ => {}
    }
}

fn todo_edit(state: &mut AppState, fx: &mut Fx, edit: TodoEdit, version: Option<u64>) {
    if !state.host.ready
        || state.host.facts.running
        || busy(state, |tag| matches!(tag, RequestTag::TodoEdit(_)))
    {
        return;
    }
    request(state, fx, RequestTag::TodoEdit(version), GuiOp::Todo(edit));
}
/// A session move (fork, rewind, resume of a forest row) uses the one switch admission rule (idle
/// Host, no held live draft, no other move) and never carries a draft; the target is unknown until
/// the next Facts.
fn switch(state: &mut AppState, fx: &mut Fx, tag: RequestTag, op: GuiOp) {
    if !switchable(state) {
        return;
    }
    request(state, fx, tag, op);
}

// ---------------------------------------------------------------- the palette

/// Run the palette line: `classify` routes it (the actor checks again); human commands wait on the
/// native Approver like `Native` ones.
pub(super) fn palette_run(state: &mut AppState, fx: &mut Fx) {
    if state.invalid_fields.contains(&FieldId::Palette) {
        return;
    }
    let line = state.work.palette.line.text.trim().to_owned();
    if line.is_empty() {
        return;
    }
    match classify(&line) {
        Err(Refusal::NotCommand) => {
            state.work.palette.out = Some(PaletteOut::Refused(pt::NOT_COMMAND))
        }
        Err(Refusal::Terminal) => state.work.palette.out = Some(PaletteOut::Refused(pt::TERMINAL)),
        Err(Refusal::Parse(error)) => {
            state.work.palette.out = Some(PaletteOut::Text(Rc::new(error)))
        }
        Ok(class) => {
            if busy(state, |tag| matches!(tag, RequestTag::Line(_))) {
                return;
            }
            match class {
                Class::Direct => {
                    request(state, fx, RequestTag::Line(false), GuiOp::Line { line });
                }
                Class::Native | Class::Human => native(
                    state,
                    fx,
                    RequestTag::Line(true),
                    GuiOp::LineNative { line },
                ),
                Class::Switch => {
                    let before = state.requests.len();
                    switch(state, fx, RequestTag::NewSession, GuiOp::Line { line });
                    if state.requests.len() > before {
                        pop_overlay(state, fx);
                    }
                }
            }
        }
    }
}
/// Enter on a composer text that starts with `/` is a command, not a message: it moves to the
/// palette (which is where its result shows) and the draft is spent like a sent one.
pub(super) fn composer_command(state: &mut AppState, fx: &mut Fx, key: &SessionKey) -> bool {
    let Some(draft) = state.composers.get(key).cloned() else {
        return false;
    };
    let Some(empty) = draft_command(state, fx, &draft) else {
        return false;
    };
    state.composers.insert(key.clone(), empty);
    fx.persist = true;
    palette_run(state, fx);
    true
}
/// A `/command` draft goes to the palette instead of being sent; both composers (the conversation
/// and the Command chat, D-GKEY31) use this. Returns the emptied draft to store, or `None` for text.
pub(super) fn draft_command(state: &mut AppState, fx: &mut Fx, draft: &Draft) -> Option<Draft> {
    if !is_command(&draft.text) {
        return None;
    }
    if !overlay_open(state, OverlayKind::Palette) {
        push_overlay(state, fx, OverlayKind::Palette);
    }
    state.work.palette = Palette {
        line: Draft {
            text: draft.text.clone(),
            version: 1,
            restored: None,
        },
        out: None,
    };
    Some(Draft {
        text: Rc::new(String::new()),
        version: draft.version + 1,
        restored: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        reduce::reduce,
        work::{TodoItem, TodoList, TodoState},
    };
    use crate::layout::{ContribId, product_default};
    fn state() -> AppState {
        AppState::new(
            product_default(Size { w: 1280., h: 752. }),
            Prefs::default(),
            true,
        )
    }
    fn key(id: &str) -> SessionKey {
        SessionKey::new(id).unwrap()
    }
    fn click(state: &mut AppState, control: ControlId) -> Effects {
        reduce(state, Action::Ui(Ui::Click(control)), Instant::now())
    }
    fn facts(session: &str, head: u64, running: bool) -> HostMsg {
        HostMsg {
            epoch: Epoch(0),
            body: HostBody::Facts(Box::new(StatusFacts {
                facts: Facts {
                    session: Some(key(session)),
                    head: Some(head),
                    running,
                    status: "stopped".into(),
                    ..Facts::default()
                },
                approver: true,
                input_registered: true,
                workspace: Some("/work/p".into()),
            })),
        }
    }
    fn ops(effects: &Effects) -> Vec<&GuiOp> {
        effects
            .iter()
            .filter_map(|effect| {
                if let Effect::Host { op, .. } = effect {
                    Some(op)
                } else {
                    None
                }
            })
            .collect()
    }
    fn ready() -> AppState {
        let mut s = state();
        reduce(
            &mut s,
            Action::Host(facts("log:1", 1, false)),
            Instant::now(),
        );
        s.requests.clear();
        s
    }
    fn type_in(s: &mut AppState, field: FieldId, text: &str) {
        reduce(
            s,
            Action::Ui(Ui::Field {
                field,
                value: Rc::new(text.into()),
                edit: 1,
            }),
            Instant::now(),
        );
    }
    fn todos() -> crate::app::work::TodoPage {
        crate::app::work::TodoPage {
            from: 0,
            next: 2,
            more: false,
            lists: vec![TodoList {
                id: "l1".into(),
                title: "Plan".into(),
                held: false,
                items: vec![TodoItem {
                    id: "i1".into(),
                    text: "write".into(),
                    state: TodoState::Pending,
                }],
            }],
        }
    }

    #[test]
    fn the_palette_routes_by_class_and_human_commands_wait_on_the_approver() {
        let mut s = ready();
        reduce(
            &mut s,
            Action::Cmd(crate::app::control::CommandId::OpenPalette),
            Instant::now(),
        );
        assert_eq!(
            s.overlays.last().map(|o| o.kind),
            Some(OverlayKind::Palette)
        );
        type_in(&mut s, FieldId::Palette, "/quit");
        let fx = click(&mut s, ControlId::PaletteRun);
        assert!(
            ops(&fx).is_empty() && s.work.palette.out == Some(PaletteOut::Refused(pt::TERMINAL)),
            "a terminal-only command fails with a pointer, not silently"
        );
        for line in [
            "/config mode \"auto\"",
            "/provider example env:EXAMPLE_KEY",
            "/plugin list",
            "/mcp list",
            "/mcp add x cmd",
            "/mcp add x --env A=b cmd",
            "/skill list",
            "/skill add dir",
        ] {
            type_in(&mut s, FieldId::Palette, line);
            let fx = click(&mut s, ControlId::PaletteRun);
            assert!(
                matches!(&ops(&fx)[..],[GuiOp::LineNative{line:sent}] if sent==line),
                "a typed human command takes the native path: {line}"
            );
            s.requests.clear();
        }
        type_in(&mut s, FieldId::Palette, "/tree");
        let fx = click(&mut s, ControlId::PaletteRun);
        assert!(matches!(ops(&fx)[..],[GuiOp::Line{line}] if line=="/tree"));
        assert!(
            s.requests
                .values()
                .any(|pending| matches!(&pending.tag, RequestTag::Line(false)))
        );
        let id = *s.requests.keys().next().unwrap();
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Text("{}".into())),
                },
            }),
            Instant::now(),
        );
        assert_eq!(
            s.work.palette.out,
            Some(PaletteOut::Text(Rc::new("{}".into())))
        );
        type_in(&mut s, FieldId::Palette, "/delete 3");
        let fx = click(&mut s, ControlId::PaletteRun);
        assert!(
            matches!(ops(&fx)[..],[GuiOp::LineNative{line}] if line=="/delete 3"),
            "a human operation waits on the native Approver"
        );
        s.requests.clear();
        type_in(&mut s, FieldId::Palette, "/fork 5");
        let fx = click(&mut s, ControlId::PaletteRun);
        assert!(
            matches!(ops(&fx)[..], [GuiOp::Line { .. }])
                && s.overlays.is_empty()
                && s.requests
                    .values()
                    .any(|pending| pending.tag == RequestTag::NewSession),
            "a session move closes the palette and counts as a switch"
        );
    }
    #[test]
    fn enter_on_a_composer_command_runs_it_in_the_palette_and_never_sends_it_as_a_message() {
        let mut s = ready();
        type_in(&mut s, FieldId::Draft(key("log:1")), "/tree");
        let fx = click(&mut s, ControlId::Send(key("log:1")));
        assert!(
            matches!(ops(&fx)[..],[GuiOp::Line{line}] if line=="/tree"),
            "{fx:?}"
        );
        assert!(ops(&fx).iter().all(|op| !matches!(op, GuiOp::Send { .. })));
        assert!(
            s.composers[&key("log:1")].text.is_empty()
                && s.overlays.last().map(|o| o.kind) == Some(OverlayKind::Palette)
        );
        click(&mut s, ControlId::PaletteClose);
        s.requests.clear();
        type_in(&mut s, FieldId::Draft(key("log:1")), "/run bash {}");
        let fx = click(&mut s, ControlId::Send(key("log:1")));
        assert!(
            matches!(&ops(&fx)[..],[GuiOp::LineNative{line}] if line=="/run bash {}"),
            "a human command typed in the composer runs as typed text, never as a message"
        );
    }
    /// D-GKEY31: the Command text field behaves like the conversation composer: Enter and
    /// Ctrl+Enter send through the same path as its button, Shift+Enter stays a new line, a
    /// `/command` runs in the palette, and Escape never stops the conversation from there.
    #[test]
    fn the_command_chat_uses_the_composer_keys_and_paths() {
        use crate::app::control::{Chord, FocusTarget, Region};
        let mut s = ready();
        s.command.snapshot = Some(Rc::new(Default::default()));
        let focus = |s: &mut AppState| {
            s.focus = Some(FocusTarget {
                region: Region::TopBar,
                key: ControlId::CommandChatInput,
            });
        };
        let key = |s: &mut AppState, chord: &str| {
            reduce(
                s,
                Action::Ui(Ui::Key(Chord::parse(chord).unwrap())),
                Instant::now(),
            )
        };
        type_in(&mut s, FieldId::CommandChat, "plan the release");
        focus(&mut s);
        let chords = crate::app::keymap::active_chords(&s);
        assert!(
            chords.contains(&Chord::parse("Enter").unwrap())
                && chords.contains(&Chord::parse("Ctrl+Enter").unwrap())
        );
        assert!(
            !chords.contains(&Chord::parse("Shift+Enter").unwrap()),
            "Shift+Enter is the text's new line"
        );
        let fx = key(&mut s, "Enter");
        assert!(
            matches!(&ops(&fx)[..], [GuiOp::CommandChat { text }] if text == "plan the release"),
            "{fx:?}"
        );
        assert_eq!(
            s.focus.as_ref().map(|f| &f.key),
            Some(&ControlId::CommandChatInput),
            "focus stays in the field"
        );
        s.requests.clear();
        s.host.facts.running = true;
        assert_eq!(
            crate::app::keymap::resolve(&s, &Chord::parse("Escape").unwrap()),
            None
        );
        type_in(&mut s, FieldId::CommandChat, "/tree");
        focus(&mut s);
        let fx = key(&mut s, "Ctrl+Enter");
        assert!(
            matches!(&ops(&fx)[..], [GuiOp::Line { line }] if line == "/tree"),
            "{fx:?}"
        );
        assert!(
            s.command.chat.text.is_empty()
                && s.overlays.last().map(|o| o.kind) == Some(OverlayKind::Palette)
        );
    }
    #[test]
    fn todo_edits_are_closed_ops_that_wait_for_an_idle_host_and_clear_only_their_own_text() {
        let mut s = ready();
        click(&mut s, ControlId::WindowSwitch(ContribId("gui.todo")));
        let fx = reduce(&mut s, Action::Ui(Ui::Mounted), Instant::now());
        let _ = fx;
        s.requests.clear();
        s.work.todo.stale = true;
        let fx = reduce(
            &mut s,
            Action::Ui(Ui::Visibility { hidden: false }),
            Instant::now(),
        );
        assert!(
            ops(&fx).contains(&&GuiOp::Todos { from: 0 }),
            "a shown, stale document is read: {fx:?}"
        );
        let fx = reduce(
            &mut s,
            Action::Ui(Ui::Visibility { hidden: false }),
            Instant::now(),
        );
        assert!(
            !ops(&fx).contains(&&GuiOp::Todos { from: 0 }),
            "one read at a time"
        );
        s.requests.clear();
        s.work.todo.data = Some(todos());
        s.work.todo.stale = false;
        let fx = click(
            &mut s,
            ControlId::TodoItemState {
                list: "l1".into(),
                item: "i1".into(),
            },
        );
        assert!(
            matches!(
                &ops(&fx)[..],
                [GuiOp::Todo(TodoEdit::ItemSet {
                    state: Some(TodoState::InProgress),
                    text: None,
                    ..
                })]
            ),
            "{fx:?}"
        );
        s.requests.clear();
        type_in(&mut s, FieldId::TodoInput, "second");
        let fx = click(&mut s, ControlId::TodoAdd);
        assert!(
            matches!(&ops(&fx)[..],[GuiOp::Todo(TodoEdit::ItemSet{list,item,text:Some(text),..})] if list=="l1"&&item.is_empty()&&text=="second"),
            "{fx:?}"
        );
        let id = *s.requests.keys().next().unwrap();
        type_in(&mut s, FieldId::TodoInput, "typed meanwhile");
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ack),
                },
            }),
            Instant::now(),
        );
        assert_eq!(
            s.work.input.text.as_str(),
            "typed meanwhile",
            "a later edit survives the receipt"
        );
        assert!(
            s.requests
                .values()
                .any(|pending| pending.tag == RequestTag::Todos),
            "the changed document is read again"
        );
        s.requests.clear();
        let fx = click(
            &mut s,
            ControlId::TodoItemEdit {
                list: "l1".into(),
                item: "i1".into(),
            },
        );
        let _ = fx;
        assert_eq!(s.work.input.text.as_str(), "write");
        assert!(s.work.editing.is_some());
        s.host.facts.running = true;
        let fx = click(&mut s, ControlId::TodoAdd);
        assert!(
            ops(&fx).is_empty(),
            "the Host refuses todo changes during a run"
        );
    }
    #[test]
    fn todo_continuation_replaces_the_page_and_uses_the_host_cursor() {
        let mut s = ready();
        s.work.todo.data = Some(todos());
        s.work.todo.stale = false;
        {
            let page = s.work.todo.data.as_mut().unwrap();
            page.from = 4;
            page.next = 8;
            page.more = true;
        }
        assert!(matches!(
            ops(&click(&mut s, ControlId::TodoPage(Direction::Next)))[..],
            [GuiOp::Todos { from: 8 }]
        ));
        assert!(
            ops(&click(&mut s, ControlId::TodoPage(Direction::Prev))).is_empty(),
            "one document request at a time"
        );
        let id = *s
            .requests
            .iter()
            .find(|(_, pending)| matches!(&pending.tag, RequestTag::Todos))
            .unwrap()
            .0;
        let mut page = todos();
        page.from = 8;
        page.next = 10;
        page.lists[0].items.clear();
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Todos(page)),
                },
            }),
            Instant::now(),
        );
        assert!(
            s.work.todo.data.as_ref().unwrap().lists[0].items.is_empty(),
            "the earlier page is replaced, never accumulated"
        );
        assert!(matches!(
            ops(&click(&mut s, ControlId::TodoPage(Direction::Prev)))[..],
            [GuiOp::Todos { from: 4 }]
        ));
    }
    #[test]
    fn documents_go_stale_when_the_conversation_moves_and_a_forest_move_is_a_switch() {
        let mut s = ready();
        s.work.touch();
        s.work.todo.stale = false;
        s.work.tree.stale = false;
        s.work.layer.stale = false;
        reduce(
            &mut s,
            Action::Host(facts("log:1", 2, false)),
            Instant::now(),
        );
        assert!(s.work.todo.stale && s.work.tree.stale && s.work.layer.stale);
        s.work.tree_sel = Some(1);
        let fx = click(&mut s, ControlId::TreeFork);
        assert!(
            matches!(&ops(&fx)[..],[GuiOp::Line{line}] if line=="/fork 1")
                && s.requests
                    .values()
                    .any(|pending| pending.tag == RequestTag::Resume(1))
        );
        let fx = click(&mut s, ControlId::TreeRewind);
        assert!(ops(&fx).is_empty(), "one switch at a time");
    }
    #[test]
    fn switching_projects_in_place_drops_every_old_projection_and_the_old_epoch_is_ignored() {
        let mut s = ready();
        s.work.todo.data = Some(todos());
        s.work.tree_sel = Some(1);
        s.work.palette.line.text = Rc::new("/tree".into());
        // The session tabs hold Log heads from the old project; the reopened Host has no such
        // entries, so they must not survive the switch and become Resume targets.
        s.tabs = crate::app::tabs::Tabs::restore(&[3, 4]);
        s.requests.insert(
            RequestId(77),
            PendingEffect::new(RequestTag::OpenWorkspace, Instant::now()),
        );
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id: RequestId(77),
                    result: Ok(HostReply::Workspace {
                        path: "/work/q".into(),
                    }),
                },
            }),
            Instant::now(),
        );
        assert_eq!(s.host.epoch, Epoch(1));
        assert_eq!(s.host.workspace.as_deref(), Some("/work/q"));
        assert!(
            s.work.todo.data.is_none()
                && s.work.tree_sel.is_none()
                && s.work.palette.line.text.is_empty()
        );
        assert!(
            s.composers.is_empty()
                && s.sessions.is_empty()
                && s.list.stale
                && !s.host.ready
                && s.tabs.list.is_empty(),
            "the new Host starts from nothing, with no old-project tab to resume"
        );
        reduce(
            &mut s,
            Action::Host(facts("log:9", 9, false)),
            Instant::now(),
        );
        assert!(
            s.active().is_none(),
            "a pushed fact of the old epoch changes nothing"
        );
    }
}
