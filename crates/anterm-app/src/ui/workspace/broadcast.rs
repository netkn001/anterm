//! Per-tab multi-pane input broadcast state.
//!
//! Broadcast membership is strictly tab-scoped (like pane zoom) and never
//! persisted across restarts: a new session always opens with broadcast off so
//! keystrokes cannot unexpectedly land in multiple shells.

use std::collections::HashSet;

use gpui::EntityId;

use crate::terminal::view::PaneBroadcastStatus;

/// Which panes in a tab share keyboard and paste input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum BroadcastState {
    #[default]
    Off,
    /// Every pane in the tab participates except those explicitly excluded.
    /// Splitting a new pane into the tab automatically includes it.
    All { excluded: HashSet<EntityId> },
    /// Only the explicitly chosen panes participate.
    Selected(HashSet<EntityId>),
}

impl BroadcastState {
    pub(crate) fn is_active(&self) -> bool {
        !matches!(self, Self::Off)
    }

    pub(crate) fn status_for(&self, id: EntityId) -> PaneBroadcastStatus {
        match self {
            Self::Off => PaneBroadcastStatus::Inactive,
            Self::All { excluded } => {
                if excluded.contains(&id) {
                    PaneBroadcastStatus::Excluded
                } else {
                    PaneBroadcastStatus::Participating
                }
            }
            Self::Selected(included) => {
                if included.contains(&id) {
                    PaneBroadcastStatus::Participating
                } else {
                    PaneBroadcastStatus::Excluded
                }
            }
        }
    }

    pub(crate) fn is_participating(&self, id: EntityId) -> bool {
        self.status_for(id) == PaneBroadcastStatus::Participating
    }

    /// Toggles whole-tab broadcast.
    ///
    /// Returns `Some(true)` if broadcast turned on, `Some(false)` if it turned
    /// off, or `None` if turning on was refused because the tab has fewer than
    /// two panes.
    pub(crate) fn toggle_all(&mut self, pane_count: usize) -> Option<bool> {
        if self.is_active() {
            *self = Self::Off;
            return Some(false);
        }
        if pane_count < 2 {
            return None;
        }
        *self = Self::All {
            excluded: HashSet::new(),
        };
        Some(true)
    }

    /// Toggles `id`'s participation in this tab's broadcast group.
    ///
    /// Starting from [`Self::Off`] creates a selective broadcast group seeded
    /// with `id` (provided the tab has at least two panes). Removing the last
    /// participating pane resets the tab to [`Self::Off`].
    ///
    /// Returns `true` if broadcast state changed, or `false` if refused because
    /// the tab has fewer than two panes or does not hold `id`.
    pub(crate) fn toggle_pane(&mut self, id: EntityId, leaves: &[EntityId]) -> bool {
        if leaves.len() < 2 || !leaves.contains(&id) {
            return self.turn_off();
        }
        match self {
            Self::Off => {
                let mut included = HashSet::new();
                included.insert(id);
                *self = Self::Selected(included);
                true
            }
            Self::All { excluded } => {
                if !excluded.remove(&id) {
                    excluded.insert(id);
                }
                if leaves.iter().all(|leaf| excluded.contains(leaf)) {
                    *self = Self::Off;
                }
                true
            }
            Self::Selected(included) => {
                if !included.remove(&id) {
                    included.insert(id);
                }
                if included.is_empty() {
                    *self = Self::Off;
                }
                true
            }
        }
    }

    pub(crate) fn turn_off(&mut self) -> bool {
        if self.is_active() {
            *self = Self::Off;
            true
        } else {
            false
        }
    }

    /// Carries membership across a connecting slot being replaced by its live
    /// terminal entity.
    pub(crate) fn replace_leaf(&mut self, old: EntityId, new: EntityId) {
        match self {
            Self::Off => {}
            Self::All { excluded } => {
                if excluded.remove(&old) {
                    excluded.insert(new);
                }
            }
            Self::Selected(included) => {
                if included.remove(&old) {
                    included.insert(new);
                }
            }
        }
    }

    /// Prunes departed panes and turns broadcast off whenever fewer than two
    /// panes remain or no participating panes are left.
    pub(crate) fn reconcile(&mut self, leaves: &[EntityId]) {
        if leaves.len() < 2 {
            *self = Self::Off;
            return;
        }
        match self {
            Self::Off => {}
            Self::All { excluded } => {
                excluded.retain(|id| leaves.contains(id));
                if leaves.iter().all(|id| excluded.contains(id)) {
                    *self = Self::Off;
                }
            }
            Self::Selected(included) => {
                included.retain(|id| leaves.contains(id));
                if included.is_empty() {
                    *self = Self::Off;
                }
            }
        }
    }

    /// `(participating, total)` pane counts when broadcast is active in a
    /// multi-pane tab.
    pub(crate) fn counts(&self, leaves: &[EntityId]) -> Option<(usize, usize)> {
        if !self.is_active() || leaves.len() < 2 {
            return None;
        }
        let active = leaves
            .iter()
            .filter(|&&id| self.is_participating(id))
            .count();
        Some((active, leaves.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    fn make_ids(n: usize, cx: &mut TestAppContext) -> Vec<EntityId> {
        cx.update(|cx| (0..n).map(|_| cx.new(|_| ()).entity_id()).collect())
    }

    #[gpui::test]
    fn toggle_all_requires_multiple_panes(cx: &mut TestAppContext) {
        let ids = make_ids(2, cx);
        let mut state = BroadcastState::Off;
        assert_eq!(state.toggle_all(0), None);
        assert_eq!(state.toggle_all(1), None);
        assert!(!state.is_active());

        assert_eq!(state.toggle_all(2), Some(true));
        assert!(state.is_active());
        assert_eq!(state.counts(&ids), Some((2, 2)));
        assert_eq!(state.status_for(ids[0]), PaneBroadcastStatus::Participating);
        assert_eq!(state.status_for(ids[1]), PaneBroadcastStatus::Participating);

        assert_eq!(state.toggle_all(2), Some(false));
        assert!(!state.is_active());
        assert_eq!(state.status_for(ids[0]), PaneBroadcastStatus::Inactive);
    }

    #[gpui::test]
    fn exclude_and_reinclude_pane_in_all_mode(cx: &mut TestAppContext) {
        let ids = make_ids(3, cx);
        let mut state = BroadcastState::Off;
        assert_eq!(state.toggle_all(3), Some(true));

        assert!(state.toggle_pane(ids[2], &ids));
        assert_eq!(state.counts(&ids), Some((2, 3)));
        assert_eq!(state.status_for(ids[0]), PaneBroadcastStatus::Participating);
        assert_eq!(state.status_for(ids[1]), PaneBroadcastStatus::Participating);
        assert_eq!(state.status_for(ids[2]), PaneBroadcastStatus::Excluded);

        // Re-including restores 3/3.
        assert!(state.toggle_pane(ids[2], &ids));
        assert_eq!(state.counts(&ids), Some((3, 3)));

        // Excluding every pane automatically turns broadcast off.
        assert!(state.toggle_pane(ids[0], &ids));
        assert!(state.toggle_pane(ids[1], &ids));
        assert!(state.toggle_pane(ids[2], &ids));
        assert!(!state.is_active());
    }

    #[gpui::test]
    fn selective_mode_starts_from_off_and_exits_when_emptied(cx: &mut TestAppContext) {
        let ids = make_ids(4, cx);
        let mut state = BroadcastState::Off;

        assert!(state.toggle_pane(ids[0], &ids));
        assert_eq!(state.counts(&ids), Some((1, 4)));
        assert_eq!(state.status_for(ids[0]), PaneBroadcastStatus::Participating);
        assert_eq!(state.status_for(ids[1]), PaneBroadcastStatus::Excluded);

        assert!(state.toggle_pane(ids[2], &ids));
        assert_eq!(state.counts(&ids), Some((2, 4)));
        assert!(state.is_participating(ids[0]));
        assert!(state.is_participating(ids[2]));
        assert!(!state.is_participating(ids[1]));
        assert!(!state.is_participating(ids[3]));

        // Toggle all turns selective mode off in one step.
        assert_eq!(state.toggle_all(4), Some(false));
        assert!(!state.is_active());
    }

    #[gpui::test]
    fn reconcile_prunes_departed_panes_and_disables_below_two(cx: &mut TestAppContext) {
        let ids = make_ids(4, cx);
        let mut state = BroadcastState::Off;
        state.toggle_all(3);
        state.toggle_pane(ids[2], &ids[..3]);

        // Newly split pane ids[3] automatically joins `All` mode; ids[2] stays excluded.
        state.reconcile(&ids);
        assert_eq!(state.counts(&ids), Some((3, 4)));
        assert_eq!(state.status_for(ids[3]), PaneBroadcastStatus::Participating);
        assert_eq!(state.status_for(ids[2]), PaneBroadcastStatus::Excluded);

        // Dropping down to a single pane always disables broadcast.
        state.reconcile(&ids[..1]);
        assert!(!state.is_active());
    }

    #[gpui::test]
    fn replace_leaf_preserves_exclusion_and_selection(cx: &mut TestAppContext) {
        let ids = make_ids(3, cx);
        let mut all_state = BroadcastState::Off;
        all_state.toggle_all(2);
        all_state.toggle_pane(ids[1], &ids[..2]);
        all_state.replace_leaf(ids[1], ids[2]);
        assert_eq!(all_state.status_for(ids[2]), PaneBroadcastStatus::Excluded);

        let mut selected_state = BroadcastState::Off;
        selected_state.toggle_pane(ids[1], &ids[..2]);
        selected_state.replace_leaf(ids[1], ids[2]);
        assert_eq!(
            selected_state.status_for(ids[2]),
            PaneBroadcastStatus::Participating
        );
    }
}
