# Changelog

All notable changes to **anterm** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.2] - 2026-12-31

### Changed

- **Default light & dark themes**: set `Verdant Light` and `Verdant Dark` as the default light and dark themes across fresh configurations and theme presets.

### Fixed

- **macOS ad-hoc code-signing auto-update verification**: updated `anterm-updater` on macOS to parse `codesign -d -v -r-` signing identities across ad-hoc (`Signature=adhoc` / `# designated => cdhash …`) and certificate-signed bundles—allowing cross-version `cdhash` updates for matching `CFBundleIdentifier` bundles, cryptographically enforcing `codesign -R` on certificate-signed updates, and blocking certificate-to-ad-hoc downgrades—while adding a cross-version `anterm-updater verify` packaging smoke check to `scripts/package-release.sh` and `anterm-updater` binary unit tests to CI.

## [0.7.1] - 2026-12-31

### Fixed

- **Mobile FFI session, preview tunnel & channel leaks**: implemented `Drop` across `MobileHostSession`, `MobilePaneSession`, `MobileTranscriptSession`, `MobilePreviewProxy`, and `GatewayControlClient`; managed and aborted active keep-alive/WebSocket child tunnels with `JoinSet` + `q_send.stopped()` / host `send.stopped()`; bounded control-event, pane-input, theme, and transcript queues; removed duplicate unused Rust-side transcript caching while keeping the UniFFI ABI intact; and explicitly closed `iroh::Endpoint` on failed pair/connect attempts.
- **iOS async teardown races & camera cleanup**: guarded `connect` and `openWebPreview` against concurrent cancellation races, closed active transcript streams on backgrounding, capped `transcriptEntries` at 2,000 items, and serialized `QRScannerController` camera start/stop with `deinit` cleanup.
- **Unix test build & daemon liveness probe**: updated the Unix `spawn_layout_forwarder` test for `Box<LayoutDelta>` and switched the daemon machine-store liveness probe to lightweight `pane.alive()`.

## [0.7.0] - 2026-12-31

### Fixed

- **Windows & cross-platform memory, thread, handle & ephemeral-port leaks**: replaced `TcpStream::try_clone()` / `UnixStream::try_clone()` across `ControlClient`, `RemoteHost`, `Duplex`, daemon `handle_conn` / `spawn_writer`, `PaneSession`, `RemoteTerminal`, and `anterm-server --stdio` with shared OS socket handles (`SharedStream`) plus Windows `CancelIoEx` on `shutdown_both` / `shutdown_read`, preventing `WSAENOTCONN` (10057) after `connect_timeout` and immediately unblocking parked synchronous readers.
- **Gateway persistent control client & stream teardown deadlock fixes**: reused a single persistent `ControlClient` inside `LocalDaemonBackend` (with transparent reconnect and a no-op event sink) instead of churning control sockets during transcript polling, watched `send.stopped()` in `handle_pane_stream` / `bridge_blocking_stream`, and dropped `down_rx` before joining blocking reader tasks so disconnected high-output mobile streams never deadlock.
- **Daemon layout channel memory & process-snapshot overhead**: boxed `LayoutDelta` in per-connection daemon layout queues (~344 KiB → ~16 KiB per connection), shared a single Windows `winproc::snapshot()` across all panes in `Registry::list()`, and added lightweight `Registry::ids()` / `live_ids()` for periodic snapshot and orphan sweeps.
- **iOS foreground recovery & bottom-anchored history**: accelerated foreground resume via early `willEnterForegroundNotification` / `NWPathMonitor` handoff, pipelined workspace RPCs, delta `ObserveSince` terminal replay with atomic staging, incremental `since_seq` transcript resumption, and bottom-anchored overflowing Reflow/Agent scroll views.

## [0.6.3] - 2026-12-28

### Added

- **Mermaid diagram rendering in Markdown preview**: natively render fenced ```` ```mermaid ```` blocks to themed SVG via pure-Rust `mermaid-rs-renderer` inside `TextView::markdown`, backed by a bounded theme-aware LRU image cache and an inline error/source fallback when parsing fails.

### Changed

- **Terminal link hover presentation**: removed the floating terminal canvas link-hover destination pill while keeping link underlines, modifier-armed pointer cursors, click opening, and context-menu link actions.

## [0.6.2] - 2026-12-23

### Added

- **In-app file URI & OSC 8 link routing**: classify `file://` URIs (both OSC 8 hyperlinks and plain-text URLs with percent-decoded spaces/CJK, hostname verification, Windows/WSL paths, and `#L`/`?line=`/`:line:col` locations) plus editor deep-links (`vscode://file/...`, `cursor://file/...`, `zed://file/...`, `windsurf://file/...`) as in-app file targets opening in the docked right document column instead of external apps, while keeping web URLs in the default browser; added `⌥ + ⌘/Ctrl + Click` external-app escape hatch and a quiet terminal canvas hover destination pill.
- **Built-in GPU image & SVG viewer**: open `PNG`, `JPEG`, `WebP`, `GIF`, `BMP`, `ICO`, `TIFF` (up to 32 MB, local and remote hosts) and `SVG` directly inside the docked document column with `Fit`/`100%` and keyboard/status-bar zoom controls, dimensions and file-size readouts, live disk-change reload, SVG preview/source toggle, and a status-bar `Open in Browser` action for local HTML files; non-image binary files continue to hand off safely to the OS default app.
- **Transient Preview Tabs & Markdown preview link routing**: file links opened from terminal output or Markdown previews reuse a single italicized preview tab until edited, double-clicked, pinned (`Keep Open`), or split; `TextView::markdown` now intercepts link clicks to open relative paths and `file://` targets inside anterm (and reveal linked directories in the file tree) while routing web URLs to the default browser.

## [0.6.1] - 2026-12-17

### Added

- **iOS Reflow file viewer & Markdown preview**: upgraded `FileBrowserSheet` to default code and text previews to line-numbered `LazyVStack` soft-wrapping (`Reflow`) with a continuous gutter divider, instant switching between `Reflow`, `Raw` horizontal scroll, and native `MarkdownContentView` preview for `.md`/`.markdown`/`.mdx` files, plus line-number toggle and 1-tap full-file Copy.
- **iOS fullscreen viewport & touch gestures**: maximized landscape terminal viewport by defaulting landscape to immersive fullscreen with compact chrome, unified portrait fullscreen toggle and floating action dock, defaulted `ActivePaneView` to `Reflow` mode, switched `MetalTerminalView` to single-finger scrolling/panning, and re-enabled native portrait left-edge swipe-back even when the navigation bar is hidden.

### Changed

- **iOS workbench visual craft & hierarchy**: unified connected `WorkbenchView` sections (`Agents`, `On Desktop`, `Workspaces`) with the launch screen's floating card craft, accent-tinted icons, bold Title Case section headers, clean two-line subtitles (removing raw paths and duplicate inline tags), on-demand expandable disambiguated pane chips, ephemeral port filtering (`>= 49152`), and a single deduplicated QR pairing entry across all states.

### Fixed

- **iOS spurious P2P reconnects & gateway control timeout resilience**: fixed a cancellation race in `MobileWorkbenchStore.startPollingLoop` where swiping back from a pane tore down a healthy P2P QUIC link; prevented single slow RPC timeouts in `GatewayControlClient` from aborting the shared multiplexed control stream; skipped unnecessary reconnect probes on brief `.inactive -> .active` system overlay transitions (Control Center, Notification Center, PhotosPicker) while probing before reconnecting on `< 45s` background resumes; debounced `@file` mention searches (`180ms`); and updated `rustix` (`1.1.4 -> 1.1.6`) to restore `aarch64-apple-ios` cross-compilation with `libc 0.2.191`.

## [0.6.0] - 2026-12-16

### Changed

- **GPUI Kit 1.0.0 & official GPUI 0.3.0 upgrade**: upgraded the workspace UI runtime from `gpui-kit 0.10.0` (`gpui-pre` snapshots) to stable `gpui-kit 1.0.0` backed by official standalone `gpui 0.3.0` / `gpui_platform 0.3.0`, updated dev-profile optimization packages (`gpui`, `gpui_platform`, `gpui-macros`, `harfrust`), and deduplicated workspace `resvg`/`usvg 0.49` and `notify 9` dependency trees.
- **Async window lifecycle & `driver` feature**: migrated desktop window and Settings window creation to `gpui_kit::open_window` with async completion delivery for cold-start/tray actions and duplicate-open protection, and added an opt-in `driver` Cargo feature on `anterm-app` for `gpui_kit::driver` visual verification.
- **Hot-path rendering optimizations**: gated `CodeEditorWorkspace` input observers so idle 500ms cursor blink no longer redraws the entire workspace, cached rendered Markdown preview text between edits, cached flattened Git SCM change lists and virtual-list item sizes across scroll/commit frames, lazily formatted search hit tooltips, and removed duplicate per-row string allocations.

### Added

- **GPUI Kit 1.0 UI, editor & accessibility improvements**: enabled split-pane focused active-line highlighting (`active_line_only_when_focused`), atomic directional multi-selections for Helix (`set_selections`), Markdown preview selection containment (`contain_text_selection`), native destructive menu styling (`PopupMenuItem::danger()`), button pressed/hover-foreground polish, toggle `aria_toggled` states, and missing menu/icon-button accessibility names.

### Fixed

- **IME composition & context-menu click-through**: added `is_composing()` guards across the code editor (Helix, Escape, open-file picker), Agent Composer, and Command Palette so CJK IME preedit is never swallowed; enabled `.occlude(true)` on all 13 context menus so outside dismiss clicks no longer pass through to terminals or controls beneath.
- **Button variant background overrides**: removed redundant `.bg(...)` overrides on custom `Button` variants in `anterm-ui-kit` that previously masked hover, active, and disabled states.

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

[Unreleased]: https://github.com/netkn001/anterm/compare/v0.7.2...HEAD
[0.7.2]: https://github.com/netkn001/anterm/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/netkn001/anterm/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/netkn001/anterm/compare/v0.6.3...v0.7.0
[0.6.3]: https://github.com/netkn001/anterm/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/netkn001/anterm/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/netkn001/anterm/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/netkn001/anterm/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/netkn001/anterm/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/netkn001/anterm/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/netkn001/anterm/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/netkn001/anterm/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/netkn001/anterm/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/netkn001/anterm/releases/tag/v0.1.0
