use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anterm_protocol::gateway::HostThemeSnapshot;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::migration::data_dir;

pub const APPEARANCE_FILE: &str = "appearance.json";
pub const HOST_THEME_FILE: &str = "host_theme.json";

pub fn appearance_path() -> io::Result<PathBuf> {
    Ok(data_dir()?.join(APPEARANCE_FILE))
}

pub fn host_theme_path() -> io::Result<PathBuf> {
    Ok(data_dir()?.join(HOST_THEME_FILE))
}

/// The light/dark mode the GUI last applied, cached beside the machine tree.
///
/// The daemon needs it when it spawns a pane on Windows, to fill in the
/// `COLORFGBG` hint (see `daemon::pane::pane_environment`), and the daemon is a
/// separate process from the GUI that owns the theme. This is derived state,
/// not a setting: it is
/// written by whichever process paints the window and read by whoever needs to
/// describe that window, so it lives here rather than in `config.json` — the
/// user's file, which nothing should rewrite behind their back.
///
/// A file of its own rather than a field on [`super::Machine`]: the machine tree is
/// owned by the daemon, held in memory and flushed on a timer, so a second
/// writer would clobber the workspaces and panes it had not seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appearance {
    #[serde(default)]
    pub dark: bool,
}

/// Read the cached appearance, or the default when there is none to read.
///
/// Absent, unreadable, and unparsable all answer `dark: false`, which is what
/// anterm's default preset is: a daemon that spawns a pane before the GUI has
/// ever applied a theme describes the default window rather than guessing.
pub fn appearance() -> Appearance {
    match appearance_path() {
        Ok(path) => read_appearance(&path),
        Err(e) => {
            log::debug!("no appearance hint ({e}); assuming the default preset");
            Appearance::default()
        }
    }
}

/// Record the appearance the GUI just applied. A no-op when it has not changed,
/// so repainting the same theme does not touch the disk.
pub fn note_appearance(dark: bool) {
    let Ok(path) = appearance_path() else { return };
    let next = Appearance { dark };
    if read_appearance(&path) == next && path.exists() {
        return;
    }
    if let Err(e) = write_appearance(&path, next) {
        log::warn!("could not write {}: {e}", path.display());
    }
}

pub(super) fn read_appearance(path: &Path) -> Appearance {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Appearance::default();
    };
    serde_json::from_str::<Appearance>(crate::config::strip_bom(&text)).unwrap_or_else(|e| {
        log::warn!(
            "{} does not parse ({e}); assuming the default preset",
            path.display()
        );
        Appearance::default()
    })
}

pub(super) fn write_appearance(path: &Path, appearance: Appearance) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(&appearance).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::config::write_atomic_private(path, &bytes)
}

static HOST_THEME_WATCH: OnceLock<watch::Sender<Option<HostThemeSnapshot>>> = OnceLock::new();

fn host_theme_watch_tx() -> &'static watch::Sender<Option<HostThemeSnapshot>> {
    HOST_THEME_WATCH.get_or_init(|| {
        let (tx, _rx) = watch::channel(None);
        tx
    })
}

/// Subscribe to in-process live desktop theme updates published by
/// [`note_host_theme`]. Used by the embedded mobile gateway for instant pushes.
pub fn subscribe_host_theme() -> watch::Receiver<Option<HostThemeSnapshot>> {
    host_theme_watch_tx().subscribe()
}

/// Return the host desktop's latest resolved theme snapshot, preferring the
/// in-process live value (when running inside `anterm-app`) and falling back to
/// `host_theme.json` on disk (for standalone `anterm-server gateway`).
pub fn host_theme() -> Option<HostThemeSnapshot> {
    if let Some(in_memory) = host_theme_watch_tx().borrow().clone() {
        return Some(in_memory);
    }
    let path = host_theme_path().ok()?;
    read_host_theme(&path)
}

/// Record the full resolved desktop theme snapshot just applied by the GUI.
/// Broadcasts immediately to any in-process subscribers (e.g. embedded mobile
/// gateway) and atomically updates `host_theme.json` on disk when changed.
pub fn note_host_theme(snapshot: HostThemeSnapshot) {
    let tx = host_theme_watch_tx();
    let changed_in_mem = tx.borrow().as_ref() != Some(&snapshot);
    if changed_in_mem {
        let _ = tx.send(Some(snapshot.clone()));
    }
    let Ok(path) = host_theme_path() else { return };
    if read_host_theme(&path).as_ref() == Some(&snapshot) && path.exists() {
        return;
    }
    if let Err(e) = write_host_theme(&path, &snapshot) {
        log::warn!("could not write {}: {e}", path.display());
    }
}

pub fn read_host_theme(path: &Path) -> Option<HostThemeSnapshot> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<HostThemeSnapshot>(crate::config::strip_bom(&text)) {
        Ok(theme) => Some(theme),
        Err(e) => {
            log::warn!("{} does not parse ({e}); ignoring host theme", path.display());
            None
        }
    }
}

pub fn write_host_theme(path: &Path, theme: &HostThemeSnapshot) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(theme).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::config::write_atomic_private(path, &bytes)
}
