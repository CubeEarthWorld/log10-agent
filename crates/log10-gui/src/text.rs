//! Shared user-facing labels and the existing bilingual catalog.
pub(crate) use crate::compat::labels::*;

/// Display-only names; stored titles and full accessible names remain unchanged.
pub(crate) fn distinct_titles(titles: &[String], limit: usize) -> Vec<String> {
    let clip = |text: &str, max: usize| {
        let chars: Vec<_> = text.chars().collect();
        if chars.len() <= max {
            text.to_owned()
        } else {
            format!(
                "{}…",
                chars[..max.saturating_sub(1)].iter().collect::<String>()
            )
        }
    };
    // Repeats are judged on what is shown (first line, clipped), not on the stored title.
    let shown: Vec<String> = titles
        .iter()
        .map(|title| clip(title.lines().next().unwrap_or("").trim(), limit))
        .collect();
    titles
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let text = title.lines().next().unwrap_or("").trim();
            let repeated = shown.iter().filter(|other| **other == shown[i]).count() > 1;
            if repeated {
                let rank = shown[..=i]
                    .iter()
                    .filter(|other| **other == shown[i])
                    .count();
                let prefix = format!("{rank}·");
                format!(
                    "{prefix}{}",
                    clip(text, limit.saturating_sub(prefix.chars().count()))
                )
            } else {
                clip(text, limit)
            }
        })
        .collect()
}
#[cfg(test)]
mod redesign_tests {
    #[test]
    fn display_names_are_short_distinct_and_preserve_unicode() {
        let titles = vec![
            "GUI redesign first".into(),
            "GUI redesign second".into(),
            "日本語の確認".into(),
            "日本語の確認".into(),
        ];
        let names = super::distinct_titles(&titles, 24);
        assert_eq!(&names[..2], &["GUI redesign first", "GUI redesign second"]);
        assert!(names[2].starts_with("1·日") && names[3].starts_with("2·日"));
        assert!(names.iter().all(|name| name.chars().count() <= 24));
        assert_eq!(
            super::distinct_titles(&["abcdefghijk".into()], 6)[0],
            "abcde…"
        );
        let same_line = super::distinct_titles(&["a\nx".into(), "a\ny".into()], 24);
        assert_eq!(same_line, ["1·a", "2·a"]);
    }
}
