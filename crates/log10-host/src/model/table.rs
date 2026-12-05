//! The constraints table (design §3.7): what each model accepts, read from `models.toml` instead
//! of guessed from substrings of its name. A model is found by its exact id; one that is not
//! listed gets the conservative defaults.

use super::{Caps, Format, ThinkingOff};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// `home/models.toml`.
pub const FILE: &str = "models.toml";
const BUILTIN: &str = include_str!("models.toml");

/// Everything the Host knows about one model. Every field is optional in the file.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Info {
    /// Context window in tokens; 0 = unknown.
    pub window: u64,
    /// Input size where the price tier changes.
    pub tier_boundary: Option<u64>,
    pub forced_choice: bool,
    pub can_disable_thinking: bool,
    pub thinking_off: ThinkingOff,
    /// Reasoning effort used when the session sets none (overridden by `--effort`/`LOG10_EFFORT`).
    pub default_effort: Option<String>,
    pub prompt_cache_key: bool,
    /// The chat format marks cache breakpoints with `cache_control` (Anthropic behind a router).
    pub cache_control: bool,
    pub reasoning_content: bool,
    pub max_output: Option<u32>,
    /// Media types the model reads itself.
    pub attachments: Vec<String>,
    /// Labels the model may be shown (read by the gate and by attachments, not by the wires).
    pub labels: Vec<String>,
    /// Prices in USD per million tokens: uncached input, output (reasoning included), cache
    /// reads, cache writes. Unset is unknown, never free.
    pub price_input: Option<f64>,
    pub price_output: Option<f64>,
    pub price_cache_read: Option<f64>,
    pub price_cache_write: Option<f64>,
}

impl Info {
    /// What `u` costs at this model's prices, in micro-USD; `None` when a part that was used has
    /// no price. shortcut: one tier; a model whose price changes above `tier_boundary` is priced
    /// at its base tier, add tier prices when one is listed with them.
    pub fn cost_micros(&self, u: &log10_proto::Usage) -> Option<u64> {
        // n tokens at p USD per million tokens is n * p micro-USD.
        let part = |n: u64, p: Option<f64>| {
            if n == 0 {
                Some(0.0)
            } else {
                p.map(|p| n as f64 * p)
            }
        };
        let micros = part(u.input, self.price_input)?
            + part(u.output, self.price_output)?
            + part(u.cache_read, self.price_cache_read)?
            + part(u.cache_write, self.price_cache_write)?;
        Some(micros.round() as u64)
    }

    /// The part the wire encoders read. The format-dependent facts (parallel parameter, cache
    /// key, reasoning replay) come from the wire format, never from the model's name.
    pub fn caps(&self, format: Format) -> Caps {
        Caps {
            forced_choice: self.forced_choice,
            can_disable_thinking: self.can_disable_thinking,
            thinking_off: self.thinking_off,
            parallel_param: format != Format::Anthropic,
            prompt_cache_key: format == Format::Responses
                || (format == Format::Chat && self.prompt_cache_key),
            cache_control: format == Format::Anthropic
                || (format == Format::Chat && self.cache_control),
            reasoning_content: format == Format::Chat && self.reasoning_content,
            max_output: self.max_output,
        }
    }
}

/// An embedding model's facts (extensions §5.2), by model id: `[embed."<id>"]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Embedding {
    /// Length of the vectors kept.
    pub dimension: usize,
    /// What the model returns when longer than `dimension`: the vector is cut to `dimension` and
    /// normalised again here. Only for models trained for it (Matryoshka); unset is `dimension`.
    pub native: Option<usize>,
    /// The vectors are scaled to length 1.
    pub normalize: bool,
    /// Put before every query text, and before every document text.
    pub query_prefix: String,
    pub document_prefix: String,
    pub max_tokens: Option<u32>,
    /// Restricted labels the model may be shown, as for chat models.
    pub labels: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    models: BTreeMap<String, Info>,
    #[serde(default)]
    embed: BTreeMap<String, Embedding>,
}

fn parse(text: &str, what: &str) -> Result<File, String> {
    // The message names the file and the position, never the text (it may hold a key by mistake).
    toml::from_str::<File>(text).map_err(|e| format!("{what}: invalid ({})", e.message()))
}

/// The part after the last `/`, nothing from `:` on, `.` as `-`.
fn normalise(model: &str) -> String {
    let id = model.rsplit('/').next().unwrap_or(model);
    id.split(':').next().unwrap_or(id).replace('.', "-")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table(BTreeMap<String, Info>, BTreeMap<String, Embedding>);

impl Table {
    /// The shipped table.
    pub fn builtin() -> Self {
        // The shipped file is checked by a test; a broken one would only leave the table empty.
        static CACHE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
        CACHE
            .get_or_init(|| match parse(BUILTIN, "builtin models.toml") {
                Ok(f) => Self(f.models, f.embed),
                Err(_) => Self(BTreeMap::new(), BTreeMap::new()),
            })
            .clone()
    }

    /// Cached discovery metadata, overridden by the shipped table, overridden by `home/models.toml`.
    pub fn load(home: &Path) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        if let Ok(cache) = crate::db::list_model_cache(home) {
            for m in cache.into_values().flatten() {
                let attachments = if m.vision {
                    vec![
                        "image/png".into(),
                        "image/jpeg".into(),
                        "image/gif".into(),
                        "image/webp".into(),
                    ]
                } else {
                    Vec::new()
                };
                map.insert(
                    m.id,
                    Info {
                        window: m.context_window.unwrap_or(0),
                        max_output: m.max_output,
                        attachments,
                        ..Info::default()
                    },
                );
            }
        }
        let builtin = Self::builtin();
        map.extend(builtin.0);
        let mut t = Self(map, builtin.1);
        let path = home.join(FILE);
        match crate::tool::read_text(&path) {
            Ok(s) => {
                let f = parse(&s, &path.display().to_string())?;
                t.0.extend(f.models);
                t.1.extend(f.embed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {}", path.display(), e.kind())),
        }
        Ok(t)
    }

    /// The exact id first, then the id a router (OpenRouter) writes for the same model:
    /// `anthropic/claude-haiku-5.5:beta` finds `claude-haiku-5-5`.
    pub fn get(&self, model: &str) -> Option<&Info> {
        self.0.get(model).or_else(|| self.0.get(&normalise(model)))
    }

    /// The model's constraints; the conservative defaults for one that is not listed.
    pub fn info(&self, model: &str) -> Info {
        self.get(model).cloned().unwrap_or_default()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// An embedding model's row, by its exact id: no guessing for vector spaces.
    pub fn embedding(&self, model: &str) -> Option<&Embedding> {
        self.1.get(model)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn builtin_parses_and_finds_by_exact_id() {
        let t = Table::builtin();
        assert!(t.get("claude-sonnet-5-5").is_some());
        // No substring guessing: a name that merely contains a listed id is unknown.
        assert!(t.get("claude-sonnet-5-5-mini").is_none());
        assert!(t.get("my-deepseek-v4-flash").is_none());
        // A router's id finds the row by its normalised form.
        assert_eq!(
            t.get("anthropic/claude-haiku-5.5"),
            t.get("claude-haiku-5-5")
        );
        assert!(t.get("anthropic/claude-haiku-5.5:beta").is_some());
        assert!(t.get("x/claude-haiku-5-5/").is_none());
        let unknown = t.info("not-listed");
        assert_eq!(unknown, Info::default());
        assert!(!unknown.caps(Format::Chat).forced_choice);
    }

    #[test]
    fn caps_take_format_facts_from_the_format() {
        let t = Table::builtin();
        let ds = t.info("deepseek-v4-flash");
        assert!(ds.caps(Format::Chat).reasoning_content);
        assert!(!ds.caps(Format::Chat).prompt_cache_key);
        assert!(!ds.caps(Format::Anthropic).parallel_param);
        assert!(ds.caps(Format::Responses).prompt_cache_key);
        let sonnet = t.info("claude-sonnet-5-5");
        assert!(!sonnet.caps(Format::Anthropic).forced_choice);
        assert!(sonnet.caps(Format::Anthropic).can_disable_thinking);
        assert!(
            !t.info("claude-opus-5-5")
                .caps(Format::Anthropic)
                .can_disable_thinking
        );
    }

    #[test]
    fn home_file_adds_and_replaces() {
        let dir = std::env::temp_dir().join(format!("log10-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(FILE),
            "[models.\"claude-sonnet-5-5\"]\nwindow = 5\n[models.mine]\nforced_choice = true\n",
        )
        .unwrap();
        let t = Table::load(&dir).unwrap();
        assert_eq!(t.info("claude-sonnet-5-5").window, 5);
        assert!(t.info("mine").caps(Format::Chat).forced_choice);
        // A missing home file adds nothing; a broken one is an error naming the file.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(Table::load(&empty).unwrap(), Table::builtin());
        std::fs::write(empty.join(FILE), "not toml {{").unwrap();
        let e = Table::load(&empty).unwrap_err();
        assert!(e.contains("models.toml") && !e.contains("not toml"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
