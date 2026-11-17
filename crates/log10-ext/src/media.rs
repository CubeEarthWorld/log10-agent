//! `media` (design §3.11): what becomes of a person's attachment on its way into a session.
//!
//! In order: a type the model reads itself (`models.toml`) goes as it is, an image first fitted
//! to a longest edge by the [`Resize`] port; otherwise a [`Convert`] turns it into text (plain
//! text types by default; PDF text and audio transcripts are ports for an embedder, the latter
//! through a provider over the Host's egress); otherwise the file is kept in the cell's
//! `attachments/` and the message names only its path. Attachments are message parts, so none of
//! this ever changes the fixed prefix.
//!
//! No image or PDF library is a dependency of this build: the resize and PDF ports have no
//! default implementation, so an image the model can read goes unscaled until one is given, and
//! one over the Host's `ATTACH_MAX` is refused with a note (`log10_host::host`, admit).

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{AdmitCx, Extension, Tool};
use log10_proto::{Blob, Part};
use std::rc::Rc;

/// The most of a converted file that goes into the message, in bytes.
pub const TEXT_LIMIT: usize = 64 * 1024;
/// The longest edge an image is fitted to.
pub const MAX_EDGE: u32 = 1568;

/// File to text.
pub trait Convert {
    /// The text of `bytes`, or `None` when this converter does not know the type.
    fn text<'a>(&'a self, media: &'a str, bytes: &'a [u8]) -> LocalBoxFuture<'a, Option<String>>;
}

/// Image downscaling.
pub trait Resize {
    /// `bytes` fitted to `max_edge`, or `None` when they already fit (or the type is unknown).
    fn fit(&self, media: &str, bytes: &[u8], max_edge: u32) -> Option<Vec<u8>>;
}

/// The text types, read as UTF-8.
pub struct PlainText;

impl Convert for PlainText {
    fn text<'a>(&'a self, media: &'a str, bytes: &'a [u8]) -> LocalBoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let textual = media.starts_with("text/")
                || ["json", "xml", "yaml", "toml", "javascript", "csv"]
                    .iter()
                    .any(|t| media.contains(t));
            if !textual {
                return None;
            }
            String::from_utf8(bytes.to_vec()).ok()
        })
    }
}

pub struct Media {
    convert: Vec<Rc<dyn Convert>>,
    resize: Option<Rc<dyn Resize>>,
}

/// Plain text only, and no resizing.
pub fn extension() -> Rc<dyn Extension> {
    with(Vec::new(), None)
}

/// With the embedder's converters (tried after plain text) and image resizer.
pub fn with(extra: Vec<Rc<dyn Convert>>, resize: Option<Rc<dyn Resize>>) -> Rc<dyn Extension> {
    let mut convert: Vec<Rc<dyn Convert>> = vec![Rc::new(PlainText)];
    convert.extend(extra);
    Rc::new(Media { convert, resize })
}

/// A plain file name from whatever the person's file was called.
fn file_name(name: &str, blob: &Blob) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let clean = clean.trim_start_matches('.');
    // The blob's hash keeps two files of one name apart.
    let tag: String = blob.0.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{tag}-{}", if clean.is_empty() { "file" } else { clean })
}

fn cut(mut t: String, name: &str) -> String {
    if t.len() > TEXT_LIMIT {
        let mut n = TEXT_LIMIT;
        while !t.is_char_boundary(n) {
            n -= 1;
        }
        t.truncate(n);
        t.push_str(&format!(
            "\n[cut: {name} is longer than the {TEXT_LIMIT} bytes shown]"
        ));
    }
    t
}

impl Extension for Media {
    fn id(&self) -> &str {
        "media"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        Vec::new()
    }

    fn admit<'a>(&'a self, cx: &'a AdmitCx<'a>, part: Part) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move {
            let Part::Attachment { blob, media, name } = &part else {
                return vec![part];
            };
            let Ok(bytes) = cx.blobs.get(blob).await else {
                return vec![Part::Text(format!("[attachment {name} could not be read]"))];
            };
            if log10_host::host::accepted(cx.accepts, media) {
                let fitted = media
                    .starts_with("image/")
                    .then(|| {
                        self.resize
                            .as_ref()
                            .and_then(|r| r.fit(media, &bytes, MAX_EDGE))
                    })
                    .flatten();
                return match fitted {
                    Some(small) if small.len() < bytes.len() => match cx.blobs.put(&small).await {
                        Ok(b) => vec![Part::Attachment {
                            blob: b,
                            media: media.clone(),
                            name: name.clone(),
                        }],
                        Err(_) => vec![part],
                    },
                    _ => vec![part],
                };
            }
            for c in &self.convert {
                if let Some(t) = c.text(media, &bytes).await {
                    return vec![Part::Text(format!(
                        "[attachment {name} ({media}), as text]\n{}",
                        cut(t, name)
                    ))];
                }
            }
            let kept = file_name(name, blob);
            let note = match cx.cell.put(&kept, &bytes).await {
                Ok(path) => format!(
                    "[attachment {name} ({media}, {} bytes) is kept at {path}; it is not shown to you, open it with the file tools if you need it]",
                    bytes.len()
                ),
                Err(_) => format!(
                    "[attachment {name} ({media}) was not kept: this session has no cell to keep it in]"
                ),
            };
            vec![Part::Text(note)]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::FakeCell;
    use log10_host::error::Error;
    use log10_host::tool::Blobs;
    use log10_proto::SessionId;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Mem(RefCell<HashMap<Blob, Vec<u8>>>);

    impl Blobs for Mem {
        fn get<'a>(&'a self, b: &'a Blob) -> LocalBoxFuture<'a, Result<Vec<u8>, Error>> {
            Box::pin(async move {
                self.0
                    .borrow()
                    .get(b)
                    .cloned()
                    .ok_or_else(|| Error::NotFound("blob".into()))
            })
        }

        fn put<'a>(&'a self, bytes: &'a [u8]) -> LocalBoxFuture<'a, Result<Blob, Error>> {
            Box::pin(async move {
                let b = Blob(*blake3::hash(bytes).as_bytes());
                self.0.borrow_mut().insert(b, bytes.to_vec());
                Ok(b)
            })
        }
    }

    struct Half;
    impl Resize for Half {
        fn fit(&self, _: &str, bytes: &[u8], _: u32) -> Option<Vec<u8>> {
            Some(bytes[..bytes.len() / 2].to_vec())
        }
    }

    async fn admit(
        ext: &Rc<dyn Extension>,
        accepts: &[&str],
        media: &str,
        bytes: &[u8],
        cell: &FakeCell,
        blobs: &Mem,
    ) -> Vec<Part> {
        let accepts: Vec<String> = accepts.iter().map(|s| (*s).to_owned()).collect();
        let blob = blobs.put(bytes).await.unwrap();
        let id = SessionId("s".into());
        let cx = AdmitCx {
            session: &id,
            model: "m",
            accepts: &accepts,
            cell,
            blobs,
        };
        let part = Part::Attachment {
            blob,
            media: media.into(),
            name: "../my pic.png".into(),
        };
        ext.admit(&cx, part).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn what_the_model_reads_goes_as_it_is_and_an_image_is_fitted_first() {
        let (cell, blobs) = (FakeCell::default(), Mem::default());
        let plain = extension();
        let p = admit(&plain, &["image/*"], "image/png", &[1; 100], &cell, &blobs).await;
        assert!(matches!(&p[..], [Part::Attachment { media, .. }] if media == "image/png"));
        let fitting = with(vec![], Some(Rc::new(Half)));
        let p = admit(
            &fitting,
            &["image/png"],
            "image/png",
            &[1; 100],
            &cell,
            &blobs,
        )
        .await;
        let [Part::Attachment { blob, .. }] = &p[..] else {
            panic!("{p:?}")
        };
        assert_eq!(
            blobs.get(blob).await.unwrap().len(),
            50,
            "a smaller copy was sent"
        );
        // Only an image that is read is resized; a file the model cannot read is not.
        assert!(cell.reads.borrow().is_empty() && cell.commands.borrow().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn text_becomes_text_and_the_rest_is_kept_in_the_cell_by_path_only() {
        let (cell, blobs) = (FakeCell::default(), Mem::default());
        let e = extension();
        let p = admit(&e, &[], "text/markdown", "# hi".as_bytes(), &cell, &blobs).await;
        assert!(
            matches!(&p[..], [Part::Text(t)] if t.contains("as text]\n# hi")),
            "{p:?}"
        );
        let big = "x".repeat(TEXT_LIMIT + 10);
        let p = admit(&e, &[], "text/plain", big.as_bytes(), &cell, &blobs).await;
        assert!(
            matches!(&p[..], [Part::Text(t)] if t.len() < TEXT_LIMIT + 200
                && t.contains("[cut: ../my pic.png is longer than")),
            "the cut names the file: {p:?}"
        );
        let p = admit(
            &e,
            &[],
            "application/zip",
            &[0, 159, 146, 150],
            &cell,
            &blobs,
        )
        .await;
        let [Part::Text(t)] = &p[..] else {
            panic!("{p:?}")
        };
        let saved = cell.kept.borrow();
        let (name, bytes) = saved.first().unwrap();
        assert!(
            name.ends_with("-my_pic.png") && !name.contains(['/', '\\', ' ']),
            "{name}"
        );
        assert_eq!(bytes, &[0, 159, 146, 150]);
        assert!(
            t.contains(&format!("attachments/{name}")) && !t.contains('\u{fffd}'),
            "{t}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_session_without_a_cell_says_so_and_a_converter_port_is_used() {
        struct Pdf;
        impl Convert for Pdf {
            fn text<'a>(&'a self, m: &'a str, _: &'a [u8]) -> LocalBoxFuture<'a, Option<String>> {
                Box::pin(async move { (m == "application/pdf").then(|| "page one".to_owned()) })
            }
        }
        let (cell, blobs) = (FakeCell::default(), Mem::default());
        let cell = FakeCell {
            no_put: true,
            ..cell
        };
        let none = extension();
        let p = admit(&none, &[], "application/pdf", b"%PDF", &cell, &blobs).await;
        assert!(
            matches!(&p[..], [Part::Text(t)] if t.contains("no cell")),
            "{p:?}"
        );
        let with_pdf = with(vec![Rc::new(Pdf)], None);
        let p = admit(&with_pdf, &[], "application/pdf", b"%PDF", &cell, &blobs).await;
        assert!(
            matches!(&p[..], [Part::Text(t)] if t.contains("page one")),
            "{p:?}"
        );
        // Nothing here is a tool or an `<env>` line: the fixed prefix cannot move.
        assert!(none.tools().is_empty() && none.context().is_empty());
    }
}
