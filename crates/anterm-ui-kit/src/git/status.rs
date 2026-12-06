use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anterm_core::config::GitAutoProbe;
pub use anterm_core::git::{
    DIFF_NUMSTAT_DEADLINE, DIFF_NUMSTAT_SLOW, GitStatus, RepoProbe, RepoProbeOptions, RepoSnapshot,
    probe_repo, probe_repo_with,
};
use crate::host_ops::{ByHost, HostId, InFlight};

/// `diff --numstat HEAD` duration below this is treated as fast (no extra
/// cooldown on `Edge` refreshes).
const MEDIUM_DIFF_THRESHOLD: Duration = Duration::from_millis(200);
const ADAPTIVE_COOLDOWN_MIN: Duration = Duration::from_secs(2);
const ADAPTIVE_COOLDOWN_MAX: Duration = Duration::from_secs(15);

/// Consecutive slow probes (`>= DIFF_NUMSTAT_SLOW`) required before a
/// repository is degraded to [`RepoWeight::Heavy`]. Prevents a single transient
/// disk/build/SSH spike from permanently disabling automatic diff counts.
pub const SLOW_STREAK_TO_HEAVY: u8 = 2;

/// Learned cost profile for a repository root.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepoWeight {
    /// Measured below timeout; `last_diff` drives adaptive cooldown and
    /// `slow_streak` counts consecutive runs at or above [`DIFF_NUMSTAT_SLOW`].
    Normal {
        last_diff: Duration,
        slow_streak: u8,
    },
    /// Large `.git/index`, timed-out probe, or repeated slow `diff --numstat HEAD`.
    /// Future automatic probes skip diff counting and report branch-only status.
    Heavy { large_index: bool },
}

/// Ticket returned by [`GitStatusCache::begin_probe_for`] carrying the exact
/// in-flight dedup key and whether this probe should run `diff --numstat`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProbePermit {
    pub claim_key: PathBuf,
    pub include_counts: bool,
}

/// The spelling a directory is keyed by in here.
///
/// This cache is where a repository gets its identity: `roots` maps a cwd to a
/// root, and `homes`, `status` and `last_probe` are then all keyed by that
/// root, which is in turn the key `ScmData` and the diff overlay use. The two
/// halves of a lookup arrive from different places — a cwd from the pane, a
/// root from `git`, and either one possibly past `fs::canonicalize` — so this
/// is the one place that has to insist they agree. Off Windows, and for every
/// path that already spells itself the OS's way, it is a borrow and nothing
/// else. See [`anterm_core::path_spelling`].
///
/// Keyed by the *pane's* host, not by this process. Every method here serves a
/// remote workspace too, whose `/home/u/src` is native over there and is handed
/// straight back to `Host::git` and to `ScmData`'s watcher — folding it
/// with Windows rules on a Windows client would ask a Linux box about
/// `\home\u\src`. A path from another machine is left exactly as it arrived.
fn key(host: HostId, path: &Path) -> Cow<'_, Path> {
    anterm_core::path_spelling::spelling_on(host, path)
}

#[derive(Default)]
pub struct GitStatusCache {
    roots: ByHost<PathBuf, Option<PathBuf>>,
    homes: ByHost<PathBuf, PathBuf>,
    status: ByHost<PathBuf, GitStatus>,
    weights: ByHost<PathBuf, RepoWeight>,
    probes: InFlight<(HostId, PathBuf)>,
    last_probe: ByHost<PathBuf, Instant>,
}

impl gpui::Global for GitStatusCache {}

impl GitStatusCache {
    pub fn status_for(&self, host: HostId, cwd: &Path) -> Option<GitStatus> {
        let root = self.roots.get(host, &*key(host, cwd))?.as_ref()?;
        self.status.get(host, root.as_path()).cloned()
    }

    #[cfg(test)]
    pub fn known_repo_for(&self, host: HostId, cwd: &Path) -> Option<Option<PathBuf>> {
        let root = self.roots.get(host, &*key(host, cwd))?;
        Some(root.as_ref().map(|root| {
            self.homes
                .get(host, root)
                .cloned()
                .unwrap_or_else(|| root.clone())
        }))
    }

    /// The working tree `cwd` is in, if this cache has already found out.
    ///
    /// Distinct from [`GitStatusCache::known_repo_for`], which answers with the
    /// *home* — the main working tree a linked one belongs to, which is what
    /// a "which project is this" question wants. This answers with the root,
    /// which is the key everything git-shaped is stored under.
    pub fn repo_root_for(&self, host: HostId, cwd: &Path) -> Option<&Path> {
        self.roots.get(host, &*key(host, cwd))?.as_deref()
    }

    /// Forget a machine we have stopped talking to, so a reconnect starts from
    /// nothing rather than from whatever it looked like on the way down.
    pub fn clear_host(&mut self, host: HostId) {
        self.roots.clear_host(host);
        self.homes.clear_host(host);
        self.status.clear_host(host);
        self.weights.clear_host(host);
        self.last_probe.clear_host(host);
    }

    /// Whether `(host, root)` has been classified as a large/slow repository.
    pub fn is_heavy_repo(&self, host: HostId, root: &Path) -> bool {
        let root = key(host, root);
        matches!(
            self.weights.get(host, &*root),
            Some(RepoWeight::Heavy { .. })
        )
    }

    /// Whether `(host, root)` was classified as heavy due to a large
    /// `.git/index` (structural, not auto-recovered by a single fast scan).
    pub fn is_large_index_repo(&self, host: HostId, root: &Path) -> bool {
        let root = key(host, root);
        matches!(
            self.weights.get(host, &*root),
            Some(RepoWeight::Heavy { large_index: true })
        )
    }

    /// Whether `cwd` belongs to a repository already known to be heavy.
    pub fn is_heavy_for_cwd(&self, host: HostId, cwd: &Path) -> bool {
        let cwd = key(host, cwd);
        self.roots
            .get(host, &*cwd)
            .and_then(Option::as_deref)
            .is_some_and(|root| {
                matches!(self.weights.get(host, root), Some(RepoWeight::Heavy { .. }))
            })
    }

    /// Mark `(host, root)` as heavy (e.g. after `ScmData` observes repeated
    /// slow or timed-out `git status`). Updates any cached status row to
    /// reflect that automatic diff counts are paused.
    pub fn mark_heavy(&mut self, host: HostId, root: &Path) {
        self.mark_heavy_with(host, root, false);
    }

    /// Mark `(host, root)` as heavy, recording whether it was structurally
    /// detected via `.git/index` size (`large_index == true`).
    pub fn mark_heavy_with(&mut self, host: HostId, root: &Path, large_index: bool) {
        let root = key(host, root).into_owned();
        let preserve_large = matches!(
            self.weights.get(host, &root),
            Some(RepoWeight::Heavy { large_index: true })
        );
        self.weights.insert(
            host,
            root.clone(),
            RepoWeight::Heavy {
                large_index: large_index || preserve_large,
            },
        );
        if let Some(existing) = self.status.get(host, &root).cloned()
            && !existing.diff_skipped
        {
            self.status.insert(
                host,
                root,
                GitStatus {
                    branch: existing.branch,
                    added: 0,
                    removed: 0,
                    diff_skipped: true,
                },
            );
        }
    }

    /// Clear a transient heavy classification (one caused by slow/timed-out
    /// probes rather than a large `.git/index`). Returns `true` if cleared.
    pub fn clear_heavy_if_recoverable(&mut self, host: HostId, root: &Path) -> bool {
        let root = key(host, root).into_owned();
        match self.weights.get(host, &root) {
            Some(RepoWeight::Heavy { large_index: false }) => {
                self.weights.remove(host, &root);
                true
            }
            _ => false,
        }
    }

    /// Adaptive cooldown for a repository based on its last measured
    /// `diff --numstat HEAD` latency. Returns zero for fast (< 200ms) or
    /// already-degraded heavy repositories.
    pub fn adaptive_cooldown(&self, host: HostId, cwd: &Path) -> Duration {
        let cwd = key(host, cwd);
        let Some(root) = self.roots.get(host, &*cwd).and_then(Option::as_deref) else {
            return Duration::ZERO;
        };
        match self.weights.get(host, root) {
            Some(RepoWeight::Normal { last_diff, .. }) if *last_diff >= MEDIUM_DIFF_THRESHOLD => {
                (*last_diff * 6).clamp(ADAPTIVE_COOLDOWN_MIN, ADAPTIVE_COOLDOWN_MAX)
            }
            _ => Duration::ZERO,
        }
    }

    /// Claim a probe for `(host, cwd)` honoring `mode`, repo-root deduplication,
    /// heavy-repo degradation, and adaptive cooldowns.
    ///
    /// - `min_interval == None`: edge trigger (cwd changed or command finished).
    /// - `min_interval == Some(gap)`: throttled trigger (opportunistic / retry).
    pub fn begin_probe_for(
        &mut self,
        host: HostId,
        cwd: &Path,
        mode: GitAutoProbe,
        min_interval: Option<Duration>,
        cwd_changed: bool,
    ) -> Option<ProbePermit> {
        if mode == GitAutoProbe::Off {
            return None;
        }
        let cwd_key = key(host, cwd);
        let claim_key = self.throttle_key(host, &cwd_key).to_path_buf();
        let include_counts =
            mode == GitAutoProbe::Auto && !self.is_heavy_for_cwd(host, &cwd_key);

        if let Some(min) = min_interval {
            let effective = if include_counts {
                min.max(self.adaptive_cooldown(host, &cwd_key))
            } else {
                min
            };
            if !self.probe_due_key(host, &claim_key, effective) {
                return None;
            }
            self.last_probe.insert(host, claim_key.clone(), Instant::now());
            self.probes.begin((host, claim_key.clone()));
            return Some(ProbePermit {
                claim_key,
                include_counts,
            });
        }

        if !cwd_changed && include_counts {
            let cooldown = self.adaptive_cooldown(host, &cwd_key);
            if !cooldown.is_zero()
                && self
                    .last_probe
                    .get(host, &claim_key)
                    .is_some_and(|at| at.elapsed() < cooldown)
            {
                return None;
            }
        }
        if self.probes.begin((host, claim_key.clone())) {
            Some(ProbePermit {
                claim_key,
                include_counts,
            })
        } else {
            self.probes.invalidate(&(host, claim_key));
            None
        }
    }

    pub fn begin_probe(&mut self, host: HostId, cwd: &Path) -> bool {
        let cwd_key = key(host, cwd);
        let claim = (host, self.throttle_key(host, &cwd_key).to_path_buf());
        if self.probes.begin(claim.clone()) {
            true
        } else {
            self.probes.invalidate(&claim);
            false
        }
    }

    pub fn begin_probe_throttled(
        &mut self,
        host: HostId,
        cwd: &Path,
        min_interval: Duration,
    ) -> bool {
        if !self.probe_due(host, cwd, min_interval) {
            return false;
        }
        let cwd_key = key(host, cwd);
        let claim = self.throttle_key(host, &cwd_key).to_path_buf();
        self.last_probe.insert(host, claim.clone(), Instant::now());
        self.probes.begin((host, claim));
        true
    }

    /// Whether [`GitStatusCache::begin_probe_throttled`] would start a probe,
    /// asked without claiming anything.
    ///
    /// For a caller polling on a timer: reaching this cache through
    /// `update_global` wakes everything observing it even when the answer is
    /// "not yet", and a pane asking three times a second redraws the window
    /// three times a second to be told no.
    pub fn probe_due(&self, host: HostId, cwd: &Path, min_interval: Duration) -> bool {
        let cwd_key = key(host, cwd);
        let claim = self.throttle_key(host, &cwd_key);
        self.probe_due_key(host, claim, min_interval)
    }

    fn probe_due_key(&self, host: HostId, claim: &Path, min_interval: Duration) -> bool {
        if self.probes.is_pending(&(host, claim.to_path_buf())) {
            return false;
        }
        !self
            .last_probe
            .get(host, claim)
            .is_some_and(|at| at.elapsed() < min_interval)
    }

    /// Recheck unresolved and negative answers: repository metadata can be
    /// temporarily unreadable, or a repository can be created in an idle cwd.
    pub fn retry_due(&self, host: HostId, cwd: &Path, min_interval: Duration) -> bool {
        !matches!(self.roots.get(host, &*key(host, cwd)), Some(Some(_)))
            && self.probe_due(host, cwd, min_interval)
    }

    /// `cwd` is already in the cache's own spelling — every caller of this one
    /// has been past [`key`].
    fn throttle_key<'a>(&'a self, host: HostId, cwd: &'a Path) -> &'a Path {
        match self.roots.get(host, cwd) {
            Some(Some(root)) => root,
            _ => cwd,
        }
    }

    /// Corrects a repo's branch and line counts from a diff that was just read.
    ///
    /// The status here is refreshed on an edge — a command finishing, the
    /// directory changing, the window coming back — and a diff read by the
    /// Changes panel or the diff overlay is a fresher answer to the same
    /// question. Without this the sidebar can say +27 −8 while the overlay it
    /// opens says +3 −1. The root and the probe's own schedule are left alone.
    ///
    /// The branch moves with the numbers, and has to. A diff snapshot names the
    /// branch from the same `git branch_name` call the status probe uses, so
    /// the two are the same answer read at different moments — but the overlay
    /// treats a disagreement between them as "the repository changed under me"
    /// and re-probes. Leaving the branch behind made that disagreement
    /// permanent whenever anything switched branches outside anterm: the overlay
    /// re-read the diff, published it, woke every watcher of this cache, found
    /// the same disagreement, and went round again — two `git` processes per
    /// lap, forever, with `refreshing…` pinned to the header.
    ///
    /// `counts` is `None` when the diff that was read is not the one these
    /// numbers are: they mean `git diff --numstat HEAD`, so only a snapshot of
    /// HEAD is comparable to them. An unstaged or staged patch is a different
    /// question with a smaller answer, and publishing it as if it were this one
    /// silently wrong-footed the sidebar — opening an untracked file from the
    /// Source Control panel takes the worktree's source, and a repository with
    /// two lines staged went from `+8 −6` to `+6 −6` on the click. The branch
    /// still lands: it is the same answer whatever was diffed.
    pub fn note_diff_read(
        &mut self,
        host: HostId,
        root: &Path,
        branch: &str,
        counts: Option<(u32, u32)>,
    ) -> bool {
        let root = key(host, root);
        let Some(status) = self.status.get(host, &*root) else {
            return false;
        };
        let (added, removed, diff_skipped) = if status.diff_skipped {
            // For heavy / branch-only repos, settle branch drift without
            // surfacing un-refreshed diff numbers in the sidebar.
            (0, 0, true)
        } else {
            let (a, r) = counts.unwrap_or((status.added, status.removed));
            (a, r, false)
        };
        if status.branch == branch
            && status.added == added
            && status.removed == removed
            && status.diff_skipped == diff_skipped
        {
            return false;
        }
        self.status.insert(
            host,
            root.into_owned(),
            GitStatus {
                branch: branch.to_string(),
                added,
                removed,
                diff_skipped,
            },
        );
        true
    }

    pub fn finish_probe(
        &mut self,
        host: HostId,
        cwd: &Path,
        snapshot: Option<RepoSnapshot>,
    ) -> bool {
        let cwd_key = key(host, cwd);
        let claim_key = self.throttle_key(host, &cwd_key).to_path_buf();
        let permit = ProbePermit {
            claim_key,
            include_counts: true,
        };
        self.finish_probe_with(host, cwd, &permit, snapshot)
    }

    pub fn finish_probe_with(
        &mut self,
        host: HostId,
        cwd: &Path,
        permit: &ProbePermit,
        snapshot: Option<RepoSnapshot>,
    ) -> bool {
        // A snapshot arrives spelled by `git`, the cwd by whoever asked for
        // the probe. Both land in the cache's own spelling or the root a
        // status is filed under is not the root the next lookup asks for.
        let cwd = key(host, cwd);
        let snapshot = snapshot.map(|snap| RepoSnapshot {
            root: key(host, &snap.root).into_owned(),
            home: key(host, &snap.home).into_owned(),
            ..snap
        });
        let invalidated = !self.probes.finish(&(host, permit.claim_key.clone()));
        let throttle = match &snapshot {
            Some(snap) => snap.root.clone(),
            // A negative result removes the cwd-to-root mapping below, so
            // subsequent retries are throttled by cwd, not the old root.
            None => cwd.to_path_buf(),
        };
        self.last_probe.insert(host, throttle, Instant::now());
        let mut newly_heavy = false;
        match snapshot {
            Some(snap) => {
                if snap.heavy || snap.large_index {
                    newly_heavy = true;
                    let preserve_large = self.is_large_index_repo(host, &snap.root);
                    self.weights.insert(
                        host,
                        snap.root.clone(),
                        RepoWeight::Heavy {
                            large_index: snap.large_index || preserve_large,
                        },
                    );
                } else if let Some(elapsed) = snap.diff_elapsed
                    && !self.is_heavy_repo(host, &snap.root)
                {
                    let prev_streak = match self.weights.get(host, &snap.root) {
                        Some(RepoWeight::Normal { slow_streak, .. }) => *slow_streak,
                        _ => 0,
                    };
                    if elapsed >= DIFF_NUMSTAT_SLOW {
                        let next_streak = prev_streak.saturating_add(1);
                        if next_streak >= SLOW_STREAK_TO_HEAVY {
                            newly_heavy = true;
                            self.weights.insert(
                                host,
                                snap.root.clone(),
                                RepoWeight::Heavy { large_index: false },
                            );
                        } else {
                            self.weights.insert(
                                host,
                                snap.root.clone(),
                                RepoWeight::Normal {
                                    last_diff: elapsed,
                                    slow_streak: next_streak,
                                },
                            );
                        }
                    } else {
                        self.weights.insert(
                            host,
                            snap.root.clone(),
                            RepoWeight::Normal {
                                last_diff: elapsed,
                                slow_streak: 0,
                            },
                        );
                    }
                }
                let is_heavy = self.is_heavy_repo(host, &snap.root);
                let (added, removed, diff_skipped) = match snap.counts {
                    Some((a, r)) if !is_heavy => (a, r, false),
                    _ if snap.heavy || is_heavy || !permit.include_counts => (0, 0, true),
                    _ => self
                        .status
                        .get(host, &snap.root)
                        .map(|g| (g.added, g.removed, g.diff_skipped))
                        .unwrap_or((0, 0, false)),
                };
                self.status.insert(
                    host,
                    snap.root.clone(),
                    GitStatus {
                        branch: snap.branch,
                        added,
                        removed,
                        diff_skipped,
                    },
                );
                self.homes.insert(host, snap.root.clone(), snap.home);
                self.roots.insert(host, cwd.to_path_buf(), Some(snap.root));
            }
            None => {
                self.roots.insert(host, cwd.to_path_buf(), None);
            }
        }
        invalidated && !newly_heavy
    }

    /// Land a probe that got no answer ([`RepoProbe::Failed`]).
    ///
    /// Only the bookkeeping moves: the probe is no longer in flight, and the
    /// throttle counts from now so a retry waits its turn. What the cache
    /// knew about `cwd` stays exactly as it was — a repository it had found
    /// is still that repository, and a cwd it had never answered stays
    /// unanswered, which is what lets a tab keep the group it remembers
    /// instead of dropping into Ungrouped on a `git` that did not run.
    pub fn fail_probe(&mut self, host: HostId, cwd: &Path) -> bool {
        let cwd_key = key(host, cwd);
        let claim_key = self.throttle_key(host, &cwd_key).to_path_buf();
        let permit = ProbePermit {
            claim_key,
            include_counts: true,
        };
        self.fail_probe_with(host, cwd, &permit)
    }

    pub fn fail_probe_with(&mut self, host: HostId, cwd: &Path, permit: &ProbePermit) -> bool {
        let cwd = key(host, cwd);
        let rerun = !self.probes.finish(&(host, permit.claim_key.clone()));
        let throttle = self.throttle_key(host, &cwd).to_path_buf();
        self.last_probe.insert(host, throttle, Instant::now());
        rerun
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: HostId = HostId::LOCAL;

    fn snap(root: &str, branch: &str, counts: Option<(u32, u32)>) -> RepoSnapshot {
        RepoSnapshot {
            root: PathBuf::from(root),
            home: PathBuf::from(root),
            branch: branch.into(),
            counts,
            heavy: false,
            large_index: false,
            diff_elapsed: None,
        }
    }

    fn wt_snap(root: &str, home: &str, branch: &str) -> RepoSnapshot {
        RepoSnapshot {
            root: PathBuf::from(root),
            home: PathBuf::from(home),
            branch: branch.into(),
            counts: Some((0, 0)),
            heavy: false,
            large_index: false,
            diff_elapsed: None,
        }
    }
    #[test]
    fn a_diff_read_corrects_the_counts() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo/sub");
        cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((27, 8)))));

        assert!(cache.note_diff_read(L, Path::new("/repo"), "main", Some((3, 1))));
        let got = cache.status_for(L, cwd).unwrap();
        assert_eq!((got.added, got.removed), (3, 1));
        assert_eq!(got.branch, "main");

        // Nothing to say when the diff agrees with what is already there.
        assert!(!cache.note_diff_read(L, Path::new("/repo"), "main", Some((3, 1))));
    }

    /// These counts mean `git diff --numstat HEAD`. A worktree or staged patch
    /// answers a smaller question, so it may correct the branch and must leave
    /// the numbers alone — opening an untracked file from the Source Control
    /// panel takes the worktree's source, and used to knock the staged lines
    /// off the sidebar's total on the way past.
    #[test]
    fn a_diff_of_something_other_than_head_leaves_the_counts_alone() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((8, 6)))));

        assert!(!cache.note_diff_read(L, cwd, "main", None), "nothing moved");
        let got = cache.status_for(L, cwd).unwrap();
        assert_eq!(
            (got.added, got.removed),
            (8, 6),
            "the worktree's own +6 −6 is not this number"
        );

        // The branch still lands: it is the same answer whatever was diffed.
        assert!(cache.note_diff_read(L, cwd, "feat/x", None));
        let got = cache.status_for(L, cwd).unwrap();
        assert_eq!(got.branch, "feat/x");
        assert_eq!((got.added, got.removed), (8, 6));
    }

    /// A branch switched outside anterm leaves the cached status naming the old
    /// one. The diff overlay compares its snapshot's branch against this cache
    /// to decide whether the repository moved under it, so a disagreement the
    /// diff read cannot settle is a re-probe that never stops. The read settles
    /// it: the second call has nothing left to say.
    #[test]
    fn a_diff_read_settles_a_branch_the_cache_has_stale() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((0, 0)))));

        assert!(cache.note_diff_read(L, cwd, "feat/x", Some((0, 0))));
        assert_eq!(cache.status_for(L, cwd).unwrap().branch, "feat/x");
        assert!(
            !cache.note_diff_read(L, cwd, "feat/x", Some((0, 0))),
            "the same answer twice is not news — this is what breaks the loop"
        );
    }

    #[test]
    fn a_diff_for_a_repo_nobody_probed_is_dropped() {
        // The counts hang off a root the probe established. Without one there
        // is no row to correct, and inventing an entry would leave it with no
        // branch to show.
        let mut cache = GitStatusCache::default();
        assert!(!cache.note_diff_read(L, Path::new("/elsewhere"), "main", Some((3, 1))));
        assert!(cache.status_for(L, Path::new("/elsewhere")).is_none());
    }

    #[test]
    fn cwds_in_one_repo_share_a_snapshot() {
        let mut cache = GitStatusCache::default();
        let (a, b) = (Path::new("/repo/sub/a"), Path::new("/repo"));
        cache.finish_probe(L, a, Some(snap("/repo", "main", Some((5, 2)))));
        cache.finish_probe(L, b, Some(snap("/repo", "main", Some((5, 2)))));
        cache.finish_probe(L, a, Some(snap("/repo", "main", Some((200, 42)))));
        for cwd in [a, b] {
            let got = cache.status_for(L, cwd).unwrap();
            assert_eq!((got.added, got.removed), (200, 42), "cwd {cwd:?}");
        }
    }

    #[test]
    fn one_path_on_two_machines_is_two_entries() {
        let mut cache = GitStatusCache::default();
        let remote = HostId::from_connection_key("ssh-direct:me@box:22");
        let cwd = Path::new("/src/app");

        cache.finish_probe(L, cwd, Some(snap("/src/app", "main", Some((1, 2)))));
        cache.finish_probe(
            remote,
            cwd,
            Some(snap("/src/app", "feat/x", Some((30, 40)))),
        );

        let local = cache.status_for(L, cwd).unwrap();
        let there = cache.status_for(remote, cwd).unwrap();
        assert_eq!((local.branch.as_str(), local.added), ("main", 1));
        assert_eq!((there.branch.as_str(), there.added), ("feat/x", 30));

        cache.finish_probe(
            remote,
            cwd,
            Some(wt_snap("/src/app", "/src/main", "feat/x")),
        );
        assert_eq!(
            cache.known_repo_for(L, cwd),
            Some(Some(PathBuf::from("/src/app")))
        );
        assert_eq!(
            cache.known_repo_for(remote, cwd),
            Some(Some(PathBuf::from("/src/main")))
        );

        assert!(cache.begin_probe(L, cwd));
        assert!(cache.begin_probe(remote, cwd));
        assert!(!cache.begin_probe(L, cwd), "same host, already flying");
        assert!(cache.finish_probe(L, cwd, None), "…so it asks for a rerun");
        assert!(!cache.finish_probe(remote, cwd, None), "the other did not");

        let gap = Duration::from_secs(60);
        assert!(!cache.begin_probe_throttled(L, cwd, gap), "just landed");
        assert!(
            !cache.begin_probe_throttled(remote, cwd, gap),
            "just landed"
        );
        let other = Path::new("/elsewhere");
        assert!(cache.begin_probe_throttled(L, other, gap));
        assert!(cache.begin_probe_throttled(remote, other, gap));
    }

    #[test]
    fn failed_diff_keeps_previous_counts() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((200, 42)))));
        cache.finish_probe(L, cwd, Some(snap("/repo", "feat/x", None)));
        let got = cache.status_for(L, cwd).unwrap();
        assert_eq!(got.branch, "feat/x");
        assert_eq!((got.added, got.removed), (200, 42));
    }

    #[test]
    fn concurrent_triggers_fold_into_one_probe_then_rerun() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        assert!(cache.begin_probe(L, cwd));
        assert!(!cache.begin_probe(L, cwd));
        assert!(cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((1, 0))))));
        assert!(cache.begin_probe(L, cwd));
        assert!(!cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((1, 0))))));
    }

    #[test]
    fn non_repo_cwd_clears_only_itself() {
        let mut cache = GitStatusCache::default();
        let (a, b) = (Path::new("/repo/a"), Path::new("/repo/b"));
        cache.finish_probe(L, a, Some(snap("/repo", "main", Some((3, 1)))));
        cache.finish_probe(L, b, Some(snap("/repo", "main", Some((3, 1)))));
        cache.finish_probe(L, a, None);
        assert_eq!(cache.status_for(L, a), None);
        assert!(cache.status_for(L, b).is_some());
    }

    #[test]
    fn a_negative_probe_retries_and_recovers_without_a_cwd_change() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo/src");
        let gap = Duration::from_secs(10);
        cache.finish_probe(L, cwd, Some(snap("/repo", "main", None)));
        assert!(!cache.retry_due(L, cwd, Duration::ZERO));

        // Discovery temporarily cannot recognize the repository.
        cache.begin_probe(L, cwd);
        cache.finish_probe(L, cwd, None);
        assert_eq!(cache.known_repo_for(L, cwd), Some(None));
        assert!(
            !cache.retry_due(L, cwd, gap),
            "negative answers are throttled by cwd"
        );
        cache
            .last_probe
            .insert(L, cwd.to_path_buf(), Instant::now() - gap);
        assert!(cache.retry_due(L, cwd, gap));
        assert!(cache.begin_probe_throttled(L, cwd, gap));
        assert!(
            !cache.retry_due(L, cwd, Duration::ZERO),
            "only one retry in flight"
        );

        cache.finish_probe(L, cwd, Some(snap("/repo", "main", None)));
        assert_eq!(
            cache.known_repo_for(L, cwd),
            Some(Some(PathBuf::from("/repo")))
        );
        assert!(!cache.retry_due(L, cwd, Duration::ZERO));
    }

    #[test]
    fn a_plain_directory_is_rechecked_after_the_retry_interval() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/plain");
        let gap = Duration::from_secs(10);
        assert!(cache.retry_due(L, cwd, gap));
        cache.finish_probe(L, cwd, None);
        assert!(!cache.retry_due(L, cwd, gap));
        cache
            .last_probe
            .insert(L, cwd.to_path_buf(), Instant::now() - gap);
        assert!(cache.retry_due(L, cwd, gap));
    }

    #[test]
    fn a_failed_probe_leaves_what_was_known() {
        let mut cache = GitStatusCache::default();
        let (repo, unseen) = (Path::new("/repo/a"), Path::new("/repo/b"));
        cache.finish_probe(L, repo, Some(snap("/repo", "main", Some((1, 0)))));

        assert!(cache.begin_probe(L, repo));
        assert!(!cache.fail_probe(L, repo));
        assert_eq!(
            cache.known_repo_for(L, repo),
            Some(Some(PathBuf::from("/repo"))),
            "a git that did not run says nothing about the repository"
        );
        assert_eq!(cache.status_for(L, repo).unwrap().branch, "main");

        assert!(cache.begin_probe(L, unseen));
        cache.fail_probe(L, unseen);
        assert_eq!(
            cache.known_repo_for(L, unseen),
            None,
            "still unknown, not \"not a repository\""
        );
        assert!(
            !cache.begin_probe_throttled(L, unseen, Duration::from_secs(60)),
            "the retry waits out the throttle"
        );
    }

    #[test]
    fn known_repo_for_is_three_valued() {
        let mut cache = GitStatusCache::default();
        let (repo, plain, unseen) = (
            Path::new("/repo/a"),
            Path::new("/tmp/x"),
            Path::new("/never"),
        );
        cache.finish_probe(L, repo, Some(snap("/repo", "main", Some((1, 0)))));
        cache.finish_probe(L, plain, None);

        assert_eq!(
            cache.known_repo_for(L, repo),
            Some(Some(PathBuf::from("/repo")))
        );
        assert_eq!(cache.known_repo_for(L, plain), Some(None));
        assert_eq!(cache.known_repo_for(L, unseen), None);
    }

    #[test]
    fn worktrees_share_a_repo_but_not_a_status() {
        let mut cache = GitStatusCache::default();
        let (main, wt) = (Path::new("/repo"), Path::new("/repo/.wt/feat"));
        cache.finish_probe(L, main, Some(wt_snap("/repo", "/repo", "main")));
        cache.finish_probe(L, wt, Some(wt_snap("/repo/.wt/feat", "/repo", "feat/x")));

        assert_eq!(
            cache.known_repo_for(L, main),
            Some(Some(PathBuf::from("/repo")))
        );
        assert_eq!(
            cache.known_repo_for(L, wt),
            Some(Some(PathBuf::from("/repo")))
        );
        assert_eq!(cache.status_for(L, main).unwrap().branch, "main");
        assert_eq!(cache.status_for(L, wt).unwrap().branch, "feat/x");
    }
    #[test]
    fn a_linked_worktrees_root_is_not_its_home() {
        // `known_repo_for` groups a worktree with the repository it belongs
        // to; `repo_root_for` answers with the working tree itself, which is
        // the key every git-shaped cache is stored under.
        let mut cache = GitStatusCache::default();
        let wt = Path::new("/repo/.wt/feat");
        cache.finish_probe(L, wt, Some(wt_snap("/repo/.wt/feat", "/repo", "feat/x")));

        assert_eq!(
            cache.repo_root_for(L, wt),
            Some(Path::new("/repo/.wt/feat"))
        );
        assert_eq!(
            cache.known_repo_for(L, wt),
            Some(Some(PathBuf::from("/repo")))
        );

        let plain = Path::new("/tmp/notes");
        cache.finish_probe(L, plain, None);
        assert_eq!(cache.repo_root_for(L, plain), None, "not a repository");
        assert_eq!(cache.repo_root_for(L, Path::new("/never")), None);
    }

    #[test]
    fn clearing_a_host_leaves_the_others_alone() {
        let mut cache = GitStatusCache::default();
        let gone = HostId::from_connection_key("ssh-direct:me@box:22");
        let cwd = Path::new("/src/app");
        cache.finish_probe(L, cwd, Some(snap("/src/app", "main", Some((1, 2)))));
        cache.finish_probe(gone, cwd, Some(snap("/src/app", "feat/x", Some((3, 4)))));

        cache.clear_host(gone);

        assert_eq!(cache.status_for(gone, cwd), None);
        assert_eq!(cache.known_repo_for(gone, cwd), None);
        assert!(
            cache.begin_probe_throttled(gone, cwd, Duration::from_secs(60)),
            "a reconnect must be free to ask again straight away"
        );
        assert_eq!(cache.status_for(L, cwd).unwrap().branch, "main");
    }

    #[test]
    fn throttled_probes_decline_instead_of_queueing() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        let gap = Duration::from_secs(60);

        assert!(cache.begin_probe_throttled(L, cwd, gap));
        assert!(!cache.begin_probe_throttled(L, cwd, gap));
        assert!(!cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((1, 0))))));

        assert!(!cache.begin_probe_throttled(L, cwd, gap));
        assert!(cache.begin_probe_throttled(L, cwd, Duration::ZERO));
        assert!(!cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((1, 0))))));
        assert!(cache.begin_probe(L, cwd));
    }

    /// Every way one directory can be spelled on the way into this cache is
    /// one key.
    ///
    /// Ungated on purpose. The spellings below are the ones Windows actually
    /// produces — a pane says `C:\repo`, `git rev-parse` says `C:/repo`,
    /// `fs::canonicalize` says `\\?\C:\repo` — and on Unix they collapse to
    /// one, so this costs nothing there and is the whole test here. Gating it
    /// to unix is what let the divergence live: the *only* platform that has
    /// three spellings was the only one not running the comparison.
    #[test]
    fn one_directory_spelled_three_ways_is_one_repository() {
        let mut cache = GitStatusCache::default();
        let (a, b, c) = match cfg!(windows) {
            true => (r"C:\code\repo", "C:/code/repo", r"\\?\C:\code\repo"),
            false => ("/code/repo", "/code/repo", "/code/repo"),
        };
        let (a, b, c) = (Path::new(a), Path::new(b), Path::new(c));

        // Probed under the resolved spelling, which is what a caller that went
        // through `Host::canonicalize` has.
        cache.finish_probe(L, c, Some(snap(c.to_str().unwrap(), "main", Some((9, 9)))));

        for spelling in [a, b, c] {
            assert_eq!(
                cache.repo_root_for(L, spelling),
                Some(a),
                "{spelling:?} names the repository the others do"
            );
            assert_eq!(
                cache.known_repo_for(L, spelling),
                Some(Some(a.to_path_buf())),
                "{spelling:?}"
            );
            assert_eq!(
                cache.status_for(L, spelling).unwrap().branch,
                "main",
                "{spelling:?}"
            );
        }
    }

    /// A repository on another machine keeps that machine's spelling.
    ///
    /// The rule above is a *local* one, and this cache serves a remote
    /// workspace with the same four methods. The root it hands back is what
    /// `Host::git` puts on the far side's command line — `wire_path` is
    /// `to_string_lossy`, verbatim — and what `ScmData` opens the `.git`
    /// watch on. Folding `/home/u/src` with this client's rules would ask a
    /// Linux box about `\home\u\src`, which names nothing there.
    ///
    /// Ungated, like the one above and for the same reason: the assertion is
    /// only ever interesting on Windows, so gating it away from Windows is
    /// how it would stop holding.
    #[test]
    fn a_repository_on_another_machine_keeps_that_machines_spelling() {
        let mut cache = GitStatusCache::default();
        let remote = HostId::from_connection_key("ssh-direct:me@box:22");
        let (cwd, root) = (Path::new("/home/u/src/crates/app"), "/home/u/src");

        cache.finish_probe(remote, cwd, Some(snap(root, "main", Some((2, 1)))));

        assert_eq!(
            cache.repo_root_for(remote, cwd).map(Path::to_string_lossy),
            Some(root.into()),
            "the far side is handed this string back unchanged"
        );
        assert_eq!(
            cache.known_repo_for(remote, cwd),
            Some(Some(PathBuf::from(root)))
        );
        assert_eq!(cache.status_for(remote, cwd).unwrap().branch, "main");
        // And a diff read filed under git's own answer still reaches it.
        assert!(cache.note_diff_read(remote, Path::new(root), "moved-on", Some((0, 0))));
        assert_eq!(cache.status_for(remote, cwd).unwrap().branch, "moved-on");
    }

    /// The diff overlay's spin, in the cache underneath it.
    ///
    /// `install_diff_snapshot` hands the branch it just read back with the
    /// root `git rev-parse` printed, while the status it is correcting was
    /// filed under the root whoever probed had. When those two spellings miss
    /// each other the correction is dropped, the overlay's next
    /// `maybe_refresh` finds the same disagreement it just tried to settle,
    /// and it re-reads the diff — `load=ready loading=true`, two `git`
    /// processes a lap, for as long as the overlay is open.
    #[test]
    fn a_diff_read_settles_a_branch_it_learned_the_root_of_from_git() {
        let mut cache = GitStatusCache::default();
        let (probed, from_git) = match cfg!(windows) {
            true => (r"\\?\C:\code\repo", "C:/code/repo"),
            false => ("/code/repo", "/code/repo"),
        };
        cache.finish_probe(
            L,
            Path::new(probed),
            Some(snap(probed, "a-branch-this-repo-has-left", Some((99, 99)))),
        );

        assert!(
            cache.note_diff_read(L, Path::new(from_git), "main", Some((1, 0))),
            "the correction has to land, or the overlay reprobes forever"
        );
        let got = cache.status_for(L, Path::new(probed)).unwrap();
        assert_eq!(got.branch, "main");
        assert_eq!((got.added, got.removed), (1, 0));
        assert!(
            !cache.note_diff_read(L, Path::new(from_git), "main", Some((1, 0))),
            "and the second lap has nothing left to say — this is what ends it"
        );
    }

    /// The same loop, end to end against a repository `git` actually created,
    /// because the literals above only prove the rule and not that this is the
    /// rule the real answers need.
    ///
    /// This is the shape the diff overlay runs every frame: a status filed
    /// under the cwd a probe was asked about, then a diff read filed under the
    /// root `git rev-parse` printed. No window and no gpui, so it runs
    /// everywhere the test binary does.
    #[test]
    fn a_real_repository_files_its_probe_and_its_diff_under_one_root() {
        use anterm_core::git::diff::{DiffRequest, probe_diff};

        let host = anterm_core::host::local::LocalHost::new();
        let dir = std::env::temp_dir().join(format!("anterm-one-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok = host
            .git(&dir, &["init", "--quiet"])
            .is_ok_and(|o| o.success());
        if !ok {
            let _ = std::fs::remove_dir_all(&dir);
            return; // no git on this machine
        }
        for cfg in [
            ["config", "user.email", "t@x"].as_slice(),
            ["config", "user.name", "t"].as_slice(),
        ] {
            assert!(host.git(&dir, cfg).is_ok_and(|o| o.success()));
        }
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        assert!(host.git(&dir, &["add", "-A"]).is_ok_and(|o| o.success()));
        assert!(
            host.git(&dir, &["commit", "--quiet", "-m", "one"])
                .is_ok_and(|o| o.success())
        );
        std::fs::write(dir.join("a.rs"), "fn main() { /* edited */ }\n").unwrap();

        // The cwd a pane reports can have been past `Host::canonicalize`; the
        // root a diff carries never has been.
        let cwd = host.canonicalize(&dir).expect("the scratch dir resolves");
        let mut cache = GitStatusCache::default();
        let snapshot = anterm_core::git::probe(&*host, &cwd).expect("a repository is here");
        cache.finish_probe(L, &cwd, Some(snapshot));
        assert_eq!(
            cache.repo_root_for(L, &cwd),
            Some(cwd.as_path()),
            "the probed root is the directory the cache was asked about"
        );

        let diff = probe_diff(&*host, &cwd, &DiffRequest::default()).expect("a diff is readable");
        assert_eq!(diff.root, cwd, "and the diff names that same directory");
        // A branch switched outside anterm is what makes this correction the
        // thing that ends the overlay's loop rather than a no-op: the read has
        // to land the first time and have nothing to say the second.
        assert!(
            cache.note_diff_read(L, &diff.root, "moved-on", Some((0, 0))),
            "a diff read filed under git's root must reach the probe's status"
        );
        assert_eq!(cache.status_for(L, &cwd).unwrap().branch, "moved-on");
        assert!(
            !cache.note_diff_read(L, &diff.root, "moved-on", Some((0, 0))),
            "and the second lap says nothing — this is what ends the loop"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn throttle_collapses_subdirectories_of_one_repo() {
        let mut cache = GitStatusCache::default();
        let (top, src, docs) = (
            Path::new("/repo"),
            Path::new("/repo/src"),
            Path::new("/repo/docs"),
        );
        let gap = Duration::from_secs(60);

        for cwd in [top, src, docs] {
            assert!(cache.begin_probe_throttled(L, cwd, gap));
            assert!(!cache.finish_probe(L, cwd, Some(snap("/repo", "main", Some((3, 1))))));
        }

        assert!(!cache.begin_probe_throttled(L, top, gap));
        assert!(!cache.begin_probe_throttled(L, src, gap));

        assert!(cache.begin_probe_throttled(L, docs, Duration::ZERO));
        assert!(!cache.begin_probe_throttled(L, top, gap));
        assert!(!cache.begin_probe_throttled(L, src, gap));

        let other = Path::new("/other");
        assert!(cache.begin_probe_throttled(L, other, gap));
    }

    #[test]
    fn heavy_repo_degrades_future_probes_to_branch_only_and_suppresses_rerun() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/chromium/src/chrome");

        let permit = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .expect("first probe allowed");
        assert!(permit.include_counts);

        // Another command finishes while the slow first probe is in flight.
        assert!(
            cache
                .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, false)
                .is_none()
        );

        let heavy_snap = RepoSnapshot {
            root: PathBuf::from("/chromium"),
            home: PathBuf::from("/chromium"),
            branch: "main".into(),
            counts: None,
            heavy: true,
            large_index: true,
            diff_elapsed: None,
        };
        assert!(
            !cache.finish_probe_with(L, cwd, &permit, Some(heavy_snap)),
            "a probe that just proved heavy must not immediately rerun"
        );
        assert!(cache.is_heavy_repo(L, Path::new("/chromium")));
        let status = cache.status_for(L, cwd).expect("branch is recorded");
        assert_eq!(status.branch, "main");
        assert!(status.diff_skipped);
        assert_eq!(status.counts(), None);

        // Subsequent probes skip `diff --numstat` automatically.
        let next = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, false)
            .expect("branch-only head read stays allowed");
        assert!(!next.include_counts);
    }

    #[test]
    fn probes_deduplicate_across_subdirectories_of_one_repo() {
        let mut cache = GitStatusCache::default();
        let a = Path::new("/repo/src/a");
        let b = Path::new("/repo/src/b");

        // Teach the cache both cwds belong to `/repo`.
        for cwd in [a, b] {
            let p = cache
                .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
                .unwrap();
            cache.finish_probe_with(L, cwd, &p, Some(snap("/repo", "main", Some((1, 0)))));
        }

        // Starting a probe from `a` claims `/repo`, so `b` folds into it.
        let p_a = cache
            .begin_probe_for(L, a, GitAutoProbe::Auto, None, true)
            .expect("first subdir claims repo");
        assert_eq!(p_a.claim_key, PathBuf::from("/repo"));
        assert!(
            cache
                .begin_probe_for(L, b, GitAutoProbe::Auto, None, true)
                .is_none(),
            "second subdir must share the in-flight repo probe"
        );
        assert!(
            cache.finish_probe_with(L, a, &p_a, Some(snap("/repo", "main", Some((2, 0))))),
            "invalidated while in flight"
        );
    }

    #[test]
    fn medium_repo_throttles_same_cwd_edge_but_allows_cd() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/medium/sub");
        let p = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .unwrap();
        let mut s = snap("/medium", "main", Some((4, 2)));
        s.diff_elapsed = Some(Duration::from_millis(300));
        cache.finish_probe_with(L, cwd, &p, Some(s));

        assert!(cache.adaptive_cooldown(L, cwd) >= Duration::from_secs(1));
        assert!(
            cache
                .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, false)
                .is_none(),
            "command finish right after a 300ms diff is cooled down"
        );
        assert!(
            cache
                .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
                .is_some(),
            "an explicit cwd change still probes"
        );
    }

    #[test]
    fn git_auto_probe_off_and_branch_only_are_honoured() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/repo");
        assert!(
            cache
                .begin_probe_for(L, cwd, GitAutoProbe::Off, None, true)
                .is_none()
        );
        let p = cache
            .begin_probe_for(L, cwd, GitAutoProbe::BranchOnly, None, true)
            .expect("branch-only still reads branch");
        assert!(!p.include_counts);
        cache.finish_probe_with(L, cwd, &p, Some(snap("/repo", "dev", None)));
        let st = cache.status_for(L, cwd).unwrap();
        assert_eq!(st.branch, "dev");
        assert!(st.diff_skipped);
        assert_eq!(st.counts(), None);
    }

    #[test]
    fn single_slow_diff_does_not_degrade_until_two_consecutive_and_transient_recovers() {
        let mut cache = GitStatusCache::default();
        let cwd = Path::new("/busy/sub");
        let root = Path::new("/busy");

        // 1st slow probe (>= 2s): cools down, does NOT mark heavy yet.
        let p1 = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .unwrap();
        let mut s1 = snap("/busy", "main", Some((3, 1)));
        s1.diff_elapsed = Some(Duration::from_millis(2500));
        cache.finish_probe_with(L, cwd, &p1, Some(s1));
        assert!(!cache.is_heavy_repo(L, root));
        assert!(!cache.status_for(L, cwd).unwrap().diff_skipped);
        assert!(cache.adaptive_cooldown(L, cwd) >= Duration::from_secs(10));

        // A fast probe resets the slow streak.
        let p_fast = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .unwrap();
        let mut s_fast = snap("/busy", "main", Some((3, 1)));
        s_fast.diff_elapsed = Some(Duration::from_millis(120));
        cache.finish_probe_with(L, cwd, &p_fast, Some(s_fast));
        assert!(!cache.is_heavy_repo(L, root));

        // 1st slow probe after reset: still not heavy.
        let p2 = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .unwrap();
        let mut s2 = snap("/busy", "main", Some((3, 1)));
        s2.diff_elapsed = Some(Duration::from_millis(2200));
        cache.finish_probe_with(L, cwd, &p2, Some(s2));
        assert!(!cache.is_heavy_repo(L, root));

        // 2nd consecutive slow probe: upgrades to Heavy (recoverable).
        let p3 = cache
            .begin_probe_for(L, cwd, GitAutoProbe::Auto, None, true)
            .unwrap();
        let mut s3 = snap("/busy", "main", Some((3, 1)));
        s3.diff_elapsed = Some(Duration::from_millis(2300));
        cache.finish_probe_with(L, cwd, &p3, Some(s3));
        assert!(cache.is_heavy_repo(L, root));
        assert!(!cache.is_large_index_repo(L, root));
        assert!(cache.status_for(L, cwd).unwrap().diff_skipped);

        // Transient heavy can be cleared, whereas large-index heavy cannot.
        assert!(cache.clear_heavy_if_recoverable(L, root));
        assert!(!cache.is_heavy_repo(L, root));

        cache.mark_heavy_with(L, root, true);
        assert!(cache.is_large_index_repo(L, root));
        assert!(!cache.clear_heavy_if_recoverable(L, root));
        assert!(cache.is_heavy_repo(L, root));
    }
}
