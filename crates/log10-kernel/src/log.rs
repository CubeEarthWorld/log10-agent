//! Append-only log. The hash chain detects corruption of stored entries; it authenticates nothing (§2 fact 1).

use log10_proto::{Blob, Entry, Seq};

/// The blob reference of a stored body.
pub fn blob(bytes: &[u8]) -> Blob {
    Blob(*blake3::hash(bytes).as_bytes())
}

/// Chain link i = blake3(link i-1 ‖ canonical bytes of entry i); link -1 = zeros.
pub type Link = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogError {
    /// The entry could not be encoded (serde_json error text).
    Encode(String),
    /// First position whose stored link does not match, or `len` when the link count differs.
    Corrupt(Seq),
}

#[derive(Debug, Clone, Default)]
pub struct Log {
    entries: Vec<Entry>,
    links: Vec<Link>,
}

/// Compact JSON with every object's keys sorted; the map is a `BTreeMap` (no `preserve_order`
/// in the build), so iterating it is already the sorted order (enabling that feature anywhere
/// would change the hash).
pub(crate) fn canonical(v: &serde_json::Value, out: &mut Vec<u8>) -> serde_json::Result<()> {
    use serde_json::Value;
    match v {
        // No `preserve_order` anywhere in the build, so the map is a `BTreeMap`: already sorted.
        Value::Object(m) => {
            out.push(b'{');
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k)?;
                out.push(b':');
                canonical(v, out)?;
            }
            out.push(b'}');
        }
        Value::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                canonical(x, out)?;
            }
            out.push(b']');
        }
        _ => serde_json::to_writer(&mut *out, v)?,
    }
    Ok(())
}

fn next_link_into(prev: &Link, e: &Entry, buf: &mut Vec<u8>) -> Result<Link, LogError> {
    let encode = |err: serde_json::Error| LogError::Encode(err.to_string());
    buf.clear();
    canonical(&serde_json::to_value(e).map_err(encode)?, buf).map_err(encode)?;
    let mut h = blake3::Hasher::new();
    h.update(prev);
    h.update(buf);
    Ok(*h.finalize().as_bytes())
}

/// The next chain link over an entry as stored (its JSON value), not as today's `Entry` would
/// encode it: an older writer's entry that lacks a field added since (with a serde default)
/// still verifies. For any `Entry` `e`, `link_of(p, &to_value(e)) == next_link(p, e)`.
pub fn link_of(prev: &Link, v: &serde_json::Value) -> Result<Link, LogError> {
    let mut buf = Vec::new();
    canonical(v, &mut buf).map_err(|e| LogError::Encode(e.to_string()))?;
    let mut h = blake3::Hasher::new();
    h.update(prev);
    h.update(&buf);
    Ok(*h.finalize().as_bytes())
}

/// Computes the next chain link without allocating a temporary `Log` or cloning `Entry`.
pub fn next_link(prev: &Link, e: &Entry) -> Result<Link, LogError> {
    next_link_into(prev, e, &mut Vec::new())
}

impl Log {
    /// Rebuilds a log from storage without checking; call `verify` next.
    pub fn restore(entries: Vec<Entry>, links: Vec<Link>) -> Self {
        Self { entries, links }
    }

    pub fn append(&mut self, e: Entry) -> Result<Seq, LogError> {
        let next = next_link(self.links.last().unwrap_or(&[0; 32]), &e)?;
        let seq = Seq(self.entries.len() as u64);
        self.entries.push(e);
        self.links.push(next);
        Ok(seq)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn verify(&self) -> Result<(), LogError> {
        let mut prev = [0; 32];
        let mut buf = Vec::new();
        for (i, (e, stored)) in self.entries.iter().zip(&self.links).enumerate() {
            prev = next_link_into(&prev, e, &mut buf)?;
            if prev != *stored {
                return Err(LogError::Corrupt(Seq(i as u64)));
            }
        }
        if self.entries.len() == self.links.len() {
            Ok(())
        } else {
            Err(LogError::Corrupt(Seq(
                self.entries.len().min(self.links.len()) as u64,
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use log10_proto::{Part, Speaker};

    fn said(t: &str) -> Entry {
        Entry::Said {
            speaker: Speaker::System { from: "x".into() },
            parts: vec![Part::Text(t.into())],
            labels: Default::default(),
        }
    }

    #[test]
    fn canonical_ignores_json_insertion_order() {
        let bytes = |json: &str| {
            let mut out = Vec::new();
            canonical(&serde_json::from_str(json).unwrap(), &mut out).unwrap();
            out
        };
        assert_eq!(
            bytes(r#"{"a":1,"b":{"x":[1,{"p":1,"q":2}],"y":2}}"#),
            bytes(r#"{"b":{"y":2,"x":[1,{"q":2,"p":1}]},"a":1}"#),
        );
    }

    #[test]
    fn append_verify_and_detect_tamper() {
        let mut log = Log::default();
        for t in ["a", "b", "c"] {
            log.append(said(t)).unwrap();
        }
        assert_eq!(
            log.append(Entry::Fold {
                summary: "s".into()
            }),
            Ok(Seq(3))
        );
        assert_eq!(log.verify(), Ok(()));
        let mut entries = log.entries().to_vec();
        entries[1] = said("B");
        let bad = Log::restore(entries, log.links().to_vec());
        assert_eq!(bad.verify(), Err(LogError::Corrupt(Seq(1))));
        let short = Log::restore(log.entries().to_vec(), log.links()[..2].to_vec());
        assert_eq!(short.verify(), Err(LogError::Corrupt(Seq(2))));
    }
}
