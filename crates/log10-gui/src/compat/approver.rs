//! The approval card facts and their one presentation (vendored from the legacy
//! `log10_cli::host::approver`). G2 fills `Card` from `log10_proto::AttentionItem`.
use serde::{Deserialize, Serialize};
/// The plain-language facts of one screen, derived once here from the signed screen so that the
/// inline card (like the terminal and the native window) never recomputes a rule. Every string is
/// already sanitized by Core; the card only arranges them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// `exec`, `net`, `land`, `path` or `admin`.
    pub kind: String,
    /// `ask` or `confirm` (the only strengths that reach a person).
    pub strength: String,
    /// The one most informative value (command, host, target, path or operation).
    pub subject: String,
    /// Every fact row except the session-pattern candidates.
    pub rows: Vec<(String, String)>,
    pub private: bool,
    pub external: bool,
    pub origins: Vec<String>,
    pub matches: usize,
    /// Core's fixed notice ids (`Notice`), never requester text.
    pub notices: Vec<String>,
    /// The whole content must be read before an allowing answer.
    pub full_view: bool,
    /// How many actions share this card (several same-kind requests of one model turn); 0 for a single request.
    #[serde(default)]
    pub group: usize,
    /// The background session that asked; `None` for the active one.
    #[serde(default)]
    pub session: Option<String>,
}
/// The active review action never submits an approval answer.
pub fn presentation_review_action(lang: super::labels::Lang) -> &'static str {
    super::labels::t(
        lang,
        super::labels::Msg {
            ja: "全文を確認",
            en: "Review full text",
            args: &[],
        },
    )
}
/// Display only: both interfaces use the same sentence, destination and private badge.
pub fn presentation(
    card: &Card,
    lang: super::labels::Lang,
) -> (String, Option<String>, Option<String>) {
    use super::labels as l;
    let sentence = if card.group > 1 {
        l::tf(lang, l::ASK_GROUP, &[("n", &card.group.to_string())])
    } else {
        match card.kind.as_str() {
            "net" => l::t(lang, l::ASK_CONNECTION).into(),
            "admin" => l::t(lang, l::ASK_ADMIN).into(),
            "register" => l::t(lang, l::ASK_REGISTER).into(),
            kind => l::tf(
                lang,
                match kind {
                    "exec" => l::ASK_EXEC,
                    "land" => l::ASK_LAND,
                    "path" => l::ASK_PATH,
                    _ => l::ASK_ACTION,
                },
                &[("subject", &l::short_title(&card.subject))],
            ),
        }
    };
    let destination = (card.kind == "net")
        .then(|| {
            card.rows
                .iter()
                .find(|(k, _)| k == "url")
                .or_else(|| {
                    card.rows
                        .iter()
                        .find(|(k, _)| k == "host" || k == "destination")
                })
                .map(|(k, v)| l::fact(lang, k, v))
        })
        .flatten();
    // Only a background session is named; the person already knows the active one.
    let sentence = match &card.session {
        Some(name) => format!(
            "{} / {sentence}",
            l::tf(lang, l::SESSION, &[("name", name)])
        ),
        None => sentence,
    };
    (
        sentence,
        destination,
        card.private.then(|| l::t(lang, l::PRIVATE).into()),
    )
}
/// The card is localized; Details retains Core's facts, labels and domain evidence verbatim.
fn presentation_facts_title(title: &str) -> bool {
    title.starts_with("Facts")
        || title.starts_with("Action ") && (title.ends_with(" — Facts") || title.ends_with(": "))
}
pub fn presentation_page(lang: super::labels::Lang, title: &str, text: &str) -> (String, String) {
    use super::labels as l;
    if !title.is_empty() && !presentation_facts_title(title) {
        let title = title.strip_prefix("Content: ").unwrap_or(title);
        return (
            if title == "outgoing" {
                l::t(lang, l::OUTGOING).into()
            } else if title == "Review facts" {
                l::t(lang, l::DETAILS).into()
            } else {
                title.to_owned()
            },
            text.to_owned(),
        );
    }
    (l::t(lang, l::DETAILS).into(), text.to_owned())
}
