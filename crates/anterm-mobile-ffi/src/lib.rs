//! UniFFI bridge crate for Anterm Mobile (iOS SwiftUI/Metal & future Android).
//!
//! Exposes a clean, strongly typed cross-language API over:
//! - `anterm-gateway` (`iroh` QUIC E2EE pairing & multiplexed streams)
//! - `anterm-client-core` (headless VT grid, Metal binary frames, zero-PC-impact reflow,
//!   predictive echo, and shared coding-agent composer plans)
//! - `anterm-protocol` (wire framing, transcript schema, RBAC roles)

uniffi::setup_scaffolding!();

pub mod session;
pub mod types;

use anterm_client_core::composer::{compose_message, mention, submit_plan};
use anterm_protocol::gateway::PairingBundle;

pub use session::{
    MobileClient, MobileHostSession, MobilePaneSession, MobilePreviewProxy,
    MobileTranscriptSession,
};
pub use types::{
    FfiAgentStatus, FfiFileEntry, FfiGitChangedFile, FfiGitDiffSnapshot, FfiHostTheme,
    FfiMobileRole, FfiPairedHost, FfiPairingInfo, FfiPaneSummary, FfiQuickApproval, FfiReflowLine,
    FfiReflowSpan, FfiRemoteRoute, FfiTabSummary, FfiThemeFillKind, FfiTranscriptBatch,
    FfiTranscriptEntry, FfiTranscriptEntryKind, FfiWorkspaceEvent, FfiWorkspaceEventKind,
    FfiWorkspaceSnapshot, MobileError,
};

/// Parse an `anterm://pair/v1?...` QR code URI without performing any network I/O.
#[uniffi::export]
pub fn parse_pairing_uri(uri: String) -> Result<FfiPairingInfo, MobileError> {
    let bundle = PairingBundle::from_uri(&uri).map_err(|e| MobileError::msg(e.to_string()))?;
    Ok(FfiPairingInfo::from(&bundle))
}

/// Format a prompt + optional file attachments for a coding agent and return the
/// exact PTY byte steps to transmit.
#[uniffi::export]
pub fn build_agent_submit_bytes(
    agent: String,
    text: String,
    attached_paths: Vec<String>,
    bracketed_paste: bool,
) -> Vec<Vec<u8>> {
    let Some(parsed) = types::parse_cli_agent(&agent) else {
        let mut out = text.into_bytes();
        out.push(b'\r');
        return vec![out];
    };
    let composed = compose_message(parsed, &text, &attached_paths, None);
    submit_plan(parsed, &composed, bracketed_paste)
        .into_iter()
        .map(|s| s.bytes)
        .collect()
}

/// Format a single `@path` mention using the exact desktop spelling for `agent`.
#[uniffi::export]
pub fn format_agent_mention(agent: String, path: String) -> String {
    mention(types::parse_cli_agent(&agent), &path, None)
}

/// Produce byte sequences for quick approval buttons when an agent is waiting.
#[uniffi::export]
pub fn build_quick_approval_bytes(agent: Option<String>, action: FfiQuickApproval) -> Vec<u8> {
    let parsed = agent.as_deref().and_then(types::parse_cli_agent);
    types::approval_bytes(parsed, action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::io;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use anterm_gateway::server::{GatewayBackend, GatewayServer, PaneTranscriptSource};
    use anterm_gateway::{GatewayStore, MobileRole};
    use anterm_protocol::cli_agent::CLIAgent;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    struct TestBackend {
        transcript_path: PathBuf,
        ports: HashSet<u16>,
    }

    impl GatewayBackend for TestBackend {
        fn host_name(&self) -> String {
            "ffi-test-mac".into()
        }

        fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
        }

        fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
        }

        fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
            Some(PaneTranscriptSource {
                agent: Some(CLIAgent::Claude),
                session_id: Some("sess-ffi".into()),
                path: Some(self.transcript_path.clone()),
            })
        }

        fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
            self.ports.clone()
        }
    }

    #[test]
    fn ffi_client_pairs_streams_transcript_and_proxies_localhost_http() {
        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let transcript_file = host_dir.path().join("claude.jsonl");
        std::fs::write(
            &transcript_file,
            "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Hello from Claude via UniFFI\"}]}}\n",
        )
        .unwrap();

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();

        let (uri, http_port, server_holder) = host_rt.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let http_port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nANTERM-OK")
                        .await;
                }
            });

            let store = GatewayStore::open(host_dir.path().to_path_buf());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let mut ports = HashSet::new();
            ports.insert(http_port);
            let backend = Arc::new(TestBackend {
                transcript_path: transcript_file.clone(),
                ports,
            });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), http_port, Mutex::new(Some(server)))
        });

        // 1. Parse URI without network
        let parsed = parse_pairing_uri(uri.clone()).unwrap();
        assert_eq!(parsed.host_name, "ffi-test-mac");
        assert!(!parsed.is_expired);

        // 2. Pair via UniFFI MobileClient
        let client =
            MobileClient::new(mobile_dir.path().display().to_string(), "iPhone 17 Pro".into())
                .unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        assert_eq!(paired.host_name, "ffi-test-mac");
        assert_eq!(paired.role, FfiMobileRole::Interactive);
        assert_eq!(client.list_paired_hosts().len(), 1);

        // Verify local device rename & host rename persist cleanly
        let renamed_dev = client.set_device_name("Futsing iPhone 14 Plus".into()).unwrap();
        assert_eq!(renamed_dev, "Futsing iPhone 14 Plus");
        assert_eq!(client.device_name(), "Futsing iPhone 14 Plus");
        let renamed_host = client
            .rename_paired_host(paired.host_node_id.clone(), "Office Mac Studio".into())
            .unwrap();
        assert_eq!(renamed_host.host_name, "Office Mac Studio");
        assert_eq!(client.list_paired_hosts()[0].host_name, "Office Mac Studio");

        // 3. Connect and read Layer 1 TranscriptBatch, then resume incrementally via since_seq
        let session = client.connect_host(paired.host_node_id.clone()).unwrap();
        assert!(session.is_connected());
        let transcript = session.open_transcript(1, 0).unwrap();
        assert!(transcript.is_alive());
        let batch = transcript.poll_batch(3000).expect("received transcript batch");
        assert!(batch.available);
        assert!(!batch.reset);
        assert_eq!(batch.entries.len(), 1);
        assert_eq!(batch.next_seq, 1);
        assert!(batch.entries[0].body.contains("Hello from Claude via UniFFI"));
        transcript.close();

        // Append a second turn while mobile is "backgrounded", then reopen with since_seq = 1
        // and verify only the newer entry is returned (no duplicate older entries).
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&transcript_file)
                .unwrap();
            writeln!(
                f,
                "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Turn 2 while away\"}}]}}}}"
            )
            .unwrap();
        }
        let resumed_transcript = session.open_transcript(1, batch.next_seq).unwrap();
        let delta_batch = resumed_transcript
            .poll_batch(3000)
            .expect("received delta transcript batch");
        assert!(delta_batch.available);
        assert!(!delta_batch.reset);
        assert_eq!(delta_batch.entries.len(), 1);
        assert_eq!(delta_batch.entries[0].seq, 2);
        assert!(delta_batch.entries[0].body.contains("Turn 2 while away"));
        resumed_transcript.close();

        // 4. Open local WKWebView preview proxy -> tunnels to host localhost HTTP server!
        let proxy = session.start_preview_proxy(http_port, Some(1)).unwrap();
        let mut tcp = std::net::TcpStream::connect(("127.0.0.1", proxy.local_port())).unwrap();
        use std::io::{Read as _, Write as _};
        tcp.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        tcp.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("ANTERM-OK"), "got response: {resp}");
        proxy.stop();

        session.disconnect();
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }
    }

    #[cfg(unix)]
    #[test]
    fn ffi_control_stream_syncs_workspace_handoff_files_git_diff_and_upload() {
        use anterm_core::daemon::control::PaneAgentState;
        use anterm_core::host::local::LocalHost;
        use anterm_core::host::server::{PaneDirectory, Services, serve_with};
        use anterm_core::machine::{MachineStore, PaneSeed};
        use anterm_protocol::cli_agent::{AgentSessionState, AgentStatus};
        use anterm_protocol::pane::{PaneInfo, PaneProcs, PortEntry};

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let repo_dir = tempfile::tempdir().unwrap();

        // Create a real git repo with one modified file so `fetch_git_diff` runs real git!
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo_dir.path())
                .env("GIT_AUTHOR_NAME", "Anterm")
                .env("GIT_AUTHOR_EMAIL", "dev@anterm.dev")
                .env("GIT_COMMITTER_NAME", "Anterm")
                .env("GIT_COMMITTER_EMAIL", "dev@anterm.dev")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        std::fs::write(repo_dir.path().join("hello.rs"), "fn main() {}\n").unwrap();
        run(&["add", "hello.rs"]);
        run(&["commit", "-m", "init"]);
        std::fs::write(
            repo_dir.path().join("hello.rs"),
            "fn main() {\n    println!(\"mobile\");\n}\n",
        )
        .unwrap();

        // Seed a real MachineStore with 2 tabs so we can test workspace fetch & Handoff!
        let machine_store = Arc::new(MachineStore::open(host_dir.path().join("machine.json")));
        let tab1 = machine_store
            .tab_create(
                None,
                PaneSeed {
                    pane: 101,
                    cwd: Some(repo_dir.path().display().to_string()),
                    ssh_spec: None,
                    agent: None,
                    shell: None,
                },
                None,
                None,
            )
            .unwrap();
        let tab2 = machine_store
            .tab_create(
                None,
                PaneSeed {
                    pane: 202,
                    cwd: Some(repo_dir.path().display().to_string()),
                    ssh_spec: None,
                    agent: None,
                    shell: None,
                },
                None,
                None,
            )
            .unwrap();
        machine_store.set_active_tab(tab1.id, None).unwrap();

        struct MockPanes {
            cwd: PathBuf,
        }
        impl PaneDirectory for MockPanes {
            fn pane_count(&self) -> u64 {
                2
            }
            fn panes(&self) -> Vec<PaneInfo> {
                Vec::new()
            }
            fn agent_states(&self) -> Vec<PaneAgentState> {
                vec![PaneAgentState {
                    pane_id: 101,
                    agent: Some(CLIAgent::Claude),
                    state: AgentSessionState {
                        status: AgentStatus::Waiting,
                        message: Some("Allow running cargo test?".into()),
                        cwd: Some(self.cwd.clone()),
                        ..AgentSessionState::default()
                    },
                }]
            }
            fn pane_procs(&self, pane_id: u64) -> PaneProcs {
                if pane_id == 202 {
                    PaneProcs {
                        ports: vec![PortEntry {
                            port: 5173,
                            pid: 999,
                            name: "vite".into(),
                            addr: "127.0.0.1".into(),
                        }],
                        ..PaneProcs::default()
                    }
                } else {
                    PaneProcs::default()
                }
            }
            fn hibernate_pane(&self, _pane_id: u64) {}
            fn close_pane(&self, _pane_id: u64) {}
        }

        struct LiveControlBackend {
            services: Services,
        }
        impl GatewayBackend for LiveControlBackend {
            fn host_name(&self) -> String {
                "macbook-pro".into()
            }
            fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                let (client_end, server_end) = std::os::unix::net::UnixStream::pair()?;
                let services = self.services.clone();
                std::thread::spawn(move || {
                    let _ = serve_with(server_end, LocalHost::shared(), services);
                });
                Ok(client_end)
            }
            fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
            }
            fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
                None
            }
            fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
                HashSet::new()
            }
        }

        let services = Services {
            machine: Some(Arc::clone(&machine_store)),
            attachments: Arc::new(Default::default()),
            panes: Some(Arc::new(MockPanes {
                cwd: repo_dir.path().to_path_buf(),
            })),
        };

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (uri, server_holder) = host_rt.block_on(async {
            let store = GatewayStore::open(host_dir.path().to_path_buf());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let backend = Arc::new(LiveControlBackend { services });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Full, Some(300))
                .unwrap();
            (bundle.to_uri(), Mutex::new(Some(server)))
        });

        let client = MobileClient::new(
            mobile_dir.path().display().to_string(),
            "iPhone 17 Pro".into(),
        )
        .unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        let session = client.connect_host(paired.host_node_id).unwrap();

        // 1. Live workspace snapshot (tabs, active tab, Waiting agent, listening ports)
        assert!(session.probe_alive(1_000), "live session must pass Ping probe");
        let ws = session.fetch_workspace().unwrap();
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.desktop_active_tab_id, Some(tab1.id.to_string()));
        assert_eq!(ws.waiting_panes.len(), 1);
        assert_eq!(ws.waiting_panes[0].pane_id, 101);
        assert_eq!(ws.waiting_panes[0].agent_status, FfiAgentStatus::Waiting);
        assert_eq!(
            ws.waiting_panes[0].agent_detail.as_deref(),
            Some("Allow running cargo test?")
        );
        let tab2_summary = ws.tabs.iter().find(|t| t.tab_id == tab2.id.to_string()).unwrap();
        assert_eq!(tab2_summary.panes[0].listening_ports, vec![5173]);

        // 2. Explicit Handoff switches PC active tab to tab2
        session.handoff_focus_desktop_tab(tab2.id.to_string()).unwrap();
        let ws2 = session.fetch_workspace().unwrap();
        assert_eq!(ws2.desktop_active_tab_id, Some(tab2.id.to_string()));

        // 3. File listing, search, and read
        let repo_str = repo_dir.path().display().to_string();
        let entries = session.list_directory(repo_str.clone()).unwrap();
        assert!(entries.iter().any(|e| e.name == "hello.rs" && !e.is_dir));
        let hits = session.search_files(repo_str.clone(), "hello".into(), 10).unwrap();
        assert!(hits.iter().any(|h| h.name == "hello.rs"));
        let contents = session
            .read_file_text(repo_dir.path().join("hello.rs").display().to_string(), 65536)
            .unwrap();
        assert!(contents.contains("println!(\"mobile\")"));

        // 4. Live Git diff
        let diff = session.fetch_git_diff(repo_str, None).unwrap();
        assert!(diff.files.iter().any(|f| f.path == "hello.rs"));
        assert!(diff.unified_diff.contains("println!(\"mobile\")"));

        // 5. Attachment upload (UploadTempFile)
        let uploaded_path = session
            .upload_attachment("screenshot.png".into(), "image/png".into(), b"PNGDATA".to_vec())
            .unwrap();
        assert_eq!(std::fs::read(&uploaded_path).unwrap(), b"PNGDATA");
        let _ = std::fs::remove_file(&uploaded_path);

        session.disconnect();
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }
    }

    #[cfg(unix)]
    #[test]
    fn session_detects_dropped_quic_connection_and_recovers_on_reconnect() {
        use anterm_core::host::local::LocalHost;
        use anterm_core::host::server::{Services, serve_with};
        use anterm_core::machine::{MachineStore, PaneSeed};

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let machine_store = Arc::new(MachineStore::open(host_dir.path().join("machine.json")));
        machine_store
            .tab_create(
                None,
                PaneSeed {
                    pane: 7,
                    cwd: None,
                    ssh_spec: None,
                    agent: None,
                    shell: None,
                },
                None,
                None,
            )
            .unwrap();

        struct SimpleBackend {
            services: Services,
        }
        impl GatewayBackend for SimpleBackend {
            fn host_name(&self) -> String {
                "reconnect-mac".into()
            }
            fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                let (c, s) = std::os::unix::net::UnixStream::pair()?;
                let services = self.services.clone();
                std::thread::spawn(move || {
                    let _ = serve_with(s, LocalHost::shared(), services);
                });
                Ok(c)
            }
            fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
            }
            fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
                None
            }
            fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
                HashSet::new()
            }
        }

        let services = Services {
            machine: Some(Arc::clone(&machine_store)),
            attachments: Arc::new(Default::default()),
            panes: None,
        };
        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = GatewayStore::open(host_dir.path().to_path_buf());
        store
            .update_config(|c| {
                c.enabled = true;
                c.lan_only = true;
            })
            .unwrap();

        let (uri, server_holder) = host_rt.block_on(async {
            let backend = Arc::new(SimpleBackend {
                services: services.clone(),
            });
            let server = GatewayServer::start(store.clone(), backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), Mutex::new(Some(server)))
        });

        let client =
            MobileClient::new(mobile_dir.path().display().to_string(), "iPhone".into()).unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        let session = client.connect_host(paired.host_node_id.clone()).unwrap();
        assert!(session.is_connected());
        let ws = session.fetch_workspace().unwrap();
        assert_eq!(ws.tabs.len(), 1);

        // Simulate the QUIC connection dying (just like iOS suspending UDP sockets).
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }

        // Wait briefly for the close frame to arrive, then poll — must detect disconnect
        // rather than reporting connected=true or silently returning None forever.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let ev = session.poll_workspace_event(500);
        assert!(
            !session.is_connected(),
            "dead QUIC session must report is_connected() == false"
        );
        assert!(
            !session.probe_alive(500),
            "dead QUIC session must fail probe_alive"
        );
        let ev = ev.expect(
            "poll_workspace_event must report a Disconnected event instead of spinning on None",
        );
        assert_eq!(ev.kind, FfiWorkspaceEventKind::Disconnected);
        session.disconnect();
    }

    #[cfg(unix)]
    #[test]
    fn ffi_session_follows_live_desktop_theme_updates_and_persists_cache() {
        use anterm_core::host::local::LocalHost;
        use anterm_core::host::server::{Services, serve_with};
        use anterm_core::machine::MachineStore;
        use anterm_gateway::{HostThemeFill, HostThemeSnapshot};

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let machine_store = Arc::new(MachineStore::open(host_dir.path().join("machine.json")));

        let dark_theme = HostThemeSnapshot {
            id: "verdant_dark".into(),
            name: "Verdant Dark".into(),
            dark: true,
            background_fill: HostThemeFill::Vertical {
                top_rgb: 0x252d31,
                bottom_rgb: 0x1f2e28,
            },
            background_rgb: 0x252d31,
            foreground_rgb: 0xe6efe9,
            muted_foreground_rgb: 0x8ea398,
            surface_rgb: 0x2d373a,
            elevated_surface_rgb: 0x2d373a,
            subtle_surface_rgb: 0x343e41,
            border_rgb: 0x3e4b4d,
            divider_rgb: 0x354144,
            accent_rgb: 0x52cf7c,
            on_accent_rgb: 0x121418,
            selection_rgb: 0x2f4b40,
            caret_rgb: 0x76e39b,
            danger_rgb: 0xf47888,
            warning_rgb: 0xf0ca6e,
            success_rgb: 0x52cf7c,
            info_rgb: 0x6ab6f7,
            ansi16_rgb: [0x52cf7c; 16],
        };
        let light_theme = HostThemeSnapshot {
            id: "verdant".into(),
            name: "Verdant Light".into(),
            dark: false,
            background_fill: HostThemeFill::Vertical {
                top_rgb: 0xfffef7,
                bottom_rgb: 0xeefbf2,
            },
            background_rgb: 0xfffef7,
            foreground_rgb: 0x24362a,
            muted_foreground_rgb: 0x556b5d,
            surface_rgb: 0xf1f9f3,
            elevated_surface_rgb: 0xffffff,
            subtle_surface_rgb: 0xe8f2ea,
            border_rgb: 0xc8dccf,
            divider_rgb: 0xd8e8dd,
            accent_rgb: 0x269e4a,
            on_accent_rgb: 0xffffff,
            selection_rgb: 0xd5f2de,
            caret_rgb: 0x269e4a,
            danger_rgb: 0xc43c43,
            warning_rgb: 0xb2741c,
            success_rgb: 0x2d8650,
            info_rgb: 0x269e4a,
            ansi16_rgb: [0x269e4a; 16],
        };

        let (theme_tx, _theme_rx) = tokio::sync::watch::channel(Some(dark_theme.clone()));

        struct ThemeBackend {
            services: Services,
            theme_tx: tokio::sync::watch::Sender<Option<HostThemeSnapshot>>,
        }
        impl GatewayBackend for ThemeBackend {
            fn host_name(&self) -> String {
                "theme-mac".into()
            }
            fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                let (c, s) = std::os::unix::net::UnixStream::pair()?;
                let services = self.services.clone();
                std::thread::spawn(move || {
                    let _ = serve_with(s, LocalHost::shared(), services);
                });
                Ok(c)
            }
            fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
            }
            fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
                None
            }
            fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
                HashSet::new()
            }
            fn host_theme(&self) -> Option<HostThemeSnapshot> {
                self.theme_tx.borrow().clone()
            }
            fn subscribe_host_theme(
                &self,
            ) -> Option<tokio::sync::watch::Receiver<Option<HostThemeSnapshot>>> {
                Some(self.theme_tx.subscribe())
            }
        }

        let services = Services {
            machine: Some(Arc::clone(&machine_store)),
            attachments: Arc::new(Default::default()),
            panes: None,
        };
        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (uri, server_holder) = host_rt.block_on(async {
            let store = GatewayStore::open(host_dir.path().to_path_buf());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let backend = Arc::new(ThemeBackend {
                services,
                theme_tx: theme_tx.clone(),
            });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), Mutex::new(Some(server)))
        });

        let client = MobileClient::new(
            mobile_dir.path().display().to_string(),
            "iPhone 17 Pro".into(),
        )
        .unwrap();
        assert!(client.last_synced_theme().is_none());

        let paired = client.pair_with_uri(uri).unwrap();
        let session = client.connect_host(paired.host_node_id.clone()).unwrap();

        // 1. Initial theme arrives via ThemeChanged event.
        let ev1 = session
            .poll_workspace_event(3000)
            .expect("initial theme event must arrive");
        assert_eq!(ev1.kind, FfiWorkspaceEventKind::ThemeChanged);
        let synced1 = session.current_theme().expect("current theme populated");
        assert_eq!(synced1.id, "verdant_dark");
        assert!(synced1.is_dark);
        assert_eq!(synced1.fill_kind, FfiThemeFillKind::VerticalGradient);
        assert_eq!(synced1.background_rgb, 0x252d31);
        assert_eq!(synced1.background_end_rgb, 0x1f2e28);

        // 2. Switch PC theme live -> mobile receives instant ThemeChanged event!
        theme_tx.send(Some(light_theme)).unwrap();
        let ev2 = session
            .poll_workspace_event(3000)
            .expect("live theme switch event must arrive");
        assert_eq!(ev2.kind, FfiWorkspaceEventKind::ThemeChanged);
        let synced2 = session.current_theme().expect("updated theme populated");
        assert_eq!(synced2.id, "verdant");
        assert!(!synced2.is_dark);
        assert_eq!(synced2.background_rgb, 0xfffef7);
        assert_eq!(synced2.background_end_rgb, 0xeefbf2);

        session.disconnect();
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }

        // 3. Relaunch MobileClient from the same storage_dir -> remembers last PC theme!
        let reloaded = MobileClient::new(
            mobile_dir.path().display().to_string(),
            "iPhone 17 Pro".into(),
        )
        .unwrap();
        let cached = reloaded
            .last_synced_theme()
            .expect("cached PC theme should survive app restart");
        assert_eq!(cached.id, "verdant");
        assert!(!cached.is_dark);
    }

    #[test]
    fn antigravity_composer_mentions_attachments_and_approvals_work() {
        assert_eq!(
            format_agent_mention("antigravity".into(), "src/main.rs".into()),
            "@src/main.rs"
        );
        assert_eq!(
            format_agent_mention("agy".into(), "my notes/plan.md".into()),
            r#"@"my notes/plan.md""#
        );

        let steps = build_agent_submit_bytes(
            "antigravity".into(),
            "check screenshot".into(),
            vec!["/tmp/shot.jpg".into()],
            true,
        );
        assert_eq!(steps.len(), 2, "must send pasted body then Enter separately");
        let first = String::from_utf8_lossy(&steps[0]);
        assert!(first.contains("check screenshot"));
        assert!(first.contains("@/tmp/shot.jpg"));
        assert!(first.starts_with("\x1b[200~") && first.ends_with("\x1b[201~"));
        assert_eq!(steps[1], b"\r");

        assert_eq!(
            build_quick_approval_bytes(Some("antigravity".into()), FfiQuickApproval::ApproveOnce),
            b"\r"
        );
        assert_eq!(
            build_quick_approval_bytes(Some("antigravity".into()), FfiQuickApproval::Deny),
            b"\x1b"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pane_stages_multi_segment_full_replay_and_resumes_via_delta_without_old_flash() {
        use anterm_core::daemon::protocol::{ClientMsg, DaemonMsg, ReplayMode, WinSize};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let observed_offsets: Arc<Mutex<Vec<Option<u64>>>> = Arc::new(Mutex::new(Vec::new()));
        let attach_count = Arc::new(AtomicUsize::new(0));

        struct StagedReplayBackend {
            observed_offsets: Arc<Mutex<Vec<Option<u64>>>>,
            attach_count: Arc<AtomicUsize>,
        }

        impl GatewayBackend for StagedReplayBackend {
            fn host_name(&self) -> String {
                "replay-mac".into()
            }
            fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                let (client_end, mut server_end) = std::os::unix::net::UnixStream::pair()?;
                let offsets = Arc::clone(&self.observed_offsets);
                let count = Arc::clone(&self.attach_count);
                std::thread::spawn(move || {
                    let Ok(ClientMsg::ObserveSince { since_offset, .. }) =
                        ClientMsg::read(&mut server_end)
                    else {
                        return;
                    };
                    offsets.lock().unwrap().push(since_offset);
                    let turn = count.fetch_add(1, Ordering::SeqCst);
                    let size1 = WinSize {
                        cols: 80,
                        rows: 24,
                        cell_w: 8,
                        cell_h: 17,
                    };
                    let size2 = WinSize {
                        cols: 100,
                        rows: 30,
                        cell_w: 8,
                        cell_h: 17,
                    };

                    match turn {
                        0 => {
                            // Turn 0: Multi-segment Full replay with a 90ms gap between
                            // older segment 0 and newest segment 1. Mobile must stage
                            // both segments and publish ONCE at the end.
                            let _ = DaemonMsg::ReplayCursor {
                                offset: 100,
                                mode: ReplayMode::Full,
                            }
                            .encode(&mut server_end);
                            let _ = DaemonMsg::Size(size1).encode(&mut server_end);
                            let _ = DaemonMsg::Snapshot(b"older-seg-0\r\n".to_vec())
                                .encode(&mut server_end);
                            std::thread::sleep(Duration::from_millis(90));
                            let _ = DaemonMsg::Size(size2).encode(&mut server_end);
                            let _ = DaemonMsg::Snapshot(b"newest-seg-1".to_vec())
                                .encode(&mut server_end);
                            let _ = DaemonMsg::Prompt {
                                active: true,
                                at_prompt: true,
                                last_exit: Some(0),
                            }
                            .encode(&mut server_end);
                        }
                        1 => {
                            // Turn 1: Delta resume after reconnect — only ship delta bytes!
                            assert_eq!(since_offset, Some(100));
                            let _ = DaemonMsg::ReplayCursor {
                                offset: 112,
                                mode: ReplayMode::Delta,
                            }
                            .encode(&mut server_end);
                            let _ = DaemonMsg::Size(size2).encode(&mut server_end);
                            let _ = DaemonMsg::Snapshot(b"\r\ndelta-line".to_vec())
                                .encode(&mut server_end);
                            let _ = DaemonMsg::Prompt {
                                active: true,
                                at_prompt: true,
                                last_exit: Some(0),
                            }
                            .encode(&mut server_end);
                        }
                        2 => {
                            // Turn 2: Zero-change Delta resume — must NOT spuriously bump rev.
                            assert_eq!(since_offset, Some(112));
                            let _ = DaemonMsg::ReplayCursor {
                                offset: 112,
                                mode: ReplayMode::Delta,
                            }
                            .encode(&mut server_end);
                            let _ = DaemonMsg::Size(size2).encode(&mut server_end);
                            let _ = DaemonMsg::Prompt {
                                active: true,
                                at_prompt: true,
                                last_exit: Some(0),
                            }
                            .encode(&mut server_end);
                        }
                        _ => {
                            // Turn 3: Evicted-ring fallback to Full replay on resume_pane.
                            assert_eq!(since_offset, Some(112));
                            let _ = DaemonMsg::ReplayCursor {
                                offset: 9000,
                                mode: ReplayMode::Full,
                            }
                            .encode(&mut server_end);
                            let _ = DaemonMsg::Size(size2).encode(&mut server_end);
                            let _ = DaemonMsg::Snapshot(b"post-eviction-latest".to_vec())
                                .encode(&mut server_end);
                            let _ = DaemonMsg::Prompt {
                                active: true,
                                at_prompt: true,
                                last_exit: Some(0),
                            }
                            .encode(&mut server_end);
                        }
                    }

                    // Keep stream open briefly so the client observes live state.
                    std::thread::sleep(Duration::from_millis(600));
                });
                Ok(client_end)
            }
            fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
                None
            }
            fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
                HashSet::new()
            }
        }

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (uri, server_holder) = host_rt.block_on(async {
            let store = GatewayStore::open(host_dir.path().to_path_buf());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let backend = Arc::new(StagedReplayBackend {
                observed_offsets: Arc::clone(&observed_offsets),
                attach_count: Arc::clone(&attach_count),
            });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), Mutex::new(Some(server)))
        });

        let client =
            MobileClient::new(mobile_dir.path().display().to_string(), "iPhone".into()).unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        let session1 = client
            .connect_host_with_timeout(paired.host_node_id.clone(), 4_000)
            .unwrap();

        // 1. Fresh open: must stay at revision 0 while older-seg-0 is mid-replay,
        // then commit atomically once newest-seg-1 + Prompt arrive.
        let pane1 = session1.open_pane(42, 0).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            pane1.grid_revision(),
            0,
            "must not publish partial older segment before full replay completes"
        );
        let rev1 = pane1.wait_for_grid_change(0, 2_000);
        assert_eq!(rev1, 1);
        assert_eq!(pane1.consumed_offset(), 100);
        let lines1: Vec<String> = pane1
            .reflow_lines(0, 50)
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(lines1, vec!["older-seg-0", "newest-seg-1"]);

        // 2. Simulate foreground reconnect with delta resume (`resume_pane`).
        let session2 = client
            .connect_host_with_timeout(paired.host_node_id.clone(), 4_000)
            .unwrap();
        let pane2 = session2.resume_pane(Arc::clone(&pane1)).unwrap();
        let rev2 = pane2.wait_for_grid_change(rev1, 2_000);
        assert!(rev2 > rev1, "delta bytes must advance grid_revision");
        assert_eq!(pane2.consumed_offset(), 112);
        let lines2: Vec<String> = pane2
            .reflow_lines(0, 50)
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(lines2, vec!["older-seg-0", "newest-seg-1", "delta-line"]);

        // 3. Zero-change delta resume must NOT bump revision or flicker.
        let pane3 = session2.resume_pane(Arc::clone(&pane2)).unwrap();
        let rev3 = pane3.wait_for_grid_change(rev2, 120);
        assert_eq!(rev3, rev2, "empty delta must not trigger redundant redraw");
        assert_eq!(pane3.consumed_offset(), 112);

        // 4. Evicted-ring fallback to Full replay swaps atomically with higher revision.
        let pane4 = session2.resume_pane(Arc::clone(&pane3)).unwrap();
        let rev4 = pane4.wait_for_grid_change(rev3, 2_000);
        assert!(rev4 > rev3, "evicted full replay must advance revision");
        assert_eq!(pane4.consumed_offset(), 9000);
        let lines4: Vec<String> = pane4
            .reflow_lines(0, 50)
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(lines4, vec!["post-eviction-latest"]);

        assert_eq!(
            *observed_offsets.lock().unwrap(),
            vec![None, Some(100), Some(112), Some(112)]
        );

        pane4.close();
        session1.disconnect();
        session2.disconnect();
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }
    }

    #[test]
    fn dropping_preview_proxy_aborts_active_keepalive_tunnels_and_closes_host_tcp() {
        use std::io::Read as _;
        use std::sync::mpsc;
        use std::time::Duration;

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();

        let (host_eof_tx, host_eof_rx) = mpsc::channel::<bool>();
        let host_path = host_dir.path().to_path_buf();
        let (uri, http_port, server_holder) = host_rt.block_on(async move {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let http_port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                if let Ok((mut sock, _)) = listener.accept().await {
                    // Simulate a keep-alive / WebSocket / HMR server that writes a
                    // greeting and holds the socket open until the client closes.
                    let _ = sock.write_all(b"H").await;
                    let mut buf = [0u8; 16];
                    let saw_eof = matches!(
                        tokio::time::timeout(Duration::from_secs(3), sock.read(&mut buf)).await,
                        Ok(Ok(0)) | Ok(Err(_))
                    );
                    let _ = host_eof_tx.send(saw_eof);
                }
            });

            let store = GatewayStore::open(host_path.clone());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let mut ports = HashSet::new();
            ports.insert(http_port);
            let backend = Arc::new(TestBackend {
                transcript_path: host_path.join("unused.jsonl"),
                ports,
            });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), http_port, Mutex::new(Some(server)))
        });

        let client =
            MobileClient::new(mobile_dir.path().display().to_string(), "iPhone".into()).unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        let session = client.connect_host(paired.host_node_id).unwrap();

        let proxy = session.start_preview_proxy(http_port, Some(1)).unwrap();
        let local_port = proxy.local_port();
        let mut local_tcp = std::net::TcpStream::connect(("127.0.0.1", local_port)).unwrap();
        local_tcp
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut first_byte = [0u8; 1];
        local_tcp.read_exact(&mut first_byte).unwrap();
        assert_eq!(&first_byte, b"H");

        // Drop `proxy` WITHOUT calling `proxy.stop()` while keeping the QUIC
        // session open. `Drop` must abort both the listener and active child
        // keep-alive tunnel, closing both loopback and host TCP sockets promptly.
        drop(proxy);

        let mut eof_buf = [0u8; 1];
        match local_tcp.read(&mut eof_buf) {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("expected local tunnel close after proxy drop, read {n} bytes"),
        }
        assert!(
            host_eof_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("host TCP server should observe tunnel close"),
            "host TCP connection must close promptly when mobile preview proxy drops"
        );
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            std::net::TcpStream::connect(("127.0.0.1", local_port)).is_err(),
            "loopback preview listener must be closed after proxy drop"
        );

        drop(session);
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }
    }

    #[test]
    fn dropping_transcript_session_stops_host_polling_and_avoids_duplicate_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        struct CountingTranscriptBackend {
            path: PathBuf,
            calls: Arc<AtomicUsize>,
        }

        impl GatewayBackend for CountingTranscriptBackend {
            fn host_name(&self) -> String {
                "counting-mac".into()
            }
            fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                Some(PaneTranscriptSource {
                    agent: Some(CLIAgent::Claude),
                    session_id: Some("sess-drop".into()),
                    path: Some(self.path.clone()),
                })
            }
            fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
                HashSet::new()
            }
        }

        let host_dir = tempfile::tempdir().unwrap();
        let mobile_dir = tempfile::tempdir().unwrap();
        let transcript_file = host_dir.path().join("claude.jsonl");
        std::fs::write(
            &transcript_file,
            "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}}\n",
        )
        .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (uri, server_holder) = host_rt.block_on(async {
            let store = GatewayStore::open(host_dir.path().to_path_buf());
            store
                .update_config(|c| {
                    c.enabled = true;
                    c.lan_only = true;
                })
                .unwrap();
            let backend = Arc::new(CountingTranscriptBackend {
                path: transcript_file.clone(),
                calls: Arc::clone(&calls),
            });
            let server = GatewayServer::start(store, backend).await.unwrap();
            let bundle = server
                .issue_pairing_bundle(MobileRole::Interactive, Some(300))
                .unwrap();
            (bundle.to_uri(), Mutex::new(Some(server)))
        });

        let client =
            MobileClient::new(mobile_dir.path().display().to_string(), "iPhone".into()).unwrap();
        let paired = client.pair_with_uri(uri).unwrap();
        let session = client.connect_host(paired.host_node_id).unwrap();

        let transcript = session.open_transcript(7, 0).unwrap();
        let first = transcript.poll_batch(3_000).expect("initial transcript batch");
        assert!(first.available);
        assert_eq!(first.entries.len(), 1);
        assert!(
            transcript.cached_entries().is_empty(),
            "FFI transcript session must not duplicate full transcript history in Rust RAM"
        );

        // Drop `transcript` WITHOUT calling `close()` while keeping `session` alive.
        drop(transcript);
        std::thread::sleep(Duration::from_millis(350));
        let after_drop = calls.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(650));
        let later = calls.load(Ordering::Relaxed);
        assert_eq!(
            later, after_drop,
            "dropping MobileTranscriptSession must stop host transcript polling ({after_drop} -> {later})"
        );

        drop(session);
        if let Some(server) = server_holder.lock().unwrap().take() {
            host_rt.block_on(server.shutdown());
        }
    }
}
