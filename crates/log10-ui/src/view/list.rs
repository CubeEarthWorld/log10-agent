//! A virtual list of fixed-height rows: only the rows in view (plus a margin) exist in the DOM
//! (ui.md §5 "軽さ"; G0 measured 1,000 rows under a 20 rows/s stream). Row positions are style
//! properties, not a `style` attribute, so the page's CSP needs no 'unsafe-inline'.
use dioxus::prelude::*;

const OVERSCAN: usize = 6;

/// The window of rows `[first, last)` to draw for a scroll position.
pub(crate) fn window(count: usize, row_h: f64, top: f64, view_h: f64) -> (usize, usize) {
    if count == 0 || !row_h.is_finite() || row_h <= 0. {
        return (0, 0);
    }
    let at = |px: f64| {
        if !px.is_finite() || px <= 0. {
            0
        } else {
            (px / row_h) as usize
        }
    };
    let first = at(top).saturating_sub(OVERSCAN).min(count);
    let last = at(top + view_h.max(0.))
        .saturating_add(OVERSCAN)
        .saturating_add(1)
        .min(count);
    (first, last.max(first))
}

#[component]
pub(crate) fn VirtualList(
    count: usize,
    row: Callback<usize, Element>,
    #[props(default = 28.)] row_h: f64,
) -> Element {
    let mut top = use_signal(|| 0.0_f64);
    let mut view_h = use_signal(|| 800.0_f64);
    let (first, last) = window(count, row_h, top(), view_h());
    rsx! {
        div {
            class: "g-list",
            role: "list",
            onscroll: move |e| {
                let next_top = e.data().scroll_top();
                let next_h = f64::from(e.data().client_height());
                let cur_win = window(count, row_h, *top.peek(), *view_h.peek());
                let next_win = window(count, row_h, next_top, next_h);
                if next_win != cur_win {
                    top.set(next_top);
                    if (*view_h.peek() - next_h).abs() > f64::EPSILON {
                        view_h.set(next_h);
                    }
                }
            },
            div { class: "g-rows", height: "{count as f64 * row_h}px",
                for i in first..last {
                    div {
                        key: "{i}",
                        class: "g-row",
                        role: "listitem",
                        top: "{i as f64 * row_h}px",
                        height: "{row_h}px",
                        {row.call(i)}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::window;

    #[test]
    fn the_window_covers_the_view_and_stays_in_range() {
        assert_eq!(window(1000, 28., 0., 280.), (0, 17));
        assert_eq!(window(1000, 28., 2800., 280.), (94, 117));
        assert_eq!(window(1000, 28., 1e9, 280.), (1000, 1000));
        assert_eq!(window(0, 28., 0., 280.), (0, 0));
        assert_eq!(window(5, 28., -50., 280.), (0, 5));
        assert_eq!(window(10, 0., 0., 280.), (0, 0));
        assert_eq!(window(10, f64::NAN, 0., 280.), (0, 0));
        assert_eq!(window(10, 28., f64::INFINITY, 280.), (0, 7));
        assert_eq!(window(10, 28., 1e20, 280.), (10, 10));
    }
}
