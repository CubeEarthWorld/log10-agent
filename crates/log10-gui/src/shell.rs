//! The shell: the Dioxus `App` (top bar, tiling desktop, overlay layer below the top bar, toasts)
//! and the driver that owns the store. One `AppState` (plain data) is changed only by `reduce`;
//! `select` projects it into per-region view models that are set into signals only when they
//! changed, so typing re-renders the composer and nothing else. The driver pumps the action queue
//! outside any signal borrow (R2 M2) and speaks the page protocol through `bridge::Link`.
use crate::app::{
    action::{Action, Effect, HostBody, HostMsg, Ui},
    control::{ControlId, DragHandle, FieldId, RequestId},
    dispatch::Queue,
    keymap,
    reduce::{reduce, wake},
    select,
    state::{AppState, Draft, MotionPref, OverlayKind, Prefs, Restored, Revisions, ThemePref},
    vm::*,
};
use crate::bridge::{self, Link, fifo::Delivery, protocol::Message};
use crate::link::{
    actor::{Queued, Reply},
    driver as hostdriver, wire,
};
use crate::layout::{self, Desktop};
use crate::limits::PUMP_ROUNDS;
use crate::screens::{
    approval::CardView, command::Command, dialogs_text as dt, folder::FolderDialog, layer::Layer,
    new_session::NewSessionDialog, palette::PaletteDialog, palette_text as pt, project::Project,
    session::Session, settings::SettingsDialog, settings_text as st, todo::Todo, tree::Tree,
};
use crate::text::t;
use crate::ui::{
    IconName, Variant,
    icon_button::IconButton,
    list::{RowButton, Tab},
    modal::Modal,
    splitter::Splitter,
    toast::Toasts,
};
use dioxus::prelude::*;
use dioxus_html::SerializedHtmlEventConverter;
use dioxus_interpreter_js::MutationState;
use std::{cell::Cell, rc::Rc, sync::Arc, time::Instant};

/// Every region's current view model; the shell sets one only when its projection changed.
#[derive(Clone)]
struct Projections {
    top: Rc<TopBarVm>,
    desktop: Rc<DesktopVm>,
    project: Rc<ProjectVm>,
    history: Rc<HistoryVm>,
    composer: Rc<ComposerVm>,
    settings: Rc<SettingsVm>,
    picker: Rc<PickerVm>,
    folder: Rc<FolderVm>,
    new_session: Rc<NewSessionVm>,
    command: Rc<CommandVm>,
    work: Rc<crate::app::work::WorkVm>,
    overlays: Rc<OverlayVm>,
    toasts: Rc<ToastsVm>,
    attrs: Rc<ShellAttrs>,
}
#[derive(Clone, Debug, PartialEq)]
struct ShellAttrs {
    theme: &'static str,
    motion: &'static str,
    text_size: u16,
    lang: &'static str,
}
fn attrs(state: &AppState) -> ShellAttrs {
    ShellAttrs {
        theme: match state.prefs.theme {
            ThemePref::System => "system",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
        },
        motion: match state.prefs.motion {
            MotionPref::System => "system",
            MotionPref::Reduce => "reduce",
        },
        text_size: state.prefs.text_size,
        lang: match state.lang() {
            crate::text::Lang::Ja => "ja",
            crate::text::Lang::En => "en",
        },
    }
}
fn project_all(state: &AppState) -> Projections {
    Projections {
        top: Rc::new(select::top_bar(state)),
        desktop: Rc::new(select::desktop(state)),
        project: Rc::new(select::project(state)),
        history: Rc::new(select::history(state)),
        composer: Rc::new(select::composer(state)),
        settings: Rc::new(select::settings(state)),
        picker: Rc::new(select::picker(state)),
        folder: Rc::new(select::folder(state)),
        new_session: Rc::new(select::new_session(state)),
        command: Rc::new(select::command(state)),
        work: Rc::new(crate::app::work::select(state)),
        overlays: Rc::new(select::overlays(state)),
        toasts: Rc::new(select::toasts(state)),
        attrs: Rc::new(attrs(state)),
    }
}
#[derive(Clone, Copy)]
struct Regions {
    top: Signal<Rc<TopBarVm>>,
    desktop: Signal<Rc<DesktopVm>>,
    project: Signal<Rc<ProjectVm>>,
    history: Signal<Rc<HistoryVm>>,
    composer: Signal<Rc<ComposerVm>>,
    settings: Signal<Rc<SettingsVm>>,
    picker: Signal<Rc<PickerVm>>,
    folder: Signal<Rc<FolderVm>>,
    new_session: Signal<Rc<NewSessionVm>>,
    command: Signal<Rc<CommandVm>>,
    work: Signal<Rc<crate::app::work::WorkVm>>,
    overlays: Signal<Rc<OverlayVm>>,
    toasts: Signal<Rc<ToastsVm>>,
    attrs: Signal<Rc<ShellAttrs>>,
}
type Slot = Rc<Cell<Option<Regions>>>;

#[allow(non_snake_case)]
fn App() -> Element {
    let initial = use_context::<Projections>();
    let regions = Regions {
        top: use_signal(|| initial.top.clone()),
        desktop: use_signal(|| initial.desktop.clone()),
        project: use_signal(|| initial.project.clone()),
        history: use_signal(|| initial.history.clone()),
        composer: use_signal(|| initial.composer.clone()),
        settings: use_signal(|| initial.settings.clone()),
        picker: use_signal(|| initial.picker.clone()),
        folder: use_signal(|| initial.folder.clone()),
        new_session: use_signal(|| initial.new_session.clone()),
        command: use_signal(|| initial.command.clone()),
        work: use_signal(|| initial.work.clone()),
        overlays: use_signal(|| initial.overlays.clone()),
        toasts: use_signal(|| initial.toasts.clone()),
        attrs: use_signal(|| initial.attrs.clone()),
    };
    use_context::<Slot>().set(Some(regions));
    use_context_provider(|| regions);
    let attrs = regions.attrs.read().clone();
    rsx! {div{class:"shell",lang:attrs.lang,"data-theme":attrs.theme,"data-motion":attrs.motion,"data-text-size":"{attrs.text_size}",
        TopBar{vm:regions.top}
        DesktopView{vm:regions.desktop}
        Overlays{vm:regions.overlays}
        Toasts{vm:regions.toasts}
    }}
}

/// Status left, facts right. The facts are the fixed, unthemed connection state, shown only when
/// something needs attention: input that does not count as human, a missing Approver, anything
/// still waiting for an answer. A healthy connection says nothing.
#[component]
fn TopBar(vm: ReadSignal<Rc<TopBarVm>>) -> Element {
    let vm = vm.read().clone();
    // A healthy connection draws no bar at all, so the panes reach the top edge.
    if vm.approver && vm.input_registered && vm.approvals_text.is_none() && vm.lands_text.is_none()
    {
        return rsx! {};
    }
    rsx! {header{class:"topbar",
        div{class:"host-state",
            if !vm.approver{span{class:"fact","{vm.approver_text}"}}
            if !vm.input_registered{span{class:"fact","{vm.input_text}"}}
            if let Some(text)=&vm.approvals_text{span{class:"fact waiting",role:"status","{text}"}}
            if let Some(text)=&vm.lands_text{span{class:"fact waiting","{text}"}}
        }
    }}
}

#[component]
fn DesktopView(vm: ReadSignal<Rc<DesktopVm>>) -> Element {
    let regions = use_context::<Regions>();
    let vm = vm.read().clone();
    rsx! {main{class:"desktop","data-sidebar":if vm.sidebar==layout::Side::Right{"right"}else{"left"},"inert":vm.inert.then_some("true"),"data-dragging":vm.dragging.then_some("true"),
        for pane in vm.panes.iter(){
            section{key:"{pane.view.contrib.0}",class:"window","data-fixed":pane.fixed.then_some("true"),"data-dragged":(vm.dragged==Some(pane.id)).then_some("true"),"data-kind":pane.view.contrib.0,"data-variant":if pane.variant==Variant::Raised{"raised"}else{"quiet"},"aria-label":"{pane.title}",
                left:"{pane.rect.x}px",top:"{pane.rect.y}px",width:"{pane.rect.w}px",height:"{pane.rect.h}px",
                if !pane.fixed{header{class:"window-header","data-drag":DragHandle::Pane(pane.id).to_attr(),title:"{pane.drag_label}",
                    if pane.view.contrib.0=="gui.session"&&!vm.session_tabs.is_empty(){
                        div{class:"session-tabs",role:"tablist","aria-label":"{vm.tabs_label}",title:"{vm.tabs_hint}",
                            for tab in vm.session_tabs.iter(){Tab{key:"{tab.id}",label:tab.label.clone(),title:tab.label.clone(),control:ControlId::SessionTab(tab.index),selected:tab.active,drag:Some(DragHandle::SessionTab(tab.index).to_attr()),class:"session-tab"}}
                        }
                    }
                    if pane.tabs.len()>1{
                        div{class:"pane-tabs",role:"tablist","aria-label":"{pane.title}",
                            for (index,tab) in pane.tabs.iter().enumerate(){Tab{key:"{index}",label:tab.title.clone(),control:ControlId::PaneTab{pane:pane.id,index},selected:tab.active}}
                        }
                    }
                    if pane.menu{div{class:"pane-actions",
                        IconButton{control:ControlId::PaneMenu(pane.id),icon:IconName::More,label:pane.menu_label.clone()}
                    }}
                }}
                div{class:"window-body",
                    match pane.view.contrib.0{
                        "gui.project"=>rsx!{Project{vm:regions.project}},
                        "gui.session"=>rsx!{div{class:"conversation-group",Session{history:regions.history,composer:regions.composer,picker:regions.picker}}},
                        "gui.command"=>rsx!{Command{vm:regions.command}},
                        "gui.todo"=>rsx!{Todo{vm:regions.work}},
                        "gui.tree"=>rsx!{Tree{vm:regions.work}},
                        "gui.layer"=>rsx!{Layer{vm:regions.work}},
                        _=>rsx!{},
                    }
                }
            }
        }
        for split in vm.splits.iter(){Splitter{key:"split-{split.path.to_attr()}",split:split.clone()}}
        if let Some(menu)=&vm.menu{
            div{class:"pane-menu",role:"menu","aria-label":"{menu.label}",left:"{menu.x}px",top:"{menu.y}px",
                for item in menu.items.iter(){RowButton{key:"{item.control.key()}",control:item.control.clone(),class:"menu-item",role:Some("menuitem"),{item.label.clone()}}}
            }
        }
        if let Some(preview)=&vm.preview{
            div{class:"snap-preview","aria-hidden":"true",left:"{preview.rect.x}px",top:"{preview.rect.y}px",width:"{preview.rect.w}px",height:"{preview.rect.h}px",span{class:"snap-label","{preview.label}"}}
        }
    }}
}

/// One overlay's title, kind name, close control and body; the model picker lives in the composer.
fn overlay(
    kind: OverlayKind,
    lang: crate::text::Lang,
    regions: Regions,
) -> Option<(String, &'static str, ControlId, Element)> {
    let (title, name, close, body) = match kind {
        OverlayKind::Settings => (
            st::SETTINGS_TITLE,
            "settings",
            ControlId::SettingsClose,
            rsx! {SettingsDialog{vm:regions.settings}},
        ),
        OverlayKind::ModelPicker => return None,
        OverlayKind::OpenFolder => (
            dt::FOLDER_TITLE,
            "folder",
            ControlId::FolderCancel,
            rsx! {FolderDialog{vm:regions.folder}},
        ),
        OverlayKind::NewSession => (
            dt::SESSION_NEW_TITLE,
            "session",
            ControlId::NewSessionCancel,
            rsx! {NewSessionDialog{vm:regions.new_session}},
        ),
        OverlayKind::Palette => (
            pt::TITLE,
            "palette",
            ControlId::PaletteClose,
            rsx! {PaletteDialog{vm:regions.work}},
        ),
    };
    Some((t(lang, title).to_owned(), name, close, body))
}

/// The overlay layer starts below the top bar, so the fact strip is never covered. Only the top
/// overlay is marked for the page's Tab fallback; the reducer is the authority that ignores the rest.
#[component]
fn Overlays(vm: ReadSignal<Rc<OverlayVm>>) -> Element {
    let regions = use_context::<Regions>();
    let vm = vm.read().clone();
    let lang = vm.lang;
    let last = vm.layers.len().saturating_sub(1);
    rsx! {
        for kind in vm.layers.iter().enumerate().filter_map(|(index,kind)|overlay(*kind,lang,regions).map(|row|(index,row))){
            {let (index,(title,name,close,body))=kind;rsx!{Modal{key:"{name}",title,kind:name,close,close_label:t(lang,dt::MODAL_CLOSE).to_owned(),top:index==last&&vm.approval.is_none(),suspended:vm.approval.is_some(),{body}}}}
        }
        // The suspended dialog stays in AppState; only the approval owns the modal layer.
        if let Some(card)=vm.approval.clone(){{let title=card.sentence.clone();rsx!{div{class:"approval-modal",role:"dialog","aria-modal":"true","aria-label":title,"data-overlay-top":"true",div{class:"approval-dock",CardView{vm:card}}}}}}
    }
}

// ---------------------------------------------------------------- the driver

pub(crate) struct Shell {
    dom: VirtualDom,
    writer: MutationState,
    bytes: Vec<u8>,
    link: Link,
    state: AppState,
    queue: Queue,
    slot: Slot,
    sender: tokio::sync::mpsc::Sender<Queued>,
    budget: Arc<tokio::sync::Semaphore>,
    mounted: bool,
    persist: bool,
    seen: (Revisions, bool),
}
impl Shell {
    pub fn saved_state_reset(&mut self) {
        self.queue
            .dispatch(crate::app::action::Action::SavedStateReset);
    }

    pub(crate) fn browser_pages(&self) -> std::collections::BTreeMap<String, (String, u32)> {
        let state = &self.state;
        if !state.overlays.is_empty()
            || state.host.facts.pending_approvals > 0
            || state.card().is_some()
            || state.drag.is_some()
            || !state.visible
        {
            return Default::default();
        }
        if !state
            .layout
            .views()
            .iter()
            .any(|v| v.contrib.0 == "gui.session")
        {
            return Default::default();
        }
        let Some(key) = state.active() else {
            return Default::default();
        };
        let Some(side) = state
            .sessions
            .get(key)
            .map(|s| &s.sidebar)
            .filter(|s| s.tab == 0)
        else {
            return Default::default();
        };
        side.url
            .as_ref()
            .map(|url| std::iter::once((key.to_string(), (url.clone(), side.revision))).collect())
            .unwrap_or_default()
    }
    pub(crate) fn new(
        sender: tokio::sync::mpsc::Sender<Queued>,
        budget: Arc<tokio::sync::Semaphore>,
        native: bool,
        layout: Desktop,
        prefs: Prefs,
    ) -> Self {
        dioxus_html::set_event_converter(Box::new(SerializedHtmlEventConverter));
        let state = AppState::new(layout, prefs, native);
        let queue = Queue::default();
        let slot: Slot = Rc::new(Cell::new(None));
        let mut dom = VirtualDom::new(App)
            .with_root_context(project_all(&state))
            .with_root_context(slot.clone())
            .with_root_context(queue.clone());
        let mut writer = MutationState::new();
        dom.rebuild(&mut writer);
        let seen = (state.rev.clone(), true);
        Self {
            dom,
            writer,
            bytes: Vec::new(),
            link: Link::new(),
            state,
            queue,
            slot,
            sender,
            budget,
            mounted: false,
            persist: false,
            seen,
        }
    }
    #[cfg(test)]
    pub(crate) fn state(&self) -> &AppState {
        &self.state
    }
    pub(crate) fn restore_drafts(&mut self, drafts: Vec<crate::persist::DraftText>) {
        self.state.restored = drafts;
    }
    /// The saved session tabs of the reopened project (R8; native only).
    pub(crate) fn restore_tabs(&mut self, parked: Vec<(String, Vec<u64>)>) {
        self.state.tabs = crate::app::tabs::Tabs::default().with_parked(parked);
    }
    pub(crate) fn mounted(&self) -> bool {
        self.mounted
    }
    /// True once after something worth saving changed.
    pub(crate) fn take_persist(&mut self) -> bool {
        std::mem::take(&mut self.persist)
    }
    pub(crate) fn close(&mut self) {
        self.queue.0.borrow_mut().clear();
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.link
            .deadline()
            .into_iter()
            .chain(wake(&self.state))
            .min()
    }
    pub(crate) fn check_deadline(&mut self, now: Instant) -> Result<(), String> {
        self.link.check_deadline(now)
    }

    /// Closed page messages, in order; the first exact acknowledgement starts the Host.
    pub(crate) fn display(
        &mut self,
        messages: impl IntoIterator<Item = Message>,
        now: Instant,
    ) -> Result<(), String> {
        for message in messages {
            let ack = if let Message::Ack { sequence, .. } = &message {
                Some(*sequence)
            } else {
                None
            };
            let was_flight = !self.link.acknowledged();
            for delivery in self.link.message(message, now)? {
                match delivery {
                    Delivery::Ui(ui) => {
                        if !self.queue.dispatch(Action::Ui(ui)) {
                            return Err("action queue overflow".into());
                        }
                    }
                    Delivery::Fire {
                        name,
                        el,
                        value,
                        nonce,
                    } => {
                        if name != "click" || self.input_nonce(nonce.as_deref()) {
                            bridge::fire(&self.dom.runtime(), name, el, value);
                        }
                    }
                    Delivery::Key { chord, nonce } => {
                        if self.input_nonce(nonce.as_deref())
                            && !self.queue.dispatch(Action::Ui(Ui::Key(chord)))
                        {
                            return Err("action queue overflow".into());
                        }
                    }
                }
            }
            if was_flight
                && self.link.acknowledged()
                && let Some(sequence) = ack
            {
                for slice in self.state.sessions.values_mut() {
                    slice.history.acknowledge(sequence);
                }
                self.queue.dispatch(Action::Tick(now));
            }
            self.pump(now)?;
        }
        if !self.mounted && self.link.acknowledged() {
            self.mounted = true;
            self.queue.dispatch(Action::Ui(Ui::Mounted));
            self.pump(now)?;
        }
        Ok(())
    }
    /// A queued click/key belongs to the card that was displayed when the input happened.
    fn input_nonce(&self, nonce: Option<&str>) -> bool {
        let accepted = self.state.card().map(|card| card.nonce.as_str()) == nonce;
        if !accepted {
            eprintln!("GUI approval input refused: nonce is not the displayed request");
        }
        accepted
    }
    /// One actor message (a reply or a push).
    pub(crate) fn host(&mut self, reply: Reply, now: Instant) -> Result<(), String> {
        let state = &self.state;
        if reply.epoch == state.host.epoch.0
            && reply
                .result
                .as_ref()
                .ok()
                .and_then(|v| v["workspace"].as_str())
                .is_some()
            && reply.id.is_some_and(|id| {
                state.requests.get(&RequestId(id)).is_some_and(|pending| {
                    pending.tag == crate::app::state::RequestTag::OpenWorkspace
                })
            })
            && let Some(workspace) = &state.host.workspace
        {
            let drafts = state
                .composers
                .iter()
                .filter(|(_, d)| !d.text.is_empty())
                .map(|(key, d)| crate::persist::DraftText {
                    workspace: workspace.into(),
                    session: key.to_string(),
                    head: state.sessions.get(key).and_then(|slice| slice.history.head),
                    text: d.text.clone(),
                })
                .collect::<Vec<_>>();
            self.state.restored.extend(drafts);
        }
        let state = &self.state;
        if let Some(message) = wire::message(reply, state.host.epoch, |id| {
            state
                .requests
                .get(&RequestId(id))
                .map(|pending| pending.tag.clone())
        }) && !self.queue.dispatch(Action::Host(message))
        {
            return Err("action queue overflow".into());
        }
        self.pump(now)
    }
    pub(crate) fn tick(&mut self, now: Instant) -> Result<(), String> {
        if wake(&self.state).is_some_and(|at| at <= now) {
            self.queue.dispatch(Action::Tick(now));
        }
        self.pump(now)
    }
    /// Pop, reduce, run effects; at most `PUMP_ROUNDS` actions per call, then project.
    fn pump(&mut self, now: Instant) -> Result<(), String> {
        for _ in 0..PUMP_ROUNDS {
            let Some(action) = self.queue.pop() else {
                break;
            };
            for effect in reduce(&mut self.state, action, now) {
                self.run(effect);
            }
            self.place_restored();
        }
        if !self.queue.is_empty() {
            return Err("action pump exceeded its rounds".into());
        }
        self.project();
        Ok(())
    }
    fn run(&mut self, effect: Effect) {
        match effect {
            Effect::Host { id, epoch, op } => {
                if let Err(error) = hostdriver::send(&self.sender, &self.budget, id, epoch, op) {
                    self.queue.dispatch(Action::Host(HostMsg {
                        epoch,
                        body: HostBody::Reply {
                            id,
                            result: Err(error),
                        },
                    }));
                }
            }
            Effect::Persist => self.persist = true,
            Effect::RejectField { field, edit } => self.link.reject_field(&field, edit),
            Effect::Focus { target, req } => self.link.request_focus(target.key.key(), req),
        }
    }
    /// A draft of the last launch becomes composer text of the first conversation shown for the
    /// same project; it is marked restored and is never a send target by itself. A draft saved for a
    /// conversation that had no Log head (still `live:`) matches the empty conversation at the next
    /// launch: its recorded head is `None`, so the match is by equality with the active facts head,
    /// never by the launch-local runtime id (`spec/gui.md:79`).
    fn place_restored(&mut self) {
        if self.state.restored.is_empty() {
            return;
        }
        let (Some(key), Some(workspace)) = (
            self.state.active().cloned(),
            self.state.host.workspace.clone(),
        ) else {
            return;
        };
        let Ok(opened) = std::fs::canonicalize(&workspace) else {
            return;
        };
        let at = self.state.restored.iter().position(|d| {
            d.head == self.state.host.facts.head
                && std::fs::canonicalize(&d.workspace).ok().as_ref() == Some(&opened)
        });
        if let Some(at) = at
            && self
                .state
                .composers
                .get(&key)
                .is_none_or(|d| d.text.is_empty())
        {
            let draft = self.state.restored.remove(at);
            self.state.composers.insert(
                key,
                Draft {
                    text: draft.text,
                    version: 1,
                    restored: Some(Restored { head: draft.head }),
                },
            );
        }
    }
    /// Set every region whose projection changed; the desktop is re-projected only when its inputs moved.
    fn project(&mut self) {
        let Some(regions) = self.slot.get() else {
            return;
        };
        let state = &self.state;
        let mut changed = false;
        let desktop_key = (
            state.rev.layout,
            state.rev.overlays,
            state.rev.prefs,
            state.rev.desk_host,
        );
        let desktop_due = (
            self.seen.0.layout,
            self.seen.0.overlays,
            self.seen.0.prefs,
            self.seen.0.desk_host,
        ) != desktop_key
            || self.seen.1;
        self.seen = (state.rev.clone(), false);
        let overlay = |kind| state.overlays.iter().any(|o| o.kind == kind);
        self.dom.in_runtime(|| {
            fn put<T: PartialEq + 'static>(signal: Signal<Rc<T>>, value: T, changed: &mut bool) {
                let mut signal = signal;
                if **signal.peek() != value {
                    signal.set(Rc::new(value));
                    *changed = true;
                }
            }
            put(regions.top, select::top_bar(state), &mut changed);
            if desktop_due {
                put(regions.desktop, select::desktop(state), &mut changed);
            }
            put(regions.project, select::project(state), &mut changed);
            put(regions.history, select::history(state), &mut changed);
            put(regions.composer, select::composer(state), &mut changed);
            put(regions.command, select::command(state), &mut changed);
            put(regions.work, crate::app::work::select(state), &mut changed);
            put(regions.overlays, select::overlays(state), &mut changed);
            put(regions.toasts, select::toasts(state), &mut changed);
            put(regions.attrs, attrs(state), &mut changed);
            if overlay(OverlayKind::Settings) {
                put(regions.settings, select::settings(state), &mut changed);
            }
            put(regions.picker, select::picker(state), &mut changed);
            if overlay(OverlayKind::OpenFolder) {
                put(regions.folder, select::folder(state), &mut changed);
            }
            if overlay(OverlayKind::NewSession) {
                put(
                    regions.new_session,
                    select::new_session(state),
                    &mut changed,
                );
            }
        });
        if changed {
            self.link.mark_dirty();
        }
    }
    /// The text of every declared field currently on the page.
    fn owned_fields(&self) -> Vec<(FieldId, Rc<String>)> {
        let s = &self.state;
        let mut out = Vec::new();
        let owner = s.shown_owner();
        let session_open = s
            .layout
            .views()
            .iter()
            .any(|v| v.contrib.0 == "gui.session");
        if session_open
            && let Some(key) = owner.as_ref()
            && let Some(side) = s
                .sessions
                .get(key)
                .map(|s| &s.sidebar)
                .filter(|side| side.tab == 0)
        {
            out.push((FieldId::BrowserUrl(key.clone()), side.address.text.clone()));
        }
        if session_open
            && let Some(key) = owner.as_ref()
            && let Some(draft) = s.composers.get(key)
        {
            out.push((FieldId::Draft(key.clone()), draft.text.clone()));
        }
        if s.overlays.iter().any(|o| o.kind == OverlayKind::OpenFolder) {
            out.push((FieldId::FolderPath, s.folder.text.clone()));
        }
        if let Some(renaming) = &s.list.renaming {
            out.push((FieldId::SessionName, renaming.draft.text.clone()));
        }
        if s.overlays.iter().any(|o| o.kind == OverlayKind::Palette) {
            out.push((FieldId::Palette, s.work.palette.line.text.clone()));
        }
        if s.layout.views().iter().any(|v| v.contrib.0 == "gui.todo") {
            out.push((FieldId::TodoInput, s.work.input.text.clone()));
        }
        if s.overlays.iter().any(|o| o.kind == OverlayKind::Settings)
            && s.settings.page == crate::screens::settings_catalog::Page::Models
        {
            match &s.settings.add {
                Some(add) => out.push(if add.chosen.is_some() {
                    (FieldId::CustomUrl, add.url.text.clone())
                } else {
                    (FieldId::CatalogSearch, add.search.text.clone())
                }),
                None => {
                    out.push((FieldId::ModelFilter, s.settings.filter.text.clone()));
                    if crate::app::reduce::picked(&s.settings).is_some_and(|row| row.id == "custom")
                    {
                        out.push((FieldId::CustomModel, s.settings.custom_model.text.clone()));
                    }
                }
            }
        }
        if s.overlays.iter().any(|o| o.kind == OverlayKind::Settings)
            && s.settings.page == crate::screens::settings_catalog::Page::Plugins
        {
            out.push((FieldId::PluginSource, s.settings.plugin_source.text.clone()));
            out.push((FieldId::PluginName, s.settings.plugin_name.text.clone()));
        }
        if s.layout
            .views()
            .iter()
            .any(|v| v.contrib.0 == "gui.command")
        {
            out.push((FieldId::CommandChat, s.command.chat.text.clone()));
        }
        out
    }
    /// The next frame as call arguments `sequence,edits,values`: native wraps them in
    /// `window.__log10Edits(...)`, the browser stream in one `[...]` NDJSON line.
    pub(crate) fn frame(&mut self, now: Instant) -> Result<Option<String>, String> {
        if self.link.ready(now)?.is_none() {
            return Ok(None);
        }
        self.link.fields.sync(self.owned_fields())?;
        self.link.set_keys(&keymap::active_chords(&self.state))?;
        if !self.link.dirty() {
            return Ok(None);
        }
        self.dom.render_immediate(&mut self.writer);
        self.bytes.clear();
        self.writer.write_memory_into(&mut self.bytes);
        let sequence = self.link.ready(now)?.ok_or("display lost ready state")?;
        let frame = self.link.script(now, &self.bytes)?;
        for slice in self.state.sessions.values_mut() {
            slice.history.rendered(sequence);
        }
        Ok(Some(frame))
    }
    /// The state a save records: layout (strings), preferences, drafts and recent folders.
    pub(crate) fn snapshot(&self) -> crate::persist::Snapshot {
        let s = &self.state;
        let (root, initial) = layout::encode(&s.layout);
        let workspace = s.host.workspace.as_ref().map(std::path::PathBuf::from);
        let mut drafts: Vec<_> = match &workspace {
            Some(workspace) => s
                .composers
                .iter()
                .filter(|(_, d)| !d.text.is_empty())
                .map(|(key, d)| crate::persist::DraftText {
                    workspace: workspace.clone(),
                    session: key.to_string(),
                    head: s.sessions.get(key).and_then(|slice| slice.history.head),
                    text: d.text.clone(),
                })
                .collect(),
            _ => Vec::new(),
        };
        if let (Some(workspace), Some((key, text))) = (&workspace, s.sending_draft()) {
            drafts.retain(|d| d.session != key.to_string());
            drafts.push(crate::persist::DraftText {
                workspace: workspace.clone(),
                session: key.to_string(),
                head: s.sessions.get(key).and_then(|slice| slice.history.head),
                text: text.clone(),
            });
        }
        drafts.extend(self.state.restored.iter().cloned());
        crate::persist::Snapshot {
            workspace,
            layout: Some(crate::persist::Layout { root, initial }),
            drafts,
            prefs: crate::persist::Prefs::from_state(&s.prefs),
            recent: s.prefs.recent.iter().map(Into::into).collect(),
            window: None,
            tabs: s.tabs.heads(),
            parked: s.tabs.parked.clone(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        control::SessionKey,
        state::{Rows, SettingsPage},
    };
    use crate::bridge::protocol::decode;
    use crate::link::actor::{Kind, QUEUE};
    use crate::layout::Size;
    use crate::screens::settings_catalog::{PAGES, Page};
    use serde_json::json;
    fn boot() -> (Shell, tokio::sync::mpsc::Receiver<Queued>) {
        let (sender, receiver) = tokio::sync::mpsc::channel(QUEUE);
        let budget = Arc::new(tokio::sync::Semaphore::new(
            crate::compat::RPC_QUEUE_BYTES,
        ));
        (
            Shell::new(
                sender,
                budget,
                true,
                layout::product_default(Size { w: 1280., h: 752. }),
                Prefs::default(),
            ),
            receiver,
        )
    }
    fn msg(value: serde_json::Value) -> Message {
        decode(&value.to_string()).unwrap()
    }
    /// The first frame and its exact acknowledgement; returns the next sequence number.
    fn start(shell: &mut Shell, now: Instant) -> u64 {
        shell.display([msg(json!({"kind":"ready"}))], now).unwrap();
        let first = shell.frame(now).unwrap().expect("first frame");
        assert!(first.starts_with("1,\""));
        shell
            .display([msg(json!({"kind":"ack","sequence":1}))], now)
            .unwrap();
        2
    }
    fn push(shell: &mut Shell, now: Instant, kind: Kind, value: serde_json::Value) {
        shell
            .host(
                Reply {
                    epoch: 0,
                    id: None,
                    kind,
                    result: Ok(value),
                },
                now,
            )
            .unwrap();
    }
    fn facts(session: &str, head: u64, running: bool) -> serde_json::Value {
        json!({"status":{"head":head,"running":running,"status":if running{"running"}else{"stopped"},"session":session,"model":"claude-sonnet","mode":"auto","usage":{"tokens":10},"queue":0,"queued_inputs":0,"pending_approvals":1,"pending_lands":0},"approver":true,"input_registered":true,"workspace":"/work/project"})
    }
    #[tokio::test(flavor = "current_thread")]
    async fn folder_open_replies_retire_the_shell_effect_across_real_actor_epochs() {
        use crate::app::state::RequestTag;
        use crate::link::{actor, driver};
        tokio::task::LocalSet::new()
            .run_until(async {
                let base = std::env::temp_dir().join(format!(
                    "shell-open-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                let first = base.join("first");
                let second = base.join("second");
                std::fs::create_dir_all(&first).unwrap();
                std::fs::create_dir_all(&second).unwrap();
                std::fs::create_dir_all(base.join("home")).unwrap();
                let options = log10_cli::host::options::Options::parse([
                    "--rpc".into(),
                    "--home".into(),
                    base.join("home").to_string_lossy().into(),
                ])
                .unwrap();
                let (mut shell, incoming) = boot();
                let now = Instant::now();
                start(&mut shell, now);
                let (stop, stopping) = tokio::sync::oneshot::channel();
                let (output, mut replies) = tokio::sync::mpsc::unbounded_channel();
                let output_budget = Arc::new(tokio::sync::Semaphore::new(
                    crate::compat::RPC_QUEUE_BYTES,
                ));
                let actor = tokio::task::spawn_local(async move {
                    actor::serve(
                        incoming,
                        stopping,
                        (options, false),
                        true,
                        "gui",
                        |_| {},
                        |reply| {
                            output
                                .send(driver::packet(reply, &output_budget).expect("bounded reply"))
                                .unwrap();
                        },
                    )
                    .await
                });
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::OpenSettings)));
                shell.pump(Instant::now()).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(20), async {
                    while shell.state.settings.provider.is_none()
                        || shell.state.settings.extensions.is_none()
                    {
                        let reply = replies.recv().await.expect("user settings output");
                        assert!(
                            reply.reply.result.is_ok(),
                            "settings without a project failed: {:?}",
                            reply.reply.result
                        );
                        shell.host(reply.reply, Instant::now()).unwrap();
                        if let Some(frame) = shell.frame(Instant::now()).unwrap() {
                            let sequence = frame.split(',').next().unwrap().parse::<u64>().unwrap();
                            shell
                                .display(
                                    [msg(json!({"kind":"ack","sequence":sequence}))],
                                    Instant::now(),
                                )
                                .unwrap();
                        }
                    }
                })
                .await
                .expect("settings still require a project");
                assert!(shell.state.host.workspace.is_none());
                assert!(matches!(
                    select::settings(&shell.state).body,
                    crate::app::vm::SettingsBody::Models(_)
                ));
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::SettingsClose)));
                shell.pump(Instant::now()).unwrap();
                for (index, path) in [&first, &second, &first].iter().enumerate() {
                    if index == 1 {
                        let key = shell.state.active().unwrap().clone();
                        shell.queue.dispatch(Action::Ui(Ui::Field {
                            field: FieldId::Draft(key),
                            value: Rc::new("keep the first project draft".into()),
                            edit: 1,
                        }));
                        shell.pump(Instant::now()).unwrap();
                        assert!(
                            !select::folder(&shell.state).busy_open,
                            "an unsent draft is not an operation in progress"
                        );
                    }
                    shell
                        .queue
                        .dispatch(Action::Ui(Ui::Click(ControlId::ProjectName)));
                    shell.pump(Instant::now()).unwrap();
                    shell.queue.dispatch(Action::Ui(Ui::Field {
                        field: FieldId::FolderPath,
                        value: Rc::new(path.to_string_lossy().into_owned()),
                        edit: 1,
                    }));
                    shell
                        .queue
                        .dispatch(Action::Ui(Ui::Click(ControlId::FolderOpen)));
                    shell.pump(Instant::now()).unwrap();
                    assert!(
                        shell
                            .state
                            .requests
                            .values()
                            .any(|p| p.tag == RequestTag::OpenWorkspace)
                    );
                    tokio::time::timeout(std::time::Duration::from_secs(20), async {
                        loop {
                            let reply = replies.recv().await.expect("actor output");
                            if reply.reply.id.is_some_and(|id| {
                                shell
                                    .state
                                    .requests
                                    .get(&crate::app::control::RequestId(id))
                                    .is_some_and(|pending| pending.tag == RequestTag::OpenWorkspace)
                            }) {
                                assert!(
                                    reply.reply.result.is_ok(),
                                    "real project open failed: {:?}",
                                    reply.reply.result
                                );
                            }
                            shell.host(reply.reply, Instant::now()).unwrap();
                            if let Some(frame) = shell.frame(Instant::now()).unwrap() {
                                let sequence =
                                    frame.split(',').next().unwrap().parse::<u64>().unwrap();
                                shell
                                    .display(
                                        [msg(json!({"kind":"ack","sequence":sequence}))],
                                        Instant::now(),
                                    )
                                    .unwrap();
                            }
                            if shell.state.host.epoch.0 == index as u32
                                && shell.state.host.facts.session.is_some()
                                && !shell
                                    .state
                                    .requests
                                    .values()
                                    .any(|p| p.tag == RequestTag::OpenWorkspace)
                            {
                                break;
                            }
                        }
                    })
                    .await
                    .expect("OpenWorkspace never retired through Shell/actor/packet/wire");
                    assert_eq!(
                        std::fs::canonicalize(shell.state.host.workspace.as_ref().unwrap())
                            .unwrap(),
                        std::fs::canonicalize(path).unwrap()
                    );
                    assert!(!select::folder(&shell.state).busy_open);
                    assert!(
                        !shell
                            .state
                            .overlays
                            .iter()
                            .any(|o| o.kind == OverlayKind::OpenFolder)
                    );
                    if index == 1 {
                        assert!(
                            shell
                                .snapshot()
                                .drafts
                                .iter()
                                .any(|d| d.text.as_str() == "keep the first project draft"),
                            "a project switch preserves the old draft"
                        );
                    }
                    if index == 2 {
                        assert_eq!(
                            shell.state.composers[shell.state.active().unwrap()]
                                .text
                                .as_str(),
                            "keep the first project draft"
                        );
                    }
                }
                stop.send(()).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(10), actor)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            })
            .await;
    }
    #[test]
    fn page_input_must_name_the_displayed_nonce() {
        use crate::app::state::InlineApproval;
        let (mut shell, _host) = boot();
        assert!(shell.input_nonce(None));
        assert!(!shell.input_nonce(Some(&"f".repeat(32))));
        let card = |tag: char| InlineApproval {
            nonce: tag.to_string().repeat(32),
            card: Default::default(),
            pages: Vec::new(),
            patterns: Vec::new(),
            waiting: 1,
        };
        shell.state.host.facts.approval = Some(card('a'));
        shell.state.approval.nonce = Some("a".repeat(32));
        assert!(!shell.input_nonce(None) && !shell.input_nonce(Some(&"f".repeat(32))));
        assert!(shell.input_nonce(Some(&"a".repeat(32))));
        shell.state.host.facts.approval = Some(card('b'));
        shell.state.approval.nonce = Some("b".repeat(32));
        assert!(
            !shell.input_nonce(Some(&"a".repeat(32))),
            "the reused DOM button cannot answer the next request"
        );
        assert!(shell.input_nonce(Some(&"b".repeat(32))));
        shell.state.host.facts.approval = None;
        assert!(!shell.input_nonce(Some(&"b".repeat(32))));
    }
    async fn todo_pages(items: usize, text: &str) {
        use crate::app::state::RequestTag;
        use log10_cli::host::{self, options::Options};
        use log10_core::{log::InputSource, runtime::HostOp};
        let base = tokio::task::LocalSet::new()
            .run_until(async {
                let mut app = crate::link::actor::test_app().unwrap();
                let base = std::env::temp_dir()
                    .join(format!("gui-todo-r2-{}-{items}", std::process::id()));
                let workspace = base.join("work");
                std::fs::create_dir_all(&workspace).unwrap();
                let options = Options {
                    mode: host::options::Mode::Rpc,
                    workspace,
                    home: Some(base.join("home")),
                    prompt: None,
                    resume: None,
                    patch: None,
                    command: None,
                };
                let host = host::open(&app, &options).await.unwrap();
                let source = || InputSource::BoundScreen(host.handle.human_utterance(""));
                let config = crate::link::ops::line(&host, "/config", "gui", false, false)
                    .await
                    .unwrap();
                let expected = serde_json::to_string(&crate::link::ops::config(
                    &host.runtime.user_config(),
                ))
                .unwrap();
                assert!(
                    config["text"]
                        .as_str()
                        .unwrap()
                        .starts_with(&expected.chars().take(256).collect::<String>()),
                    "palette dispatch uses the Settings projection, never CLI ConfigList"
                );
                host.host_op(
                    HostOp::Todo {
                        id: "list/l1".into(),
                        value: Some(json!({"title":"Plan","held":false}).to_string()),
                    },
                    source(),
                )
                .await
                .unwrap();
                for n in 0..items {
                    let value = json!({"text":text,"state":"pending"}).to_string();
                    assert!(value.len() <= crate::compat::STATE_RECORD_BYTES);
                    host.host_op(
                        HostOp::Todo {
                            id: format!("item/l1/i{n:03}"),
                            value: Some(value),
                        },
                        source(),
                    )
                    .await
                    .unwrap();
                }
                if items == 128 {
                    let first = host.read_state("todo", 0, 128).unwrap();
                    assert_eq!(first["more"], true);
                    assert_eq!(first["next"], 128);
                }
                let (mut shell, mut incoming) = boot();
                let now = Instant::now();
                let mut sequence = start(&mut shell, now);
                push(
                    &mut shell,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut None).unwrap(),
                );
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::WindowSwitch(
                        layout::ContribId("gui.todo"),
                    ))));
                shell.pump(now).unwrap();
                let mut seen = std::collections::BTreeSet::new();
                let mut from = 0;
                loop {
                    while incoming.try_recv().is_ok() {}
                    let id = *shell
                        .state
                        .requests
                        .iter()
                        .find(|(_, pending)| matches!(&pending.tag, RequestTag::Todos))
                        .unwrap()
                        .0;
                    let value = crate::link::ops::todos(&host, from).unwrap();
                    shell
                        .host(
                            Reply {
                                epoch: 0,
                                id: Some(id.0),
                                kind: Kind::Reply,
                                result: Ok(value),
                            },
                            now,
                        )
                        .unwrap();
                    let page = shell.state.work.todo.data.as_ref().unwrap();
                    assert_eq!(page.lists.len(), 1, "every item page has its list header");
                    for item in &page.lists[0].items {
                        assert_eq!(item.text, text);
                        assert!(seen.insert(item.id.clone()));
                    }
                    assert!(page.lists[0].items.len() <= 4);
                    let more = page.more;
                    from = page.next;
                    assert!(shell.frame(now).unwrap().is_some());
                    assert!(shell.bytes.len() < 64 * 1024);
                    assert!(
                        shell.frame(now).unwrap().is_none(),
                        "page is held until its exact carrying ACK"
                    );
                    shell
                        .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                        .unwrap();
                    sequence += 1;
                    if !more {
                        break;
                    }
                    shell
                        .queue
                        .dispatch(Action::Ui(Ui::Click(ControlId::TodoPage(
                            crate::app::control::Direction::Next,
                        ))));
                    shell.pump(now).unwrap();
                }
                assert_eq!(seen.len(), items);
                let pane = layout::rects(&shell.state.layout, &crate::contrib::view_decls())
                    .panes
                    .into_iter()
                    .find(|p| p.tabs.iter().any(|v| v.contrib.0 == "gui.todo"))
                    .unwrap()
                    .id;
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::PaneMenuItem {
                        pane,
                        command: crate::app::control::CommandId::ClosePane(pane),
                    })));
                shell.pump(now).unwrap();
                if shell.frame(now).unwrap().is_some() {
                    shell
                        .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                        .unwrap();
                    sequence += 1;
                }
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::WindowSwitch(
                        layout::ContribId("gui.todo"),
                    ))));
                shell.pump(now).unwrap();
                assert!(shell.frame(now).unwrap().is_some());
                assert!(shell.bytes.len() < 64 * 1024);
                shell
                    .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                    .unwrap();
                drop(host);
                app.shutdown().await.unwrap();
                base
            })
            .await;
        std::fs::remove_dir_all(base).unwrap();
    }
    #[tokio::test(flavor = "current_thread")]
    async fn todo_pages_bound_render() {
        todo_pages(255, &"x".repeat(4067)).await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn todo_pages_keep_list_headers() {
        todo_pages(128, "x").await;
    }
    #[test]
    fn palette_config_uses_renderer_safe_projection() {
        let mut config = log10_core::config::Config::default();
        config.ports.0.insert(
            "provider:test".into(),
            "{\"auth\":\"provider-secret:synthetic-reference\"}".into(),
        );
        let output = crate::link::ops::config(&config);
        assert_eq!(
            crate::app::work::classify("/config"),
            Ok(crate::app::work::Class::Direct)
        );
        let now = Instant::now();
        let (mut shell, _incoming) = boot();
        start(&mut shell, now);
        shell.state.work.palette.out = Some(crate::app::work::PaletteOut::Text(Rc::new(
            output.to_string(),
        )));
        shell
            .queue
            .dispatch(Action::Cmd(crate::app::control::CommandId::OpenPalette));
        shell.pump(now).unwrap();
        let frame = shell.frame(now).unwrap().unwrap();
        assert!(!frame.contains("synthetic-reference") && !frame.contains("provider-secret"));
        assert!(!String::from_utf8_lossy(&shell.bytes).contains("synthetic-reference"));
    }
    #[test]
    fn history_waits_for_carrying_ack() {
        use base64::Engine;
        let now = Instant::now();
        let (mut shell, mut incoming) = boot();
        start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("log:16", 16, false));
        shell.frame(now).unwrap().unwrap(); // ACK 2 deliberately delayed.
        let page = *shell
            .state
            .requests
            .iter()
            .find(|(_, pending)| matches!(&pending.tag, crate::app::state::RequestTag::Page(_)))
            .unwrap()
            .0;
        let entries = (1..=16)
            .rev()
            .map(|id| json!({"id":id,"kind":"user","body":vec![0;32]}))
            .collect::<Vec<_>>();
        shell
            .host(
                Reply {
                    epoch: 0,
                    id: Some(page.0),
                    kind: Kind::Reply,
                    result: Ok(json!({"head":16,"next":null,"entries":entries})),
                },
                now,
            )
            .unwrap();
        assert!(
            !shell
                .state
                .requests
                .values()
                .any(|pending| matches!(&pending.tag, crate::app::state::RequestTag::Body { .. }))
        );
        while incoming.try_recv().is_ok() {}
        shell
            .display([msg(json!({"kind":"ack","sequence":2}))], now)
            .unwrap();
        assert!(
            !shell
                .state
                .requests
                .values()
                .any(|pending| matches!(&pending.tag, crate::app::state::RequestTag::Body { .. })),
            "ACK 2 did not contain the accepted page"
        );
        let mut sequence = 3;
        shell.frame(now).unwrap().unwrap();
        for _ in 0..16 {
            shell
                .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                .unwrap();
            sequence += 1;
            let (id, entry) = shell
                .state
                .requests
                .iter()
                .find_map(|(id, tag)| {
                    if let crate::app::state::RequestTag::Body { entry, .. } = &tag.tag {
                        Some((*id, *entry))
                    } else {
                        None
                    }
                })
                .expect("one body after exact ACK");
            // A different frame is now in flight when the body arrives.
            shell.link.mark_dirty();
            shell.frame(now).unwrap().unwrap();
            shell.host(Reply{epoch:0,id:Some(id.0),kind:Kind::Reply,result:Ok(json!({"entry":entry,"offset":0,"next":4096,"eof":false,"bytes":base64::engine::general_purpose::STANDARD.encode(vec![b'x';4096])}))},now).unwrap();
            assert!(
                !shell.state.requests.values().any(|pending| matches!(
                    &pending.tag,
                    crate::app::state::RequestTag::Body { .. }
                ))
            );
            shell
                .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                .unwrap();
            sequence += 1;
            assert!(
                !shell.state.requests.values().any(|pending| matches!(
                    &pending.tag,
                    crate::app::state::RequestTag::Body { .. }
                ))
            );
            shell.frame(now).unwrap().unwrap();
            assert!(shell.bytes.len() < 64 * 1024);
        }
        shell
            .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
            .unwrap();
        assert!(shell.state.sessions.values().all(|slice| {
            slice
                .history
                .rows
                .iter()
                .all(|row| row.text.as_ref().is_some_and(|text| text.len() == 4096))
        }));
        let pane = select::desktop(&shell.state)
            .panes
            .iter()
            .find(|pane| pane.view.contrib.0 == "gui.session")
            .unwrap()
            .id;
        shell
            .queue
            .dispatch(Action::Ui(Ui::Click(ControlId::PaneMenuItem {
                pane,
                command: crate::app::control::CommandId::ClosePane(pane),
            })));
        shell.pump(now).unwrap();
        assert!(
            shell.state.sessions.values().all(|slice| slice
                .history
                .rows
                .iter()
                .all(|row| row.text.is_none())),
            "hidden body cache would rebuild more than one frame"
        );
        sequence += 1;
        shell.frame(now).unwrap().unwrap();
        shell
            .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
            .unwrap();
        shell
            .queue
            .dispatch(Action::Ui(Ui::Click(ControlId::WindowSwitch(
                crate::layout::ContribId("gui.session"),
            ))));
        shell.pump(now).unwrap();
        shell.frame(now).unwrap().unwrap();
        assert!(
            shell.bytes.len() < 64 * 1024,
            "reopening must hydrate through the same ACK gate"
        );
    }
    #[test]
    fn sliding_tool_groups_keep_cached_bodies_within_the_frame_limit() {
        use crate::app::state::{Row, RowKind};
        for leading_user in [false, true] {
            let now = Instant::now();
            let (mut shell, _incoming) = boot();
            start(&mut shell, now);
            let mut f = facts("log:16", 16, false);
            f["status"]["pending_approvals"] = json!(0);
            push(&mut shell, now, Kind::Facts, f);
            let mut sequence = 2;
            let key = SessionKey::new("log:16").unwrap();
            shell.frame(now).unwrap().unwrap();
            shell
                .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                .unwrap();
            sequence += 1;
            let row = |id| Row {
                id,
                kind: if leading_user && id == 1 {
                    RowKind::User
                } else if id % 2 == 1 {
                    RowKind::ToolUse
                } else {
                    RowKind::ToolResult
                },
                tool: None,
                peer: None,
                body: true,
                text: None,
                offset: 0,
                next: 4096,
                eof: false,
            };
            shell.state.sessions.get_mut(&key).unwrap().history.rows = (1..=16).map(row).collect();
            for index in 0..16 {
                shell.state.sessions.get_mut(&key).unwrap().history.rows[index].text =
                    Some(Rc::new("x".repeat(4096)));
                shell.state.rev.session += 1;
                shell.project();
                shell.frame(now).unwrap().unwrap();
                shell
                    .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                    .unwrap();
                sequence += 1;
            }
            let rows = &mut shell.state.sessions.get_mut(&key).unwrap().history.rows;
            rows.remove(0);
            rows.push(row(17));
            shell.state.rev.session += 1;
            shell.project();
            shell.frame(now).unwrap().unwrap();
            assert!(shell.bytes.len() < 64 * 1024);
        }
    }
    #[test]
    fn drafts_require_exact_log_target() {
        let now = Instant::now();
        let (mut shell, _incoming) = boot();
        start(&mut shell, now);
        let workspace = std::env::temp_dir();
        let path = workspace.to_string_lossy().into_owned();
        shell.restore_drafts(vec![
            crate::persist::DraftText {
                workspace: workspace.clone(),
                session: "old-runtime".into(),
                head: Some(10),
                text: Rc::new("A draft".into()),
            },
            crate::persist::DraftText {
                workspace,
                session: String::new(),
                head: None,
                text: Rc::new("unknown".into()),
            },
        ]);
        let mut b = facts("log:20", 20, false);
        b["workspace"] = json!(path);
        push(&mut shell, now, Kind::Facts, b);
        assert!(shell.state.composers.is_empty());
        assert_eq!(shell.snapshot().drafts.len(), 2);
        let mut a = facts("log:10", 10, false);
        a["workspace"] = json!(path);
        push(&mut shell, now, Kind::Facts, a);
        assert_eq!(
            shell.state.composers[&SessionKey::new("log:10").unwrap()]
                .text
                .as_str(),
            "A draft"
        );
        assert_eq!(shell.state.restored.len(), 1);
        assert!(shell.state.restored[0].head.is_none());
    }
    #[test]
    fn an_empty_live_draft_restores_into_the_empty_conversation() {
        let now = Instant::now();
        let (mut shell, _incoming) = boot();
        start(&mut shell, now);
        let workspace = std::env::temp_dir();
        let path = workspace.to_string_lossy().into_owned();
        shell.restore_drafts(vec![crate::persist::DraftText {
            workspace: workspace.clone(),
            session: "0".into(),
            head: None,
            text: Rc::new("empty draft".into()),
        }]);
        let mut headed = facts("log:20", 20, false);
        headed["workspace"] = json!(path);
        push(&mut shell, now, Kind::Facts, headed);
        assert!(
            shell.state.composers.is_empty(),
            "a None-head draft does not attach to a conversation that has a head"
        );
        let empty = json!({"status":{"head":null,"running":false,"status":"stopped","session":"live:3","model":"m","mode":"auto","usage":{"tokens":10},"queue":0,"queued_inputs":0,"pending_approvals":0,"pending_lands":0},"approver":true,"input_registered":true,"workspace":path});
        push(&mut shell, now, Kind::Facts, empty);
        assert_eq!(
            shell.state.composers[&SessionKey::new("live:3").unwrap()]
                .text
                .as_str(),
            "empty draft",
            "a draft typed in the empty Log restores into the empty conversation"
        );
        assert!(shell.state.restored.is_empty());
    }
    #[test]
    fn rejected_search_and_aggregate_draft_edits_echo_exact_reset_in_frame() {
        let now = Instant::now();
        let (mut shell, _incoming) = boot();
        start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("log:1", 1, false));
        shell
            .queue
            .dispatch(Action::Cmd(crate::app::control::CommandId::OpenPalette));
        shell.pump(now).unwrap();
        shell.queue.dispatch(Action::Ui(Ui::Field {
            field: FieldId::Palette,
            value: Rc::new("x".repeat(1025)),
            edit: 9,
        }));
        shell.pump(now).unwrap();
        let frame = shell.frame(now).unwrap().unwrap();
        let values: serde_json::Value = serde_json::from_str(&format!("[{frame}]")).unwrap();
        assert_eq!(values[2]["rejected"]["palette"], 9);
        assert_eq!(values[2]["fields"]["palette"], "");
        shell
            .display([msg(json!({"kind":"ack","sequence":2}))], now)
            .unwrap();
        shell
            .queue
            .dispatch(Action::Ui(Ui::Click(ControlId::PaletteClose)));
        shell.pump(now).unwrap();
        for id in [2, 3] {
            shell.state.composers.insert(
                SessionKey::new(&format!("log:{id}")).unwrap(),
                Draft {
                    text: Rc::new("x".repeat(crate::limits::MESSAGE_BYTES)),
                    ..Draft::default()
                },
            );
        }
        shell.queue.dispatch(Action::Ui(Ui::Field {
            field: FieldId::Draft(SessionKey::new("log:1").unwrap()),
            value: Rc::new("one more".into()),
            edit: 10,
        }));
        shell.pump(now).unwrap();
        let frame = shell.frame(now).unwrap().unwrap();
        let values: serde_json::Value = serde_json::from_str(&format!("[{frame}]")).unwrap();
        assert_eq!(values[2]["rejected"]["draft:log:1"], 10);
        assert_eq!(values[2]["fields"]["draft:log:1"], "");
    }
    #[tokio::test(flavor = "current_thread")]
    async fn runtime_id_is_not_conversation() {
        use log10_cli::host::{self, options::Options};
        use log10_core::{log::InputSource, runtime::HostOp};
        let base = tokio::task::LocalSet::new()
            .run_until(async {
                let mut app = crate::link::actor::test_app().unwrap();
                let base = std::env::temp_dir().join(format!(
                    "gui-draft-restart-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                let workspace = base.join("work");
                std::fs::create_dir_all(&workspace).unwrap();
                let options = Options {
                    mode: host::options::Mode::Rpc,
                    workspace,
                    home: Some(base.join("home")),
                    prompt: None,
                    resume: None,
                    patch: None,
                    command: None,
                };
                let host = host::open(&app, &options).await.unwrap();
                let source = || InputSource::BoundScreen(host.handle.human_utterance(""));
                host.host_op(
                    HostOp::Rename {
                        head: None,
                        name: "A".into(),
                    },
                    source(),
                )
                .await
                .unwrap();
                let a = host.session().head().unwrap();
                host.host_op(HostOp::New { builder: None }, source())
                    .await
                    .unwrap();
                host.host_op(
                    HostOp::Rename {
                        head: None,
                        name: "B".into(),
                    },
                    source(),
                )
                .await
                .unwrap();
                let runtime = host.session().id;
                let mut anchor = None;
                let now = Instant::now();
                let (mut shell, _incoming) = boot();
                start(&mut shell, now);
                push(
                    &mut shell,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                );
                let b = shell.state.active().unwrap().clone();
                shell.queue.dispatch(Action::Ui(Ui::Field {
                    field: FieldId::Draft(b.clone()),
                    value: Rc::new("B only".into()),
                    edit: 1,
                }));
                shell.pump(now).unwrap();
                let saved = shell.snapshot().drafts;
                host.host_op(HostOp::Resume { head: a }, source())
                    .await
                    .unwrap();
                assert_eq!(host.session().id, runtime);
                anchor = None;
                push(
                    &mut shell,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                );
                assert_ne!(shell.state.active(), Some(&b));
                assert!(
                    !shell
                        .state
                        .composers
                        .contains_key(shell.state.active().unwrap())
                );
                drop(host);
                tokio::task::yield_now().await;
                let host = host::open(&app, &options).await.unwrap();
                assert_ne!(host.session().id, runtime);
                let (mut restarted, _incoming) = boot();
                start(&mut restarted, now);
                restarted.restore_drafts(saved);
                anchor = None;
                push(
                    &mut restarted,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                );
                assert_eq!(restarted.snapshot().drafts.len(), 1);
                let b_head = restarted.state.restored[0].head.unwrap();
                host.host_op(
                    HostOp::Resume { head: b_head },
                    InputSource::BoundScreen(host.handle.human_utterance("")),
                )
                .await
                .unwrap();
                anchor = None;
                push(
                    &mut restarted,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                );
                assert_eq!(
                    restarted.state.composers[restarted.state.active().unwrap()]
                        .text
                        .as_str(),
                    "B only"
                );
                drop(host);
                app.shutdown().await.unwrap();
                base
            })
            .await;
        std::fs::remove_dir_all(base).unwrap();
    }
    #[tokio::test(flavor = "current_thread")]
    async fn held_drafts_recover_exact_head() {
        use crate::app::state::RequestTag;
        use log10_cli::host::{self, options::Options};
        use log10_core::{log::InputSource, runtime::HostOp};
        let base = tokio::task::LocalSet::new()
            .run_until(async {
                let mut app = crate::link::actor::test_app().unwrap();
                let base =
                    std::env::temp_dir().join(format!("gui-held-draft-r2-{}", std::process::id()));
                let workspace = base.join("work");
                std::fs::create_dir_all(&workspace).unwrap();
                let options = Options {
                    mode: host::options::Mode::Rpc,
                    workspace,
                    home: Some(base.join("home")),
                    prompt: None,
                    resume: None,
                    patch: None,
                    command: None,
                };
                let host = host::open(&app, &options).await.unwrap();
                let source = || InputSource::BoundScreen(host.handle.human_utterance(""));
                let (mut shell, _incoming) = boot();
                let now = Instant::now();
                start(&mut shell, now);
                let mut anchor = None;
                push(
                    &mut shell,
                    now,
                    Kind::Facts,
                    crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                );
                let live = shell.state.active().unwrap().clone();
                assert!(live.as_str().starts_with("live:"));
                shell.queue.dispatch(Action::Ui(Ui::Field {
                    field: FieldId::Draft(live.clone()),
                    value: Rc::new("first send".into()),
                    edit: 1,
                }));
                shell
                    .queue
                    .dispatch(Action::Ui(Ui::Click(ControlId::Send(live))));
                shell.pump(now).unwrap();
                let id = *shell
                    .state
                    .requests
                    .iter()
                    .find(|(_, pending)| matches!(&pending.tag, RequestTag::Send { .. }))
                    .unwrap()
                    .0;
                let receipt = host
                    .host_op(
                        HostOp::Queue {
                            text: "first send".into(),
                        },
                        source(),
                    )
                    .await
                    .unwrap();
                shell
                    .host(
                        Reply {
                            epoch: 0,
                            id: Some(id.0),
                            kind: Kind::Reply,
                            result: Ok(receipt),
                        },
                        now,
                    )
                    .unwrap();
                let _ = host.run().await; // Default disconnected model: no provider or API call.
                let initial_head = host.session().head().unwrap();
                for text in ["A draft after send", "A draft after append"] {
                    if text.ends_with("append") {
                        host.host_op(
                            HostOp::Rename {
                                head: None,
                                name: "advanced A".into(),
                            },
                            source(),
                        )
                        .await
                        .unwrap();
                    }
                    push(
                        &mut shell,
                        now,
                        Kind::Facts,
                        crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                    );
                    let head = host.session().head().unwrap();
                    let owner = shell.state.active().unwrap().clone();
                    shell.queue.dispatch(Action::Ui(Ui::Field {
                        field: FieldId::Draft(owner),
                        value: Rc::new(text.into()),
                        edit: 2,
                    }));
                    shell.pump(now).unwrap();
                    shell
                        .queue
                        .dispatch(Action::Ui(Ui::Click(ControlId::NewSessionStart)));
                    shell.pump(now).unwrap();
                    let id = *shell
                        .state
                        .requests
                        .iter()
                        .find(|(_, pending)| matches!(&pending.tag, RequestTag::NewSession))
                        .unwrap()
                        .0;
                    let receipt = host
                        .host_op(HostOp::New { builder: None }, source())
                        .await
                        .unwrap();
                    anchor = None;
                    shell
                        .host(
                            Reply {
                                epoch: 0,
                                id: Some(id.0),
                                kind: Kind::Reply,
                                result: Ok(receipt),
                            },
                            now,
                        )
                        .unwrap();
                    assert_eq!(
                        shell.snapshot().drafts.len(),
                        1,
                        "the receipt/Facts gap still persists every held draft"
                    );
                    push(
                        &mut shell,
                        now,
                        Kind::Facts,
                        crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                    );
                    assert!(
                        shell
                            .state
                            .composers
                            .get(shell.state.active().unwrap())
                            .is_none_or(|d| d.text.is_empty())
                    );
                    if text.ends_with("append") {
                        shell.state.work.tree_sel = Some(initial_head);
                        shell
                            .queue
                            .dispatch(Action::Ui(Ui::Click(ControlId::TreeResume)));
                        shell.pump(now).unwrap();
                        let id = *shell
                            .state
                            .requests
                            .iter()
                            .find(|(_, pending)| matches!(&pending.tag, RequestTag::Resume(_)))
                            .unwrap()
                            .0;
                        let receipt = host
                            .host_op(HostOp::Rewind { to: initial_head }, source())
                            .await
                            .unwrap();
                        anchor = None;
                        shell
                            .host(
                                Reply {
                                    epoch: 0,
                                    id: Some(id.0),
                                    kind: Kind::Reply,
                                    result: Ok(receipt),
                                },
                                now,
                            )
                            .unwrap();
                        push(
                            &mut shell,
                            now,
                            Kind::Facts,
                            crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                        );
                        assert!(
                            shell
                                .state
                                .composers
                                .get(shell.state.active().unwrap())
                                .is_none_or(|d| d.text.is_empty()),
                            "the old anchor cannot expose a draft authored at a later head"
                        );
                    }
                    shell.state.list.rows = vec![crate::app::state::ListRow {
                        age_ms: None,
                        head,
                        name: None,
                        current: false,
                    }];
                    shell
                        .queue
                        .dispatch(Action::Ui(Ui::Click(ControlId::SessionRow(head))));
                    shell.pump(now).unwrap();
                    let id = *shell
                        .state
                        .requests
                        .iter()
                        .find(|(_, pending)| matches!(&pending.tag, RequestTag::Resume(_)))
                        .unwrap()
                        .0;
                    let receipt = host
                        .host_op(HostOp::Resume { head }, source())
                        .await
                        .unwrap();
                    anchor = None;
                    shell
                        .host(
                            Reply {
                                epoch: 0,
                                id: Some(id.0),
                                kind: Kind::Reply,
                                result: Ok(receipt),
                            },
                            now,
                        )
                        .unwrap();
                    push(
                        &mut shell,
                        now,
                        Kind::Facts,
                        crate::link::actor::status_json(&host, "gui", &mut anchor).unwrap(),
                    );
                    assert_eq!(
                        shell.state.composers[shell.state.active().unwrap()]
                            .text
                            .as_str(),
                        text
                    );
                    assert_eq!(
                        shell.snapshot().drafts.len(),
                        1,
                        "reselection moves ownership; it never copies the draft"
                    );
                }
                drop(host);
                app.shutdown().await.unwrap();
                base
            })
            .await;
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn the_first_ack_starts_the_host_and_every_frame_stays_within_its_bounds() {
        let now = Instant::now();
        let (mut shell, mut host) = boot();
        let mut sequence = start(&mut shell, now);
        assert!(
            host.try_recv().is_ok(),
            "Ready is requested after the first exact ack"
        );
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, true));
        let frame = shell.frame(now).unwrap().expect("facts change the page");
        assert!(frame.len() < crate::compat::RPC_QUEUE_BYTES && shell.bytes.len() < 64 * 1024);
        assert!(shell.frame(now).unwrap().is_none(), "one frame in flight");
        shell
            .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
            .unwrap();
        sequence += 1;
        assert!(
            shell.frame(now).unwrap().is_none(),
            "nothing changed since the last frame"
        );
        assert_eq!(shell.state().active().map(|k| k.as_str()), Some("3f1a"));
        let _ = sequence;
    }
    #[test]
    fn a_click_reaches_the_reducer_through_the_dom_and_typing_never_renders_the_view() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        let sequence = start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        shell.frame(now).unwrap();
        shell
            .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
            .unwrap();
        let found = (0..400usize).any(|el| {
            bridge::fire(&shell.dom.runtime(), "click", el, None);
            let mut hit = false;
            while let Some(action) = shell.queue.pop() {
                hit |= matches!(action, Action::Ui(Ui::Click(ControlId::OpenSettings)));
            }
            hit
        });
        assert!(found, "no element of the first frame opens settings");
        shell.display([msg(json!({"kind":"field","sequence":sequence,"field":"draft:3f1a","value":"hello"}))],now).unwrap();
        assert_eq!(
            shell.state().composers[&SessionKey::new("3f1a").unwrap()]
                .text
                .as_str(),
            "hello"
        );
        let frame = shell.frame(now).unwrap().unwrap_or_default();
        assert!(
            !shell.bytes.is_empty() || frame.contains("hello"),
            "the typed text is echoed to the page in values.fields"
        );
    }
    #[test]
    fn the_text_size_preference_reaches_the_page_and_a_session_row_renders_its_actions() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        let sequence = start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        shell.frame(now).unwrap();
        shell
            .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
            .unwrap();
        shell.state.list.rows = vec![
            crate::app::state::ListRow {
                age_ms: None,
                head: 5,
                name: Some("alpha".into()),
                current: true,
            },
            crate::app::state::ListRow {
                age_ms: None,
                head: 2,
                name: None,
                current: false,
            },
        ];
        shell
            .queue
            .dispatch(Action::Ui(Ui::Click(ControlId::TextSize(1300))));
        shell.pump(now).unwrap();
        assert_eq!(attrs(&shell.state).text_size, 1300);
        assert_eq!(shell.state().layout.scale, 1.3);
        assert!(
            shell.frame(now).unwrap().is_some(),
            "the new attribute and the rows are a frame"
        );
        let found = (0..600usize)
            .filter(|el| {
                bridge::fire(&shell.dom.runtime(), "click", *el, None);
                let mut hits = Vec::new();
                while let Some(action) = shell.queue.pop() {
                    if let Action::Ui(Ui::Click(control)) = action {
                        hits.push(control);
                    }
                }
                hits.iter().any(|control| {
                    matches!(
                        control,
                        ControlId::SessionRename(2)
                            | ControlId::SessionArchive(2)
                            | ControlId::SessionDelete(2)
                            | ControlId::PaneMenu(_)
                    )
                })
            })
            .count();
        assert!(
            found >= 4,
            "row actions and pane menus are rendered controls: {found}"
        );
    }
    #[test]
    fn conversation_header_names_the_window_and_saved_names_update_the_sidebar() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        start(&mut shell, now);
        for name in ["alpha", "beta"] {
            shell.state.list.rows = vec![crate::app::state::ListRow {
                age_ms: None,
                head: 5,
                name: Some(name.into()),
                current: true,
            }];
            shell.state.rev.host += 1;
            shell.state.rev.desk_host += 1;
            shell.project();
            let regions = shell.slot.get().unwrap();
            assert_eq!(
                regions
                    .desktop
                    .peek()
                    .panes
                    .iter()
                    .find(|p| p.view.contrib.0 == "gui.session")
                    .unwrap()
                    .title,
                t(
                    shell.state.lang(),
                    crate::screens::project_text::WINDOW_SESSION
                )
            );
            assert_eq!(
                regions
                    .project
                    .peek()
                    .sessions
                    .iter()
                    .find(|s| s.head == 5)
                    .unwrap()
                    .title,
                name
            );
        }
    }
    #[test]
    fn streamed_host_updates_do_not_mask_the_next_desktop_change() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        shell.state.list.rows = vec![crate::app::state::ListRow {
            age_ms: None,
            head: 5,
            name: Some("alpha".into()),
            current: true,
        }];
        shell.state.rev.desk_host += 1;
        shell.project();
        let desktop = shell.slot.get().unwrap().desktop;
        assert_eq!(desktop.peek().session_tabs[0].label, "alpha");

        // Streaming usage changes the Host revision, but not the desktop's inputs.
        for tokens in [99, 100] {
            let mut value = facts("3f1a", 5, false);
            value["status"]["usage"]["tokens"] = json!(tokens);
            push(&mut shell, now, Kind::Facts, value);
        }
        assert_eq!(shell.state.rev.host, shell.state.rev.desk_host + 1);
        shell.state.list.rows[0].name = Some("beta".into());
        shell.state.rev.desk_host += 1;
        shell.project();
        assert_eq!(desktop.peek().session_tabs[0].label, "beta");
    }
    #[test]
    fn every_settings_page_renders_within_the_frame_limit_in_both_languages() {
        use crate::text::Choice;
        let now = Instant::now();
        let (mut shell, _host) = boot();
        let mut sequence = start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        shell
            .queue
            .dispatch(Action::Ui(Ui::Click(ControlId::OpenSettings)));
        shell.pump(now).unwrap();
        let ext = json!({"page":{"kind":"extension","entries":(0..16).map(|i|json!({"id":format!("ext{i}"),"form":"native","hash":null,"enabled":true,"tools":1,"builders":0,"roles":0})).collect::<Vec<_>>()},"from":0,"next":16,"more":true});
        shell.state.settings.extensions = Some(
            match serde_json::from_value::<SettingsPage>(ext).unwrap().page {
                Rows::Extension(rows) => rows,
                _ => unreachable!(),
            },
        );
        shell.state.settings.ext_more = true;
        shell.state.settings.config = Some(crate::screens::settings_catalog::summarize(
            &log10_core::config::Config::default(),
        ));
        for language in [Choice::Ja, Choice::En] {
            shell.state.prefs.language = language;
            shell.state.rev.prefs += 1;
            for (page, ..) in PAGES {
                shell.state.settings.page = *page;
                shell.state.settings.ext =
                    (*page == Page::ExtensionEntry).then(|| "ext1".to_owned());
                shell.project();
                shell.link.mark_dirty();
                let frame = shell.frame(now).unwrap().unwrap_or_default();
                assert!(
                    frame.len() < crate::compat::RPC_QUEUE_BYTES
                        && shell.bytes.len() < 64 * 1024,
                    "{page:?}: {} bytes",
                    shell.bytes.len()
                );
                if !frame.is_empty() {
                    shell
                        .display([msg(json!({"kind":"ack","sequence":sequence}))], now)
                        .unwrap();
                    sequence += 1;
                }
            }
        }
    }
    #[test]
    fn the_product_default_is_project_conversation_command_with_no_overlap_and_toasts_expire() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        start(&mut shell, now);
        let vm = select::desktop(&shell.state);
        assert_eq!(
            vm.panes
                .iter()
                .map(|p| p.view.contrib.0)
                .collect::<Vec<_>>(),
            ["gui.project", "gui.session", "gui.command"]
        );
        assert!(
            vm.panes[0].rect.x < vm.panes[1].rect.x
                && vm.panes[1].rect.x < vm.panes[2].rect.x
                && vm.panes.iter().all(|p| p.rect.h == 752.),
            "full-height tiles left to right"
        );
        for (i, a) in vm.panes.iter().enumerate() {
            for b in &vm.panes[i + 1..] {
                assert!(a.rect.x + a.rect.w <= b.rect.x + 1e-6, "tiles overlap");
            }
        }
        shell
            .host(
                Reply {
                    epoch: 0,
                    id: None,
                    kind: Kind::Notice,
                    result: Err(crate::app::action::HostError::new(
                        crate::link::error_code::ErrorCode::Io,
                        "x",
                    )),
                },
                now,
            )
            .unwrap();
        assert_eq!(shell.state().toasts.len(), 1);
    }
    #[test]
    fn browser_is_hidden_for_approvals_other_tabs_and_hidden_windows() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        let key = shell.state.active().unwrap().clone();
        shell.state.sessions.get_mut(&key).unwrap().sidebar.url =
            Some("https://example.com/".into());
        shell.state.host.facts.pending_approvals = 0;
        assert_eq!(shell.browser_pages().len(), 1);
        shell.state.host.facts.pending_approvals = 1;
        assert!(shell.browser_pages().is_empty());
        shell.state.host.facts.pending_approvals = 0;
        shell.state.sessions.get_mut(&key).unwrap().sidebar.tab = 1;
        assert!(shell.browser_pages().is_empty());
        shell.state.sessions.get_mut(&key).unwrap().sidebar.tab = 0;
        shell.state.visible = false;
        assert!(shell.browser_pages().is_empty());
    }
    #[test]
    fn browser_url_is_resent_when_its_input_is_mounted_again() {
        let now = Instant::now();
        let (mut shell, _host) = boot();
        start(&mut shell, now);
        push(&mut shell, now, Kind::Facts, facts("3f1a", 5, false));
        let key = shell.state.active().unwrap().clone();
        shell
            .state
            .sessions
            .get_mut(&key)
            .unwrap()
            .sidebar
            .address
            .text = Rc::new("https://example.com/".into());
        let field = FieldId::BrowserUrl(key.clone()).to_attr();
        let mut out = crate::bridge::fields::Outbox::default();
        out.sync(shell.owned_fields()).unwrap();
        assert!(
            out.take()
                .iter()
                .any(|(name, value, ..)| name == &field && value.is_some())
        );
        shell.state.sessions.get_mut(&key).unwrap().sidebar.tab = 2;
        out.sync(shell.owned_fields()).unwrap();
        assert!(
            out.take()
                .iter()
                .any(|(name, value, ..)| name == &field && value.is_none())
        );
        shell.state.sessions.get_mut(&key).unwrap().sidebar.tab = 0;
        out.sync(shell.owned_fields()).unwrap();
        assert!(out.take().iter().any(|(name, value, ..)| {
            name == &field
                && value
                    .as_deref()
                    .is_some_and(|value| value == "https://example.com/")
        }));
    }
}
