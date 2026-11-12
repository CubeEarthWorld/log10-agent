//! Settings pages: one component per body. What a person must set comes first and is the only
//! thing shown; everything optional sits in a collapsed "More". The Models page lives in
//! `settings_models`; extension pages change things only through id-only native requests; key pages
//! offer a closed list of values (the Host builds the value from the index).
use super::{settings_models::Models, settings_permissions::Permissions, settings_text as st};
use crate::app::{
    control::{ControlId, Direction, FieldId},
    vm::*,
};
use crate::layout::Side;
use crate::text::{Lang, Msg, t, tf};
use crate::ui::{
    ButtonKind, Tone,
    badge::Badge,
    button::Button,
    field::FormInput,
    list::{Chip, RowButton, Switch},
};
use dioxus::prelude::*;

#[component]
pub(crate) fn PageBody(vm: SettingsVm) -> Element {
    let lang = vm.lang;
    rsx! {
        header{class:"page-head",h3{class:"selectable","{vm.title}"}}
        match &vm.body{
            SettingsBody::Unavailable=>rsx!{Empty{text:t(lang,st::SETTINGS_LOAD_FAILED).to_owned(),label:t(lang,st::SETTINGS_RETRY).to_owned(),control:ControlId::SettingsNav{page:vm.page,ext:None},disabled:false}},
            SettingsBody::Loading=>rsx!{div{class:"skeletons","aria-busy":"true",div{class:"skeleton"}div{class:"skeleton"}div{class:"skeleton"}}},
            SettingsBody::Models(models)=>rsx!{Models{vm:vm.clone(),models:(**models).clone()}},
            SettingsBody::Permissions(permissions)=>rsx!{Permissions{vm:vm.clone(),permissions:(**permissions).clone()}},
            SettingsBody::Appearance{theme,language,motion,layout_registered,sidebar}=>rsx!{Appearance{lang,text_size:vm.text_size,theme:theme.clone(),language:language.clone(),motion:motion.clone(),layout_registered:*layout_registered,sidebar:*sidebar}},
            SettingsBody::Extensions{rows,more}=>rsx!{Extensions{vm:vm.clone(),rows:rows.clone(),more:*more}},
            SettingsBody::ExtensionEntry{row}=>rsx!{ExtensionEntry{vm:vm.clone(),row:row.clone()}},
            SettingsBody::Plugins(plugins)=>rsx!{Plugins{vm:vm.clone(),plugins:(**plugins).clone()}},
            SettingsBody::Licenses(at)=>rsx!{Licenses{lang,at:*at}},
            SettingsBody::Keys{rows}=>rsx!{KeyRows{vm:vm.clone(),rows:rows.clone()}},
        }
    }
}

/// Previous / next only when there is somewhere to go; each list names its own two controls.
#[component]
pub(crate) fn Paging(
    lang: Lang,
    pager: Option<Pager>,
    busy: bool,
    previous: ControlId,
    next: ControlId,
) -> Element {
    let Some(pager) = pager else { return rsx! {} };
    rsx! {div{class:"actions",
    if pager.from>0{RowButton{control:previous,class:"pill",disabled:busy,{t(lang,st::SETTINGS_PAGE_PREVIOUS)}}}
    if pager.more{RowButton{control:next,class:"pill",disabled:busy,{t(lang,st::SETTINGS_PAGE_NEXT)}}}}}
}
/// One sentence and the one action that fixes it.
#[component]
pub(crate) fn Empty(text: String, label: String, control: ControlId, disabled: bool) -> Element {
    rsx! {div{class:"empty",p{"{text}"}Button{kind:ButtonKind::Primary,label,control,disabled}}}
}

/// A labelled row of mutually exclusive chips; `control` names the action for one value.
fn choice_group<T: Copy>(
    label: &str,
    items: &[ChoiceVm<T>],
    control: impl Fn(T) -> ControlId,
) -> Element {
    rsx! {div{class:"field",span{"{label}"},div{class:"chips",role:"group","aria-label":"{label}",
    for c in items.iter(){Chip{key:"{c.label}",label:c.label.clone(),control:control(c.value),pressed:c.selected}}}}}
}
fn pick<T: Copy + PartialEq>(lang: Lang, current: T, items: &[(T, Msg)]) -> Vec<ChoiceVm<T>> {
    items
        .iter()
        .map(|&(value, label)| ChoiceVm {
            value,
            label: t(lang, label).to_owned(),
            selected: value == current,
        })
        .collect()
}

#[component]
fn Appearance(
    lang: Lang,
    text_size: u16,
    theme: Vec<ChoiceVm<crate::app::state::ThemePref>>,
    language: Vec<ChoiceVm<crate::text::Choice>>,
    motion: Vec<ChoiceVm<crate::app::state::MotionPref>>,
    layout_registered: bool,
    sidebar: Side,
) -> Element {
    let sizes: Vec<_> = [900, 1000, 1150, 1300]
        .map(|size| ChoiceVm {
            value: size,
            label: format!("{} %", size as f64 / 10.),
            selected: size == text_size,
        })
        .into();
    let sides = pick(
        lang,
        sidebar,
        &[
            (Side::Left, st::SETTINGS_SIDE_LEFT),
            (Side::Right, st::SETTINGS_SIDE_RIGHT),
        ],
    );
    rsx! {
        {choice_group(t(lang,st::SETTINGS_THEME),&theme,ControlId::ThemeChoice)}
        {choice_group(t(lang,st::SETTINGS_LANGUAGE),&language,ControlId::LanguageChoice)}
        {choice_group(t(lang,st::SETTINGS_SIDEBAR),&sides,ControlId::SidebarSide)}
        details{class:"more",
            summary{{t(lang,st::SETTINGS_MORE)}}
            {choice_group(t(lang,crate::screens::base_text::MOTION),&motion,ControlId::MotionChoice)}
            {choice_group(t(lang,crate::screens::base_text::TEXT_SIZE),&sizes,ControlId::TextSize)}
            div{class:"field",span{{t(lang,st::SETTINGS_LAYOUT)}},div{class:"actions",
                Button{kind:ButtonKind::Quiet,label:t(lang,st::SETTINGS_LAYOUT_DEFAULT).to_owned(),control:ControlId::LayoutDefault}
                Button{kind:ButtonKind::Quiet,label:t(lang,st::SETTINGS_LAYOUT_REGISTER).to_owned(),control:ControlId::LayoutRegister}
                Button{kind:ButtonKind::Quiet,label:t(lang,st::SETTINGS_LAYOUT_INITIAL).to_owned(),control:ControlId::LayoutInitial,disabled:!layout_registered}}}
        }
    }
}
/// Third-party components and their licences (`licenses.rs`): one fold per licence name, plain text only.
#[component]
fn Licenses(lang: Lang, at: Option<(usize, usize)>) -> Element {
    let groups = crate::licenses::groups();
    let Some((index, page)) = at.filter(|(i, _)| *i < groups.len()) else {
        return rsx! {ul{class:"rows licenses",
            for (index,group) in groups.iter().enumerate(){
                li{key:"{index}",class:"row",RowButton{control:ControlId::License(Some((index,0))),class:"nav-item",
                    span{class:"row-title","{group.name} ({group.count})"}}}
            }
        }};
    };
    let group = &groups[index];
    let pages = crate::licenses::chunks(&group.text);
    let page = page.min(pages.len().saturating_sub(1));
    rsx! {div{class:"licenses",
        h4{class:"selectable","{group.name} ({group.count})"}
        if page==0{pre{class:"license-crates selectable","{group.crates}"}}
        pre{class:"license-text selectable","{pages.get(page).copied().unwrap_or_default()}"}
        div{class:"actions",
            RowButton{control:ControlId::License(None),class:"pill",{t(lang,st::SETTINGS_LICENSE_LIST)}}
            if page>0{RowButton{control:ControlId::License(Some((index,page-1))),class:"pill",{t(lang,st::SETTINGS_PAGE_PREVIOUS)}}}
            if page+1<pages.len(){RowButton{control:ControlId::License(Some((index,page+1))),class:"pill",{t(lang,st::SETTINGS_PAGE_NEXT)}}}
        }
    }}
}
fn ext_switch(vm: &SettingsVm, row: &ExtensionRowVm) -> Element {
    rsx! {Switch{label:crate::text::name(vm.lang,&row.id),control:ControlId::ExtensionSwitch{name:row.id.clone(),enabled:!row.enabled},on:row.enabled,disabled:vm.busy_native}}
}
/// The on/off list (alphabetical: Core has no order key): a name and a switch.
#[component]
fn Extensions(vm: SettingsVm, rows: Vec<ExtensionRowVm>, more: bool) -> Element {
    let lang = vm.lang;
    rsx! {
        ul{class:"rows",for row in rows.iter(){li{key:"{row.id}",class:"row",span{class:"row-text",span{class:"row-title selectable",{crate::text::name(lang,&row.id)}}}{ext_switch(&vm,row)}}}}
        if more{div{class:"actions",RowButton{control:ControlId::SettingsExtMore,class:"pill",disabled:vm.busy_load,{t(lang,st::SETTINGS_EXT_MORE)}}}}
    }
}
/// One enabled extension's page: its switch; what it is made of stays behind "More".
#[component]
fn ExtensionEntry(vm: SettingsVm, row: Option<ExtensionRowVm>) -> Element {
    let lang = vm.lang;
    let Some(row) = row else {
        return rsx! {p{class:"hint",{t(lang,st::SETTINGS_EXT_MISSING)}}};
    };
    rsx! {
        div{class:"field",span{{t(lang,st::SETTINGS_ENABLED)}},{ext_switch(&vm,&row)}}
        details{class:"more",
            summary{{t(lang,st::SETTINGS_MORE)}}
            dl{class:"facts",
                dt{{t(lang,st::SETTINGS_EXT_FORM)}}dd{"{row.form}"}
                dt{{t(lang,st::SETTINGS_EXT_TRUST)}}dd{class:"selectable","{row.trust}"}
                dt{{t(lang,st::SETTINGS_EXT_TOOLS)}}dd{"{row.tools}"}
                dt{{t(lang,st::SETTINGS_EXT_BUILDERS)}}dd{"{row.builders}"}
                dt{{t(lang,st::SETTINGS_EXT_ROLES)}}dd{"{row.roles}"}
            }
        }
    }
}
const COUNT_ARG: &str = "count";
/// Installed plugins: name, one line of counts and a switch; parts left out and removal stay folded.
/// Below, the one install form (a git URL or folder, an optional name) and its failure in place.
#[component]
fn Plugins(vm: SettingsVm, plugins: PluginsVm) -> Element {
    let (lang, busy) = (vm.lang, vm.busy_native);
    rsx! {
        if plugins.rows.is_empty(){p{class:"hint",{t(lang,st::PLUGIN_EMPTY)}}}
        else{ul{class:"rows",for row in plugins.rows.iter(){li{key:"{row.name}",class:"row",
            span{class:"row-text",span{class:"row-title selectable","{row.name}"}
                if !row.summary.is_empty(){span{class:"row-meta","{row.summary}"}}
                if !row.notes.is_empty(){details{class:"more",summary{class:"row-meta",{tf(lang,st::PLUGIN_NOTES,&[(COUNT_ARG,&row.notes.len().to_string())])}}
                    for note in row.notes.iter(){p{class:"row-meta selectable","{note}"}}}}}
            details{class:"provider-menu",summary{"aria-label":t(lang,st::PLUGIN_ACTIONS),"⋯"}
                div{class:"provider-actions",RowButton{control:ControlId::PluginRemove(row.name.clone()),class:"quiet",disabled:busy,{t(lang,if row.removing{st::PLUGIN_REMOVE_CONFIRM}else{st::PLUGIN_REMOVE})}}}}
            Switch{label:row.name.clone(),control:ControlId::PluginSwitch{name:row.name.clone(),enabled:!row.enabled},on:row.enabled,disabled:busy}
        }}}}
        Paging{lang,pager:plugins.pager,busy:vm.busy_load,previous:ControlId::PluginPage(Direction::Prev),next:ControlId::PluginPage(Direction::Next)}
        div{class:"chosen plugin-install",
            FormInput{field:FieldId::PluginSource,control:ControlId::PluginSourceInput,label:t(lang,st::PLUGIN_SOURCE).to_owned(),mono:true}
            div{class:"actions",
                FormInput{field:FieldId::PluginName,control:ControlId::PluginNameInput,label:t(lang,st::PLUGIN_NAME).to_owned(),mono:true}
                Button{kind:ButtonKind::Secondary,label:t(lang,st::PLUGIN_INSTALL).to_owned(),control:ControlId::PluginInstall,disabled:busy||!plugins.can_install}}
            if let Some(error)=&plugins.error{p{class:"model-problem selectable","{error}"}}
            p{class:"hint",{t(lang,st::PLUGIN_INSTALL_NOTE)}}
        }
    }
}
/// A closed list of values per key. A key still in development sits behind "More".
#[component]
fn KeyRows(vm: SettingsVm, rows: Vec<KeyRowVm>) -> Element {
    let lang = vm.lang;
    let (later, first): (Vec<_>, Vec<_>) = rows.iter().cloned().partition(|row| row.in_development);
    rsx! {div{class:"settings-keys",
        for row in first.iter(){KeyRow{key:"{row.key.name()}",vm:vm.clone(),row:row.clone()}}
        if !later.is_empty(){details{class:"more",
            summary{{t(lang,st::SETTINGS_MORE)}}
            for row in later.iter(){KeyRow{key:"{row.key.name()}",vm:vm.clone(),row:row.clone()}}
        }}
    }}
}
#[component]
fn KeyRow(vm: SettingsVm, row: KeyRowVm) -> Element {
    let lang = vm.lang;
    rsx! {section{class:"setting",
        div{class:"setting-head",span{class:"row-title",{t(lang,row.title)}}
            if row.in_development{Badge{text:t(lang,st::SETTINGS_IN_DEVELOPMENT).to_owned(),tone:Tone::Warn}}}
        p{class:"row-meta",{t(lang,row.note)}}
        div{class:"chips",role:"group","aria-label":t(lang,row.title),
            for (index,label) in row.labels.iter().enumerate(){Chip{key:"{index}",label:t(lang,*label).to_owned(),control:ControlId::ConfigChoice{key:row.key,index},pressed:row.chosen==Some(index),disabled:vm.busy_native||!row.enabled}}}
    }}
}
