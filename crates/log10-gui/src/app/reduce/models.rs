//! Reducer half of the Models page and the session model picker (a child of `reduce`, so it uses its
//! helpers). Provider first: the added providers, then one atomic model choice.
//! Adding a provider is a catalog search and one choice; only what the choice needs is asked (a key in
//! the native input; the custom entry also an address). A registration change goes to the Host as ids
//! only and the Core config approval decides. No key, key reference or metadata value is in this
//! state: the Host returns display rows and the page names a provider or a model by its id.
use super::*;
use crate::screens::settings_text as st;

pub(crate) const PAGE: usize = 16;

fn provider_rows(s: &SettingsState) -> &[RegisteredProvider] {
    match s.provider.as_ref().map(|page| &page.page) {
        Some(Rows::Provider(rows)) => rows,
        _ => &[],
    }
}
/// The provider whose models are shown: the person's pick if it is listed, else the first one.
pub(crate) fn picked(s: &SettingsState) -> Option<&RegisteredProvider> {
    let rows = provider_rows(s);
    s.provider_pick
        .as_deref()
        .and_then(|id| rows.iter().find(|row| row.id == id))
        .or(rows.first())
}
/// A reply's request owns its provider; selection is resolved from the current rows.
pub(super) fn for_picked(s: &SettingsState, provider: &str) -> bool {
    picked(s).is_some_and(|row| row.id == provider)
}
/// The shown provider's models. A page read for another provider is never shown.
pub(crate) fn shown(s: &SettingsState) -> Option<&ModelsPage> {
    let id = picked(s)?.id.as_str();
    s.models.as_ref().filter(|page| page.provider == id)
}
/// The catalog rows the search matches (name or id, any case), in the catalog's order.
pub(crate) fn matches(s: &SettingsState) -> Vec<&CatalogRow> {
    let needle = s
        .add
        .as_ref()
        .map(|add| add.search.text.trim().to_lowercase())
        .unwrap_or_default();
    s.catalog
        .iter()
        .flatten()
        .filter(|row| {
            needle.is_empty()
                || row.name.to_lowercase().contains(&needle)
                || row.id.to_lowercase().contains(&needle)
        })
        .collect()
}
fn entry<'a>(s: &'a SettingsState, id: &str) -> Option<&'a CatalogRow> {
    s.catalog.iter().flatten().find(|row| row.id == id)
}

/// Show another provider's models. The old rows go at once.
fn pick(state: &mut AppState, id: String) {
    retire_probe(state);
    let s = &mut state.settings;
    s.key = None;
    s.provider_pick = Some(id);
    s.models = None;
    s.models_failed = None;
    s.models_from = 0;
    s.filter = Draft::default();
    s.custom_model = Draft::default();
    s.probe = None;
    s.removing = None;
    s.need.models = true;
    state
        .invalid_fields
        .retain(|field| !matches!(field, FieldId::ModelFilter | FieldId::CustomModel));
    missing_key(&mut state.settings);
}
fn missing_key(s: &mut SettingsState) {
    if s.add.is_some() || s.key.is_some() {
        return;
    }
    if let Some(id) = picked(s)
        .filter(|row| !row.local && !row.authenticated)
        .map(|row| row.id.clone())
    {
        s.forms += 1;
        s.key = Some(KeyForm {
            target: KeyTarget::Provider(id),
            form: s.forms,
            saving: false,
        });
    }
}
pub(super) fn retire_probe(state: &mut AppState) {
    for pending in state.requests.values_mut() {
        if let RequestTag::Probe(target) = &mut pending.tag {
            *target = None;
        }
    }
    state.settings.probe = None;
    state.settings.probe_next = None;
}
/// The Models page as it stands when the dialog opens: nothing half-done from the last time.
pub(super) fn reset(s: &mut SettingsState) {
    s.add = None;
    s.key = None;
    s.removing = None;
    s.plugin_removing = None;
    s.plugin_error = None;
    s.adding = None;
    s.models = None;
    s.models_failed = None;
    s.models_from = 0;
    s.filter = Draft::default();
    s.custom_model = Draft::default();
    s.probe = None;
    s.probe_next = None;
    s.need = Need {
        provider: true,
        models: true,
        catalog: false,
        // Read when their page is first shown (`settings_select`), not on every open.
        ext: true,
        plugins: false,
        config: false,
        permissions: false,
    };
    s.permissions = None;
    s.perm_from = 0;
    s.safe_blocked = false;
}
fn focus_overlay(state: &mut AppState, fx: &mut Fx, key: ControlId) {
    if state.overlays.is_empty() {
        return;
    }
    let region = Region::Overlay(state.overlays.len() as u8 - 1);
    focus_to(state, fx, FocusTarget { region, key });
}
fn open_add(state: &mut AppState, fx: &mut Fx) {
    state.settings.add = Some(Add::default());
    state.settings.need.catalog = true;
    focus_overlay(state, fx, ControlId::AddSearchInput);
}
fn close_add(state: &mut AppState) {
    state.settings.add = None;
    state.settings.key = None;
    state
        .invalid_fields
        .retain(|field| !matches!(field, FieldId::CatalogSearch | FieldId::CustomUrl));
}

pub(super) fn click(state: &mut AppState, fx: &mut Fx, control: ControlId) {
    use ControlId as C;
    match control {
        C::ProviderPick(id) => {
            if !state.settings.key.as_ref().is_some_and(|key| key.saving)
                && picked(&state.settings).map(|row| row.id.as_str()) != Some(id.as_str())
            {
                pick(state, id);
            }
        }
        C::ProviderPage(direction) => page(state, fx, direction),
        C::ProviderSecret(id) => open_key(state, fx, KeyTarget::Provider(id)),
        C::KeyCancel => cancel_key(state, fx),
        C::CustomModelEnable => {
            if native_busy(state)
                || picked(&state.settings).is_none_or(|row| row.id != "custom")
                || state.invalid_fields.contains(&FieldId::CustomModel)
            {
                return;
            }
            let model = state.settings.custom_model.text.trim().to_owned();
            if !crate::compat::identifier(&model) {
                return;
            }
            if request(
                state,
                fx,
                RequestTag::Registry {
                    added: None,
                    focus: None,
                },
                GuiOp::SetEnabled {
                    provider: "custom".into(),
                    model: model.clone(),
                    enabled: true,
                },
            ) {
                state.settings.probe_next = Some(("custom".into(), Some(model)));
            }
        }
        C::ModelProbe(model) => {
            if state.host.workspace.is_none() {
                return;
            }
            let Some(provider) = picked(&state.settings).map(|row| row.id.clone()) else {
                return;
            };
            if !shown(&state.settings)
                .is_some_and(|page| page.rows.iter().any(|row| row.id == model && row.enabled))
                || native_busy(state)
            {
                return;
            }
            state.settings.probe = None;
            native(
                state,
                fx,
                RequestTag::Probe(Some((provider.clone(), model.clone()))),
                GuiOp::Probe { provider, model },
            );
        }
        C::ProviderRemove(id) => remove(state, fx, id),
        C::ModelSwitch { model, enabled } => {
            if native_busy(state) {
                return;
            }
            let Some(provider) = picked(&state.settings).map(|row| row.id.clone()) else {
                return;
            };
            let focus = Some(C::ModelSwitch {
                model: model.clone(),
                enabled: !enabled,
            });
            if request(
                state,
                fx,
                RequestTag::Registry { added: None, focus },
                GuiOp::SetEnabled {
                    provider: provider.clone(),
                    model: model.clone(),
                    enabled,
                },
            ) {
                state.settings.probe_next = enabled.then_some((provider, Some(model)));
            }
        }
        C::ModelsRefresh => refresh(state, fx),
        C::ModelsOlder => {
            if busy(state, |tag| matches!(tag, RequestTag::Models { .. })) {
                return;
            }
            state.settings.models_all ^= true;
            state.settings.models_from = 0;
            state.settings.models = None;
            state.settings.need.models = true;
        }
        C::ModelsPage(direction) => {
            let Some(page) = shown(&state.settings) else {
                return;
            };
            let from = match direction {
                Direction::Next => page.next,
                Direction::Prev => page.from.saturating_sub(PAGE),
            };
            state.settings.models_from = from;
            state.settings.need.models = true;
        }
        C::ProviderAdd => open_add(state, fx),
        C::CatalogPick(id) => choose(state, fx, id),
        C::CatalogPage(direction) => {
            let total = matches(&state.settings).len();
            if let Some(add) = state.settings.add.as_mut() {
                add.from = match direction {
                    Direction::Next => (add.from + PAGE).min(total.saturating_sub(1) / PAGE * PAGE),
                    Direction::Prev => add.from.saturating_sub(PAGE),
                };
            }
        }
        C::AddBack => {
            if state
                .settings
                .add
                .as_ref()
                .is_some_and(|add| add.chosen.is_some())
            {
                if let Some(add) = state.settings.add.as_mut() {
                    add.chosen = None;
                    add.keyless = false;
                }
                state.settings.key = None;
                state.invalid_fields.remove(&FieldId::CustomUrl);
                focus_overlay(state, fx, ControlId::AddSearchInput);
            } else {
                close_add(state);
                focus_overlay(state, fx, ControlId::ProviderAdd);
            }
        }
        C::AddKeyless => {
            if let Some(add) = state.settings.add.as_mut() {
                add.keyless ^= true;
            }
        }
        C::AddConfirm => {
            confirm(state, fx, None);
        }
        C::AddSearchInput
        | C::AddUrlInput
        | C::ModelFilterInput
        | C::CustomModelInput
        | C::KeyInput => {}
        C::PickerRow(id) => {
            // The model already in use needs no approval: choosing it again just closes the picker.
            if state
                .picker
                .page
                .as_ref()
                .is_some_and(|page| page.rows.iter().any(|row| row.id == id && row.selected))
            {
                pop_overlay(state, fx);
                return;
            }
            native(state, fx, RequestTag::Select, GuiOp::SelectModel { id });
        }
        C::PickerPage(direction) => {
            let Some(page) = state.picker.page.as_ref() else {
                return;
            };
            state.picker.from = match direction {
                Direction::Next => page.next,
                Direction::Prev => page.from.saturating_sub(PAGE),
            };
            state.picker.stale = true;
        }
        C::PickerClose => pop_overlay(state, fx),
        C::PickerManage => {
            pop_overlay(state, fx);
            push_overlay(state, fx, OverlayKind::Settings);
        }
        C::PickerAdd => {
            pop_overlay(state, fx);
            push_overlay(state, fx, OverlayKind::Settings);
            open_add(state, fx);
        }
        _ => {}
    }
}

/// The person picked a catalog entry: show what it needs. An entry that cannot be added yet stays a row.
fn choose(state: &mut AppState, fx: &mut Fx, id: String) {
    let Some(kind) = entry(&state.settings, &id).map(|row| row.kind.clone()) else {
        return;
    };
    if matches!(kind, CatalogKind::Unavailable(_)) {
        return;
    }
    let Some(add) = state.settings.add.as_mut() else {
        return;
    };
    add.chosen = Some(id);
    add.keyless = false;
    add.url = Draft::default();
    let s = &mut state.settings;
    s.forms += 1;
    s.key = Some(KeyForm {
        target: KeyTarget::Add,
        form: s.forms,
        saving: false,
    });
    focus_overlay(
        state,
        fx,
        match kind {
            CatalogKind::Custom => ControlId::AddUrlInput,
            CatalogKind::Local => ControlId::AddConfirm,
            _ => ControlId::KeyInput,
        },
    );
}
/// Add the chosen entry. A hosted provider is added only with the key its field submitted (`key`);
/// a local or keyless one never with one. The Host adds it (and its first models) through the same
/// Core approval as every registration change. `true` when the request was sent.
fn confirm(state: &mut AppState, fx: &mut Fx, key: Option<Secret>) -> bool {
    let Some(add) = state.settings.add.as_ref() else {
        return false;
    };
    let Some(id) = add.chosen.clone() else {
        return false;
    };
    let Some(kind) = entry(&state.settings, &id).map(|row| row.kind.clone()) else {
        return false;
    };
    if state.invalid_fields.contains(&FieldId::CustomUrl) || native_busy(state) {
        return false;
    }
    let custom = matches!(kind, CatalogKind::Custom);
    let url = add.url.text.trim().to_owned();
    if custom && url.is_empty() {
        return false;
    }
    let keyless = custom && add.keyless;
    if (!matches!(kind, CatalogKind::Local) && !keyless) != key.is_some() {
        return false;
    }
    request(
        state,
        fx,
        RequestTag::Registry {
            added: Some(id.clone()),
            focus: None,
        },
        GuiOp::AddProvider {
            catalog_id: id,
            custom_base_url: custom.then_some(url),
            keyless,
            key,
        },
    )
}
/// A new key form, with a number no earlier form had: a submit typed into another one is refused.
fn open_key(state: &mut AppState, fx: &mut Fx, target: KeyTarget) {
    if native_busy(state) {
        return;
    }
    let s = &mut state.settings;
    s.forms += 1;
    s.key = Some(KeyForm {
        target,
        form: s.forms,
        saving: false,
    });
    focus_overlay(state, fx, ControlId::KeyInput);
}
fn cancel_key(state: &mut AppState, fx: &mut Fx) {
    let Some(KeyForm {
        target: KeyTarget::Provider(id),
        saving: false,
        ..
    }) = state.settings.key.clone()
    else {
        return;
    };
    state.settings.key = None;
    focus_overlay(state, fx, ControlId::ProviderSecret(id));
}
/// The key field was submitted (D-G21). The value is used for exactly this one request and dropped;
/// a submit that names no open form, or a form already submitted, changes nothing. The page cleared
/// its field before sending, so a refusal says so: the person types the key again.
pub(super) fn secret(state: &mut AppState, fx: &mut Fx, form: u64, value: Secret) {
    let Some(key) = state
        .settings
        .key
        .clone()
        .filter(|key| key.form == form && !key.saving)
    else {
        return;
    };
    if !overlay_open(state, OverlayKind::Settings) {
        return;
    }
    let sent = match key.target {
        KeyTarget::Provider(id) => {
            !native_busy(state)
                && request(
                    state,
                    fx,
                    RequestTag::ProviderSecret,
                    GuiOp::SetProviderSecret { id, key: value },
                )
        }
        KeyTarget::Add => confirm(state, fx, Some(value)),
    };
    match state.settings.key.as_mut() {
        Some(key) if sent => key.saving = true,
        _ => toast(state, fx.now, Severity::Warn, st::KEY_NOT_SENT, None),
    }
}
/// A change was refused or failed: an open key form can be submitted again.
pub(super) fn unlock(state: &mut AppState) {
    if let Some(key) = state.settings.key.as_mut() {
        key.saving = false;
    }
}
/// The provider's new key was stored: the form closes and only the fact remains (the row shows "key set").
pub(super) fn key_saved(state: &mut AppState, fx: &mut Fx) {
    let focus = match state.settings.key.take() {
        Some(KeyForm {
            target: KeyTarget::Provider(id),
            ..
        }) => Some(ControlId::ProviderSecret(id)),
        _ => None,
    };
    state.settings.probe_next = focus.as_ref().and_then(|key| match key {
        ControlId::ProviderSecret(id) => Some((id.clone(), None)),
        _ => None,
    });
    if let Some(key) = focus {
        focus_overlay(state, fx, key);
    }
}
/// The manual action bypasses the Host listing TTL.
fn refresh(state: &mut AppState, fx: &mut Fx) {
    let Some(provider) = picked(&state.settings).map(|row| row.id.clone()) else {
        return;
    };
    if native_busy(state) {
        return;
    }
    let filter = state.settings.filter.text.to_string();
    state.settings.models_from = 0;
    state.settings.models_failed = None;
    request(
        state,
        fx,
        RequestTag::Models {
            provider: provider.clone(),
            refresh: true,
        },
        GuiOp::Models {
            provider,
            from: 0,
            refresh: true,
            filter,
            all: state.settings.models_all,
        },
    );
}
/// Removing asks once more; the second press sends it. The Host refuses a provider that still has models.
fn remove(state: &mut AppState, fx: &mut Fx, id: String) {
    if state.settings.removing.as_deref() != Some(id.as_str()) {
        state.settings.removing = Some(id);
        return;
    }
    native(
        state,
        fx,
        RequestTag::Registry {
            added: None,
            focus: None,
        },
        GuiOp::RemoveProvider { id },
    );
}
/// Previous or next page of the provider list.
fn page(state: &mut AppState, fx: &mut Fx, direction: Direction) {
    let Some(page) = state.settings.provider.as_ref() else {
        return;
    };
    let from = match direction {
        Direction::Next => page.next,
        Direction::Prev => page.from.saturating_sub(PAGE),
    };
    if !busy(state, dialog_read) {
        request(
            state,
            fx,
            RequestTag::Settings(SettingsKind::Provider),
            GuiOp::Settings {
                kind: SettingsKind::Provider,
                from,
                max: PAGE,
            },
        );
    }
}
/// The Host answered a registration change. The lists are read again either way, since a refused
/// change may still have moved something; the control the person was on, which a pending native
/// request disabled, gets focus back. An added provider is shown once the list contains it.
pub(super) fn done(
    state: &mut AppState,
    ok: bool,
    added: Option<String>,
    focus: Option<ControlId>,
) {
    if ok {
        state.settings.adding = added;
    } else {
        state.settings.probe_next = None;
        unlock(state);
    }
    state.settings.removing = None;
    changed(state);
    // Keep the intended control in the existing focus state until its refreshed row exists.
    if let Some(key) = focus
        && !state.overlays.is_empty()
    {
        state.focus = Some(FocusTarget {
            region: Region::Overlay(state.overlays.len() as u8 - 1),
            key,
        });
    }
}
pub(super) fn changed(state: &mut AppState) {
    state.settings.probe = None;
    state.settings.need.provider = true;
    state.settings.need.models = true;
    state.picker.stale = true;
}
/// A read of the dialog or the picker: one at a time.
pub(crate) fn dialog_read(tag: &RequestTag) -> bool {
    matches!(
        tag,
        RequestTag::Settings(_)
            | RequestTag::Extensions
            | RequestTag::ConfigState
            | RequestTag::Permissions
            | RequestTag::Catalog
            | RequestTag::Models { refresh: false, .. }
            | RequestTag::Enabled
    )
}
/// A provider list arrived. If it holds the provider just added, that provider is shown and the panel closes.
pub(super) fn providers_arrived(state: &mut AppState) {
    let Some(id) = state.settings.adding.take() else {
        missing_key(&mut state.settings);
        return;
    };
    unlock(state);
    if provider_rows(&state.settings)
        .iter()
        .any(|row| row.id == id)
    {
        close_add(state);
        pick(state, id.clone());
        state.settings.probe_next = Some((id, None));
    }
}
/// The next registry read the open page needs: providers first, then the Add panel's catalog or the
/// shown provider's models.
pub(super) fn kick(state: &mut AppState, fx: &mut Fx) -> bool {
    if std::mem::take(&mut state.settings.need.provider) {
        request(
            state,
            fx,
            RequestTag::Settings(SettingsKind::Provider),
            GuiOp::Settings {
                kind: SettingsKind::Provider,
                from: 0,
                max: PAGE,
            },
        );
        return true;
    }
    if state.settings.add.is_some() {
        if std::mem::take(&mut state.settings.need.catalog) {
            request(state, fx, RequestTag::Catalog, GuiOp::Catalog);
            return true;
        }
        return false;
    }
    if state.settings.need.models && state.settings.provider.is_some() && !native_busy(state) {
        state.settings.need.models = false;
        match picked(&state.settings).map(|row| row.id.clone()) {
            Some(provider) => {
                let (from, filter) = (
                    state.settings.models_from,
                    state.settings.filter.text.to_string(),
                );
                request(
                    state,
                    fx,
                    RequestTag::Models {
                        provider: provider.clone(),
                        refresh: false,
                    },
                    GuiOp::Models {
                        provider,
                        from,
                        refresh: false,
                        filter,
                        all: state.settings.models_all,
                    },
                );
                return true;
            }
            None => state.settings.models = None,
        }
    }
    if state.settings.probe_next.is_some()
        && !native_busy(state)
        && shown(&state.settings).is_some()
    {
        let (provider, model) = state.settings.probe_next.take().unwrap();
        if for_picked(&state.settings, &provider) {
            let model = shown(&state.settings)
                .and_then(|page| {
                    page.rows
                        .iter()
                        .find(|r| r.enabled && model.as_ref().is_none_or(|id| id == &r.id))
                })
                .map(|r| r.id.clone());
            if let Some(model) = model {
                click(state, fx, ControlId::ModelProbe(model));
                return true;
            }
        }
    }
    false
}
/// The picker's read: the enabled models, a page at a time, when it is open and out of date.
pub(super) fn picker_kick(state: &mut AppState, fx: &mut Fx) {
    if !overlay_open(state, OverlayKind::ModelPicker)
        || !state.picker.stale
        || busy(state, dialog_read)
    {
        return;
    }
    state.picker.stale = false;
    request(
        state,
        fx,
        RequestTag::Enabled,
        GuiOp::Enabled {
            from: state.picker.from,
        },
    );
}
/// A text field of this page changed (limits were checked by the caller).
pub(super) fn edited(state: &mut AppState, field: &FieldId) {
    match field {
        FieldId::ModelFilter => {
            state.settings.need.models = true;
            state.settings.models_from = 0;
        }
        FieldId::CatalogSearch => {
            if let Some(add) = state.settings.add.as_mut() {
                add.from = 0;
            }
        }
        _ => {}
    }
}
/// A model page arrived: kept only for the provider that is shown now.
pub(super) fn accept_models(
    state: &mut AppState,
    fx: &mut Fx,
    provider: &str,
    page: ModelsPage,
    refresh: bool,
) -> bool {
    if page.provider != provider {
        return false;
    }
    // Refresh only updates the Host observation. Re-read with the current filter/page/options.
    if refresh {
        if for_picked(&state.settings, provider) {
            state.settings.need.models = true;
        }
        return true;
    }
    if for_picked(&state.settings, provider) {
        let restore = state.focus.as_ref().and_then(|focus| match &focus.key {
            ControlId::ModelSwitch { model, .. } => page
                .rows
                .iter()
                .find(|row| &row.id == model)
                .map(|row| ControlId::ModelSwitch {
                    model: row.id.clone(),
                    enabled: true,
                }),
            _ => None,
        });
        let update = page.stale && !refresh;
        state.settings.models = Some(page);
        state.settings.models_failed = None;
        if update && !native_busy(state) {
            request(
                state,
                fx,
                RequestTag::Models {
                    provider: provider.to_owned(),
                    refresh: true,
                },
                GuiOp::Models {
                    provider: provider.to_owned(),
                    from: state.settings.models_from,
                    refresh: true,
                    filter: state.settings.filter.text.to_string(),
                    all: state.settings.models_all,
                },
            );
        }
        if state.settings.page == crate::screens::settings_catalog::Page::Models
            && state
                .overlays
                .last()
                .is_some_and(|o| o.kind == OverlayKind::Settings)
            && let Some(key) = restore
        {
            focus_overlay(state, fx, key);
        }
    }
    true
}
/// The picker's page: the enabled models of the Host, never anything the page holds itself.
pub(super) fn accept_enabled(state: &mut AppState, page: EnabledPage) {
    state.picker.page = Some(page);
}
/// The model chosen in the picker was applied: the picker closes (the status fact shows the new model).
pub(super) fn selected(state: &mut AppState, fx: &mut Fx) {
    state.picker.stale = true;
    if state
        .overlays
        .last()
        .is_some_and(|overlay| overlay.kind == OverlayKind::ModelPicker)
    {
        pop_overlay(state, fx);
    }
}
