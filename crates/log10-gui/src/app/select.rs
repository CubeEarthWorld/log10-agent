//! Pure projections `AppState` -> view models, one per region (design §4, R2 M2). The shell sets a
//! region signal only when its projection changed, and re-projects the expensive regions only
//! when the revisions they depend on moved. Visible text that depends on state is resolved here.
use super::{
    control::{CommandId, ControlId, DragHandle, SessionKey},
    reduce::{self, busy, chosen_builder, live_draft, menu_commands, native_busy},
    state::*,
    vm::*,
};
use crate::contrib::{contribution, registry};
use crate::layout::{self, Side, Zone};
use crate::screens::{
    base_text as bt, project_text as pt,
    settings_catalog::{self as cat, Group, PAGES, Page},
    settings_text as st,
};
use crate::text::{Choice, Lang, Msg, t, tf};
use crate::compat::Snapshot;
use std::rc::Rc;

/// Where the pane menu opens: its width and the pane header's height in CSS px (`shell.css`).
const MENU_WIDTH: f64 = 230.;
const PANE_HEADER_PX: f64 = 36.;

/// Paths from the Host are canonical; the Windows verbatim prefix is noise for people.
pub(crate) fn shown(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}
/// Editable/display paths use Win32 spelling; retain the UNC server prefix.
pub(crate) fn display_path(path: &str) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(tail) => format!(r"\\{tail}"),
        None => shown(path).to_owned(),
    }
}

pub(crate) fn basename(path: &str) -> &str {
    let path = shown(path);
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

pub(crate) fn top_bar(state: &AppState) -> TopBarVm {
    let lang = state.lang();
    let facts = &state.host.facts;
    let status = if state.host.workspace.is_none() {
        StatusWord::NoProject
    } else if facts.running {
        StatusWord::Running
    } else if facts.status == "stopped" || facts.status == "cancelled" {
        StatusWord::Stopped
    } else {
        StatusWord::Ready
    };
    let status_text = t(
        lang,
        match status {
            StatusWord::NoProject => bt::STATUS_NO_PROJECT,
            StatusWord::Ready => bt::STATUS_READY,
            StatusWord::Running => bt::STATUS_RUNNING,
            StatusWord::Stopped => bt::STATUS_STOPPED,
        },
    )
    .to_owned();
    let count = |n: usize, msg: Msg| (n > 0).then(|| tf(lang, msg, &[("n", &n.to_string())]));
    TopBarVm {
        status,
        status_text,
        workspace: state.host.workspace.as_deref().map(display_path),
        approver: state.host.approver,
        input_registered: state.host.input_registered,
        pending_approvals: facts.pending_approvals,
        pending_lands: facts.pending_lands,
        approver_text: t(
            lang,
            if state.host.approver {
                bt::APPROVER_ON
            } else {
                bt::APPROVER_OFF
            },
        )
        .to_owned(),
        input_text: t(
            lang,
            if state.host.input_registered {
                bt::INPUT_HUMAN
            } else {
                bt::INPUT_OBSERVED
            },
        )
        .to_owned(),
        approvals_text: state
            .card()
            .is_none()
            .then(|| count(facts.pending_approvals, bt::PENDING_APPROVALS))
            .flatten(),
        lands_text: count(facts.pending_lands, bt::PENDING_LANDS),
    }
}

pub(crate) fn desktop(state: &AppState) -> DesktopVm {
    let lang = state.lang();
    let reg = crate::contrib::view_decls();
    let l = layout::rects(&state.layout, &reg);
    let panes = l
        .panes
        .iter()
        .map(|geom| {
            let view = geom.tabs[geom.active].clone();
            let decl = reg.iter().find(|d| d.id == view.contrib);
            PaneVm {
                id: geom.id,
                rect: geom.rect,
                title: contribution(view.contrib)
                    .map(|c| t(lang, c.title).to_owned())
                    .unwrap_or_default(),
                variant: decl.map_or(crate::ui::Variant::Quiet, |d| d.variant),
                tabs: geom
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, v)| TabVm {
                        title: contribution(v.contrib)
                            .map(|c| t(lang, c.title).to_owned())
                            .unwrap_or_default(),
                        active: i == geom.active,
                    })
                    .collect(),
                fixed: reduce::is_fixed(state, geom.id),
                menu: !menu_commands(state, geom.id).is_empty(),
                view,
                drag_label: t(lang, bt::DRAG_TO_MOVE).to_owned(),
                menu_label: t(lang, bt::PANE_MENU).to_owned(),
            }
        })
        .collect();
    let menu = state
        .pane_menu
        .and_then(|pane| l.panes.iter().find(|geom| geom.id == pane))
        .map(|geom| {
            let items = menu_commands(state, geom.id)
                .into_iter()
                .map(|command| MenuItemVm {
                    control: ControlId::PaneMenuItem {
                        pane: geom.id,
                        command,
                    },
                    label: match command {
                        CommandId::MovePane { to: Side::Left, .. } => {
                            t(lang, bt::MOVE_TO_LEFT).to_owned()
                        }
                        CommandId::MovePane {
                            to: Side::Right, ..
                        } => t(lang, bt::MOVE_TO_RIGHT).to_owned(),
                        CommandId::MovePane { to: Side::Top, .. } => {
                            t(lang, bt::MOVE_TO_TOP).to_owned()
                        }
                        CommandId::MovePane {
                            to: Side::Bottom, ..
                        } => t(lang, bt::MOVE_TO_BOTTOM).to_owned(),
                        _ => t(lang, bt::CLOSE).to_owned(),
                    },
                })
                .collect();
            MenuVm {
                x: (geom.rect.x + geom.rect.w - MENU_WIDTH).max(geom.rect.x),
                y: geom.rect.y + PANE_HEADER_PX,
                label: t(lang, bt::PANE_MENU).to_owned(),
                items,
            }
        });
    let splits = l
        .splits
        .iter()
        .map(|s| SplitVm {
            path: s.path.clone(),
            axis: s.axis,
            rect: s.rect,
            value: s.value,
            min: s.min,
            max: s.max,
            label: t(lang, bt::DRAG_TO_RESIZE).to_owned(),
        })
        .collect();
    let preview = state
        .drag
        .as_ref()
        .filter(|d| d.active)
        .and_then(|d| Some((d.handle.clone(), d.over?)))
        .and_then(|(handle, (pane, zone))| {
            // The drop's real place (D-GDRAG31: an edge may land beside the fixed project; D-GSNAP31:
            // a new splitter may align to a sibling line), not an indicative rectangle.
            let landed = match (handle, zone) {
                (DragHandle::Pane(from), _) => {
                    let view = reduce::pane_view(state, from)?;
                    let next = reduce::docked(state, from, pane, zone)?;
                    layout::rects(&next, &reg)
                        .panes
                        .into_iter()
                        .find(|p| p.tabs.contains(&view))
                        .map(|p| p.rect)
                }
                _ => None,
            };
            landed
                .or_else(|| layout::preview(&state.layout, &reg, pane, zone))
                .map(|rect| PreviewVm {
                    rect,
                    label: t(
                        lang,
                        match zone {
                            Zone::Left | Zone::Edge(Side::Left) => bt::DOCK_LEFT,
                            Zone::Right | Zone::Edge(Side::Right) => bt::DOCK_RIGHT,
                            Zone::Top | Zone::Edge(Side::Top) => bt::DOCK_ABOVE,
                            Zone::Bottom | Zone::Edge(Side::Bottom) => bt::DOCK_BELOW,
                            Zone::Center => bt::DOCK_AS_TAB,
                        },
                    )
                    .to_owned(),
                })
        });
    // The current tab is named by the list's current row (its head moves while it runs).
    let session_tabs = state
        .tabs
        .list
        .iter()
        .enumerate()
        .map(|(index, tab)| {
            // The tab stays selected while a switch is in flight (R10: no frame without one).
            // While the rows of the conversation just left are still drawn, its tab stays selected.
            let drawn = state
                .prior
                .as_ref()
                .and(state.prior_key.as_ref())
                .or(state.shown());
            let active = tab.key.is_some() && tab.key.as_ref() == drawn;
            // By head first: the list's `current` flag lags behind a switch until the list is read
            // again, and would put the previous conversation's name on this tab.
            let row = tab
                .head
                .and_then(|head| state.list.rows.iter().find(|row| row.head == head))
                .or_else(|| {
                    (active && !state.list.stale)
                        .then(|| state.list.rows.iter().find(|row| row.current))
                        .flatten()
                });
            SessionTabVm {
                id: tab
                    .head
                    .map_or_else(|| format!("new-{index}"), |head| head.to_string()),
                index,
                active,
                label: row
                    .and_then(|row| row.name.clone())
                    .unwrap_or_else(|| t(lang, bt::TAB_NEW).to_owned()),
            }
        })
        .collect();
    DesktopVm {
        session_tabs,
        tabs_label: t(lang, bt::TABS).to_owned(),
        tabs_hint: t(lang, bt::TAB_HINT).to_owned(),
        sidebar: layout::project_side(&state.layout.root).unwrap_or(Side::Left),
        panes,
        splits,
        preview,
        menu,
        dragged: state
            .drag
            .as_ref()
            .filter(|d| d.active)
            .and_then(|d| match d.handle {
                DragHandle::Pane(p) => Some(p),
                _ => None,
            }),
        dragging: state
            .drag
            .as_ref()
            .is_some_and(|d| d.active && !matches!(d.handle, DragHandle::Bubble(_))),
        inert: state
            .overlays
            .iter()
            .any(|o| !matches!(o.kind, OverlayKind::ModelPicker)),
    }
}

pub(crate) fn project(state: &AppState) -> ProjectVm {
    let lang = state.lang();
    let list = &state.list;
    let facts = &state.host.facts;
    let switching = busy(state, |tag| {
        matches!(tag, RequestTag::NewSession | RequestTag::Resume(_))
    });
    let held = live_draft(state);
    let can_change = state.host.ready
        && !facts.running
        && facts.queue == 0
        && !held
        && !busy(state, |tag| {
            matches!(
                tag,
                RequestTag::ListOp | RequestTag::NewSession | RequestTag::Resume(_)
            )
        });
    let titles: Vec<_> = list
        .rows
        .iter()
        .map(|row| {
            row.name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| t(lang, pt::PROJECT_NEW_SESSION).into())
        })
        .collect();
    let labels = crate::text::distinct_titles(&titles, 36);
    let sessions = list
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| ProjectSessionVm {
            meta: if row.current && facts.pending_approvals > 0 {
                String::new()
            } else if row.current && facts.running {
                t(lang, crate::text::RUNNING).into()
            } else {
                String::new()
            },
            head: row.head,
            title: titles[index].clone(),
            label: labels[index].clone(),
            selected: row.current,
            running: row.current && facts.running,
            waiting: row.current && facts.pending_approvals > 0,
            busy: row.current || facts.running || facts.queue > 0 || switching || held,
            can_change,
            can_delete: !row.current && !facts.running && !native_busy(state),
            renaming: list
                .renaming
                .as_ref()
                .is_some_and(|renaming| renaming.head == row.head),
        })
        .collect();
    ProjectVm {
        lang,
        workspace: state.host.workspace.as_deref().map(display_path),
        name: state
            .host
            .workspace
            .as_deref()
            .map(|p| basename(p).to_owned()),
        sessions,
        can_new: state.host.workspace.is_some() && !facts.running && !switching && !held,
        can_open: !busy(state, |tag| matches!(tag, RequestTag::OpenWorkspace)),
        archived: list.archived,
        more: list.more,
        name_len: list
            .renaming
            .as_ref()
            .map_or(0, |renaming| renaming.draft.text.len()),
        windows: registry()
            .iter()
            .flat_map(|c| {
                c.views
                    .iter()
                    .filter(|v| v.closable)
                    .map(move |_| WindowSwitchVm {
                        contrib: c.id,
                        title: c.title,
                        open: state.layout.views().iter().any(|view| view.contrib == c.id),
                    })
            })
            .collect(),
        paged: list.before.is_some(),
    }
}

/// Who spoke, in one word: entry numbers are internal and stay out of the conversation.
fn row_label(lang: Lang, row: &Row) -> String {
    match (row.kind, &row.peer) {
        (RowKind::Attachment, Some(path)) => path.to_string(),
        (RowKind::User, _) => t(lang, bt::ROW_USER).to_owned(),
        (RowKind::Assistant | RowKind::Other, _) => t(lang, bt::ROW_ASSISTANT).to_owned(),
        (_, Some(from)) => tf(lang, bt::ROW_PEER, &[("from", from)]),
        _ => t(lang, bt::ROW_TOOL).to_owned(),
    }
}
pub(crate) fn history(state: &AppState) -> HistoryVm {
    let lang = state.lang();
    // R10: the shown conversation, so a switch in flight keeps the history on screen.
    let key = state.shown_owner();
    let slice = key.as_ref().and_then(|key| state.sessions.get(key));
    // The finished run's streamed reply stays on screen until its final row has text (no placeholder).
    let handoff = state
        .host
        .last_partial
        .as_ref()
        .filter(|p| Some(&p.key) == key.as_ref() && !state.host.facts.running);
    // Until the new conversation's rows are all readable (no 読取中… placeholder), the one just left
    // stays on screen.
    let source: &[Row] = match (slice, &state.prior) {
        (Some(s), prior)
            if !s.history.rows.is_empty() && (prior.is_none() || s.history.settled()) =>
        {
            &s.history.rows
        }
        (_, Some(prior)) => prior,
        (Some(s), None) => &s.history.rows,
        (None, None) => &[],
    };
    let rows: Vec<RowVm> = Some(source)
        .map(|rows| {
            rows.iter()
                .filter(|row| {
                    !handoff.is_some_and(|p| {
                        row.kind == RowKind::Assistant
                            && row.body
                            && row.text.is_none()
                            && p.head.is_none_or(|head| row.id > head)
                    })
                })
                .map(|row| RowVm {
                    id: row.id,
                    kind: row.kind,
                    tool: row.tool.clone(),
                    label: row_label(lang, row),
                    body: row.text.clone(),
                    has_body: row.body,
                    offset: row.offset,
                    next: row.next,
                    eof: row.eof,
                })
                .collect()
        })
        .unwrap_or_default();
    // With an overlay open, or no conversation window to hold it, the card is drawn above everything (`overlays`), never twice.
    let card = (state.overlays.is_empty() && conversation_shown(state))
        .then(|| super::card::card(state))
        .flatten();
    let approval = (card.is_some()
        || (state.card().is_none() && state.host.facts.pending_approvals > 0))
        .then(|| ApprovalVm {
            reviews: state.host.facts.approval_reviews.clone(),
            after: approval_anchor(&rows),
            count: state.host.facts.pending_approvals.to_string(),
            card,
        });
    // Paging back leaves the newest page; only then is there a way back to offer.
    let latest = slice.is_some_and(|s| {
        s.history
            .head
            .is_some_and(|head| s.history.rows.last().is_some_and(|row| row.id != head))
    });
    let sidebar_state = slice.map(|s| &s.sidebar);
    let current = state.command.snapshot.as_ref().and_then(|snapshot| {
        snapshot.sessions.iter().find(|s| {
            Some(s.id.as_str())
                == state
                    .host
                    .facts
                    .runtime_session
                    .as_ref()
                    .map(SessionKey::as_str)
        })
    });
    let agents = current
        .filter(|_| key == state.active().cloned())
        .map(|s| {
            s.children
                .iter()
                .map(|c| {
                    (
                        t(lang, crate::text::CHILD).to_owned(),
                        crate::text::name(lang, &c.state),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let tasks = state
        .work
        .todo
        .data
        .as_ref()
        .map(|page| {
            page.lists
                .iter()
                .flat_map(|list| {
                    list.items.iter().map(|item| {
                        (
                            item.text.clone(),
                            crate::text::name(lang, item.state.name()),
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let sidebar = SidebarVm {
        closed: sidebar_state.is_some_and(|s| s.closed),
        tab: sidebar_state.map_or(0, |s| s.tab),
        url: sidebar_state.and_then(|s| s.url.clone()),
        revision: sidebar_state.map_or(0, |s| s.revision),
        agents,
        tasks,
    };
    let viewer = slice
        .and_then(|s| s.history.viewer.as_ref())
        .map(|v| ViewerVm {
            entry: v.entry,
            failed: rows
                .iter()
                .find(|r| r.id == v.entry)
                .and_then(|r| r.tool.as_ref())
                .is_some_and(|t| t.failed),
            title: rows
                .iter()
                .find(|r| r.id == v.entry)
                .and_then(|r| r.tool.as_ref())
                .map(|tool| {
                    let source = rows.iter().rev().find(|r| {
                        r.kind == RowKind::ToolUse
                            && r.tool.as_ref().is_some_and(|t| t.call == tool.call)
                    });
                    let (verb, target, _) = crate::compat::transcript::line(
                        source
                            .and_then(|r| r.tool.as_ref())
                            .map_or(tool.name.as_str(), |t| t.name.as_str()),
                        source
                            .and_then(|r| r.body.as_deref())
                            .map_or("", String::as_str),
                        None,
                        false,
                        lang == Lang::Ja,
                    );
                    if target.is_empty() {
                        verb
                    } else {
                        format!("{verb} · {target}")
                    }
                })
                .unwrap_or_else(|| t(lang, crate::screens::session_text::RESULT_VIEW).into()),
            pages: v.pages.clone(),
            more: !v.eof,
        });
    HistoryVm {
        viewer,
        lang,
        project: state.host.workspace.is_some(),
        key: key.clone(),
        rows: rows.into(),
        older: slice.is_some_and(|s| s.history.older.is_some()),
        latest,
        hidden: slice.is_some_and(|s| s.history.hidden()),
        // Only the conversation the Host is running, and only at the live end of its history.
        streaming: state
            .host
            .facts
            .partial
            .clone()
            .filter(|_| {
                !latest
                    && state.host.facts.running
                    && state.host.facts.session.as_ref() == state.active()
            })
            .or_else(|| handoff.filter(|_| !latest).map(|p| p.text.clone())),
        approval,
        sidebar,
        pending_user: state
            .sending
            .as_ref()
            .filter(|s| Some(&s.key) == key.as_ref())
            .filter(|s| {
                !slice.is_some_and(|slice| {
                    slice
                        .history
                        .rows
                        .iter()
                        .any(|r| r.kind == RowKind::User && s.head.is_none_or(|head| r.id > head))
                })
            })
            .map(|s| s.text.clone()),
    }
}
/// The request position of a pending approval: the last row of the trailing run of tool calls
/// that have no result yet (rows are oldest first). `None` when the newest row is not a tool call
/// (an administrative or child request).
pub(crate) fn approval_anchor(rows: &[RowVm]) -> Option<u64> {
    rows.last()
        .filter(|row| row.kind == RowKind::ToolUse)
        .map(|row| row.id)
}
/// A group counts calls, not their result rows. The approval's own call stays outside the fold.
pub(crate) fn history_runs(vm: &HistoryVm) -> Vec<HistoryRunVm<'_>> {
    use crate::compat::transcript::{self, Record};
    let after = vm.approval.as_ref().and_then(|a| a.after);
    transcript::turns(&vm.rows, |row| {
        if Some(row.id) == after {
            return Record::AnchorCall(row.tool.as_ref().map_or("", |t| t.call.as_str()));
        }
        match row.kind {
            RowKind::ToolUse => Record::Call(row.tool.as_ref().map_or("", |t| t.call.as_str())),
            RowKind::ToolResult => {
                Record::Result(row.tool.as_ref().map_or("", |t| t.call.as_str()))
            }
            RowKind::Assistant => Record::Text,
            _ => Record::Barrier,
        }
    })
    .into_iter()
    .map(|turn| HistoryRunVm {
        rows: &vm.rows,
        turn,
    })
    .collect()
}
/// What the run is doing now, with the seconds since it began (R10, Claude-Code-like status line).
fn status(state: &AppState) -> Option<StatusVm> {
    let facts = &state.host.facts;
    let started = state.host.run_started;
    if (!facts.running && started.is_none()) || state.active().is_none() {
        return None;
    }
    let secs = started
        .zip(state.now)
        .map(|(started, now)| now.saturating_duration_since(started).as_secs());
    // The latest tool call that has no result yet (rows are oldest first).
    let open = state
        .active()
        .and_then(|key| state.sessions.get(key))
        .and_then(|slice| {
            let rows = &slice.history.rows;
            rows.iter().rev().find_map(|row| {
                let tool = row.tool.as_ref().filter(|_| row.kind == RowKind::ToolUse)?;
                let answered = rows.iter().any(|r| {
                    r.kind == RowKind::ToolResult
                        && r.tool.as_ref().is_some_and(|t| t.call == tool.call)
                });
                (!answered).then(|| tool.name.clone())
            })
        })
        .filter(|_| facts.running);
    let (phase, tool) = if busy(state, |tag| matches!(tag, RequestTag::Send { .. })) {
        (Phase::Sending, None)
    } else if facts.pending_approvals > 0 {
        (Phase::Waiting, None)
    } else if facts.partial.is_some() {
        (Phase::Writing, None)
    } else if let Some(name) = open {
        (Phase::of_tool(&name), Some(name))
    } else {
        (Phase::Thinking, None)
    };
    Some(StatusVm { phase, secs, tool })
}
pub(crate) fn composer(state: &AppState) -> ComposerVm {
    let key = state.shown_owner();
    let draft = key.as_ref().and_then(|key| state.composers.get(key));
    let len = draft.map_or(0, |d| d.text.len());
    let empty = draft.is_none_or(|d| d.text.trim().is_empty());
    let running = state.host.facts.running;
    ComposerVm {
        lang: state.lang(),
        len,
        empty,
        model: Some(state.host.facts.model.clone()).filter(|m| !m.is_empty()),
        running,
        button: if running && empty {
            SendButton::Stop
        } else {
            SendButton::Send
        },
        queued: state.host.facts.queued_inputs,
        restored: draft.is_some_and(|d| d.restored.is_some()),
        busy_send: busy(state, |tag| matches!(tag, RequestTag::Send { .. })),
        disabled: !state.host.ready,
        key,
        mode: mode_index(&state.host.facts.mode),
        folder: state.host.workspace.as_deref().map(|path| {
            let path = shown(path);
            path.trim_end_matches(['\\', '/'])
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(path)
                .to_owned()
        }),
        folder_locked: folder_locked(state),
        native_busy: native_busy(state),
        status: status(state),
        switching: state.active().is_none() && state.shown().is_some(),
    }
}
/// The Host's effective mode as an index of the Settings choices (read-only, auto, full access).
pub(crate) fn mode_index(mode: &str) -> Option<usize> {
    let mode = mode.to_ascii_lowercase().replace(['_', '"'], "-");
    if mode.contains("read") {
        Some(0)
    } else if mode.contains("auto") {
        Some(1)
    } else if mode.contains("full") {
        Some(2)
    } else {
        None
    }
}
/// The working folder is chosen before a conversation starts; after its first message it is fixed.
pub(crate) fn folder_locked(state: &AppState) -> bool {
    state.host.facts.head.is_some() || state.host.facts.running
}

// ---------------------------------------------------------------- settings

fn key_rows(state: &AppState, page: Page) -> Vec<KeyRowVm> {
    page.entries()
        .map(|entry| {
            let value = state
                .settings
                .config
                .iter()
                .flatten()
                .find(|row| row.key == entry.key.name())
                .map(|row| &row.state);
            KeyRowVm {
                key: entry.key,
                title: entry.title,
                note: entry.note,
                in_development: entry.key == crate::compat::KeyId::SandboxMode,
                chosen: value.and_then(|v| cat::current(entry, v)),
                labels: entry.choices.iter().map(|c| c.label).collect(),
                enabled: value.is_some(),
            }
        })
        .collect()
}
fn extension_row(lang: Lang, row: &RegisteredExtension) -> ExtensionRowVm {
    let trust = row
        .hash
        .clone()
        .unwrap_or_else(|| t(lang, st::SETTINGS_BUILTIN).to_owned());
    ExtensionRowVm {
        id: row.id.clone(),
        trust,
        enabled: row.enabled,
        tools: row.tools,
        builders: row.builders,
        roles: row.roles,
        form: crate::text::name(lang, &row.form),
    }
}
fn plugin_row(lang: Lang, row: &RegisteredPlugin, removing: bool) -> PluginRowVm {
    let mut parts = Vec::new();
    match &row.version {
        serde_json::Value::Null => {}
        serde_json::Value::String(v) => parts.push(v.clone()),
        v => parts.push(v.to_string()),
    }
    let count = |n: usize| n.to_string();
    if !row.skills.is_empty() {
        parts.push(tf(
            lang,
            st::PLUGIN_SKILLS,
            &[("count", &count(row.skills.len()))],
        ));
    }
    if !row.mcp.is_empty() {
        parts.push(tf(
            lang,
            st::PLUGIN_MCP,
            &[("count", &count(row.mcp.len()))],
        ));
    }
    let unavailable = row.mcp.iter().filter_map(|m| {
        m.unavailable
            .as_ref()
            .map(|why| format!("MCP {}: {why}", m.name))
    });
    PluginRowVm {
        name: row.name.clone(),
        summary: parts.join(" · "),
        notes: row.unsupported.iter().cloned().chain(unavailable).collect(),
        enabled: row.enabled,
        removing,
    }
}
fn choices<T: Copy + PartialEq>(lang: Lang, current: T, items: &[(T, Msg)]) -> Vec<ChoiceVm<T>> {
    items
        .iter()
        .map(|(value, msg)| ChoiceVm {
            value: *value,
            label: t(lang, *msg).to_owned(),
            selected: *value == current,
        })
        .collect()
}
fn pager(page: &SettingsPage) -> Option<Pager> {
    (page.from > 0 || page.more).then_some(Pager {
        from: page.from,
        more: page.more,
    })
}
/// Tokens as a short size: 128000 -> 128K, 1000000 -> 1M.
fn tokens(n: u32) -> String {
    if n >= 1_000_000 {
        if n.is_multiple_of(1_000_000) {
            format!("{}M", n / 1_000_000)
        } else {
            format!("{:.1}M", n as f64 / 1e6)
        }
    } else if n >= 1000 {
        format!("{}K", n / 1000)
    } else {
        n.to_string()
    }
}
/// Context, then thinking, tools and images, as small secondary text.
fn model_hint(lang: Lang, row: &CatalogModel) -> String {
    let mut parts = vec![tf(
        lang,
        if row.estimated {
            st::MODEL_CONTEXT_ESTIMATED
        } else {
            st::MODEL_CONTEXT
        },
        &[("n", &tokens(row.context))],
    )];
    for (on, msg) in [
        (row.reasoning, st::MODEL_THINKING),
        (row.tools, st::MODEL_TOOLS),
        (row.image, st::MODEL_IMAGES),
    ] {
        if on {
            parts.push(t(lang, msg).to_owned());
        }
    }
    parts.join(" · ")
}
fn add_panel(state: &AppState, add: &Add) -> AddVm {
    let lang = state.lang();
    let s = &state.settings;
    let all = reduce::catalog_matches(s);
    let rows: Vec<CatalogRowVm> = all
        .iter()
        .skip(add.from)
        .take(16)
        .map(|row| {
            let (hint, title, available) = match &row.kind {
                CatalogKind::Hosted(host) => (host.clone(), String::new(), true),
                CatalogKind::Local => (t(lang, st::CATALOG_LOCAL).to_owned(), String::new(), true),
                CatalogKind::Custom => {
                    (t(lang, st::CATALOG_CUSTOM).to_owned(), String::new(), true)
                }
                CatalogKind::Unavailable(reason) => (
                    t(lang, st::CATALOG_UNAVAILABLE).to_owned(),
                    reason.clone(),
                    false,
                ),
            };
            CatalogRowVm {
                id: row.id.clone(),
                name: row.name.clone(),
                hint,
                title,
                available,
            }
        })
        .collect();
    let chosen = add
        .chosen
        .as_ref()
        .and_then(|id| s.catalog.iter().flatten().find(|row| &row.id == id))
        .map(|row| {
            let custom = matches!(row.kind, CatalogKind::Custom);
            ChosenVm {
                name: row.name.clone(),
                custom,
                needs_key: !matches!(row.kind, CatalogKind::Local) && !(custom && add.keyless),
                keyless: add.keyless,
                can_confirm: !native_busy(state) && !(custom && add.url.text.trim().is_empty()),
                key: s
                    .key
                    .as_ref()
                    .filter(|key| {
                        key.target == KeyTarget::Add
                            && !matches!(row.kind, CatalogKind::Local)
                            && !(custom && add.keyless)
                    })
                    .map(|key| KeyVm {
                        form: key.form,
                        saving: key.saving,
                    }),
            }
        });
    AddVm {
        pager: (add.from > 0 || add.from + 16 < all.len()).then_some(Pager {
            from: add.from,
            more: add.from + 16 < all.len(),
        }),
        rows,
        chosen,
        loading: s.catalog.is_none(),
    }
}
/// The Models page: the added providers, then the shown provider's models, or the Add panel instead.
fn models(state: &AppState) -> SettingsBody {
    let lang = state.lang();
    let s = &state.settings;
    let (Some(providers), Some(provider_page)) = (
        s.provider.as_ref().and_then(|page| match &page.page {
            Rows::Provider(rows) => Some(rows),
            _ => None,
        }),
        s.provider.as_ref(),
    ) else {
        return SettingsBody::Loading;
    };
    let pick_id = reduce::picked(s).map(|row| row.id.clone());
    let page = reduce::shown(s);
    let rows: Vec<ModelRowVm> = page
        .map(|page| {
            page.rows
                .iter()
                .map(|row| ModelRowVm {
                    id: row.id.clone(),
                    enabled: row.enabled,
                    in_use: row.selected,
                    hint: if row.no_longer_listed {
                        format!(
                            "{} · {}",
                            model_hint(lang, row),
                            t(lang, st::MODEL_UNLISTED)
                        )
                    } else {
                        model_hint(lang, row)
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    let note = page.and_then(
        |page| match (&page.fallback, page.stale, page.source.as_str()) {
            (Some(code), _, "cached") => Some((st::MODELS_NOTE_CACHED_FAILED, code.clone())),
            (Some(code), _, _) => Some((st::MODELS_NOTE_FAILED, code.clone())),
            (None, true, _) => Some((st::MODELS_NOTE_STALE, String::new())),
            (None, false, "representative") => Some((st::MODELS_NOTE_BUILTIN, String::new())),
            (None, false, "fetched" | "cached") => Some((st::MODELS_NOTE_EXTERNAL, String::new())),
            _ => None,
        },
    );
    SettingsBody::Models(Box::new(ModelsVm {
        providers: providers
            .iter()
            .map(|r| ProviderRowVm {
                id: r.id.clone(),
                origin: format!(
                    "{}{}",
                    shown(&r.origin),
                    r.api_prefix.as_deref().unwrap_or("")
                ),
                authed: r.authenticated,
                local: r.local,
                selected: pick_id.as_deref() == Some(r.id.as_str()),
            })
            .collect(),
        provider_pager: pager(provider_page),
        loading: pick_id.is_some() && page.is_none() && s.models_failed.is_none(),
        fetching: busy(state, |tag| {
            matches!(tag, RequestTag::Models { refresh: true, .. })
        }),
        note,
        failed: s.models_failed.clone(),
        needs_extension: s
            .models_failed
            .as_deref()
            .is_some_and(|detail| detail.starts_with("provider_catalog_disabled")),
        custom: pick_id.as_deref() == Some("custom"),
        can_add_model: crate::compat::identifier(s.custom_model.text.trim())
            && !state
                .invalid_fields
                .contains(&super::control::FieldId::CustomModel),
        show_probe: state.host.workspace.is_some(),
        probe: state
            .requests
            .values()
            .find_map(|pending| match &pending.tag {
                RequestTag::Probe(Some((provider, model)))
                    if pick_id.as_ref() == Some(provider) =>
                {
                    Some((model.clone(), None))
                }
                _ => None,
            })
            .or_else(|| {
                s.probe
                    .as_ref()
                    .filter(|(p, _, _)| pick_id.as_ref() == Some(p))
                    .map(|(_, m, r)| (m.clone(), Some(*r)))
            }),
        models_all: s.models_all,
        filter: page.is_some_and(|page| page.more || page.from > 0) || !s.filter.text.is_empty(),
        can_remove: page.is_some()
            && s.filter.text.is_empty()
            && rows.iter().all(|row| !row.enabled),
        removing: pick_id.is_some() && s.removing == pick_id,
        start: rows.iter().any(|row| row.enabled),
        key: s.key.as_ref().and_then(|key| match &key.target {
            KeyTarget::Provider(id) => Some((
                id.clone(),
                KeyVm {
                    form: key.form,
                    saving: key.saving,
                },
            )),
            KeyTarget::Add => None,
        }),
        model_pager: page.and_then(|page| {
            (page.from > 0 || page.more).then_some(Pager {
                from: page.from,
                more: page.more,
            })
        }),
        models: rows,
        picked: pick_id,
        add: s.add.as_ref().map(|add| add_panel(state, add)),
    }))
}
/// The session picker: only what the Host lists as enabled, provider before model.
pub(crate) fn picker(state: &AppState) -> PickerVm {
    let p = &state.picker;
    let mut groups: Vec<PickerGroupVm> = Vec::new();
    for row in p.page.iter().flat_map(|page| page.rows.iter()) {
        let item = PickerRowVm {
            id: row.id.clone(),
            model: row.model.clone(),
            selected: row.selected,
        };
        match groups
            .last_mut()
            .filter(|group| group.provider == row.provider)
        {
            Some(group) => group.rows.push(item),
            None => groups.push(PickerGroupVm {
                provider: row.provider.clone(),
                rows: vec![item],
            }),
        }
    }
    PickerVm {
        open: state
            .overlays
            .last()
            .is_some_and(|o| o.kind == OverlayKind::ModelPicker),
        lang: state.lang(),
        groups,
        pager: p.page.as_ref().and_then(|page| {
            (page.from > 0 || page.more).then_some(Pager {
                from: page.from,
                more: page.more,
            })
        }),
        loading: p.page.is_none(),
        busy: native_busy(state),
        running: state.host.facts.running,
    }
}
fn permissions(state: &AppState) -> SettingsBody {
    let s = &state.settings;
    let Some(page) = &s.permissions else {
        return SettingsBody::Loading;
    };
    SettingsBody::Permissions(Box::new(PermissionsVm {
        rows: page
            .entries
            .iter()
            .map(|entry| PermissionRowVm {
                pattern: entry.pattern.clone(),
                project: entry.project.as_deref().map(display_path),
            })
            .collect(),
        pager: (page.from > 0 || page.more).then_some(Pager {
            from: page.from,
            more: page.more,
        }),
        auto_approve: page.auto_approve_safe,
        blocked: s.safe_blocked,
        user_default: state.host.workspace.is_none(),
    }))
}
fn body(state: &AppState) -> SettingsBody {
    let lang = state.lang();
    let s = &state.settings;
    match s.page {
        Page::Models => models(state),
        Page::Permissions => permissions(state),
        Page::Licenses => SettingsBody::Licenses(s.license),
        Page::Appearance => SettingsBody::Appearance {
            sidebar: layout::project_side(&state.layout.root).unwrap_or(Side::Left),
            theme: choices(
                lang,
                state.prefs.theme,
                &[
                    (ThemePref::System, st::SETTINGS_LANGUAGE_SYSTEM),
                    (ThemePref::Light, st::SETTINGS_THEME_LIGHT),
                    (ThemePref::Dark, st::SETTINGS_THEME_DARK),
                ],
            ),
            language: choices(
                lang,
                state.prefs.language,
                &[
                    (Choice::System, st::SETTINGS_LANGUAGE_SYSTEM),
                    (
                        Choice::Ja,
                        Msg {
                            ja: "日本語",
                            en: "日本語",
                            args: &[],
                        },
                    ),
                    (
                        Choice::En,
                        Msg {
                            ja: "英語",
                            en: "English",
                            args: &[],
                        },
                    ),
                ],
            ),
            motion: choices(
                lang,
                state.prefs.motion,
                &[
                    (MotionPref::System, bt::MOTION_SYSTEM),
                    (MotionPref::Reduce, bt::MOTION_REDUCE),
                ],
            ),
            layout_registered: state.layout.initial.is_some(),
        },
        Page::Extensions => match &s.extensions {
            None => SettingsBody::Loading,
            Some(rows) => SettingsBody::Extensions {
                rows: rows.iter().map(|r| extension_row(lang, r)).collect(),
                more: s.ext_more,
            },
        },
        Page::Plugins => match &s.plugins {
            Some(
                page @ SettingsPage {
                    page: Rows::Plugin(rows),
                    ..
                },
            ) => SettingsBody::Plugins(Box::new(PluginsVm {
                rows: rows
                    .iter()
                    .map(|r| plugin_row(lang, r, s.plugin_removing.as_deref() == Some(&r.name)))
                    .collect(),
                pager: pager(page),
                error: s.plugin_error.clone(),
                can_install: !s.plugin_source.text.trim().is_empty(),
            })),
            _ => SettingsBody::Loading,
        },
        Page::ExtensionEntry => SettingsBody::ExtensionEntry {
            row: s
                .ext
                .as_deref()
                .and_then(|name| s.extensions.iter().flatten().find(|r| r.id == name))
                .map(|r| extension_row(lang, r)),
        },
        page => SettingsBody::Keys {
            rows: key_rows(state, page),
        },
    }
}
fn nav(state: &AppState, groups: &[Group]) -> Vec<NavGroupVm> {
    let lang = state.lang();
    let s = &state.settings;
    groups
        .iter()
        .map(|&group| {
            let items: Vec<NavItemVm> = if group == Group::Extensions {
                s.extensions
                    .iter()
                    .flatten()
                    .filter(|r| r.enabled && r.id != "provider_catalog")
                    .map(|r| NavItemVm {
                        label: crate::text::name(lang, &r.id),
                        page: Page::ExtensionEntry,
                        ext: Some(r.id.clone()),
                        current: s.page == Page::ExtensionEntry
                            && s.ext.as_deref() == Some(r.id.as_str()),
                    })
                    .collect()
            } else {
                PAGES
                    .iter()
                    .filter(|row| row.1 == group)
                    .map(|(page, _, _, title)| NavItemVm {
                        label: t(lang, *title).to_owned(),
                        page: *page,
                        ext: None,
                        current: s.page == *page,
                    })
                    .collect()
            };
            let note = (group == Group::Extensions && items.is_empty() && s.extensions.is_some())
                .then_some(st::SETTINGS_NONE_ENABLED);
            NavGroupVm { group, items, note }
        })
        .collect()
}
pub(crate) fn settings(state: &AppState) -> SettingsVm {
    let lang = state.lang();
    let s = &state.settings;
    let title = match (s.page, &s.ext) {
        (Page::ExtensionEntry, Some(name)) => crate::text::name(lang, name),
        _ => t(lang, s.page.title()).to_owned(),
    };
    let body = body(state);
    let body = if matches!(body, SettingsBody::Loading) && !busy(state, reduce::dialog_read) {
        SettingsBody::Unavailable
    } else {
        body
    };
    SettingsVm {
        text_size: state.prefs.text_size,
        lang,
        page: s.page,
        title,
        base: nav(state, &Group::BASE),
        groups: nav(state, &[Group::ExtGeneral, Group::Extensions]),
        ext_more: s.ext_more,
        body,
        busy_native: native_busy(state),
        busy_load: busy(state, reduce::dialog_read),
    }
}
pub(crate) fn folder(state: &AppState) -> FolderVm {
    let lang = state.lang();
    FolderVm {
        lang,
        path_len: state.folder.text.len(),
        recent: state
            .prefs
            .recent
            .iter()
            .map(|p| RecentVm {
                name: basename(p).to_owned(),
                path: display_path(p),
            })
            .collect(),
        can_open: !state.folder.text.trim().is_empty(),
        busy_browse: busy(state, |tag| matches!(tag, RequestTag::PickFolder)),
        busy_open: busy(state, |tag| matches!(tag, RequestTag::OpenWorkspace)),
        browse: state.browse,
        has_workspace: state.host.workspace.is_some(),
    }
}
pub(crate) fn new_session(state: &AppState) -> NewSessionVm {
    let busy = busy(state, |tag| {
        matches!(tag, RequestTag::NewSession | RequestTag::Resume(_))
    });
    let note = if live_draft(state) {
        Some(crate::screens::dialogs_text::SESSION_DRAFT_HELD)
    } else if state.host.facts.running {
        Some(crate::screens::dialogs_text::SESSION_RUNNING)
    } else {
        None
    };
    NewSessionVm {
        lang: state.lang(),
        busy,
        can_start: state.host.workspace.is_some() && note.is_none() && !busy,
        note,
    }
}

pub(crate) fn command(state: &AppState) -> CommandVm {
    let c = &state.command;
    let lang = state.lang();
    // The live root is named by the conversation key once known (`state::stable_ids`).
    let facts = &state.host.facts;
    let names = facts
        .session
        .as_ref()
        .or(facts.runtime_session.as_ref())
        .and_then(|id| {
            state
                .list
                .rows
                .iter()
                .find(|r| r.current)
                .and_then(|r| r.name.clone())
                .map(|name| (id.to_string(), name))
        })
        .into_iter()
        .collect();
    CommandVm {
        slots: c.slots.clone(),
        pins: c.pins.clone(),
        dragging: state
            .drag
            .as_ref()
            .is_some_and(|d| d.active && matches!(d.handle, DragHandle::Bubble(_))),
        held: state.drag.as_ref().and_then(|d| match &d.handle {
            DragHandle::Bubble(id) if d.active => Some(id.clone()),
            _ => None,
        }),
        project_open: state.host.workspace.is_some(),
        lang,
        names,
        selected: c.selected.clone(),
        recent: c.recent.clone(),
        snapshot: c
            .snapshot
            .clone()
            .unwrap_or_else(|| Rc::new(Snapshot::default())),
        connected: c.snapshot.is_some(),
        builder: chosen_builder(state),
        chat_empty: c.chat.text.trim().is_empty(),
        busy_chat: busy(state, |tag| matches!(tag, RequestTag::CommandChat(_)))
            || c.snapshot.as_ref().is_some_and(|s| s.busy),
        busy_start: busy(state, |tag| matches!(tag, RequestTag::CommandStart(_))),
        busy_secs: c
            .busy_since
            .zip(state.now)
            .map(|(since, now)| now.saturating_duration_since(since).as_secs()),
    }
}
pub(crate) fn overlays(state: &AppState) -> OverlayVm {
    let approval = (!state.overlays.is_empty() || !conversation_shown(state))
        .then(|| super::card::card(state))
        .flatten();
    OverlayVm {
        lang: state.lang(),
        layers: state.overlays.last().map(|o| o.kind).into_iter().collect(),
        approval,
    }
}
fn conversation_shown(state: &AppState) -> bool {
    state
        .layout
        .views()
        .iter()
        .any(|view| view.contrib.0 == "gui.session")
}
pub(crate) fn toasts(state: &AppState) -> ToastsVm {
    let lang = state.lang();
    ToastsVm {
        lang,
        items: state
            .toasts
            .iter()
            .map(|toast| ToastVm {
                id: toast.id,
                severity: toast.severity,
                text: if toast.count > 1 {
                    format!("{} ×{}", t(lang, toast.msg), toast.count)
                } else {
                    t(lang, toast.msg).to_owned()
                },
                // Host sentences are English: in Japanese only those the catalog translates are shown, so a toast never mixes languages.
                detail: toast
                    .detail
                    .as_deref()
                    .map(|s| crate::text::error(lang, s))
                    .filter(|shown| {
                        lang == Lang::En || shown != toast.detail.as_deref().unwrap_or_default()
                    }),
            })
            .collect(),
    }
}

#[cfg(test)]
mod path_tests {
    #[test]
    fn tool_runs_count_calls_and_leave_approval_and_question_rows_visible() {
        use super::*;
        let state = AppState::new(
            crate::layout::product_default(crate::layout::Size { w: 1280., h: 752. }),
            Prefs::default(),
            true,
        );
        let mut vm = history(&state);
        vm.lang = Lang::En;
        let row = |id, kind| RowVm {
            id,
            kind,
            tool: None,
            label: "Tool".into(),
            body: Some(Rc::new(format!("read {id}\nmore"))),
            has_body: true,
            offset: 0,
            next: 0,
            eof: true,
        };
        vm.rows = vec![
            row(1, RowKind::ToolUse),
            row(2, RowKind::ToolResult),
            row(3, RowKind::ToolUse),
            row(4, RowKind::ToolResult),
            row(5, RowKind::Assistant),
            row(6, RowKind::ToolUse),
            row(7, RowKind::ToolResult),
            row(8, RowKind::ToolUse),
        ]
        .into();
        let runs = history_runs(&vm);
        assert_eq!(runs.len(), 1);
        assert_eq!(crate::compat::transcript::count(&runs[0].turn), 4);
        vm.approval = Some(ApprovalVm {
            reviews: vec![],
            after: Some(8),
            count: "1".into(),
            card: None,
        });
        let runs = history_runs(&vm);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].turn.range.end, 8);
        vm.rows = vec![row(1, RowKind::ToolUse), row(2, RowKind::ToolResult)].into();
        assert_eq!(
            crate::compat::transcript::count(&history_runs(&vm)[0].turn),
            1,
            "single calls fold too"
        );
    }
    #[test]
    fn sidebar_children_match_runtime_id_instead_of_the_saved_conversation_key() {
        let mut state = super::AppState::new(
            crate::layout::product_default(crate::layout::Size { w: 1280., h: 752. }),
            super::Prefs::default(),
            true,
        );
        state.host.facts.session = super::SessionKey::new("log:57");
        state.host.facts.runtime_session = super::SessionKey::new("19");
        state.command.snapshot=Some(std::rc::Rc::new(serde_json::from_value(serde_json::json!({"sessions":[{
            "id":"19","label":crate::compat::Label::PUBLIC,"status":"running","builder":"coding","model":"m","mode":"auto","used":0,"queue":0,"pending_approvals":0,"pending_lands":0,
            "children":[{"id":4,"state":"running","used":12}]}]})).unwrap()));
        let side = super::history(&state).sidebar;
        assert_eq!(side.agents.len(), 1);
        assert_eq!(side.agents[0].1, "実行中");
        state.host.facts.runtime_session = super::SessionKey::new("20");
        assert!(super::history(&state).sidebar.agents.is_empty());
    }
    #[test]
    fn unicode_project_paths_are_displayed_without_losing_the_real_path() {
        let path = r"\\?\C:\利用者\日本語の作業フォルダー";
        assert_eq!(super::shown(path), r"C:\利用者\日本語の作業フォルダー");
        assert_eq!(super::basename(path), "日本語の作業フォルダー");
        assert_eq!(
            super::display_path(path),
            r"C:\利用者\日本語の作業フォルダー"
        );
        assert_eq!(
            super::display_path(r"\\?\UNC\server\share\folder"),
            r"\\server\share\folder"
        );
        let mut state = super::AppState::new(
            crate::layout::product_default(crate::layout::Size { w: 1280., h: 752. }),
            super::Prefs::default(),
            true,
        );
        state.host.workspace = Some(path.into());
        state.prefs.recent.push(path.into());
        assert_eq!(
            super::top_bar(&state).workspace.as_deref(),
            Some(r"C:\利用者\日本語の作業フォルダー")
        );
        assert_eq!(
            super::project(&state).workspace.as_deref(),
            Some(r"C:\利用者\日本語の作業フォルダー")
        );
        assert_eq!(
            super::folder(&state).recent[0].path,
            r"C:\利用者\日本語の作業フォルダー"
        );
        assert_eq!(
            state.host.workspace.as_deref(),
            Some(path),
            "the Host path is untouched"
        );
    }
}
