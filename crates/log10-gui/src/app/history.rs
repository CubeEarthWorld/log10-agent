//! The bounded Log reader of one conversation: today's `history.rs` without polling and without
//! JSON. Reads are driven by `Facts.head` (`observe`) and by paging; every read is tied to the
//! `RequestId` it was sent with, so a reply that is not the one in flight (hidden, switched,
//! superseded) is ignored (generation rule). Entries are immutable, so a row already read keeps its
//! body when the window shifts.
use super::{
    action::{BodyPage, HostError, LogPage},
    control::RequestId,
    state::Row,
};
use crate::link::error_code::ErrorCode;
use std::rc::Rc;

/// Headers per page.
pub(crate) const PAGE: usize = 16;
/// Body bytes per chunk (plus up to 3 bytes of overlap to complete a split UTF-8 character).
pub(crate) const BODY_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Query {
    Page { cursor: Option<u64> },
    Body { entry: u64, offset: u64 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Read {
    pub generation: u64,
    pub query: Query,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    Pending(Query),
    Sent(RequestId, Query),
    Paint(Option<u64>),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    generation: u64,
    work: Option<Work>,
    hidden: bool,
    want_latest: bool,
    want_more: bool,
    pub viewer: Option<Viewer>,
    pub head: Option<u64>,
    pub cursor: Option<u64>,
    pub older: Option<u64>,
    pub rows: Vec<Row>,
    pub running: bool,
    pub status: String,
}
#[derive(Clone, Debug)]
pub(crate) struct Viewer {
    pub entry: u64,
    pub pages: Vec<Rc<String>>,
    pub next: u64,
    pub eof: bool,
}
impl History {
    pub fn open(&mut self, entry: u64) {
        if self.viewer.as_ref().is_some_and(|v| v.entry == entry) {
            return;
        }
        if let Some(row) = self.rows.iter().find(|r| {
            r.id == entry
                && r.body
                && r.text
                    .as_deref()
                    .is_none_or(|text| crate::text::has_content(text))
        }) {
            self.viewer = Some(Viewer {
                entry,
                pages: row.text.iter().cloned().collect(),
                next: row.next,
                eof: row.eof,
            });
        }
    }
    pub fn more(&mut self) -> Result<(), ErrorCode> {
        self.want_more = true;
        self.schedule()?;
        Ok(())
    }
    pub fn hidden(&self) -> bool {
        self.hidden
    }
    /// Rows that are not on screen need no frame to pace their reads: release a paint wait.
    pub fn unpaced(&mut self) {
        if matches!(self.work, Some(Work::Paint(_))) {
            self.work = None;
            let _ = self.schedule();
        }
    }
    /// The first page is in and every row has its first body chunk: nothing on screen is a placeholder.
    pub fn settled(&self) -> bool {
        self.cursor.is_some() && self.rows.iter().all(|row| !row.body || row.text.is_some())
    }
    /// A read is queued or in flight.
    fn begin(&mut self, query: Query) -> Result<(), ErrorCode> {
        if matches!(self.work, Some(Work::Paint(_))) {
            return Ok(());
        }
        self.generation = self.generation.checked_add(1).ok_or(ErrorCode::Other)?;
        self.work = Some(Work::Pending(query));
        Ok(())
    }
    /// Show the newest page (no-op while the Log is empty).
    pub fn latest(&mut self) -> Result<(), ErrorCode> {
        match self.head {
            Some(head) => self.begin(Query::Page { cursor: Some(head) }),
            None => Ok(()),
        }
    }
    pub fn older(&mut self) -> Result<(), ErrorCode> {
        match self.older {
            Some(cursor) => self.begin(Query::Page {
                cursor: Some(cursor),
            }),
            None => Ok(()),
        }
    }
    /// Read the body chunk of a visible entry starting at `offset`. A user read waits for the frame
    /// that carries the previous chunk exactly like the automatic path: it is queued only from `none`
    /// and otherwise left for the next schedule (`Frames.userBodyFixed`).
    #[cfg(test)]
    fn body(&mut self, entry: u64, offset: u64) -> Result<(), ErrorCode> {
        if !self.rows.iter().any(|row| row.id == entry && row.body) {
            return Err(ErrorCode::Invalid);
        }
        if self.work.is_some() {
            return Ok(());
        }
        self.begin(Query::Body { entry, offset })
    }
    /// Drop any queued or in-flight read; a reply to it is ignored. A dropped read of the newest page is remembered.
    pub fn suspend(&mut self) -> Result<(), ErrorCode> {
        if matches!(self.work, Some(Work::Paint(_))) {
            return Ok(());
        }
        self.generation = self.generation.checked_add(1).ok_or(ErrorCode::Other)?;
        if let Some(Work::Pending(Query::Page { cursor }) | Work::Sent(_, Query::Page { cursor })) =
            self.work
            && cursor == self.head
            && cursor.is_some()
        {
            self.want_latest = true;
        }
        self.work = None;
        Ok(())
    }
    /// The session pane is closed: the bodies are read again when it reopens.
    pub fn drop_text(&mut self) {
        for row in &mut self.rows {
            row.text = None;
        }
    }
    pub fn visibility(&mut self, hidden: bool) -> Result<(), ErrorCode> {
        if self.hidden == hidden {
            return Ok(());
        }
        self.suspend()?;
        // R10: the rows keep their text while hidden (a minimized window shows no placeholders when it
        // returns); a closed pane drops it with `drop_text`, so reopening hydrates one frame at a time.
        self.hidden = hidden;
        if !hidden {
            self.schedule()?;
        }
        Ok(())
    }
    /// A pushed Host fact. Returns true when something shown changed. A view that follows the newest
    /// page reads the new head; one that paged back stays where it is.
    pub fn observe(
        &mut self,
        head: Option<u64>,
        running: bool,
        status: &str,
    ) -> Result<bool, ErrorCode> {
        let changed = self.head != head || self.running != running || self.status != status;
        // No page yet (the first read may still be in flight) counts as following: otherwise a head
        // that moves before the first page lands is never read and the final reply stays missing.
        let following = self.cursor.is_none()
            || self.cursor == self.head && self.rows.iter().all(|row| row.offset == 0);
        if self.status != status {
            self.status = status.to_owned();
        }
        self.running = running;
        if self.head != head {
            self.head = head;
            if following && self.cursor != self.head {
                self.want_latest = true;
            }
        }
        self.schedule()?;
        Ok(changed)
    }
    fn next_body(&mut self) -> Result<(), ErrorCode> {
        if let Some(row) = self.rows.iter().find(|row| row.body && row.text.is_none()) {
            let (entry, offset) = (row.id, row.offset);
            self.begin(Query::Body { entry, offset })?;
        }
        Ok(())
    }
    /// Decide the next read when none is in flight (the caller then takes it with `pending`).
    pub fn schedule(&mut self) -> Result<(), ErrorCode> {
        if matches!(self.work, Some(Work::Sent(..) | Work::Paint(_))) {
            return Ok(());
        }
        if self.want_latest {
            self.want_latest = false;
            if let Some(head) = self.head {
                return self.begin(Query::Page { cursor: Some(head) });
            }
        }
        if self.work.is_none() && self.want_more {
            self.want_more = false;
            if let Some(v) = &self.viewer
                && !v.eof
            {
                let (entry, offset) = (v.entry, v.next);
                self.begin(Query::Body { entry, offset })?;
                return Ok(());
            }
        }
        if self.work.is_none() {
            self.next_body()?;
        }
        Ok(())
    }
    /// The read to send now, if any. It stays queued until `sent`, so a refused request retries later.
    pub fn pending(&self) -> Option<Read> {
        if self.hidden {
            return None;
        }
        match self.work {
            Some(Work::Pending(query)) => Some(Read {
                generation: self.generation,
                query,
            }),
            _ => None,
        }
    }
    pub fn sent(&mut self, read: Read, id: RequestId) {
        if read.generation == self.generation && self.work == Some(Work::Pending(read.query)) {
            self.work = Some(Work::Sent(id, read.query));
        }
    }
    fn take(&mut self, id: RequestId) -> Option<Query> {
        match self.work {
            Some(Work::Sent(sent, query)) if sent == id => {
                self.work = None;
                Some(query)
            }
            _ => None,
        }
    }
    /// A page reply. `Ok(false)`: not the read in flight (ignored).
    pub fn accept_page(&mut self, id: RequestId, page: LogPage) -> Result<bool, ErrorCode> {
        let Some(query) = self.take(id) else {
            return Ok(false);
        };
        let Query::Page { cursor } = query else {
            return Err(ErrorCode::Invalid);
        };
        if page.entries.len() > PAGE || page.head != cursor {
            return Err(ErrorCode::Invalid);
        }
        let mut rows = Vec::with_capacity(page.entries.len());
        for entry in page.entries {
            // Peer names come from other sessions: show them sanitized and bounded.
            let peer = entry.peer.map(|from| {
                Rc::<str>::from(
                    crate::compat::sanitize_field(&from)
                        .chars()
                        .take(80)
                        .collect::<String>(),
                )
            });
            rows.push(Row {
                id: entry.id,
                kind: entry.kind,
                tool: entry.tool,
                peer,
                body: entry.body,
                text: None,
                offset: 0,
                next: 0,
                eof: true,
            });
        }
        rows.reverse();
        for row in &mut rows {
            if let Some(prev) = self
                .rows
                .iter()
                .find(|prev| prev.id == row.id && prev.body == row.body)
            {
                row.text = prev.text.clone();
                row.offset = prev.offset;
                row.next = prev.next;
                row.eof = prev.eof;
            }
        }
        self.cursor = page.head;
        self.older = page.next;
        self.rows = rows;
        self.work = Some(Work::Paint(None));
        Ok(true)
    }
    pub fn accept_body(&mut self, id: RequestId, body: BodyPage) -> Result<bool, ErrorCode> {
        let Some(query) = self.take(id) else {
            return Ok(false);
        };
        let Query::Body { entry, offset } = query else {
            return Err(ErrorCode::Invalid);
        };
        let start = offset.saturating_sub(3);
        let prefix = (offset - start) as usize;
        let max = BODY_BYTES + prefix;
        let bytes = body.bytes;
        if body.entry != entry || body.offset != start || bytes.len() > max || bytes.len() < prefix
        {
            return Err(ErrorCode::Invalid);
        }
        if body.next
            != start
                .checked_add(bytes.len() as u64)
                .ok_or(ErrorCode::Invalid)?
            || body.eof != (bytes.len() < max)
        {
            return Err(ErrorCode::Invalid);
        }
        let mut boundary = prefix;
        while boundary > 0 && bytes.get(boundary).is_some_and(|b| b & 0xc0 == 0x80) {
            boundary -= 1;
        }
        let text = page_text(&bytes[boundary..], body.eof);
        if let Some(viewer) = &mut self.viewer
            && viewer.entry == entry
            && offset == viewer.next
        {
            viewer.pages.push(Rc::new(text.clone()));
            viewer.next = body.next;
            viewer.eof = body.eof;
            if offset > 0 || !self.rows.iter().any(|r| r.id == entry) {
                self.work = Some(Work::Paint(None));
                return Ok(true);
            }
        }
        let row = self
            .rows
            .iter_mut()
            .find(|row| row.id == entry)
            .ok_or(ErrorCode::Invalid)?;
        row.text = Some(Rc::new(text));
        row.offset = offset;
        row.next = body.next;
        row.eof = body.eof;
        self.work = Some(Work::Paint(None));
        Ok(true)
    }
    /// Only the exact frame carrying the accepted row releases the next read.
    pub fn rendered(&mut self, sequence: u64) {
        if self.work == Some(Work::Paint(None)) {
            self.work = Some(Work::Paint(Some(sequence)));
        }
    }
    pub fn acknowledge(&mut self, sequence: u64) {
        if self.work == Some(Work::Paint(Some(sequence))) {
            self.work = None;
            let _ = self.schedule();
        }
    }
    /// A failed read. A body that cannot be read becomes a bracketed note so it is not retried forever.
    /// Returns true when a row changed.
    pub fn fail(&mut self, id: RequestId, error: &HostError) -> bool {
        let Some(query) = self.take(id) else {
            return false;
        };
        let mut changed = false;
        if let Query::Body { entry, .. } = query
            && let Some(row) = self.rows.iter_mut().find(|row| row.id == entry)
            && row.text.is_none()
        {
            let note = if error.detail.is_empty() {
                format!("{:?}", error.code)
            } else {
                error.detail.clone()
            };
            let mut end = note.len().min(BODY_BYTES - 2);
            while !note.is_char_boundary(end) {
                end -= 1;
            }
            row.text = Some(Rc::new(format!("[{}]", &note[..end])));
            row.eof = true;
            changed = true;
        }
        if changed {
            self.work = Some(Work::Paint(None));
        } else {
            let _ = self.schedule();
        }
        changed
    }
}
/// UTF-8 text of a chunk; an incomplete trailing character is left for the next chunk's overlap.
fn page_text(bytes: &[u8], eof: bool) -> String {
    let mut end = bytes.len();
    if !eof && !bytes.is_empty() {
        let mut lead = bytes.len() - 1;
        while lead > 0 && bytes[lead] & 0xc0 == 0x80 {
            lead -= 1;
        }
        let width = match bytes[lead] {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 1,
        };
        if lead + width > bytes.len() {
            end = lead;
        }
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::super::{action::PageEntry, state::RowKind};
    use super::*;
    fn id(n: u32) -> RequestId {
        RequestId(n)
    }
    fn entry(id: u64, body: bool) -> PageEntry {
        PageEntry {
            id,
            kind: RowKind::User,
            tool: None,
            peer: None,
            body,
        }
    }
    fn page(head: u64, next: Option<u64>, entries: Vec<PageEntry>) -> LogPage {
        LogPage {
            entries,
            head: Some(head),
            next,
        }
    }
    fn take(history: &mut History, n: u32) -> (Read, RequestId) {
        history.rendered(1);
        history.acknowledge(1);
        history.schedule().unwrap();
        let read = history.pending().expect("pending read");
        history.sent(read, id(n));
        (read, id(n))
    }
    fn load_page(history: &mut History, head: u64, n: u32) {
        history.observe(Some(head), false, "stopped").unwrap();
        let (_, request) = take(history, n);
        history
            .accept_page(
                request,
                page(
                    head,
                    head.checked_sub(1).filter(|n| *n > 0),
                    vec![entry(head, true)],
                ),
            )
            .unwrap();
    }
    #[test]
    fn rows_that_are_not_drawn_read_on_without_waiting_for_a_frame() {
        let mut history = History::default();
        load_page(&mut history, 3, 1);
        assert!(!history.settled());
        history.schedule().unwrap();
        assert!(
            history.pending().is_none(),
            "waits for a frame to paint the page"
        );
        history.unpaced();
        let read = history.pending().expect("the next body is read at once");
        assert!(matches!(read.query, Query::Body { entry: 3, .. }));
    }
    fn body(entry: u64, offset: u64, source: &[u8]) -> BodyPage {
        let start = offset.saturating_sub(3) as usize;
        let max = BODY_BYTES + (offset as usize - start);
        let bytes = source[start.min(source.len())..source.len().min(start + max)].to_vec();
        BodyPage {
            entry,
            offset: start as u64,
            next: (start + bytes.len()) as u64,
            eof: bytes.len() < max,
            bytes,
        }
    }
    #[test]
    fn tool_page_caches_survive_changed_fold_containers() {
        let row = |id, kind| Row {
            id,
            kind,
            tool: None,
            peer: None,
            body: true,
            text: Some(Rc::new("cached".into())),
            offset: 4096,
            next: 8192,
            eof: false,
        };
        let mut history = History {
            head: Some(8),
            rows: vec![
                row(1, RowKind::ToolUse),
                row(2, RowKind::ToolResult),
                row(3, RowKind::Assistant),
                row(4, RowKind::ToolUse),
                row(5, RowKind::ToolResult),
                row(6, RowKind::ToolUse),
                row(7, RowKind::ToolResult),
            ],
            ..History::default()
        };
        history.latest().unwrap();
        let (_, request) = take(&mut history, 1);
        let entries = history.rows[3..]
            .iter()
            .rev()
            .map(|r| PageEntry {
                id: r.id,
                kind: r.kind,
                tool: None,
                peer: None,
                body: true,
            })
            .collect();
        history
            .accept_page(request, page(8, None, entries))
            .unwrap();
        assert!(
            history
                .rows
                .iter()
                .all(|r| r.text.is_some() && r.offset == 4096)
        );
        assert!(history.pending().is_none());
        history.rendered(1);
        history.acknowledge(1);
        assert!(
            history.pending().is_none(),
            "short tool rows do not require rehydrating moved result bodies"
        );

        let mut history = History {
            head: Some(8),
            rows: vec![
                row(1, RowKind::ToolUse),
                row(2, RowKind::ToolResult),
                row(3, RowKind::ToolUse),
                row(4, RowKind::ToolResult),
            ],
            ..History::default()
        };
        history.latest().unwrap();
        let (_, request) = take(&mut history, 1);
        let entries = history.rows[1..]
            .iter()
            .rev()
            .map(|r| PageEntry {
                id: r.id,
                kind: r.kind,
                tool: None,
                peer: None,
                body: true,
            })
            .collect();
        history
            .accept_page(request, page(8, None, entries))
            .unwrap();
        assert!(
            history
                .rows
                .iter()
                .all(|r| r.text.as_deref().is_some_and(|s| s == "cached")),
            "sliding within the same container does not reread cached bodies"
        );
    }
    #[test]
    fn viewer_scroll_appends_utf8_pages_only_after_the_exact_paint_ack() {
        let mut history = History::default();
        load_page(&mut history, 3, 1);
        let source = format!("aa{}", "界".repeat(4000));
        let (_, request) = take(&mut history, 2);
        history
            .accept_body(request, body(3, 0, source.as_bytes()))
            .unwrap();
        history.open(3);
        let original = history.rows[0].text.clone().unwrap();
        history.more().unwrap();
        assert!(
            history.pending().is_none(),
            "the page is still awaiting paint"
        );
        history.rendered(5);
        history.acknowledge(4);
        assert!(history.pending().is_none());
        history.acknowledge(5);
        let mut n = 3;
        while !history.viewer.as_ref().unwrap().eof {
            let (read, request) = take(&mut history, n);
            n += 1;
            let Query::Body { entry, offset } = read.query else {
                panic!("viewer body")
            };
            history
                .accept_body(request, body(entry, offset, source.as_bytes()))
                .unwrap();
            history.more().unwrap();
        }
        assert_eq!(
            history
                .viewer
                .as_ref()
                .unwrap()
                .pages
                .iter()
                .map(|p| p.as_str())
                .collect::<String>(),
            source
        );
        assert!(
            Rc::ptr_eq(history.rows[0].text.as_ref().unwrap(), &original),
            "scrolling never replaces the tool argument summary"
        );
    }
    #[test]
    fn utf8_pages_advance_decoded_bytes_without_cutting_or_replacing_split_characters() {
        for source in ["界".repeat(2733), format!("aa{}", "😀".repeat(2050))] {
            let mut history = History::default();
            load_page(&mut history, 3, 1);
            let mut joined = String::new();
            let mut n = 2;
            loop {
                let (read, request) = take(&mut history, n);
                n += 1;
                let Query::Body { entry, offset } = read.query else {
                    panic!("body request")
                };
                history
                    .accept_body(request, body(entry, offset, source.as_bytes()))
                    .unwrap();
                let row = &history.rows[0];
                joined.push_str(row.text.as_ref().unwrap());
                if row.eof {
                    assert_eq!(row.next, source.len() as u64);
                    break;
                }
                let next = row.next;
                history.rendered(1);
                history.acknowledge(1);
                history.body(entry, next).unwrap();
            }
            assert_eq!(joined, source);
        }
        let mut history = History::default();
        load_page(&mut history, 3, 1);
        let source = vec![b'a'; BODY_BYTES];
        let (_, request) = take(&mut history, 2);
        history.accept_body(request, body(3, 0, &source)).unwrap();
        assert!(!history.rows[0].eof);
        assert_eq!(history.rows[0].next, 4096);
        history.rendered(1);
        history.acknowledge(1);
        history.body(3, 4096).unwrap();
        let (_, request) = take(&mut history, 3);
        history
            .accept_body(request, body(3, 4096, &source))
            .unwrap();
        assert!(history.rows[0].eof);
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("")
        );
        assert_eq!(history.rows[0].next, 4096);
    }
    /// `Frames.userBodyFixed`: a user body read queues only from `none`, so it waits for the frame
    /// that carries the previous chunk like the automatic path and cannot pile chunks into it.
    #[test]
    fn user_body_fixed_keeps_gated() {
        let mut history = History::default();
        load_page(&mut history, 3, 1);
        history.body(3, BODY_BYTES as u64).unwrap();
        assert!(
            history.pending().is_none(),
            "a user read entered the frame that was waiting"
        );
        history.rendered(1);
        history.acknowledge(1);
        let source = vec![b'a'; BODY_BYTES * 3];
        let (_, request) = take(&mut history, 2);
        history.accept_body(request, body(3, 0, &source)).unwrap();
        history.rendered(1);
        history.acknowledge(1);
        history.body(3, BODY_BYTES as u64).unwrap();
        let (_, request) = take(&mut history, 3);
        history.body(3, (BODY_BYTES * 2) as u64).unwrap();
        assert!(
            history
                .accept_body(request, body(3, BODY_BYTES as u64, &source))
                .unwrap(),
            "the sent read stays the owner"
        );
        assert_eq!(history.rows[0].offset, BODY_BYTES as u64);
    }
    #[test]
    fn unchanged_heads_read_nothing_and_new_heads_preserve_older_page_and_body_offset() {
        let mut history = History::default();
        load_page(&mut history, 9, 1);
        let source = vec![b'a'; BODY_BYTES * 3];
        let (_, request) = take(&mut history, 2);
        history.accept_body(request, body(9, 0, &source)).unwrap();
        history.observe(Some(9), true, "completed").unwrap();
        assert!(
            history.pending().is_none(),
            "an unchanged head must not read"
        );
        history.rendered(1);
        history.acknowledge(1);
        history.body(9, 4096).unwrap();
        let (_, request) = take(&mut history, 3);
        history
            .accept_body(request, body(9, 4096, &source))
            .unwrap();
        // The row's second chunk is shown, so the view no longer follows: a new head reads nothing.
        history.observe(Some(10), true, "completed").unwrap();
        assert_eq!(history.cursor, Some(9));
        assert!(history.pending().is_none());
        assert_eq!(history.rows[0].offset, 4096);
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("a".repeat(4096).as_str())
        );
        history.older = Some(3);
        history.rendered(1);
        history.acknowledge(1);
        history.older().unwrap();
        let (_, request) = take(&mut history, 4);
        history
            .accept_page(request, page(3, Some(2), vec![entry(3, false)]))
            .unwrap();
        history.observe(Some(11), true, "completed").unwrap();
        assert_eq!(history.cursor, Some(3));
        assert_eq!(history.older, Some(2));
        assert_eq!(history.rows[0].id, 3);
    }
    #[test]
    fn a_following_view_reads_each_new_head_once() {
        let mut history = History::default();
        load_page(&mut history, 2, 1);
        history.rendered(1);
        history.acknowledge(1);
        history.observe(Some(3), true, "running").unwrap();
        let read = history.pending().unwrap();
        assert_eq!(read.query, Query::Page { cursor: Some(3) });
        history.sent(read, id(2));
        history.observe(Some(3), true, "running").unwrap();
        assert!(history.pending().is_none(), "a read is already in flight");
    }
    #[test]
    fn a_head_that_moves_while_the_first_page_is_in_flight_is_read_after_it() {
        let mut history = History::default();
        history.observe(Some(1), true, "running").unwrap();
        history.latest().unwrap();
        let first = history.pending().unwrap();
        history.sent(first, id(1));
        // The run ends (final reply appended) before the first page lands.
        history.observe(Some(3), false, "stopped").unwrap();
        assert!(
            history
                .accept_page(id(1), page(1, None, vec![entry(1, false)]))
                .unwrap()
        );
        history.rendered(1);
        history.acknowledge(1);
        assert_eq!(
            history.pending().map(|read| read.query),
            Some(Query::Page { cursor: Some(3) }),
            "the final head is read, not left behind"
        );
    }
    #[test]
    fn hidden_invalidation_discards_old_replies_and_a_new_owner_keeps_working() {
        let mut history = History::default();
        history.observe(Some(9), false, "stopped").unwrap();
        let (_, old) = take(&mut history, 1);
        history.visibility(true).unwrap();
        assert!(history.pending().is_none());
        history.visibility(false).unwrap();
        let current = history
            .pending()
            .expect("the dropped newest-page read comes back");
        assert_eq!(current.query, Query::Page { cursor: Some(9) });
        history.sent(current, id(2));
        assert!(
            !history
                .accept_page(old, page(9, None, vec![entry(9, true)]))
                .unwrap(),
            "a reply to the dropped read"
        );
        assert!(history.rows.is_empty());
        assert!(
            history
                .accept_page(id(2), page(9, None, vec![entry(9, true)]))
                .unwrap()
        );
        history.rendered(1);
        history.acknowledge(1);
        let read = history.pending().unwrap();
        assert_eq!(
            read.query,
            Query::Body {
                entry: 9,
                offset: 0
            }
        );
        history.sent(read, id(3));
        assert!(!history.accept_body(old, body(9, 0, b"late")).unwrap());
        assert!(history.rows[0].text.is_none());
        history.accept_body(id(3), body(9, 0, b"current")).unwrap();
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("current")
        );
    }
    #[test]
    fn a_queued_read_survives_refusal_and_a_later_read_supersedes_it() {
        let mut history = History::default();
        history.observe(Some(5), false, "stopped").unwrap();
        let first = history.pending().unwrap();
        assert_eq!(
            history.pending(),
            Some(first),
            "a refused request retries the same read"
        );
        history.rendered(1);
        history.acknowledge(1);
        history.latest().unwrap();
        let second = history.pending().unwrap();
        assert!(second.generation > first.generation);
        history.sent(first, id(1));
        assert!(
            history.pending().is_some(),
            "an old Read cannot claim the new owner's slot"
        );
        history.sent(second, id(2));
        assert!(!history.accept_page(id(1), page(5, None, vec![])).unwrap());
        assert!(history.accept_page(id(2), page(5, None, vec![])).unwrap());
    }
    #[test]
    fn malformed_body_and_oversized_pages_never_overwrite_the_accepted_row() {
        let mut history = History::default();
        load_page(&mut history, 9, 1);
        let (_, request) = take(&mut history, 2);
        history.accept_body(request, body(9, 0, b"safe")).unwrap();
        let invalid = [
            BodyPage {
                entry: 9,
                offset: 0,
                bytes: vec![],
                next: 1,
                eof: true,
            },
            BodyPage {
                entry: 8,
                offset: 0,
                bytes: vec![],
                next: 0,
                eof: true,
            },
            BodyPage {
                entry: 9,
                offset: 0,
                bytes: b"a".to_vec(),
                next: 2,
                eof: true,
            },
        ];
        for (n, invalid) in invalid.into_iter().enumerate() {
            history.rendered(1);
            history.acknowledge(1);
            history.body(9, 0).unwrap();
            let (_, request) = take(&mut history, 10 + n as u32);
            assert!(history.accept_body(request, invalid).is_err());
            assert_eq!(
                history.rows[0].text.as_ref().map(|text| text.as_str()),
                Some("safe")
            );
            assert_eq!(history.rows[0].next, 4);
        }
        history.rendered(1);
        history.acknowledge(1);
        history.latest().unwrap();
        let (_, request) = take(&mut history, 20);
        let big = (0..17).map(|n| entry(n, false)).collect();
        assert!(history.accept_page(request, page(9, Some(8), big)).is_err());
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("safe")
        );
        history.rendered(1);
        history.acknowledge(1);
        history.body(9, 0).unwrap();
        let (_, request) = take(&mut history, 21);
        assert!(!history.fail(
            request,
            &HostError::new(ErrorCode::Io, "entry body was dropped")
        ));
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("safe")
        );
        let mut history = History::default();
        load_page(&mut history, 3, 1);
        let (_, request) = take(&mut history, 2);
        assert!(history.fail(
            request,
            &HostError::new(ErrorCode::Io, "entry body was dropped")
        ));
        assert_eq!(
            history.rows[0].text.as_ref().map(|text| text.as_str()),
            Some("[entry body was dropped]")
        );
        assert!(history.pending().is_none(), "a failed body is not retried");
    }
    #[test]
    fn peer_observations_carry_their_sanitized_sender() {
        let mut history = History::default();
        history.observe(Some(2), false, "stopped").unwrap();
        let (_, request) = take(&mut history, 1);
        let peer = PageEntry {
            id: 2,
            kind: RowKind::Observation,
            tool: None,
            peer: Some("bob\u{1b}[2J#abcd".into()),
            body: false,
        };
        history
            .accept_page(request, page(2, None, vec![peer, entry(1, false)]))
            .unwrap();
        assert_eq!(history.rows[0].peer, None);
        let shown = history.rows[1].peer.clone().unwrap();
        assert!(shown.contains("bob") && shown.contains("#abcd") && !shown.contains('\u{1b}'));
    }
    #[test]
    fn a_new_head_reads_only_new_bodies() {
        let mut history = History::default();
        history.observe(Some(2), false, "stopped").unwrap();
        let (_, request) = take(&mut history, 1);
        history
            .accept_page(request, page(2, None, vec![entry(2, true), entry(1, true)]))
            .unwrap();
        for n in 0..2 {
            let (read, request) = take(&mut history, 2 + n);
            let Query::Body { entry, .. } = read.query else {
                panic!("body")
            };
            history
                .accept_body(request, body(entry, 0, b"text"))
                .unwrap();
        }
        let kept = history
            .rows
            .iter()
            .map(|row| row.text.clone().unwrap())
            .collect::<Vec<_>>();
        history.observe(Some(3), false, "stopped").unwrap();
        let (_, request) = take(&mut history, 10);
        history
            .accept_page(
                request,
                page(3, Some(1), vec![entry(3, true), entry(2, true)]),
            )
            .unwrap();
        history.rendered(1);
        history.acknowledge(1);
        let read = history.pending().unwrap();
        assert_eq!(
            read.query,
            Query::Body {
                entry: 3,
                offset: 0
            },
            "an unchanged entry was read again"
        );
        assert!(
            Rc::ptr_eq(
                history
                    .rows
                    .iter()
                    .find(|row| row.id == 2)
                    .unwrap()
                    .text
                    .as_ref()
                    .unwrap(),
                &kept[1]
            ),
            "the kept body was copied"
        );
    }
}
