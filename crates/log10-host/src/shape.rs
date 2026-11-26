//! The one result-shaping function (design §3.7, §3.13 #1): every tool's model-facing text is cut
//! to its head and tail, and the whole of it is kept in the cell where the model can read it.

use crate::cell::Cell;
use crate::tool::Output;
/// What every cut note says after the byte count (`bash` and shaping): how a harness finds a cut result.
pub use log10_cell::CUT;

/// Most bytes of a result the model sees.
pub const LIMIT: usize = 64 * 1024;
const HEAD: usize = 48 * 1024;
const TAIL: usize = 12 * 1024;

fn floor_char(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// `out` with `model` at most [`LIMIT`] bytes. A longer one is spilled whole as `<name>.txt`.
pub async fn shape(mut out: Output, name: &str, cell: &dyn Cell) -> Output {
    let len = out.model.len();
    if len <= LIMIT {
        return out;
    }
    let file = format!("{name}.txt");
    let kept = match cell.spill(&file, &out.model).await {
        Ok(path) => format!("full output: {path}"),
        Err(e) => format!("full output not kept: {e}"),
    };
    let s = &out.model;
    // Cut at line ends (a line is read whole or not at all), never mid-character; text with no
    // newline near the cut is cut at the character instead.
    let mut head_end = floor_char(s, HEAD);
    if let Some(nl) = s.get(..head_end).and_then(|h| h.rfind('\n'))
        && nl + 1 >= HEAD / 2
    {
        head_end = nl + 1;
    }
    let mut tail_start = floor_char(s, len - TAIL);
    if let Some(nl) = s.get(tail_start..).and_then(|t| t.find('\n'))
        && nl < TAIL / 2
    {
        tail_start += nl + 1;
    }
    let head = s.get(..head_end).unwrap_or_default();
    let tail = s.get(tail_start..).unwrap_or_default();
    let cut = len - head.len() - tail.len();
    let mut note = format!("\n[... {cut}{CUT}{kept} ...]\n");
    // The note itself is bounded by the cell's error text; keep the total under the limit.
    note.truncate(floor_char(&note, LIMIT - head.len() - tail.len()));
    out.model = format!("{head}{note}{tail}");
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::MemCell;
    use proptest::prelude::*;

    fn run(s: String) -> (Output, MemCell) {
        let cell = MemCell::default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let o = rt.block_on(shape(Output::ok(s), "c1", &cell));
        (o, cell)
    }

    /// A long body (a `/skill`'s, a log) is cut between lines: the head ends with a whole line
    /// and the tail starts with one; multi-byte text is never split.
    #[test]
    fn a_long_body_is_cut_at_line_ends() {
        let line = "ログの一行 with some ascii text, numbered\n";
        let body = line.repeat(LIMIT / line.len() * 2);
        let (o, _) = run(body);
        let (head, rest) = o.model.split_once("\n[... ").unwrap();
        let (_, tail) = rest.split_once(" ...]\n").unwrap();
        assert!(head.ends_with(line), "head ends mid-line");
        assert!(
            tail.starts_with(line),
            "tail starts mid-line: {:?}",
            tail.get(..40)
        );
        assert!(o.model.len() <= LIMIT);
    }

    #[test]
    fn short_results_pass_unchanged() {
        let (o, cell) = run("hello".into());
        assert_eq!(o.model, "hello");
        assert!(cell.spilled.borrow().is_empty());
    }

    /// Q2: a `read` result (up to 50 KB plus its footer) is never cut by shaping.
    #[test]
    fn a_full_read_arrives_whole_and_a_longer_result_is_spilled_with_its_note() {
        let read = "x".repeat(50 * 1024 + 200);
        let (o, cell) = run(read.clone());
        assert_eq!(o.model, read);
        assert!(cell.spilled.borrow().is_empty());
        let (o, cell) = run("y".repeat(LIMIT + 1));
        assert!(
            o.model
                .contains("bytes cut; full output: .log10/out/c1.txt")
        );
        assert_eq!(cell.spilled.borrow().len(), 1);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn no_result_exceeds_the_limit_and_the_whole_is_kept(
            n in 0usize..200_000, c in prop::sample::select(vec!['a', 'é', '漢', '🦀'])
        ) {
            let s: String = std::iter::repeat_n(c, n).collect();
            let (o, cell) = run(s.clone());
            prop_assert!(o.model.len() <= LIMIT);
            if s.len() > LIMIT {
                let kept = cell.spilled.borrow();
                prop_assert_eq!(kept.get("c1.txt"), Some(&s));
                prop_assert!(o.model.contains(".log10/out/c1.txt"));
                prop_assert!(s.starts_with(o.model.split("\n[...").next().unwrap()));
            } else {
                prop_assert_eq!(o.model, s);
            }
        }
    }
}
