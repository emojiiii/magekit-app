# GPUI Fast / GPUI Kit migration

## Dependency identity and reproducibility

MageKit pins GPUI Fast 0.1.20 and GPUI Kit 0.12.0 from crates.io. Kit enables
the Fast backend with the component, asset, and X11 features. The HTTP adapter
shares Fast's pinned HTTP trait package. [GPUI Fast release notes](https://github.com/longbridge/gpui-fast/releases/tag/v0.1.20),
[GPUI Kit release notes](https://github.com/longbridge/gpui-kit/releases/tag/v0.12.0).

Build and test with `--locked`. Update Fast, Kit, and the matching HTTP adapter together.

Use Rust 1.100 or later. GPUI Fast's macros use the string trimming API
stabilized in that release. [Rust 1.100 release notes](https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/).

`gpui_kit::application()` initializes the platform. `gpui_kit::open_window()`
installs the Base Root that owns dialogs and notifications. Use `Theme::update`
to synchronize Base and Component theme tokens. MageKit supplies the Windows
manifest with per-monitor DPI awareness and Common Controls v6.

The GPUI Kit sidebar selects a `Page` in `MainWindow`. The window renders the
selected page from its existing set of page entities, so switching pages keeps
input and background work alive. Download completion switches to the task list
when the originating page is still selected.

## Language

Settings offers System, English, and Chinese. New configurations default to
System; an explicit choice is saved in the existing `ui.language` field.
Chinese and English regional/script locale variants resolve to the supported
language. Missing or unsupported locales fall back to English. Choosing a
language refreshes visible text without recreating pages or active tasks.
Platform identifiers, paths, format IDs, user text, and external-tool output
are not translated.

## Validation

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo test -p magekit-shared --locked
cargo test --bin magekit i18n --locked
```

Desktop smoke checks should cover:

- First launch with Chinese, English, unsupported, and absent system locale
- Switching System → English → Chinese → System; restart after each explicit choice
- Switching with text entered in Home, Channel, Capture, and Settings inputs
- Navigate between cached pages after switching; verify status labels and placeholders
- Open and dismiss dialogs/menus; verify translated component controls and no duplicate layers
- Toggle themes repeatedly and verify both inputs and surrounding components update
- Continue active downloads and recordings while changing language
- Windows/macOS/Linux titlebar dragging, maximize, minimize, and close
