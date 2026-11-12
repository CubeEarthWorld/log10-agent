//! The Permissions page: the session switch for auto-approving safe actions, then the command
//! permissions the person saved from an approval card, each with one Remove. The page names an
//! entry by its place in the list; the Host removes exactly that saved entry after the Core
//! approval (the inline card). A project's own settings can never add one, and the page says so.
use super::{settings_pages::Paging, settings_text as st};
use crate::app::{
    control::{ControlId, Direction},
    vm::*,
};
use crate::text::{Lang, t, tf};
use crate::ui::list::{RowButton, Switch};
use dioxus::prelude::*;

#[component]
pub(crate) fn Permissions(vm: SettingsVm, permissions: PermissionsVm) -> Element {
    let lang = vm.lang;
    let busy = vm.busy_native;
    rsx! {
        section{class:"setting",
            div{class:"setting-head",span{class:"row-title",{t(lang,st::PERMS_SAFE)}}
                Switch{label:t(lang,st::PERMS_SAFE).to_owned(),control:ControlId::SafeActions(!permissions.auto_approve),on:permissions.auto_approve,disabled:busy}}
            p{class:"row-meta",{t(lang,if permissions.user_default{st::PERMS_SAFE_DEFAULT_NOTE}else{st::PERMS_SAFE_NOTE})}}
            if permissions.blocked{p{class:"hint",role:"status",{t(lang,st::PERMS_SAFE_BLOCKED)}}}
        }
        if permissions.rows.is_empty(){div{p{class:"hint",{t(lang,st::PERMS_NONE)}}p{class:"hint",{t(lang,st::PERMS_SAVED_NOTE)}}}}
        else{ul{class:"rows permissions",
            for (index,row) in permissions.rows.iter().enumerate(){Saved{key:"{index}-{row.pattern}",index,row:row.clone(),lang,busy}}
        }}
        Paging{lang,pager:permissions.pager,busy:vm.busy_load,previous:ControlId::PermissionsPage(Direction::Prev),next:ControlId::PermissionsPage(Direction::Next)}
        p{class:"hint",{t(lang,st::PERMS_PROJECT_LIMIT)}}
    }
}

/// A saved pattern and where it applies (every project, or the one project's folder).
#[component]
fn Saved(index: usize, row: PermissionRowVm, lang: Lang, busy: bool) -> Element {
    let scope = row
        .project
        .clone()
        .unwrap_or_else(|| t(lang, st::PERMS_ALL_PROJECTS).to_owned());
    let name = tf(lang, st::PERMS_REMOVE_LABEL, &[("pattern", &row.pattern)]);
    rsx! {li{class:"row",
        span{class:"row-text",span{class:"row-title selectable","{row.pattern}"}span{class:"row-meta selectable","{scope}"}}
        div{class:"row-actions",
            RowButton{control:ControlId::PermissionRemove(index),class:"pill",title:name,disabled:busy,{t(lang,st::PERMS_REMOVE)}}}
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon::testing::render;
    fn page(project: Option<&str>) -> Element {
        let vm = SettingsVm {
            text_size: 1000,
            lang: Lang::En,
            page: crate::screens::settings_catalog::Page::Permissions,
            title: "Permissions".into(),
            groups: vec![],
            base: vec![],
            ext_more: false,
            body: SettingsBody::Loading,
            busy_native: false,
            busy_load: false,
        };
        let permissions = PermissionsVm {
            rows: vec![PermissionRowVm {
                pattern: "cargo test *".into(),
                project: project.map(str::to_owned),
            }],
            pager: None,
            auto_approve: true,
            blocked: false,
            user_default: false,
        };
        rsx! {Permissions{vm,permissions}}
    }
    fn all() -> Element {
        page(None)
    }
    fn one() -> Element {
        page(Some("/w/shop"))
    }
    /// Mirror of `Log10.Gui.Approval.project_entries_are_never_listed`: the page shows the user's own
    /// saved entries (each with Remove and its scope), has no way to add one, and says a project cannot.
    #[test]
    fn project_entries_are_never_listed() {
        let (everywhere, project) = (render(all), render(one));
        assert!(
            everywhere.contains("All projects")
                && project.contains("/w/shop")
                && project.contains("cargo test *"),
            "{project}"
        );
        for html in [&everywhere, &project] {
            assert!(
                html.contains("data-focus=\"PermissionRemove(0)\"")
                    && html.contains("data-focus=\"SafeActions(false)\""),
                "{html}"
            );
            assert!(
                html.contains("Project settings can only make this stricter."),
                "the project ceiling is stated on the page: {html}"
            );
            assert!(
                !html.contains("<input") && !html.contains("<textarea"),
                "a saved permission is never typed in: it comes only from an approval card: {html}"
            );
            assert!(
                html.contains("title=\"Remove permission for cargo test *\""),
                "each Remove names its entry: {html}"
            );
        }
        assert_eq!(
            project.matches("role=\"switch\"").count(),
            1,
            "one switch: Ask more is this same switch turned off"
        );
    }
}
