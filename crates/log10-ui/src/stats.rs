//! How the `Stats` topic reads on screen. Pure: the numbers are the Host's (no reducer here),
//! this only words them. An unknown cost is "—", never "$0".
use log10_proto::{Spent, Usage};

/// Micro-USD as dollars; `None` (no price known) as "—".
pub(crate) fn money(micros: Option<u64>) -> String {
    match micros {
        None => "—".into(),
        Some(m) if m < 10_000 => format!("${:.4}", m as f64 / 1e6),
        Some(m) => format!("${:.2}", m as f64 / 1e6),
    }
}

/// A token count, short: 950, 12.3k, 4.5M.
pub(crate) fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// The share of the prompt read from the cache: cache reads over all prompt tokens (`input`
/// counts only the uncached part). `None` before any prompt.
pub(crate) fn hit_rate(u: &Usage) -> Option<String> {
    let prompt = u.input.saturating_add(u.cache_read);
    (prompt > 0).then(|| format!("{:.0}%", u.cache_read as f64 * 100.0 / prompt as f64))
}

/// Milliseconds as `1:05` (minutes) or `12.3s`; `None` as "—".
pub(crate) fn duration(ms: Option<u64>) -> String {
    match ms {
        None => "—".into(),
        Some(ms) if ms < 60_000 => format!("{:.1}s", ms as f64 / 1e3),
        Some(ms) => format!("{}:{:02}", ms / 60_000, (ms / 1_000) % 60),
    }
}

/// The panel's lines for one `Spent`: the screen text (a key for `t`) and its value.
pub(crate) fn rows(s: &Spent) -> Vec<(&'static str, String)> {
    let u = &s.usage;
    vec![
        ("費用", money(s.cost_micros)),
        ("入力", tokens(u.input)),
        ("出力", tokens(u.output)),
        ("推論", tokens(u.reasoning)),
        ("キャッシュ読み", tokens(u.cache_read)),
        ("キャッシュ率", hit_rate(u).unwrap_or_else(|| "—".into())),
        ("往復", s.rounds.to_string()),
        ("モデルの待ち時間", duration(s.model_ms)),
        ("経過", duration(s.elapsed_ms)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_truthfully() {
        assert_eq!(money(None), "—");
        assert_eq!(money(Some(0)), "$0.0000");
        assert_eq!(money(Some(1_120)), "$0.0011");
        assert_eq!(money(Some(12_345_678)), "$12.35");
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(12_345), "12.3k");
        assert_eq!(tokens(4_500_000), "4.5M");
        let u = Usage {
            input: 250,
            cache_read: 750,
            ..Usage::default()
        };
        assert_eq!(hit_rate(&u).as_deref(), Some("75%"));
        assert_eq!(hit_rate(&Usage::default()), None);
        assert_eq!(duration(Some(12_300)), "12.3s");
        assert_eq!(duration(Some(65_000)), "1:05");
        assert_eq!(duration(None), "—");
        let mut sp = Spent::new(log10_proto::SessionId("s".into()));
        sp.usage = Usage {
            input: 250,
            output: 5,
            cache_read: 750,
            ..Usage::default()
        };
        sp.rounds = 2;
        sp.cost_micros = None;
        sp.elapsed_ms = Some(65_000);
        let r = rows(&sp);
        assert_eq!(r[0], ("費用", "—".to_owned()));
        assert_eq!(r[5], ("キャッシュ率", "75%".to_owned()));
        assert_eq!(
            (r[6].1.as_str(), r[7].1.as_str(), r[8].1.as_str()),
            ("2", "—", "1:05")
        );
    }
}
