//! The one tool ranking: the model's `tool_search` (Host catalog) and both screens' `/` lists use
//! this function, so a person sees tools in the order the model would find them (ui.md §2).
//! Pure, no dependencies: it runs in the Host and in the wasm screen alike.

/// One searchable tool.
#[derive(Debug, Clone, Copy)]
pub struct Doc<'a> {
    pub name: &'a str,
    /// The name without its server prefix (`mcp__srv__read` → `read`); else the name.
    pub short: &'a str,
    pub description: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    /// Indices into the docs, best first.
    pub hits: Vec<usize>,
    /// No word matched: `hits` are the nearest names by edit distance.
    pub suggested: bool,
    /// No word matched but one name was clearly meant: `hits` is that one.
    pub corrected: bool,
}

fn for_each_token(s: &str, cur: &mut String, mut f: impl FnMut(&str)) {
    cur.clear();
    let mut prev_lower = false;
    for ch in s.chars() {
        if (!ch.is_alphanumeric() || (prev_lower && ch.is_uppercase())) && !cur.is_empty() {
            f(cur.as_str());
            cur.clear();
        }
        if ch.is_alphanumeric() {
            cur.extend(ch.to_lowercase());
        }
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
    }
    if !cur.is_empty() {
        f(cur.as_str());
    }
}

/// Lower-case words, split at non-alphanumerics and at lower→upper case changes.
pub fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for_each_token(s, &mut cur, |w| out.push(w.to_owned()));
    out
}

pub fn distance(a: &str, b: &str) -> usize {
    if a.is_ascii() && b.is_ascii() {
        let (ab, bb) = (a.as_bytes(), b.as_bytes());
        let mut row: Vec<usize> = (0..=bb.len()).collect();
        for (i, &ca) in ab.iter().enumerate() {
            let mut prev = row.first().copied().unwrap_or(0);
            if let Some(f) = row.first_mut() {
                *f = i + 1;
            }
            for (j, &cb) in bb.iter().enumerate() {
                let (Some(&up), Some(&left)) = (row.get(j + 1), row.get(j)) else {
                    break;
                };
                let v = (prev + usize::from(ca != cb)).min(up + 1).min(left + 1);
                prev = up;
                if let Some(x) = row.get_mut(j + 1) {
                    *x = v;
                }
            }
        }
        return row.last().copied().unwrap_or(0);
    }
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row.first().copied().unwrap_or(0);
        if let Some(f) = row.first_mut() {
            *f = i + 1;
        }
        for (j, cb) in b.iter().enumerate() {
            let (Some(&up), Some(&left)) = (row.get(j + 1), row.get(j)) else {
                break;
            };
            let v = (prev + usize::from(ca != *cb)).min(up + 1).min(left + 1);
            prev = up;
            if let Some(x) = row.get_mut(j + 1) {
                *x = v;
            }
        }
    }
    row.last().copied().unwrap_or(0)
}

/// BM25: name words weigh 3×, description words 1×; an exact (full or short) name ranks first;
/// ties break by name. No hit → names within edit distance.
pub fn rank(docs: &[Doc<'_>], query: &str, limit: usize) -> Ranked {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    const NAME_W: f64 = 3.0;
    let q = query.trim();
    let mut qt = tokens(q);
    qt.sort();
    qt.dedup();
    let k = qt.len();
    let m = docs.len();
    let mut name_lens = vec![0usize; m];
    let mut desc_lens = vec![0usize; m];
    let mut tf_name = vec![0usize; m * k];
    let mut tf_desc = vec![0usize; m * k];
    let mut df_name = vec![0usize; k];
    let mut df_desc = vec![0usize; k];
    let mut buf = String::new();
    let mut total_name = 0usize;
    let mut total_desc = 0usize;
    for (i, d) in docs.iter().enumerate() {
        let base = i * k;
        let mut nl = 0usize;
        for_each_token(d.name, &mut buf, |w| {
            nl += 1;
            if let Some(t) = qt.iter().position(|q| q == w)
                && let Some(c) = tf_name.get_mut(base + t)
            {
                if *c == 0
                    && let Some(df) = df_name.get_mut(t)
                {
                    *df += 1;
                }
                *c += 1;
            }
        });
        if let Some(slot) = name_lens.get_mut(i) {
            *slot = nl;
        }
        total_name += nl;
        let mut dl = 0usize;
        for_each_token(d.description, &mut buf, |w| {
            dl += 1;
            if let Some(t) = qt.iter().position(|q| q == w)
                && let Some(c) = tf_desc.get_mut(base + t)
            {
                if *c == 0
                    && let Some(df) = df_desc.get_mut(t)
                {
                    *df += 1;
                }
                *c += 1;
            }
        });
        if let Some(slot) = desc_lens.get_mut(i) {
            *slot = dl;
        }
        total_desc += dl;
    }
    let n = m as f64;
    let avg = |total: usize| (total as f64 / n.max(1.0)).max(1.0);
    let avg_name = avg(total_name);
    let avg_desc = avg(total_desc);
    let bm25 = |tf: usize, field_len: usize, avg_len: f64, df: usize| {
        if tf == 0 {
            return 0.0;
        }
        let tf = tf as f64;
        let idf = (1.0 + (n - df as f64 + 0.5) / (df as f64 + 0.5)).ln();
        idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * field_len as f64 / avg_len))
    };
    let mut scored: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            if d.name.eq_ignore_ascii_case(q) || d.short.eq_ignore_ascii_case(q) {
                return (f64::INFINITY, i);
            }
            let base = i * k;
            let nl = name_lens.get(i).copied().unwrap_or(0);
            let dl = desc_lens.get(i).copied().unwrap_or(0);
            let s = (0..k).fold(0.0, |acc, t| {
                let tn = tf_name.get(base + t).copied().unwrap_or(0);
                let td = tf_desc.get(base + t).copied().unwrap_or(0);
                let dn = df_name.get(t).copied().unwrap_or(0);
                let dd = df_desc.get(t).copied().unwrap_or(0);
                acc + NAME_W * bm25(tn, nl, avg_name, dn) + bm25(td, dl, avg_desc, dd)
            });
            (s, i)
        })
        .filter(|(s, _)| *s > 0.0)
        .collect();
    let name = |i: usize| docs.get(i).map_or("", |d| d.name);
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| name(a.1).cmp(name(b.1))));
    if !scored.is_empty() {
        return Ranked {
            hits: scored.into_iter().take(limit).map(|(_, i)| i).collect(),
            suggested: false,
            corrected: false,
        };
    }
    // shortcut: the query is capped at 64 chars so the distance stays cheap on huge inputs.
    let ql: String = q.to_lowercase().chars().take(64).collect();
    let max = (ql.chars().count() / 3).max(2);
    let mut near: Vec<(usize, usize)> = docs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let dist =
                distance(&ql, &d.short.to_lowercase()).min(distance(&ql, &d.name.to_lowercase()));
            (dist, i)
        })
        .filter(|(d, _)| *d <= max)
        .collect();
    near.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| name(a.1).cmp(name(b.1))));
    // One clear candidate is meant: the caller may load it at once.
    let clear = near.len() == 1 || near.first().is_some_and(|(x, _)| *x <= 1);
    match near.first() {
        Some((_, i)) if clear && limit > 0 => Ranked {
            hits: vec![*i],
            suggested: false,
            corrected: true,
        },
        _ => Ranked {
            hits: near.into_iter().take(limit).map(|(_, i)| i).collect(),
            suggested: true,
            corrected: false,
        },
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn doc<'a>(name: &'a str, description: &'a str) -> Doc<'a> {
        Doc {
            name,
            short: name,
            description,
        }
    }

    #[test]
    fn names_outrank_descriptions_and_an_exact_name_comes_first() {
        let docs = [
            doc("grep", "search file contents"),
            doc("search_web", "find pages"),
            doc("search", "the exact one"),
        ];
        assert_eq!(rank(&docs, "search", 5).hits[0], 2);
        assert_eq!(rank(&docs, "search", 5).hits[1], 1);
        let r = rank(&docs, "serach", 5);
        assert!(r.corrected || r.suggested);
        assert!(r.hits.contains(&2));
        assert!(rank(&[], "x", 5).hits.is_empty());
    }
}
