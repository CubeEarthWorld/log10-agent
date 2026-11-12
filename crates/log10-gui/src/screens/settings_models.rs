//! The Models page: the added providers, then one atomic model choice. Adding a provider is a catalog search and one
//! choice, and only what the choice needs is asked: a key (typed in the key field, which the page
//! script reads once on submit; this page never holds
//! it) and, for the custom entry alone, an address. Required first, everything else folded away.
//! Every change goes to the Host as ids and the Core config approval (the inline card) decides.
use super::{
    settings_pages::{Empty, Paging},
    settings_text as st,
};
use crate::app::{
    control::{ControlId, Direction, FieldId},
    vm::*,
};
use crate::text::{Lang, t, tf};
use crate::ui::{
    ButtonKind,
    button::Button,
    field::{FormInput, SearchInput, SecretInput},
    list::{RowButton, Switch},
};
use dioxus::prelude::*;
const MODEL_ARG: &str = "model";
const MODEL_LIST_EXTENSION: &str = "provider_catalog";

#[component]
pub(crate) fn Models(vm: SettingsVm, models: ModelsVm) -> Element {
    let lang = vm.lang;
    let busy = vm.busy_native;
    if let Some(add) = models.add.clone() {
        return rsx! {AddPanel{lang,busy,add}};
    }
    let key_label = models
        .key
        .as_ref()
        .map(|(provider, _)| tf(lang, st::KEY_LABEL, &[("provider", provider)]))
        .unwrap_or_default();
    rsx! {
        div{class:"models-add",Button{kind:ButtonKind::Secondary,label:format!("＋ {}",t(lang,st::SETTINGS_REGISTER_PROVIDER)),control:ControlId::ProviderAdd,disabled:busy}}
        section{class:"step","data-step":"provider",
            if models.providers.is_empty(){Empty{text:t(lang,st::SETTINGS_EMPTY_PROVIDERS).to_owned(),label:t(lang,st::SETTINGS_REGISTER_PROVIDER).to_owned(),control:ControlId::ProviderAdd,disabled:busy}}
            else{ul{class:"rows providers",for row in models.providers.iter(){li{class:"provider-row",
                if models.providers.len()==1{h4{class:"provider-name",title:row.origin.clone(),{crate::text::name(lang,&row.id)}}}else{RowButton{control:ControlId::ProviderPick(row.id.clone()),class:"choice",current:Some(row.selected),disabled:models.key.as_ref().is_some_and(|(_,key)|key.saving),title:row.origin.clone(),span{class:"choice-title",{crate::text::name(lang,&row.id)}}}}
                details{class:"provider-menu",summary{"aria-label":t(lang,st::PROVIDER_ACTIONS),"⋯"}
                    div{class:"provider-actions",
                        if !row.local{RowButton{control:ControlId::ProviderSecret(row.id.clone()),class:"quiet",disabled:busy,{t(lang,st::MODELS_KEY_CHANGE)}}}
                        if row.selected{
                            RowButton{control:ControlId::ModelsRefresh,class:"quiet",disabled:models.loading||models.fetching,{t(lang,st::MODELS_REFRESH)}}
                            RowButton{control:ControlId::ProviderRemove(row.id.clone()),class:"quiet",disabled:busy||!models.can_remove,title:t(lang,st::MODELS_REMOVE_FIRST).to_owned(),{t(lang,if models.removing{st::MODELS_REMOVE_CONFIRM}else{st::MODELS_REMOVE})}}
                            for model in models.models.iter().filter(|r|r.enabled&&!r.in_use){RowButton{control:ControlId::ModelSwitch{model:model.id.clone(),enabled:false},class:"quiet",disabled:busy,{tf(lang,st::MODEL_DISABLE,&[(MODEL_ARG,&model.id)])}}}
                        }
                    }
                }
            }}}
            Paging{lang,pager:models.provider_pager,busy:vm.busy_load,previous:ControlId::ProviderPage(Direction::Prev),next:ControlId::ProviderPage(Direction::Next)}
            }
        }
        if models.picked.is_some(){section{class:"step","data-step":"model","data-listnav-scope":"true",
            if models.providers.iter().any(|r|Some(&r.id)==models.picked.as_ref()&&!r.local&&!r.authed){p{class:"model-problem",{t(lang,st::KEY_REQUIRED)}}}
            if let Some((_,key))=models.key.clone(){SecretInput{form:key.form,label:key_label,show:t(lang,st::KEY_SHOW).to_owned(),hide:t(lang,st::KEY_HIDE).to_owned(),submit:t(lang,st::KEY_SAVE).to_owned(),saving:key.saving,cancel:Some((ControlId::KeyCancel,t(lang,st::KEY_CANCEL).to_owned()))}}
            if let Some(detail)=&models.failed{p{class:"model-problem",title:"{detail}",{t(lang,st::MODELS_FAILED)}}}
            if let Some((message,detail))=&models.note{p{class:"hint",role:"status",title:"{detail}",{t(lang,*message)}}}
            if models.needs_extension{Button{kind:ButtonKind::Primary,label:t(lang,st::MODELS_ENABLE_LIST).to_owned(),control:ControlId::ExtensionSwitch{name:MODEL_LIST_EXTENSION.into(),enabled:true},disabled:busy}}
            if models.filter{SearchInput{field:FieldId::ModelFilter,control:ControlId::ModelFilterInput,label:t(lang,st::MODELS_FILTER).to_owned(),listnav:true}}
            if models.custom{FormInput{field:FieldId::CustomModel,control:ControlId::CustomModelInput,label:t(lang,st::CUSTOM_MODEL_ID).to_owned(),mono:true}Button{kind:ButtonKind::Quiet,label:t(lang,st::CUSTOM_MODEL_ENABLE).to_owned(),control:ControlId::CustomModelEnable,disabled:busy||!models.can_add_model}}
            if models.loading{div{class:"skeletons","aria-busy":"true",div{class:"skeleton"}div{class:"skeleton"}}}
            else{ul{class:"rows models",role:"radiogroup","aria-label":t(lang,st::SETTINGS_PAGE_MODELS),"data-listnav":"true",
                for row in &models.models{ModelRow{key:"{row.id}",row:row.clone(),lang,busy,single:models.models.len()==1,probe:models.probe.as_ref().filter(|(id,_)|id==&row.id).and_then(|(_,result)|*result)}}
            }}
            Paging{lang,pager:models.model_pager,busy:vm.busy_load,previous:ControlId::ModelsPage(Direction::Prev),next:ControlId::ModelsPage(Direction::Next)}
            RowButton{control:ControlId::ModelsOlder,class:"quiet models-older",current:Some(models.models_all),{t(lang,st::MODELS_OLDER)}}
        }}

    }
}
#[component]
fn ModelRow(
    row: ModelRowVm,
    lang: Lang,
    busy: bool,
    single: bool,
    probe: Option<crate::compat::ProbeResult>,
) -> Element {
    let control = ControlId::ModelSwitch {
        model: row.id.clone(),
        enabled: true,
    };
    let (click, focus) = (
        crate::ui::button::use_click(&control),
        crate::ui::button::use_focus(&control),
    );
    rsx! {li{class:"model-row",
        if single&&row.in_use{div{class:"model-choice",span{class:"row-text",span{class:"row-title",{crate::text::model(&row.id)}}span{class:"row-meta","{row.hint}"}}}}else{button{class:"model-choice","type":"button",role:"radio","aria-checked":row.in_use,"data-focus":control.key(),disabled:busy.then_some(true),onclick:click,onfocusin:focus,
            span{class:"model-radio","aria-hidden":"true"}
            span{class:"row-text",span{class:"row-title",{crate::text::model(&row.id)}}span{class:"row-meta","{row.hint}"}}

        }
        }
        if let Some(result)=probe.filter(|r|*r!=crate::compat::ProbeResult::Ok){p{class:"model-problem",role:"status",{t(lang,probe_text(result))}}}
    }}
}
fn probe_text(result: crate::compat::ProbeResult) -> crate::text::Msg {
    use crate::compat::ProbeResult::*;
    match result {
        Ok => st::PROBE_OK,
        AuthFailed => st::PROBE_AUTH,
        Unreachable => st::PROBE_UNREACHABLE,
        ModelNotFound => st::PROBE_MODEL,
        RateLimited => st::PROBE_LIMIT,
    }
}

/// The Add panel replaces the page while it is open: search the catalog, pick one, give what it needs.
#[component]
fn AddPanel(lang: Lang, busy: bool, add: AddVm) -> Element {
    let title = t(lang, st::ADD_TITLE);
    rsx! {section{class:"step add","data-step":"add","data-listnav-scope":"true",role:"group","aria-label":title,
        div{class:"add-head",
            Button{kind:ButtonKind::Quiet,label:t(lang,st::ADD_BACK).to_owned(),control:ControlId::AddBack}
            h4{class:"add-title",{title}}}
        if let Some(chosen)=add.chosen.clone(){Chosen{lang,busy,chosen}}
        else{
            SearchInput{field:FieldId::CatalogSearch,control:ControlId::AddSearchInput,label:t(lang,st::ADD_SEARCH).to_owned(),listnav:true}
            if add.loading{div{class:"skeletons","aria-busy":"true",div{class:"skeleton"}div{class:"skeleton"}div{class:"skeleton"}}}
            else if add.rows.is_empty(){p{class:"hint",{t(lang,st::ADD_NONE)}}}
            else{ul{class:"rows catalog","aria-label":title,"data-listnav":"true",
                for row in add.rows.iter(){li{key:"{row.id}",RowButton{control:ControlId::CatalogPick(row.id.clone()),class:"choice",disabled:!row.available,title:row.title.clone(),
                    span{class:"choice-title","{row.name}"}span{class:"choice-meta","{row.hint}"}}}}
            }}
            Paging{lang,pager:add.pager,busy:false,previous:ControlId::CatalogPage(Direction::Prev),next:ControlId::CatalogPage(Direction::Next)}
        }
    }}
}
/// What the picked entry needs and nothing else: a key (the key field), for the custom entry an address.
#[component]
fn Chosen(lang: Lang, busy: bool, chosen: ChosenVm) -> Element {
    rsx! {div{class:"chosen",
        p{class:"lead selectable","{chosen.name}"}
        if chosen.custom{
            FormInput{field:FieldId::CustomUrl,control:ControlId::AddUrlInput,label:t(lang,st::ADD_URL).to_owned(),mono:true}
            div{class:"field",span{{t(lang,st::ADD_KEYLESS)}},Switch{label:t(lang,st::ADD_KEYLESS).to_owned(),control:ControlId::AddKeyless,on:chosen.keyless,disabled:busy}}
        }
        if chosen.needs_key{p{class:"hint",{t(lang,st::ADD_KEY_NOTE)}}}else if !chosen.custom{p{class:"hint",{t(lang,st::ADD_LOCAL_NOTE)}}}
        if let Some(key)=chosen.key.clone(){
            SecretInput{form:key.form,label:t(lang,st::KEY_FIELD_LABEL).to_owned(),show:t(lang,st::KEY_SHOW).to_owned(),hide:t(lang,st::KEY_HIDE).to_owned(),submit:t(lang,st::ADD_CONFIRM).to_owned(),saving:key.saving,disabled:!chosen.can_confirm}
        }else{
            div{class:"actions",Button{kind:ButtonKind::Primary,label:t(lang,st::ADD_CONFIRM).to_owned(),control:ControlId::AddConfirm,disabled:!chosen.can_confirm,busy}}
        }
    }}
}
