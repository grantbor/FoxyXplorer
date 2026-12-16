//! Iced adapter for the shared undo history implementation.
pub(crate) use foxy_core::undo::{HistoryEntry, UndoStorage, rebalance, push_state, transfer_step_with_slots};

#[cfg(test)]
pub(crate) use foxy_core::undo::pop;

pub(crate) fn memory_stats(app: &crate::App) -> (usize, u64) {
    foxy_core::undo::memory_stats(&app.undo_stack, &app.redo_stack, &app.tracks, &app.waypoints)
}
