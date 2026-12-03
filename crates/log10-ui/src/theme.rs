//! CSS sizing contract in CSS pixels. DPI is applied once at the viewport boundary.
/// `desktop` excludes the two .75rem outer margins. Solve the CSS font formula once.
pub(crate) fn dock_widths(desktop: f64, zoom: f64) -> (f64, f64, f64) {
    let fs = (zoom * (8. + 0.001 * desktop) / (1. - 0.0015 * zoom)).clamp(9. * zoom, 11. * zoom);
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
        let fs = (8. + 0.001 * width).clamp(9., 11.) * zoom;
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
        let (fs, nav, cmd) = super::dock_widths(3440. - 1.5 * 11., 1.);
        assert!((fs - 11.).abs() < 1e-9);
        assert!((nav - 242.).abs() < 1e-6);
        assert!((cmd - 352.).abs() < 1e-6);
        let wide = layout_widths(3440., 1., 1., true, true, false);
        assert!((wide.fs - 11.).abs() < 1e-9);
        assert!((wide.nav - 242.).abs() < 1e-6);
        assert!((wide.cmd - 352.).abs() < 1e-6);
        assert!((wide.drawer - 330.).abs() < 1e-6);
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
            "clamp(9px,8px + .1vw,11px)",
            "--nav:clamp(15rem,13vw,22rem)",
        ] {
            assert!(css.contains(token));
        }
    }
}
