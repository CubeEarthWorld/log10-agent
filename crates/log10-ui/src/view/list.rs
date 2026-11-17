//! A virtual list of fixed-height rows: only the rows in view (plus a margin) exist in the DOM
//! (ui.md §5 "軽さ"; G0 measured 1,000 rows under a 20 rows/s stream). Row positions are style
//! properties, not a `style` attribute, so the page's CSP needs no 'unsafe-inline'.
use dioxus::prelude::*;

const OVERSCAN: usize = 6;

/// The window of rows `[first, last)` to draw for a scroll position.
pub(crate) fn window(count: usize, row_h: f64, top: f64, view_h: f64) -> (usize, usize) {
    let at = |px: f64| (px.max(0.) / row_h) as usize;
    let first = at(top).saturating_sub(OVERSCAN).min(count);
    let last = (at(top + view_h) + OVERSCAN + 1).min(count);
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
                top.set(e.data().scroll_top());
                view_h.set(f64::from(e.data().client_height()));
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
    }
}
