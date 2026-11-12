//! Screens (design §11): one file per artboard region, each with its own text catalog. A screen is
//! a component over a view model; it renders `ui::*` controls that name themselves to the action
//! queue and never mutates state. Visible text is a `Msg` looked up with `t(vm.lang, ..)`.
pub(crate) mod approval;
pub(crate) mod base_text;
pub(crate) mod command;
pub(crate) mod command_layout;
pub(crate) mod command_text;
pub(crate) mod composer;
pub(crate) mod dialogs_text;
pub(crate) mod folder;
pub(crate) mod layer;
pub(crate) mod new_session;
pub(crate) mod palette;
pub(crate) mod palette_text;
pub(crate) mod picker;
pub(crate) mod project;
pub(crate) mod project_text;
pub(crate) mod result;
pub(crate) mod session;
pub(crate) mod session_text;
pub(crate) mod settings;
pub(crate) mod settings_catalog;
pub(crate) mod settings_models;
pub(crate) mod settings_pages;
pub(crate) mod settings_permissions;
pub(crate) mod settings_text;
pub(crate) mod todo;
pub(crate) mod tree;
pub(crate) mod work_text;
