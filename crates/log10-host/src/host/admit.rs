//! Attachments on their way into a session (design §3.11): the extensions rework each one
//! (`Extension::admit`), and what is still a file the model cannot read is replaced by a note,
//! so no attachment reaches a wire format that would refuse it. Attachments are message parts:
//! nothing here touches the fixed prefix.

use super::Host;
use crate::error::Error;
use crate::model::Model;
use crate::store::Store;
use crate::tool::{AdmitCx, Blobs};
use futures_util::future::LocalBoxFuture;
use log10_proto::{Blob, Entry, Part};

/// The store as [`Blobs`].
struct StoreBlobs<'a, S: Store>(&'a S);

impl<S: Store> Blobs for StoreBlobs<'_, S> {
    fn get<'a>(&'a self, b: &'a Blob) -> LocalBoxFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(self.0.get_blob(b))
    }

    fn put<'a>(&'a self, bytes: &'a [u8]) -> LocalBoxFuture<'a, Result<Blob, Error>> {
        Box::pin(self.0.put_blob(bytes))
    }
}

/// The most one file given to a model may hold: base64 makes it a third larger, and 5 MB is
/// the smallest per-file limit of the wires. No image library is in this build to shrink a
/// larger one (design §3.11), so it is refused with a note instead.
pub const ATTACH_MAX: usize = 3_750_000;

/// Whether a model that reads `accepts` can be given `media` itself: exactly, or by family
/// (`image/*`).
pub fn accepted(accepts: &[String], media: &str) -> bool {
    let family = media.split_once('/').map(|(f, _)| format!("{f}/*"));
    accepts
        .iter()
        .any(|a| a == media || Some(a) == family.as_ref())
}

impl<S: Store, M: Model> Host<S, M> {
    /// The message with its attachments admitted; a message without any is returned as it is.
    pub(super) async fn admit(&self, live: &super::Live, entry: Entry) -> Result<Entry, Error> {
        let Entry::Said {
            speaker,
            parts,
            labels,
        } = entry
        else {
            return Ok(entry);
        };
        if !parts.iter().any(|p| matches!(p, Part::Attachment { .. })) {
            return Ok(Entry::Said {
                speaker,
                parts,
                labels,
            });
        }
        let model = live.config()?.model;
        let accepts = self.models.info(&model).attachments;
        let blobs = StoreBlobs(self.store.as_ref());
        let cx = AdmitCx {
            session: &live.id,
            model: &model,
            accepts: &accepts,
            cell: live.cell.as_ref(),
            blobs: &blobs,
        };
        let mut out = Vec::new();
        for p in parts {
            if !matches!(p, Part::Attachment { .. }) {
                out.push(p);
                continue;
            }
            let mut cur = vec![p];
            for x in self.registry.extensions() {
                let mut next = Vec::new();
                for q in cur {
                    if matches!(q, Part::Attachment { .. }) {
                        next.extend(x.admit(&cx, q).await);
                    } else {
                        next.push(q);
                    }
                }
                cur = next;
            }
            // What the model cannot read, or what is too large to send, never goes on the wire.
            for q in cur {
                let Part::Attachment { blob, media, name } = &q else {
                    out.push(q);
                    continue;
                };
                if !accepted(&accepts, media) {
                    out.push(Part::Text(format!(
                        "[attachment {name} ({media}) was not given to you: this model cannot read that type]"
                    )));
                    continue;
                }
                let size = self.store.get_blob(blob).await?.len();
                if size > ATTACH_MAX {
                    out.push(Part::Text(format!(
                        "[attachment {name} ({media}, {size} bytes) was not given to you: it is over the {ATTACH_MAX} bytes a model is sent, and this build cannot shrink it]"
                    )));
                    continue;
                }
                out.push(q);
            }
        }
        Ok(Entry::Said {
            speaker,
            parts: out,
            labels,
        })
    }
}
