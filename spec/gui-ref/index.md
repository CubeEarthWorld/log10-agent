# GUI / TUI reference images (G0)

Rendered from the legacy checkout (the old `log10-gui` Dioxus components, real code, fixture data) with
`cargo test -p log10-gui --lib --features desktop preview` and `LOG10_PREVIEW_DIR` set, then screenshotted with
headless Edge at 1280x800 (CSS from `web/*.css` of the legacy tree). Reference only: layout, hierarchy, copy.
Names: `<screen>-<light|dark>.png`; `ja` = Japanese UI, `idle`/`card` = without/with an approval card.

- Main (3 panes: projects/sessions, chat, bubble diagram): `main-ja-idle`, `main-ja-card`, `main-en-idle`
- Command pane: `command-overview`, `r1-command`, `r1-idle`
- Approval: `r1-approval`; tool groups: `r1-tools-collapsed`, `r1-tools-expanded-viewer`, `tool-groups`; models: `r1-models`
- Dialogs: `picker-ja-idle`, `picker-empty-ja-idle`, `session-picker-ja-idle`
- Settings: `settings-ja-idle`, `settings-add-ja-idle`, `settings-add-key-ja-idle`, `settings-permissions-ja-idle`,
  `settings-probe-ok-ja-idle`, `settings-probe-auth-ja-idle`, `settings-empty-ja-idle`
- Dock: `dock-ja-card`, `dock-group-ja-idle`, `dock-remember-ja-idle`
- Old TUI (text captures from the real renderer): `tui.txt`, `tui-states.txt`, `tui-flow.txt`, `tui-approval-states.txt`

The other ~230 states (en, card/idle, every settings sub-state) regenerate with the command above.
