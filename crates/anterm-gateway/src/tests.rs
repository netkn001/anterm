use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anterm_protocol::cli_agent::CLIAgent;
use anterm_protocol::gateway::{
    HostThemeFill, HostThemeSnapshot, MobileRole, PairRequest, PairingBundle, PortTunnelOpen,
    ThemeStreamOpen, TranscriptStreamOpen,
};
use anterm_protocol::transcript::TranscriptEntryKind;
use iroh::SecretKey;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::client::GatewayClient;
use crate::server::{GatewayBackend, GatewayServer, PaneTranscriptSource};
use crate::store::{GatewayStore, render_qr_ascii};

struct MockBackend {
    transcript_path: Mutex<Option<PathBuf>>,
    preview_ports: Mutex<HashSet<u16>>,
    theme_tx: tokio::sync::watch::Sender<Option<HostThemeSnapshot>>,
}

impl GatewayBackend for MockBackend {
    fn host_name(&self) -> String {
        "Test-MacBook-Pro".into()
    }

    fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "not used in mock backend",
        ))
    }

    fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "not used in mock backend",
        ))
    }

    fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
        let path = self
            .transcript_path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Some(PaneTranscriptSource {
            agent: Some(CLIAgent::Claude),
            session_id: Some("sess-e2e".into()),
            path,
        })
    }

    fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
        self.preview_ports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

fn sample_theme(id: &str, dark: bool, bg: u32) -> HostThemeSnapshot {
    HostThemeSnapshot {
        id: id.into(),
        name: id.into(),
        dark,
        background_fill: HostThemeFill::Solid { rgb: bg },
        background_rgb: bg,
        foreground_rgb: if dark { 0xe6edf3 } else { 0x1f2328 },
        muted_foreground_rgb: if dark { 0x8b949e } else { 0x57606a },
        surface_rgb: if dark { 0x161b22 } else { 0xf6f8fa },
        elevated_surface_rgb: if dark { 0x161b22 } else { 0xffffff },
        subtle_surface_rgb: if dark { 0x21262d } else { 0xeaeef2 },
        border_rgb: if dark { 0x30363d } else { 0xd0d7de },
        divider_rgb: if dark { 0x21262d } else { 0xd8dee4 },
        accent_rgb: if dark { 0x58a6ff } else { 0x0969da },
        on_accent_rgb: if dark { 0x121418 } else { 0xffffff },
        selection_rgb: if dark { 0x21354d } else { 0xdbeafe },
        caret_rgb: if dark { 0x58a6ff } else { 0x0969da },
        danger_rgb: 0xd1242f,
        warning_rgb: 0xbf8700,
        success_rgb: 0x2da44e,
        info_rgb: 0x0969da,
        ansi16_rgb: [bg; 16],
    }
}

#[tokio::test]
async fn end_to_end_iroh_pairing_transcript_port_tunnel_and_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let store = GatewayStore::open(dir.path().to_path_buf());
    store
        .update_config(|c| {
            c.enabled = true;
            c.lan_only = true;
        })
        .unwrap();

    // Prepare a real Claude JSONL transcript file on disk.
    let transcript_file = dir.path().join("sess-e2e.jsonl");
    std::fs::write(
        &transcript_file,
        concat!(
            r#"{"type":"user","message":{"content":"Build mobile gateway"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"Gateway is live."}]}}"#,
            "\n"
        ),
    )
    .unwrap();

    // Start a mock localhost dev server for PortTunnel Web Preview verification.
    let dev_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dev_port = dev_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = dev_listener.accept().await {
            let mut req = [0u8; 256];
            let _ = sock.read(&mut req).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\n\r\nhello-anterm!\n")
                .await;
        }
    });

    let mut ports = HashSet::new();
    ports.insert(dev_port);
    let (theme_tx, _theme_rx) =
        tokio::sync::watch::channel(Some(sample_theme("github_dark", true, 0x0d1117)));
    let backend = Arc::new(MockBackend {
        transcript_path: Mutex::new(Some(transcript_file.clone())),
        preview_ports: Mutex::new(ports),
        theme_tx: theme_tx.clone(),
    });

    let server = GatewayServer::start(store.clone(), backend).await.unwrap();
    let bundle = server
        .issue_pairing_bundle(MobileRole::Interactive, Some(300))
        .unwrap();

    // Verify QR URI round-trip & ASCII QR generation.
    let uri = bundle.to_uri();
    let parsed_bundle = PairingBundle::from_uri(&uri).unwrap();
    assert_eq!(parsed_bundle, bundle);
    let ascii = render_qr_ascii(&uri).unwrap();
    assert!(ascii.contains('█'));

    let phone_key = SecretKey::generate();
    let phone = GatewayClient::bind(phone_key, None, true).await.unwrap();
    let phone_id = phone.node_id();

    // 1. Before pairing, opening a PortTunnel must be rejected.
    let unauth_conn = phone
        .connect(&server.node_id(), &server.lan_addrs(), None)
        .await
        .unwrap();
    let err = unauth_conn
        .open_port_tunnel(PortTunnelOpen {
            target_port: dev_port,
            pane_id: None,
        })
        .await
        .expect_err("unpaired phone must be denied");
    assert!(err.to_string().contains("not authorized"));
    unauth_conn.close();

    // 2. Pair using QR bundle.
    let reply = phone
        .pair(
            &parsed_bundle,
            PairRequest {
                secret_b64: parsed_bundle.secret_b64.clone(),
                device_name: "Futsing's iPhone".into(),
                platform: "ios".into(),
                app_version: "0.1.0".into(),
                requested_role: MobileRole::Interactive,
            },
        )
        .await
        .unwrap();
    assert!(reply.ok);
    assert_eq!(reply.host_name.as_deref(), Some("Test-MacBook-Pro"));
    assert_eq!(reply.granted_role, MobileRole::Interactive);

    // 3. Reconnect as paired device and stream structured agent transcript!
    let conn = phone
        .connect(&server.node_id(), &server.lan_addrs(), None)
        .await
        .unwrap();
    let mut tstream = conn
        .open_transcript(TranscriptStreamOpen {
            pane_id: 1,
            since_seq: 0,
        })
        .await
        .unwrap();
    let batch1 = tstream.next_batch().await.unwrap();
    assert!(batch1.available);
    assert_eq!(batch1.entries.len(), 2);
    assert!(matches!(
        &batch1.entries[1].kind,
        TranscriptEntryKind::AssistantText { markdown, .. } if markdown == "Gateway is live."
    ));

    // Append a live follow-up turn on disk and verify incremental push over QUIC!
    {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript_file)
            .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Turn 2 landed!"}}]}}}}"#
        )
        .unwrap();
    }
    let batch2 = tokio::time::timeout(std::time::Duration::from_secs(3), tstream.next_batch())
        .await
        .expect("incremental batch should arrive promptly")
        .unwrap();
    assert_eq!(batch2.entries.len(), 1);
    assert_eq!(batch2.entries[0].seq, 3);
    assert!(matches!(
        &batch2.entries[0].kind,
        TranscriptEntryKind::AssistantText { markdown, .. } if markdown == "Turn 2 landed!"
    ));

    // 4. Open localhost dev-server PortTunnel over the same QUIC connection!
    let (mut t_send, mut t_recv) = conn
        .open_port_tunnel(PortTunnelOpen {
            target_port: dev_port,
            pane_id: None,
        })
        .await
        .unwrap();
    t_send.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let mut http_resp = vec![0u8; 256];
    let n = t_recv.read(&mut http_resp).await.unwrap().unwrap();
    let body = String::from_utf8_lossy(&http_resp[..n]);
    assert!(body.contains("hello-anterm!"), "got {body}");

    // 4b. Open live Theme stream: receives initial PC theme and instant push on PC theme switch!
    let mut theme_stream = conn
        .open_theme(ThemeStreamOpen::default())
        .await
        .unwrap();
    let initial_theme = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        theme_stream.next_update(),
    )
    .await
    .expect("initial theme arrives immediately")
    .unwrap();
    assert_eq!(
        initial_theme.theme.as_ref().map(|t| (t.id.as_str(), t.dark)),
        Some(("github_dark", true))
    );

    theme_tx
        .send(Some(sample_theme("github_light", false, 0xffffff)))
        .unwrap();
    let updated_theme = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        theme_stream.next_update(),
    )
    .await
    .expect("live theme switch arrives promptly")
    .unwrap();
    assert_eq!(
        updated_theme.theme.as_ref().map(|t| (t.id.as_str(), t.dark)),
        Some(("github_light", false))
    );

    // 5. Revoke device on host and verify immediate denial on next stream!
    assert!(store.revoke_device(&phone_id).unwrap());
    let revoked_err = conn
        .open_port_tunnel(PortTunnelOpen {
            target_port: dev_port,
            pane_id: None,
        })
        .await
        .expect_err("revoked device must be rejected immediately");
    assert!(revoked_err.to_string().contains("revoked"));

    conn.close();
    phone.close().await;
    server.shutdown().await;
}

#[tokio::test]
async fn transcript_stream_stops_polling_when_client_drops_stream() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingTranscriptBackend {
        calls: Arc<AtomicUsize>,
    }

    impl GatewayBackend for CountingTranscriptBackend {
        fn host_name(&self) -> String {
            "Counting-Host".into()
        }

        fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }

        fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }

        fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            None
        }

        fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
            HashSet::new()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = GatewayStore::open(dir.path().to_path_buf());
    store
        .update_config(|c| {
            c.enabled = true;
            c.lan_only = true;
        })
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(CountingTranscriptBackend {
        calls: Arc::clone(&calls),
    });
    let server = GatewayServer::start(store, backend).await.unwrap();
    let bundle = server
        .issue_pairing_bundle(MobileRole::Interactive, Some(300))
        .unwrap();

    let phone = GatewayClient::bind(SecretKey::generate(), None, true)
        .await
        .unwrap();
    let reply = phone
        .pair(
            &bundle,
            PairRequest {
                secret_b64: bundle.secret_b64.clone(),
                device_name: "Test iPhone".into(),
                platform: "ios".into(),
                app_version: "0.6.3".into(),
                requested_role: MobileRole::Interactive,
            },
        )
        .await
        .unwrap();
    assert!(reply.ok);

    let conn = phone
        .connect(&bundle.node_id, &bundle.lan_addrs, None)
        .await
        .unwrap();
    let mut tstream = conn
        .open_transcript(TranscriptStreamOpen {
            pane_id: 99,
            since_seq: 0,
        })
        .await
        .unwrap();
    let first = tstream.next_batch().await.unwrap();
    assert!(!first.available);

    // Drop ONLY the transcript stream while keeping the QUIC connection alive.
    // The server must detect `send.stopped()` and exit instead of polling forever.
    drop(tstream);
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    let after_drop = calls.load(Ordering::Relaxed);
    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
    let later = calls.load(Ordering::Relaxed);
    assert_eq!(
        later, after_drop,
        "handle_transcript_stream kept polling after client dropped the stream ({after_drop} -> {later})"
    );

    conn.close();
    phone.close().await;
    server.shutdown().await;
}

#[test]
fn local_daemon_backend_reuses_and_reconnects_control_client() {
    use anterm_core::daemon::control::{
        CONTROL_VERSION, ControlClient, ControlClientMsg, ControlHello, ControlHelloOk,
        ControlReply, ControlRequest, ControlServerMsg, ReplyOk,
    };
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_bg = Arc::clone(&accepts);

    std::thread::spawn(move || {
        for incoming in listener.incoming().take(2) {
            let Ok(mut sock) = incoming else { break };
            let n = accepts_bg.fetch_add(1, Ordering::Relaxed) + 1;
            let Ok(ControlClientMsg::Hello(_)) = ControlClientMsg::read(&mut sock) else {
                continue;
            };
            let ok = ControlHelloOk {
                control_version: CONTROL_VERSION,
                protocol_version: 1,
                build: "test".into(),
                separator: '/',
                home: "/tmp".into(),
                features: Vec::new(),
                instance: format!("inst-{n}"),
            };
            if ControlServerMsg::HelloOk(ok).encode(&mut sock).is_err() {
                continue;
            }
            let _ = std::io::Write::flush(&mut sock);

            let mut handled = 0usize;
            while let Ok(ControlClientMsg::Request { req_id, .. }) =
                ControlClientMsg::read(&mut sock)
            {
                handled += 1;
                let resp = ControlServerMsg::Response {
                    req_id,
                    reply: ControlReply::Ok(ReplyOk::AgentStates(Vec::new())),
                };
                if resp.encode(&mut sock).is_err() || std::io::Write::flush(&mut sock).is_err() {
                    break;
                }
                // Drop the first connection after serving 2 requests to verify
                // transparent reconnect on the 3rd request.
                if n == 1 && handled == 2 {
                    break;
                }
            }
        }
    });

    let backend = crate::server::LocalDaemonBackend::new();
    let connect = || -> io::Result<ControlClient> {
        let sock = TcpStream::connect(addr)?;
        let hello = ControlHello::host_rpc("", "anterm-gateway");
        ControlClient::over_tcp(sock, &hello, Box::new(|_| {}))
    };

    assert!(matches!(
        backend
            .control_request_with(ControlRequest::AgentStates, connect)
            .unwrap(),
        ReplyOk::AgentStates(_)
    ));
    assert!(matches!(
        backend
            .control_request_with(ControlRequest::AgentStates, connect)
            .unwrap(),
        ReplyOk::AgentStates(_)
    ));
    assert_eq!(
        accepts.load(Ordering::Relaxed),
        1,
        "two consecutive RPCs must reuse one persistent control connection"
    );

    // Peer closed after request #2; request #3 must transparently reconnect once.
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(matches!(
        backend
            .control_request_with(ControlRequest::AgentStates, connect)
            .unwrap(),
        ReplyOk::AgentStates(_)
    ));
    assert_eq!(
        accepts.load(Ordering::Relaxed),
        2,
        "backend must reconnect cleanly after the local daemon drops the link"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn control_request_timeout_does_not_close_shared_control_stream() {
    use anterm_core::daemon::control::{
        ControlClientMsg, ControlHelloOk, ControlReply, ControlRequest, ControlServerMsg, ReplyOk,
    };
    use std::time::Duration;

    fn read_sync_frame(r: &mut impl std::io::Read) -> io::Result<ControlClientMsg> {
        let mut hdr = [0u8; 5];
        r.read_exact(&mut hdr)?;
        let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let kind = hdr[4];
        let mut payload = vec![0u8; len];
        r.read_exact(&mut payload)?;
        ControlClientMsg::from_frame(kind, payload)
    }

    fn write_sync_frame(w: &mut impl std::io::Write, msg: &ControlServerMsg) -> io::Result<()> {
        let (kind, payload) = msg.to_frame()?;
        let len = u32::try_from(payload.len()).unwrap();
        w.write_all(&len.to_le_bytes())?;
        w.write_all(&[kind])?;
        w.write_all(&payload)?;
        w.flush()
    }

    struct SlowControlBackend;

    impl GatewayBackend for SlowControlBackend {
        fn host_name(&self) -> String {
            "Slow-RPC-Mac".into()
        }

        fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            let (client_end, mut server_end) = std::os::unix::net::UnixStream::pair()?;
            std::thread::spawn(move || {
                let Ok(ControlClientMsg::Hello(_)) = read_sync_frame(&mut server_end) else {
                    return;
                };
                let ok = ControlHelloOk {
                    control_version: 1,
                    protocol_version: 1,
                    build: "test".into(),
                    separator: '/',
                    home: "/tmp".into(),
                    features: Vec::new(),
                    instance: "test".into(),
                };
                if write_sync_frame(&mut server_end, &ControlServerMsg::HelloOk(ok)).is_err() {
                    return;
                }
                let mut seen = 0usize;
                while let Ok(msg) = read_sync_frame(&mut server_end) {
                    if let ControlClientMsg::Request { req_id, .. } = msg {
                        seen += 1;
                        if seen == 1 {
                            // Simulate a slow RPC (e.g. big git diff or file search).
                            std::thread::sleep(Duration::from_millis(220));
                        }
                        let resp = ControlServerMsg::Response {
                            req_id,
                            reply: ControlReply::Ok(ReplyOk::Routes(Vec::new())),
                        };
                        if write_sync_frame(&mut server_end, &resp).is_err() {
                            break;
                        }
                    }
                }
            });
            Ok(client_end)
        }

        fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }

        fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
            None
        }

        fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
            HashSet::new()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = GatewayStore::open(dir.path().to_path_buf());
    store
        .update_config(|c| {
            c.enabled = true;
            c.lan_only = true;
        })
        .unwrap();

    let server = GatewayServer::start(store, Arc::new(SlowControlBackend))
        .await
        .unwrap();
    let bundle = server
        .issue_pairing_bundle(MobileRole::Interactive, Some(300))
        .unwrap();

    let phone = GatewayClient::bind(SecretKey::generate(), None, true)
        .await
        .unwrap();
    let reply = phone
        .pair(
            &bundle,
            PairRequest {
                secret_b64: bundle.secret_b64.clone(),
                device_name: "Test iPhone".into(),
                platform: "ios".into(),
                app_version: "0.6.0".into(),
                requested_role: MobileRole::Interactive,
            },
        )
        .await
        .unwrap();
    assert!(reply.ok);

    let conn = phone
        .connect(&bundle.node_id, &bundle.lan_addrs, None)
        .await
        .unwrap();
    let ctrl = conn.open_control_client("Test iPhone", None).await.unwrap();

    // Request #1 times out at 50ms while server sleeps 220ms.
    let err = ctrl
        .request_with_timeout(ControlRequest::Routes, Duration::from_millis(50))
        .await
        .expect_err("first slow RPC should time out");
    assert!(err.to_string().contains("timed out"));
    assert!(
        !ctrl.is_closed(),
        "a single RPC timeout must not close the shared control stream"
    );

    // Wait for late reply #1 to be discarded cleanly, then send request #2.
    tokio::time::sleep(Duration::from_millis(240)).await;
    let reply2 = ctrl
        .request_with_timeout(ControlRequest::Routes, Duration::from_secs(2))
        .await
        .expect("subsequent RPC must succeed on the same control stream");
    assert!(matches!(reply2, ReplyOk::Routes(_)));
    assert!(!ctrl.is_closed());

    ctrl.close().await;
    conn.close();
    phone.close().await;
    server.shutdown().await;
}

/// Opt-in live relay round-trip verification:
/// `ANTERM_TEST_RELAY_URL="https://relay.example.com?quic_port=40810" cargo test -p anterm-gateway live_relay_pairing_and_connect -- --ignored --nocapture`
#[tokio::test]
#[ignore = "requires ANTERM_TEST_RELAY_URL pointing to a reachable iroh-relay"]
async fn live_relay_pairing_and_connect() {
    let relay_url = std::env::var("ANTERM_TEST_RELAY_URL")
        .expect("set ANTERM_TEST_RELAY_URL to run live relay verification");

    let dir = tempfile::tempdir().expect("tempdir");
    let store = GatewayStore::open(dir.path().to_path_buf());
    store
        .update_config(|c| {
            c.enabled = true;
            c.lan_only = false;
            c.relay_url = Some(relay_url.clone());
        })
        .expect("save config");

    let (theme_tx, _theme_rx) =
        tokio::sync::watch::channel(Some(sample_theme("github_dark", true, 0x0d1117)));
    let backend = Arc::new(MockBackend {
        transcript_path: Mutex::new(None),
        preview_ports: Mutex::new(HashSet::new()),
        theme_tx,
    });

    let server = GatewayServer::start(store, backend)
        .await
        .expect("gateway server start");

    // Force pure-relay path (strip LAN direct addresses so traffic MUST traverse the relay).
    let mut bundle = server
        .issue_pairing_bundle(MobileRole::Interactive, Some(300))
        .expect("issue bundle");
    assert_eq!(bundle.relay_url.as_deref(), Some(relay_url.as_str()));
    bundle.lan_addrs.clear();

    // Give the host endpoint a brief moment to establish its home relay + QAD report.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;

    let phone_key = SecretKey::generate();
    let phone = GatewayClient::bind(phone_key, Some(&relay_url), false)
        .await
        .expect("phone bind");

    let reply = phone
        .pair(
            &bundle,
            PairRequest {
                secret_b64: bundle.secret_b64.clone(),
                device_name: "Relay Verification Client".into(),
                platform: "test".into(),
                app_version: "0.4.0".into(),
                requested_role: MobileRole::Interactive,
            },
        )
        .await
        .expect("relay pairing must succeed");
    assert!(reply.ok, "pair failed: {:?}", reply.error);

    let conn = phone
        .connect(&bundle.node_id, &[], Some(&relay_url))
        .await
        .expect("relay reconnect must succeed");
    let mut theme_stream = conn
        .open_theme(ThemeStreamOpen::default())
        .await
        .expect("open theme stream over relay");
    let initial = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        theme_stream.next_update(),
    )
    .await
    .expect("theme update timed out")
    .expect("theme update recv");
    assert_eq!(
        initial.theme.as_ref().map(|t| t.id.as_str()),
        Some("github_dark")
    );

    conn.close();
    phone.close().await;
    server.shutdown().await;
}

fn loopback_stream_pair() -> io::Result<(
    anterm_core::daemon::transport::Stream,
    anterm_core::daemon::transport::Stream,
)> {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::pair()
    }
    #[cfg(windows)]
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let client =
            std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2))?;
        let (server, _) = listener.accept()?;
        Ok((client, server))
    }
}

async fn connected_quic_pair() -> (
    iroh::Endpoint,
    iroh::Endpoint,
    iroh::endpoint::Connection,
    iroh::endpoint::Connection,
) {
    use iroh::endpoint::presets;
    let host_ep = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![anterm_protocol::gateway::GATEWAY_ALPN.to_vec()])
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await
        .expect("bind host endpoint");
    let phone_ep = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await
        .expect("bind phone endpoint");

    let host_addr = host_ep.addr();
    let accept_fut = async {
        host_ep
            .accept()
            .await
            .expect("incoming conn")
            .await
            .expect("accept handshake")
    };
    let connect_fut = async {
        phone_ep
            .connect(host_addr, anterm_protocol::gateway::GATEWAY_ALPN)
            .await
            .expect("connect handshake")
    };
    let (server_conn, client_conn) = tokio::join!(accept_fut, connect_fut);
    (host_ep, phone_ep, server_conn, client_conn)
}

#[tokio::test]
async fn pane_stream_teardown_does_not_deadlock_when_down_channel_is_full() {
    use anterm_core::daemon::protocol::{ClientMsg, DaemonMsg};
    use anterm_protocol::gateway::PaneStreamOpen;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    struct BurstPaneBackend {
        stream: Mutex<Option<anterm_core::daemon::transport::Stream>>,
    }

    impl GatewayBackend for BurstPaneBackend {
        fn host_name(&self) -> String {
            "Burst-Pane".into()
        }
        fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            self.stream
                .lock()
                .expect("stream mutex")
                .take()
                .ok_or_else(|| io::Error::other("already taken"))
        }
        fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
            None
        }
        fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
            HashSet::new()
        }
    }

    let (client_end, mut daemon_end) = loopback_stream_pair().expect("loopback stream pair");
    let stop_producer = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_producer);
    let producer = std::thread::spawn(move || {
        // Consume the ObserveSince request, then saturate `down_tx(64)` and the
        // QUIC flow-control window while the mobile client deliberately does not read.
        let Ok(ClientMsg::ObserveSince { .. }) = ClientMsg::read(&mut daemon_end) else {
            return;
        };
        let payload = vec![b'A'; 16 * 1024];
        while !stop_flag.load(Ordering::Acquire) {
            if DaemonMsg::Output(payload.clone())
                .encode(&mut daemon_end)
                .is_err()
            {
                break;
            }
        }
    });

    let backend: Arc<dyn GatewayBackend> = Arc::new(BurstPaneBackend {
        stream: Mutex::new(Some(client_end)),
    });
    let (host_ep, phone_ep, server_conn, client_conn) = connected_quic_pair().await;

    let (mut client_send, client_recv) = client_conn.open_bi().await.expect("open_bi");
    let open = PaneStreamOpen {
        pane_id: 1,
        since_offset: None,
        compress_zstd: false,
        route_key: None,
    };
    crate::wire::write_json_msg(&mut client_send, &open)
        .await
        .expect("write PaneStreamOpen");

    let (server_send, server_recv) = server_conn.accept_bi().await.expect("accept_bi");
    let handler = tokio::spawn(async move {
        crate::server::handle_pane_stream(
            MobileRole::Interactive,
            "Test Phone".into(),
            server_send,
            server_recv,
            &backend,
        )
        .await
    });

    // Give the producer + reader_task enough time to fill the bounded down_tx
    // channel (capacity 64) and park inside `down_tx.blocking_send`.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Close the client send half (or whole stream) without ever reading `client_recv`.
    let _ = client_send.finish();
    drop(client_recv);

    let res = tokio::time::timeout(Duration::from_secs(3), handler)
        .await
        .expect("handle_pane_stream deadlocked awaiting reader_task with a full down_tx");
    assert!(res.is_ok(), "handler task panicked: {res:?}");

    stop_producer.store(true, Ordering::Release);
    let _ = producer.join();
    client_conn.close(0u32.into(), b"done");
    server_conn.close(0u32.into(), b"done");
    phone_ep.close().await;
    host_ep.close().await;
}

#[tokio::test]
async fn control_stream_bridge_does_not_deadlock_when_down_channel_is_full() {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let (client_end, mut daemon_end) = loopback_stream_pair().expect("loopback stream pair");
    let stop_producer = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_producer);
    let producer = std::thread::spawn(move || {
        let chunk = vec![0x5Au8; 16 * 1024];
        while !stop_flag.load(Ordering::Acquire) {
            if daemon_end.write_all(&chunk).is_err() {
                break;
            }
        }
    });

    let (host_ep, phone_ep, server_conn, client_conn) = connected_quic_pair().await;
    let (mut client_send, client_recv) = client_conn.open_bi().await.expect("open_bi");
    // Write 1 byte so the peer actually accepts the bi stream on QUIC.
    tokio::io::AsyncWriteExt::write_all(&mut client_send, b"x")
        .await
        .expect("write initial byte");

    let (mut server_send, mut server_recv) = server_conn.accept_bi().await.expect("accept_bi");
    let handler = tokio::spawn(async move {
        crate::server::bridge_blocking_stream(client_end, &mut server_send, &mut server_recv).await
    });

    // Let `r_handle` fill `down_tx(32)` and park in `blocking_send`.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Close the client side without draining `client_recv`.
    let _ = client_send.finish();
    drop(client_recv);

    let res = tokio::time::timeout(Duration::from_secs(3), handler)
        .await
        .expect("bridge_blocking_stream deadlocked joining r_handle with a full down_tx");
    assert!(res.is_ok(), "bridge task panicked: {res:?}");

    stop_producer.store(true, Ordering::Release);
    let _ = producer.join();
    client_conn.close(0u32.into(), b"done");
    server_conn.close(0u32.into(), b"done");
    phone_ep.close().await;
    host_ep.close().await;
}

#[tokio::test]
async fn gateway_control_client_drops_excess_events_when_unpolled_without_stalling_rpcs() {
    use anterm_core::daemon::control::{
        CONTROL_VERSION, ControlClientMsg, ControlEvent, ControlHelloOk, ControlReply,
        ControlRequest, ControlServerMsg, ReplyOk,
    };
    use std::time::Duration;

    struct FloodEventsBackend {
        stream: Mutex<Option<anterm_core::daemon::transport::Stream>>,
    }

    impl GatewayBackend for FloodEventsBackend {
        fn host_name(&self) -> String {
            "Event-Flood".into()
        }
        fn open_control_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            self.stream
                .lock()
                .expect("stream mutex")
                .take()
                .ok_or_else(|| io::Error::other("already taken"))
        }
        fn open_pane_stream(&self) -> io::Result<anterm_core::daemon::transport::Stream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn pane_transcript(&self, _pane_id: u64) -> Option<PaneTranscriptSource> {
            None
        }
        fn allowed_preview_ports(&self, _pane_id: Option<u64>) -> HashSet<u16> {
            HashSet::new()
        }
    }

    let (client_end, mut server_end) = loopback_stream_pair().expect("loopback stream pair");
    let peer = std::thread::spawn(move || {
        let Ok(ControlClientMsg::Hello(_)) = ControlClientMsg::read(&mut server_end) else {
            return;
        };
        let ok = ControlHelloOk {
            control_version: CONTROL_VERSION,
            protocol_version: 1,
            build: "test".into(),
            separator: '/',
            home: "/tmp".into(),
            features: Vec::new(),
            instance: "flood".into(),
        };
        ControlServerMsg::HelloOk(ok)
            .encode(&mut server_end)
            .unwrap();
        let _ = std::io::Write::flush(&mut server_end);

        // Push more events than the bounded client queue (256) before serving Ping.
        for _ in 0..400 {
            if ControlServerMsg::Event(ControlEvent::LayoutResync)
                .encode(&mut server_end)
                .is_err()
            {
                return;
            }
        }
        let _ = std::io::Write::flush(&mut server_end);

        if let Ok(ControlClientMsg::Request { req_id, .. }) =
            ControlClientMsg::read(&mut server_end)
        {
            let _ = ControlServerMsg::Response {
                req_id,
                reply: ControlReply::Ok(ReplyOk::Pong),
            }
            .encode(&mut server_end);
            let _ = std::io::Write::flush(&mut server_end);
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let store = GatewayStore::open(dir.path().to_path_buf());
    store
        .update_config(|c| {
            c.enabled = true;
            c.lan_only = true;
        })
        .unwrap();
    let backend = Arc::new(FloodEventsBackend {
        stream: Mutex::new(Some(client_end)),
    });
    let server = GatewayServer::start(store, backend).await.unwrap();
    let bundle = server
        .issue_pairing_bundle(MobileRole::Interactive, Some(300))
        .unwrap();

    let phone = GatewayClient::bind(SecretKey::generate(), None, true)
        .await
        .unwrap();
    let reply = phone
        .pair(
            &bundle,
            PairRequest {
                secret_b64: bundle.secret_b64.clone(),
                device_name: "Test iPhone".into(),
                platform: "ios".into(),
                app_version: "0.7.0".into(),
                requested_role: MobileRole::Interactive,
            },
        )
        .await
        .unwrap();
    assert!(reply.ok);

    let conn = phone
        .connect(&bundle.node_id, &bundle.lan_addrs, None)
        .await
        .unwrap();
    let ctrl = conn.open_control_client("Test iPhone", None).await.unwrap();

    // Give the mock peer time to overflow the client's bounded event queue.
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Even without calling `next_event()`, Ping RPC must still succeed promptly.
    let ping = ctrl
        .request_with_timeout(ControlRequest::Ping, Duration::from_secs(2))
        .await
        .expect("Ping must succeed even when event queue is full");
    assert_eq!(ping, ReplyOk::Pong);

    // Drop `ctrl` without calling `close()` to verify `Drop` aborts io_task cleanly.
    drop(ctrl);
    let _ = peer.join();
    conn.close();
    phone.close().await;
    server.shutdown().await;
}
