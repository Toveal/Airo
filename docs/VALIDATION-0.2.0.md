# Airo 0.2.0 validation

Checked locally on 2026-10-22, Windows 10 x64 build 19045, Rust 1.99.0 and Bun 1.4.2.

- Rust: 27 automated tests pass. Coverage includes pause/update gating, preserving crash recovery after failed restoration, atomic config replacement and wallpaper accent selection.
- JavaScript: 9 tests pass, covering matching colors and the download → restore → install sequence, failure recovery and duplicate update requests.
- `cargo fmt --check`, Clippy with warnings denied, frontend build and NSIS packaging pass.
- Native smoke check: a second process exits while the first stays alive; an installer exit message closes the first process and preserves the initial system colors.
- The optional desktop wallpaper test was run separately and passed on the available single-monitor desktop.
- Browser checks at 1000×900 and 560×800 with mocked Tauri IPC passed for pause/tray synchronization, palette preview/cancel/save, wallpaper suggestions/errors, screen-picker result handling and Russian localization. These checks do not exercise native screen capture.

Manual checks still needed: actual eyedropper selection/cancellation on multiple displays and DPI settings; static image wallpapers on multiple real monitors; sleep/resume and reboot; full install/uninstall; updating from a published version through GitHub. See [the release guide](RELEASING.md).

Local test installers have no updater artifact signature. Use the release workflow with the configured signing key for distribution through the update feed.
