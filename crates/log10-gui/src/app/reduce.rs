//! The pure reducer (design §4, R2 M2/M5/M6). No I/O, no clock reads, no Dioxus: `now` comes in as
//! an argument, request ids are allocated here and every reply is consumed once. A reply of a
//! different epoch, or one nobody asked for, changes nothing. While an overlay is open every
//! control it does not own is ignored (the authority behind `inert`). No action answers, grants or
//! registers anything: effects name only the closed `GuiOp` set.
use super::{
    action::*,
    control::*,
    history::{self, Query},
    keymap,
    secret::Secret,
    state::*,
};
use crate::contrib::view_decls;
use crate::link::{
    error_code::ErrorCode,
    error_text::error_msg,
    inline::{Decision, Remember},
};
use crate::layout::{self, ContribId, Desktop, Side, Size, ViewRef, Zone};
use crate::limits;
use crate::screens::{
    base_text as bt,
    settings_catalog::{Data, Page},
};
use crate::text::{Msg, from_tag};
use crate::compat::SettingsKind;
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
mod models;
pub(crate) use models::{dialog_read, matches as catalog_matches, picked, shown};
mod work;

struct Fx {
    out: Effects,
    now: Instant,
    persist: bool,
}

pub(crate) fn reduce(state: &mut AppState, action: Action, now: Instant) -> Effects {
    let mut fx = Fx {
        out: Vec::new(),
        now,
        persist: false,
    };
    state.now = Some(now);
    match action {
        Action::SavedStateReset => toast(state, fx.now, Severity::Info, bt::STATE_RESET, None),
        Action::Ui(ui) => ui_event(state, ui, &mut fx),
        #[cfg(test)]
        Action::Cmd(command) => run(state, command, &mut fx),
        Action::Host(message) => host(state, message, &mut fx),
        Action::Tick(at) => {
            if state
                .list
                .refreshed
                .is_some_and(|last| now.duration_since(last) >= Duration::from_secs(60))
            {
                state.list.stale = true;
                state.list.refreshed = Some(now);
            }
            debug_assert!(at <= now);
            state
                .toasts
                .retain(|toast| toast.expires.is_none_or(|at| at > now));
            let expired = state
                .requests
                .iter()
                .filter_map(|(id, pending)| (pending.deadline <= now).then_some(*id))
                .collect::<Vec<_>>();
            for id in expired {
                host(
                    state,
                    HostMsg {
                        epoch: state.host.epoch,
                        body: HostBody::Reply {
                            id,
                            result: Err(HostError::new(
                                ErrorCode::TimedOut,
                                "The request did not complete before its deadline. Reopen the dialog to try again.",
                            )),
                        },
                    },
                    &mut fx,
                );
            }
            if !state.approval.armed
                && state
                    .approval
                    .since
                    .is_some_and(|since| now >= since + crate::link::inline::MIN_SHOWN)
            {
                state.approval.armed = true;
            }
        }
    }
    settings_kick(state, &mut fx);
    models::picker_kick(state, &mut fx);
    list_kick(state, &mut fx);
    work::kick(state, &mut fx);
    // The new conversation is not drawn yet (the old one stays), so no frame would ever release its reads.
    if state.prior.is_some()
        && let Some(slice) = state
            .active()
            .cloned()
            .and_then(|k| state.sessions.get_mut(&k))
    {
        slice.history.unpaced();
    }
    drive_reads(state, &mut fx);
    settle(state, now);
    let empty_layer = state.host.ready
        && (!state.host.facts.sandbox && state.host.facts.pending_lands == 0
            || state.work.layer.data.as_ref().is_some_and(|layer| {
                layer.pending.is_empty()
                    && layer.diff.as_deref().is_none_or(|d| d.trim().is_empty())
            }));
    if empty_layer {
        for view in state
            .layout
            .views()
            .into_iter()
            .filter(|v| v.contrib.0 == "gui.layer")
        {
            if let Ok(next) = layout::close(&state.layout, &view_decls(), &view) {
                state.layout = next;
                layout_changed(state, &mut fx);
            }
        }
    }
    if fx.persist {
        fx.out.push(Effect::Persist);
    }
    fx.out
}
/// When the next timer matters (toast expiry, the approval card arming).
pub(crate) fn wake(state: &AppState) -> Option<Instant> {
    let arming = state
        .approval
        .since
        .filter(|_| !state.approval.armed)
        .map(|since| since + crate::link::inline::MIN_SHOWN);
    // The status line counts whole seconds: wake at the next one (R10).
    let next_second = |started: Instant| {
        let secs = state
            .now
            .map_or(0, |now| now.saturating_duration_since(started).as_secs());
        started + Duration::from_secs(secs + 1)
    };
    let tick = state.host.run_started.map(next_second);
    let command_tick = state.command.busy_since.map(next_second);
    let unsent = state.sending.as_ref().map(|s| s.at + SENDING_GRACE);
    state
        .toasts
        .iter()
        .filter_map(|toast| toast.expires)
        .chain(tick)
        .chain(command_tick)
        .chain(unsent)
        .chain(state.list.refreshed.map(|at| at + Duration::from_secs(60)))
        .chain(arming)
        .chain(state.requests.values().map(|pending| pending.deadline))
        .min()
}

// ---------------------------------------------------------------- requests and toasts

fn alloc(state: &mut AppState, tag: RequestTag, now: Instant) -> Option<RequestId> {
    if state.requests.len() >= 32 {
        return None;
    }
    let id = RequestId(state.next_request);
    state.next_request = state.next_request.checked_add(1)?;
    state.requests.insert(id, PendingEffect::new(tag, now));
    Some(id)
}
fn request(state: &mut AppState, fx: &mut Fx, tag: RequestTag, op: GuiOp) -> bool {
    match alloc(state, tag, fx.now) {
        Some(id) => {
            fx.out.push(Effect::Host {
                id,
                epoch: state.host.epoch,
                op,
            });
            true
        }
        None => {
            toast(
                state,
                fx.now,
                Severity::Warn,
                error_msg(ErrorCode::QueueFull),
                None,
            );
            false
        }
    }
}
pub(crate) fn busy(state: &AppState, f: impl Fn(&RequestTag) -> bool) -> bool {
    state.requests.values().any(|pending| f(&pending.tag))
}
/// One approval-capable effect at a time, including model inventory reads that may ask.
pub(crate) fn native_busy(state: &AppState) -> bool {
    busy(state, |tag| tag.wait().serial())
}
fn toast(state: &mut AppState, now: Instant, severity: Severity, msg: Msg, detail: Option<String>) {
    if let Some(toast) = state
        .toasts
        .iter_mut()
        .find(|t| t.msg == msg && t.detail == detail)
    {
        toast.count = toast.count.saturating_add(1);
        return;
    }
    if state.toasts.len() >= 4 {
        let at = state
            .toasts
            .iter()
            .position(|t| t.severity == Severity::Info)
            .unwrap_or(0);
        state.toasts.remove(at);
    }
    // Errors and warnings stay three times as long as info, then go (the close button ends them sooner).
    let secs = state.prefs.toast_secs as u64 * if severity == Severity::Info { 1 } else { 3 };
    let expires = Some(now + Duration::from_secs(secs));
    state.toasts.push(Toast {
        count: 1,
        id: state.next_toast,
        severity,
        msg,
        detail,
        expires,
    });
    state.next_toast = state.next_toast.wrapping_add(1);
}
fn host_error(state: &mut AppState, now: Instant, error: &HostError) {
    if error.code == ErrorCode::Denied {
        return;
    }
    toast(
        state,
        now,
        Severity::Error,
        error_msg(error.code),
        (!error.detail.is_empty()).then(|| error.detail.clone()),
    );
}

// ---------------------------------------------------------------- overlays and focus

fn focus_to(state: &mut AppState, fx: &mut Fx, target: FocusTarget) {
    state.focus_req = state.focus_req.wrapping_add(1);
    state.focus = Some(target.clone());
    fx.out.push(Effect::Focus {
        target,
        req: state.focus_req,
    });
}
fn push_overlay(state: &mut AppState, fx: &mut Fx, kind: OverlayKind) {
    if state.overlays.len() >= 4
        || state
            .overlays
            .last()
            .is_some_and(|overlay| overlay.kind == kind)
    {
        return;
    }
    state.overlays.push(Overlay {
        kind,
        return_focus: state.focus.clone(),
    });
    state.rev.overlays += 1;
    let key = match kind {
        OverlayKind::Settings => {
            models::retire_probe(state);
            // One Models page: the provider comes first, then its models (required first: provider, key, model).
            let page = Page::Models;
            let s = &mut state.settings;
            s.page = page;
            s.ext = None;
            models::reset(s);
            ControlId::SettingsNav { page, ext: None }
        }
        OverlayKind::ModelPicker => {
            state.picker = Picker {
                page: None,
                from: 0,
                stale: true,
            };
            ControlId::PickerClose
        }
        OverlayKind::OpenFolder => {
            state.folder = Draft::default();
            ControlId::FolderPathInput
        }
        OverlayKind::NewSession => ControlId::NewSessionStart,
        OverlayKind::Palette => {
            state.work.palette = Default::default();
            ControlId::PaletteInput
        }
    };
    let region = Region::Overlay(state.overlays.len() as u8 - 1);
    focus_to(state, fx, FocusTarget { region, key });
}
fn pop_overlay(state: &mut AppState, fx: &mut Fx) {
    let Some(overlay) = state.overlays.pop() else {
        return;
    };
    state.rev.overlays += 1;
    if overlay.kind == OverlayKind::Settings {
        models::retire_probe(state);
    }
    match overlay.return_focus {
        Some(target) => focus_to(state, fx, target),
        None => state.focus = None,
    }
}
fn owned(state: &AppState, control: &ControlId) -> bool {
    let scope = control.scope();
    match state.overlays.last() {
        None => true,
        Some(overlay) if overlay.kind == OverlayKind::ModelPicker => {
            scope == ControlScope::Toast
                || scope == ControlScope::Approval
                || scope == ControlScope::Picker
                || matches!(control, ControlId::ModelChip(_))
        }
        Some(overlay) => {
            scope == ControlScope::Toast
                || scope == ControlScope::Approval
                || scope
                    == match overlay.kind {
                        OverlayKind::Settings => ControlScope::Settings,
                        OverlayKind::ModelPicker => ControlScope::Picker,
                        OverlayKind::OpenFolder => ControlScope::Folder,
                        OverlayKind::NewSession => ControlScope::NewSession,
                        OverlayKind::Palette => ControlScope::Palette,
                    }
        }
    }
}
fn overlay_open(state: &AppState, kind: OverlayKind) -> bool {
    state.overlays.iter().any(|overlay| overlay.kind == kind)
}

// ---------------------------------------------------------------- page events

fn ui_event(state: &mut AppState, ui: Ui, fx: &mut Fx) {
    match ui {
        Ui::Click(control) => {
            if state
                .overlays
                .last()
                .is_some_and(|o| o.kind == OverlayKind::ModelPicker)
                && control.scope() != ControlScope::Picker
                && !matches!(control, ControlId::ModelChip(_))
            {
                pop_overlay(state, fx);
            }
            if owned(state, &control) {
                click(state, fx, control);
            }
        }
        Ui::Field {
            field,
            value,
            edit: revision,
        } => edit(state, fx, field, value, revision),
        Ui::Key(chord) => {
            if chord.key.as_ref() == "Enter"
                && !chord.ctrl
                && !chord.alt
                && !chord.meta
                && !chord.shift
                && state.overlays.is_empty()
                && let Some(ControlId::BrowserAddress(key)) =
                    state.focus.as_ref().map(|f| f.key.clone())
            {
                click(state, fx, ControlId::BrowserOpen(key));
            } else if let Some(command) = keymap::resolve(state, &chord) {
                run(state, command, fx);
            }
        }
        Ui::Pointer(pointer) => pointer_event(state, fx, pointer),
        Ui::Focus(target) => {
            if state
                .overlays
                .last()
                .is_some_and(|o| o.kind == OverlayKind::ModelPicker)
                && target.key.scope() != ControlScope::Picker
                && !matches!(target.key, ControlId::ModelChip(_))
            {
                pop_overlay(state, fx);
            }
            state.focus = Some(target);
        }
        Ui::Resize { width, height } => {
            state.layout = layout::resize(
                &state.layout,
                Size {
                    w: width,
                    h: height,
                },
                state.prefs.text_size as f64 / 1000.,
            );
            state.rev.layout += 1;
        }
        Ui::Mounted => {
            request(state, fx, RequestTag::Ready, GuiOp::Ready);
        }
        Ui::Visibility { hidden } => {
            state.visible = !hidden;
            state.rev.session += 1;
        }
        Ui::Locale { tag } => {
            state.system_lang = from_tag(&tag);
            state.rev.prefs += 1;
        }
        Ui::StaleEvents(count) => {
            debug_assert!(count as usize <= limits::FIFO_EVENTS);
        }
        Ui::Rejected(reason) => toast(
            state,
            fx.now,
            Severity::Warn,
            match reason {
                Rejection::Limit => bt::INPUT_LIMIT,
                Rejection::Queue => bt::INPUT_QUEUE,
            },
            None,
        ),
        Ui::Secret { form, value } => models::secret(state, fx, form, value),
    }
}

/// A declared text field changed. Over a limit the previous text is re-sent (a new allocation) so
/// the page shows what Rust holds.
fn edit(state: &mut AppState, fx: &mut Fx, field: FieldId, value: Rc<String>, revision: u64) {
    let limit = match field {
        FieldId::BrowserUrl(_) => 2048,
        FieldId::FolderPath
        | FieldId::Palette
        | FieldId::CatalogSearch
        | FieldId::CustomUrl
        | FieldId::ModelFilter => 1024,
        FieldId::CustomModel | FieldId::PluginName => 128,
        FieldId::PluginSource => 2048,
        FieldId::TodoInput => crate::compat::STATE_RECORD_BYTES,
        FieldId::SessionName => crate::compat::SESSION_NAME_BYTES,
        _ => limits::MESSAGE_BYTES,
    };
    let others: usize = match &field {
        FieldId::Draft(key) => state
            .composers
            .iter()
            .filter(|(k, _)| *k != key)
            .map(|(_, d)| d.text.len())
            .sum(),
        _ => 0,
    };
    let count = state
        .composers
        .values()
        .filter(|d| !d.text.is_empty())
        .count();
    let new_draft = matches!(&field,FieldId::Draft(key) if state.composers.get(key).is_none_or(|d|d.text.is_empty()));
    let too_big = value.len() > limit
        || (matches!(field, FieldId::Draft(_))
            && (others + value.len() + state.restored.iter().map(|d| d.text.len()).sum::<usize>()
                > limits::DRAFTS_TOTAL
                || (new_draft
                    && !value.is_empty()
                    && count + state.restored.len() >= limits::DRAFTS)));
    let open = match &field {
        FieldId::BrowserUrl(key) => state.active() == Some(key),
        FieldId::Draft(key) => state.active() == Some(key),
        FieldId::FolderPath => overlay_open(state, OverlayKind::OpenFolder),
        FieldId::Palette => overlay_open(state, OverlayKind::Palette),
        FieldId::TodoInput => pane_shown(state, "gui.todo"),
        FieldId::CatalogSearch => {
            overlay_open(state, OverlayKind::Settings)
                && state
                    .settings
                    .add
                    .as_ref()
                    .is_some_and(|add| add.chosen.is_none())
        }
        FieldId::CustomUrl => {
            overlay_open(state, OverlayKind::Settings)
                && state
                    .settings
                    .add
                    .as_ref()
                    .is_some_and(|add| add.chosen.is_some())
        }
        FieldId::CustomModel => {
            overlay_open(state, OverlayKind::Settings)
                && state.settings.add.is_none()
                && models::picked(&state.settings).is_some_and(|row| row.id == "custom")
        }
        FieldId::ModelFilter => {
            overlay_open(state, OverlayKind::Settings)
                && state.settings.page == Page::Models
                && state.settings.add.is_none()
        }
        FieldId::PluginSource | FieldId::PluginName => {
            overlay_open(state, OverlayKind::Settings) && state.settings.page == Page::Plugins
        }
        FieldId::CommandChat => true,
        FieldId::SessionName => state.list.renaming.is_some(),
    };
    if !open {
        return;
    }
    let draft = match &field {
        FieldId::BrowserUrl(key) => {
            &mut state
                .sessions
                .entry(key.clone())
                .or_default()
                .sidebar
                .address
        }
        FieldId::Draft(key) => state.composers.entry(key.clone()).or_default(),
        FieldId::FolderPath => &mut state.folder,
        FieldId::SessionName => match state.list.renaming.as_mut() {
            Some(renaming) => &mut renaming.draft,
            None => return,
        },
        FieldId::Palette => &mut state.work.palette.line,
        FieldId::TodoInput => &mut state.work.input,
        FieldId::CommandChat => &mut state.command.chat,
        FieldId::CatalogSearch => match state.settings.add.as_mut() {
            Some(add) => &mut add.search,
            None => return,
        },
        FieldId::CustomUrl => match state.settings.add.as_mut() {
            Some(add) => &mut add.url,
            None => return,
        },
        FieldId::ModelFilter => &mut state.settings.filter,
        FieldId::CustomModel => &mut state.settings.custom_model,
        FieldId::PluginSource => &mut state.settings.plugin_source,
        FieldId::PluginName => &mut state.settings.plugin_name,
    };
    if too_big {
        state.invalid_fields.insert(field.clone());
        draft.text = Rc::new((*draft.text).clone());
        fx.out.push(Effect::RejectField {
            field,
            edit: revision,
        });
        toast(state, fx.now, Severity::Warn, bt::INPUT_LIMIT, None);
        return;
    }
    state.invalid_fields.remove(&field);
    draft.text = value;
    draft.version += 1;
    draft.restored = None;
    models::edited(state, &field);
    if matches!(field, FieldId::Draft(_)) {
        fx.persist = true;
    }
    if matches!(field, FieldId::Draft(_))
        && state
            .composers
            .values()
            .filter(|d| d.text.is_empty())
            .count()
            > limits::DRAFTS
    {
        state.composers.retain(|_, d| !d.text.is_empty());
    }
}

fn click(state: &mut AppState, fx: &mut Fx, control: ControlId) {
    let field = control.input_field();
    if field.is_some_and(|field| state.invalid_fields.contains(&field)) {
        return;
    }

    use ControlId as C;
    state.focus = Some(FocusTarget {
        region: Region::TopBar,
        key: control.clone(),
    });
    if !matches!(control, C::PaneMenu(_) | C::PaneMenuItem { .. })
        && state.pane_menu.take().is_some()
    {
        state.rev.layout += 1;
    }
    match control {
        C::SidebarSide(side) => {
            if let Ok(next) = layout::set_project_side(&state.layout, &view_decls(), side)
                && next != state.layout
            {
                state.layout = next;
                layout_changed(state, fx);
            }
        }
        C::SidebarTab { session, tab } => {
            if state.active() == Some(&session) && tab <= 2 {
                let sidebar = &mut state.sessions.entry(session).or_default().sidebar;
                sidebar.tab = tab;
                sidebar.closed = false;
                state.rev.session += 1;
            }
        }
        C::BrowserAddress(_) => {}
        C::BrowserOpen(session) => {
            if state.active() == Some(&session) {
                let side = &mut state.sessions.entry(session).or_default().sidebar;
                if let Some(url) = super::sidebar::page_url(side.address.text.as_str()) {
                    side.url = Some(url);
                    side.revision = side.revision.wrapping_add(1);
                    state.rev.session += 1;
                }
            }
        }
        C::BrowserRefresh(session) => {
            if state.active() == Some(&session) {
                let side = &mut state.sessions.entry(session).or_default().sidebar;
                side.revision = side.revision.wrapping_add(1);
                state.rev.session += 1;
            }
        }
        C::PaneMenu(pane) => toggle_pane_menu(state, fx, pane),
        C::PaneMenuItem { pane, command } => {
            state.pane_menu = None;
            state.rev.layout += 1;
            run(state, command, fx);
            focus_to(
                state,
                fx,
                FocusTarget {
                    region: Region::TopBar,
                    key: C::PaneMenu(pane),
                },
            );
        }
        C::PaneTab { pane, index } => {
            if let Ok(next) = layout::activate(&state.layout, pane, index) {
                state.layout = next;
                layout_changed(state, fx);
            }
        }
        c @ (C::TodoTab(_)
        | C::TodoItemState { .. }
        | C::TodoItemEdit { .. }
        | C::TodoItemRemove { .. }
        | C::TodoHold { .. }
        | C::TodoDeleteList(_)
        | C::TodoInput
        | C::TodoAdd
        | C::TodoNewList
        | C::TodoCancel
        | C::TodoPage(_)
        | C::TreeRow(_)
        | C::TreeResume
        | C::TreeFork
        | C::TreeRewind
        | C::LayerRefresh
        | C::LayerLand
        | C::PaletteInput
        | C::PaletteRun
        | C::PaletteClose
        | C::PaletteBrowser
        | C::PaletteCandidate(_)) => work::click(state, fx, c),
        C::Splitter(_)
        | C::Composer(_)
        | C::FolderPathInput
        | C::SessionNameInput
        | C::CommandChatInput
        | C::ToastDismiss(_) => {
            if let C::ToastDismiss(id) = control {
                state.toasts.retain(|toast| toast.id != id);
            }
        }
        C::ApprovalAnchor => {}
        C::ApprovalJump => run(state, CommandId::FocusApproval, fx),
        C::ApprovalPattern(bit) => {
            if let Some(card) = state.card()
                && (bit as usize) < card.patterns.len()
                && state.approval.remember.is_some()
                && !state.approval.sent
            {
                state.approval.chosen ^= 1 << bit;
            }
        }
        C::ApprovalOnce => {
            let decision = state
                .approval
                .remember
                .filter(|_| state.approval.options)
                .map_or(Decision::Once, |scope| {
                    Decision::Remember(scope, state.approval.chosen)
                });
            approve(state, fx, decision);
        }
        C::ApprovalOptions => {
            if state.card().is_some_and(|card| !card.patterns.is_empty()) {
                state.approval.options ^= true;
            }
        }
        C::ApprovalReviewed(nonce) => {
            if state.card().is_some_and(|c| c.nonce == nonce)
                && !state.approval.reviewed
                && !busy(state, |t| matches!(t, RequestTag::Reviewed(_)))
            {
                request(
                    state,
                    fx,
                    RequestTag::Reviewed(nonce.clone()),
                    GuiOp::Reviewed { nonce },
                );
            }
        }
        C::ApprovalDeny => approve(state, fx, Decision::Deny),
        C::ApprovalRemember(scope) => remember(state, fx, scope),
        C::ProjectName => push_overlay(state, fx, OverlayKind::OpenFolder),
        C::ListOlder => {
            if let Some(before) = state.list.next {
                state.list.before = Some(before);
                state.list.stale = true;
            }
        }
        C::ListNewest => {
            state.list.before = None;
            state.list.stale = true;
        }
        C::SessionRow(head) => resume(state, fx, head),
        C::SessionTab(index) => switch_tab(state, fx, index),
        C::FooterFolder => {
            if !super::select::folder_locked(state) {
                push_overlay(state, fx, OverlayKind::OpenFolder);
            }
        }
        C::ListView(archived) => {
            if state.list.archived != archived {
                state.list = SessionList {
                    archived,
                    stale: true,
                    ..SessionList::default()
                };
            }
        }
        C::SessionRename(head) => rename_start(state, fx, head),
        C::SessionNameSave => rename_save(state, fx),
        C::SessionNameCancel => state.list.renaming = None,
        C::SessionArchive(head) => {
            if switchable(state) {
                list_op(state, fx, GuiOp::Archive { head });
            }
        }
        C::SessionUnarchive(head) => {
            list_op(state, fx, GuiOp::Unarchive { head });
        }
        C::SessionDelete(head) => delete_session(state, fx, head),
        C::NewSession => open_new_session(state, fx),
        C::OpenSettings => push_overlay(state, fx, OverlayKind::Settings),
        C::Send(key) => {
            if state.active() == Some(&key) {
                send(state, fx, false);
            }
        }
        C::Stop(_) => cancel(state, fx),
        C::ModelChip(_) => {
            if overlay_open(state, OverlayKind::ModelPicker) {
                pop_overlay(state, fx);
            } else {
                push_overlay(state, fx, OverlayKind::ModelPicker);
            }
        }
        C::OlderRows(key) => {
            if let Some(slice) = state.sessions.get_mut(&key) {
                let _ = slice.history.older();
            }
        }
        C::LatestRows(key) => {
            if let Some(slice) = state.sessions.get_mut(&key) {
                let _ = slice.history.latest();
            }
        }
        C::ViewerOpen { session, entry } => {
            if state.active() == Some(&session)
                && let Some(slice) = state.sessions.get_mut(&session)
            {
                slice.history.open(entry);
                slice.sidebar.closed = false;
                state.rev.session += 1;
            }
        }
        C::ViewerClose(session) => {
            if let Some(slice) = state.sessions.get_mut(&session) {
                slice.history.viewer = None;
                slice.sidebar.closed = true;
                state.rev.session += 1;
            }
        }
        C::RowNext { session, entry } => {
            if state.active() == Some(&session)
                && let Some(slice) = state.sessions.get_mut(&session)
                && slice
                    .history
                    .viewer
                    .as_ref()
                    .is_some_and(|v| v.entry == entry)
            {
                let _ = slice.history.more();
            }
        }
        // settings
        C::SettingsNav { page, ext } => settings_select(state, page, ext),
        C::License(at) => state.settings.license = at,
        C::SettingsExtMore => {
            if state.settings.ext_more
                && !busy(state, |tag| {
                    matches!(tag, RequestTag::Settings(_) | RequestTag::Extensions)
                })
            {
                request(
                    state,
                    fx,
                    RequestTag::Extensions,
                    GuiOp::Settings {
                        kind: SettingsKind::Extension,
                        from: state.settings.ext_next,
                        max: 16,
                    },
                );
            }
        }
        C::SettingsClose | C::FolderCancel | C::NewSessionCancel => pop_overlay(state, fx),
        c @ (C::ProviderPick(_)
        | C::ProviderPage(_)
        | C::ProviderSecret(_)
        | C::KeyInput
        | C::KeyCancel
        | C::ProviderRemove(_)
        | C::ModelSwitch { .. }
        | C::ModelsRefresh
        | C::ModelsOlder
        | C::ModelsPage(_)
        | C::ModelFilterInput
        | C::ModelProbe(_)
        | C::CustomModelInput
        | C::CustomModelEnable
        | C::ProviderAdd
        | C::AddSearchInput
        | C::CatalogPick(_)
        | C::CatalogPage(_)
        | C::AddBack
        | C::AddUrlInput
        | C::AddKeyless
        | C::AddConfirm
        | C::PickerRow(_)
        | C::PickerPage(_)
        | C::PickerClose
        | C::PickerManage
        | C::PickerAdd) => models::click(state, fx, c),
        C::ExtensionSwitch { name, enabled } => native(
            state,
            fx,
            RequestTag::Extension(name.clone()),
            GuiOp::SetExtension { name, enabled },
        ),
        C::PluginSwitch { name, enabled } => {
            state.settings.plugin_error = None;
            native(
                state,
                fx,
                RequestTag::Plugin { install: false },
                GuiOp::SetPlugin { name, enabled },
            );
        }
        // Removing asks once more; the second press sends it.
        C::PluginRemove(name) => {
            if state.settings.plugin_removing.as_deref() != Some(name.as_str()) {
                state.settings.plugin_removing = Some(name);
            } else {
                native(
                    state,
                    fx,
                    RequestTag::Plugin { install: false },
                    GuiOp::RemovePlugin { name },
                );
            }
        }
        C::PluginInstall => {
            let s = &state.settings;
            let source = s.plugin_source.text.trim().to_owned();
            let name = s.plugin_name.text.trim().to_owned();
            if source.is_empty()
                || [FieldId::PluginSource, FieldId::PluginName]
                    .iter()
                    .any(|f| state.invalid_fields.contains(f))
            {
                return;
            }
            state.settings.plugin_error = None;
            native(
                state,
                fx,
                RequestTag::Plugin { install: true },
                GuiOp::InstallPlugin {
                    source,
                    name: (!name.is_empty()).then_some(name),
                },
            );
        }
        C::PluginPage(direction) => {
            if let Some(page) = &state.settings.plugins
                && !busy(state, dialog_read)
            {
                let from = match direction {
                    Direction::Next => page.next,
                    Direction::Prev => page.from.saturating_sub(16),
                };
                plugin_read(state, fx, from);
            }
        }
        C::PluginSourceInput | C::PluginNameInput => {}
        C::ConfigChoice { key, index } => native(
            state,
            fx,
            RequestTag::SetConfig,
            GuiOp::SetConfig { key, choice: index },
        ),
        // A saved permission is named by its place in the page this state holds, never by page-supplied text.
        C::PermissionRemove(index) => {
            if let Some(entry) = state
                .settings
                .permissions
                .as_ref()
                .and_then(|page| page.entries.get(index))
                .map(SavedEntry::permission)
            {
                native(
                    state,
                    fx,
                    RequestTag::PermissionRemove,
                    GuiOp::RemovePermission { entry },
                );
            }
        }
        C::SafeActions(enabled) => {
            state.settings.safe_blocked = false;
            native(
                state,
                fx,
                RequestTag::SafeActions(enabled),
                GuiOp::SafeActions { enabled },
            );
        }
        C::PermissionsPage(direction) => {
            let s = &mut state.settings;
            let Some(page) = s.permissions.as_ref() else {
                return;
            };
            s.perm_from = match direction {
                Direction::Prev => page.from.saturating_sub(16),
                Direction::Next if page.more => page.next,
                Direction::Next => return,
            };
            s.need.permissions = true;
        }
        C::ThemeChoice(theme) => {
            state.prefs.theme = theme;
            pref_changed(state, fx);
        }
        C::LanguageChoice(choice) => {
            state.prefs.language = choice;
            pref_changed(state, fx);
        }
        C::TextSize(size) => {
            state.prefs.text_size = size;
            state.layout = layout::resize(&state.layout, state.layout.bounds, size as f64 / 1000.);
            state.rev.layout += 1;
            pref_changed(state, fx);
        }
        C::MotionChoice(motion) => {
            state.prefs.motion = motion;
            pref_changed(state, fx);
        }
        C::LayoutRegister => {
            state.layout = layout::register_initial(&state.layout);
            fx.persist = true;
            state.rev.layout += 1;
        }
        C::LayoutInitial => {
            state.layout = layout::to_initial(&state.layout, &view_decls());
            layout_changed(state, fx);
        }
        C::LayoutDefault => {
            let d = layout::product_default(state.layout.bounds);
            state.layout = Desktop {
                root: d.root,
                ..state.layout.clone()
            };
            layout_changed(state, fx);
        }
        C::WindowSwitch(contrib) => toggle_window(state, fx, contrib),
        // dialogs
        C::FolderBrowse => {
            if state.browse && !native_busy(state) {
                request(state, fx, RequestTag::PickFolder, GuiOp::PickFolder);
            }
        }
        C::FolderRecent(index) => {
            if let Some(path) = state.prefs.recent.get(index) {
                state.folder = Draft {
                    text: Rc::new(super::select::display_path(path)),
                    version: state.folder.version + 1,
                    restored: None,
                };
            }
        }
        C::FolderOpen => {
            let path = state.folder.text.trim().to_owned();
            if !path.is_empty() && !busy(state, |tag| matches!(tag, RequestTag::OpenWorkspace)) {
                request(
                    state,
                    fx,
                    RequestTag::OpenWorkspace,
                    GuiOp::OpenWorkspace { path },
                );
            }
        }
        C::NewSessionStart => {
            pop_overlay(state, fx);
            new_session(state, fx);
        }
        // command
        C::CommandRoot => {
            focus_to(
                state,
                fx,
                FocusTarget {
                    region: Region::TopBar,
                    key: ControlId::CommandChatInput,
                },
            );
        }
        C::CommandDismiss(id) => {
            state.command.recent.remove(&id);
        }
        C::CommandCard(id) => {
            if !state
                .command
                .snapshot
                .as_ref()
                .is_some_and(|s| s.sessions.iter().any(|s| s.id == id))
            {
                return;
            }
            // Bubble ids are stable conversation names (`state::stable_ids`): the current
            // conversation is only selected; a tab resumes its own latest head, a saved leaf its head.
            let root = id.split('/').next().unwrap_or(&id);
            let facts = &state.host.facts;
            let current = [&facts.session, &facts.runtime_session]
                .into_iter()
                .any(|key| key.as_ref().is_some_and(|key| key.as_str() == root));
            if !current {
                let Some(head) = state
                    .tabs
                    .list
                    .iter()
                    .find(|tab| tab.key.as_ref().is_some_and(|key| key.as_str() == root))
                    .map_or_else(
                        || {
                            root.strip_prefix("log:")
                                .and_then(|v| v.parse::<u64>().ok())
                        },
                        |tab| tab.head,
                    )
                else {
                    return;
                };
                if !switchable(state)
                    || !request(state, fx, RequestTag::Resume(head), GuiOp::Resume { head })
                {
                    return;
                }
            }
            state.command.recent.remove(&id);
            state.command.selected = Some(id);
            if !session_visible(state) {
                toggle_window(state, fx, ContribId("gui.session"));
            }
            if state.card().is_some() {
                focus_to(
                    state,
                    fx,
                    FocusTarget {
                        region: Region::TopBar,
                        key: ControlId::ApprovalAnchor,
                    },
                );
            }
        }

        C::CommandChatSend => command_chat_send(state, fx),
        C::CommandBuilder(name) => state.command.builder = Some(name),
        C::CommandStart => {
            let draft = state.command.chat.clone();
            let builder = chosen_builder(state);
            if let Some(builder) = builder
                && !draft.text.trim().is_empty()
                && !busy(state, |tag| matches!(tag, RequestTag::CommandStart(_)))
            {
                request(
                    state,
                    fx,
                    RequestTag::CommandStart(draft.version),
                    GuiOp::CommandStart {
                        builder,
                        text: (*draft.text).clone(),
                    },
                );
            }
        }
    }
}
/// The Command chat's send: the button and the composer keys (D-GKEY31) share it.
fn command_chat_send(state: &mut AppState, fx: &mut Fx) {
    let draft = state.command.chat.clone();
    if let Some(empty) = work::draft_command(state, fx, &draft) {
        state.command.chat = empty;
        work::palette_run(state, fx);
        return;
    }
    if !draft.text.trim().is_empty() && state.command.snapshot.is_none() {
        // Never a silent no-op (D-CMDTURN31): say why Command cannot take the line.
        let code = if state.host.workspace.is_some() {
            ErrorCode::OrchestratorUnavailable
        } else {
            ErrorCode::NoWorkspace
        };
        host_error(state, fx.now, &HostError::new(code, ""));
    } else if !draft.text.trim().is_empty()
        && !state.command.snapshot.as_ref().is_some_and(|s| s.busy)
        && !busy(state, |tag| matches!(tag, RequestTag::CommandChat(_)))
    {
        request(
            state,
            fx,
            RequestTag::CommandChat(draft.version),
            GuiOp::CommandChat {
                text: (*draft.text).clone(),
            },
        );
    }
}
/// The builder the Start button uses: the person's choice if still approved, else the first.
pub(crate) fn chosen_builder(state: &AppState) -> Option<String> {
    let snapshot = state.command.snapshot.as_ref()?;
    state
        .command
        .builder
        .clone()
        .filter(|name| snapshot.builders.contains(name))
        .or_else(|| snapshot.builders.first().cloned())
}

fn pref_changed(state: &mut AppState, fx: &mut Fx) {
    state.rev.prefs += 1;
    fx.persist = true;
}
fn layout_changed(state: &mut AppState, fx: &mut Fx) {
    state.rev.layout += 1;
    state.rev.session += 1;
    fx.persist = true;
}
fn native(state: &mut AppState, fx: &mut Fx, tag: RequestTag, op: GuiOp) {
    if native_busy(state) {
        return;
    }
    request(state, fx, tag, op);
}
fn session_view() -> ViewRef {
    ViewRef {
        contrib: ContribId("gui.session"),
        key: None,
    }
}
fn session_visible(state: &AppState) -> bool {
    state
        .layout
        .views()
        .iter()
        .any(|view| view.contrib == session_view().contrib)
}
fn pane_shown(state: &AppState, contrib: &str) -> bool {
    state
        .layout
        .views()
        .iter()
        .any(|view| view.contrib.0 == contrib)
}

// ---------------------------------------------------------------- layout

/// The active view of a pane of the current layout.
/// The project window is fixed (R8): it is never dragged, and no move of another window may shift
/// its left/top edge or its height (its width may follow a splitter).
pub(crate) fn is_fixed(state: &AppState, pane: PaneId) -> bool {
    pane_view(state, pane).is_some_and(|view| view.contrib.0 == "gui.project")
}
/// Where `pane` would go on `zone` of `target`, when that changes the layout and keeps the project
/// window fixed (structurally, so a zero-size desktop cannot let a move through).
pub(crate) fn docked(
    state: &AppState,
    pane: PaneId,
    target: PaneId,
    zone: Zone,
) -> Option<layout::Desktop> {
    if is_fixed(state, pane) {
        return None;
    }
    let (view, reg) = (pane_view(state, pane)?, view_decls());
    let held = layout::project_side(&state.layout.root);
    let keeps = |next: &layout::Desktop| held.is_some() && layout::project_side(&next.root) == held;
    let raw = layout::dock(&state.layout, &reg, &view, target, zone)
        .ok()
        .filter(keeps);
    match (raw, zone) {
        (None, Zone::Edge(side)) => {
            layout::dock_beside_project(&state.layout, &reg, &view, side).ok()
        }
        (next, _) => next,
    }
    .filter(|next| *next != state.layout && keeps(next))
}
pub(crate) fn pane_view(state: &AppState, pane: PaneId) -> Option<ViewRef> {
    layout::rects(&state.layout, &view_decls())
        .panes
        .into_iter()
        .find(|geom| geom.id == pane)
        .and_then(|geom| geom.tabs.get(geom.active).cloned())
}
fn close_pane(state: &mut AppState, fx: &mut Fx, pane: PaneId) {
    let Some(view) = pane_view(state, pane) else {
        return;
    };
    if let Ok(next) = layout::close(&state.layout, &view_decls(), &view) {
        state.layout = next;
        layout_changed(state, fx);
    }
}
/// The pane-header menu: the single-pointer alternative to dragging (WCAG 2.5.7). Moves go to a
/// desktop edge, so every item is one click; moves need a second pane.
pub(crate) fn menu_commands(state: &AppState, pane: PaneId) -> Vec<CommandId> {
    let reg = view_decls();
    let panes = layout::rects(&state.layout, &reg).panes;
    let mut out = Vec::new();
    if panes.len() > 1 {
        out.extend(
            [Side::Left, Side::Right, Side::Top, Side::Bottom]
                .into_iter()
                .filter(|&to| docked(state, pane, pane, Zone::Edge(to)).is_some())
                .map(|to| CommandId::MovePane { pane, to }),
        );
    }
    if pane_view(state, pane).is_some_and(|view| {
        reg.iter()
            .any(|decl| decl.id == view.contrib && decl.closable)
    }) {
        out.push(CommandId::ClosePane(pane));
    }
    out
}
fn toggle_pane_menu(state: &mut AppState, fx: &mut Fx, pane: PaneId) {
    state.rev.layout += 1;
    if state.pane_menu.take() == Some(pane) {
        return;
    }
    state.pane_menu = Some(pane);
    if let Some(command) = menu_commands(state, pane).first().copied() {
        focus_to(
            state,
            fx,
            FocusTarget {
                region: Region::TopBar,
                key: ControlId::PaneMenuItem { pane, command },
            },
        );
    }
}
fn move_pane(state: &mut AppState, fx: &mut Fx, pane: PaneId, to: Side) {
    match docked(state, pane, pane, Zone::Edge(to)) {
        Some(next) => {
            state.layout = next;
            layout_changed(state, fx);
        }
        None => toast(state, fx.now, Severity::Warn, bt::LAYOUT_REFUSED, None),
    }
}
fn toggle_window(state: &mut AppState, fx: &mut Fx, contrib: ContribId) {
    let view = ViewRef { contrib, key: None };
    let reg = view_decls();
    let result = if state.layout.views().contains(&view) {
        layout::close(&state.layout, &reg, &view)
    } else {
        layout::open(&state.layout, &reg, &view)
    };
    match result {
        Ok(next) => {
            state.layout = next;
            layout_changed(state, fx);
        }
        Err(_) => toast(state, fx.now, Severity::Warn, bt::LAYOUT_REFUSED, None),
    }
}
fn pointer_event(state: &mut AppState, fx: &mut Fx, pointer: Pointer) {
    let reg = view_decls();
    match pointer.phase {
        PointerPhase::Down => {
            // Every Down retires a drag that never saw its Up, also a Down that starts nothing.
            if state.drag.take().is_some() {
                state.rev.layout += 1;
            }
            if !state.overlays.is_empty()
                || matches!(pointer.handle,DragHandle::Pane(pane) if is_fixed(state,pane))
            {
                return;
            }
            state.pane_menu = None;
            // A bubble remembers where it was grabbed, in graph coordinates (the page reports
            // pointer positions inside the zoomed graph in unzoomed px, D-GDRAG31).
            if let DragHandle::Bubble(id) = &pointer.handle {
                let g = crate::screens::command::geometry(&crate::app::select::command(state));
                let Some(at) = g.graph.iter().position(|n| &n.id == id) else {
                    return;
                };
                let (c, p) = (g.centres[at], graph_point(&pointer, g.min));
                state.command.grab = Some((
                    [c[0] - p[0], c[1] - p[1]],
                    state.command.pins.get(id).copied(),
                ));
            }
            state.drag = Some(DragState {
                active: matches!(pointer.handle, DragHandle::Split(_)),
                handle: pointer.handle,
                start: (pointer.x, pointer.y),
                over: None,
            });
            state.rev.layout += 1;
        }
        PointerPhase::Move => {
            let Some(mut drag) = state.drag.clone() else {
                return;
            };
            match &drag.handle {
                DragHandle::Split(path) => {
                    let l = layout::rects(&state.layout, &reg);
                    if let Some(split) = l.splits.iter().find(|split| &split.path == path) {
                        let (at, start, len) = match split.axis {
                            layout::Axis::X => (pointer.x, split.rect.x, split.rect.w),
                            layout::Axis::Y => (pointer.y, split.rect.y, split.rect.h),
                        };
                        let px = at - (start - split.value) - len / 2.;
                        if let Ok(next) = layout::set_split(&state.layout, &reg, path, px)
                            && next != state.layout
                        {
                            state.layout = next;
                            state.rev.layout += 1;
                        }
                    }
                }
                DragHandle::SessionTab(_) => {
                    if !drag.active
                        && (pointer.x - drag.start.0).hypot(pointer.y - drag.start.1) >= 5.
                    {
                        drag.active = true;
                        state.drag = Some(drag);
                        state.rev.layout += 1;
                    }
                }
                DragHandle::Bubble(id) => {
                    if !drag.active
                        && (pointer.x - drag.start.0).hypot(pointer.y - drag.start.1) >= 5.
                    {
                        drag.active = true;
                        state.drag = Some(drag.clone());
                    }
                    if drag.active
                        && let Some((grab, _)) = state.command.grab
                    {
                        let g =
                            crate::screens::command::geometry(&crate::app::select::command(state));
                        let p = graph_point(&pointer, g.min);
                        let at = [p[0] + grab[0], p[1] + grab[1]];
                        if at.iter().all(|v| v.is_finite()) {
                            state.command.pins.insert(id.clone(), at);
                        }
                    }
                }
                DragHandle::Pane(pane) => {
                    if !drag.active
                        && (pointer.x - drag.start.0).hypot(pointer.y - drag.start.1) >= 5.
                    {
                        drag.active = true;
                    }
                    drag.over = if drag.active {
                        layout::hit(&state.layout, &reg, pointer.x, pointer.y, Some(*pane))
                            .filter(|&(target, zone)| docked(state, *pane, target, zone).is_some())
                    } else {
                        None
                    };
                    if state.drag.as_ref() != Some(&drag) {
                        state.drag = Some(drag);
                        state.rev.layout += 1;
                    }
                }
            }
        }
        PointerPhase::Up => {
            let Some(drag) = state.drag.take() else {
                return;
            };
            state.rev.layout += 1;
            match drag.handle {
                DragHandle::Split(_) => fx.persist = true,
                // The pin stays: the bubble keeps the place it was dropped on.
                DragHandle::Bubble(_) => state.command.grab = None,
                // A tab dropped on another tab takes its place; the order is saved.
                DragHandle::SessionTab(from) => {
                    if drag.active
                        && let Some(DragHandle::SessionTab(to)) = pointer.over
                        && state.tabs.reorder(from, to)
                    {
                        fx.persist = true;
                        state.rev.layout += 1;
                    }
                }
                DragHandle::Pane(pane) => {
                    if drag.active
                        && let Some((target, zone)) = drag.over
                        && !(target == pane && zone == Zone::Center)
                        && let Some(next) = docked(state, pane, target, zone)
                    {
                        state.layout = next;
                        layout_changed(state, fx);
                    }
                }
            }
        }
        PointerPhase::Cancel => {
            if let Some(drag) = state.drag.take() {
                // A cancelled bubble drag (Escape, lost capture) puts the bubble back.
                if let (DragHandle::Bubble(id), Some((_, before))) =
                    (&drag.handle, state.command.grab.take())
                {
                    match before {
                        Some(at) => state.command.pins.insert(id.clone(), at),
                        None => state.command.pins.remove(id),
                    };
                }
                state.rev.layout += 1;
            }
        }
    }
}
/// A bubble pointer position (graph-local unzoomed px from the drawn graph's corner) in graph coordinates.
fn graph_point(pointer: &Pointer, min: [f32; 2]) -> [f32; 2] {
    [pointer.x as f32 + min[0], pointer.y as f32 + min[1]]
}

// ---------------------------------------------------------------- commands

fn run(state: &mut AppState, command: CommandId, fx: &mut Fx) {
    match command {
        // Enter and Ctrl+Enter send from either composer (the Command chat queues while it runs).
        CommandId::Send | CommandId::Steer if super::keymap::command_chat_focused(state) => {
            command_chat_send(state, fx)
        }
        CommandId::Send => send(state, fx, false),
        CommandId::Steer => send(state, fx, true),
        CommandId::Stop => cancel(state, fx),
        CommandId::CloseOverlay => pop_overlay(state, fx),
        CommandId::OpenSettings => push_overlay(state, fx, OverlayKind::Settings),
        CommandId::OpenFolder => push_overlay(state, fx, OverlayKind::OpenFolder),
        CommandId::NewSession => open_new_session(state, fx),
        CommandId::NewTab => {
            if switchable(state) {
                new_session(state, fx);
            } else if !switch_in_flight(state) {
                toast(state, fx.now, Severity::Warn, bt::TAB_BLOCKED, None);
            }
        }
        CommandId::CloseTab => close_tab(state, fx),
        CommandId::NextTab => next_tab(state, fx),
        CommandId::PrevTab => prev_tab(state, fx),
        CommandId::OpenPalette => push_overlay(state, fx, OverlayKind::Palette),
        CommandId::RunPalette => work::palette_run(state, fx),
        CommandId::DragCancel => {
            if state.drag.take().is_some() | state.pane_menu.take().is_some() {
                state.rev.layout += 1;
            }
        }
        CommandId::MovePane { pane, to } => move_pane(state, fx, pane, to),
        CommandId::ClosePane(pane) => close_pane(state, fx, pane),
        CommandId::RenameSave => rename_save(state, fx),
        CommandId::RenameCancel => state.list.renaming = None,
        CommandId::ApproveOnce => click(state, fx, ControlId::ApprovalOnce),
        CommandId::ApproveOptions => click(state, fx, ControlId::ApprovalOptions),
        CommandId::ApproveDeny => click(state, fx, ControlId::ApprovalDeny),
        CommandId::FocusApproval => focus_to(
            state,
            fx,
            FocusTarget {
                region: Region::TopBar,
                key: ControlId::ApprovalAnchor,
            },
        ),
        CommandId::Split(key) => {
            if let Some(FocusTarget {
                key: ControlId::Splitter(path),
                ..
            }) = state.focus.clone()
                && let Ok(next) = layout::step_split(&state.layout, &view_decls(), &path, key)
                && next != state.layout
            {
                state.layout = next;
                layout_changed(state, fx);
            }
        }
    }
}

// ---------------------------------------------------------------- the inline approval card

/// "Allow for this session" / "Always allow in this project" / "Always allow everywhere": the first press
/// opens the preview of the offered candidates (a single one is already chosen), the next one with a
/// choice sends it. The Host admits only offered bits and the Approver child signs them.
fn remember(state: &mut AppState, fx: &mut Fx, scope: Remember) {
    let Some(offered) = state.card().map(|card| card.patterns.len()) else {
        return;
    };
    if !state.approval_ready() || offered == 0 {
        return;
    }
    state.approval.options = true;
    state.approval.remember = Some(scope);
    if offered == 1 {
        state.approval.chosen = 1;
    }
    let _ = fx;
}
/// The card's answers: only for the front request the Host published, after the card armed, once.
fn approve(state: &mut AppState, fx: &mut Fx, decision: Decision) {
    if !state.approval_ready() {
        eprintln!("GUI approval input refused: card is not armed or already answered");
        return;
    }
    if matches!(decision, Decision::Remember(_, 0)) {
        return;
    }
    let Some(card) = state.card() else { return };
    if decision != Decision::Deny && card.card.full_view && !state.approval.reviewed {
        return;
    }
    let nonce = card.nonce.clone();
    if request(
        state,
        fx,
        RequestTag::Approve,
        GuiOp::Approve { nonce, decision },
    ) {
        state.approval.sent = true;
    }
}
/// A new front request starts a fresh card: nothing is carried over from the previous one.
fn approval_front(state: &mut AppState, now: Instant) {
    let nonce = state
        .host
        .facts
        .approval
        .as_ref()
        .map(|card| card.nonce.clone());
    if state.approval.nonce != nonce {
        state.approval = ApprovalUi {
            since: nonce.as_ref().map(|_| now),
            nonce,
            ..ApprovalUi::default()
        };
    }
}

// ---------------------------------------------------------------- composer

/// Spec `gui.md:79`: a non-empty draft of a conversation that has no Log head is not lost by a
/// session switch; a project switch stores it through the Shell before retiring the project.
pub(crate) fn live_draft(state: &AppState) -> bool {
    state.host.facts.head.is_none()
        && state
            .active()
            .and_then(|key| state.composers.get(key))
            .is_some_and(|draft| !draft.text.trim().is_empty())
}
fn switch_in_flight(state: &AppState) -> bool {
    busy(state, |tag| {
        matches!(tag, RequestTag::NewSession | RequestTag::Resume(_))
    })
}
/// The one admission rule for every conversation switch (Resume, New, a forest move, an archived
/// current row): idle Host, no held live draft, no other switch.
fn switchable(state: &AppState) -> bool {
    state.host.ready
        && !state.host.facts.running
        && state.host.facts.queue == 0
        && !live_draft(state)
        && !busy(state, |tag| {
            matches!(
                tag,
                RequestTag::NewSession | RequestTag::Resume(_) | RequestTag::Send { .. }
            )
        })
}
/// How long an unconfirmed send stays dimmed once the Host is idle and has queued nothing.
const SENDING_GRACE: Duration = Duration::from_secs(20);
fn send(state: &mut AppState, fx: &mut Fx, steer: bool) {
    let Some(key) = state.active().cloned() else {
        return;
    };
    if state.invalid_fields.contains(&FieldId::Draft(key.clone())) {
        return;
    }
    let Some(draft) = state.composers.get(&key).cloned() else {
        return;
    };
    if work::composer_command(state, fx, &key) {
        return;
    }
    if draft.text.trim().is_empty()
        || !state.host.ready
        || busy(state, |tag| matches!(tag, RequestTag::Send { .. }))
        || busy(state, |tag| {
            matches!(tag, RequestTag::NewSession | RequestTag::Resume(_))
        })
    {
        return;
    }
    let head = state.host.facts.head;
    let sent = request(
        state,
        fx,
        RequestTag::Send {
            session: key.clone(),
            version: draft.version,
        },
        GuiOp::Send {
            text: (*draft.text).clone(),
            steer,
        },
    );
    if sent {
        // R10 optimistic send: the text leaves the composer at once and shows dimmed in the history;
        // the receipt confirms it, a failure puts it back.
        state.sending = Some(Sending {
            key: key.clone(),
            text: draft.text.clone(),
            head,
            at: fx.now,
        });
        state.host.run_started.get_or_insert(fx.now);
        state.composers.insert(
            key,
            Draft {
                text: Rc::new(String::new()),
                version: draft.version + 1,
                restored: None,
            },
        );
        state.rev.session += 1;
        fx.persist = true;
    }
}
/// A failed send gives its text back to the composer, ahead of anything typed since.
fn unsend(state: &mut AppState, fx: &mut Fx, session: &SessionKey) {
    let Some(sending) = state.sending.take_if(|s| &s.key == session) else {
        return;
    };
    let draft = state.composers.entry(session.clone()).or_default();
    let text = if draft.text.is_empty() {
        (*sending.text).clone()
    } else {
        format!("{}\n{}", sending.text, draft.text)
    };
    *draft = Draft {
        text: Rc::new(text),
        version: draft.version + 1,
        restored: None,
    };
    if !state.host.facts.running {
        state.host.run_started = None;
    }
    state.rev.session += 1;
    fx.persist = true;
}
/// The settled state after every action: a sent message the Log now holds, a run that ended and the
/// streamed reply whose final row has its text.
fn settle(state: &mut AppState, now: Instant) {
    let in_flight = busy(state, |tag| matches!(tag, RequestTag::Send { .. }));
    let running = state.host.facts.running;
    if let Some(sending) = &state.sending
        && !in_flight
    {
        let history = state
            .sessions
            .get(&sending.key)
            .or_else(|| state.shown_owner().and_then(|key| state.sessions.get(&key)))
            .map(|slice| &slice.history);
        let after = |id: u64| sending.head.is_none_or(|head| id > head);
        let confirmed = history.is_some_and(|h| {
            h.rows
                .iter()
                .any(|r| r.kind == RowKind::User && after(r.id))
                || (h.cursor == h.head && h.head.is_some_and(after))
        });
        let stale = !running
            && state.host.facts.queued_inputs == 0
            && now.saturating_duration_since(sending.at) >= SENDING_GRACE;
        if confirmed || stale {
            state.sending = None;
            state.rev.session += 1;
        }
    }
    if state.prior.is_some() {
        let loaded = state
            .active()
            .and_then(|key| state.sessions.get(key))
            .is_some_and(|slice| !slice.history.rows.is_empty() && slice.history.settled());
        // No head: the new conversation is truly empty, nothing will load.
        let empty = state.active().is_some() && state.host.facts.head.is_none();
        if loaded || empty {
            state.prior = None;
            state.rev.session += 1;
            state.rev.desk_host += 1;
        }
    }
    if state.host.run_started.is_some() && !running && !in_flight && state.sending.is_none() {
        state.host.run_started = None;
        state.rev.session += 1;
    }
    if let Some(partial) = &state.host.last_partial {
        let history = state.sessions.get(&partial.key).map(|slice| &slice.history);
        let newest = history.and_then(|h| {
            h.rows.iter().rev().find(|r| {
                r.kind == RowKind::Assistant && partial.head.is_none_or(|head| r.id > head)
            })
        });
        let done = match (newest, history) {
            (Some(row), _) => !row.body || row.text.is_some(),
            (None, Some(h)) => !running && h.cursor == h.head && h.head != partial.head,
            (None, None) => true,
        };
        if done {
            state.host.last_partial = None;
            state.rev.session += 1;
        }
    }
}
fn cancel(state: &mut AppState, fx: &mut Fx) {
    if state.host.ready && !busy(state, |tag| matches!(tag, RequestTag::Cancel)) {
        request(state, fx, RequestTag::Cancel, GuiOp::Cancel);
    }
}
/// Opens at once; the dialog only appears when something would be lost or the Host cannot switch
/// (a held draft, a run, no project), where it explains why.
fn open_new_session(state: &mut AppState, fx: &mut Fx) {
    if switchable(state) && state.host.workspace.is_some() {
        state.focus_composer_next = true;
        new_session(state, fx);
    } else {
        push_overlay(state, fx, OverlayKind::NewSession);
    }
}
fn new_session(state: &mut AppState, fx: &mut Fx) {
    if !switchable(state) {
        return;
    }
    request(state, fx, RequestTag::NewSession, GuiOp::New);
}
// ---------------------------------------------------------------- session tabs (R8)

fn tabs_after_facts(state: &mut AppState, fx: &mut Fx) {
    let (before, saved) = (state.tabs.list.clone(), state.tabs.heads());
    state
        .tabs
        .observe(state.host.facts.session.as_ref(), state.host.facts.head);
    if state.tabs.heads() != saved {
        fx.persist = true;
    }
    if state.tabs.list != before {
        state.rev.layout += 1;
    }
    if !state.host.facts.running
        && let Some(closing) = state.tabs.closing.take()
        && state.active() == Some(&closing)
    {
        close_tab(state, fx);
    }
}
fn switch_tab(state: &mut AppState, fx: &mut Fx, index: usize) {
    let Some(tab) = state.tabs.list.get(index).cloned() else {
        return;
    };
    if let Some(key) = tab.key.clone()
        && Some(&key) == state.active()
    {
        // Already shown: the person is typing here next, not on the tab button.
        focus_to(
            state,
            fx,
            FocusTarget {
                region: Region::TopBar,
                key: ControlId::Composer(key),
            },
        );
        return;
    }
    let Some(head) = tab.head else {
        state.tabs.list.remove(index);
        state.rev.layout += 1;
        return;
    };
    if !switchable(state) {
        // A switch already in flight is not "running or unsent": that click is simply too early.
        if !switch_in_flight(state) {
            toast(state, fx.now, Severity::Warn, bt::TAB_BLOCKED, None);
        }
        return;
    }
    if request(state, fx, RequestTag::Resume(head), GuiOp::Resume { head }) {
        state.focus_composer_next = true;
    }
}
/// Ctrl+Tab: the next session tab, wrapping to the first after the last. With no overlay and at
/// least two tabs; one or no tabs is a safe no-op (the same path as clicking a tab).
fn next_tab(state: &mut AppState, fx: &mut Fx) {
    if !state.overlays.is_empty() {
        return;
    }
    let len = state.tabs.list.len();
    if len <= 1 {
        return;
    }
    let Some(current) = state.tabs.index(state.active()) else {
        return;
    };
    switch_tab(state, fx, (current + 1) % len);
}
/// Ctrl+Shift+Tab: the previous session tab, wrapping to the last before the first.
fn prev_tab(state: &mut AppState, fx: &mut Fx) {
    if !state.overlays.is_empty() {
        return;
    }
    let len = state.tabs.list.len();
    if len <= 1 {
        return;
    }
    let Some(current) = state.tabs.index(state.active()) else {
        return;
    };
    switch_tab(state, fx, (current + len - 1) % len);
}
/// Ctrl+W: closing a tab keeps the conversation (it stays in the history list). A running or
/// waiting conversation asks first: a second Ctrl+W within 4 s stops it, then the tab closes.
fn close_tab(state: &mut AppState, fx: &mut Fx) {
    let Some(at) = state.tabs.index(state.active()) else {
        return;
    };
    let f = &state.host.facts;
    let busy_now = f.running || f.pending_approvals > 0 || f.approval.is_some();
    if busy_now {
        if state
            .tabs
            .confirm
            .is_some_and(|at| fx.now.duration_since(at) < Duration::from_secs(4))
        {
            state.tabs.confirm = None;
            state.tabs.closing = state.active().cloned();
            cancel(state, fx);
        } else {
            state.tabs.confirm = Some(fx.now);
            toast(state, fx.now, Severity::Warn, bt::TAB_CLOSE_CONFIRM, None);
        }
        return;
    }
    if !switchable(state) {
        toast(state, fx.now, Severity::Warn, bt::TAB_BLOCKED, None);
        return;
    }
    let next = state.tabs.close(at);
    fx.persist = true;
    state.rev.layout += 1;
    match next.and_then(|tab| tab.head) {
        Some(head) => {
            request(state, fx, RequestTag::Resume(head), GuiOp::Resume { head });
        }
        None => new_session(state, fx),
    }
}

/// Switching conversations is a Host operation; drafts reconnect only by their saved head.
fn resume(state: &mut AppState, fx: &mut Fx, head: u64) {
    let Some(row) = state.list.rows.iter().find(|row| row.head == head) else {
        return;
    };
    if row.current || !switchable(state) {
        return;
    }
    request(state, fx, RequestTag::Resume(head), GuiOp::Resume { head });
}

// ---------------------------------------------------------------- the session list

/// Ask for the list again when something that changes it happened (session switched, a run ended,
/// a list operation answered). One request at a time; the Host reads headers only.
fn list_kick(state: &mut AppState, fx: &mut Fx) {
    if !state.list.stale
        || !state.host.ready
        || state.host.workspace.is_none()
        || busy(state, |tag| matches!(tag, RequestTag::Sessions(_)))
    {
        return;
    }
    state.list.stale = false;
    let archived = state.list.archived;
    request(
        state,
        fx,
        RequestTag::Sessions(archived),
        GuiOp::Sessions {
            archived,
            before: state.list.before,
        },
    );
    // The saved tab heads follow their conversations' leaves (rename, archive, cancel move them).
    let heads = state.tabs.stale_heads(state.active());
    if !heads.is_empty() && !busy(state, |tag| matches!(tag, RequestTag::ResolveTabs)) {
        request(
            state,
            fx,
            RequestTag::ResolveTabs,
            GuiOp::ResolveTabs { heads },
        );
    }
}
/// Archive, unarchive and rename change the log, so they wait for an idle Host like switching does.
fn list_op(state: &mut AppState, fx: &mut Fx, op: GuiOp) -> bool {
    let tag = if matches!(&op,GuiOp::Archive{head} if Some(*head)==state.host.facts.head) {
        RequestTag::NewSession
    } else {
        RequestTag::ListOp
    };
    state.host.ready
        && !state.host.facts.running
        && state.host.facts.queue == 0
        && !busy(state, |tag| {
            matches!(
                tag,
                RequestTag::ListOp | RequestTag::NewSession | RequestTag::Resume(_)
            )
        })
        && request(state, fx, tag, op)
}
/// Deleting is a human operation: the Host asks the native Approver, which is the confirmation.
/// The conversation in use cannot be deleted (the Host refuses it too).
fn delete_session(state: &mut AppState, fx: &mut Fx, head: u64) {
    let Some(row) = state.list.rows.iter().find(|row| row.head == head) else {
        return;
    };
    if row.current || state.host.facts.running {
        return;
    }
    native(state, fx, RequestTag::Delete, GuiOp::Delete { head });
}
fn rename_start(state: &mut AppState, fx: &mut Fx, head: u64) {
    let Some(row) = state.list.rows.iter().find(|row| row.head == head) else {
        return;
    };
    let text = Rc::new(row.name.clone().unwrap_or_default());
    state.list.renaming = Some(Renaming {
        head,
        draft: Draft {
            text,
            version: 1,
            restored: None,
        },
    });
    focus_to(
        state,
        fx,
        FocusTarget {
            region: Region::TopBar,
            key: ControlId::SessionNameInput,
        },
    );
}
fn rename_save(state: &mut AppState, fx: &mut Fx) {
    if state.invalid_fields.contains(&FieldId::SessionName) {
        return;
    }
    let Some(renaming) = state.list.renaming.clone() else {
        return;
    };
    let name = renaming.draft.text.trim().to_owned();
    if name.is_empty() {
        return;
    }
    if list_op(
        state,
        fx,
        GuiOp::Rename {
            head: renaming.head,
            name,
        },
    ) {
        state.list.renaming = None;
    }
}
// ---------------------------------------------------------------- history reads

/// Send the next Log read of the active conversation when none is in flight; hidden panes read nothing.
fn drive_reads(state: &mut AppState, fx: &mut Fx) {
    let Some(key) = state.active().cloned() else {
        return;
    };
    let closed = !session_visible(state);
    let hidden = !state.visible || closed;
    let Some(slice) = state.sessions.get_mut(&key) else {
        return;
    };
    if slice.history.hidden() != hidden {
        let _ = slice.history.visibility(hidden);
        if closed {
            slice.history.drop_text();
        }
    }
    let _ = slice.history.schedule();
    let Some(read) = slice.history.pending() else {
        return;
    };
    let (tag, op) = match read.query {
        Query::Page { cursor } => (
            RequestTag::Page(key.clone()),
            GuiOp::Read {
                cursor,
                max: history::PAGE,
            },
        ),
        Query::Body { entry, offset } => {
            let start = offset.saturating_sub(3);
            (
                RequestTag::Body {
                    session: key.clone(),
                    entry,
                },
                GuiOp::ReadBody {
                    entry,
                    offset: start,
                    max: history::BODY_BYTES + (offset - start) as usize,
                },
            )
        }
    };
    if let Some(id) = alloc(state, tag, fx.now) {
        if let Some(slice) = state.sessions.get_mut(&key) {
            slice.history.sent(read, id);
        }
        fx.out.push(Effect::Host {
            id,
            epoch: state.host.epoch,
            op,
        });
    }
}

// ---------------------------------------------------------------- settings

fn settings_select(state: &mut AppState, page: Page, ext: Option<String>) {
    let s = &mut state.settings;
    s.page = page;
    s.ext = ext;
    s.license = None;
    s.add = None;
    if page.data() == Data::Registry {
        // Already-read registry data is kept: a change invalidates it (`models::changed`).
        s.need.provider |= s.provider.is_none();
        s.need.models |= s.models.is_none();
    }
    s.need.ext |= matches!(page, Page::Extensions | Page::ExtensionEntry) && s.extensions.is_none();
    s.need.plugins |= page == Page::Plugins && s.plugins.is_none();
    s.need.config |= page.data() == Data::Config && s.config.is_none();
    s.need.permissions |= page.data() == Data::Permissions;
}
/// The next Host request the open dialog needs, when none of its requests is in flight.
fn settings_kick(state: &mut AppState, fx: &mut Fx) {
    if !overlay_open(state, OverlayKind::Settings) || busy(state, dialog_read) {
        return;
    }
    if state.settings.page.data() == Data::Registry && models::kick(state, fx) {
        return;
    }
    if std::mem::take(&mut state.settings.need.ext) {
        request(
            state,
            fx,
            RequestTag::Extensions,
            GuiOp::Settings {
                kind: SettingsKind::Extension,
                from: 0,
                max: 16,
            },
        );
        return;
    }
    if state.settings.page == Page::Plugins && std::mem::take(&mut state.settings.need.plugins) {
        let from = state.settings.plugins.as_ref().map_or(0, |page| page.from);
        plugin_read(state, fx, from);
        return;
    }
    if std::mem::take(&mut state.settings.need.config) {
        request(state, fx, RequestTag::ConfigState, GuiOp::ConfigState);
        return;
    }
    if state.settings.page.data() == Data::Permissions
        && std::mem::take(&mut state.settings.need.permissions)
    {
        request(
            state,
            fx,
            RequestTag::Permissions,
            GuiOp::Permissions {
                from: state.settings.perm_from,
            },
        );
    }
}
/// A config or registration change finished: whatever the open page shows is read again.
fn settings_changed(state: &mut AppState, kind: Option<SettingsKind>) {
    match kind {
        Some(SettingsKind::Extension) => {
            state.settings.need.ext = true;
            models::changed(state);
        }
        Some(SettingsKind::Provider) => models::changed(state),
        Some(SettingsKind::Plugin) => state.settings.need.plugins = true,
        None => {
            state.settings.need.config = true;
            state.settings.need.permissions = true;
        }
    }
}
fn accept_page(state: &mut AppState, kind: SettingsKind, page: SettingsPage) -> bool {
    if page.page.kind() != kind
        || page.page.len() > 16
        || page.from.checked_add(page.page.len()) != Some(page.next)
    {
        return false;
    }
    match kind {
        // The shown provider may have changed with its list: its models are read again.
        SettingsKind::Provider => {
            state.settings.provider = Some(page);
            state.settings.need.models = true;
            models::providers_arrived(state);
        }
        SettingsKind::Extension => cache_extensions(&mut state.settings, &page),
        // Removing the last plugin of a later page leaves it empty: show the page before it.
        SettingsKind::Plugin if page.page.len() == 0 && page.from > 0 => {
            state.settings.plugins = Some(SettingsPage {
                from: page.from.saturating_sub(16),
                ..page
            });
            state.settings.need.plugins = true;
        }
        SettingsKind::Plugin => state.settings.plugins = Some(page),
    }
    true
}
fn plugin_read(state: &mut AppState, fx: &mut Fx, from: usize) {
    request(
        state,
        fx,
        RequestTag::Settings(SettingsKind::Plugin),
        GuiOp::Settings {
            kind: SettingsKind::Plugin,
            from,
            max: 16,
        },
    );
}
/// An extension listing page fills the shared list only (never a page's data).
fn cache_extensions(s: &mut SettingsState, new: &SettingsPage) {
    let Rows::Extension(rows) = &new.page else {
        return;
    };
    if new.from > s.extensions.as_ref().map_or(0, Vec::len) {
        return;
    }
    let extensions = s.extensions.get_or_insert_with(Vec::new);
    let end = (new.from + rows.len()).min(extensions.len());
    extensions.splice(new.from..end, rows.iter().cloned());
    if new.next >= s.ext_next {
        s.ext_next = new.next;
        s.ext_more = new.more;
    }
}

// ---------------------------------------------------------------- Host messages

/// On leaving a selection, its latest saved head becomes the draft's canonical owner.
/// The actor's launch-local/initial-head anchor never outlives that selection in the draft store.
fn park_draft(state: &mut AppState) {
    let (Some(owner), Some(head)) = (state.active().cloned(), state.host.facts.head) else {
        return;
    };
    let key = SessionKey::new(&format!("log:{head}")).expect("a saved head fits a session key");
    if owner == key {
        return;
    }
    if let Some(draft) = state.composers.remove(&owner) {
        state.composers.insert(key.clone(), draft);
    }
    if let Some(slice) = state.sessions.remove(&owner) {
        state.sessions.insert(key.clone(), slice);
    }
    if let Some(sending) = state.sending.as_mut().filter(|s| s.key == owner) {
        sending.key = key.clone();
    }
    if let Some(partial) = state.host.last_partial.as_mut().filter(|p| p.key == owner) {
        partial.key = key;
    }
}

fn apply_facts(state: &mut AppState, sf: StatusFacts, now: Instant) {
    state.host.approver = sf.approver;
    state.host.input_registered = sf.input_registered;
    if sf.workspace != state.host.workspace {
        if let Some(path) = &sf.workspace {
            state.prefs.recent.retain(|item| item != path);
            state.prefs.recent.insert(0, path.clone());
            state.prefs.recent.truncate(8);
        }
        if let Some(path) = &sf.workspace {
            // The first report of a launch brings back the tabs parked for this workspace.
            state.tabs.enter(state.host.workspace.as_deref(), path);
            state.rev.layout += 1;
        }
        state.host.workspace = sf.workspace;
        state.rev.prefs += 1;
    }
    let previous = state.host.facts.session.clone();
    let selection_changed = previous != sf.facts.session;
    if selection_changed {
        park_draft(state);
        state.work.todo.data = None;
        state
            .requests
            .retain(|_, pending| !matches!(pending.tag, RequestTag::Todos));
        state
            .invalid_fields
            .retain(|field| !matches!(field, FieldId::Draft(_)));
        for slice in state.sessions.values_mut() {
            let head = slice.history.head;
            slice.history = history::History::default();
            slice.history.head = head;
        }
    }
    if let Some(key) = &sf.facts.session {
        let slice = state.sessions.entry(key.clone()).or_default();
        let _ = slice
            .history
            .observe(sf.facts.head, sf.facts.running, &sf.facts.status);
        if selection_changed {
            let _ = slice.history.latest();
        }
    }
    let old = &state.host.facts;
    if old.session != sf.facts.session
        || old.running && !sf.facts.running
        || !sf.facts.running && old.head != sf.facts.head
    {
        state.list.stale = true;
        state.work.touch();
    }
    let desk_changed = old.session != sf.facts.session
        || old.head != sf.facts.head
        || old.approval.is_some() != sf.facts.approval.is_some()
        || (old.pending_approvals > 0) != (sf.facts.pending_approvals > 0)
        || old.running != sf.facts.running;
    if sf.facts.running && !old.running {
        state.host.run_started.get_or_insert(now);
    }
    if selection_changed {
        state.host.last_partial = None;
    }
    if let (Some(text), Some(key)) = (&sf.facts.partial, &sf.facts.session) {
        state.host.last_partial = Some(LastPartial {
            key: key.clone(),
            text: text.clone(),
            head: sf.facts.head,
        });
    }
    let shown = state.tabs.shown.clone();
    state.sessions.retain(|key, slice| {
        sf.facts.session.as_ref() == Some(key)
            || shown.as_ref() == Some(key)
            || state.composers.contains_key(key)
            || slice.sidebar.url.is_some()
            || slice.sidebar.tab != 0
            || !slice.sidebar.address.text.is_empty()
    });
    state.host.facts = sf.facts;
    state.rev.host += 1;
    if desk_changed {
        state.rev.desk_host += 1;
    }
    state.rev.session += 1;
}
fn command_replied(state: &mut AppState, reply: Option<HostReply>) {
    if let Some(HostReply::Command(snapshot)) = reply {
        observe_command(state, *snapshot);
    }
}
fn observe_command(state: &mut AppState, snapshot: crate::compat::Snapshot) {
    let snapshot =
        crate::app::state::stable_ids(snapshot, &state.tabs, state.host.facts.session.as_ref());
    state.command.observe(snapshot);
}
fn host(state: &mut AppState, message: HostMsg, fx: &mut Fx) {
    if message.epoch != state.host.epoch {
        return;
    }
    match message.body {
        HostBody::Facts(facts) => {
            state.host.ready = true;
            // Focus in the composer of the conversation just left follows to the new one.
            let in_composer = matches!(
                &state.focus,
                Some(FocusTarget { key: ControlId::Composer(key), .. }) if state.shown() == Some(key)
            ) || matches!(
                &state.focus,
                Some(FocusTarget {
                    key: ControlId::SessionTab(_),
                    ..
                })
            );
            let before = state.active().cloned();
            apply_facts(state, *facts, fx.now);
            let moved = state.active() != before.as_ref();
            let follow = (in_composer || state.focus_composer_next) && moved;
            if moved {
                state.focus_composer_next = false;
            }
            if follow && let Some(key) = state.active().cloned() {
                focus_to(
                    state,
                    fx,
                    FocusTarget {
                        region: Region::TopBar,
                        key: ControlId::Composer(key),
                    },
                );
            }
            approval_front(state, fx.now);
            tabs_after_facts(state, fx);
        }
        HostBody::Command(snapshot) => observe_command(state, *snapshot),
        HostBody::RunFinished { error } => {
            if let Some(error) = error {
                host_error(state, fx.now, &error);
            }
        }
        HostBody::Notice(error) => host_error(state, fx.now, &error),
        HostBody::Reply { id, result } => {
            let Some(pending) = state.requests.remove(&id) else {
                return;
            };
            reply(state, fx, id, pending.tag, result);
        }
    }
}
fn reply(
    state: &mut AppState,
    fx: &mut Fx,
    id: RequestId,
    tag: RequestTag,
    result: Result<HostReply, HostError>,
) {
    let now = fx.now;
    // Errors owned by a view stay there rather than also becoming a global notification.
    match (&tag, &result) {
        (RequestTag::Page(key) | RequestTag::Body { session: key, .. }, Err(error)) => {
            if let Some(slice) = state.sessions.get_mut(key) {
                slice.history.fail(id, error);
            }
            // The conversation cannot be read: do not keep the one just left on screen forever.
            if matches!(tag, RequestTag::Page(_)) && state.active() == Some(key) {
                state.prior = None;
                state.rev.session += 1;
                state.rev.desk_host += 1;
            }
            if error.code != ErrorCode::NoWorkspace {
                host_error(state, now, error);
            }
            return;
        }
        (RequestTag::Probe(None), _) => return,
        (RequestTag::Probe(Some((provider, model))), Err(_)) => {
            if models::for_picked(&state.settings, provider) {
                state.settings.probe = Some((
                    provider.clone(),
                    model.clone(),
                    crate::compat::ProbeResult::Unreachable,
                ));
            }
            return;
        }
        (RequestTag::Models { provider, .. }, Err(error)) => {
            if models::for_picked(&state.settings, provider) {
                state.settings.models_failed = Some(error.detail.clone());
            }
            return;
        }
        (_, Err(error)) => {
            // Background reads of a project before one is open: the panes show their empty state.
            let background = matches!(
                tag,
                RequestTag::Sessions(_)
                    | RequestTag::ResolveTabs
                    | RequestTag::Todos
                    | RequestTag::Tree
                    | RequestTag::Layer
            );
            // The model catalog being off is a state the Models page explains in place, not an error toast.
            let catalog_off = error.detail.starts_with("provider_catalog_disabled");
            if catalog_off {
                state.settings.models_failed = Some(error.detail.clone());
            }
            // The install form shows its own failure in place.
            let install = matches!(tag, RequestTag::Plugin { install: true });
            if install {
                state.settings.plugin_error = Some(error.detail.clone());
            }
            if !(background && error.code == ErrorCode::NoWorkspace) && !catalog_off && !install {
                host_error(state, now, error);
            }
            match tag {
                RequestTag::Settings(kind) => {
                    let _ = kind;
                }
                RequestTag::Registry { focus, .. } => models::done(state, false, None, focus),
                RequestTag::ProviderSecret => {
                    models::unlock(state);
                    settings_changed(state, Some(SettingsKind::Provider));
                }
                RequestTag::Extension(_) => settings_changed(state, Some(SettingsKind::Extension)),
                RequestTag::Plugin { .. } => {
                    state.settings.plugin_removing = None;
                    settings_changed(state, Some(SettingsKind::Plugin));
                }
                RequestTag::SetConfig => settings_changed(state, None),
                RequestTag::PermissionRemove | RequestTag::SafeActions(_) => {
                    state.settings.need.permissions = true
                }
                RequestTag::Approve => state.approval.sent = false,
                RequestTag::Send { session, .. } => unsend(state, fx, &session),
                RequestTag::ListOp | RequestTag::Delete => state.list.stale = true,
                _ => {}
            }
            return;
        }
        _ => {}
    }
    let Ok(body) = result else { return };
    match (tag, body) {
        (RequestTag::Probe(Some((provider, model))), HostReply::Probe(result)) => {
            if models::for_picked(&state.settings, &provider) {
                state.settings.probe = Some((provider, model, result));
            }
        }
        (RequestTag::Reviewed(nonce), _) => {
            if state.approval.nonce.as_ref() == Some(&nonce) {
                state.approval.reviewed = true;
            }
        }
        (RequestTag::Ready, _) => state.host.ready = true,
        (RequestTag::Page(key), HostReply::Page(page)) => {
            if let Some(slice) = state.sessions.get_mut(&key)
                && slice.history.accept_page(id, page).is_err()
            {
                toast(
                    state,
                    now,
                    Severity::Error,
                    error_msg(ErrorCode::Invalid),
                    None,
                );
            }
        }
        (RequestTag::Body { session, .. }, HostReply::Body(body)) => {
            if let Some(slice) = state.sessions.get_mut(&session)
                && slice.history.accept_body(id, body).is_err()
            {
                toast(
                    state,
                    now,
                    Severity::Error,
                    error_msg(ErrorCode::Invalid),
                    None,
                );
            }
        }
        (RequestTag::Settings(kind), HostReply::Settings(page)) => {
            if !accept_page(state, kind, *page) {
                toast(
                    state,
                    now,
                    Severity::Error,
                    error_msg(ErrorCode::Invalid),
                    None,
                );
            }
        }
        (RequestTag::Extensions, HostReply::Settings(page)) => {
            if !accept_page(state, SettingsKind::Extension, *page) {
                toast(
                    state,
                    now,
                    Severity::Error,
                    error_msg(ErrorCode::Invalid),
                    None,
                );
            }
        }
        (RequestTag::ConfigState, HostReply::ConfigState(keys)) => {
            state.settings.config = Some(keys)
        }
        (RequestTag::Permissions, HostReply::Permissions(page)) => {
            // Removing the last entry of a later page leaves it empty: show the page before it.
            let s = &mut state.settings;
            if page.entries.is_empty() && page.from > 0 {
                s.perm_from = page.from.saturating_sub(16);
                s.need.permissions = true;
            } else {
                s.perm_from = page.from;
                s.permissions = Some(*page);
            }
        }
        (RequestTag::PermissionRemove, _) => state.settings.need.permissions = true,
        (RequestTag::SafeActions(asked), HostReply::Switched(actual)) => {
            state.settings.safe_blocked = asked && !actual;
            state.settings.need.permissions = true;
        }
        (RequestTag::Registry { added, focus }, _) => models::done(state, true, added, focus),
        (RequestTag::Select, _) => models::selected(state, fx),
        (RequestTag::Catalog, HostReply::Catalog(rows)) => state.settings.catalog = Some(rows),
        (RequestTag::Models { provider, refresh }, HostReply::Models(page)) => {
            if !models::accept_models(state, fx, &provider, *page, refresh) {
                toast(
                    state,
                    now,
                    Severity::Error,
                    error_msg(ErrorCode::Invalid),
                    None,
                );
            }
        }
        (RequestTag::Enabled, HostReply::Enabled(page)) => models::accept_enabled(state, page),
        (RequestTag::ProviderSecret, _) => {
            models::key_saved(state, fx);
            settings_changed(state, Some(SettingsKind::Provider));
        }
        (RequestTag::Extension(_), _) => settings_changed(state, Some(SettingsKind::Extension)),
        (RequestTag::Plugin { install }, _) => {
            let s = &mut state.settings;
            if install {
                s.plugin_source = Draft::default();
                s.plugin_name = Draft::default();
            }
            s.plugin_removing = None;
            settings_changed(state, Some(SettingsKind::Plugin));
        }
        (RequestTag::SetConfig, _) => settings_changed(state, None),
        (RequestTag::OpenWorkspace, HostReply::Workspace { path }) => {
            if overlay_open(state, OverlayKind::OpenFolder) {
                state
                    .overlays
                    .retain(|overlay| overlay.kind != OverlayKind::OpenFolder);
                state.rev.overlays += 1;
            }
            // Tabs are Log heads of the old project's log: they are parked under it and the new
            // project's own parked tabs come back (D-TABWS31).
            let left = state.host.workspace.clone();
            state.tabs.enter(left.as_deref(), &path);
            if state.host.workspace.is_some() {
                state.host.epoch = state.host.epoch.next();
                state.host.facts = Facts::default();
                state.host.ready = false;
                state.requests.clear();
                state.invalid_fields.clear();
                state.sessions.clear();
                state.composers.clear();
                state.list = SessionList {
                    stale: true,
                    ..SessionList::default()
                };
                state.command = CommandState::default();
                state.work = Default::default();
                state.rev.layout += 1;
            }
            state.host.workspace = Some(path);
            state.rev.prefs += 1;
            state.rev.session += 1;
            fx.persist = true;
        }
        (RequestTag::PickFolder, HostReply::Folder(outcome)) => {
            if let FolderOutcome::Selected { path } = outcome
                && path.len() <= 4096
            {
                state.folder = Draft {
                    text: Rc::new(super::select::display_path(&path)),
                    version: state.folder.version + 1,
                    restored: None,
                };
            }
        }
        (RequestTag::Sessions(archived), HostReply::Sessions(page)) => {
            state.list.refreshed = Some(fx.now);
            if archived == state.list.archived {
                state.rev.layout += 1;
                state.list.rows = page.rows;
                state.list.more = page.more;
                state.list.next = page.next;
            }
        }
        (RequestTag::ResolveTabs, HostReply::Tabs(found)) => {
            let before = state.tabs.heads();
            let active = state.active().cloned();
            if state.tabs.resolve(&found, active.as_ref()) {
                state.rev.layout += 1;
                if state.tabs.heads() != before {
                    fx.persist = true;
                }
            }
        }
        (RequestTag::ListOp | RequestTag::Delete, _) => state.list.stale = true,
        (RequestTag::NewSession | RequestTag::Resume(_), _) => {
            // Between two quick switches nothing is active: the shown conversation (or the rows
            // already kept) stays on screen instead of a blank frame.
            // A half-read conversation (placeholders) is not worth keeping over the one it replaced.
            let owner = state.shown_owner();
            let left = owner
                .as_ref()
                .and_then(|key| state.sessions.get(key))
                .map(|slice| (slice.history.settled(), slice.history.rows.clone()))
                .filter(|(_, rows)| !rows.is_empty());
            let kept = state.prior.take();
            (state.prior, state.prior_key) = match left {
                Some((true, rows)) => (Some(rows), owner),
                Some((false, rows)) if kept.is_none() => (Some(rows), owner),
                // Nothing was drawn before: stay blank until the rows are readable, no placeholders.
                _ => (Some(kept.unwrap_or_default()), state.prior_key.take()),
            };
            state.rev.desk_host += 1;
            park_draft(state);
            state.work.touch();
            state.host.facts.session = None;
            state.host.facts.head = None;
            state.list.stale = true;
            state.rev.session += 1;
        }
        (RequestTag::Send { .. }, _) => state.list.stale = true,
        (RequestTag::CommandChat(version) | RequestTag::CommandStart(version), reply) => {
            command_replied(state, Some(reply));
            if state.command.chat.version == version {
                state.command.chat = Draft {
                    text: Rc::new(String::new()),
                    version: version + 1,
                    restored: None,
                };
            }
        }

        (RequestTag::Todos, HostReply::Todos(lists)) => state.work.todo.data = Some(lists),
        (RequestTag::Tree, HostReply::Tree(tree)) => {
            state.work.tree_sel = state
                .work
                .tree_sel
                .filter(|id| tree.nodes.iter().any(|node| node.id == *id));
            state.work.tree.data = Some(tree);
        }
        (RequestTag::Layer, HostReply::Layer(layer)) => state.work.layer.data = Some(layer),
        (RequestTag::TodoEdit(version), _) => work::edited(state, version),
        (RequestTag::Line(_), HostReply::Text(text)) => work::line_done(state, text),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picker_effect_always_retires_and_late_results_cannot_touch_a_retry() {
        let now = Instant::now();
        let mut s = state();
        reduce(&mut s, Action::Cmd(CommandId::OpenFolder), now);
        for result in [
            Ok(HostReply::Folder(FolderOutcome::Cancelled {})),
            Err(HostError::new(ErrorCode::Io, "picker failed")),
            Ok(HostReply::Folder(FolderOutcome::Selected {
                path: "/chosen".into(),
            })),
        ] {
            let fx = reduce(&mut s, Action::Ui(Ui::Click(ControlId::FolderBrowse)), now);
            let id = fx
                .iter()
                .find_map(|fx| {
                    if let Effect::Host {
                        id,
                        op: GuiOp::PickFolder,
                        ..
                    } = fx
                    {
                        Some(*id)
                    } else {
                        None
                    }
                })
                .unwrap();
            assert!(crate::app::select::folder(&s).busy_browse);
            assert!(reduce(&mut s, Action::Ui(Ui::Click(ControlId::FolderBrowse)), now).is_empty());
            let epoch = s.host.epoch;
            reduce(
                &mut s,
                Action::Host(HostMsg {
                    epoch,
                    body: HostBody::Reply { id, result },
                }),
                now,
            );
            assert!(!crate::app::select::folder(&s).busy_browse);
        }
        reduce(&mut s, Action::Ui(Ui::Click(ControlId::FolderBrowse)), now);
        let (old, due) = s
            .requests
            .iter()
            .find_map(|(id, p)| (p.tag == RequestTag::PickFolder).then_some((*id, p.deadline)))
            .unwrap();
        s.toasts.clear(); // expiring toasts are not effects
        assert_eq!(wake(&s), Some(due));
        reduce(&mut s, Action::Tick(due), due);
        assert!(!native_busy(&s));
        assert!(!s.requests.contains_key(&old));
        reduce(&mut s, Action::Ui(Ui::Click(ControlId::FolderBrowse)), due);
        let retry = *s.requests.keys().next().unwrap();
        assert_ne!(old, retry);
        let epoch = s.host.epoch;
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch,
                body: HostBody::Reply {
                    id: old,
                    result: Ok(HostReply::Folder(FolderOutcome::Selected {
                        path: "/late".into(),
                    })),
                },
            }),
            due,
        );
        assert_eq!(s.folder.text.as_str(), "/chosen");
        assert!(s.requests.contains_key(&retry));
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch,
                body: HostBody::Reply {
                    id: retry,
                    result: Ok(HostReply::Folder(FolderOutcome::Cancelled {})),
                },
            }),
            due,
        );
        assert!(!native_busy(&s));
    }
    use crate::layout::{SplitPath, product_default};
    fn state() -> AppState {
        let mut s = AppState::new(
            product_default(Size { w: 1280., h: 752. }),
            Prefs::default(),
            true,
        );
        s.host.workspace = Some("/work/p".into());
        s
    }
    #[test]
    fn sidebar_browser_state_is_owned_by_the_current_session() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("1a", 1, false)), now);
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::BrowserUrl(key("1a")),
                value: Rc::new("http://127.0.0.1:8178/".into()),
                edit: 0,
            }),
            now,
        );
        click(&mut s, ControlId::BrowserOpen(key("1a")));
        assert_eq!(
            s.sessions[&key("1a")].sidebar.url.as_deref(),
            Some("http://127.0.0.1:8178/")
        );
        reduce(&mut s, Action::Host(facts("2b", 2, false)), now);
        click(
            &mut s,
            ControlId::SidebarTab {
                session: key("1a"),
                tab: 2,
            },
        );
        click(&mut s, ControlId::BrowserRefresh(key("1a")));
        assert!(
            !s.sessions.contains_key(&key("1a")),
            "saved sessions use their stable Log head key"
        );
        assert_eq!(s.sessions[&key("log:1")].sidebar.tab, 0);
        assert_eq!(s.sessions[&key("log:1")].sidebar.revision, 1);
        assert!(
            s.sessions
                .get(&key("2b"))
                .is_none_or(|slice| slice.sidebar.url.is_none())
        );
        click(
            &mut s,
            ControlId::SidebarTab {
                session: key("2b"),
                tab: 1,
            },
        );
        assert_eq!(s.sessions[&key("2b")].sidebar.tab, 1);
    }
    fn key(id: &str) -> SessionKey {
        SessionKey::new(id).unwrap()
    }
    fn click(state: &mut AppState, control: ControlId) -> Effects {
        reduce(state, Action::Ui(Ui::Click(control)), Instant::now())
    }
    fn facts_at(session: &str, head: Option<u64>, running: bool) -> HostMsg {
        HostMsg {
            epoch: Epoch(0),
            body: HostBody::Facts(Box::new(StatusFacts {
                facts: Facts {
                    session: Some(key(session)),
                    head,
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
    fn facts(session: &str, head: u64, running: bool) -> HostMsg {
        facts_at(session, Some(head), running)
    }
    fn type_text(state: &mut AppState, session: &str, text: &str) {
        reduce(
            state,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key(session)),
                value: Rc::new(text.into()),
                edit: 0,
            }),
            Instant::now(),
        );
    }
    fn host_ops(effects: &Effects) -> Vec<&GuiOp> {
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
    #[test]
    fn a_human_denial_ends_the_effect_without_an_unknown_error() {
        let mut s = state();
        let now = Instant::now();
        let id = alloc(&mut s, RequestTag::SetConfig, now).unwrap();
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Err(crate::link::actor::coded("Human".into())),
                },
            }),
            now,
        );
        assert!(!s.requests.contains_key(&id) && s.toasts.is_empty());
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Notice(HostError::new(ErrorCode::Other, "failure")),
            }),
            now,
        );
        assert_eq!(
            s.toasts.len(),
            1,
            "unexpected failures still reach the person"
        );
    }
    #[test]
    fn rejection_preserves_newer_edit() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("accepted".into()),
                edit: 1,
            }),
            now,
        );
        let fx = reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("x".repeat(limits::MESSAGE_BYTES + 1)),
                edit: 2,
            }),
            now,
        );
        assert!(fx.contains(&Effect::RejectField {
            field: FieldId::Draft(key("a1")),
            edit: 2
        }));
        assert!(
            host_ops(&click(&mut s, ControlId::Send(key("a1")))).is_empty(),
            "rejection cannot submit old text"
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("newer".into()),
                edit: 3,
            }),
            now,
        );
        assert!(
            host_ops(&click(&mut s, ControlId::Send(key("a1"))))
                .iter()
                .any(|op| matches!(op,GuiOp::Send{text,..} if text=="newer"))
        );
    }
    #[test]
    fn switch_receipt_has_no_send_target_until_new_facts() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        s.composers.insert(
            key("log:1"),
            Draft {
                text: Rc::new("old only".into()),
                ..Draft::default()
            },
        );
        s.requests.insert(
            RequestId(900),
            PendingEffect::new(RequestTag::Resume(2), Instant::now()),
        );
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id: RequestId(900),
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        assert!(s.active().is_none());
        assert!(
            host_ops(&click(&mut s, ControlId::Send(key("log:1"))))
                .iter()
                .all(|op| !matches!(op, GuiOp::Send { .. }))
        );
        assert_eq!(s.composers[&key("log:1")].text.as_str(), "old only");
    }
    #[test]
    fn type_keeps_isolated() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        type_text(&mut s, "log:1", "one");
        reduce(&mut s, Action::Host(facts("log:2", 2, false)), now);
        type_text(&mut s, "log:2", "two");
        assert_eq!(s.composers[&key("log:1")].text.as_str(), "one");
        assert_eq!(s.composers[&key("log:2")].text.as_str(), "two");
    }
    #[test]
    fn send_is_own_conversation() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        type_text(&mut s, "log:1", "one");
        reduce(&mut s, Action::Host(facts("log:2", 2, false)), now);
        type_text(&mut s, "log:2", "two");
        let fx = click(&mut s, ControlId::Send(key("log:2")));
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op,GuiOp::Send{text,..} if text=="two"))
        );
        assert!(
            !host_ops(&fx)
                .iter()
                .any(|op| matches!(op,GuiOp::Send{text,..} if text=="one"))
        );
    }
    #[test]
    fn g0_isolated_resume() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "secret");
        reduce(&mut s, Action::Host(facts("log:9", 9, false)), now);
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "secret");
        assert!(!s.composers.contains_key(&key("log:9")));
    }
    #[test]
    fn g0_isolated_utter() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        type_text(&mut s, "log:1", "one");
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "secret");
        assert_eq!(s.composers[&key("log:1")].text.as_str(), "one");
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "secret");
    }
    /// The current-rule counterexample stays retired: a Resume from a live conversation moves the
    /// draft into no other conversation.
    #[test]
    fn resume_from_empty_moves_the_draft_current() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "secret");
        reduce(&mut s, Action::Host(facts("log:9", 9, false)), now);
        assert!(!s.composers.contains_key(&key("log:9")));
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "secret");
    }
    /// New from a live conversation with a draft is refused, so the draft is neither orphaned nor
    /// hidden; the person sends or clears it first (`spec/gui.md:79`).
    #[test]
    fn new_from_empty_hides_the_draft_current() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "secret");
        let fx = click(&mut s, ControlId::NewSessionStart);
        assert!(host_ops(&fx).iter().all(|op| !matches!(op, GuiOp::New)));
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "secret");
        assert_eq!(s.active(), Some(&key("live:7")));
    }
    /// The actor keeps its selection key when the first utterance acquires a saved head.
    #[test]
    fn utter_move_is_isolated_current() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "keep");
        assert!(!host_ops(&click(&mut s, ControlId::Send(key("live:7")))).is_empty());
        reduce(&mut s, Action::Host(facts("live:7", 9, false)), now);
        assert_eq!(
            s.composers[&key("live:7")].text.as_str(),
            "",
            "sent: the field was cleared at once"
        );
        assert_eq!(s.sending.as_ref().map(|m| m.text.as_str()), Some("keep"));
        assert!(!s.composers.contains_key(&key("log:9")));
    }
    /// Appends retain a selection key; switching to a different saved head never carries a draft.
    #[test]
    fn current_apply_is_blind_to_the_owner() {
        let mut sent = state();
        let now = Instant::now();
        reduce(
            &mut sent,
            Action::Host(facts_at("live:7", None, false)),
            now,
        );
        type_text(&mut sent, "live:7", "secret");
        click(&mut sent, ControlId::Send(key("live:7")));
        reduce(&mut sent, Action::Host(facts("live:7", 9, false)), now);
        assert_eq!(sent.composers[&key("live:7")].text.as_str(), "");
        assert_eq!(
            sent.sending.as_ref().map(|m| m.text.as_str()),
            Some("secret")
        );
        let mut switched = state();
        reduce(
            &mut switched,
            Action::Host(facts_at("live:7", None, false)),
            now,
        );
        type_text(&mut switched, "live:7", "secret");
        let fx = click(&mut switched, ControlId::Send(key("live:7")));
        let Effect::Host { id, .. } = fx[0].clone() else {
            panic!()
        };
        reduce(
            &mut switched,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        switched.list.rows = vec![ListRow {
            age_ms: None,
            head: 9,
            name: None,
            current: false,
        }];
        assert!(
            !host_ops(&click(&mut switched, ControlId::SessionRow(9))).is_empty(),
            "the receipt cleared the draft, so Resume is allowed"
        );
        reduce(&mut switched, Action::Host(facts("log:9", 9, false)), now);
        assert!(!switched.composers.contains_key(&key("log:9")));
        assert_eq!(switched.composers[&key("live:7")].text.as_str(), "");
    }
    #[test]
    fn fixed_same_conversation_keeps_isolated() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        type_text(&mut s, "log:1", "other");
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "same");
        click(&mut s, ControlId::Send(key("live:7")));
        reduce(&mut s, Action::Host(facts("live:7", 9, false)), now);
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "");
        assert_eq!(s.sending.as_ref().map(|m| m.text.as_str()), Some("same"));
        assert_eq!(s.composers[&key("log:1")].text.as_str(), "other");
    }
    #[test]
    fn fixed_resume_keeps_isolated() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts_at("live:7", None, false)), now);
        type_text(&mut s, "live:7", "secret");
        let fx = click(&mut s, ControlId::Send(key("live:7")));
        let Effect::Host { id, .. } = fx[0].clone() else {
            panic!()
        };
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        s.list.rows = vec![ListRow {
            age_ms: None,
            head: 9,
            name: None,
            current: false,
        }];
        click(&mut s, ControlId::SessionRow(9));
        reduce(&mut s, Action::Host(facts("log:9", 9, false)), now);
        assert!(!s.composers.contains_key(&key("log:9")));
        assert_eq!(s.composers[&key("live:7")].text.as_str(), "");
    }
    #[test]
    fn steer_drafts_bind_conversation_and_runtime_together() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        s.host.facts.runtime_session = SessionKey::new("7");
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("log:1")),
                value: Rc::new("only conversation one".into()),
                edit: 1,
            }),
            now,
        );
        reduce(&mut s, Action::Host(facts("log:2", 2, false)), now);
        s.host.facts.runtime_session = SessionKey::new("7");
        assert!(
            host_ops(&click(&mut s, ControlId::Send(key("log:1"))))
                .iter()
                .all(|op| !matches!(op, GuiOp::Send { .. }))
        );
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        s.host.facts.runtime_session = SessionKey::new("7");
        assert!(
            host_ops(&click(&mut s, ControlId::Send(key("log:1"))))
                .iter()
                .any(|op| matches!(op,GuiOp::Send{text,..} if text=="only conversation one"))
        );
    }
    #[test]
    fn extension_and_session_continuations_use_the_accepted_cursor() {
        let mut s = state();
        s.host.ready = true;
        s.host.workspace = Some("/p".into());
        s.settings.ext_more = true;
        s.settings.ext_next = 16;
        let fx = click(&mut s, ControlId::SettingsExtMore);
        assert!(host_ops(&fx).contains(&&GuiOp::Settings {
            kind: SettingsKind::Extension,
            from: 16,
            max: 16
        }));
        s.list.next = Some(100);
        let fx = click(&mut s, ControlId::ListOlder);
        assert!(host_ops(&fx).contains(&&GuiOp::Sessions {
            archived: false,
            before: Some(100)
        }));
        s.requests.clear();
        let fx = click(&mut s, ControlId::ListNewest);
        assert!(host_ops(&fx).contains(&&GuiOp::Sessions {
            archived: false,
            before: None
        }));
    }
    #[test]
    fn mounting_asks_ready_and_facts_open_the_active_conversation_and_its_first_read() {
        let mut s = state();
        let now = Instant::now();
        let fx = reduce(&mut s, Action::Ui(Ui::Mounted), now);
        assert!(matches!(host_ops(&fx)[..], [GuiOp::Ready]));
        let fx = reduce(&mut s, Action::Host(facts("a1", 5, false)), now);
        assert_eq!(s.active(), Some(&key("a1")));
        assert!(
            matches!(
                host_ops(&fx)[..],
                [
                    GuiOp::Sessions {
                        archived: false,
                        before: None
                    },
                    GuiOp::Read {
                        cursor: Some(5),
                        max: 16
                    }
                ]
            ),
            "the list and the first read: {fx:?}"
        );
        let fx = reduce(&mut s, Action::Host(facts("a1", 5, false)), now);
        assert!(host_ops(&fx).is_empty(), "an unchanged head reads nothing");
    }
    #[test]
    fn stale_epochs_unknown_ids_and_duplicate_replies_change_nothing() {
        let mut s = state();
        let now = Instant::now();
        let fx = reduce(&mut s, Action::Ui(Ui::Mounted), now);
        let Effect::Host { id, .. } = fx[0].clone() else {
            panic!()
        };
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(9),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        assert_eq!(s.requests.len(), 1, "a reply of another epoch");
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id: RequestId(99),
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        assert_eq!(s.requests.len(), 1);
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ready),
                },
            }),
            now,
        );
        assert!(s.requests.is_empty() && s.host.ready);
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Err(HostError::new(ErrorCode::Other, "x")),
                },
            }),
            now,
        );
        assert!(s.toasts.is_empty(), "a duplicate reply is dropped");
    }
    #[test]
    fn requests_are_bounded_and_overlays_swallow_background_controls() {
        let mut s = state();
        let now = Instant::now();
        s.host.ready = true;
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        s.composers.insert(
            key("a1"),
            Draft {
                text: Rc::new("hi".into()),
                ..Draft::default()
            },
        );
        click(&mut s, ControlId::OpenSettings);
        assert_eq!(s.overlays.len(), 1);
        let fx = click(&mut s, ControlId::Send(key("a1")));
        assert!(
            host_ops(&fx)
                .iter()
                .all(|op| !matches!(op, GuiOp::Send { .. })),
            "a background click went through an overlay"
        );
        click(&mut s, ControlId::SettingsClose);
        assert!(s.overlays.is_empty());
        let fx = click(&mut s, ControlId::Send(key("a1")));
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Send { steer: false, .. }))
        );
        let fx = click(&mut s, ControlId::Send(key("a1")));
        assert!(
            host_ops(&fx).is_empty(),
            "a second send waits for the first"
        );
        for n in 0..40 {
            alloc(&mut s, RequestTag::CommandChat(n), Instant::now());
        }
        assert!(s.requests.len() <= 32);
    }
    #[test]
    fn a_send_receipt_clears_only_the_text_it_sent_and_drafts_stay_per_conversation() {
        let mut s = state();
        let now = Instant::now();
        s.host.ready = true;
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("one".into()),
                edit: 0,
            }),
            now,
        );
        let fx = click(&mut s, ControlId::Send(key("a1")));
        let Effect::Host { id, .. } = fx[0].clone() else {
            panic!()
        };
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("one two".into()),
                edit: 0,
            }),
            now,
        );
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Ack),
                },
            }),
            now,
        );
        assert_eq!(
            s.composers[&key("a1")].text.as_str(),
            "one two",
            "the later edit survives the receipt"
        );
        reduce(&mut s, Action::Host(facts("b2", 2, false)), now);
        assert!(
            !s.composers.contains_key(&key("b2")),
            "a draft never moves to another conversation"
        );
    }
    #[test]
    fn oversize_text_is_refused_and_the_previous_text_is_sent_back() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("ok".into()),
                edit: 0,
            }),
            now,
        );
        let before = s.composers[&key("a1")].text.clone();
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::Draft(key("a1")),
                value: Rc::new("x".repeat(limits::MESSAGE_BYTES + 1)),
                edit: 0,
            }),
            now,
        );
        let after = &s.composers[&key("a1")].text;
        assert_eq!(after.as_str(), "ok");
        assert!(
            !Rc::ptr_eq(&before, after),
            "the page must receive the old text again"
        );
        assert_eq!(s.toasts.len(), 1);
    }
    #[test]
    fn splitter_drag_moves_the_boundary_and_pane_drag_docks_without_overlap() {
        let mut s = state();
        let now = Instant::now();
        let reg = view_decls();
        let handle = DragHandle::Split(SplitPath::default());
        let before = layout::rects(&s.layout, &reg).splits[0].value;
        for (phase, x) in [
            (PointerPhase::Down, 200.),
            (PointerPhase::Move, 320.),
            (PointerPhase::Up, 320.),
        ] {
            reduce(
                &mut s,
                Action::Ui(Ui::Pointer(Pointer {
                    phase,
                    handle: handle.clone(),
                    x,
                    y: 100.,
                    over: None,
                })),
                now,
            );
        }
        assert!(layout::rects(&s.layout, &reg).splits[0].value != before && s.drag.is_none());
        let l = layout::rects(&s.layout, &reg);
        let project = l.panes[0].id;
        let command = l.panes[2].rect;
        let at = (command.x + command.w * 0.5, command.y + command.h * 0.5);
        reduce(
            &mut s,
            Action::Ui(Ui::Pointer(Pointer {
                phase: PointerPhase::Down,
                handle: DragHandle::Pane(project),
                x: 10.,
                y: 10.,
                over: None,
            })),
            now,
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Pointer(Pointer {
                phase: PointerPhase::Move,
                handle: DragHandle::Pane(project),
                x: at.0,
                y: at.1,
                over: None,
            })),
            now,
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Pointer(Pointer {
                phase: PointerPhase::Up,
                handle: DragHandle::Pane(project),
                x: at.0,
                y: at.1,
                over: None,
            })),
            now,
        );
        let l = layout::rects(&s.layout, &reg);
        assert!(layout::validate(&s.layout, &reg).is_ok() && l.panes.len() <= 3);
        for (i, a) in l.panes.iter().enumerate() {
            for b in &l.panes[i + 1..] {
                assert!(
                    a.rect.x + a.rect.w <= b.rect.x + 1e-6
                        || b.rect.x + b.rect.w <= a.rect.x + 1e-6
                        || a.rect.y + a.rect.h <= b.rect.y + 1e-6
                        || b.rect.y + b.rect.h <= a.rect.y + 1e-6
                );
            }
        }
    }
    /// R8: Ctrl+T opens a conversation tab and Ctrl+W closes one, also while typing; closing keeps the
    /// conversation, and a running one is stopped only after a second Ctrl+W.
    #[test]
    fn ctrl_t_and_ctrl_w_open_and_close_session_tabs() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        assert_eq!(s.tabs.heads(), vec![1]);
        s.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::Composer(key("log:1")),
        });
        assert_eq!(
            keymap::resolve(&s, &Chord::parse("Ctrl+T").unwrap()),
            Some(CommandId::NewTab)
        );
        assert_eq!(
            keymap::resolve(&s, &Chord::parse("Ctrl+W").unwrap()),
            Some(CommandId::CloseTab)
        );
        assert!(
            keymap::active_chords(&s).contains(&Chord::parse("Ctrl+W").unwrap()),
            "the page intercepts Ctrl+W so the window never closes"
        );
        let fx = reduce(&mut s, Action::Cmd(CommandId::NewTab), now);
        assert!(host_ops(&fx).iter().any(|op| matches!(op, GuiOp::New)));
        reduce(&mut s, Action::Host(facts_at("live:2", None, false)), now);
        reduce(
            &mut s,
            Action::Host(facts_at("live:2", Some(5), false)),
            now,
        );
        assert_eq!(s.tabs.heads(), vec![1, 5]);
        s.requests.clear();
        let fx = reduce(&mut s, Action::Cmd(CommandId::CloseTab), now);
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Resume { head: 1 })),
            "the neighbour is shown"
        );
        assert!(
            host_ops(&fx)
                .iter()
                .all(|op| !matches!(op, GuiOp::Delete { .. } | GuiOp::Archive { .. })),
            "closing never deletes or archives"
        );
        assert_eq!(s.tabs.heads(), vec![1]);
        assert!(fx.contains(&Effect::Persist));
        s.requests.clear();
        reduce(&mut s, Action::Host(facts("log:1", 1, true)), now);
        let fx = reduce(&mut s, Action::Cmd(CommandId::CloseTab), now);
        assert!(
            host_ops(&fx).is_empty() && s.tabs.heads() == vec![1] && !s.toasts.is_empty(),
            "a running conversation asks first"
        );
        let fx = reduce(
            &mut s,
            Action::Cmd(CommandId::CloseTab),
            now + Duration::from_secs(1),
        );
        assert!(host_ops(&fx).iter().any(|op| matches!(op, GuiOp::Cancel)));
        s.requests.clear();
        let fx = reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        assert!(
            s.tabs.list.is_empty() && host_ops(&fx).iter().any(|op| matches!(op, GuiOp::New)),
            "after the stop the tab closes"
        );
        // Dragging tab 1 onto tab 0 reorders.
        s.tabs = crate::app::tabs::Tabs::restore(&[3, 4]);
        for (phase, x, over) in [
            (PointerPhase::Down, 300., None),
            (PointerPhase::Move, 200., None),
            (PointerPhase::Up, 200., Some(DragHandle::SessionTab(0))),
        ] {
            reduce(
                &mut s,
                Action::Ui(Ui::Pointer(Pointer {
                    phase,
                    handle: DragHandle::SessionTab(1),
                    x,
                    y: 5.,
                    over,
                })),
                now,
            );
        }
        assert_eq!(s.tabs.heads(), vec![4, 3]);
    }
    /// Ctrl+Tab and Ctrl+Shift+Tab move to the next and previous session tab and wrap at either
    /// end; one or no tabs and an open overlay are safe no-ops.
    #[test]
    fn ctrl_tab_and_ctrl_shift_tab_switch_and_wrap_without_invalid_requests() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        reduce(&mut s, Action::Host(facts("log:2", 2, false)), now);
        reduce(&mut s, Action::Host(facts("log:3", 3, false)), now);
        assert_eq!(s.tabs.heads(), vec![1, 2, 3]);
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        s.requests.clear();
        assert_eq!(s.active(), Some(&key("log:1")));

        // Ctrl+Tab: 1 -> 2 -> 3 -> 1 (wraps from the last to the first).
        for expected in [2u64, 3, 1] {
            let fx = reduce(&mut s, Action::Cmd(CommandId::NextTab), now);
            assert!(
                host_ops(&fx)
                    .iter()
                    .any(|op| matches!(op, GuiOp::Resume { head } if *head == expected)),
                "Ctrl+Tab should request head {expected}"
            );
            s.host.facts.session = Some(key(&format!("log:{expected}")));
            s.requests.clear();
        }
        // Ctrl+Shift+Tab: 1 -> 3 -> 2 -> 1 (wraps from the first to the last).
        for expected in [3u64, 2, 1] {
            let fx = reduce(&mut s, Action::Cmd(CommandId::PrevTab), now);
            assert!(
                host_ops(&fx)
                    .iter()
                    .any(|op| matches!(op, GuiOp::Resume { head } if *head == expected)),
                "Ctrl+Shift+Tab should request head {expected}"
            );
            s.host.facts.session = Some(key(&format!("log:{expected}")));
            s.requests.clear();
        }

        // One tab: no request and no panic.
        s.tabs = crate::app::tabs::Tabs::restore(&[1]);
        s.host.facts.session = Some(key("log:1"));
        s.requests.clear();
        for cmd in [CommandId::NextTab, CommandId::PrevTab] {
            let fx = reduce(&mut s, Action::Cmd(cmd), now);
            assert!(host_ops(&fx).is_empty(), "one tab must not switch");
        }

        // No tabs: no request and no panic.
        s.tabs.list.clear();
        s.requests.clear();
        for cmd in [CommandId::NextTab, CommandId::PrevTab] {
            let fx = reduce(&mut s, Action::Cmd(cmd), now);
            assert!(host_ops(&fx).is_empty(), "no tabs must not switch");
        }

        // An overlay blocks tab switching even when the command arrives directly.
        s.tabs = crate::app::tabs::Tabs::restore(&[1, 2]);
        s.tabs.list[0].key = Some(key("log:1"));
        s.tabs.list[1].key = Some(key("log:2"));
        s.host.facts.session = Some(key("log:1"));
        s.overlays.push(Overlay {
            kind: OverlayKind::Settings,
            return_focus: None,
        });
        s.requests.clear();
        for cmd in [CommandId::NextTab, CommandId::PrevTab] {
            let fx = reduce(&mut s, Action::Cmd(cmd), now);
            assert!(host_ops(&fx).is_empty(), "an overlay must block switching");
        }
    }
    /// R8 item 11: a repeated notice is counted on one toast instead of stacking.
    #[test]
    fn identical_notices_share_one_counted_toast() {
        let mut s = state();
        let now = Instant::now();
        let notice = || {
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Notice(HostError::new(ErrorCode::OrchestratorUnavailable, "x")),
            })
        };
        reduce(&mut s, notice(), now);
        reduce(&mut s, notice(), now);
        assert_eq!(s.toasts.len(), 1);
        assert_eq!(s.toasts[0].count, 2);
        assert!(crate::app::select::toasts(&s).items[0].text.ends_with("×2"));
    }
    /// D-GDRAG31: the Command window moves by its title bar to any desktop edge; Left/Top/Bottom land
    /// beside the fixed project instead of being refused, and the drop is saved.
    #[test]
    fn command_window_drags_to_desktop_edges_beside_the_fixed_project() {
        let now = Instant::now();
        let reg = view_decls();
        let find = |s: &AppState, id: &str| {
            layout::rects(&s.layout, &reg)
                .panes
                .into_iter()
                .find(|p| p.tabs[0].contrib.0 == id)
                .unwrap()
        };
        let s = state();
        let command = find(&s, "gui.command").id;
        let menu = menu_commands(&s, command);
        for to in [Side::Left, Side::Top, Side::Bottom] {
            assert!(
                menu.contains(&CommandId::MovePane { pane: command, to }),
                "{to:?}"
            );
        }
        let (w, h) = (s.layout.bounds.w, s.layout.bounds.h);
        for (x, y, side) in [
            (2., h / 2., Side::Left),
            (w / 2., 2., Side::Top),
            (w / 2., h - 2., Side::Bottom),
        ] {
            let mut s = state();
            let start = find(&s, "gui.command").rect;
            let ptr = |s: &mut AppState, phase, x, y| {
                reduce(
                    s,
                    Action::Ui(Ui::Pointer(Pointer {
                        phase,
                        handle: DragHandle::Pane(command),
                        x,
                        y,
                        over: None,
                    })),
                    now,
                )
            };
            ptr(&mut s, PointerPhase::Down, start.x + 40., start.y + 8.);
            ptr(&mut s, PointerPhase::Move, x, y);
            let preview = crate::app::select::desktop(&s)
                .preview
                .expect("edge preview");
            let fx = ptr(&mut s, PointerPhase::Up, x, y);
            assert!(fx.contains(&Effect::Persist), "{side:?} is saved");
            let (moved, project) = (find(&s, "gui.command").rect, find(&s, "gui.project").rect);
            assert!(
                layout::project_side(&s.layout.root) == Some(Side::Left)
                    && moved.x >= project.x + project.w,
                "{side:?}"
            );
            assert_eq!(preview.rect, moved, "the preview shows where it lands");
            match side {
                Side::Left => assert!(moved.x < find(&s, "gui.session").rect.x),
                Side::Top => assert!(moved.y < find(&s, "gui.session").rect.y),
                _ => assert!(moved.y > find(&s, "gui.session").rect.y),
            }
        }
    }
    /// R8 item 9: a preview is shown only where the drop changes the layout, and a stuck drag never
    /// blocks the next one.
    #[test]
    fn pane_drag_previews_only_real_outcomes_and_a_stuck_drag_is_replaced() {
        let mut s = state();
        let now = Instant::now();
        let reg = view_decls();
        let l = layout::rects(&s.layout, &reg);
        let (session, command) = (l.panes[1].clone(), l.panes[2].rect);
        let ptr = |s: &mut AppState, phase, x, y| {
            reduce(
                s,
                Action::Ui(Ui::Pointer(Pointer {
                    phase,
                    handle: DragHandle::Pane(session.id),
                    x,
                    y,
                    over: None,
                })),
                now,
            )
        };
        let before = s.layout.clone();
        let centre = (
            session.rect.x + session.rect.w / 2.,
            session.rect.y + session.rect.h / 2.,
        );
        ptr(&mut s, PointerPhase::Down, centre.0, session.rect.y + 8.);
        ptr(&mut s, PointerPhase::Move, centre.0 + 3., centre.1);
        ptr(&mut s, PointerPhase::Move, centre.0, centre.1);
        assert!(
            s.drag
                .as_ref()
                .is_some_and(|d| d.active && d.over.is_none()),
            "no preview over the dragged window itself"
        );
        assert!(crate::app::select::desktop(&s).preview.is_none());
        let fx = ptr(&mut s, PointerPhase::Up, centre.0, centre.1);
        assert_eq!(s.layout, before);
        assert!(
            s.toasts.is_empty() && !fx.contains(&Effect::Persist),
            "a drop on itself is silent"
        );
        // A Down that arrives while an earlier drag never saw its Up starts a fresh drag.
        ptr(&mut s, PointerPhase::Down, centre.0, session.rect.y + 8.);
        ptr(&mut s, PointerPhase::Down, centre.0, session.rect.y + 8.);
        let target = (command.x + command.w * 0.12, command.y + command.h * 0.5);
        ptr(&mut s, PointerPhase::Move, target.0, target.1);
        let over = s.drag.as_ref().and_then(|d| d.over);
        assert!(over.is_some(), "a real target shows its preview");
        assert!(
            crate::app::select::desktop(&s).preview.is_some()
                && crate::app::select::desktop(&s).dragged == Some(session.id)
        );
        let fx = ptr(&mut s, PointerPhase::Up, target.0, target.1);
        assert!(
            s.layout != before && fx.contains(&Effect::Persist),
            "the drop moves the window and is saved"
        );
        assert!(layout::validate(&s.layout, &reg).is_ok());
        // The project window is fixed: grabbing it starts nothing.
        let project = layout::rects(&s.layout, &reg)
            .panes
            .iter()
            .find(|p| p.tabs[0].contrib.0 == "gui.project")
            .unwrap()
            .id;
        let before = s.layout.clone();
        reduce(
            &mut s,
            Action::Ui(Ui::Pointer(Pointer {
                phase: PointerPhase::Down,
                handle: DragHandle::Pane(project),
                x: 20.,
                y: 10.,
                over: None,
            })),
            now,
        );
        assert!(s.drag.is_none() && s.layout == before);
    }
    /// Lean `Desk.a_refused_down_still_retires_the_previous_drag`: a Down the reducer refuses (the
    /// fixed project window, an open dialog) still replaces a drag that never saw its Up, so the
    /// stuck drag cannot move the window it once held.
    #[test]
    fn a_refused_down_still_retires_a_stuck_drag() {
        let mut s = state();
        let now = Instant::now();
        let reg = view_decls();
        let l = layout::rects(&s.layout, &reg);
        let (project, session, command) = (l.panes[0].id, l.panes[1].clone(), l.panes[2].rect);
        let ptr = |s: &mut AppState, phase, handle, x, y| {
            reduce(
                s,
                Action::Ui(Ui::Pointer(Pointer {
                    phase,
                    handle,
                    x,
                    y,
                    over: None,
                })),
                now,
            )
        };
        let target = (command.x + command.w * 0.12, command.y + command.h * 0.5);
        for refused in [DragHandle::Pane(project), DragHandle::Pane(session.id)] {
            let before = s.layout.clone();
            ptr(
                &mut s,
                PointerPhase::Down,
                DragHandle::Pane(session.id),
                session.rect.x + 20.,
                session.rect.y + 8.,
            );
            ptr(
                &mut s,
                PointerPhase::Move,
                DragHandle::Pane(session.id),
                target.0,
                target.1,
            );
            assert!(
                s.drag.as_ref().is_some_and(|d| d.over.is_some()),
                "the first drag is live"
            );
            if refused == DragHandle::Pane(session.id) {
                s.overlays.push(Overlay {
                    kind: OverlayKind::Palette,
                    return_focus: None,
                });
            }
            ptr(&mut s, PointerPhase::Down, refused.clone(), 20., 10.);
            assert!(s.drag.is_none(), "a refused Down left the stuck drag alive");
            ptr(
                &mut s,
                PointerPhase::Move,
                refused.clone(),
                target.0,
                target.1,
            );
            let fx = ptr(&mut s, PointerPhase::Up, refused, target.0, target.1);
            assert_eq!(s.layout, before, "the stuck drag moved a window");
            assert!(!fx.contains(&Effect::Persist));
            s.overlays.clear();
        }
    }
    /// Lean `Desk.a_new_tab_follows_the_tab_it_was_opened_from`: the switch reply clears the Host
    /// facts before the new facts arrive, so the tabs keep their own record of the shown tab. Ctrl+T
    /// from a conversation without a message reuses its tab; a new tab sits right after the current one.
    #[test]
    fn new_tabs_follow_the_shown_tab_in_the_real_reply_order() {
        let mut s = state();
        let now = Instant::now();
        let ok = |s: &mut AppState, fx: &Effects| {
            answer(s, fx, HostReply::Ready);
        };
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        s.tabs = crate::app::tabs::Tabs::restore(&[1, 7]);
        reduce(&mut s, Action::Host(facts("log:1", 1, false)), now);
        assert_eq!(s.tabs.heads(), vec![1, 7]);
        let fx = reduce(&mut s, Action::Cmd(CommandId::NewTab), now);
        ok(&mut s, &fx);
        reduce(&mut s, Action::Host(facts_at("live:2", None, false)), now);
        assert_eq!(s.tabs.list.len(), 3);
        assert_eq!(
            s.tabs.index(Some(&key("live:2"))),
            Some(1),
            "the new tab sits after the tab it came from"
        );
        let fx = reduce(&mut s, Action::Cmd(CommandId::NewTab), now);
        ok(&mut s, &fx);
        reduce(&mut s, Action::Host(facts_at("live:3", None, false)), now);
        assert_eq!(
            s.tabs.list.len(),
            3,
            "Ctrl+T from a conversation without a message reuses its tab"
        );
        assert_eq!(s.tabs.index(Some(&key("live:3"))), Some(1));
    }
    /// Lean `Desk` section 5: the folder is chosen only before the first message, a footer mode is a
    /// signed native config change, the Command text takes input without a project while sending
    /// waits, and background reads without a project are not notices.
    #[test]
    fn footer_and_command_inputs_follow_the_r8_rules() {
        let mut s = state();
        let now = Instant::now();
        s.host.workspace = None;
        reduce(&mut s, Action::Host(facts_at("live:1", None, false)), now);
        assert!(!crate::app::select::folder_locked(&s));
        click(&mut s, ControlId::FooterFolder);
        assert!(overlay_open(&s, OverlayKind::OpenFolder));
        s.overlays.clear();
        reduce(&mut s, Action::Host(facts("log:2", 2, false)), now);
        assert!(crate::app::select::folder_locked(&s));
        click(&mut s, ControlId::FooterFolder);
        assert!(
            s.overlays.is_empty(),
            "the folder is locked after the first message"
        );
        let fx = click(
            &mut s,
            ControlId::ConfigChoice {
                key: crate::compat::KeyId::Mode,
                index: 2,
            },
        );
        assert!(
            host_ops(&fx)
                .iter()
                .all(|op| matches!(op, GuiOp::SetConfig { .. }))
                && !host_ops(&fx).is_empty(),
            "a mode chip is the signed config change"
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::CommandChat,
                value: Rc::new("plan".into()),
                edit: 0,
            }),
            now,
        );
        assert_eq!(
            s.command.chat.text.as_str(),
            "plan",
            "the Command text takes input without a project"
        );
        let fx = click(&mut s, ControlId::CommandChatSend);
        assert!(host_ops(&fx).is_empty(), "sending waits for Command");
        assert!(
            !s.toasts.is_empty(),
            "a send that cannot go says why (D-CMDTURN31)"
        );
        s.toasts.clear();
        let id = alloc(&mut s, RequestTag::Sessions(false), now).unwrap();
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Err(HostError::new(ErrorCode::NoWorkspace, "x")),
                },
            }),
            now,
        );
        assert!(
            s.toasts.is_empty(),
            "a background read without a project is not a notice"
        );
    }
    /// D-CMDTURN31: a Command line goes to the orchestrator unless its reply is still running.
    #[test]
    fn command_line_is_sent_unless_the_orchestrator_is_replying() {
        let mut s = state();
        s.host.ready = true;
        let type_line = |s: &mut AppState| {
            reduce(
                s,
                Action::Ui(Ui::Field {
                    field: FieldId::CommandChat,
                    value: Rc::new("plan".into()),
                    edit: 0,
                }),
                Instant::now(),
            );
        };
        let mut snapshot = crate::compat::Snapshot {
            busy: true,
            ..Default::default()
        };
        s.command.observe(snapshot.clone());
        type_line(&mut s);
        assert!(host_ops(&click(&mut s, ControlId::CommandChatSend)).is_empty());
        snapshot.busy = false;
        s.command.observe(snapshot);
        let fx = click(&mut s, ControlId::CommandChatSend);
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::CommandChat { text } if text == "plan"))
        );
    }
    /// R8 item 10: without a conversation the composer is replaced by an enabled "New conversation".
    #[test]
    fn without_a_conversation_the_new_conversation_button_is_enabled() {
        let mut s = state();
        s.host.ready = true;
        let vm = crate::app::select::composer(&s);
        assert!(
            vm.key.is_none() && !vm.disabled,
            "the replacement for the field is itself disabled"
        );
        // An idle Host with a project opens it at once; no dialog, and the composer takes focus next.
        click(&mut s, ControlId::NewSession);
        assert!(!overlay_open(&s, OverlayKind::NewSession));
        assert!(busy(&s, |tag| matches!(tag, RequestTag::NewSession)) && s.focus_composer_next);
        // Without a project the dialog explains why instead.
        let mut s = state();
        s.host.ready = true;
        s.host.workspace = None;
        click(&mut s, ControlId::NewSession);
        assert!(overlay_open(&s, OverlayKind::NewSession));
    }
    fn provider_row(id: &str, authed: bool) -> RegisteredProvider {
        RegisteredProvider {
            id: id.into(),
            wire: "anthropic".into(),
            origin: "https://api.example.invalid".into(),
            api_prefix: None,
            local: false,
            authenticated: authed,
        }
    }
    fn providers(rows: Vec<RegisteredProvider>) -> HostReply {
        let next = rows.len();
        HostReply::Settings(Box::new(SettingsPage {
            page: Rows::Provider(rows),
            from: 0,
            next,
            more: false,
        }))
    }
    fn model(id: &str, enabled: bool) -> CatalogModel {
        CatalogModel {
            id: id.into(),
            enabled,
            selected: false,
            context: 200_000,
            reasoning: true,
            tools: true,
            image: false,
            estimated: false,
            no_longer_listed: false,
        }
    }
    fn models(provider: &str, rows: Vec<CatalogModel>) -> HostReply {
        let next = rows.len();
        HostReply::Models(Box::new(ModelsPage {
            provider: provider.into(),
            source: "representative".into(),
            stale: false,
            fallback: None,
            from: 0,
            next,
            more: false,
            rows,
        }))
    }
    fn catalog_rows() -> Vec<CatalogRow> {
        let row = |id: &str, kind| CatalogRow {
            id: id.into(),
            name: id.to_uppercase(),
            kind,
        };
        vec![
            row("anthropic", CatalogKind::Hosted("api.anthropic.com".into())),
            row("lmstudio", CatalogKind::Local),
            row("azure", CatalogKind::Unavailable("needs a resource".into())),
            row("custom", CatalogKind::Custom),
        ]
    }
    /// Answer the first Host request among `fx`.
    fn answer(s: &mut AppState, fx: &Effects, reply: HostReply) -> Effects {
        let Some(Effect::Host { id, .. }) = fx
            .iter()
            .find(|effect| matches!(effect, Effect::Host { .. }))
            .cloned()
        else {
            panic!("no request to answer: {fx:?}")
        };
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(reply),
                },
            }),
            Instant::now(),
        )
    }
    fn fail(s: &mut AppState, fx: &Effects, detail: &str) {
        let Some(Effect::Host { id, .. }) = fx
            .iter()
            .find(|effect| matches!(effect, Effect::Host { .. }))
            .cloned()
        else {
            panic!("no request to fail: {fx:?}")
        };
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Err(HostError::new(ErrorCode::Other, detail)),
                },
            }),
            Instant::now(),
        );
    }
    fn type_in(s: &mut AppState, field: FieldId, text: &str) -> Effects {
        reduce(
            s,
            Action::Ui(Ui::Field {
                field,
                value: Rc::new(text.into()),
                edit: 0,
            }),
            Instant::now(),
        )
    }
    fn submit(s: &mut AppState, form: u64, text: &str) -> Effects {
        reduce(
            s,
            Action::Ui(Ui::Secret {
                form,
                value: Secret::new(text.into()),
            }),
            Instant::now(),
        )
    }
    /// Settings open on the Models page; every read it asks for is answered from these rows.
    fn models_page(rows: Vec<RegisteredProvider>, list: Vec<CatalogModel>) -> AppState {
        let mut s = state();
        let mut fx = click(&mut s, ControlId::OpenSettings);
        while let Some(Effect::Host { op, .. }) = fx
            .iter()
            .find(|effect| matches!(effect, Effect::Host { .. }))
            .cloned()
        {
            let reply = match op {
                GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    ..
                } => providers(rows.clone()),
                GuiOp::Models { provider, .. } => models(&provider, list.clone()),
                GuiOp::Settings {
                    kind: SettingsKind::Extension,
                    ..
                } => HostReply::Settings(Box::new(SettingsPage {
                    page: Rows::Extension(vec![]),
                    from: 0,
                    next: 0,
                    more: false,
                })),
                GuiOp::ConfigState => HostReply::ConfigState(vec![]),
                other => panic!("unexpected {other:?}"),
            };
            fx = answer(&mut s, &fx, reply);
        }
        s
    }
    fn page_vm(s: &AppState) -> crate::app::vm::ModelsVm {
        let crate::app::vm::SettingsBody::Models(models) = crate::app::select::settings(s).body
        else {
            panic!("not the models page")
        };
        *models
    }
    #[test]
    fn missing_provider_key_is_inline_and_a_saving_form_keeps_its_provider() {
        let mut s = models_page(
            vec![provider_row("one", false), provider_row("two", false)],
            vec![],
        );
        let (id, first) = page_vm(&s).key.expect("a missing key needs no extra click");
        assert_eq!(id, "one");
        click(&mut s, ControlId::ProviderPick("two".into()));
        let (id, second) = page_vm(&s).key.unwrap();
        assert_eq!(id, "two");
        assert_ne!(first.form, second.form);
        let fx = submit(&mut s, second.form, "nonsecret fixture");
        click(&mut s, ControlId::ProviderPick("one".into()));
        assert_eq!(page_vm(&s).picked.as_deref(), Some("two"));
        assert!(matches!(&host_ops(&fx)[..],[GuiOp::SetProviderSecret{id,..}] if id=="two"));
        assert!(
            page_vm(&models_page(vec![provider_row("one", true)], vec![]))
                .key
                .is_none()
        );
    }
    #[test]
    fn custom_model_input_uses_the_existing_registration_approval_and_field_barrier() {
        let mut s = models_page(vec![provider_row("custom", true)], vec![]);
        assert!(page_vm(&s).custom);
        assert!(!page_vm(&s).can_add_model);
        type_in(&mut s, FieldId::CustomModel, "  typed-model  ");
        assert!(page_vm(&s).can_add_model);
        let fx = click(&mut s, ControlId::CustomModelEnable);
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::SetEnabled{provider,model,enabled:true}] if provider=="custom"&&model=="typed-model")
        );
        assert_eq!(
            ControlId::CustomModelEnable.input_dependency(),
            Some("custom-model".into())
        );
        assert!(
            host_ops(&click(&mut s, ControlId::CustomModelEnable)).is_empty(),
            "one approval at a time"
        );
        let mut other = models_page(vec![provider_row("anthropic", true)], vec![]);
        type_in(&mut other, FieldId::CustomModel, "typed-model");
        assert!(other.settings.custom_model.text.is_empty());
        assert!(host_ops(&click(&mut other, ControlId::CustomModelEnable)).is_empty());
        let mut s = models_page(vec![provider_row("custom", true)], vec![]);
        type_in(&mut s, FieldId::CustomModel, "x:online");
        assert!(!page_vm(&s).can_add_model);
        assert!(host_ops(&click(&mut s, ControlId::CustomModelEnable)).is_empty());
        let rejected = type_in(&mut s, FieldId::CustomModel, &"x".repeat(129));
        assert!(rejected.contains(&Effect::RejectField {
            field: FieldId::CustomModel,
            edit: 0
        }));
    }
    #[test]
    fn models_can_be_configured_without_a_project_but_no_session_probe_is_offered() {
        let mut s = models_page(
            vec![provider_row("one", true)],
            vec![model("enabled", true)],
        );
        s.host.workspace = None;
        assert!(!page_vm(&s).show_probe);
        assert!(host_ops(&click(&mut s, ControlId::ModelProbe("enabled".into()))).is_empty());
        assert!(
            host_ops(&click(
                &mut s,
                ControlId::ModelSwitch {
                    model: "enabled".into(),
                    enabled: false
                }
            ))
            .iter()
            .any(|op| matches!(op, GuiOp::SetEnabled { .. }))
        );
    }
    #[test]
    fn probe_results_belong_to_the_current_provider_and_model_and_do_not_change_approvals() {
        use crate::compat::ProbeResult;
        let mut s = models_page(
            vec![provider_row("one", true), provider_row("two", true)],
            vec![model("enabled", true), model("disabled", false)],
        );
        assert!(host_ops(&click(&mut s, ControlId::ModelProbe("disabled".into()))).is_empty());
        let fx = click(&mut s, ControlId::ModelProbe("enabled".into()));
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Probe{provider,model}] if provider=="one"&&model=="enabled")
        );
        assert_eq!(page_vm(&s).probe, Some(("enabled".into(), None)));
        assert!(host_ops(&click(&mut s, ControlId::ModelProbe("enabled".into()))).is_empty());
        click(&mut s, ControlId::ProviderPick("two".into()));
        answer(&mut s, &fx, HostReply::Probe(ProbeResult::Ok));
        assert!(s.settings.probe.is_none());
        let mut s = models_page(
            vec![provider_row("one", true)],
            vec![model("enabled", true)],
        );
        for result in [
            ProbeResult::Ok,
            ProbeResult::AuthFailed,
            ProbeResult::Unreachable,
            ProbeResult::ModelNotFound,
            ProbeResult::RateLimited,
        ] {
            let fx = click(&mut s, ControlId::ModelProbe("enabled".into()));
            answer(&mut s, &fx, HostReply::Probe(result));
            assert_eq!(page_vm(&s).probe, Some(("enabled".into(), Some(result))));
            assert!(!native_busy(&s));
            assert!(s.settings.key.is_none());
        }
        let fx = click(&mut s, ControlId::ModelProbe("enabled".into()));
        fail(&mut s, &fx, "server-secret-marker");
        assert_eq!(
            page_vm(&s).probe,
            Some(("enabled".into(), Some(ProbeResult::Unreachable)))
        );
        assert!(s.toasts.is_empty());
        assert!(!format!("{:?}", s.settings).contains("server-secret-marker"));
        models::changed(&mut s);
        assert!(
            s.settings.probe.is_none(),
            "registration and key changes invalidate diagnostics"
        );
    }
    #[test]
    fn probe_result_cannot_survive_provider_roundtrip_or_dialog_reopen() {
        for reopen in [false, true] {
            let mut s = models_page(
                vec![provider_row("one", true), provider_row("two", true)],
                vec![model("enabled", true)],
            );
            let fx = click(&mut s, ControlId::ModelProbe("enabled".into()));
            s.settings.probe_next = Some(("one".into(), Some("enabled".into())));
            if reopen {
                click(&mut s, ControlId::SettingsClose);
                click(&mut s, ControlId::OpenSettings);
            } else {
                click(&mut s, ControlId::ProviderPick("two".into()));
                click(&mut s, ControlId::ProviderPick("one".into()));
            }
            assert!(native_busy(&s), "the actor still owns the old request");
            answer(
                &mut s,
                &fx,
                HostReply::Probe(crate::compat::ProbeResult::Ok),
            );
            assert!(
                s.settings.probe.is_none() && s.settings.probe_next.is_none(),
                "neither a result nor queued automatic check can be revived for another provider"
            );
        }
    }
    #[test]
    fn model_inventory_demand_waits_for_a_retired_probe_then_resumes() {
        let mut s = models_page(
            vec![provider_row("one", true), provider_row("two", true)],
            vec![model("enabled", true)],
        );
        let probe = click(&mut s, ControlId::ModelProbe("enabled".into()));
        let switched = click(&mut s, ControlId::ProviderPick("two".into()));
        assert!(
            !host_ops(&switched)
                .iter()
                .any(|op| matches!(op, GuiOp::Models { .. }))
        );
        assert!(s.settings.need.models);
        assert!(page_vm(&s).probe.is_none());
        let resumed = answer(
            &mut s,
            &probe,
            HostReply::Probe(crate::compat::ProbeResult::Ok),
        );
        assert!(matches!(&host_ops(&resumed)[..],[GuiOp::Models{provider,..}] if provider=="two"));
        answer(&mut s, &resumed, models("two", vec![model("new", false)]));
        assert_eq!(page_vm(&s).models[0].id, "new");
        assert!(s.settings.models_failed.is_none());
    }
    #[test]
    fn deferred_operation_lifetimes_preserve_their_distinct_deadlines_and_serial_ownership() {
        let now = Instant::now();
        let mut s = state();
        for (tag, seconds, serial) in [
            (
                RequestTag::Registry {
                    added: None,
                    focus: None,
                },
                605,
                true,
            ),
            (RequestTag::PickFolder, 125, true),
            (
                RequestTag::Models {
                    provider: "p".into(),
                    refresh: false,
                },
                120,
                false,
            ),
            (RequestTag::ConfigState, 120, false),
            (RequestTag::Probe(Some(("p".into(), "m".into()))), 20, true),
        ] {
            let pending = PendingEffect::new(tag, now);
            assert_eq!(pending.deadline.duration_since(now).as_secs(), seconds);
            s.requests.insert(RequestId(1), pending);
            assert_eq!(native_busy(&s), serial);
            s.requests.clear();
        }
        for (op, tag) in [
            (GuiOp::PickFolder, RequestTag::PickFolder),
            (
                GuiOp::Probe {
                    provider: "p".into(),
                    model: "m".into(),
                },
                RequestTag::Probe(Some(("p".into(), "m".into()))),
            ),
            (
                GuiOp::Models {
                    provider: "p".into(),
                    from: 0,
                    refresh: false,
                    filter: String::new(),
                    all: false,
                },
                RequestTag::Models {
                    provider: "p".into(),
                    refresh: false,
                },
            ),
            (
                GuiOp::SetEnabled {
                    provider: "p".into(),
                    model: "m".into(),
                    enabled: true,
                },
                RequestTag::Registry {
                    added: None,
                    focus: None,
                },
            ),
            (GuiOp::Status, RequestTag::Ready),
        ] {
            assert_eq!(op.wait(), tag.wait());
        }
        assert_eq!(Wait::Approval.actor_seconds(), 600);
        assert_eq!(Wait::Approval.page_seconds(), 605);
        assert!(Wait::Probe.actor_seconds() < Wait::Probe.page_seconds());
    }
    #[test]
    fn the_models_page_reads_providers_first_then_the_shown_providers_models() {
        let mut s = state();
        let fx = click(&mut s, ControlId::OpenSettings);
        assert!(
            matches!(
                host_ops(&fx)[..],
                [GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    from: 0,
                    max: 16
                }]
            ),
            "{fx:?}"
        );
        let fx = answer(
            &mut s,
            &fx,
            providers(vec![provider_row("one", true), provider_row("two", false)]),
        );
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Models{provider,from:0,refresh:false,..}] if provider=="one"),
            "opening uses the Host listing TTL: {fx:?}"
        );
        click(&mut s, ControlId::ProviderPick("two".into()));
        let fx = answer(&mut s, &fx, models("one", vec![model("a", true)]));
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Models{provider,refresh:false,..}] if provider=="two"),
            "the late page of the first provider is replaced: {fx:?}"
        );
        let page = page_vm(&s);
        assert!(
            page.models.is_empty() && page.loading,
            "another provider's rows are never shown"
        );
        assert_eq!(page.picked.as_deref(), Some("two"));
    }
    #[test]
    fn cached_models_render_before_refresh_and_other_settings_reads_continue() {
        let mut s = state();
        let opened = click(&mut s, ControlId::OpenSettings);
        let read = answer(&mut s, &opened, providers(vec![provider_row("one", true)]));
        let HostReply::Models(mut page) = models("one", vec![model("past-model", true)]) else {
            unreachable!()
        };
        page.stale = true;
        page.source = "cached".into();
        let effects = answer(&mut s, &read, HostReply::Models(page));
        assert_eq!(page_vm(&s).models[0].id, "past-model");
        assert!(
            host_ops(&effects)
                .iter()
                .any(|op| matches!(op, GuiOp::Models { refresh: true, .. })),
            "refresh starts after cached rows are accepted"
        );
        assert!(
            host_ops(&effects).iter().any(|op| matches!(
                op,
                GuiOp::Settings {
                    kind: SettingsKind::Extension,
                    ..
                }
            )),
            "refresh does not stall independent settings reads"
        );
        assert_eq!(
            page_vm(&s).models[0].id,
            "past-model",
            "held refresh keeps the usable rows"
        );
    }
    #[test]
    fn no_provider_shows_no_model() {
        let s = models_page(vec![], vec![model("stale", true)]);
        let page = page_vm(&s);
        assert!(
            page.providers.is_empty() && page.picked.is_none() && page.models.is_empty(),
            "the model step lists nothing before a provider"
        );
        assert!(!page.loading, "nothing is being read either");
    }
    #[test]
    fn a_model_failure_belongs_to_the_current_provider() {
        let mut s = models_page(
            vec![provider_row("one", true), provider_row("two", true)],
            vec![],
        );
        let fx = click(&mut s, ControlId::ModelsRefresh);
        click(&mut s, ControlId::ProviderPick("two".into()));
        fail(&mut s, &fx, "old provider failed");
        let page = page_vm(&s);
        assert_eq!(page.picked.as_deref(), Some("two"));
        assert!(
            page.failed.is_none() && page.loading,
            "a retired provider cannot publish an error into the new provider's page"
        );
        assert!(
            s.toasts.is_empty(),
            "a retired read has no other error owner"
        );
    }
    #[test]
    fn a_held_draft_disables_only_session_switches_without_claiming_to_be_busy() {
        let mut s = state();
        reduce(
            &mut s,
            Action::Host(facts_at("live:1", None, false)),
            Instant::now(),
        );
        type_text(&mut s, "live:1", "keep me");
        assert!(live_draft(&s));
        assert!(!crate::app::select::folder(&s).busy_open);
        assert!(crate::app::select::project(&s).can_open);
        let new = crate::app::select::new_session(&s);
        assert!(!new.busy && !new.can_start && new.note.is_some());
        click(&mut s, ControlId::ProjectName);
        type_in(&mut s, FieldId::FolderPath, "/another/project");
        assert!(crate::app::select::folder(&s).can_open);
        assert!(
            host_ops(&click(&mut s, ControlId::FolderOpen))
                .iter()
                .any(|op| matches!(op, GuiOp::OpenWorkspace { .. }))
        );
        assert_eq!(s.composers[&key("live:1")].text.as_str(), "keep me");
    }
    #[test]
    fn a_recent_canonical_folder_is_editable_without_the_windows_device_prefix() {
        let mut s = state();
        s.prefs.recent.push(r"\\?\C:\Users\me\Desktop".into());
        click(&mut s, ControlId::ProjectName);
        click(&mut s, ControlId::FolderRecent(0));
        assert_eq!(s.folder.text.as_str(), r"C:\Users\me\Desktop");
        assert!(
            host_ops(&click(&mut s, ControlId::FolderOpen))
                .iter()
                .any(|op| matches!(op,GuiOp::OpenWorkspace{path} if path==r"C:\Users\me\Desktop"))
        );
    }
    #[test]
    fn failed_settings_reads_end_loading_and_retry_the_selected_page() {
        for page in [Page::Models, Page::Permissions, Page::Extensions] {
            let mut s = state();
            s.host.workspace = Some("/project".into());
            click(&mut s, ControlId::OpenSettings);
            click(&mut s, ControlId::SettingsNav { page, ext: None });
            for _ in 0..8 {
                let Some(id) = s
                    .requests
                    .iter()
                    .find_map(|(id, p)| dialog_read(&p.tag).then_some(*id))
                else {
                    break;
                };
                let epoch = s.host.epoch;
                reduce(
                    &mut s,
                    Action::Host(HostMsg {
                        epoch,
                        body: HostBody::Reply {
                            id,
                            result: Err(HostError::new(ErrorCode::Io, "unavailable")),
                        },
                    }),
                    Instant::now(),
                );
            }
            assert!(!busy(&s, dialog_read));
            assert!(
                matches!(
                    crate::app::select::settings(&s).body,
                    crate::app::vm::SettingsBody::Unavailable
                ),
                "{page:?}"
            );
            let retry = click(&mut s, ControlId::SettingsNav { page, ext: None });
            assert!(
                host_ops(&retry).iter().any(|op| matches!(
                    (page, op),
                    (
                        Page::Models,
                        GuiOp::Settings {
                            kind: SettingsKind::Provider,
                            ..
                        }
                    ) | (Page::Permissions, GuiOp::Permissions { .. })
                        | (
                            Page::Extensions,
                            GuiOp::Settings {
                                kind: SettingsKind::Extension,
                                ..
                            }
                        )
                )),
                "{page:?}: {retry:?}"
            );
            assert!(matches!(
                crate::app::select::settings(&s).body,
                crate::app::vm::SettingsBody::Loading
            ));
        }
        let mut s = state();
        s.host.workspace = None;
        let effects = click(&mut s, ControlId::OpenSettings);
        assert!(
            host_ops(&effects).iter().any(|op| matches!(
                op,
                GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    ..
                }
            )),
            "user settings do not require a project"
        );
    }
    #[test]
    fn settings_cache_presence_preserves_empty_and_paged_results() {
        let mut s = state();
        s.settings.page = Page::Extensions;
        assert!(matches!(
            crate::app::select::settings(&s).body,
            crate::app::vm::SettingsBody::Unavailable
        ));
        let page = |from, rows: Vec<RegisteredExtension>, more| SettingsPage {
            next: from + rows.len(),
            from,
            more,
            page: Rows::Extension(rows),
        };
        cache_extensions(&mut s.settings, &page(0, vec![], false));
        assert!(
            matches!(crate::app::select::settings(&s).body,crate::app::vm::SettingsBody::Extensions{rows,more:false} if rows.is_empty()),
            "a loaded empty cache differs from one never read"
        );
        let row = |id: &str| RegisteredExtension {
            id: id.into(),
            form: "native".into(),
            hash: None,
            enabled: true,
            tools: 0,
            builders: 0,
            roles: 0,
        };
        cache_extensions(&mut s.settings, &page(0, vec![row("one")], true));
        cache_extensions(&mut s.settings, &page(1, vec![row("two")], false));
        assert!(
            matches!(crate::app::select::settings(&s).body,crate::app::vm::SettingsBody::Extensions{rows,more:false} if rows.iter().map(|r|r.id.as_str()).collect::<Vec<_>>()==["one","two"])
        );
    }
    fn plugin(name: &str, enabled: bool) -> RegisteredPlugin {
        RegisteredPlugin {
            name: name.into(),
            version: serde_json::json!("1.2.0"),
            description: serde_json::Value::Null,
            source: "/src/fixture".into(),
            commit: None,
            skills: vec!["skills/a".into(), "skills/b".into()],
            mcp: vec![PluginMcp {
                name: format!("{name}-srv"),
                enabled,
                unavailable: None,
            }],
            unsupported: vec!["hooks".into()],
            enabled,
        }
    }
    fn plugin_reply(rows: Vec<RegisteredPlugin>) -> HostReply {
        HostReply::Settings(Box::new(SettingsPage {
            next: rows.len(),
            from: 0,
            more: false,
            page: Rows::Plugin(rows),
        }))
    }
    fn plugins_vm(s: &AppState) -> crate::app::vm::PluginsVm {
        match crate::app::select::settings(s).body {
            crate::app::vm::SettingsBody::Plugins(vm) => *vm,
            body => panic!("not the plugins page: {body:?}"),
        }
    }
    fn plugin_read(fx: &Effects) -> bool {
        host_ops(fx).iter().any(|op| {
            matches!(
                op,
                GuiOp::Settings {
                    kind: SettingsKind::Plugin,
                    ..
                }
            )
        })
    }
    fn plugins_page(rows: Vec<RegisteredPlugin>) -> AppState {
        let mut s = models_page(vec![], vec![]);
        let fx = click(
            &mut s,
            ControlId::SettingsNav {
                page: Page::Plugins,
                ext: None,
            },
        );
        assert!(plugin_read(&fx), "{fx:?}");
        answer(&mut s, &fx, plugin_reply(rows));
        s
    }
    fn type_field(s: &mut AppState, field: FieldId, text: &str) {
        reduce(
            s,
            Action::Ui(Ui::Field {
                field,
                value: Rc::new(text.into()),
                edit: 0,
            }),
            Instant::now(),
        );
    }
    #[test]
    fn a_plugin_page_arrives_and_its_rows_show_counts_with_parts_left_out_folded() {
        let mut s = models_page(vec![], vec![]);
        s.settings.page = Page::Plugins;
        assert!(matches!(
            crate::app::select::settings(&s).body,
            crate::app::vm::SettingsBody::Unavailable
        ));
        let s = plugins_page(vec![plugin("alpha-kit", false)]);
        let vm = plugins_vm(&s);
        let row = &vm.rows[0];
        assert_eq!(row.name, "alpha-kit");
        assert!(
            row.summary.contains("1.2.0")
                && row.summary.contains("2")
                && row.summary.contains("MCP 1")
        );
        assert_eq!(row.notes, ["hooks"]);
        assert!(!row.enabled && !row.removing && vm.pager.is_none() && vm.error.is_none());
        assert!(!vm.can_install, "nothing typed yet");
        let empty = plugins_page(vec![]);
        assert!(
            plugins_vm(&empty).rows.is_empty(),
            "a read empty list is shown, not loading"
        );
    }
    #[test]
    fn a_plugin_switch_waits_on_approval_then_reads_the_list_again() {
        let mut s = plugins_page(vec![plugin("alpha-kit", false)]);
        let fx = click(
            &mut s,
            ControlId::PluginSwitch {
                name: "alpha-kit".into(),
                enabled: true,
            },
        );
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op,GuiOp::SetPlugin{name,enabled:true} if name=="alpha-kit"))
        );
        assert!(busy(&s, |tag| matches!(
            tag,
            RequestTag::Plugin { install: false }
        )));
        assert!(
            native_busy(&s),
            "a plugin change is serial like every approval"
        );
        let fx = answer(&mut s, &fx, HostReply::Ack);
        assert!(plugin_read(&fx), "{fx:?}");
        answer(&mut s, &fx, plugin_reply(vec![plugin("alpha-kit", true)]));
        assert!(plugins_vm(&s).rows[0].enabled);
    }
    #[test]
    fn a_plugin_install_failure_shows_in_place_and_success_clears_the_form() {
        let mut s = plugins_page(vec![]);
        assert!(
            host_ops(&click(&mut s, ControlId::PluginInstall)).is_empty(),
            "no source, nothing sent"
        );
        type_field(
            &mut s,
            FieldId::PluginSource,
            "  https://example.invalid/kit.git ",
        );
        assert!(plugins_vm(&s).can_install);
        let fx = click(&mut s, ControlId::PluginInstall);
        assert!(host_ops(&fx).iter().any(|op| matches!(op,GuiOp::InstallPlugin{source,name:None} if source=="https://example.invalid/kit.git")));
        fail(&mut s, &fx, "plugin clone failed");
        assert_eq!(plugins_vm(&s).error.as_deref(), Some("plugin clone failed"));
        assert!(s.toasts.is_empty(), "the install form owns this error");
        assert_eq!(
            s.settings.plugin_source.text.as_str(),
            "  https://example.invalid/kit.git ",
            "a failure keeps what was typed"
        );
        type_field(&mut s, FieldId::PluginName, "beta-kit");
        let fx = click(&mut s, ControlId::PluginInstall);
        assert!(
            plugins_vm(&s).error.is_none(),
            "a new attempt clears the old error"
        );
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op,GuiOp::InstallPlugin{name:Some(n),..} if n=="beta-kit"))
        );
        let fx = answer(&mut s, &fx, HostReply::Ack);
        // The read the failure started is still in flight, so the list is read again once it lands.
        assert!(plugin_read(&fx) || s.settings.need.plugins, "{fx:?}");
        assert!(s.settings.plugin_source.text.is_empty() && s.settings.plugin_name.text.is_empty());
    }
    #[test]
    fn removing_a_plugin_asks_twice() {
        let mut s = plugins_page(vec![plugin("alpha-kit", false)]);
        let remove = ControlId::PluginRemove("alpha-kit".into());
        assert!(host_ops(&click(&mut s, remove.clone())).is_empty());
        assert!(plugins_vm(&s).rows[0].removing);
        let fx = click(&mut s, remove);
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op,GuiOp::RemovePlugin{name} if name=="alpha-kit"))
        );
        fail(&mut s, &fx, "stop the session before managing plugins");
        assert!(
            !plugins_vm(&s).rows[0].removing,
            "a refused removal asks again"
        );
        assert!(
            !s.toasts.is_empty(),
            "a refused switch or removal is a normal error"
        );
    }
    #[test]
    fn a_shown_model_belongs_to_the_picked_provider() {
        let mut s = models_page(
            vec![provider_row("one", true), provider_row("two", true)],
            vec![model("a", true)],
        );
        assert_eq!(
            page_vm(&s)
                .models
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
        s.settings.models = Some(ModelsPage {
            provider: "two".into(),
            source: "fetched".into(),
            stale: false,
            fallback: None,
            from: 0,
            next: 1,
            more: false,
            rows: vec![model("b", true)],
        });
        assert!(
            page_vm(&s).models.is_empty(),
            "a page that holds another provider's rows shows none of them"
        );
    }
    #[test]
    fn a_model_switch_is_a_native_request_for_the_shown_provider_that_keeps_the_keyboard_focus() {
        let mut s = models_page(
            vec![provider_row("one", true)],
            vec![model("a", true), model("b", false)],
        );
        let on = page_vm(&s).models;
        assert_eq!((on[0].enabled, on[1].enabled), (true, false));
        let fx = click(
            &mut s,
            ControlId::ModelSwitch {
                model: "b".into(),
                enabled: true,
            },
        );
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::SetEnabled{provider,model,enabled:true}] if provider=="one"&&model=="b"),
            "{fx:?}"
        );
        assert!(
            host_ops(&click(
                &mut s,
                ControlId::ModelSwitch {
                    model: "a".into(),
                    enabled: false
                }
            ))
            .is_empty(),
            "one native request at a time"
        );
        let fx = answer(&mut s, &fx, HostReply::Ack);
        assert!(
            !fx.iter()
                .any(|effect| matches!(effect, Effect::Focus { .. })),
            "the updated switch does not exist at ACK time: {fx:?}"
        );
        assert!(
            host_ops(&fx).iter().any(|op| matches!(
                op,
                GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    ..
                }
            )),
            "the lists are read again: {fx:?}"
        );
        let fx = answer(&mut s, &fx, providers(vec![provider_row("one", true)]));
        let fx = answer(
            &mut s,
            &fx,
            models(
                "one",
                vec![
                    model("a", true),
                    CatalogModel {
                        selected: true,
                        ..model("b", true)
                    },
                ],
            ),
        );
        assert!(fx.iter().any(|effect|matches!(effect,Effect::Focus{target:FocusTarget{key:ControlId::ModelSwitch{model,enabled:true},..},..} if model=="b")),"focus follows the refreshed row: {fx:?}");
    }
    #[test]
    fn refresh_bypasses_host_ttl_and_never_enables_anything() {
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        let fx = click(&mut s, ControlId::ModelsRefresh);
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Models{provider,from:0,refresh:true,..}] if provider=="one"),
            "{fx:?}"
        );
        assert!(page_vm(&s).fetching, "the page says it is fetching");
        assert!(
            host_ops(&click(&mut s, ControlId::ModelsRefresh)).is_empty(),
            "one fetch at a time"
        );
        let mut fetched = ModelsPage {
            provider: "one".into(),
            source: "fetched".into(),
            stale: false,
            fallback: None,
            from: 0,
            next: 2,
            more: false,
            rows: vec![model("a", true), model("z", false)],
        };
        let fx = answer(&mut s, &fx, HostReply::Models(Box::new(fetched.clone())));
        assert!(
            matches!(&host_ops(&fx)[..], [GuiOp::Models { refresh: false, .. }]),
            "refresh reprojects the current query from the Host cache: {fx:?}"
        );
        answer(&mut s, &fx, HostReply::Models(Box::new(fetched.clone())));
        let page = page_vm(&s);
        assert!(!page.fetching && page.note.is_some());
        assert_eq!(
            page.models
                .iter()
                .map(|row| (row.id.as_str(), row.enabled))
                .collect::<Vec<_>>(),
            [("a", true), ("z", false)],
            "a fetched model is listed but stays off"
        );
        fetched.fallback = Some("timeout".into());
        fetched.source = "representative".into();
        let fx = click(&mut s, ControlId::ModelsRefresh);
        let fx = answer(&mut s, &fx, HostReply::Models(Box::new(fetched.clone())));
        answer(&mut s, &fx, HostReply::Models(Box::new(fetched.clone())));
        let note = page_vm(&s).note.expect("a failed fetch is one line");
        assert_eq!(note.0, crate::screens::settings_text::MODELS_NOTE_FAILED);
        assert_eq!(note.1, "timeout");
        fetched.source = "cached".into();
        let fx = click(&mut s, ControlId::ModelsRefresh);
        let fx = answer(&mut s, &fx, HostReply::Models(Box::new(fetched.clone())));
        answer(&mut s, &fx, HostReply::Models(Box::new(fetched)));
        let note = page_vm(&s)
            .note
            .expect("a retained cache explains the failed refresh");
        assert_eq!(
            note.0,
            crate::screens::settings_text::MODELS_NOTE_CACHED_FAILED
        );
        assert_eq!(note.1, "timeout");
    }
    #[test]
    fn a_refresh_reprojects_the_current_model_filter_instead_of_its_old_rows() {
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        let refresh = click(&mut s, ControlId::ModelsRefresh);
        type_in(&mut s, FieldId::ModelFilter, "newest query");
        let read = answer(
            &mut s,
            &refresh,
            models("one", vec![model("old-query-result", false)]),
        );
        assert_eq!(
            page_vm(&s).models[0].id,
            "a",
            "refresh cannot publish rows of its old query"
        );
        assert!(
            matches!(&host_ops(&read)[..],[GuiOp::Models{refresh:false,filter,..}] if filter=="newest query")
        );
        answer(
            &mut s,
            &read,
            models("one", vec![model("current-result", false)]),
        );
        assert_eq!(page_vm(&s).models[0].id, "current-result");
    }
    #[test]
    fn older_models_toggle_requests_a_new_page_and_missing_enabled_models_are_annotated() {
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        let fx = click(&mut s, ControlId::ModelsOlder);
        assert!(s.settings.models_all);
        assert!(matches!(
            &host_ops(&fx)[..],
            [GuiOp::Models {
                all: true,
                from: 0,
                ..
            }]
        ));
        let mut missing = model("a", true);
        missing.no_longer_listed = true;
        answer(&mut s, &fx, models("one", vec![missing]));
        s.prefs.language = crate::text::Choice::En;
        assert!(page_vm(&s).models[0].hint.contains("no longer listed"));
        assert!(page_vm(&s).models_all);
        let fx = click(&mut s, ControlId::ModelsOlder);
        assert!(matches!(
            &host_ops(&fx)[..],
            [GuiOp::Models {
                all: false,
                from: 0,
                ..
            }]
        ));
    }
    #[test]
    fn the_models_hint_shows_context_thinking_tools_and_images_as_small_text() {
        let mut s = models_page(
            vec![provider_row("one", true)],
            vec![
                CatalogModel {
                    image: true,
                    ..model("a", true)
                },
                CatalogModel {
                    context: 1_048_576,
                    reasoning: false,
                    tools: false,
                    estimated: true,
                    ..model("b", false)
                },
            ],
        );
        s.prefs.language = crate::text::Choice::En;
        let rows = page_vm(&s).models;
        assert_eq!(rows[0].hint, "200K context · thinking · tools · images");
        assert_eq!(rows[1].hint, "~1.0M context");
        s.prefs.language = crate::text::Choice::Ja;
        assert!(
            page_vm(&s).models[0].hint.contains("200K")
                && !page_vm(&s).models[0].hint.contains("context")
        );
    }
    #[test]
    fn a_failed_model_read_says_so_once_and_the_missing_extension_is_named() {
        let mut s = models_page(vec![provider_row("one", true)], vec![]);
        let fx = click(&mut s, ControlId::ModelsRefresh);
        fail(&mut s, &fx, "provider_catalog_disabled");
        let page = page_vm(&s);
        assert!(page.needs_extension && page.failed.is_some() && !page.loading && !page.fetching);
        assert!(
            s.toasts.is_empty(),
            "the Models page already owns this error"
        );
        let fx = click(
            &mut s,
            ControlId::ExtensionSwitch {
                name: "provider_catalog".into(),
                enabled: true,
            },
        );
        assert!(host_ops(&fx).iter().any(
            |op| matches!(op,GuiOp::SetExtension{name,enabled:true} if name=="provider_catalog")
        ));
        let fx = answer(&mut s, &fx, HostReply::Ack);
        assert!(
            s.picker.stale
                && host_ops(&fx).iter().any(|op| matches!(
                    op,
                    GuiOp::Settings {
                        kind: SettingsKind::Provider,
                        ..
                    }
                )),
            "an extension change invalidates model inventory: {fx:?}"
        );
    }
    #[test]
    fn adding_a_provider_asks_only_what_the_entry_needs_and_sends_ids_never_a_key() {
        let mut s = models_page(vec![], vec![]);
        let fx = click(&mut s, ControlId::ProviderAdd);
        assert!(s.settings.add.is_some());
        assert!(matches!(host_ops(&fx)[..], [GuiOp::Catalog]), "{fx:?}");
        answer(&mut s, &fx, HostReply::Catalog(catalog_rows()));
        let add = page_vm(&s).add.expect("the add panel");
        assert_eq!(
            add.rows
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["anthropic", "lmstudio", "azure", "custom"]
        );
        assert!(
            !add.rows[2].available
                && add.rows[2].title == "needs a resource"
                && add.rows[0].hint == "api.anthropic.com",
            "the destination is the hint; an entry that cannot be added keeps the catalog's reason"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::CatalogPick("azure".into()))).is_empty()
                && s.settings.add.as_ref().unwrap().chosen.is_none(),
            "an unavailable entry is not picked"
        );
        type_in(&mut s, FieldId::CatalogSearch, "lm");
        assert_eq!(
            page_vm(&s).add.unwrap().rows.len(),
            1,
            "the search narrows the list"
        );
        type_in(&mut s, FieldId::CatalogSearch, "");
        click(&mut s, ControlId::CatalogPick("anthropic".into()));
        let chosen = page_vm(&s).add.unwrap().chosen.unwrap();
        assert!(chosen.needs_key && !chosen.custom && chosen.can_confirm);
        let key = chosen.key.expect("a hosted entry shows the key field");
        assert!(
            host_ops(&click(&mut s, ControlId::AddConfirm)).is_empty(),
            "a hosted entry is added only with its key"
        );
        assert!(
            host_ops(&submit(&mut s, key.form + 1, "nonsecret fixture")).is_empty(),
            "a submit that names another form changes nothing"
        );
        let fx = submit(&mut s, key.form, "nonsecret fixture");
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::AddProvider{catalog_id,custom_base_url:None,keyless:false,key:Some(_)}] if catalog_id=="anthropic"),
            "the catalog id and the one-time key leave the page: {fx:?}"
        );
        assert!(
            !format!("{s:?}").contains("nonsecret"),
            "no state holds the key"
        );
        assert!(
            host_ops(&submit(&mut s, key.form, "again")).is_empty(),
            "one native request at a time, and a form is used once"
        );
        let fx = answer(&mut s, &fx, HostReply::Ack);
        let fx = answer(&mut s, &fx, providers(vec![provider_row("other", false)]));
        assert!(
            s.settings.add.is_some() && s.settings.provider_pick.is_none(),
            "{fx:?}"
        );
        assert!(
            page_vm(&s)
                .add
                .unwrap()
                .chosen
                .unwrap()
                .key
                .is_some_and(|key| !key.saving),
            "a provider that never appeared leaves the form ready to submit again"
        );
        let fx = submit(&mut s, key.form, "nonsecret fixture again");
        let fx = answer(&mut s, &fx, HostReply::Ack);
        let fx = answer(
            &mut s,
            &fx,
            providers(vec![
                provider_row("other", false),
                provider_row("anthropic", true),
            ]),
        );
        assert!(
            s.settings.add.is_none() && s.settings.provider_pick.as_deref() == Some("anthropic"),
            "the provider just added is shown, with its models next: {fx:?}"
        );
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Models{provider,refresh:false,..}] if provider=="anthropic")
        );
    }
    #[test]
    fn a_provider_key_is_submitted_once_from_its_own_form_and_no_state_keeps_it() {
        let mut s = models_page(vec![provider_row("one", false)], vec![model("a", false)]);
        let fx = click(&mut s, ControlId::ProviderSecret("one".into()));
        assert!(
            host_ops(&fx).is_empty(),
            "opening the form asks the Host for nothing: no window, no request"
        );
        let (provider, key) = page_vm(&s).key.expect("the form of the provider");
        assert_eq!((provider.as_str(), key.saving), ("one", false));
        assert!(
            fx.iter().any(|effect| matches!(
                effect,
                Effect::Focus {
                    target: FocusTarget {
                        key: ControlId::KeyInput,
                        ..
                    },
                    ..
                }
            )),
            "the field takes focus: {fx:?}"
        );
        assert!(
            host_ops(&submit(&mut s, key.form + 1, "nonsecret fixture")).is_empty()
                && host_ops(&submit(&mut s, 0, "nonsecret fixture")).is_empty(),
            "a number nobody issued is refused"
        );
        let fx = submit(&mut s, key.form, "nonsecret fixture");
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::SetProviderSecret{id,..}] if id=="one"),
            "{fx:?}"
        );
        assert!(
            !format!("{s:?}{fx:?}").contains("nonsecret"),
            "neither the state nor the effects print the key"
        );
        assert!(
            page_vm(&s).key.is_some_and(|(_, key)| key.saving),
            "the form shows that it is saving"
        );
        assert!(
            host_ops(&submit(&mut s, key.form, "nonsecret fixture")).is_empty(),
            "a form is submitted once"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::KeyCancel)).is_empty() && page_vm(&s).key.is_some(),
            "cancel waits while saving"
        );
        let after = answer(&mut s, &fx, HostReply::Ack);
        assert!(
            page_vm(&s).key.is_none() && s.settings.probe_next.is_some(),
            "saved: the form is gone and only the fact remains"
        );
        assert!(
            host_ops(&after).iter().any(|op| matches!(
                op,
                GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    ..
                }
            )),
            "the provider list is read again: {after:?}"
        );
        assert!(
            host_ops(&submit(&mut s, key.form, "nonsecret fixture")).is_empty(),
            "a closed form accepts nothing"
        );
        // A failed save leaves the form to try again; Cancel closes it and gives focus back to its button.
        click(&mut s, ControlId::ProviderSecret("one".into()));
        let again = page_vm(&s).key.unwrap().1.form;
        assert_ne!(again, key.form, "every form has its own number");
        let fx = submit(&mut s, again, "nonsecret fixture");
        fail(&mut s, &fx, "provider secret write failed");
        assert!(
            page_vm(&s)
                .key
                .is_some_and(|(_, key)| !key.saving && key.form == again)
        );
        let fx = click(&mut s, ControlId::KeyCancel);
        assert!(page_vm(&s).key.is_none()&&fx.iter().any(|effect|matches!(effect,Effect::Focus{target:FocusTarget{key:ControlId::ProviderSecret(id),..},..} if id=="one")),"{fx:?}");
        // Busy with another change: the submit is refused with a message, and nothing was kept.
        click(
            &mut s,
            ControlId::ModelSwitch {
                model: "a".into(),
                enabled: true,
            },
        );
        click(&mut s, ControlId::ProviderSecret("one".into()));
        assert!(
            page_vm(&s).key.is_none(),
            "no form opens while another change waits for its card"
        );
    }
    // Mirrors of `Log10.Gui.Registration` (the key field model, D-G21).
    #[test]
    fn a_form_is_submitted_once() {
        let mut s = models_page(vec![provider_row("one", false)], vec![]);
        click(&mut s, ControlId::ProviderSecret("one".into()));
        let form = s.settings.key.as_ref().unwrap().form;
        assert_eq!(
            host_ops(&submit(&mut s, form, "nonsecret fixture")).len(),
            1
        );
        for _ in 0..2 {
            assert!(
                host_ops(&submit(&mut s, form, "nonsecret fixture")).is_empty(),
                "the same form never sends a second key"
            );
        }
    }
    #[test]
    fn no_step_writes_the_page_store() {
        let mut s = models_page(vec![provider_row("one", false)], vec![]);
        click(&mut s, ControlId::ProviderSecret("one".into()));
        let form = s.settings.key.as_ref().unwrap().form;
        let mut seen = vec![format!("{s:?}")];
        let fx = submit(&mut s, form, "nonsecret fixture");
        seen.push(format!("{s:?}{:?}", host_ops(&fx).len()));
        fail(&mut s, &fx, "provider secret write failed");
        seen.push(format!("{s:?}"));
        let fx = submit(&mut s, form, "nonsecret fixture again");
        seen.push(format!("{s:?}"));
        answer(&mut s, &fx, HostReply::Ack);
        seen.push(format!("{s:?}"));
        type_in(&mut s, FieldId::ModelFilter, "x");
        seen.push(format!("{s:?}"));
        assert!(
            seen.iter().all(|state| !state.contains("nonsecret")),
            "no state, view model or toast holds the key after any step: {seen:?}"
        );
    }
    #[test]
    fn the_key_is_absent_after_the_submit_is_consumed() {
        let mut s = models_page(vec![provider_row("one", false)], vec![]);
        click(&mut s, ControlId::ProviderSecret("one".into()));
        let form = s.settings.key.as_ref().unwrap().form;
        let fx = submit(&mut s, form, "nonsecret fixture");
        let sent = format!("{:?}", host_ops(&fx));
        let after = answer(&mut s, &fx, HostReply::Ack);
        let page = format!(
            "{:?}{:?}{:?}",
            s,
            crate::app::select::settings(&s),
            s.toasts
        );
        assert!(
            sent.contains("Secret(..)")
                && !sent.contains("fixture")
                && !page.contains("fixture")
                && !format!("{after:?}").contains("fixture"),
            "after the Host took it the key is in no state, view model, toast or effect"
        );
    }
    #[test]
    fn a_closed_form_keeps_no_entry() {
        let mut s = models_page(vec![provider_row("one", false)], vec![]);
        click(&mut s, ControlId::ProviderSecret("one".into()));
        let form = s.settings.key.as_ref().unwrap().form;
        click(&mut s, ControlId::SettingsClose);
        click(&mut s, ControlId::OpenSettings);
        assert!(
            s.settings.key.is_none()
                && host_ops(&submit(&mut s, form, "nonsecret fixture")).is_empty(),
            "a submit typed into a form that is gone is dropped, never sent"
        );
        let mut other = models_page(vec![provider_row("one", false)], vec![]);
        click(&mut other, ControlId::ProviderSecret("one".into()));
        let form = other.settings.key.as_ref().unwrap().form;
        click(&mut other, ControlId::KeyCancel);
        assert!(host_ops(&submit(&mut other, form, "nonsecret fixture")).is_empty());
    }
    #[test]
    fn a_local_server_needs_nothing_and_the_custom_entry_needs_an_address_and_can_skip_the_key() {
        let mut s = models_page(vec![], vec![]);
        let fx = click(&mut s, ControlId::ProviderAdd);
        answer(&mut s, &fx, HostReply::Catalog(catalog_rows()));
        click(&mut s, ControlId::CatalogPick("lmstudio".into()));
        let chosen = page_vm(&s).add.unwrap().chosen.unwrap();
        assert!(!chosen.needs_key && !chosen.custom);
        let fx = click(&mut s, ControlId::AddConfirm);
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::AddProvider{catalog_id,custom_base_url:None,..}] if catalog_id=="lmstudio")
        );
        let mut s = models_page(vec![], vec![]);
        let fx = click(&mut s, ControlId::ProviderAdd);
        answer(&mut s, &fx, HostReply::Catalog(catalog_rows()));
        click(&mut s, ControlId::CatalogPick("custom".into()));
        let chosen = page_vm(&s).add.unwrap().chosen.unwrap();
        assert!(
            chosen.custom && chosen.needs_key && !chosen.can_confirm,
            "an address is required first"
        );
        assert!(host_ops(&click(&mut s, ControlId::AddConfirm)).is_empty());
        type_in(&mut s, FieldId::CustomUrl, "  http://127.0.0.1:9000/v1 ");
        click(&mut s, ControlId::AddKeyless);
        assert!(!page_vm(&s).add.unwrap().chosen.unwrap().needs_key);
        let fx = click(&mut s, ControlId::AddConfirm);
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::AddProvider{catalog_id,custom_base_url:Some(url),keyless:true,key:None}] if catalog_id=="custom"&&url=="http://127.0.0.1:9000/v1"),
            "{fx:?}"
        );
        let mut other = models_page(vec![], vec![]);
        let fx = click(&mut other, ControlId::ProviderAdd);
        answer(&mut other, &fx, HostReply::Catalog(catalog_rows()));
        click(&mut other, ControlId::CatalogPick("custom".into()));
        let over = type_in(&mut other, FieldId::CustomUrl, &"x".repeat(1025));
        assert!(over.contains(&Effect::RejectField {
            field: FieldId::CustomUrl,
            edit: 0
        }));
        click(&mut other, ControlId::AddBack);
        assert!(
            other
                .settings
                .add
                .as_ref()
                .is_some_and(|add| add.chosen.is_none()),
            "Back leaves the entry first"
        );
        click(&mut other, ControlId::AddBack);
        assert!(other.settings.add.is_none(), "then the panel");
    }
    #[test]
    fn removing_a_provider_waits_for_its_models_to_be_off_and_asks_twice() {
        let s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        assert!(
            !page_vm(&s).can_remove,
            "a provider with an enabled model cannot be removed"
        );
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", false)]);
        assert!(page_vm(&s).can_remove);
        assert!(
            host_ops(&click(&mut s, ControlId::ProviderRemove("one".into()))).is_empty()
                && page_vm(&s).removing,
            "the first press only asks"
        );
        let fx = click(&mut s, ControlId::ProviderRemove("one".into()));
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::RemoveProvider{id}] if id=="one"),
            "{fx:?}"
        );
        fail(&mut s, &fx, "Remove this provider's models first.");
        assert!(!page_vm(&s).removing, "a refused change asks again");
        s.settings.filter = Draft {
            text: Rc::new("a".into()),
            version: 1,
            restored: None,
        };
        assert!(
            !page_vm(&s).can_remove,
            "a filtered list does not show every model"
        );
    }
    #[test]
    fn a_long_list_shows_a_filter_and_paging_and_a_filter_edit_starts_at_the_first_page() {
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        assert!(!page_vm(&s).filter, "one short page needs no filter");
        s.settings.models = Some(ModelsPage {
            provider: "one".into(),
            source: "fetched".into(),
            stale: false,
            fallback: None,
            from: 0,
            next: 16,
            more: true,
            rows: (0..16).map(|n| model(&format!("m{n}"), false)).collect(),
        });
        assert!(page_vm(&s).filter && page_vm(&s).model_pager.is_some_and(|pager| pager.more));
        let fx = click(&mut s, ControlId::ModelsPage(Direction::Next));
        assert!(
            matches!(
                &host_ops(&fx)[..],
                [GuiOp::Models {
                    from: 16,
                    refresh: false,
                    ..
                }]
            ),
            "{fx:?}"
        );
        let fx = answer(&mut s, &fx, models("one", vec![model("q", false)]));
        assert!(host_ops(&fx).is_empty());
        let fx = type_in(&mut s, FieldId::ModelFilter, "opus");
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::Models{from:0,refresh:false,filter,..}] if filter=="opus"),
            "{fx:?}"
        );
    }
    #[test]
    fn the_picker_lists_only_the_enabled_models_provider_before_model_and_selects_by_registration()
    {
        let mut s = state();
        s.host.ready = true;
        let fx = click(&mut s, ControlId::ModelChip(key("a1")));
        assert_eq!(
            s.overlays.last().map(|o| o.kind),
            Some(OverlayKind::ModelPicker)
        );
        assert!(
            matches!(host_ops(&fx)[..], [GuiOp::Enabled { from: 0 }]),
            "the picker reads only the Host's enabled list: {fx:?}"
        );
        assert!(
            crate::app::select::picker(&s).loading
                && crate::app::select::picker(&s).groups.is_empty(),
            "nothing is listed before the Host answered"
        );
        let row = |provider: &str, id: &str, model: &str, selected| EnabledRow {
            provider: provider.into(),
            id: id.into(),
            model: model.into(),
            selected,
        };
        let fx = answer(
            &mut s,
            &fx,
            HostReply::Enabled(EnabledPage {
                rows: vec![
                    row("anthropic", "anthropic:1", "claude-a", true),
                    row("anthropic", "anthropic:2", "claude-b", false),
                    row("openai", "openai:1", "gpt-x", false),
                ],
                from: 0,
                next: 3,
                more: false,
            }),
        );
        assert!(host_ops(&fx).is_empty());
        let picker = crate::app::select::picker(&s);
        assert_eq!(
            picker
                .groups
                .iter()
                .map(|group| (group.provider.as_str(), group.rows.len()))
                .collect::<Vec<_>>(),
            [("anthropic", 2), ("openai", 1)],
            "provider first, then its models"
        );
        assert!(picker.groups[0].rows[0].selected && !picker.groups[1].rows[0].selected);
        let fx = click(&mut s, ControlId::PickerRow("openai:1".into()));
        assert!(
            matches!(&host_ops(&fx)[..],[GuiOp::SelectModel{id}] if id=="openai:1"),
            "the registration id is what is selected: {fx:?}"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::PickerRow("anthropic:2".into()))).is_empty(),
            "one native request at a time"
        );
        answer(&mut s, &fx, HostReply::Ack);
        assert!(
            s.overlays.is_empty(),
            "the picker closes once the Host applied the choice"
        );
    }
    #[test]
    fn the_model_list_is_attached_to_the_composer_and_its_button_toggles_it() {
        let mut s = state();
        click(&mut s, ControlId::ModelChip(key("a1")));
        assert!(crate::app::select::picker(&s).open);
        assert!(!crate::app::select::desktop(&s).inert);
        click(&mut s, ControlId::ModelChip(key("a1")));
        assert!(!crate::app::select::picker(&s).open);
        assert!(s.overlays.is_empty());
    }
    #[test]
    fn choosing_the_model_in_use_only_closes_the_picker() {
        let mut s = state();
        s.host.ready = true;
        let fx = click(&mut s, ControlId::ModelChip(key("a1")));
        answer(
            &mut s,
            &fx,
            HostReply::Enabled(EnabledPage {
                rows: vec![EnabledRow {
                    provider: "p".into(),
                    id: "p:1".into(),
                    model: "m".into(),
                    selected: true,
                }],
                from: 0,
                next: 1,
                more: false,
            }),
        );
        let fx = click(&mut s, ControlId::PickerRow("p:1".into()));
        assert!(
            host_ops(&fx).is_empty() && s.overlays.is_empty(),
            "no approval is asked for what is already in use: {fx:?}"
        );
    }
    #[test]
    fn the_picker_cannot_change_the_model_while_running_or_without_a_native_boundary_and_leads_to_adding_a_provider()
     {
        let mut s = state();
        s.host.ready = true;
        let fx = click(&mut s, ControlId::ModelChip(key("a1")));
        answer(
            &mut s,
            &fx,
            HostReply::Enabled(EnabledPage {
                rows: vec![],
                from: 0,
                next: 0,
                more: false,
            }),
        );
        reduce(&mut s, Action::Host(facts("a1", 3, true)), Instant::now());
        assert!(crate::app::select::picker(&s).running);
        let fx = click(&mut s, ControlId::PickerAdd);
        assert!(
            s.overlays.last().map(|o| o.kind) == Some(OverlayKind::Settings)
                && s.settings.add.is_some(),
            "the empty picker leads straight to the Add panel"
        );
        assert!(host_ops(&fx).iter().any(|op| matches!(
            op,
            GuiOp::Settings {
                kind: SettingsKind::Provider,
                ..
            }
        )));
    }
    #[test]
    fn a_field_of_the_page_over_its_limit_is_rejected_and_never_stored() {
        let mut s = models_page(vec![provider_row("one", true)], vec![model("a", true)]);
        let fx = type_in(&mut s, FieldId::ModelFilter, &"x".repeat(1025));
        assert!(
            fx.contains(&Effect::RejectField {
                field: FieldId::ModelFilter,
                edit: 0
            }) && s.settings.filter.text.is_empty()
        );
        assert!(type_in(&mut state(), FieldId::CatalogSearch, "no panel is open").is_empty());
    }
    fn listing(rows: &[(u64, Option<&str>, bool)]) -> HostReply {
        HostReply::Sessions(ListPage {
            rows: rows
                .iter()
                .map(|(head, name, current)| ListRow {
                    age_ms: None,
                    head: *head,
                    name: name.map(str::to_owned),
                    current: *current,
                })
                .collect(),
            more: false,
            next: None,
        })
    }
    /// Facts arrive, the list is asked for once, and its reply fills the project rows.
    fn listed(s: &mut AppState, rows: &[(u64, Option<&str>, bool)]) -> Effects {
        let now = Instant::now();
        s.host.ready = true;
        let fx = reduce(s, Action::Host(facts("a1", 5, false)), now);
        let Some(Effect::Host { id, .. }) = fx
            .iter()
            .find(|effect| {
                matches!(
                    effect,
                    Effect::Host {
                        op: GuiOp::Sessions { .. },
                        ..
                    }
                )
            })
            .cloned()
        else {
            panic!("the list was not requested: {fx:?}")
        };
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(listing(rows)),
                },
            }),
            now,
        )
    }
    use crate::app::tabs::{Resolved, Tab, Tabs};
    use crate::app::vm::Phase;
    /// Answer the pending request with this tag (the reply the Host would send).
    fn answer_op(
        s: &mut AppState,
        op: impl Fn(&GuiOp) -> bool,
        reply: HostReply,
        fx: &Effects,
    ) -> Effects {
        let Some(Effect::Host { id, .. }) = fx
            .iter()
            .find(|e| matches!(e, Effect::Host { op: o, .. } if op(o)))
            .cloned()
        else {
            panic!("the request was not sent: {fx:?}")
        };
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(reply),
                },
            }),
            Instant::now(),
        )
    }
    fn is_resolve(op: &GuiOp) -> bool {
        matches!(op, GuiOp::ResolveTabs { .. })
    }
    /// A launch: the saved tabs wait parked under their project, the Host opens on a blank
    /// conversation and reports its workspace. Returns the effects of that first report.
    fn launched(parked: &[(&str, &[u64])]) -> (AppState, Effects) {
        let mut s = state();
        s.host.workspace = None;
        s.tabs = Tabs::default().with_parked(
            parked
                .iter()
                .map(|(w, heads)| ((*w).to_owned(), heads.to_vec()))
                .collect(),
        );
        let fx = reduce(
            &mut s,
            Action::Host(facts_at("blank", None, false)),
            Instant::now(),
        );
        (s, fx)
    }
    #[test]
    fn restored_tabs_survive_a_partial_list_and_follow_their_conversations_through_the_host() {
        let (mut s, fx) = launched(&[("/work/p", &[3, 5, 8])]);
        assert_eq!(
            s.tabs.heads(),
            vec![3, 5, 8],
            "the project's tabs came back"
        );
        assert_eq!(
            s.tabs.list.len(),
            3,
            "the blank launch conversation is not a fourth tab"
        );
        // The list is a partial page (more rows exist): it must not decide the tabs' fate.
        let page = HostReply::Sessions(ListPage {
            rows: vec![ListRow {
                age_ms: None,
                head: 20,
                name: None,
                current: false,
            }],
            more: true,
            next: Some(20),
        });
        answer_op(&mut s, |op| matches!(op, GuiOp::Sessions { .. }), page, &fx);
        assert_eq!(s.tabs.heads(), vec![3, 5, 8]);
        // 3 was renamed/cancelled past its saved head, 5 was archived, 8 forked, none deleted yet.
        let found = vec![
            (
                3,
                Resolved::Leaf {
                    head: 9,
                    archived: false,
                },
            ),
            (
                5,
                Resolved::Leaf {
                    head: 6,
                    archived: true,
                },
            ),
            (8, Resolved::Branch),
        ];
        let fx = answer_op(&mut s, is_resolve, HostReply::Tabs(found), &fx);
        assert_eq!(
            s.tabs.heads(),
            vec![9, 8],
            "archived loses its tab; a fork point is kept"
        );
        assert!(fx.contains(&Effect::Persist));
        // A rename of a non-current conversation from the history list marks the list stale; the
        // next read resolves the tab again (the reply carries no head), then a delete removes it.
        s.list.stale = true;
        let fx = reduce(&mut s, Action::Tick(Instant::now()), Instant::now());
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::ResolveTabs { heads } if heads == &vec![9, 8]))
        );
        let found = vec![
            (
                9,
                Resolved::Leaf {
                    head: 12,
                    archived: false,
                },
            ),
            (8, Resolved::Gone),
        ];
        answer_op(&mut s, is_resolve, HostReply::Tabs(found), &fx);
        assert_eq!(s.tabs.heads(), vec![12]);
    }
    #[test]
    fn a_resolved_answer_never_touches_the_shown_tab_and_merges_tabs_that_meet() {
        let mut tabs = Tabs::restore(&[3, 4]);
        tabs.observe(Some(&key("a")), Some(3));
        // The shown tab "a" follows the facts, not the resolution; 4 resolves onto 3's leaf.
        let found = [
            (3, Resolved::Gone),
            (
                4,
                Resolved::Leaf {
                    head: 3,
                    archived: false,
                },
            ),
        ];
        assert!(tabs.resolve(&found, Some(&key("a"))));
        assert_eq!(
            tabs.list,
            vec![Tab {
                key: Some(key("a")),
                head: Some(3)
            }],
            "one tab per conversation, keeping the session key"
        );
    }
    #[test]
    fn tabs_are_kept_per_workspace_across_switches_and_launches() {
        let (mut s, _) = launched(&[("/work/p", &[3, 5]), ("/work/q", &[7])]);
        assert_eq!(s.tabs.heads(), vec![3, 5]);
        // Opening another project (the real reply) parks these tabs and brings that project's back.
        let now = Instant::now();
        let id = alloc(&mut s, RequestTag::OpenWorkspace, now).unwrap();
        let reply = |id| {
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(HostReply::Workspace {
                        path: "/work/q".into(),
                    }),
                },
            })
        };
        reduce(&mut s, reply(id), now);
        assert_eq!(s.tabs.heads(), vec![7]);
        assert_eq!(s.tabs.parked, vec![("/work/p".to_string(), vec![3, 5])]);
        s.tabs.enter(Some("/work/q"), "/work/p");
        assert_eq!(s.tabs.heads(), vec![3, 5]);
        assert_eq!(s.tabs.parked, vec![("/work/q".to_string(), vec![7])]);
        // Re-entering the open workspace changes nothing; a project without tabs starts empty.
        s.tabs.enter(Some("/work/p"), "/work/p");
        assert_eq!(s.tabs.heads(), vec![3, 5]);
        s.tabs.enter(Some("/work/p"), "/work/new");
        assert!(s.tabs.heads().is_empty() && s.tabs.parked.len() == 2);
        // The parked list is bounded.
        for n in 0..20 {
            s.tabs.list = Tabs::restore(&[n]).list;
            s.tabs
                .enter(Some(&format!("/w/{n}")), &format!("/w/{}", n + 100));
        }
        assert_eq!(s.tabs.parked.len(), crate::app::tabs::PARKED);
    }
    #[test]
    fn the_session_list_is_asked_for_after_a_switch_or_a_run_and_resume_needs_a_listed_other_row() {
        let mut s = state();
        let now = Instant::now();
        listed(&mut s, &[(5, Some("alpha"), true), (2, None, false)]);
        assert_eq!(s.list.rows.len(), 2);
        assert!(!s.list.stale);
        let fx = reduce(&mut s, Action::Host(facts("a1", 5, false)), now);
        assert!(
            host_ops(&fx)
                .iter()
                .all(|op| !matches!(op, GuiOp::Sessions { .. })),
            "an unchanged state asks for nothing"
        );
        let fx = reduce(&mut s, Action::Host(facts("a1", 6, true)), now);
        assert!(
            host_ops(&fx)
                .iter()
                .all(|op| !matches!(op, GuiOp::Sessions { .. })),
            "no list reads while a run appends"
        );
        let fx = reduce(&mut s, Action::Host(facts("a1", 8, false)), now);
        assert!(
            host_ops(&fx).iter().any(|op| matches!(
                op,
                GuiOp::Sessions {
                    archived: false,
                    before: None
                }
            )),
            "a finished run may have named or moved a row"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::SessionRow(5))).is_empty(),
            "the shown conversation is not resumed"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::SessionRow(99))).is_empty(),
            "an unlisted head is not resumed"
        );
        assert!(matches!(
            host_ops(&click(&mut s, ControlId::SessionRow(2)))[..],
            [GuiOp::Resume { head: 2 }]
        ));
    }
    #[test]
    fn archive_unarchive_and_delete_are_requests_that_wait_for_an_idle_host_and_delete_needs_the_native_boundary()
     {
        let mut s = state();
        listed(
            &mut s,
            &[(5, Some("alpha"), true), (2, Some("beta"), false)],
        );
        assert!(matches!(
            host_ops(&click(&mut s, ControlId::SessionArchive(2)))[..],
            [GuiOp::Archive { head: 2 }]
        ));
        assert!(
            host_ops(&click(&mut s, ControlId::SessionUnarchive(2))).is_empty(),
            "one list operation at a time"
        );
        let id = *s
            .requests
            .iter()
            .find(|(_, pending)| pending.tag == RequestTag::ListOp)
            .unwrap()
            .0;
        let fx = reduce(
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
        assert!(
            matches!(
                host_ops(&fx)[..],
                [GuiOp::Sessions {
                    archived: false,
                    before: None
                }]
            ),
            "an answered list operation refreshes the list: {fx:?}"
        );
        let mut s = state();
        listed(
            &mut s,
            &[(5, Some("alpha"), true), (2, Some("beta"), false)],
        );
        assert!(
            host_ops(&click(&mut s, ControlId::SessionDelete(5))).is_empty(),
            "the shown conversation cannot be deleted"
        );
        assert!(matches!(
            host_ops(&click(&mut s, ControlId::SessionDelete(2)))[..],
            [GuiOp::Delete { head: 2 }]
        ));
        assert!(
            host_ops(&click(&mut s, ControlId::SessionDelete(2))).is_empty(),
            "one native child at a time"
        );
        let mut browser = AppState::new(
            product_default(Size { w: 1280., h: 752. }),
            Prefs::default(),
            false,
        );
        browser.host.ready = true;
        browser.list.rows = vec![ListRow {
            age_ms: None,
            head: 2,
            name: None,
            current: false,
        }];
        assert!(
            matches!(
                host_ops(&click(&mut browser, ControlId::SessionDelete(2)))[..],
                [GuiOp::Delete { head: 2 }]
            ),
            "the browser asks the same card"
        );
        let mut running = state();
        listed(&mut running, &[(5, None, true), (2, None, false)]);
        reduce(
            &mut running,
            Action::Host(facts("a1", 6, true)),
            Instant::now(),
        );
        for control in [
            ControlId::SessionArchive(2),
            ControlId::SessionDelete(2),
            ControlId::SessionRename(2),
        ] {
            let fx = click(&mut running, control);
            assert!(
                host_ops(&fx)
                    .iter()
                    .all(|op| matches!(op, GuiOp::Read { .. })),
                "{fx:?}"
            );
        }
    }
    #[test]
    fn a_row_is_renamed_in_place_with_enter_and_cancelled_with_escape() {
        let mut s = state();
        let now = Instant::now();
        listed(
            &mut s,
            &[(5, Some("alpha"), true), (2, Some("beta"), false)],
        );
        let fx = click(&mut s, ControlId::SessionRename(2));
        assert!(
            fx.iter().any(|effect| matches!(
                effect,
                Effect::Focus {
                    target: FocusTarget {
                        key: ControlId::SessionNameInput,
                        ..
                    },
                    ..
                }
            )),
            "{fx:?}"
        );
        assert_eq!(
            s.list.renaming.as_ref().map(|r| r.draft.text.as_str()),
            Some("beta")
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::SessionName,
                value: Rc::new("  second idea ".into()),
                edit: 0,
            }),
            now,
        );
        s.focus = Some(FocusTarget {
            region: Region::TopBar,
            key: ControlId::SessionNameInput,
        });
        let esc = keymap::resolve(&s, &Chord::parse("Escape").unwrap());
        assert_eq!(esc, Some(CommandId::RenameCancel));
        let enter = keymap::resolve(&s, &Chord::parse("Enter").unwrap()).unwrap();
        assert_eq!(enter, CommandId::RenameSave);
        let fx = reduce(&mut s, Action::Cmd(enter), now);
        assert!(
            matches!(host_ops(&fx)[..],[GuiOp::Rename{head:2,name}] if name=="second idea"),
            "{fx:?}"
        );
        assert!(s.list.renaming.is_none());
        click(&mut s, ControlId::SessionRename(5));
        reduce(&mut s, Action::Cmd(CommandId::RenameCancel), now);
        assert!(s.list.renaming.is_none());
        click(&mut s, ControlId::SessionRename(5));
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::SessionName,
                value: Rc::new("x".repeat(crate::compat::SESSION_NAME_BYTES + 1)),
                edit: 0,
            }),
            now,
        );
        assert_eq!(
            s.list.renaming.as_ref().map(|r| r.draft.text.as_str()),
            Some("alpha"),
            "an over-long name is refused"
        );
        reduce(
            &mut s,
            Action::Ui(Ui::Field {
                field: FieldId::SessionName,
                value: Rc::new("   ".into()),
                edit: 0,
            }),
            now,
        );
        let fx = reduce(&mut s, Action::Cmd(CommandId::RenameSave), now);
        assert!(
            host_ops(&fx).is_empty() && s.list.renaming.is_some(),
            "an empty name is not sent"
        );
    }
    #[test]
    fn the_archived_view_is_asked_for_on_its_own_and_a_late_reply_of_the_other_view_is_dropped() {
        let mut s = state();
        let now = Instant::now();
        listed(&mut s, &[(5, Some("alpha"), true)]);
        let fx = click(&mut s, ControlId::ListView(true));
        assert!(
            matches!(
                host_ops(&fx)[..],
                [GuiOp::Sessions {
                    archived: true,
                    before: None
                }]
            ),
            "{fx:?}"
        );
        assert!(s.list.archived && s.list.rows.is_empty());
        let id = *s
            .requests
            .iter()
            .find(|(_, pending)| pending.tag == RequestTag::Sessions(true))
            .unwrap()
            .0;
        s.requests.insert(
            RequestId(900),
            PendingEffect::new(RequestTag::Sessions(false), Instant::now()),
        );
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id: RequestId(900),
                    result: Ok(listing(&[(5, Some("alpha"), true)])),
                },
            }),
            now,
        );
        assert!(
            s.list.rows.is_empty(),
            "the active view's late reply must not fill the archived view"
        );
        reduce(
            &mut s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Ok(listing(&[(7, Some("old"), false)])),
                },
            }),
            now,
        );
        assert_eq!(s.list.rows.len(), 1);
    }
    #[test]
    fn the_pane_menu_moves_and_closes_without_dragging_and_escape_closes_it() {
        let mut s = state();
        let reg = view_decls();
        let panes = layout::rects(&s.layout, &reg).panes;
        let (project, command) = (panes[0].id, panes[2].id);
        assert!(
            menu_commands(&s, project).is_empty(),
            "the fixed, required project window has no menu"
        );
        let fx = click(&mut s, ControlId::PaneMenu(command));
        assert_eq!(s.pane_menu, Some(command));
        assert!(fx.iter().any(|effect| matches!(
            effect,
            Effect::Focus {
                target: FocusTarget {
                    key: ControlId::PaneMenuItem { .. },
                    ..
                },
                ..
            }
        )));
        assert!(
            !menu_commands(&s, project).contains(&CommandId::ClosePane(project)),
            "the project pane is not closable"
        );
        assert!(menu_commands(&s, command).contains(&CommandId::ClosePane(command)));
        assert_eq!(
            keymap::resolve(&s, &Chord::parse("Escape").unwrap()),
            Some(CommandId::DragCancel)
        );
        reduce(&mut s, Action::Cmd(CommandId::DragCancel), Instant::now());
        assert!(s.pane_menu.is_none());
        // No swap items; the left edge lands beside the fixed project window, which stays (D-GDRAG31).
        assert!(
            menu_commands(&s, command)
                .iter()
                .all(|c| matches!(c, CommandId::MovePane { .. } | CommandId::ClosePane(_)))
        );
        let left = docked(&s, command, command, Zone::Edge(Side::Left)).expect("left is offered");
        assert_eq!(layout::project_side(&left.root), Some(Side::Left));
        assert!(menu_commands(&s, command).contains(&CommandId::MovePane {
            pane: command,
            to: Side::Left
        }));
        assert!(
            menu_commands(&s, project)
                .iter()
                .all(|c| !matches!(c, CommandId::MovePane { .. })),
            "the project window is fixed"
        );
        let panes = layout::rects(&s.layout, &reg).panes;
        let moved = panes
            .iter()
            .find(|geom| geom.tabs[0].contrib.0 == "gui.session")
            .unwrap()
            .id;
        click(
            &mut s,
            ControlId::PaneMenuItem {
                pane: moved,
                command: CommandId::MovePane {
                    pane: moved,
                    to: Side::Right,
                },
            },
        );
        let after = layout::rects(&s.layout, &reg);
        assert!(layout::validate(&s.layout, &reg).is_ok() && after.panes.len() == 3);
        let right = after
            .panes
            .iter()
            .map(|geom| geom.rect.x)
            .fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(
            after
                .panes
                .iter()
                .find(|geom| geom.tabs[0].contrib.0 == "gui.session")
                .unwrap()
                .rect
                .x,
            right,
            "the conversation is now at the right edge"
        );
        let closing = layout::rects(&s.layout, &reg)
            .panes
            .iter()
            .find(|geom| geom.tabs[0].contrib.0 == "gui.command")
            .unwrap()
            .id;
        click(&mut s, ControlId::PaneMenu(closing));
        click(
            &mut s,
            ControlId::PaneMenuItem {
                pane: closing,
                command: CommandId::ClosePane(closing),
            },
        );
        assert!(
            !s.layout
                .views()
                .iter()
                .any(|view| view.contrib.0 == "gui.command")
        );
    }
    #[test]
    fn clicking_elsewhere_closes_the_pane_menu_and_tabs_activate_by_click() {
        let mut s = state();
        let reg = view_decls();
        let project = layout::rects(&s.layout, &reg).panes[0].id;
        click(&mut s, ControlId::PaneMenu(project));
        click(&mut s, ControlId::NewSession);
        assert!(s.pane_menu.is_none());
        s.overlays.clear();
        let panes = layout::rects(&s.layout, &reg).panes;
        let command_view = panes[2].tabs[0].clone();
        s.layout = layout::dock(&s.layout, &reg, &command_view, panes[1].id, Zone::Center).unwrap();
        let tabbed = layout::rects(&s.layout, &reg)
            .panes
            .into_iter()
            .find(|geom| geom.tabs.len() == 2)
            .unwrap();
        assert_eq!(tabbed.active, 1);
        let fx = click(
            &mut s,
            ControlId::PaneTab {
                pane: tabbed.id,
                index: 0,
            },
        );
        assert_eq!(
            layout::rects(&s.layout, &reg)
                .panes
                .iter()
                .find(|geom| geom.tabs.len() == 2)
                .unwrap()
                .active,
            0
        );
        assert!(fx.contains(&Effect::Persist));
    }
    #[test]
    fn the_sandbox_switch_is_a_native_approved_config_choice_and_text_size_scales_the_layout_minimum()
     {
        let mut s = state();
        let fx = click(
            &mut s,
            ControlId::ConfigChoice {
                key: crate::compat::KeyId::SandboxMode,
                index: 1,
            },
        );
        assert!(
            matches!(
                host_ops(&fx)[..],
                [GuiOp::SetConfig {
                    key: crate::compat::KeyId::SandboxMode,
                    choice: 1
                }]
            ),
            "{fx:?}"
        );
        let mut browser = AppState::new(
            product_default(Size { w: 1280., h: 752. }),
            Prefs::default(),
            false,
        );
        assert!(
            matches!(
                host_ops(&click(
                    &mut browser,
                    ControlId::ConfigChoice {
                        key: crate::compat::KeyId::SandboxMode,
                        index: 1
                    }
                ))[..],
                [GuiOp::SetConfig { choice: 1, .. }]
            ),
            "the browser changes it through the same approval card"
        );
        let fx = click(&mut s, ControlId::TextSize(1300));
        assert_eq!(s.prefs.text_size, 1300);
        assert!((s.layout.scale - 1.3).abs() < 1e-9 && fx.contains(&Effect::Persist));
    }
    #[test]
    fn toasts_expire_info_only_and_are_bounded() {
        let mut s = state();
        let now = Instant::now();
        for n in 0..6 {
            toast(
                &mut s,
                now,
                if n == 0 {
                    Severity::Info
                } else {
                    Severity::Error
                },
                Msg {
                    ja: "x",
                    en: "x",
                    args: &[],
                },
                Some(n.to_string()),
            );
        }
        assert!(s.toasts.len() <= 4);
        toast(&mut s, now, Severity::Info, bt::INPUT_LIMIT, None);
        assert!(wake(&s).is_some());
        reduce(
            &mut s,
            Action::Tick(now + Duration::from_secs(10)),
            now + Duration::from_secs(10),
        );
        assert!(!s.toasts.is_empty() && s.toasts.iter().all(|t| t.severity == Severity::Error));
        reduce(
            &mut s,
            Action::Tick(now + Duration::from_secs(60)),
            now + Duration::from_secs(60),
        );
        assert!(s.toasts.is_empty());
    }

    fn saved(project: Option<&str>, pattern: &str) -> SavedEntry {
        SavedEntry {
            project: project.map(str::to_owned),
            pattern: pattern.into(),
        }
    }
    fn permissions_page(
        entries: Vec<SavedEntry>,
        from: usize,
        more: bool,
        auto: bool,
    ) -> HostReply {
        let next = from + entries.len();
        HostReply::Permissions(Box::new(PermissionsPage {
            entries,
            from,
            next,
            more,
            auto_approve_safe: auto,
        }))
    }
    /// Settings open on the Permissions page with this answer to its read.
    fn permissions_open(reply: HostReply) -> AppState {
        let mut s = state();
        let now = Instant::now();
        let mut fx = reduce(&mut s, Action::Cmd(CommandId::OpenSettings), now);
        fx.extend(click(
            &mut s,
            ControlId::SettingsNav {
                page: Page::Permissions,
                ext: None,
            },
        ));
        // The Models page's own reads come first; answer every read until the permission read is asked.
        for _ in 0..8 {
            if fx.iter().any(|effect| {
                matches!(
                    effect,
                    Effect::Host {
                        op: GuiOp::Permissions { .. },
                        ..
                    }
                )
            }) {
                break;
            }
            let Some(Effect::Host { id, op, .. }) = fx
                .iter()
                .find(|effect| matches!(effect, Effect::Host { .. }))
                .cloned()
            else {
                break;
            };
            let reply = match op {
                GuiOp::Settings {
                    kind: SettingsKind::Provider,
                    ..
                } => providers(vec![]),
                GuiOp::Settings { .. } => HostReply::Settings(Box::new(SettingsPage {
                    page: Rows::Extension(vec![]),
                    from: 0,
                    next: 0,
                    more: false,
                })),
                GuiOp::ConfigState => HostReply::ConfigState(vec![]),
                _ => HostReply::Ack,
            };
            fx = reduce(
                &mut s,
                Action::Host(HostMsg {
                    epoch: Epoch(0),
                    body: HostBody::Reply {
                        id,
                        result: Ok(reply),
                    },
                }),
                now,
            );
        }
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Permissions { from: 0 })),
            "the page reads the saved permissions: {fx:?}"
        );
        answer(&mut s, &fx, reply);
        s
    }
    /// Mirror of `Log10.Gui.Approval.a_saved_pattern_is_removable`.
    #[test]
    fn a_saved_pattern_is_removable() {
        let mut s = permissions_open(permissions_page(
            vec![saved(Some("/w"), "cargo test *"), saved(None, "npm test *")],
            0,
            false,
            true,
        ));
        assert!(
            matches!(crate::app::select::settings(&s).body,crate::app::vm::SettingsBody::Permissions(page) if page.rows.len()==2&&page.rows[1].project.is_none()&&page.auto_approve)
        );
        assert!(
            host_ops(&click(&mut s, ControlId::PermissionRemove(2))).is_empty(),
            "an entry the page does not hold is never sent"
        );
        let fx = click(&mut s, ControlId::PermissionRemove(1));
        assert_eq!(
            host_ops(&fx),
            [&GuiOp::RemovePermission {
                entry: crate::compat::SavedPermission {
                    project: None,
                    pattern: "npm test *".into()
                }
            }],
            "exactly the listed entry, by its place in the page"
        );
        assert!(
            host_ops(&click(&mut s, ControlId::PermissionRemove(0))).is_empty(),
            "one approval-gated change at a time"
        );
        let fx = answer(&mut s, &fx, HostReply::Ack);
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Permissions { from: 0 })),
            "the list is read again after the change: {fx:?}"
        );
        answer(
            &mut s,
            &fx,
            permissions_page(vec![saved(Some("/w"), "cargo test *")], 0, false, true),
        );
        assert!(
            matches!(crate::app::select::settings(&s).body,crate::app::vm::SettingsBody::Permissions(page) if page.rows.len()==1&&page.rows[0].pattern=="cargo test *"),
            "the removed entry is gone and the other stays"
        );
        let fx = click(&mut s, ControlId::PermissionRemove(0));
        let fx = answer_err(&mut s, &fx);
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Permissions { .. })),
            "a refused or failed removal reads the list again: {fx:?}"
        );
    }
    fn answer_err(s: &mut AppState, fx: &Effects) -> Effects {
        let Some(Effect::Host { id, .. }) = fx
            .iter()
            .find(|effect| matches!(effect, Effect::Host { .. }))
            .cloned()
        else {
            panic!("no request to fail: {fx:?}")
        };
        reduce(
            s,
            Action::Host(HostMsg {
                epoch: Epoch(0),
                body: HostBody::Reply {
                    id,
                    result: Err(HostError::new(ErrorCode::Denied, "denied")),
                },
            }),
            Instant::now(),
        )
    }
    /// Mirror of `Log10.Gui.Approval.safe_switch_never_exceeds_the_ceiling`.
    #[test]
    fn safe_switch_never_exceeds_the_ceiling() {
        let mut s = permissions_open(permissions_page(vec![], 0, false, false));
        let fx = click(&mut s, ControlId::SafeActions(true));
        assert_eq!(host_ops(&fx), [&GuiOp::SafeActions { enabled: true }]);
        let fx = answer(&mut s, &fx, HostReply::Switched(false));
        assert!(
            s.settings.safe_blocked
                && host_ops(&fx)
                    .iter()
                    .any(|op| matches!(op, GuiOp::Permissions { .. })),
            "a user or project ceiling kept it off: the page says so and reads the truth again"
        );
        let fx = click(&mut s, ControlId::SafeActions(true));
        assert!(
            !s.settings.safe_blocked,
            "a new attempt clears the old explanation"
        );
        answer(&mut s, &fx, HostReply::Switched(true));
        assert!(!s.settings.safe_blocked);
        let mut on = permissions_open(permissions_page(vec![], 0, false, true));
        assert_eq!(
            host_ops(&click(&mut on, ControlId::SafeActions(false))),
            [&GuiOp::SafeActions { enabled: false }],
            "Ask more is the same switch turned off"
        );
    }
    #[test]
    fn the_permissions_list_pages_forward_and_steps_back_when_its_last_entry_is_removed() {
        let first: Vec<SavedEntry> = (0..16)
            .map(|n| saved(None, &format!("tool{n:02} *")))
            .collect();
        let mut s = permissions_open(permissions_page(first, 0, true, true));
        let fx = click(&mut s, ControlId::PermissionsPage(Direction::Next));
        assert_eq!(host_ops(&fx), [&GuiOp::Permissions { from: 16 }]);
        let fx = answer(
            &mut s,
            &fx,
            permissions_page(vec![saved(None, "last *")], 16, false, true),
        );
        assert!(host_ops(&fx).is_empty());
        assert_eq!(s.settings.perm_from, 16);
        assert!(
            click(&mut s, ControlId::PermissionsPage(Direction::Next)).is_empty(),
            "no page after the last"
        );
        let fx = click(&mut s, ControlId::PermissionRemove(0));
        let fx = answer(&mut s, &fx, HostReply::Ack);
        let fx = answer(&mut s, &fx, permissions_page(vec![], 16, false, true));
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Permissions { from: 0 })),
            "an emptied later page shows the one before it: {fx:?}"
        );
    }

    // ------------------------------------------------ R10: stability, optimistic send, status
    fn row(id: u64, kind: RowKind, text: Option<&str>) -> Row {
        Row {
            id,
            kind,
            tool: None,
            peer: None,
            body: true,
            text: text.map(|text| Rc::new(text.to_owned())),
            offset: 0,
            next: 0,
            eof: true,
        }
    }
    fn tweak(msg: HostMsg, f: impl FnOnce(&mut Facts)) -> HostMsg {
        let HostBody::Facts(mut facts) = msg.body else {
            panic!("not facts")
        };
        f(&mut facts.facts);
        HostMsg {
            epoch: msg.epoch,
            body: HostBody::Facts(facts),
        }
    }
    fn history_rows(s: &mut AppState, session: &str, rows: Vec<Row>) {
        let history = &mut s.sessions.entry(key(session)).or_default().history;
        history.rows = rows;
        history.cursor = Some(0);
    }
    #[test]
    fn clicking_the_shown_tab_puts_the_cursor_back_in_its_composer() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(&mut s, Action::Host(facts("b2", 2, false)), now);
        let at = s.tabs.index(s.active()).unwrap();
        let fx = click(&mut s, ControlId::SessionTab(at));
        assert!(
            fx.iter().any(|e| matches!(e, Effect::Focus { .. })) && host_ops(&fx).is_empty(),
            "no switch, but focus returns to the composer"
        );
    }
    #[test]
    fn a_switch_keeps_the_previous_view_until_every_new_row_is_readable() {
        use crate::app::select;
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(&mut s, Action::Host(facts("b2", 2, false)), now);
        history_rows(&mut s, "b2", vec![row(1, RowKind::User, Some("old"))]);
        let fx = click(&mut s, ControlId::SessionTab(0));
        let _ = answer(&mut s, &fx, HostReply::Ack);
        reduce(&mut s, Action::Host(facts("c3", 1, false)), now);
        // the new rows are listed but their text is still being read: no placeholder row is shown
        history_rows(&mut s, "c3", vec![row(7, RowKind::User, None)]);
        reduce(&mut s, Action::Tick(now), now);
        assert!(s.prior.is_some());
        assert_eq!(select::history(&s).rows[0].id, 1, "the old rows stay");
        history_rows(&mut s, "c3", vec![row(7, RowKind::User, Some("new"))]);
        reduce(&mut s, Action::Tick(now), now);
        assert!(s.prior.is_none());
        assert_eq!(select::history(&s).rows[0].id, 7);
    }
    #[test]
    fn every_frame_of_a_tab_switch_keeps_a_tab_a_history_and_a_composer() {
        use crate::app::select;
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        reduce(&mut s, Action::Host(facts("b2", 2, false)), now);
        history_rows(
            &mut s,
            "b2",
            vec![
                row(1, RowKind::User, Some("hi")),
                row(2, RowKind::Assistant, Some("yo")),
            ],
        );
        let frame = |s: &AppState| {
            assert!(
                select::desktop(s).session_tabs.iter().any(|tab| tab.active),
                "a selected tab"
            );
            assert!(!select::history(s).rows.is_empty(), "history");
            let composer = select::composer(s);
            assert!(composer.key.is_some(), "a composer for a key");
            assert_eq!(composer.switching, s.active().is_none());
        };
        frame(&s);
        let fx = click(&mut s, ControlId::SessionTab(0));
        frame(&s);
        let _ = answer(&mut s, &fx, HostReply::Ack);
        assert!(s.active().is_none(), "the reply cleared the Host facts");
        frame(&s);
        reduce(&mut s, Action::Host(facts("c3", 1, false)), now);
        assert!(
            select::desktop(&s)
                .session_tabs
                .iter()
                .any(|tab| tab.active)
        );
        // the new conversation has no rows yet: the previous ones stay until its first page
        frame(&s);
        history_rows(&mut s, "c3", vec![row(7, RowKind::User, Some("new"))]);
        reduce(&mut s, Action::Tick(now), now);
        assert!(s.prior.is_none());
        let h = select::history(&s);
        assert!(h.rows.len() == 1 && h.rows[0].id == 7);
    }
    #[test]
    fn the_desktop_revision_moves_only_for_what_the_desktop_shows() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        let (desk, host) = (s.rev.desk_host, s.rev.host);
        reduce(
            &mut s,
            Action::Host(tweak(facts("a1", 1, false), |f| f.tokens = 99)),
            now,
        );
        assert_eq!(s.rev.desk_host, desk, "tokens are not on the desktop");
        assert!(s.rev.host > host);
        for next in [facts("a1", 2, false), facts("a1", 2, true)] {
            let before = s.rev.desk_host;
            reduce(&mut s, Action::Host(next), now);
            assert!(s.rev.desk_host > before);
        }
        let before = s.rev.desk_host;
        reduce(
            &mut s,
            Action::Host(tweak(facts("a1", 2, true), |f| f.pending_approvals = 2)),
            now,
        );
        assert!(s.rev.desk_host > before, "approvals pending now");
        let before = s.rev.desk_host;
        reduce(
            &mut s,
            Action::Host(tweak(facts("a1", 2, true), |f| f.pending_approvals = 3)),
            now,
        );
        assert_eq!(s.rev.desk_host, before, "only whether any is pending");
    }
    #[test]
    fn a_sent_message_leaves_the_composer_at_once_and_shows_dimmed_until_the_log_has_it() {
        use crate::app::select;
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        history_rows(&mut s, "a1", vec![row(1, RowKind::Assistant, Some("old"))]);
        type_text(&mut s, "a1", "hello");
        let fx = click(&mut s, ControlId::Send(key("a1")));
        assert!(
            host_ops(&fx)
                .iter()
                .any(|op| matches!(op, GuiOp::Send { .. }))
        );
        assert_eq!(s.composers[&key("a1")].text.as_str(), "");
        assert_eq!(
            select::history(&s)
                .pending_user
                .as_deref()
                .map(String::as_str),
            Some("hello")
        );
        let status = select::composer(&s).status.unwrap();
        assert_eq!(status.phase, Phase::Sending);
        let _ = answer(&mut s, &fx, HostReply::Ack);
        assert!(
            select::history(&s).pending_user.is_some(),
            "the Log is not there yet"
        );
        assert_eq!(select::composer(&s).status.unwrap().phase, Phase::Thinking);
        reduce(&mut s, Action::Host(facts("a1", 2, true)), now);
        history_rows(
            &mut s,
            "a1",
            vec![
                row(1, RowKind::Assistant, Some("old")),
                row(2, RowKind::User, Some("hello")),
            ],
        );
        reduce(&mut s, Action::Tick(now), now);
        assert!(s.sending.is_none() && select::history(&s).pending_user.is_none());
        assert!(s.host.run_started.is_some(), "the run goes on");
        reduce(&mut s, Action::Host(facts("a1", 3, false)), now);
        assert!(s.host.run_started.is_none() && select::composer(&s).status.is_none());
    }
    #[test]
    fn a_failed_send_puts_its_text_back_ahead_of_newer_typing() {
        let mut s = state();
        let now = Instant::now();
        reduce(&mut s, Action::Host(facts("a1", 1, false)), now);
        type_text(&mut s, "a1", "hello");
        let fx = click(&mut s, ControlId::Send(key("a1")));
        type_text(&mut s, "a1", "more");
        fail(&mut s, &fx, "offline");
        assert_eq!(s.composers[&key("a1")].text.as_str(), "hello\nmore");
        assert!(s.sending.is_none() && !s.toasts.is_empty());
        assert!(s.host.run_started.is_none());
        let fx = click(&mut s, ControlId::Send(key("a1")));
        fail(&mut s, &fx, "offline");
        assert_eq!(s.composers[&key("a1")].text.as_str(), "hello\nmore");
    }
    #[test]
    fn the_streamed_reply_stays_until_the_final_row_has_its_text() {
        use crate::app::select;
        let mut s = state();
        let now = Instant::now();
        let streaming = tweak(facts("a1", 1, true), |f| {
            f.partial = Some(Rc::new("answer".into()))
        });
        reduce(&mut s, Action::Host(streaming), now);
        assert_eq!(
            select::history(&s).streaming.as_deref().map(String::as_str),
            Some("answer")
        );
        // the run ends: the final row exists but its body is not read yet
        reduce(&mut s, Action::Host(facts("a1", 2, false)), now);
        history_rows(
            &mut s,
            "a1",
            vec![
                row(1, RowKind::User, Some("q")),
                row(2, RowKind::Assistant, None),
            ],
        );
        let h = select::history(&s);
        assert_eq!(h.streaming.as_deref().map(String::as_str), Some("answer"));
        assert!(
            h.rows.iter().all(|r| r.id != 2),
            "no placeholder row for the final reply"
        );
        reduce(&mut s, Action::Tick(now), now);
        assert!(s.host.last_partial.is_some());
        history_rows(
            &mut s,
            "a1",
            vec![
                row(1, RowKind::User, Some("q")),
                row(2, RowKind::Assistant, Some("answer")),
            ],
        );
        reduce(&mut s, Action::Tick(now), now);
        let h = select::history(&s);
        assert!(h.streaming.is_none() && h.rows.iter().any(|r| r.id == 2));
    }
    #[test]
    fn the_status_names_what_the_run_is_doing_and_counts_seconds() {
        use crate::app::select;
        use crate::compat::transcript::Tool;
        let mut s = state();
        let now = Instant::now();
        assert!(select::composer(&s).status.is_none());
        reduce(&mut s, Action::Host(facts("a1", 1, true)), now);
        let phase = |s: &AppState| select::composer(s).status.map(|st| st.phase);
        assert_eq!(phase(&s), Some(Phase::Thinking));
        let call = |id: u64, kind: RowKind, name: &str| Row {
            tool: Some(Tool {
                call: "c1".into(),
                name: name.into(),
                ..Tool::default()
            }),
            ..row(id, kind, None)
        };
        for (name, want) in [
            ("read_file", Phase::Reading),
            ("grep", Phase::Reading),
            ("edit_file", Phase::Editing),
            ("apply_patch", Phase::Editing),
            ("web_fetch", Phase::Searching),
            ("session.spawn", Phase::Delegating),
            ("shell", Phase::Running),
        ] {
            history_rows(&mut s, "a1", vec![call(1, RowKind::ToolUse, name)]);
            assert_eq!(phase(&s), Some(want), "{name}");
        }
        history_rows(
            &mut s,
            "a1",
            vec![
                call(1, RowKind::ToolUse, "shell"),
                call(2, RowKind::ToolResult, "shell"),
            ],
        );
        assert_eq!(phase(&s), Some(Phase::Thinking), "the call is answered");
        let later = now + Duration::from_secs(3) + Duration::from_millis(400);
        reduce(&mut s, Action::Tick(later), later);
        assert_eq!(select::composer(&s).status.unwrap().secs, Some(3));
        let next = wake(&s).unwrap();
        assert!(next > later && next <= now + Duration::from_secs(4));
        reduce(
            &mut s,
            Action::Host(tweak(facts("a1", 1, true), |f| {
                f.partial = Some(Rc::new("x".into()))
            })),
            later,
        );
        assert_eq!(phase(&s), Some(Phase::Writing));
        reduce(
            &mut s,
            Action::Host(tweak(facts("a1", 1, true), |f| f.pending_approvals = 1)),
            later,
        );
        assert_eq!(phase(&s), Some(Phase::Waiting));
    }
    #[test]
    fn the_sidebar_side_control_moves_the_project_column_and_keeps_its_width() {
        use crate::app::select;
        let mut s = state();
        let width = |s: &AppState| {
            layout::rects(&s.layout, &view_decls())
                .panes
                .into_iter()
                .find(|p| p.tabs[0].contrib.0 == "gui.project")
                .unwrap()
                .rect
                .w
        };
        let before = width(&s);
        assert_eq!(select::desktop(&s).sidebar, Side::Left);
        let fx = click(&mut s, ControlId::SidebarSide(Side::Right));
        assert!(fx.iter().any(|e| matches!(e, Effect::Persist)));
        assert_eq!(select::desktop(&s).sidebar, Side::Right);
        assert!((width(&s) - before).abs() <= 1.);
        // a window dragged to the left edge still lands beside the column, on its other side
        let command = ViewRef {
            contrib: ContribId("gui.command"),
            key: None,
        };
        let pane = layout::rects(&s.layout, &view_decls())
            .panes
            .into_iter()
            .find(|p| p.tabs.contains(&command))
            .unwrap()
            .id;
        let moved = docked(&s, pane, pane, Zone::Edge(Side::Left)).expect("beside the column");
        assert_eq!(layout::project_side(&moved.root), Some(Side::Right));
        click(&mut s, ControlId::SidebarSide(Side::Left));
        assert_eq!(select::desktop(&s).sidebar, Side::Left);
        assert!((width(&s) - before).abs() <= 1.);
        let fx = click(&mut s, ControlId::SidebarSide(Side::Left));
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Persist)),
            "no change, no save"
        );
    }
}
