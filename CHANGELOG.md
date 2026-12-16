# Changelog

All notable changes to **anterm** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.1] - 2026-12-16

### Added

- **iOS workbench hierarchy & tag-grouped ordering**: redesigned the iOS launch screen and connected workbench layout with a navigation-bar host switcher, active coding agent hero section, desktop sidebar tag-catalog ordering, and dual-line `ActivePaneView` headers with collapsible intermediate activity step groups.

### Fixed

- **Native SSH shell exit closes tab/pane**: exiting a remote native SSH shell (`exit` / `Ctrl-D`, including non-zero exit codes or backgrounded processes holding stdout/stderr) now closes the SSH pane/tab immediately instead of stalling or remaining open as disconnected, while keeping reconnect behavior for transport drops and auth/connection failures.
- **iOS short reflow & transcript scroll alignment**: keep short reflow and transcript views top-aligned without jumping to blank scroll space.

## [0.5.0] - 2026-12-07

### Added

- **Real-time mobile desktop theme sync**: stream active desktop themes (built-in, custom YAML/Ghostty/iTerm, gradients, and Follow-System light/dark) over `anterm-gateway` so the iOS companion follows PC theme changes live and launches directly into the cached host theme.
- **Antigravity (`agy`) mobile transcript & block Markdown UI**: added `agy` transcript discovery and full JSONL parsing (prompts, thinking, tool calls/results, inline edit/write diffs, task checklists, background tasks) with reset detection, native SwiftUI block/inline Markdown rendering, layered tool/diff cards, redesigned uniform tab cards, and TUI navigation keys in Reflow/Terminal modes.
- **Custom relay UDP QUIC discovery port (`?quic_port=`)**: `anterm-gateway` now supports overriding or disabling the `iroh-relay` UDP QUIC address discovery port via `?quic_port=<1..=65535|off>` (or `quic-port`) on the relay URL while keeping canonical URLs aligned across `RelayMap` and `EndpointAddr`.

## [0.4.0] - 2026-12-06

### Added

- **Large-repository Git probing guard & manual SCM refresh**: added `git_auto_probe` (`auto` / `branch_only` / `off`) and `git_ignore_paths` settings, upfront `.git/index` size detection (`>= 10 MiB`), process-group deadlines with adaptive cooldown and two-strike hysteresis, concurrent probe deduplication, editor epoch-only SCM watching, and manual `Scan tracked` (`-uno`) / `Include untracked` (`-unormal`) controls in SCM, Info, and sidebar views.
- **Multi-pane broadcast input**: broadcast keyboard input simultaneously across split panes in the active tab.
- **Inactive pane opacity slider**: added a Settings control to dim unfocused split panes for clearer focus hierarchy.
- **Verdant Light, Verdant Dark & Montserrat Dark themes**: added new built-in themes featuring sunlit gradient backdrops and rendered gradient swatches in the theme picker.

### Fixed

- **Terminal completion label truncation**: strip shared path prefixes and middle-elide long completion labels so filenames remain legible in the completion popup.

## [0.3.0] - 2026-12-01

### Added

- **Oklab/OKLCH theme engine, 33 Zed-style themes, Ghostty import & live preview**: upgraded theme color derivation and WCAG contrast lifting to perceptually uniform Oklab/OKLCH color math, expanded the built-in catalog with 33 Zed-style light/dark presets, added Ghostty theme file import, and enabled instant live preview in the theme picker.

### Fixed

- **Inline ghost suggestion history filtering**: treat user/signal-interrupted commands (`Ctrl+C` / `130`, `SIGTERM` / `143`, `SIGPIPE` / `141`, Windows `STATUS_CONTROL_C_EXIT`, etc.) and commands that have previously exited `0` as valid candidates instead of hiding the most recent command behind older history entries, while continuing to suppress commands that have only ever failed.

## [0.2.0] - 2026-11-30

### Added

- **iOS companion app, E2EE iroh gateway & shared headless core**: added `anterm-client-core`, `anterm-gateway`, `anterm-mobile-ffi`, and the native SwiftUI/Metal iOS companion app (`mobile/ios`) with QR pairing, end-to-end encrypted iroh transport, styled terminal reflow spans, and foreground/background auto-reconnect.
- **Multi-line Diff wrapping & terminal font sync**: long lines in both side-by-side and unified diff views now soft-wrap cleanly across multiple visual rows with top-aligned gutters/markers and adaptive panel-width reflow, while diff code rows reactively follow terminal `font_family`, `font_size`, `line_height`, and `font_features` settings.
- **Python `ty` language server support**: added built-in LSP detection and configuration for Astral's `ty` Python type checker/language server.

### Fixed

- **LSP initialization handshake**: send the `initialized` notification before flushing queued `textDocument/didOpen` requests.
- **System tray quit cleanup**: prevent daemon respawn and properly tear down tray state when quitting the application.
- **Gateway cross-platform build**: gate macOS-only process imports in `anterm-gateway` so non-macOS targets compile cleanly.

## [0.1.0] - 2026-11-25

### Added

- **Initial open-source release under the MIT License**: pure-Rust GPU-accelerated terminal workbench built on [GPUI Kit](https://gpui-kit.com) (`gpui-kit 0.10.0`) and `alacritty_terminal`, backed by a persistent headless session daemon (`anterm-server`) and standalone auto-updater (`anterm-updater`).
- **13-crate acyclic Cargo virtual workspace**: headless core & tooling (`anterm-protocol`, `anterm-i18n`, `anterm-editor`, `anterm-core`, `anterm-server`, `anterm-updater`) cleanly separated from desktop GPUI UI crates (`anterm-ui-kit`, `anterm-terminal`, `anterm-remote-ui`, `anterm-files-ui`, `anterm-editor-ui`, `anterm-settings-ui`, `anterm-app`) with zero production `.unwrap()` (`unwrap_used = "deny"`).
- **Persistent sessions, 4-direction splits & user-defined tab tags**: daemon-owned PTYs surviving window closes and restarts, four-direction splitting (`Right` / `Left` / `Down` / `Up`), tab hibernation, and daemon-synced tab tags with semantic color dots, single-select sidebar filter bar, section headers, and `Edit Tab Tags` (`⌘⇧L`).
- **Zed-style Command Palette (`⌘P` / `Ctrl+Shift+P`)**: frecency-ranked pure command palette with dedicated sub-pickers (`Switch Tab…`, `Switch Tag…`, `Change Theme`, `Go to File`, `Go to Symbol`, `SSH Hosts`, `Shells`).
- **Editor-grade terminal input & coding agent awareness**: inline history ghost suggestions, explained tab completion, syntax highlighting, multi-line prompt & docked composer (`⌘I`), optional Helix modal editing, `Ctrl+R` fuzzy history search, zero-install shell integration (zsh, bash, fish, PowerShell, WSL, remote), and native detection/hooks/resume/fork support for 28 CLI coding agents.
- **Native SSH, SFTP & port forwarding**: built-in pure-Rust `russh` stack with separate `servers.json` profiles, OS keychain credential storage, virtualized SFTP file browser, local/remote/dynamic port forwarding, jump hosts, and unprivileged remote `anterm-server` deployment.
- **Built-in code editor & virtualized Git SCM**: docked or full-screen code editor with LSP diagnostics/completion/navigation, `syntect` syntax highlighting, Markdown preview, side-by-side and unified diff overlays, virtualized file tree, and windowed Git commit graph.
- **Localization, packaging & community docs**: full English (`en`) and Simplified Chinese (`zh-CN`) localization, `scripts/package-release.sh` (`.app` / `.zip` / `--dmg` / Linux tarballs + `SHA256SUMS.txt`), `docs/` guides, GitHub templates, and CI workflow.

### Fixed

- **Startup & split initial PTY grid sizing**: estimate exact initial PTY rows/cols and Retina device-pixel cell metrics from window/pane bounds + font shaping before spawning local and native SSH PTYs, and skip redundant Frame 1 `ClientMsg::Resize` / `SIGWINCH` signals to prevent zsh `PROMPT_SP` `%%` artifacts.

[Unreleased]: https://github.com/netkn001/anterm/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/netkn001/anterm/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/netkn001/anterm/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/netkn001/anterm/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/netkn001/anterm/releases/tag/v0.1.0
