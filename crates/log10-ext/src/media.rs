//! `media` (design §3.11): what becomes of a person's attachment on its way into a session.
//!
//! In order: a type the model reads itself (`models.toml`) goes as it is, an image first fitted
//! to a longest edge by the [`Resize`] port (PNGs by default via [`PngResize`]); otherwise a
//! [`Convert`] turns it into text (plain text types by default; PDF text and audio transcripts
//! are ports for an embedder, the latter through a provider over the Host's egress); otherwise
//! the file is kept in the cell's `attachments/` and the message names only its path. Attachments
//! are message parts, so none of this ever changes the fixed prefix.

use flate2::{Compression, Crc, read::ZlibDecoder, write::ZlibEncoder};
use futures_util::future::LocalBoxFuture;
use log10_host::tool::{AdmitCx, Extension, Tool};
use log10_proto::{Blob, Part};
use std::io::{Read, Write};
use std::rc::Rc;

/// The most of a converted file that goes into the message, in bytes.
pub const TEXT_LIMIT: usize = 64 * 1024;
/// The longest edge an image is fitted to.
pub const MAX_EDGE: u32 = 1568;
/// Guard against decompression bombs on malformed PNG headers.
const MAX_PNG_DIM: u32 = 16_384;
const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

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

/// Pure-Rust PNG downscaler (8-bit non-interlaced Gray/RGB/Indexed/Gray+Alpha/RGBA) using
/// streaming row-by-row area averaging so memory stays bounded regardless of image size.
pub struct PngResize;

impl Resize for PngResize {
    fn fit(&self, media: &str, bytes: &[u8], max_edge: u32) -> Option<Vec<u8>> {
        if media != "image/png" || max_edge == 0 {
            return None;
        }
        resize_png(bytes, max_edge)
    }
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let a: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(a))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn unfilter(filter: u8, bpp: usize, cur: &mut [u8], prev: &[u8]) -> Option<()> {
    match filter {
        0 => Some(()),
        1 => {
            for i in bpp..cur.len() {
                let left = *cur.get(i - bpp)?;
                let cell = cur.get_mut(i)?;
                *cell = cell.wrapping_add(left);
            }
            Some(())
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev.iter()) {
                *c = c.wrapping_add(p);
            }
            Some(())
        }
        3 => {
            for i in 0..cur.len() {
                let left = if i >= bpp { *cur.get(i - bpp)? } else { 0 };
                let up = *prev.get(i)?;
                let avg = ((u16::from(left) + u16::from(up)) >> 1) as u8;
                let cell = cur.get_mut(i)?;
                *cell = cell.wrapping_add(avg);
            }
            Some(())
        }
        4 => {
            for i in 0..cur.len() {
                let left = if i >= bpp { *cur.get(i - bpp)? } else { 0 };
                let up = *prev.get(i)?;
                let up_left = if i >= bpp { *prev.get(i - bpp)? } else { 0 };
                let cell = cur.get_mut(i)?;
                *cell = cell.wrapping_add(paeth(left, up, up_left));
            }
            Some(())
        }
        _ => None,
    }
}

fn pixel_rgba(color_type: u8, row: &[u8], sx: usize, plte: &[u8], trns: &[u8]) -> Option<[u8; 4]> {
    match color_type {
        0 => {
            let g = *row.get(sx)?;
            Some([g, g, g, 255])
        }
        2 => {
            let p = row.get(sx * 3..sx * 3 + 3)?;
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, 255])
        }
        3 => {
            let ix = usize::from(*row.get(sx)?);
            let p = plte.get(ix * 3..ix * 3 + 3)?;
            let a = trns.get(ix).copied().unwrap_or(255);
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, a])
        }
        4 => {
            let p = row.get(sx * 2..sx * 2 + 2)?;
            let g = *p.first()?;
            Some([g, g, g, *p.get(1)?])
        }
        6 => {
            let p = row.get(sx * 4..sx * 4 + 4)?;
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, *p.get(3)?])
        }
        _ => None,
    }
}

fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc = Crc::new();
    crc.update(tag);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

fn resize_png(bytes: &[u8], max_edge: u32) -> Option<Vec<u8>> {
    if bytes.get(..8)? != PNG_SIG {
        return None;
    }
    // IHDR must be the first chunk (length 13 at offset 8).
    if be_u32(bytes, 8)? != 13 || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let w = be_u32(bytes, 16)?;
    let h = be_u32(bytes, 20)?;
    let bit_depth = *bytes.get(24)?;
    let color_type = *bytes.get(25)?;
    let comp = *bytes.get(26)?;
    let filt = *bytes.get(27)?;
    let interlace = *bytes.get(28)?;
    if w == 0
        || h == 0
        || w.max(h) <= max_edge
        || w > MAX_PNG_DIM
        || h > MAX_PNG_DIM
        || bit_depth != 8
        || comp != 0
        || filt != 0
        || interlace != 0
    {
        return None;
    }
    let bpp: usize = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let mut plte: &[u8] = &[];
    let mut trns: &[u8] = &[];
    let mut idat = Vec::new();
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = usize::try_from(be_u32(bytes, pos)?).ok()?;
        let tag = bytes.get(pos + 4..pos + 8)?;
        let data_end = pos.checked_add(8)?.checked_add(len)?;
        let next = data_end.checked_add(4)?;
        let data = bytes.get(pos + 8..data_end)?;
        match tag {
            b"PLTE" => plte = data,
            b"tRNS" => trns = data,
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos = next;
    }
    if idat.is_empty() || (color_type == 3 && plte.is_empty()) {
        return None;
    }

    let (nw, nh) = if w >= h {
        let nh = ((u64::from(h) * u64::from(max_edge) + u64::from(w) / 2) / u64::from(w)).max(1);
        (max_edge, u32::try_from(nh).ok()?)
    } else {
        let nw = ((u64::from(w) * u64::from(max_edge) + u64::from(h) / 2) / u64::from(h)).max(1);
        (u32::try_from(nw).ok()?, max_edge)
    };
    let has_alpha = matches!(color_type, 4 | 6) || (color_type == 3 && !trns.is_empty());
    let out_bpp: usize = if has_alpha { 4 } else { 3 };
    let row_bytes = usize::try_from(w).ok()?.checked_mul(bpp)?;
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];
    let mut fbyte = [0u8; 1];
    let mut decoder = ZlibDecoder::new(idat.as_slice());

    let nw_usize = usize::try_from(nw).ok()?;
    let mut acc = vec![[0u64; 4]; nw_usize];
    let mut out_row = vec![0u8; nw_usize.checked_mul(out_bpp)?];
    let mut sub_row = vec![0u8; 1 + out_row.len()];
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());

    for dy in 0..nh {
        let sy0 = u32::try_from(u64::from(dy) * u64::from(h) / u64::from(nh)).ok()?;
        let sy1 = u32::try_from(u64::from(dy + 1) * u64::from(h) / u64::from(nh))
            .ok()?
            .max(sy0 + 1)
            .min(h);
        let rows = u64::from(sy1 - sy0);
        acc.fill([0; 4]);
        for _ in sy0..sy1 {
            decoder.read_exact(&mut fbyte).ok()?;
            decoder.read_exact(&mut cur).ok()?;
            unfilter(*fbyte.first()?, bpp, &mut cur, &prev)?;
            for (dx, slot) in acc.iter_mut().enumerate() {
                let sx0 = usize::try_from(dx as u64 * u64::from(w) / u64::from(nw)).ok()?;
                let sx1 = usize::try_from((dx as u64 + 1) * u64::from(w) / u64::from(nw))
                    .ok()?
                    .max(sx0 + 1)
                    .min(w as usize);
                for sx in sx0..sx1 {
                    let px = pixel_rgba(color_type, &cur, sx, plte, trns)?;
                    for (a, &v) in slot.iter_mut().zip(px.iter()) {
                        *a += u64::from(v);
                    }
                }
            }
            std::mem::swap(&mut prev, &mut cur);
        }
        for (dx, slot) in acc.iter().enumerate() {
            let sx0 = usize::try_from(dx as u64 * u64::from(w) / u64::from(nw)).ok()?;
            let sx1 = usize::try_from((dx as u64 + 1) * u64::from(w) / u64::from(nw))
                .ok()?
                .max(sx0 + 1)
                .min(w as usize);
            let n = rows * (sx1 - sx0) as u64;
            let dst = out_row.get_mut(dx * out_bpp..dx * out_bpp + out_bpp)?;
            for (d, &s) in dst.iter_mut().zip(slot.iter()) {
                *d = ((s + n / 2) / n) as u8;
            }
        }
        // Filter 1 (Sub): fast and compresses charts/screenshots well.
        *sub_row.first_mut()? = 1;
        for i in 0..out_row.len() {
            let v = *out_row.get(i)?;
            let left = if i >= out_bpp {
                *out_row.get(i - out_bpp)?
            } else {
                0
            };
            *sub_row.get_mut(1 + i)? = v.wrapping_sub(left);
        }
        enc.write_all(&sub_row).ok()?;
    }
    let z = enc.finish().ok()?;

    let mut png = Vec::with_capacity(64 + z.len());
    png.extend_from_slice(PNG_SIG);
    let mut ihdr = [0u8; 13];
    ihdr.get_mut(0..4)?.copy_from_slice(&nw.to_be_bytes());
    ihdr.get_mut(4..8)?.copy_from_slice(&nh.to_be_bytes());
    *ihdr.get_mut(8)? = 8;
    *ihdr.get_mut(9)? = if has_alpha { 6 } else { 2 };
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &z);
    push_chunk(&mut png, b"IEND", &[]);
    Some(png)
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

/// Plain text conversion and pure-Rust PNG downscaling to [`MAX_EDGE`].
pub fn extension() -> Rc<dyn Extension> {
    with(Vec::new(), Some(Rc::new(PngResize)))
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
                    Some(small)
                        if small.len() < bytes.len()
                            || small.len() <= log10_host::host::ATTACH_MAX =>
                    {
                        match cx.blobs.put(&small).await {
                            Ok(b) => vec![Part::Attachment {
                                blob: b,
                                media: media.clone(),
                                name: name.clone(),
                            }],
                            Err(_) => vec![part],
                        }
                    }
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

    fn make_png(w: u32, h: u32, color_type: u8, plte: &[u8], raw_rows: &[u8]) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(raw_rows).unwrap();
        let z = enc.finish().unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(PNG_SIG);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&w.to_be_bytes());
        ihdr[4..8].copy_from_slice(&h.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = color_type;
        push_chunk(&mut out, b"IHDR", &ihdr);
        if !plte.is_empty() {
            push_chunk(&mut out, b"PLTE", plte);
        }
        push_chunk(&mut out, b"IDAT", &z);
        push_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[tokio::test(flavor = "current_thread")]
    async fn png_resize_downscales_oversized_png_and_skips_small_ones() {
        let (cell, blobs) = (FakeCell::default(), Mem::default());
        let ext = extension();

        // 2000x1000 solid RGB (100, 150, 200) -> fitted to 1568x784.
        let mut row = Vec::with_capacity(1 + 2000 * 3);
        row.push(0);
        for _ in 0..2000 {
            row.extend_from_slice(&[100, 150, 200]);
        }
        let raw = row.repeat(1000);
        let big = make_png(2000, 1000, 2, &[], &raw);
        let p = admit(&ext, &["image/*"], "image/png", &big, &cell, &blobs).await;
        let [Part::Attachment { blob, .. }] = &p[..] else {
            panic!("{p:?}")
        };
        let out = blobs.get(blob).await.unwrap();
        assert_eq!(&out[..8], PNG_SIG);
        assert_eq!(be_u32(&out, 16), Some(MAX_EDGE));
        assert_eq!(be_u32(&out, 20), Some(784));

        // 800x600 indexed PNG already fits -> unchanged blob.
        let small_raw = vec![0u8; 600 * (1 + 800)];
        let small = make_png(800, 600, 3, &[10, 20, 30], &small_raw);
        let orig = blobs.put(&small).await.unwrap();
        let p2 = admit(&ext, &["image/*"], "image/png", &small, &cell, &blobs).await;
        assert!(matches!(&p2[..], [Part::Attachment { blob, .. }] if *blob == orig));

        // 2000x2000 indexed PNG -> fitted to 1568x1568.
        let mut idx_row = vec![1u8; 1 + 2000];
        idx_row[0] = 0;
        let idx_raw = idx_row.repeat(2000);
        let big_idx = make_png(2000, 2000, 3, &[0, 0, 0, 40, 80, 120], &idx_raw);
        let resized = PngResize.fit("image/png", &big_idx, MAX_EDGE).unwrap();
        assert_eq!(be_u32(&resized, 16), Some(MAX_EDGE));
        assert_eq!(be_u32(&resized, 20), Some(MAX_EDGE));
    }
}
