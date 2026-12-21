//! Committed local edits, not camera, eyes, selection or display modes.
//! The desktop UndoState stores flat objects; Android snapshots retain the
//! original import groups and mobile FoxySync receiver-slot semantics.
use crate::{AndroidWindow, geodata::Dataset};
use std::collections::HashSet;

const MAX_STEPS: usize = 50;
const MAX_EXTRA_BYTES: usize = 128 * 1024 * 1024;

struct Entry {
    data: Dataset,
    label: String,
}

#[derive(Default)]
pub(crate) struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}

impl History {
    pub fn publish(&self, ui: &AndroidWindow) {
        ui.set_can_undo(!self.undo.is_empty());
        ui.set_can_redo(!self.redo.is_empty());
    }

    pub fn clear(&mut self, ui: &AndroidWindow) {
        *self = Self::default();
        self.publish(ui);
    }

    /// Called only after the worker saved its successful transaction.
    pub fn record(&mut self, before: &Dataset, after: &Dataset, label: &str) {
        if !before.local_history_changed(after) { return; }
        self.redo.clear();
        self.undo.push(Entry { data: before.history_snapshot(), label: label.to_owned() });
        self.trim(after);
    }

    /// A target is cloned for the worker. Neither stack moves until the
    /// replacement dataset has passed validation and been saved successfully.
    pub fn target(&self, redo: bool) -> Option<(Dataset,String)> {
        let entry = (if redo { self.redo.last() } else { self.undo.last() })?;
        Some((entry.data.clone(), entry.label.clone()))
    }

    pub fn complete(&mut self, redo: bool, before: &Dataset, after: &Dataset) {
        let (from,to) = if redo { (&mut self.redo,&mut self.undo) }
            else { (&mut self.undo,&mut self.redo) };
        if let Some(entry) = from.pop() {
            to.push(Entry { data: before.history_snapshot(), label: entry.label });
        }
        self.trim(after);
    }

    fn trim(&mut self, live: &Dataset) {
        // Oldest local actions are pruned on a phone/tablet rather than
        // spilling private geometry to an OS-wide temporary directory.
        loop {
            let mut buffers: HashSet<_> = live.tracks().map(|t| t.segments.identity() as usize).collect();
            let bytes = self.undo.iter().chain(&self.redo)
                .fold(0usize, |n, e| n.saturating_add(e.data.history_bytes(&mut buffers))
                    .saturating_add(e.label.capacity()));
            if self.undo.len() + self.redo.len() <= MAX_STEPS && bytes <= MAX_EXTRA_BYTES { break; }
            if !self.undo.is_empty() { self.undo.remove(0); }
            else if !self.redo.is_empty() { self.redo.remove(0); }
            else { break; }
        }
    }
}
