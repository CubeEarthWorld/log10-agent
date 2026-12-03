//! Vector spaces (extensions §5.2), without the Host: what names a space, and the checks every
//! answer goes through before its vectors are used.

/// Everything that decides which space a vector lives in. Change any field and the digest
/// changes, so vectors of different spaces are never compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Space<'a> {
    /// genai's adapter name (`openai`, `gemini`, ...).
    pub adapter: &'a str,
    pub base_url: &'a str,
    pub model: &'a str,
    /// Length of the vectors kept (after any cut).
    pub dimension: usize,
    pub normalize: bool,
    pub query_prefix: &'a str,
    pub document_prefix: &'a str,
    /// A local model's weight file hash; `None` for a remote one.
    pub weights: Option<&'a str>,
}

impl Space<'_> {
    /// blake3 (hex) of the fields, each length-prefixed so no two lists of fields collide. Only
    /// the origin of `base_url` counts: a path or a trailing `/` does not change the model.
    pub fn digest(&self) -> String {
        let origin = url::Url::parse(self.base_url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_else(|_| self.base_url.to_owned());
        let dimension = self.dimension.to_string();
        let parts = [
            self.adapter,
            &origin,
            self.model,
            &dimension,
            if self.normalize { "1" } else { "0" },
            self.query_prefix,
            self.document_prefix,
            self.weights.unwrap_or("-"),
        ];
        let mut h = blake3::Hasher::new();
        for p in parts {
            h.update(&(p.len() as u64).to_le_bytes())
                .update(p.as_bytes());
        }
        h.finalize().to_hex().to_string()
    }
}

/// The vectors in the order of the texts: answers are not trusted to keep it (genai returns
/// them in arrival order). A missing, repeated or out-of-range index is an error.
pub fn ordered(n: usize, got: Vec<(usize, Vec<f32>)>) -> Result<Vec<Vec<f32>>, String> {
    if got.len() != n {
        return Err(format!("{} vectors for {n} texts", got.len()));
    }
    let mut out: Vec<Option<Vec<f32>>> = vec![None; n];
    for (i, v) in got {
        match out.get_mut(i) {
            Some(slot @ None) => *slot = Some(v),
            Some(Some(_)) => return Err(format!("index {i} twice")),
            None => return Err(format!("index {i} out of range")),
        }
    }
    Ok(out.into_iter().flatten().collect())
}

/// One answer vector as the space keeps it: its length must be `native` (or `dimension`), it is
/// cut to `dimension`, then scaled to length 1 when the space is normalised.
pub fn shape(
    mut v: Vec<f32>,
    dimension: usize,
    native: Option<usize>,
    normalize: bool,
) -> Result<Vec<f32>, String> {
    let want = native.unwrap_or(dimension);
    if v.len() != want || dimension > want || dimension == 0 {
        return Err(format!(
            "a vector of {} for {want}, kept {dimension}",
            v.len()
        ));
    }
    v.truncate(dimension);
    if v.iter().any(|x| !x.is_finite()) {
        return Err("a vector holds NaN or infinity".into());
    }
    if normalize {
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm == 0.0 {
            return Err("a zero vector cannot be normalised".into());
        }
        v.iter_mut().for_each(|x| *x /= norm);
    }
    Ok(v)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn space() -> Space<'static> {
        Space {
            adapter: "openai",
            base_url: "https://api.openai.com/v1/",
            model: "m",
            dimension: 768,
            normalize: true,
            query_prefix: "q: ",
            document_prefix: "d: ",
            weights: None,
        }
    }

    /// P8's acceptance: every field of the space changes the digest; the URL's path does not.
    #[test]
    fn every_field_changes_the_digest() {
        let base = space().digest();
        let changed = [
            Space {
                adapter: "gemini",
                ..space()
            },
            Space {
                base_url: "https://openrouter.ai/api/v1/",
                ..space()
            },
            Space {
                base_url: "https://api.openai.com:8443/v1/",
                ..space()
            },
            Space {
                model: "n",
                ..space()
            },
            Space {
                dimension: 512,
                ..space()
            },
            Space {
                normalize: false,
                ..space()
            },
            Space {
                query_prefix: "",
                ..space()
            },
            Space {
                document_prefix: "",
                ..space()
            },
            Space {
                weights: Some("ab12"),
                ..space()
            },
        ];
        for s in changed {
            assert_ne!(s.digest(), base, "{s:?}");
        }
        let same = Space {
            base_url: "https://API.openai.com/other",
            ..space()
        };
        assert_eq!(same.digest(), base);
        // Fields do not run into each other: moving text between prefixes is another space.
        let a = Space {
            query_prefix: "ab",
            document_prefix: "",
            ..space()
        };
        let b = Space {
            query_prefix: "a",
            document_prefix: "b",
            ..space()
        };
        assert_ne!(a.digest(), b.digest());
    }

    #[test]
    fn answers_are_put_in_text_order_and_checked() {
        let got = vec![(1, vec![2.0]), (0, vec![1.0])];
        assert_eq!(ordered(2, got).unwrap(), vec![vec![1.0], vec![2.0]]);
        assert!(ordered(2, vec![(0, vec![1.0])]).is_err());
        assert!(ordered(2, vec![(0, vec![1.0]), (0, vec![2.0])]).is_err());
        assert!(ordered(1, vec![(1, vec![1.0])]).is_err());
    }

    #[test]
    fn vectors_are_cut_and_normalised() {
        assert_eq!(
            shape(vec![3.0, 4.0, 9.0], 2, Some(3), true).unwrap(),
            vec![0.6, 0.8]
        );
        assert_eq!(
            shape(vec![3.0, 4.0], 2, None, false).unwrap(),
            vec![3.0, 4.0]
        );
        // A length the row does not name, a cut with no `native`, NaN and zero are refused.
        assert!(shape(vec![1.0, 2.0, 3.0], 2, None, true).is_err());
        assert!(shape(vec![f32::NAN, 1.0], 2, None, false).is_err());
        assert!(shape(vec![0.0, 0.0], 2, None, true).is_err());
    }
}
