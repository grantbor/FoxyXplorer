//! Iced adapter for the shared undo history implementation.
pub(crate) use foxy_core::undo::{HistoryEntry, UndoStorage, pop, rebalance, push_state, restore_snapshot};

pub(crate) fn memory_stats(app: &crate::App) -> (usize, u64) {
    foxy_core::undo::memory_stats(&app.undo_stack, &app.redo_stack, &app.tracks, &app.waypoints)
}
