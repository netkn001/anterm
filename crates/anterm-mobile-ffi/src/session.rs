//! Stateful UniFFI session objects bridging SwiftUI/Metal on iOS to
//! `anterm-gateway` (`iroh` QUIC) and `anterm-client-core` (`HeadlessTerminal`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anterm_client_core::HeadlessTerminal;
use anterm_core::daemon::control::{ControlEvent, ControlRequest, PaneAgentState, ReplyOk};
use anterm_core::machine::{Machine, PaneRecord, TabId};
use anterm_gateway::client::{
    GatewayClient, GatewayConnection, GatewayControlClient, GatewayPaneStream,
};
use anterm_gateway::{
    HostThemeSnapshot, MobileRole, PairRequest, PairingBundle, PaneStreamOpen, PortTunnelOpen,
    ThemeStreamOpen, TranscriptStreamOpen,
};
use anterm_protocol::cli_agent::AgentStatus;
use anterm_protocol::pane::{ClientMsg, DaemonMsg, LeaseRequest, ReplayMode, WinSize};
use anterm_protocol::util::{unix_now, write_atomic_private};
use iroh::SecretKey;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use crate::types::{
    FfiAgentStatus, FfiFileEntry, FfiGitChangedFile, FfiGitDiffSnapshot, FfiHostTheme,
    FfiMobileRole, FfiPairedHost, FfiPaneSummary, FfiQuickApproval, FfiReflowLine, FfiReflowSpan,
    FfiRemoteRoute, FfiTabSummary, FfiTranscriptBatch, FfiTranscriptEntry, FfiWorkspaceEvent,
    FfiWorkspaceEventKind, FfiWorkspaceSnapshot, MobileError, approval_bytes,
    host_theme_to_palette, parse_cli_agent,
};

const DEVICE_KEY_FILE: &str = "mobile_device.key";
const DEVICE_NAME_FILE: &str = "mobile_device_name.txt";
const PAIRED_HOSTS_FILE: &str = "paired_hosts.json";
const HOST_THEMES_FILE: &str = "host_themes.json";
const PANE_INPUT_QUEUE: usize = 256;
const TRANSCRIPT_BATCH_QUEUE: usize = 64;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CachedHostThemes {
    #[serde(default)]
    last_active_host_id: Option<String>,
    #[serde(default)]
    by_host: HashMap<String, HostThemeSnapshot>,
}

/// Root mobile client owned by the iOS app process.
#[derive(uniffi::Object)]
pub struct MobileClient {
    storage_dir: PathBuf,
    device_name: Mutex<String>,
    secret_key: SecretKey,
    rt: Arc<tokio::runtime::Runtime>,
    hosts: Mutex<Vec<FfiPairedHost>>,
    theme_cache: Arc<Mutex<CachedHostThemes>>,
}

#[uniffi::export]
impl MobileClient {
    /// Initialize (or reload) the mobile client identity and paired host list
    /// stored under `storage_dir`.
    #[uniffi::constructor]
    pub fn new(storage_dir: String, device_name: String) -> Result<Arc<Self>, MobileError> {
        let dir = PathBuf::from(&storage_dir);
        std::fs::create_dir_all(&dir)?;
        let secret_key = load_or_create_device_key(&dir)?;
        let hosts = load_paired_hosts(&dir).unwrap_or_default();
        let theme_cache = load_host_themes(&dir).unwrap_or_default();
        let saved_name = std::fs::read_to_string(dir.join(DEVICE_NAME_FILE))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let initial_name = saved_name.unwrap_or_else(|| {
            let trimmed = device_name.trim();
            if trimmed.is_empty() {
                "Anterm iOS".to_string()
            } else {
                trimmed.chars().take(64).collect()
            }
        });
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(4)
            .build()
            .map_err(|e| MobileError::msg(format!("tokio runtime failed: {e}")))?;

        Ok(Arc::new(Self {
            storage_dir: dir,
            device_name: Mutex::new(initial_name),
            secret_key,
            rt: Arc::new(rt),
            hosts: Mutex::new(hosts),
            theme_cache: Arc::new(Mutex::new(theme_cache)),
        }))
    }

    /// Public Ed25519 `iroh` NodeId of this mobile device.
    pub fn device_node_id(&self) -> String {
        self.secret_key.public().to_string()
    }

    /// Current display name advertised by this mobile device during pairing.
    pub fn device_name(&self) -> String {
        self.device_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Update and persist this mobile device's display name (used when pairing
    /// with desktop hosts, since iOS 16+ redacts `UIDevice.current.name`).
    pub fn set_device_name(&self, name: String) -> Result<String, MobileError> {
        let cleaned: String = name.trim().chars().take(64).collect();
        if cleaned.is_empty() {
            return Err(MobileError::msg("device name cannot be empty"));
        }
        write_atomic_private(&self.storage_dir.join(DEVICE_NAME_FILE), cleaned.as_bytes())?;
        let mut guard = self.device_name.lock().unwrap_or_else(|e| e.into_inner());
        *guard = cleaned.clone();
        Ok(cleaned)
    }

    /// Return all hosts paired with this mobile device.
    pub fn list_paired_hosts(&self) -> Vec<FfiPairedHost> {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Rename a previously paired desktop/server host locally so multiple
    /// computers are easy to tell apart.
    pub fn rename_paired_host(
        &self,
        host_node_id: String,
        new_name: String,
    ) -> Result<FfiPairedHost, MobileError> {
        let cleaned: String = new_name.trim().chars().take(64).collect();
        if cleaned.is_empty() {
            return Err(MobileError::msg("host name cannot be empty"));
        }
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = guard.iter_mut().find(|h| h.host_node_id == host_node_id) else {
            return Err(MobileError::msg(format!(
                "unknown paired host: {host_node_id}"
            )));
        };
        host.host_name = cleaned;
        let updated = host.clone();
        save_paired_hosts(&self.storage_dir, &guard)?;
        Ok(updated)
    }

    /// Remove a previously paired host from local storage.
    pub fn remove_paired_host(&self, host_node_id: String) -> Result<(), MobileError> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|h| h.host_node_id != host_node_id);
        save_paired_hosts(&self.storage_dir, &guard)?;
        drop(guard);

        let mut cache = self.theme_cache.lock().unwrap_or_else(|e| e.into_inner());
        let changed = cache.by_host.remove(&host_node_id).is_some()
            || cache.last_active_host_id.as_deref() == Some(host_node_id.as_str());
        if cache.last_active_host_id.as_deref() == Some(host_node_id.as_str()) {
            cache.last_active_host_id = None;
        }
        if changed {
            let _ = save_host_themes(&self.storage_dir, &cache);
        }
        Ok(())
    }

    /// Return the most recently synced PC desktop theme cached on this device so
    /// the mobile UI launches directly in the PC's theme before reconnecting.
    pub fn last_synced_theme(&self) -> Option<FfiHostTheme> {
        let cache = self.theme_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = cache.last_active_host_id.as_deref()
            && let Some(snap) = cache.by_host.get(id)
        {
            return Some(FfiHostTheme::from(snap));
        }
        cache.by_host.values().next().map(FfiHostTheme::from)
    }

    /// Return the last cached desktop theme for a specific paired host.
    pub fn cached_theme_for_host(&self, host_node_id: String) -> Option<FfiHostTheme> {
        let cache = self.theme_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.by_host.get(&host_node_id).map(FfiHostTheme::from)
    }

    /// Pair with a desktop/server host by scanning or pasting its
    /// `anterm://pair/v1?...` QR URI.
    pub fn pair_with_uri(&self, uri: String) -> Result<FfiPairedHost, MobileError> {
        let bundle = PairingBundle::from_uri(&uri).map_err(|e| MobileError::msg(e.to_string()))?;
        if bundle.is_expired(unix_now()) {
            return Err(MobileError::msg("pairing QR code has expired"));
        }

        let secret_key = self.secret_key.clone();
        let device_name = self.device_name();
        let relay = bundle.relay_url.clone();
        let lan_only = relay.is_none();

        let bundle_for_pair = bundle.clone();
        let reply = self.rt.block_on(async move {
            let client = GatewayClient::bind(secret_key, relay.as_deref(), lan_only).await?;
            let req = PairRequest {
                secret_b64: bundle_for_pair.secret_b64.clone(),
                device_name,
                platform: "ios".to_string(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                requested_role: MobileRole::Interactive,
            };
            let res = client.pair(&bundle_for_pair, req).await;
            let _ = tokio::time::timeout(Duration::from_millis(500), client.close()).await;
            res
        })?;

        if !reply.ok {
            return Err(MobileError::msg(
                reply.error.unwrap_or_else(|| "pairing rejected".into()),
            ));
        }

        let paired = FfiPairedHost {
            host_node_id: bundle.node_id,
            host_name: reply
                .host_name
                .filter(|n| !n.is_empty())
                .unwrap_or(bundle.host_name),
            relay_url: bundle.relay_url,
            direct_addrs: bundle.lan_addrs,
            role: reply.granted_role.into(),
            paired_at: unix_now(),
        };

        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|h| h.host_node_id != paired.host_node_id);
        guard.push(paired.clone());
        save_paired_hosts(&self.storage_dir, &guard)?;
        Ok(paired)
    }

    /// Connect to a paired host over E2EE `iroh` QUIC (12s default timeout).
    pub fn connect_host(&self, host_node_id: String) -> Result<Arc<MobileHostSession>, MobileError> {
        self.connect_host_with_timeout(host_node_id, 12_000)
    }

    /// Connect to a paired host over E2EE `iroh` QUIC with an explicit timeout
    /// so foreground reconnects can fail fast on transient post-wake hiccups.
    pub fn connect_host_with_timeout(
        &self,
        host_node_id: String,
        timeout_ms: u64,
    ) -> Result<Arc<MobileHostSession>, MobileError> {
        let host = self
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|h| h.host_node_id == host_node_id)
            .cloned()
            .ok_or_else(|| MobileError::msg(format!("unknown paired host: {host_node_id}")))?;

        let secret_key = self.secret_key.clone();
        let relay = host.relay_url.clone();
        let lan_addrs = host.direct_addrs.clone();
        let lan_only = relay.is_none();
        let node_id = host.host_node_id.clone();
        let timeout = Duration::from_millis(timeout_ms.clamp(1_000, 30_000));

        let (client, conn) = self.rt.block_on(async move {
            let client = GatewayClient::bind(secret_key, relay.as_deref(), lan_only).await?;
            match client
                .connect_with_timeout(&node_id, &lan_addrs, relay.as_deref(), timeout)
                .await
            {
                Ok(conn) => Ok::<_, anyhow::Error>((client, conn)),
                Err(err) => {
                    let _ = tokio::time::timeout(Duration::from_millis(500), client.close()).await;
                    Err(err)
                }
            }
        })?;

        let cached_for_host = self
            .theme_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_host
            .get(&host.host_node_id)
            .cloned();
        let current_theme = Arc::new(Mutex::new(cached_for_host.clone()));
        let open_panes: Arc<Mutex<Vec<Weak<PaneLiveTarget>>>> = Arc::new(Mutex::new(Vec::new()));
        let (theme_ev_tx, theme_ev_rx) = mpsc::channel::<()>(1);

        let theme_task = spawn_host_theme_sync(
            &self.rt,
            conn.clone(),
            host.host_node_id.clone(),
            self.storage_dir.clone(),
            Arc::clone(&self.theme_cache),
            Arc::clone(&current_theme),
            Arc::clone(&open_panes),
            theme_ev_tx.clone(),
            cached_for_host.map(|t| t.id),
        );

        Ok(Arc::new(MobileHostSession {
            host,
            device_name: self.device_name(),
            rt: Arc::clone(&self.rt),
            client: Mutex::new(Some(client)),
            conn,
            control: Mutex::new(None),
            connected: AtomicBool::new(true),
            current_theme,
            open_panes,
            _theme_ev_tx: theme_ev_tx,
            theme_ev_rx: Arc::new(tokio::sync::Mutex::new(theme_ev_rx)),
            theme_task: Mutex::new(Some(theme_task)),
        }))
    }
}

/// Shared terminal state and monotonic revision broadcast channel owned by a
/// [`MobilePaneSession`] (and preserved across reconnects via `resume_pane`).
struct PaneLiveTarget {
    term: Mutex<HeadlessTerminal>,
    rev_tx: watch::Sender<u64>,
}

impl PaneLiveTarget {
    fn new(term: HeadlessTerminal, initial_rev: u64) -> Self {
        let (rev_tx, _rx) = watch::channel(initial_rev);
        Self {
            term: Mutex::new(term),
            rev_tx,
        }
    }

    fn revision(&self) -> u64 {
        *self.rev_tx.borrow()
    }

    fn bump_revision(&self) {
        self.rev_tx.send_modify(|rev| *rev = rev.saturating_add(1));
    }

    fn wake_waiters(&self) {
        self.rev_tx.send_modify(|_| {});
    }
}

/// Active E2EE QUIC session to one paired host.
#[derive(uniffi::Object)]
pub struct MobileHostSession {
    host: FfiPairedHost,
    device_name: String,
    rt: Arc<tokio::runtime::Runtime>,
    client: Mutex<Option<GatewayClient>>,
    conn: GatewayConnection,
    control: Mutex<Option<Arc<GatewayControlClient>>>,
    connected: AtomicBool,
    current_theme: Arc<Mutex<Option<HostThemeSnapshot>>>,
    open_panes: Arc<Mutex<Vec<Weak<PaneLiveTarget>>>>,
    /// Retained so `theme_ev_rx` never yields `None` when connected to older
    /// desktop hosts that do not support `StreamKind::Theme`.
    _theme_ev_tx: mpsc::Sender<()>,
    theme_ev_rx: Arc<tokio::sync::Mutex<mpsc::Receiver<()>>>,
    theme_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl MobileHostSession {
    fn ensure_control(&self) -> Result<Arc<GatewayControlClient>, MobileError> {
        if !self.connected.load(Ordering::Relaxed) || self.conn.is_closed() {
            self.connected.store(false, Ordering::Relaxed);
            *self.control.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Err(MobileError::msg(
                self.conn
                    .close_reason()
                    .unwrap_or_else(|| "connection closed".into()),
            ));
        }
        {
            let mut guard = self.control.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.as_ref() {
                if !existing.is_closed() {
                    return Ok(Arc::clone(existing));
                }
                *guard = None;
            }
        }
        let conn = self.conn.clone();
        let dev = self.device_name.clone();
        let client = match self
            .rt
            .block_on(async move { conn.open_control_client(&dev, None).await })
        {
            Ok(c) => c,
            Err(e) => {
                if self.conn.is_closed() {
                    self.connected.store(false, Ordering::Relaxed);
                }
                return Err(e.into());
            }
        };
        let arc = Arc::new(client);
        let mut guard = self.control.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::clone(&arc));
        Ok(arc)
    }

    fn run_git(&self, ctrl: &GatewayControlClient, cwd: &str, args: &[&str]) -> anyhow::Result<String> {
        let cwd_s = cwd.to_string();
        let arg_vec: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        self.rt.block_on(async move {
            let reply = ctrl
                .request(ControlRequest::Git {
                    cwd: cwd_s,
                    args: arg_vec,
                })
                .await?;
            match reply {
                ReplyOk::Output(out) => Ok(String::from_utf8_lossy(&out.stdout).to_string()),
                other => anyhow::bail!("unexpected git reply: {other:?}"),
            }
        })
    }

    fn attach_pane_target(
        &self,
        pane_id: u64,
        target: Arc<PaneLiveTarget>,
        resume_offset: u64,
    ) -> Result<Arc<MobilePaneSession>, MobileError> {
        let conn = self.conn.clone();
        let since_offset = (resume_offset > 0).then_some(resume_offset);
        let stream: GatewayPaneStream = self.rt.block_on(async move {
            conn.open_pane(PaneStreamOpen {
                pane_id,
                route_key: None,
                since_offset,
                compress_zstd: true,
            })
            .await
        })?;

        {
            let mut panes = self.open_panes.lock().unwrap_or_else(|e| e.into_inner());
            panes.retain(|w| w.strong_count() > 0);
            if !panes
                .iter()
                .any(|w| w.upgrade().is_some_and(|arc| Arc::ptr_eq(&arc, &target)))
            {
                panes.push(Arc::downgrade(&target));
            }
        }

        let (tx, rx) = mpsc::channel::<ClientMsg>(PANE_INPUT_QUEUE);
        let alive = Arc::new(AtomicBool::new(true));
        let handle = spawn_pane_stream_task(
            &self.rt,
            stream,
            Arc::clone(&target),
            rx,
            Arc::clone(&alive),
            resume_offset,
        );

        Ok(Arc::new(MobilePaneSession {
            pane_id,
            device_name: self.device_name.clone(),
            rt: Arc::clone(&self.rt),
            target,
            tx,
            alive,
            has_lease: AtomicBool::new(false),
            task: Mutex::new(Some(handle)),
        }))
    }
}

/// Off-screen staging buffer for initial `ObserveSince` replay (`Full` or `Delta`).
///
/// Prevents the UI from ever flashing an empty terminal or intermediate historical
/// segments while the daemon streams a multi-segment replay; commits atomically
/// as soon as post-replay metadata/live output arrives or after a brief quiet window.
struct StagingReplay {
    mode: ReplayMode,
    full_term: Option<HeadlessTerminal>,
    delta_msgs: Vec<DaemonMsg>,
    expect_snapshot: bool,
    saw_size: bool,
    saw_sized_snapshot: bool,
    deadline: tokio::time::Instant,
}

fn spawn_pane_stream_task(
    rt: &tokio::runtime::Runtime,
    mut stream: GatewayPaneStream,
    target: Arc<PaneLiveTarget>,
    mut rx: mpsc::Receiver<ClientMsg>,
    alive: Arc<AtomicBool>,
    prev_consumed_offset: u64,
) -> tokio::task::JoinHandle<()> {
    rt.spawn(async move {
        let mut staging: Option<StagingReplay> = None;

        loop {
            let deadline = staging.as_ref().map(|st| st.deadline);
            let settle_sleep = async move {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(settle_sleep);

            tokio::select! {
                maybe_out = rx.recv() => {
                    match maybe_out {
                        Some(msg) => {
                            if stream.send_msg(&msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = &mut settle_sleep, if deadline.is_some() => {
                    if let Some(st) = staging.take() {
                        commit_staging(&target, st, None);
                    }
                }
                incoming = stream.recv_msg() => {
                    match incoming {
                        Ok(daemon_msg) => {
                            match &daemon_msg {
                                DaemonMsg::ReplayCursor { offset, mode } => {
                                    if let Some(prev) = staging.take() {
                                        commit_staging(&target, prev, None);
                                    }
                                    match mode {
                                        ReplayMode::Full => {
                                            let palette = target
                                                .term
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .palette()
                                                .clone();
                                            let mut full_term = HeadlessTerminal::new(100, 30);
                                            full_term.set_palette(palette);
                                            full_term.apply_daemon_msg(&daemon_msg);
                                            staging = Some(StagingReplay {
                                                mode: ReplayMode::Full,
                                                full_term: Some(full_term),
                                                delta_msgs: Vec::new(),
                                                expect_snapshot: true,
                                                saw_size: false,
                                                saw_sized_snapshot: false,
                                                deadline: tokio::time::Instant::now()
                                                    + Duration::from_millis(1500),
                                            });
                                        }
                                        ReplayMode::Delta => {
                                            let expect_snapshot = *offset > prev_consumed_offset;
                                            let wait_ms = if expect_snapshot { 1500 } else { 40 };
                                            staging = Some(StagingReplay {
                                                mode: ReplayMode::Delta,
                                                full_term: None,
                                                delta_msgs: vec![daemon_msg],
                                                expect_snapshot,
                                                saw_size: false,
                                                saw_sized_snapshot: false,
                                                deadline: tokio::time::Instant::now()
                                                    + Duration::from_millis(wait_ms),
                                            });
                                        }
                                    }
                                }
                                DaemonMsg::Size(_) | DaemonMsg::Snapshot(_) if staging.is_some() => {
                                    if let Some(st) = staging.as_mut() {
                                        if matches!(daemon_msg, DaemonMsg::Size(_)) {
                                            st.saw_size = true;
                                        } else if st.mode == ReplayMode::Delta || st.saw_size {
                                            st.saw_sized_snapshot = true;
                                        }
                                        if let Some(full) = st.full_term.as_mut() {
                                            full.apply_daemon_msg(&daemon_msg);
                                        } else {
                                            st.delta_msgs.push(daemon_msg);
                                        }
                                        if st.saw_sized_snapshot
                                            || (!st.expect_snapshot && st.saw_size)
                                        {
                                            // Normal panes commit in 0ms on the trailing
                                            // metadata frame (`Prompt`/`Cwd`/`Agent`);
                                            // 150ms quiet window protects multi-segment
                                            // replays over cellular links from committing
                                            // an older segment prematurely.
                                            st.deadline = tokio::time::Instant::now()
                                                + Duration::from_millis(150);
                                        }
                                    }
                                }
                                DaemonMsg::Error(_) => {
                                    // Do not commit a partial replay on daemon error.
                                    break;
                                }
                                _ => {
                                    if let Some(st) = staging.take() {
                                        commit_staging(&target, st, Some(&daemon_msg));
                                    } else {
                                        let summary = {
                                            let mut guard = target
                                                .term
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            guard.apply_daemon_msg(&daemon_msg)
                                        };
                                        if summary.grid_changed || target.revision() == 0 {
                                            target.bump_revision();
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }
        alive.store(false, Ordering::Relaxed);
        target.wake_waiters();
    })
}

fn commit_staging(
    target: &PaneLiveTarget,
    st: StagingReplay,
    trailing: Option<&DaemonMsg>,
) {
    let mut should_bump = false;
    {
        let mut guard = target.term.lock().unwrap_or_else(|e| e.into_inner());
        match st.mode {
            ReplayMode::Full => {
                if let Some(mut full_term) = st.full_term {
                    if let Some(msg) = trailing {
                        full_term.apply_daemon_msg(msg);
                    }
                    guard.replace_terminal_state(full_term);
                    should_bump = true;
                }
            }
            ReplayMode::Delta => {
                for msg in &st.delta_msgs {
                    if guard.apply_daemon_msg(msg).grid_changed {
                        should_bump = true;
                    }
                }
                if let Some(msg) = trailing
                    && guard.apply_daemon_msg(msg).grid_changed
                {
                    should_bump = true;
                }
                if target.revision() == 0 {
                    should_bump = true;
                }
            }
        }
    }
    if should_bump {
        target.bump_revision();
    }
}

#[uniffi::export]
impl MobileHostSession {
    pub fn host_name(&self) -> String {
        self.host.host_name.clone()
    }

    pub fn host_node_id(&self) -> String {
        self.host.host_node_id.clone()
    }

    pub fn role(&self) -> FfiMobileRole {
        self.host.role
    }

    /// Return the latest desktop theme synced from this connected host (if any).
    pub fn current_theme(&self) -> Option<FfiHostTheme> {
        self.current_theme
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(FfiHostTheme::from)
    }

    pub fn is_connected(&self) -> bool {
        if !self.connected.load(Ordering::Relaxed) {
            return false;
        }
        if self.conn.is_closed() {
            self.connected.store(false, Ordering::Relaxed);
            return false;
        }
        if let Some(ctrl) = self.control.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && ctrl.is_closed()
        {
            self.connected.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Notify `iroh` that the mobile network interface changed (e.g. Wi-Fi <-> 5G
    /// handoff or iOS foreground resume) so QUIC migrates paths promptly.
    pub fn notify_network_change(&self) {
        let client = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(client) = client {
            self.rt.spawn(async move {
                client.network_change().await;
            });
        }
    }

    /// Actively probe whether the E2EE QUIC connection and control stream are
    /// still responsive (used on iOS foreground resume to detect dead/suspended
    /// sockets quickly without waiting for a full 30s QUIC idle timeout).
    pub fn probe_alive(&self, timeout_ms: u64) -> bool {
        if !self.is_connected() {
            return false;
        }
        let client = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Ok(ctrl) = self.ensure_control() else {
            self.connected.store(false, Ordering::Relaxed);
            return false;
        };
        let dur = Duration::from_millis(timeout_ms.clamp(200, 10_000));
        let ok = self
            .rt
            .block_on(async {
                if let Some(client) = client {
                    client.network_change().await;
                }
                ctrl.request_with_timeout(ControlRequest::Ping, dur).await
            })
            .is_ok();
        if !ok {
            self.connected.store(false, Ordering::Relaxed);
            if let Some(stale) = self.control.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = self.rt.spawn(async move {
                    stale.close().await;
                });
            }
        }
        ok
    }

    /// Fetch the live desktop workspace snapshot (tabs, split panes, tags,
    /// coding-agent statuses, active listening ports, and SSH/WSL routes).
    /// Pipelines metadata and per-pane port lookups concurrently (~2 RTTs total
    /// instead of 3 + N serial RTTs).
    pub fn fetch_workspace(&self) -> Result<FfiWorkspaceSnapshot, MobileError> {
        let ctrl = self.ensure_control()?;
        let (machine, agent_states, routes, ports_by_pane) = match self.rt.block_on(async {
            let (machine_res, agents_res, routes_res) = tokio::join!(
                ctrl.request(ControlRequest::MachineGet),
                ctrl.request(ControlRequest::AgentStates),
                ctrl.request(ControlRequest::Routes),
            );
            let machine = match machine_res? {
                ReplyOk::MachineTree(m) => *m,
                other => anyhow::bail!("unexpected MachineGet reply: {other:?}"),
            };
            let agents = match agents_res {
                Ok(ReplyOk::AgentStates(states)) => states,
                _ => Vec::new(),
            };
            let routes = match routes_res {
                Ok(ReplyOk::Routes(routes)) => routes,
                _ => Vec::new(),
            };

            let mut ports_by_pane: HashMap<u64, Vec<u16>> = HashMap::new();
            let mut join_set = tokio::task::JoinSet::new();
            for pane in machine.panes.iter().filter(|p| p.live) {
                let pane_id = pane.id;
                let ctrl_clone = Arc::clone(&ctrl);
                join_set.spawn(async move {
                    let res = ctrl_clone
                        .request_with_timeout(
                            ControlRequest::PaneProcs { pane_id },
                            Duration::from_millis(1500),
                        )
                        .await;
                    (pane_id, res)
                });
            }
            while let Some(joined) = join_set.join_next().await {
                if let Ok((pane_id, Ok(ReplyOk::PaneProcs(procs)))) = joined {
                    let mut ports: Vec<u16> = procs.ports.into_iter().map(|p| p.port).collect();
                    ports.sort_unstable();
                    ports.dedup();
                    ports_by_pane.insert(pane_id, ports);
                }
            }

            Ok::<_, anyhow::Error>((machine, agents, routes, ports_by_pane))
        }) {
            Ok(tuple) => tuple,
            Err(e) => {
                if self.conn.is_closed() || ctrl.is_closed() {
                    self.connected.store(false, Ordering::Relaxed);
                    *self.control.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                return Err(e.into());
            }
        };

        Ok(build_workspace_snapshot(
            &self.host.host_name,
            machine,
            agent_states,
            ports_by_pane,
            routes,
        ))
    }

    /// Wait up to `timeout_ms` for the next live desktop control event
    /// (`Layout`, `LayoutResync`, `AgentStatus`, `PaneExited`, `ThemeChanged`,
    /// or `Disconnected`).
    pub fn poll_workspace_event(&self, timeout_ms: u64) -> Option<FfiWorkspaceEvent> {
        if !self.is_connected() {
            return Some(FfiWorkspaceEvent {
                kind: FfiWorkspaceEventKind::Disconnected,
                pane_id: None,
                detail: self
                    .conn
                    .close_reason()
                    .or_else(|| Some("connection closed".into())),
            });
        }
        // Surface any pending live desktop theme change immediately before
        // blocking on the control stream.
        if let Ok(mut rx) = self.theme_ev_rx.try_lock()
            && rx.try_recv().is_ok()
        {
            while rx.try_recv().is_ok() {}
            let theme_id = self
                .current_theme
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|t| t.id.clone());
            return Some(FfiWorkspaceEvent {
                kind: FfiWorkspaceEventKind::ThemeChanged,
                pane_id: None,
                detail: theme_id,
            });
        }
        let ctrl = match self.ensure_control() {
            Ok(c) => c,
            Err(e) => {
                self.connected.store(false, Ordering::Relaxed);
                return Some(FfiWorkspaceEvent {
                    kind: FfiWorkspaceEventKind::Disconnected,
                    pane_id: None,
                    detail: Some(e.to_string()),
                });
            }
        };
        enum PollOutcome {
            Theme,
            Control(Option<ControlEvent>),
        }
        let theme_ev_rx = Arc::clone(&self.theme_ev_rx);
        match self.rt.block_on(async {
            let mut rx = theme_ev_rx.lock().await;
            tokio::time::timeout(Duration::from_millis(timeout_ms), async {
                tokio::select! {
                    biased;
                    Some(()) = rx.recv() => {
                        while rx.try_recv().is_ok() {}
                        PollOutcome::Theme
                    }
                    ev = ctrl.next_event() => PollOutcome::Control(ev),
                }
            })
            .await
        }) {
            Ok(PollOutcome::Theme) => {
                let theme_id = self
                    .current_theme
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|t| t.id.clone());
                Some(FfiWorkspaceEvent {
                    kind: FfiWorkspaceEventKind::ThemeChanged,
                    pane_id: None,
                    detail: theme_id,
                })
            }
            Ok(PollOutcome::Control(Some(ev))) => match ev {
                ControlEvent::Layout { .. } | ControlEvent::LayoutResync => {
                    Some(FfiWorkspaceEvent {
                        kind: FfiWorkspaceEventKind::LayoutChanged,
                        pane_id: None,
                        detail: None,
                    })
                }
                ControlEvent::AgentStatus { pane_id, json } => Some(FfiWorkspaceEvent {
                    kind: FfiWorkspaceEventKind::AgentStatusChanged,
                    pane_id: Some(pane_id),
                    detail: Some(json.to_string()),
                }),
                ControlEvent::PaneExited { pane_id, code } => Some(FfiWorkspaceEvent {
                    kind: FfiWorkspaceEventKind::PaneExited,
                    pane_id: Some(pane_id),
                    detail: code.map(|c| format!("exit {c}")),
                }),
                _ => None,
            },
            Ok(PollOutcome::Control(None)) => {
                // Control event stream closed cleanly or due to dead QUIC connection.
                self.connected.store(false, Ordering::Relaxed);
                *self.control.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Some(FfiWorkspaceEvent {
                    kind: FfiWorkspaceEventKind::Disconnected,
                    pane_id: None,
                    detail: self
                        .conn
                        .close_reason()
                        .or_else(|| Some("control stream closed".into())),
                })
            }
            Err(_) => {
                if self.conn.is_closed() || ctrl.is_closed() {
                    self.connected.store(false, Ordering::Relaxed);
                    *self.control.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    return Some(FfiWorkspaceEvent {
                        kind: FfiWorkspaceEventKind::Disconnected,
                        pane_id: None,
                        detail: self
                            .conn
                            .close_reason()
                            .or_else(|| Some("connection lost".into())),
                    });
                }
                None
            }
        }
    }

    /// Explicit Handoff: ask the desktop host to switch its active tab to `tab_id`.
    /// Regular tab navigation on mobile never invokes this unless the user taps Handoff.
    pub fn handoff_focus_desktop_tab(&self, tab_id: String) -> Result<(), MobileError> {
        let tab: TabId = serde_json::from_value(serde_json::Value::String(tab_id))
            .map_err(|e| MobileError::msg(format!("invalid tab_id: {e}")))?;
        let ctrl = self.ensure_control()?;
        self.rt.block_on(async move {
            ctrl.request(ControlRequest::SetActiveTab { tab }).await?;
            Ok::<_, anyhow::Error>(())
        })?;
        Ok(())
    }

    /// List entries inside `dir_path` on the paired host (directories first).
    pub fn list_directory(&self, dir_path: String) -> Result<Vec<FfiFileEntry>, MobileError> {
        let ctrl = self.ensure_control()?;
        let base = dir_path.clone();
        let entries = self.rt.block_on(async move {
            match ctrl
                .request(ControlRequest::ReadDir {
                    dir: dir_path,
                    root: None,
                })
                .await?
            {
                ReplyOk::Entries(entries) => Ok::<_, anyhow::Error>(entries),
                other => anyhow::bail!("unexpected ReadDir reply: {other:?}"),
            }
        })?;

        let mut out: Vec<FfiFileEntry> = entries
            .into_iter()
            .map(|e| {
                let full = Path::new(&base).join(&e.name);
                FfiFileEntry {
                    name: e.name,
                    path: full.display().to_string(),
                    is_dir: e.is_dir,
                    is_symlink: e.is_symlink,
                    ignored: e.ignored,
                }
            })
            .collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(out)
    }

    /// Read a UTF-8 text file from the paired host (capped at `max_bytes`).
    pub fn read_file_text(&self, file_path: String, max_bytes: u32) -> Result<String, MobileError> {
        let ctrl = self.ensure_control()?;
        let (_, blob) = self.rt.block_on(async move {
            ctrl.request_with_blob_reply(ControlRequest::ReadFile {
                path: file_path,
                max_bytes: u64::from(max_bytes.max(1024)),
            })
            .await
        })?;
        Ok(String::from_utf8_lossy(&blob).into_owned())
    }

    /// Fuzzy-search files under `root_dir` for mobile `@file` mentions.
    pub fn search_files(
        &self,
        root_dir: String,
        query: String,
        limit: u32,
    ) -> Result<Vec<FfiFileEntry>, MobileError> {
        let ctrl = self.ensure_control()?;
        let hits = self.rt.block_on(async move {
            match ctrl
                .request(ControlRequest::Search {
                    roots: vec![root_dir],
                    query,
                    limit: u64::from(limit.clamp(1, 200)),
                    max_dirs: 2000,
                    show_hidden: false,
                })
                .await?
            {
                ReplyOk::Hits(hits) => Ok::<_, anyhow::Error>(hits),
                other => anyhow::bail!("unexpected Search reply: {other:?}"),
            }
        })?;
        Ok(hits
            .into_iter()
            .map(|h| FfiFileEntry {
                name: h.name,
                path: h.path.display().to_string(),
                is_dir: h.is_dir,
                is_symlink: false,
                ignored: h.ignored,
            })
            .collect())
    }

    /// Fetch live Git branch, changed file list, and unified diff for `cwd`
    /// (optionally filtered to `file_path`).
    pub fn fetch_git_diff(
        &self,
        cwd: String,
        file_path: Option<String>,
    ) -> Result<FfiGitDiffSnapshot, MobileError> {
        let ctrl = self.ensure_control()?;
        let repo_root = self
            .rt
            .block_on(ctrl.request(ControlRequest::RepoRoot { path: cwd.clone() }))
            .ok()
            .and_then(|r| match r {
                ReplyOk::OptPath(p) => p,
                _ => None,
            })
            .unwrap_or(cwd);

        let branch = self
            .run_git(&ctrl, &repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_default()
            .trim()
            .to_string();

        let porcelain = self
            .run_git(&ctrl, &repo_root, &["status", "--porcelain=v1"])
            .unwrap_or_default();
        let files = parse_porcelain_files(&porcelain);

        let diff_args: Vec<&str> = match file_path.as_deref().filter(|s| !s.is_empty()) {
            Some(path) => vec!["diff", "HEAD", "--", path],
            None => vec!["diff", "HEAD"],
        };
        let mut unified_diff = self
            .run_git(&ctrl, &repo_root, &diff_args)
            .unwrap_or_default();
        if unified_diff.trim().is_empty() {
            // Fallback for repos without an initial commit yet or unstaged-only diff.
            let fallback: Vec<&str> = match file_path.as_deref().filter(|s| !s.is_empty()) {
                Some(path) => vec!["diff", "--", path],
                None => vec!["diff"],
            };
            unified_diff = self
                .run_git(&ctrl, &repo_root, &fallback)
                .unwrap_or_default();
        }

        Ok(FfiGitDiffSnapshot {
            repo_root,
            branch,
            files,
            unified_diff,
        })
    }

    /// Upload a photo/screenshot/attachment from iOS into the host's private temp
    /// directory and return its host path for attaching to an Agent prompt.
    pub fn upload_attachment(
        &self,
        filename: String,
        mime: String,
        data: Vec<u8>,
    ) -> Result<String, MobileError> {
        let ctrl = self.ensure_control()?;
        let (reply, _) = self.rt.block_on(async move {
            ctrl.request_with_blob(
                ControlRequest::UploadTempFile { filename, mime },
                data,
            )
            .await
        })?;
        match reply {
            ReplyOk::Path(path) => Ok(path),
            other => Err(MobileError::msg(format!(
                "unexpected UploadTempFile reply: {other:?}"
            ))),
        }
    }

    /// Query active localhost listening ports inside `pane_id`.
    pub fn query_pane_ports(&self, pane_id: u64) -> Result<Vec<u16>, MobileError> {
        let ctrl = self.ensure_control()?;
        let reply = self
            .rt
            .block_on(ctrl.request(ControlRequest::PaneProcs { pane_id }))?;
        match reply {
            ReplyOk::PaneProcs(procs) => {
                let mut ports: Vec<u16> = procs.ports.into_iter().map(|p| p.port).collect();
                ports.sort_unstable();
                ports.dedup();
                Ok(ports)
            }
            other => Err(MobileError::msg(format!(
                "unexpected PaneProcs reply: {other:?}"
            ))),
        }
    }

    /// Open a zero-PC-interference pane observation stream (`ObserveSince`).
    pub fn open_pane(
        &self,
        pane_id: u64,
        resume_offset: u64,
    ) -> Result<Arc<MobilePaneSession>, MobileError> {
        let mut headless = HeadlessTerminal::new(100, 30);
        if let Some(theme) = self
            .current_theme
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            headless.set_palette(host_theme_to_palette(theme));
        }
        let target = Arc::new(PaneLiveTarget::new(headless, 0));
        self.attach_pane_target(pane_id, target, resume_offset)
    }

    /// Reattach an existing [`MobilePaneSession`] onto this (reconnected) host
    /// session while preserving its in-memory `HeadlessTerminal`, using
    /// `ObserveSince` delta replay so only bytes produced while away are shipped
    /// and the UI never flashes blank or older scrollback segments.
    pub fn resume_pane(
        &self,
        existing: Arc<MobilePaneSession>,
    ) -> Result<Arc<MobilePaneSession>, MobileError> {
        existing.pause_stream();
        existing.has_lease.store(false, Ordering::Relaxed);
        let pane_id = existing.pane_id;
        let resume_offset = existing.consumed_offset();
        if let Some(theme) = self
            .current_theme
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let palette = host_theme_to_palette(theme);
            let mut guard = existing.target.term.lock().unwrap_or_else(|e| e.into_inner());
            if guard.palette() != &palette {
                guard.set_palette(palette);
            }
        }
        self.attach_pane_target(pane_id, Arc::clone(&existing.target), resume_offset)
    }

    /// Open a Layer 1 native coding-agent transcript stream (`StreamKind::Transcript`).
    pub fn open_transcript(
        &self,
        pane_id: u64,
        since_seq: u64,
    ) -> Result<Arc<MobileTranscriptSession>, MobileError> {
        let conn = self.conn.clone();
        let mut stream = self.rt.block_on(async move {
            conn.open_transcript(TranscriptStreamOpen { pane_id, since_seq })
                .await
        })?;

        let (tx, rx) = mpsc::channel::<FfiTranscriptBatch>(TRANSCRIPT_BATCH_QUEUE);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_bg = Arc::clone(&alive);
        let handle = self.rt.spawn(async move {
            while let Ok(batch) = stream.next_batch().await {
                let ffi_batch: FfiTranscriptBatch = batch.into();
                if tx.send(ffi_batch).await.is_err() {
                    break;
                }
            }
            alive_bg.store(false, Ordering::Relaxed);
        });

        Ok(Arc::new(MobileTranscriptSession {
            rt: Arc::clone(&self.rt),
            rx: Mutex::new(rx),
            alive,
            task: Mutex::new(Some(handle)),
        }))
    }

    /// Start a local loopback HTTP/WebSocket proxy on iOS (`127.0.0.1:<ephemeral>`)
    /// tunneling directly to `remote_port` on the desktop over E2EE QUIC so
    /// `WKWebView` previews localhost dev servers with zero VPN.
    pub fn start_preview_proxy(
        &self,
        remote_port: u16,
        pane_id: Option<u64>,
    ) -> Result<Arc<MobilePreviewProxy>, MobileError> {
        let conn = self.conn.clone();
        let (local_port, handle) = self.rt.block_on(async move {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let local_port = listener.local_addr()?.port();
            let handle = tokio::spawn(async move {
                let mut children = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        accept_res = listener.accept() => {
                            let Ok((mut tcp, _peer)) = accept_res else {
                                break;
                            };
                            let conn = conn.clone();
                            children.spawn(async move {
                                let Ok((mut q_send, mut q_recv)) = conn
                                    .open_port_tunnel(PortTunnelOpen {
                                        target_port: remote_port,
                                        pane_id,
                                    })
                                    .await
                                else {
                                    return;
                                };
                                let (mut tcp_read, mut tcp_write) = tcp.split();
                                let peer_stopped = tokio::sync::Notify::new();
                                let up = async {
                                    tokio::select! {
                                        _ = q_send.stopped() => {
                                            peer_stopped.notify_one();
                                        }
                                        _ = tokio::io::copy(&mut tcp_read, &mut q_send) => {
                                            let _ = q_send.finish();
                                        }
                                    }
                                };
                                let down = async {
                                    tokio::select! {
                                        _ = peer_stopped.notified() => {}
                                        _ = tokio::io::copy(&mut q_recv, &mut tcp_write) => {}
                                    }
                                    let _ = tcp_write.shutdown().await;
                                };
                                tokio::join!(up, down);
                            });
                        }
                        Some(_) = children.join_next(), if !children.is_empty() => {}
                    }
                }
                children.abort_all();
            });
            Ok::<_, anyhow::Error>((local_port, handle))
        })?;

        Ok(Arc::new(MobilePreviewProxy {
            local_port,
            remote_port,
            task: Mutex::new(Some(handle)),
        }))
    }

    pub fn disconnect(&self) {
        self.connected.store(false, Ordering::Relaxed);
        if let Some(handle) = self
            .theme_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        self.open_panes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some(ctrl) = self.control.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = self.rt.spawn(async move {
                ctrl.close().await;
            });
        }
        self.conn.close();
        if let Some(client) = self.client.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = self.rt.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_millis(500), client.close()).await;
            });
        }
    }
}

impl Drop for MobileHostSession {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// Active mobile pane session (Layer 2 zero-PC-impact reflow & Layer 3 opt-in Metal).
#[derive(uniffi::Object)]
pub struct MobilePaneSession {
    pane_id: u64,
    device_name: String,
    rt: Arc<tokio::runtime::Runtime>,
    target: Arc<PaneLiveTarget>,
    tx: mpsc::Sender<ClientMsg>,
    alive: Arc<AtomicBool>,
    has_lease: AtomicBool,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[uniffi::export]
impl MobilePaneSession {
    pub fn pane_id(&self) -> u64 {
        self.pane_id
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn consumed_offset(&self) -> u64 {
        self.target
            .term
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .consumed_offset()
    }

    /// Monotonic revision bumped whenever a committed terminal grid update lands.
    /// Remains `0` on a brand-new pane until its initial replay completes atomically.
    pub fn grid_revision(&self) -> u64 {
        self.target.revision()
    }

    /// Wait up to `timeout_ms` for `grid_revision()` to differ from `last_revision`
    /// (or for the pane stream to end), waking immediately with sub-millisecond
    /// latency when new output arrives instead of fixed-interval polling.
    pub fn wait_for_grid_change(&self, last_revision: u64, timeout_ms: u64) -> u64 {
        let mut rx = self.target.rev_tx.subscribe();
        let current = *rx.borrow_and_update();
        if current != last_revision || !self.is_alive() {
            return current;
        }
        let dur = Duration::from_millis(timeout_ms.clamp(10, 5_000));
        self.rt.block_on(async {
            let _ = tokio::time::timeout(dur, rx.changed()).await;
            *rx.borrow()
        })
    }

    pub fn has_size_lease(&self) -> bool {
        self.has_lease.load(Ordering::Relaxed)
    }

    /// Pack the visible terminal grid into a compact 24-byte header + 16-byte/cell
    /// binary frame ready for direct Metal vertex/instance buffer upload.
    pub fn pack_metal_frame(&self) -> Vec<u8> {
        self.target
            .term
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pack_frame()
    }

    /// Produce Layer 2 zero-PC-interference logical-line reflowed rows.
    /// Pass `target_cols == 0` to emit clean unwrapped logical lines for native
    /// pixel-accurate mobile text wrapping (zero double-wrapping).
    pub fn reflow_lines(&self, target_cols: u16, max_lines: u32) -> Vec<FfiReflowLine> {
        let guard = self.target.term.lock().unwrap_or_else(|e| e.into_inner());
        let cols = if target_cols == 0 {
            0
        } else {
            usize::from(target_cols.max(20))
        };
        guard
            .reflow_lines(cols, max_lines as usize)
            .into_iter()
            .enumerate()
            .map(|(i, line)| FfiReflowLine {
                text: line.text,
                spans: line
                    .spans
                    .into_iter()
                    .map(|s| FfiReflowSpan {
                        text: s.text,
                        fg_rgba: s.fg_rgba,
                        bg_rgba: s.bg_rgba,
                        style: s.style,
                    })
                    .collect(),
                is_wrapped_continuation: line.is_continuation,
                row_index: i as u32,
            })
            .collect()
    }

    pub fn scroll_display(&self, delta: i32) {
        self.target
            .term
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scroll_display(delta);
        if self.target.revision() > 0 {
            self.target.bump_revision();
        }
    }

    pub fn send_bytes(&self, bytes: Vec<u8>) -> Result<(), MobileError> {
        if bytes.is_empty() {
            return Ok(());
        }
        {
            let mut guard = self.target.term.lock().unwrap_or_else(|e| e.into_inner());
            guard.observe_local_input(&bytes);
        }
        self.tx
            .try_send(ClientMsg::Input(bytes))
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => MobileError::msg("pane input queue full"),
                mpsc::error::TrySendError::Closed(_) => MobileError::msg("pane stream closed"),
            })
    }

    pub fn send_text(&self, text: String) -> Result<(), MobileError> {
        self.send_bytes(text.into_bytes())
    }

    pub fn send_quick_approval(
        &self,
        agent: Option<String>,
        action: FfiQuickApproval,
    ) -> Result<(), MobileError> {
        let parsed = agent.as_deref().and_then(parse_cli_agent);
        let bytes = approval_bytes(parsed, action);
        self.send_bytes(bytes)
    }

    /// Layer 3 explicit opt-in: acquire temporary PTY column lease for fullscreen TUIs.
    pub fn take_size_lease(&self, cols: u16, rows: u16) -> Result<(), MobileError> {
        let size = WinSize {
            cols: cols.max(20),
            rows: rows.max(6),
            cell_w: 0,
            cell_h: 0,
        };
        self.tx
            .try_send(ClientMsg::Lease(LeaseRequest::Take {
                size,
                by: self.device_name.clone(),
            }))
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => MobileError::msg("pane input queue full"),
                mpsc::error::TrySendError::Closed(_) => MobileError::msg("pane stream closed"),
            })?;
        self.has_lease.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Explicitly release temporary PTY size lease back to the desktop.
    pub fn release_size_lease(&self) -> Result<(), MobileError> {
        if self.has_lease.swap(false, Ordering::Relaxed) {
            let _ = self.tx.try_send(ClientMsg::Lease(LeaseRequest::Release));
        }
        Ok(())
    }

    /// Stop the background stream reader task without discarding the in-memory
    /// `HeadlessTerminal`, so a subsequent `resume_pane` can catch up via delta.
    pub fn pause_stream(&self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(handle) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
        self.target.wake_waiters();
    }

    pub fn close(&self) {
        let _ = self.release_size_lease();
        self.pause_stream();
    }
}

impl Drop for MobilePaneSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Active Layer 1 coding-agent structured transcript stream.
#[derive(uniffi::Object)]
pub struct MobileTranscriptSession {
    rt: Arc<tokio::runtime::Runtime>,
    rx: Mutex<mpsc::Receiver<FfiTranscriptBatch>>,
    alive: Arc<AtomicBool>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[uniffi::export]
impl MobileTranscriptSession {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Wait up to `timeout_ms` for the next incremental transcript batch.
    pub fn poll_batch(&self, timeout_ms: u64) -> Option<FfiTranscriptBatch> {
        let mut rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_millis(timeout_ms), rx.recv())
                .await
                .ok()
                .flatten()
        })
    }

    /// Retained for UniFFI API compatibility; transcripts are streamed
    /// incrementally via [`Self::poll_batch`] so the FFI layer does not keep a
    /// duplicate copy of the entire session history in memory.
    pub fn cached_entries(&self) -> Vec<FfiTranscriptEntry> {
        Vec::new()
    }

    pub fn close(&self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(handle) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
    }
}

impl Drop for MobileTranscriptSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Loopback TCP proxy forwarding iOS `WKWebView` traffic into a desktop `PortTunnel`.
#[derive(uniffi::Object)]
pub struct MobilePreviewProxy {
    local_port: u16,
    remote_port: u16,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[uniffi::export]
impl MobilePreviewProxy {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn remote_port(&self) -> u16 {
        self.remote_port
    }

    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }

    pub fn stop(&self) {
        if let Some(handle) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
    }
}

impl Drop for MobilePreviewProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

fn load_or_create_device_key(dir: &Path) -> Result<SecretKey, MobileError> {
    let path = dir.join(DEVICE_KEY_FILE);
    if let Ok(bytes) = std::fs::read(&path)
        && bytes.len() == 32
    {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&bytes);
        return Ok(SecretKey::from_bytes(&raw));
    }
    let key = SecretKey::generate();
    write_atomic_private(&path, &key.to_bytes())?;
    Ok(key)
}

fn load_paired_hosts(dir: &Path) -> Option<Vec<FfiPairedHost>> {
    let raw = std::fs::read_to_string(dir.join(PAIRED_HOSTS_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_paired_hosts(dir: &Path, hosts: &[FfiPairedHost]) -> Result<(), MobileError> {
    let json = serde_json::to_vec_pretty(hosts)
        .map_err(|e| MobileError::msg(format!("failed to serialize hosts: {e}")))?;
    write_atomic_private(&dir.join(PAIRED_HOSTS_FILE), &json)?;
    Ok(())
}

fn load_host_themes(dir: &Path) -> Option<CachedHostThemes> {
    let raw = std::fs::read_to_string(dir.join(HOST_THEMES_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_host_themes(dir: &Path, cache: &CachedHostThemes) -> Result<(), MobileError> {
    let json = serde_json::to_vec_pretty(cache)
        .map_err(|e| MobileError::msg(format!("failed to serialize host themes: {e}")))?;
    write_atomic_private(&dir.join(HOST_THEMES_FILE), &json)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_host_theme_sync(
    rt: &tokio::runtime::Runtime,
    conn: GatewayConnection,
    host_node_id: String,
    storage_dir: PathBuf,
    theme_cache: Arc<Mutex<CachedHostThemes>>,
    current_theme: Arc<Mutex<Option<HostThemeSnapshot>>>,
    open_panes: Arc<Mutex<Vec<Weak<PaneLiveTarget>>>>,
    theme_ev_tx: mpsc::Sender<()>,
    cached_theme_id: Option<String>,
) -> tokio::task::JoinHandle<()> {
    rt.spawn(async move {
        let mut stream = match conn
            .open_theme(ThemeStreamOpen { cached_theme_id })
            .await
        {
            Ok(s) => s,
            Err(e) => {
                log::debug!("host theme stream unavailable: {e}");
                return;
            }
        };

        while let Ok(msg) = stream.next_update().await {
            let Some(snap) = msg.theme else {
                continue;
            };
            let palette = host_theme_to_palette(&snap);
            let changed = {
                let mut cur = current_theme.lock().unwrap_or_else(|e| e.into_inner());
                let diff = cur.as_ref() != Some(&snap);
                *cur = Some(snap.clone());
                diff
            };
            {
                let mut cache = theme_cache.lock().unwrap_or_else(|e| e.into_inner());
                let cache_dirty = cache.last_active_host_id.as_deref()
                    != Some(host_node_id.as_str())
                    || cache.by_host.get(&host_node_id) != Some(&snap);
                if cache_dirty {
                    cache.last_active_host_id = Some(host_node_id.clone());
                    cache.by_host.insert(host_node_id.clone(), snap);
                    let _ = save_host_themes(&storage_dir, &cache);
                }
            }
            if changed {
                let live_targets: Vec<Arc<PaneLiveTarget>> = {
                    let mut panes = open_panes.lock().unwrap_or_else(|e| e.into_inner());
                    panes.retain(|w| w.strong_count() > 0);
                    panes.iter().filter_map(Weak::upgrade).collect()
                };
                for target in live_targets {
                    target
                        .term
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .set_palette(palette.clone());
                    if target.revision() > 0 {
                        target.bump_revision();
                    }
                }
                let _ = theme_ev_tx.try_send(());
            }
        }
    })
}

fn build_workspace_snapshot(
    host_name: &str,
    machine: Machine,
    agent_states: Vec<PaneAgentState>,
    ports_by_pane: HashMap<u64, Vec<u16>>,
    routes: Vec<anterm_core::daemon::control::RouteInfo>,
) -> FfiWorkspaceSnapshot {
    let panes_by_id: HashMap<u64, PaneRecord> =
        machine.panes.into_iter().map(|p| (p.id, p)).collect();
    let agents_by_id: HashMap<u64, PaneAgentState> =
        agent_states.into_iter().map(|a| (a.pane_id, a)).collect();

    let active_tab_id = machine.active_tab.map(|t| t.to_string());
    let mut waiting_panes = Vec::new();

    // Order tabs identically to desktop's left sidebar (`sidebar_tag_sections`):
    // each tab is assigned its primary valid tag (first id in `tab.tags` present
    // in `machine.tags`), grouped in `machine.tags.tags` catalog order, followed
    // by all untagged tabs at the end.
    let primary_tags: Vec<Option<anterm_protocol::tag::TagId>> = machine
        .tabs
        .iter()
        .map(|tab| {
            tab.tags
                .iter()
                .copied()
                .find(|tid| machine.tags.get(*tid).is_some())
        })
        .collect();

    let mut ordered_indices = Vec::with_capacity(machine.tabs.len());
    for def in &machine.tags.tags {
        for (i, primary) in primary_tags.iter().enumerate() {
            if *primary == Some(def.id) {
                ordered_indices.push(i);
            }
        }
    }
    for (i, primary) in primary_tags.iter().enumerate() {
        if primary.is_none() {
            ordered_indices.push(i);
        }
    }

    let mut tabs = Vec::with_capacity(machine.tabs.len());
    let raw_tabs = machine.tabs;

    for idx in ordered_indices {
        let tab = &raw_tabs[idx];
        let tab_id_str = tab.id.to_string();
        let tag_label = primary_tags[idx]
            .and_then(|tid| machine.tags.get(tid))
            .map(|def| def.name.clone());
        let pane_ids = tab.root.pane_ids();
        let mut pane_summaries = Vec::with_capacity(pane_ids.len());

        for pid in pane_ids {
            let rec = panes_by_id.get(&pid);
            let live_agent = agents_by_id.get(&pid);

            let agent_enum = live_agent
                .and_then(|a| a.agent)
                .or_else(|| rec.and_then(|r| r.agent.as_ref().map(|f| f.agent)));

            let agent_name = agent_enum.map(|a| format!("{a:?}").to_lowercase());
            let (agent_status, agent_detail, has_transcript) = match live_agent {
                Some(a) => {
                    let st = match a.state.status {
                        AgentStatus::Working => FfiAgentStatus::Working,
                        AgentStatus::Waiting => FfiAgentStatus::Waiting,
                        AgentStatus::Idle | AgentStatus::Done => FfiAgentStatus::Idle,
                    };
                    let has_tx = a.state.transcript_path.is_some() || agent_enum.is_some();
                    (st, a.state.message.clone(), has_tx)
                }
                None => (FfiAgentStatus::Idle, None, agent_enum.is_some()),
            };

            let cwd = live_agent
                .and_then(|a| a.state.cwd.as_ref().map(|p| p.display().to_string()))
                .or_else(|| rec.and_then(|r| r.cwd.clone()));

            let title = rec
                .and_then(|r| {
                    r.osc_title
                        .as_deref()
                        .and_then(|t| clean_pane_title(t, host_name))
                })
                .or_else(|| rec.and_then(|r| clean_pane_title(&r.title, host_name)))
                .unwrap_or_else(|| format!("Pane #{pid}"));

            let summary = FfiPaneSummary {
                pane_id: pid,
                title,
                cwd,
                cols: 100,
                rows: 30,
                agent: agent_name,
                agent_status,
                agent_detail,
                has_transcript,
                listening_ports: ports_by_pane.get(&pid).cloned().unwrap_or_default(),
            };
            if summary.agent_status == FfiAgentStatus::Waiting {
                waiting_panes.push(summary.clone());
            }
            pane_summaries.push(summary);
        }

        let tab_title = tab
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| pane_summaries.first().map(|p| p.title.clone()))
            .unwrap_or_else(|| "Terminal".to_string());
        let active_pane_id = pane_summaries.first().map(|p| p.pane_id);
        let desktop_focused = active_tab_id.as_deref() == Some(tab_id_str.as_str());

        tabs.push(FfiTabSummary {
            tab_id: tab_id_str,
            title: tab_title,
            tag: tag_label,
            desktop_focused,
            hibernated: tab.hibernated,
            active_pane_id,
            panes: pane_summaries,
        });
    }

    let ffi_routes = routes
        .into_iter()
        .map(|r| {
            let host_label = r.host().unwrap_or(&r.key).to_string();
            FfiRemoteRoute {
                key: r.key,
                kind: r.kind,
                connected: r.connected,
                host_label,
            }
        })
        .collect();

    FfiWorkspaceSnapshot {
        host_name: host_name.to_string(),
        desktop_active_tab_id: active_tab_id,
        tabs,
        waiting_panes,
        routes: ffi_routes,
    }
}

/// Normalize a raw pane title (`osc_title` or fallback `title`) for mobile UI:
/// - Strips leading coding-agent spinner/status marks (e.g. `◐ `, `✳ `)
/// - Strips leading `user@host:` prefixes (e.g. `futsing@Mac-mini:/path` -> `/path`)
///   using the same shared helper as desktop (`anterm_core::tab_view::strip_host_prefix`)
/// - Also strips a bare `<host_name>:` prefix when followed by a path (`/` or `~`)
///   so non-`user@` shell titles do not repeat the connected host's name.
fn clean_pane_title(raw: &str, host_name: &str) -> Option<String> {
    let without_mark = anterm_core::tab_view::strip_status_mark(raw.trim());
    let without_user_host = anterm_core::tab_view::strip_host_prefix(without_mark).trim();
    let cleaned = strip_matching_host_prefix(without_user_host, host_name).trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

fn strip_matching_host_prefix<'a>(raw: &'a str, host_name: &str) -> &'a str {
    let host = host_name.trim();
    if host.is_empty() {
        return raw;
    }
    let Some((head, tail)) = raw.split_once(':') else {
        return raw;
    };
    let head_trimmed = head.trim();
    if head_trimmed.len() <= 1 {
        return raw;
    }
    let host_short = host.strip_suffix(".local").unwrap_or(host);
    let head_short = head_trimmed.strip_suffix(".local").unwrap_or(head_trimmed);
    if !head_short.eq_ignore_ascii_case(host_short) {
        return raw;
    }
    let rest = tail.trim_start();
    if rest.starts_with('/') || rest.starts_with('~') {
        rest
    } else {
        raw
    }
}

fn parse_porcelain_files(porcelain: &str) -> Vec<FfiGitChangedFile> {
    let mut out = Vec::new();
    for line in porcelain.lines() {
        if line.len() < 4 {
            continue;
        }
        let bytes = line.as_bytes();
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        let path = line[3..].trim().to_string();
        if path.is_empty() {
            continue;
        }
        let status = format!("{x}{y}").trim().to_string();
        let staged = x != ' ' && x != '?';
        out.push(FfiGitChangedFile {
            path,
            status: if status.is_empty() { "M".into() } else { status },
            staged,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use anterm_core::machine::{PaneNode, Tab, TabId};

    #[test]
    fn clean_pane_title_strips_user_at_host_and_matching_hostname() {
        assert_eq!(
            clean_pane_title(
                "futsing@futsingdeMac-mini:/Volumes/ext/developments/anterm",
                "futsingdeMac-mini",
            ),
            Some("/Volumes/ext/developments/anterm".to_string()),
        );
        assert_eq!(
            clean_pane_title("user@host: ~/work", "other-host"),
            Some("~/work".to_string()),
        );
        assert_eq!(
            clean_pane_title("ann@BOX:C:/src", "BOX"),
            Some("C:/src".to_string()),
        );
        assert_eq!(
            clean_pane_title(
                "futsingdeMac-mini:/Volumes/ext/developments/anterm",
                "futsingdeMac-mini",
            ),
            Some("/Volumes/ext/developments/anterm".to_string()),
        );
        assert_eq!(
            clean_pane_title("futsingdeMac-mini.local: ~/work", "futsingdeMac-mini"),
            Some("~/work".to_string()),
        );
        assert_eq!(
            clean_pane_title("✳ user@host:~/work", "host"),
            Some("~/work".to_string()),
        );
        assert_eq!(
            clean_pane_title("deploy@10.0.0.5:2222", "host"),
            Some("deploy@10.0.0.5:2222".to_string()),
        );
        assert_eq!(clean_pane_title("C:/src", "C"), Some("C:/src".to_string()));
        assert_eq!(clean_pane_title("user@host:   ", "host"), None);
        assert_eq!(
            clean_pane_title("agy --dangerously-skip-permissions", "host"),
            Some("agy --dangerously-skip-permissions".to_string()),
        );
    }

    #[test]
    fn build_workspace_snapshot_strips_hostname_from_pane_and_fallback_tab_titles() {
        let mut p1 = PaneRecord::new(1);
        p1.osc_title = Some("futsing@futsingdeMac-mini:/Volumes/ext/developments/anterm".into());
        p1.cwd = Some("/Volumes/ext/developments/anterm".into());

        let mut p2 = PaneRecord::new(2);
        p2.osc_title = Some("futsing@futsingdeMac-mini:".into());
        p2.title = "zsh".into();

        let mut machine = Machine::default();
        machine.tabs = vec![
            Tab {
                id: TabId::new(),
                name: Some("anterm".into()),
                tags: Vec::new(),
                root: PaneNode::Leaf { pane: 1 },
                hibernated: false,
            },
            Tab {
                id: TabId::new(),
                name: None,
                tags: Vec::new(),
                root: PaneNode::Leaf { pane: 2 },
                hibernated: false,
            },
        ];
        machine.panes = vec![p1, p2];

        let snap = build_workspace_snapshot(
            "futsingdeMac-mini",
            machine,
            Vec::new(),
            HashMap::new(),
            Vec::new(),
        );
        assert_eq!(snap.tabs[0].title, "anterm");
        assert_eq!(
            snap.tabs[0].panes[0].title,
            "/Volumes/ext/developments/anterm"
        );
        // Empty after stripping `user@host:` falls back to `rec.title` ("zsh").
        assert_eq!(snap.tabs[1].title, "zsh");
        assert_eq!(snap.tabs[1].panes[0].title, "zsh");
    }

    #[test]
    fn build_workspace_snapshot_groups_tabs_by_pc_tag_catalog_order_with_untagged_last() {
        use anterm_protocol::tag::{SidebarTags, TagColor};

        let mut catalog = SidebarTags::default();
        let tag_anterm = catalog.create("anterm", TagColor::Teal).unwrap();
        let tag_antium = catalog.create("antium", TagColor::Purple).unwrap();

        let mut machine = Machine::default();
        machine.tags = catalog;
        machine.tabs = vec![
            Tab {
                id: TabId::new(),
                name: Some("anterm".into()),
                tags: vec![tag_anterm],
                root: PaneNode::Leaf { pane: 1 },
                hibernated: false,
            },
            Tab {
                id: TabId::new(),
                name: Some("downloads".into()),
                tags: Vec::new(),
                root: PaneNode::Leaf { pane: 2 },
                hibernated: false,
            },
            Tab {
                id: TabId::new(),
                name: Some("antium".into()),
                tags: vec![tag_antium],
                root: PaneNode::Leaf { pane: 3 },
                hibernated: false,
            },
            Tab {
                id: TabId::new(),
                name: Some("antesk".into()),
                tags: vec![tag_antium],
                root: PaneNode::Leaf { pane: 4 },
                hibernated: false,
            },
            Tab {
                id: TabId::new(),
                name: Some("yb".into()),
                tags: Vec::new(),
                root: PaneNode::Leaf { pane: 5 },
                hibernated: false,
            },
        ];

        let snap = build_workspace_snapshot(
            "mac",
            machine,
            Vec::new(),
            HashMap::new(),
            Vec::new(),
        );
        let titles: Vec<&str> = snap.tabs.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["anterm", "antium", "antesk", "downloads", "yb"]);
        let tags: Vec<Option<&str>> = snap.tabs.iter().map(|t| t.tag.as_deref()).collect();
        assert_eq!(
            tags,
            vec![
                Some("anterm"),
                Some("antium"),
                Some("antium"),
                None,
                None,
            ]
        );
    }
}
