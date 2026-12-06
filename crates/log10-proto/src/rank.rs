//! The one tool ranking: the model's `tool_search` (Host catalog) and both screens' `/` lists use
//! this function, so a person sees tools in the order the model would find them (ui.md §2).
//! Pure, no dependencies: it runs in the Host and in the wasm screen alike.

use std::collections::{BTreeMap, HashMap};

const K1: f64 = 1.2;
const B: f64 = 0.75;
const NAME_W: f64 = 3.0;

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

fn edit_distance<T: PartialEq>(a: impl Iterator<Item = T>, b: &[T]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.enumerate() {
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

pub fn distance(a: &str, b: &str) -> usize {
    if a.is_ascii() && b.is_ascii() {
        edit_distance(a.bytes(), b.as_bytes())
    } else {
        let b: Vec<char> = b.chars().collect();
        edit_distance(a.chars(), &b)
    }
}

fn bm25(n: f64, tf: usize, field_len: usize, avg_len: f64, df: usize) -> f64 {
    if tf == 0 {
        return 0.0;
    }
    let tf = tf as f64;
    let idf = (1.0 + (n - df as f64 + 0.5) / (df as f64 + 0.5)).ln();
    idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * field_len as f64 / avg_len))
}

fn fuzzy<'a>(
    q: &str,
    limit: usize,
    count: usize,
    mut dist_of: impl FnMut(&str, usize) -> usize,
    name: impl Fn(usize) -> &'a str,
) -> Ranked {
    // shortcut: the query is capped at 64 chars so the distance stays cheap on huge inputs.
    let ql: String = q.to_lowercase().chars().take(64).collect();
    let max = (ql.chars().count() / 3).max(2);
    let mut near: Vec<(usize, usize)> = (0..count)
        .map(|i| (dist_of(&ql, i), i))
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

/// BM25: name words weigh 3×, description words 1×; an exact (full or short) name ranks first;
/// ties break by name. No hit → names within edit distance.
pub fn rank(docs: &[Doc<'_>], query: &str, limit: usize) -> Ranked {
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
    let mut count_field = |text: &str,
                           tf: &mut [usize],
                           df: &mut [usize],
                           lens: &mut [usize],
                           total: &mut usize,
                           i: usize,
                           base: usize| {
        let mut len = 0usize;
        for_each_token(text, &mut buf, |w| {
            len += 1;
            if let Some(t) = qt.iter().position(|q| q == w)
                && let Some(c) = tf.get_mut(base + t)
            {
                if *c == 0
                    && let Some(d) = df.get_mut(t)
                {
                    *d += 1;
                }
                *c += 1;
            }
        });
        if let Some(slot) = lens.get_mut(i) {
            *slot = len;
        }
        *total += len;
    };
    for (i, d) in docs.iter().enumerate() {
        let base = i * k;
        count_field(
            d.name,
            &mut tf_name,
            &mut df_name,
            &mut name_lens,
            &mut total_name,
            i,
            base,
        );
        count_field(
            d.description,
            &mut tf_desc,
            &mut df_desc,
            &mut desc_lens,
            &mut total_desc,
            i,
            base,
        );
    }
    let n = m as f64;
    let avg = |total: usize| (total as f64 / n.max(1.0)).max(1.0);
    let avg_name = avg(total_name);
    let avg_desc = avg(total_desc);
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
                acc + NAME_W * bm25(n, tn, nl, avg_name, dn) + bm25(n, td, dl, avg_desc, dd)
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
    fuzzy(
        q,
        limit,
        docs.len(),
        |ql, i| {
            docs.get(i).map_or(usize::MAX, |d| {
                distance(ql, &d.short.to_lowercase()).min(distance(ql, &d.name.to_lowercase()))
            })
        },
        name,
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Postings {
    name: Vec<(usize, usize)>,
    desc: Vec<(usize, usize)>,
}

/// Pre-tokenized inverted BM25 index over a fixed set of [`Doc`]s; matches [`rank`] identically
/// without re-tokenizing the corpus on every search.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Index {
    names: Vec<String>,
    names_lower: Vec<String>,
    shorts_lower: Vec<String>,
    name_lens: Vec<usize>,
    desc_lens: Vec<usize>,
    avg_name: f64,
    avg_desc: f64,
    postings: BTreeMap<String, Postings>,
}

impl Index {
    pub fn new(docs: &[Doc<'_>]) -> Self {
        let m = docs.len();
        let mut names = Vec::with_capacity(m);
        let mut names_lower = Vec::with_capacity(m);
        let mut shorts_lower = Vec::with_capacity(m);
        let mut name_lens = Vec::with_capacity(m);
        let mut desc_lens = Vec::with_capacity(m);
        let mut postings: BTreeMap<String, Postings> = BTreeMap::new();
        let mut total_name = 0usize;
        let mut total_desc = 0usize;
        let mut buf = String::new();
        let mut index_field =
            |text: &str, i: usize, pick: fn(&mut Postings) -> &mut Vec<(usize, usize)>| -> usize {
                let mut len = 0usize;
                for_each_token(text, &mut buf, |w| {
                    len += 1;
                    let entry = if let Some(p) = postings.get_mut(w) {
                        p
                    } else {
                        postings.entry(w.to_owned()).or_default()
                    };
                    let list = pick(entry);
                    if let Some(last) = list.last_mut()
                        && last.0 == i
                    {
                        last.1 += 1;
                    } else {
                        list.push((i, 1));
                    }
                });
                len
            };
        for (i, d) in docs.iter().enumerate() {
            names.push(d.name.to_owned());
            names_lower.push(d.name.to_lowercase());
            shorts_lower.push(d.short.to_lowercase());
            let nl = index_field(d.name, i, |p| &mut p.name);
            name_lens.push(nl);
            total_name += nl;
            let dl = index_field(d.description, i, |p| &mut p.desc);
            desc_lens.push(dl);
            total_desc += dl;
        }
        let n = m as f64;
        let avg = |total: usize| (total as f64 / n.max(1.0)).max(1.0);
        Self {
            names,
            names_lower,
            shorts_lower,
            name_lens,
            desc_lens,
            avg_name: avg(total_name),
            avg_desc: avg(total_desc),
            postings,
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Ranked {
        let q = query.trim();
        let n = self.names.len() as f64;
        let mut qt = tokens(q);
        qt.sort();
        qt.dedup();
        let mut scores: HashMap<usize, f64> = HashMap::new();
        for (i, (nl, sl)) in self.names_lower.iter().zip(&self.shorts_lower).enumerate() {
            if nl.eq_ignore_ascii_case(q) || sl.eq_ignore_ascii_case(q) {
                scores.insert(i, f64::INFINITY);
            }
        }
        for tok in &qt {
            let Some(p) = self.postings.get(tok.as_str()) else {
                continue;
            };
            let dn = p.name.len();
            for &(i, tf) in &p.name {
                let nl = self.name_lens.get(i).copied().unwrap_or(0);
                let s = NAME_W * bm25(n, tf, nl, self.avg_name, dn);
                *scores.entry(i).or_insert(0.0) += s;
            }
            let dd = p.desc.len();
            for &(i, tf) in &p.desc {
                let dl = self.desc_lens.get(i).copied().unwrap_or(0);
                let s = bm25(n, tf, dl, self.avg_desc, dd);
                *scores.entry(i).or_insert(0.0) += s;
            }
        }
        let mut scored: Vec<(f64, usize)> = scores
            .into_iter()
            .filter(|(_, s)| *s > 0.0)
            .map(|(i, s)| (s, i))
            .collect();
        let name = |i: usize| self.names.get(i).map_or("", String::as_str);
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| name(a.1).cmp(name(b.1))));
        if !scored.is_empty() {
            return Ranked {
                hits: scored.into_iter().take(limit).map(|(_, i)| i).collect(),
                suggested: false,
                corrected: false,
            };
        }
        fuzzy(
            q,
            limit,
            self.names.len(),
            |ql, i| match (self.shorts_lower.get(i), self.names_lower.get(i)) {
                (Some(sl), Some(nl)) => distance(ql, sl).min(distance(ql, nl)),
                _ => usize::MAX,
            },
            name,
        )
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

    #[test]
    fn prebuilt_index_matches_rank_identically() {
        let corpus: Vec<(String, String)> = (0..60)
            .map(|i| {
                (
                    format!("mcp__srv{}__tool_action_{}", i % 7, i),
                    format!("performs operation {} on resource {}", i % 11, i % 5),
                )
            })
            .collect();
        let docs: Vec<Doc<'_>> = corpus
            .iter()
            .map(|(n, d)| Doc {
                name: n.as_str(),
                short: n.rsplit("__").next().unwrap_or(n.as_str()),
                description: d.as_str(),
            })
            .collect();
        let idx = Index::new(&docs);
        for q in [
            "tool_action_12",
            "mcp__srv3__tool_action_10",
            "operation 4 resource 2",
            "srv5 action",
            "tool_actoin_12",
            "zzzz_no_match_at_all",
            "",
        ] {
            for limit in [0, 1, 5, 20] {
                assert_eq!(
                    idx.search(q, limit),
                    rank(&docs, q, limit),
                    "q={q} limit={limit}"
                );
            }
        }
    }
}
