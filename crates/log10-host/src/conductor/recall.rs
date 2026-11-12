//! `recall`'s search: which passages of the past a query finds. Pure. What may be found is
//! decided here too: the texts of a log, and not a reply that was withheld from the next episode.

use super::*;
use log10_kernel::brief::cut;

/// How much of one past passage `recall` weighs.
const PASSAGE_MAX: usize = 2 * 1024;

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn text_of(e: &Entry) -> Option<&str> {
    match e {
        Entry::User { text } | Entry::Observation { text, .. } | Entry::Summary { text } => {
            Some(text)
        }
        Entry::Assistant { text, .. } if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// What `recall` may find in a log: its texts, cut to `PASSAGE_MAX`. The leader's own reply that
/// was written after tainted content (a taint entry follows it) is not found: it was withheld
/// from the next episode, and searching it would bring it back.
pub(super) fn passages(es: &[Entry]) -> Vec<String> {
    let tainted_reply = |i: usize, e: &Entry| {
        let next = es.get(i + 1);
        matches!(e, Entry::Assistant { .. })
            && matches!(next, Some(Entry::Admin(Admin::Taint(t))) if *t != Taint::default())
    };
    let kept = es.iter().enumerate().filter(|(i, e)| !tainted_reply(*i, e));
    let texts = kept.filter_map(|(_, e)| text_of(e));
    texts.map(|t| cut(t, PASSAGE_MAX).to_owned()).collect()
}

/// The best `top` passages of `logs` (source, passages) for `query`, best first. Scored like BM25
/// without length normalisation: each query word counts by how rare it is among the passages;
/// the whole query as a substring counts most (it also finds text without spaces).
/// Returns (source index, passage).
pub(super) fn search<'a>(
    logs: &'a [(String, Vec<String>)],
    query: &str,
    top: usize,
) -> Vec<(usize, &'a str)> {
    let q = words(query);
    let whole = query.trim().to_lowercase();
    let passages: Vec<(usize, &str, Vec<String>)> = logs
        .iter()
        .enumerate()
        .flat_map(|(i, (_, ps))| ps.iter().map(move |t| (i, t.as_str())))
        .map(|(i, t)| (i, t, words(t)))
        .collect();
    let mut df: HashMap<&str, usize> = HashMap::new();
    for w in &q {
        let n = passages.iter().filter(|p| p.2.contains(w)).count();
        df.insert(w.as_str(), n);
    }
    let n = passages.len() as f64;
    let mut scored: Vec<(f64, usize, usize, &str)> = passages
        .iter()
        .enumerate()
        .filter_map(|(k, (i, t, ws))| {
            let mut score: f64 = q
                .iter()
                .filter(|w| ws.contains(w))
                .map(|w| (1.0 + n / df.get(w.as_str()).copied().unwrap_or(1).max(1) as f64).ln())
                .sum();
            if !whole.is_empty() && t.to_lowercase().contains(&whole) {
                score += 10.0;
            }
            (score > 0.0).then_some((score, k, *i, *t))
        })
        .collect();
    // Later passages first among equals.
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    scored
        .into_iter()
        .take(top)
        .map(|(_, _, i, t)| (i, t))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(t: &str) -> Entry {
        Entry::User { text: t.into() }
    }

    #[test]
    fn search_ranks_rare_words_and_finds_substrings() {
        let logs = vec![
            (
                "a".to_owned(),
                passages(&[user("migrate the billing database"), user("the the the")]),
            ),
            (
                "b".to_owned(),
                passages(&[user("rename the helper"), user("請求書の移行を行う")]),
            ),
        ];
        let hit = |q| search(&logs, q, 1).first().map(|h| (h.0, h.1));
        assert_eq!(hit("billing"), Some((0, "migrate the billing database")));
        assert_eq!(hit("移行"), Some((1, "請求書の移行を行う")));
        assert_eq!(hit("zzz"), None);
    }

    #[test]
    fn a_reply_followed_by_a_taint_entry_is_not_found() {
        let reply = |t: &str| Entry::Assistant {
            text: t.into(),
            reasoning: vec![],
            calls: vec![],
            usage: Default::default(),
            model: "m".into(),
        };
        let taint = Entry::Admin(Admin::Taint(Taint {
            private: true,
            external: false,
        }));
        let es = [user("q"), reply("SECRET"), taint, user("q2"), reply("fine")];
        assert_eq!(passages(&es), ["q", "q2", "fine"]);
    }
}
