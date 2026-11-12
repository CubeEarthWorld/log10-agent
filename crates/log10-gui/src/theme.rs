//! CSS sizing contract in CSS pixels. DPI is applied once at the viewport boundary.
/// `desktop` excludes the two .75rem outer margins. Solve the CSS font formula once.
pub(crate) fn dock_widths(desktop: f64, zoom: f64) -> (f64, f64, f64) {
    let fs = (zoom * (10. + 0.002 * desktop) / (1. - 0.003 * zoom)).clamp(13. * zoom, 16. * zoom);
    let viewport = desktop + 1.5 * fs;
    (
        fs,
        (viewport * 0.13).clamp(15. * fs, 22. * fs),
        (viewport * 0.20).clamp(21. * fs, 32. * fs),
    )
}
#[cfg(test)]
mod tests {
    #[derive(Debug)]
    struct Widths {
        fs: f64,
        nav: f64,
        cmd: f64,
        drawer: f64,
        conversation: f64,
        overlay: bool,
    }
    fn layout_widths(
        window: f64,
        dpi: f64,
        zoom: f64,
        docked: bool,
        drawer: bool,
        viewer: bool,
    ) -> Widths {
        let width = window / dpi;
        let fs = (10. + 0.002 * width).clamp(13., 16.) * zoom;
        let nav = (width * 0.13).clamp(15. * fs, 22. * fs);
        let cmd = if docked {
            (width * 0.20).clamp(21. * fs, 32. * fs)
        } else {
            0.
        };
        let gutter = (width * 0.016).clamp(24., 56.);
        let dw = (width * 0.22).clamp(21. * fs, 30. * fs);
        let main = width - nav - cmd - 3. * 0.75 * fs;
        let available = main - 2. * gutter - if drawer { dw + gutter } else { 0. };
        let overlay = drawer && available < 32. * fs;
        let conversation = if viewer {
            (46. * fs).min((32. * fs).max(main * 0.45))
        } else {
            (46. * fs).min(if overlay {
                main - 2. * gutter
            } else {
                available
            })
        };
        Widths {
            fs,
            nav,
            cmd,
            drawer: dw,
            conversation,
            overlay,
        }
    }
    #[test]
    fn fluid_sizes_match_installed_css_and_keep_drawers_readable() {
        assert_eq!(super::dock_widths(3440. - 1.5 * 16., 1.), (16., 352., 512.));
        let wide = layout_widths(3440., 1., 1., true, true, false);
        assert_eq!(
            (wide.fs, wide.nav, wide.cmd, wide.drawer, wide.conversation),
            (16., 352., 512., 480., 736.)
        );
        assert!(!wide.overlay);
        let narrow = layout_widths(1440., 1., 1., true, true, false);
        assert!(
            !narrow.overlay,
            "at 1440 px the drawer docks beside a readable conversation"
        );
        for width in [1440., 2560., 3440.] {
            for dpi in [1., 1.5] {
                for zoom in [0.9, 1., 1.15, 1.3] {
                    let w = layout_widths(width, dpi, zoom, true, true, false);
                    assert!(w.overlay || w.conversation >= 32. * w.fs);
                }
            }
        }
        let css = include_str!("../web/tokens.css");
        for token in [
            "clamp(13px,10px + .2vw,16px)",
            "--nav:clamp(15rem,13vw,22rem)",
        ] {
            assert!(css.contains(token));
        }
    }
}
