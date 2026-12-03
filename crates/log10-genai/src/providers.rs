//! The built-in connections (extensions §5.3): the one list every front shows and the CLI falls
//! back on. A person's own connections, and any change to these, live in `home/providers.toml`.

/// A connection log10 knows without being told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// The connection name, as in `providers.toml`.
    pub name: &'static str,
    /// What a person sees ("OpenCode Go", not "opencode-go").
    pub label: &'static str,
    /// genai's adapter: `openai` (chat completions), `openai_resp` (Responses) or `anthropic`.
    pub adapter: &'static str,
    pub base_url: &'static str,
    /// The environment variable that holds its key when none is stored; empty for a local
    /// server that takes none.
    pub env: &'static str,
}

const fn b(
    name: &'static str,
    label: &'static str,
    adapter: &'static str,
    base_url: &'static str,
    env: &'static str,
) -> Builtin {
    Builtin {
        name,
        label,
        adapter,
        base_url,
        env,
    }
}

pub const BUILTINS: &[Builtin] = &[
    b(
        "anthropic",
        "Anthropic",
        "anthropic",
        "https://api.anthropic.com/v1",
        "ANTHROPIC_API_KEY",
    ),
    b(
        "openai",
        "OpenAI",
        "openai_resp",
        "https://api.openai.com/v1",
        "OPENAI_API_KEY",
    ),
    b(
        "gemini",
        "Google Gemini",
        "openai",
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "GEMINI_API_KEY",
    ),
    b(
        "openrouter",
        "OpenRouter",
        "openai",
        "https://openrouter.ai/api/v1",
        "OPENROUTER_API_KEY",
    ),
    b(
        "opencode",
        "OpenCode Zen",
        "openai",
        "https://opencode.ai/zen/v1",
        "OPENCODE_API_KEY",
    ),
    b(
        "opencode-go",
        "OpenCode Go",
        "openai",
        // opencode.ai/docs/go (2026-12-02): Go is served under /inference/go; this is its
        // OpenAI Chat Completions base.
        "https://opencode.ai/inference/go/openai/v1",
        "OPENCODE_API_KEY",
    ),
    b(
        "deepseek",
        "DeepSeek",
        "openai",
        "https://api.deepseek.com/v1",
        "DEEPSEEK_API_KEY",
    ),
    b(
        "groq",
        "Groq",
        "openai",
        "https://api.groq.com/openai/v1",
        "GROQ_API_KEY",
    ),
    b(
        "xai",
        "xAI (Grok)",
        "openai",
        "https://api.x.ai/v1",
        "XAI_API_KEY",
    ),
    b(
        "mistral",
        "Mistral",
        "openai",
        "https://api.mistral.ai/v1",
        "MISTRAL_API_KEY",
    ),
    b(
        "together",
        "Together AI",
        "openai",
        "https://api.together.xyz/v1",
        "TOGETHER_API_KEY",
    ),
    b(
        "fireworks",
        "Fireworks AI",
        "openai",
        "https://api.fireworks.ai/inference/v1",
        "FIREWORKS_API_KEY",
    ),
    b(
        "perplexity",
        "Perplexity",
        "openai",
        "https://api.perplexity.ai",
        "PERPLEXITY_API_KEY",
    ),
    b(
        "ollama",
        "Ollama (Local)",
        "openai",
        "http://localhost:11434/v1",
        "",
    ),
    b(
        "lmstudio",
        "LM Studio (Local)",
        "openai",
        "http://localhost:1234/v1",
        "",
    ),
];

/// The built-in connection called `name`.
pub fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

/// The connection a `LOG10_PROVIDER` word names: `anthropic`, `openai-chat` or
/// `openai-responses` (OpenAI's endpoint in either of its two shapes).
pub fn kind(word: &str) -> Option<Builtin> {
    let openai = builtin("openai").copied()?;
    match word {
        "anthropic" => builtin("anthropic").copied(),
        "openai-responses" => Some(openai),
        "openai-chat" => Some(Builtin {
            adapter: "openai",
            ..openai
        }),
        _ => None,
    }
}

/// A built-in connection as a `providers.toml` row: its key read from its variable, or none.
#[cfg(feature = "host")]
pub fn connection(b: &Builtin) -> log10_host::config::Connection {
    log10_host::config::Connection {
        adapter: b.adapter.into(),
        base_url: b.base_url.into(),
        key: if b.env.is_empty() {
            log10_host::config::NO_KEY.into()
        } else {
            format!("env:{}", b.env)
        },
        models: Vec::new(),
        enabled: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_the_cli_words_resolve() {
        let mut names: Vec<_> = BUILTINS.iter().map(|b| b.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BUILTINS.len());
        assert!(BUILTINS.iter().all(|b| !b.name.contains('/')
            && ["openai", "openai_resp", "anthropic"].contains(&b.adapter)));
        assert_eq!(kind("openai-chat").map(|b| b.adapter), Some("openai"));
        assert_eq!(
            kind("openai-responses").map(|b| b.adapter),
            Some("openai_resp")
        );
        assert_eq!(kind("anthropic").map(|b| b.env), Some("ANTHROPIC_API_KEY"));
        assert!(kind("gemini").is_none());
    }
}
