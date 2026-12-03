//! Connections' model lists through the Host (extensions.md §5.1): the shell hands a key to the
//! Host (`Command::SetSecret`) and asks it for a connection's models (`Command::Models`); the
//! Host answers with `Event::Models`. The shell never reads a key.

use crate::db::CatalogModel;
use log10_genai::providers::BUILTINS;
use log10_proto::{Command, ModelEntry, SecretText};
use log10_ui::msg::{DiscoveredModel, ToPage};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FetchReq {
    All,
    One(String),
    /// Store the key of id `id` (empty: delete it), then fetch that connection's models.
    SetKey {
        id: String,
        key: KeyText,
    },
}

/// A key on its way to the Host: never shown by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct KeyText(pub(crate) String);

impl std::fmt::Debug for KeyText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyText(••••)")
    }
}

/// The commands a request becomes, and the providers asked without the person asking (whose
/// failures, a key not set for a built-in connection, are not shown as errors).
pub(crate) fn commands(home: &Path, req: FetchReq) -> (Vec<Command>, Vec<String>) {
    match req {
        FetchReq::One(p) => (vec![Command::Models { provider: p }], Vec::new()),
        FetchReq::SetKey { id, key } => (
            vec![
                Command::SetSecret {
                    provider: id.clone(),
                    value: SecretText(key.0),
                },
                Command::Models { provider: id },
            ],
            Vec::new(),
        ),
        FetchReq::All => {
            let table = log10_host::config::load_table(home).unwrap_or_default();
            let mut names: Vec<String> = table
                .iter()
                .filter(|(_, r)| r.enabled && !r.base_url.is_empty())
                .map(|(n, _)| n.clone())
                .collect();
            names.extend(
                BUILTINS
                    .iter()
                    .filter(|b| !table.contains_key(b.name))
                    .map(|b| b.name.to_owned()),
            );
            // The local engine's chat slots (extensions §6.4), listed by the Host without network.
            names.push("local".into());
            let cmds = names
                .iter()
                .map(|p| Command::Models {
                    provider: p.clone(),
                })
                .collect();
            (cmds, names)
        }
    }
}

/// The page's message for the Host's answer: a list is cached; on an error the cached list is
/// shown with it (offline), or nothing when the request was not the person's.
pub(crate) fn answer(
    home: &Path,
    provider: String,
    models: Vec<ModelEntry>,
    error: Option<String>,
    quiet: bool,
) -> Option<ToPage> {
    let models: Vec<CatalogModel> = models
        .into_iter()
        .map(|m| CatalogModel {
            id: m.id,
            label: m.label,
            context_window: m.context_window,
            max_output: m.max_output,
            vision: m.vision,
            reasoning: m.reasoning,
        })
        .collect();
    if error.is_none() {
        if let Err(e) = crate::db::set_model_cache(home, &provider, &models) {
            crate::report(&format!("model cache save ({provider}): {e}"));
        }
        return Some(ToPage::ProviderModels {
            provider,
            models: models.into_iter().map(to_ui_model).collect(),
            error: None,
        });
    }
    if quiet {
        return None;
    }
    let cached = crate::db::list_model_cache(home)
        .ok()
        .and_then(|mut m| m.remove(&provider))
        .unwrap_or_default()
        .into_iter()
        .map(to_ui_model)
        .collect();
    Some(ToPage::ProviderModels {
        provider,
        models: cached,
        error,
    })
}

pub(crate) fn to_ui_model(m: CatalogModel) -> DiscoveredModel {
    DiscoveredModel {
        id: m.id,
        label: m.label,
        context_window: m.context_window,
        max_output: m.max_output,
        vision: m.vision,
        reasoning: m.reasoning,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn a_key_goes_to_the_host_and_is_never_printed() {
        let (cmds, quiet) = commands(
            Path::new("."),
            FetchReq::SetKey {
                id: "openai".into(),
                key: KeyText("sk-very-secret".into()),
            },
        );
        assert!(quiet.is_empty());
        assert!(matches!(&cmds[0], Command::SetSecret { provider, .. } if provider == "openai"));
        assert!(!format!("{cmds:?}").contains("sk-very-secret"));
        assert!(matches!(&cmds[1], Command::Models { provider } if provider == "openai"));
    }
}
