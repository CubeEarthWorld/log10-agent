//! The mark at startup: `assets/logo.svg` sampled on a 30 x 30 grid (the 28-unit line is three
//! samples thick) and drawn with half blocks, two sample rows per text row.
use super::md::{Ink, Line, Sty, ink};

const ART: [&str; 15] = [
    " ▄████████████████████████████",
    "███▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀██████████",
    "███              ▄█████▀▀  ███",
    "███           ▄████▀▀      ███",
    "███        ▄████▀▀         ███",
    "███      ▄████▀            ███",
    "███    ▄███▀               ███",
    "███   ████                 ███",
    "███ ▄███▀                  ███",
    "███▄███                    ███",
    "██████                     ███",
    "█████                      ███",
    "████                       ███",
    "████▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄███",
    "████████████████████████████▀",
];
/// The name is written beside this row of the mark, the version on the next.
const NAME_ROW: usize = 6;
const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
/// Columns kept free beside the mark for the name.
const SIDE: usize = 14;

/// The mark with the name and version beside it, then a blank line. Nothing when the terminal is
/// too narrow to hold it unwrapped.
pub(super) fn banner(width: usize) -> Vec<Line> {
    let w = ART.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    if width < w + SIDE {
        return Vec::new();
    }
    let mut lines: Vec<Line> = ART
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut l = Line::new().push(row, ink(Ink::Text));
            let beside = match i.checked_sub(NAME_ROW) {
                Some(0) => Some((
                    "log10",
                    Sty {
                        bold: true,
                        ..ink(Ink::Text)
                    },
                )),
                Some(1) => Some((VERSION, ink(Ink::Dim))),
                _ => None,
            };
            if let Some((s, st)) = beside {
                l.add(&" ".repeat(w - row.chars().count() + 3), ink(Ink::Text));
                l.add(s, st);
            }
            l
        })
        .collect();
    lines.push(Line::new());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::md::layout;

    #[test]
    fn the_mark_is_a_rectangle_of_half_blocks() {
        assert!(
            ART.iter()
                .all(|r| r.chars().all(|c| " ▀▄█".contains(c)) && r.chars().count() <= 30)
        );
        assert_eq!(ART.iter().map(|r| r.chars().count()).max(), Some(30));
    }

    #[test]
    fn every_row_prints_unwrapped_and_a_narrow_terminal_prints_nothing() {
        let lines = banner(80);
        assert_eq!(lines.len(), ART.len() + 1);
        for (l, row) in lines.iter().zip(ART) {
            let rows = layout(l, 80);
            assert_eq!(rows.len(), 1);
            let text: String = rows.iter().flatten().map(|c| c.0).collect();
            assert!(text.starts_with(row), "{text:?}");
        }
        let beside: String = lines.get(NAME_ROW).map(Line::text).unwrap_or_default();
        assert!(beside.ends_with("log10"));
        assert!(banner(30 + SIDE - 1).is_empty());
        assert!(!banner(30 + SIDE).is_empty());
    }
}
