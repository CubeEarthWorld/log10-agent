//! The local models' catalogue (extensions §6.4): zenist_todo's public Cloudflare R2 manifest,
//! checked as zenist_todo checks it (`cloudflare_r2_model_source.dart`), and stricter in one way:
//! an entry without a sha256 is dropped, as log10 never downloads unchecked.

use serde_json::Value;

/// The public bucket and the manifest in it (zenist_todo `LlmConfig`).
pub const BASE_URL: &str = "https://models.zenist-todo.com";
pub const MANIFEST: &str = "Model/models.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub filename: String,
    /// Object path in the bucket; its last segment is `filename`.
    pub path: String,
    pub size: u64,
    /// Lower-case hex.
    pub sha256: String,
    pub embed: bool,
}

impl Entry {
    pub fn url(&self) -> String {
        format!("{BASE_URL}/{}", self.path)
    }

    /// The name the model is known by: its row in `models.toml` for the models log10 knows,
    /// else the file name without `.gguf`.
    pub fn name(&self) -> String {
        match self.filename.as_str() {
            "embeddinggemma-2-UD-Q4_K_XL.gguf" => "embeddinggemma-2".into(),
            "LFM3-1.7B-Q5_K_M.gguf" => "lfm3-1.7b".into(),
            f => f.trim_end_matches(".gguf").to_lowercase(),
        }
    }
}

/// `[A-Za-z0-9][A-Za-z0-9._-]*`, never `.` or `..`.
fn safe_segment(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphanumeric())
        && c.all(|x| x.is_ascii_alphanumeric() || matches!(x, '.' | '_' | '-'))
}

fn entry(v: &Value, embed: bool) -> Option<Entry> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let (filename, path) = (s("filename")?, s("path")?);
    let size = v
        .get("sizeBytes")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)?;
    let sha = s("sha256").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let ok = safe_segment(filename)
        && !path.is_empty()
        && path.split('/').all(safe_segment)
        && path.rsplit('/').next() == Some(filename)
        && filename.to_lowercase().ends_with(".gguf");
    ok.then(|| Entry {
        filename: filename.into(),
        path: path.into(),
        size,
        sha256: sha.to_lowercase(),
        embed,
    })
}

/// log10's catalogue: the manifest's embedding models only. Its chat models (`llm`) are not
/// offered (owner, 2026-12-02: LFM3's licence limits commercial use); a person's chat models
/// come only from files they add.
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let out: Vec<Entry> = parse_all(text)?.into_iter().filter(|e| e.embed).collect();
    if out.is_empty() {
        return Err("manifest lists no usable embedding model".into());
    }
    Ok(out)
}

/// The usable entries of both lists (the tests use the chat model too). A bad entry is dropped
/// alone; a file name listed twice (in one list or both) is dropped entirely, as it is unclear
/// which hash to check.
pub fn parse_all(text: &str) -> Result<Vec<Entry>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("manifest: {e}"))?;
    let list = |k: &str, embed: bool| -> Vec<Entry> {
        let items = v.get(k).and_then(Value::as_array).into_iter().flatten();
        items.filter_map(|x| entry(x, embed)).collect()
    };
    let all: Vec<Entry> = list("llm", false)
        .into_iter()
        .chain(list("embedding", true))
        .collect();
    let once = |e: &Entry| all.iter().filter(|x| x.filename == e.filename).count() == 1;
    let out: Vec<Entry> = all.iter().filter(|e| once(e)).cloned().collect();
    if out.is_empty() {
        return Err("manifest lists no usable model".into());
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_catalogue_offers_no_chat_model() {
        let e = |f: &str, dir: &str| item(f, &format!("Model/{dir}/{f}"), json!(1), json!(SHA));
        let text = json!({
            "llm": [e("LFM3-1.7B-Q5_K_M.gguf", "LLM")],
            "embedding": [e("embeddinggemma-2-UD-Q4_K_XL.gguf", "Embedding")],
        })
        .to_string();
        let got = parse(&text).unwrap();
        assert_eq!(
            got.iter().map(|e| e.filename.as_str()).collect::<Vec<_>>(),
            ["embeddinggemma-2-UD-Q4_K_XL.gguf"]
        );
        assert_eq!(parse_all(&text).unwrap().len(), 2);
        // A manifest with chat models only offers nothing.
        let chat_only = json!({"llm": [e("LFM3-1.7B-Q5_K_M.gguf", "LLM")]}).to_string();
        assert!(parse(&chat_only).is_err());
    }

    const SHA: &str = "ea905fd08e8061db77a0031cbb5096d459d7cfd2bdd0ad2ba66e483f16719493";

    fn item(filename: &str, path: &str, size: Value, sha: Value) -> Value {
        json!({"filename": filename, "path": path, "sizeBytes": size, "sha256": sha})
    }

    #[test]
    fn the_r2_manifest_shape_is_read_and_checked() {
        let good = item(
            "e.gguf",
            "Model/Embedding/e.gguf",
            json!(175_673_856),
            json!(SHA.to_uppercase()),
        );
        let bad = [
            item("../e.gguf", "Model/../e.gguf", json!(1), json!(SHA)),
            item("x.gguf", "Model/y.gguf", json!(1), json!(SHA)),
            item("x.bin", "Model/x.bin", json!(1), json!(SHA)),
            item("x.gguf", "/Model/x.gguf", json!(1), json!(SHA)),
            item("x.gguf", "Model\\x.gguf", json!(1), json!(SHA)),
            item("x.gguf", "Model/x.gguf", json!(0), json!(SHA)),
            item("x.gguf", "Model/x.gguf", json!(1), json!("abc")),
            // No hash: zenist_todo downloads it unchecked; log10 does not list it.
            json!({"filename": "x.gguf", "path": "Model/x.gguf", "sizeBytes": 1}),
        ];
        let text = json!({"embedding": [good], "llm": bad}).to_string();
        let got = parse(&text).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].sha256, SHA);
        assert!(got[0].embed);
        assert_eq!(
            got[0].url(),
            "https://models.zenist-todo.com/Model/Embedding/e.gguf"
        );
    }

    #[test]
    fn a_name_listed_twice_is_dropped_and_an_empty_manifest_is_an_error() {
        let a = item("a.gguf", "M/a.gguf", json!(1), json!(SHA));
        let b = item("b.gguf", "M/b.gguf", json!(1), json!(SHA));
        let text = json!({"llm": [a.clone(), b], "embedding": [a]}).to_string();
        let got = parse_all(&text).unwrap();
        assert_eq!(
            got.iter().map(|e| e.filename.as_str()).collect::<Vec<_>>(),
            ["b.gguf"]
        );
        assert!(parse_all(r#"{"llm": []}"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn known_files_take_their_models_toml_names() {
        let e = |f: &str| Entry {
            filename: f.into(),
            path: f.into(),
            size: 1,
            sha256: SHA.into(),
            embed: false,
        };
        assert_eq!(
            e("embeddinggemma-2-UD-Q4_K_XL.gguf").name(),
            "embeddinggemma-2"
        );
        assert_eq!(e("LFM3-1.7B-Q5_K_M.gguf").name(), "lfm3-1.7b");
        assert_eq!(e("Other-7B.gguf").name(), "other-7b");
    }
}
