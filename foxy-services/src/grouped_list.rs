//! Shared transient list mechanics. A folder exists only in the projection.
use foxy_core::search_text::NameQuery;
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

pub(crate) struct Folds<K> {
    normal: BTreeSet<K>,
    search: BTreeSet<K>,
}

impl<K> Default for Folds<K> {
    fn default() -> Self {
        Self { normal: BTreeSet::new(), search: BTreeSet::new() }
    }
}

impl<K: Ord> Folds<K> {
    pub fn restart_search(&mut self) { self.search.clear(); }

    fn set(&mut self, searching: bool) -> &mut BTreeSet<K> {
        if searching { &mut self.search } else { &mut self.normal }
    }

    pub fn toggle(&mut self, folder: K, searching: bool) {
        let set = self.set(searching);
        if !set.remove(&folder) { set.insert(folder); }
    }

    pub fn reveal(&mut self, folder: K, searching: bool) -> bool {
        self.set(searching).remove(&folder)
    }

    /// The eye describes the entire folder, even when only some rows match.
    /// Payloads retain the original index and any already computed row data.
    pub fn project<'a, T, R>(&self, filter: &str,
        items: impl Iterator<Item = (Option<K>, &'a str, bool, T)>,
        header: impl Fn(K, bool, bool, bool) -> R,
        item: impl Fn(T) -> R,
    ) -> Vec<R> {
        let query = NameQuery::new(filter);
        let mut rows = Vec::new();
        let mut groups = BTreeMap::<K, Members<T>>::new();
        for (key, name, visible, payload) in items {
            let hit = query.matches(name);
            if let Some(key) = key {
                let group = groups.entry(key).or_insert_with(|| Members {
                    matches: Vec::new(), all_visible: true, any_visible: false,
                });
                group.all_visible &= visible;
                group.any_visible |= visible;
                if hit { group.matches.push(payload); }
            } else if hit {
                rows.push(item(payload));
            }
        }
        let folds = if filter.is_empty() { &self.normal } else { &self.search };
        for (folder, members) in groups {
            if members.matches.is_empty() { continue; }
            let expanded = !folds.contains(&folder);
            rows.push(header(folder, expanded, members.all_visible, members.any_visible));
            if expanded { rows.extend(members.matches.into_iter().map(&item)); }
        }
        rows
    }
}

struct Members<T> {
    matches: Vec<T>,
    all_visible: bool,
    any_visible: bool,
}

/// Resolve live membership once. Only clone objects whose eye actually changes.
pub(crate) fn toggle_members<T: Clone>(items: &mut [Arc<T>],
    belongs: impl Fn(&T) -> bool, visible: impl Fn(&T) -> bool,
    set: impl Fn(&mut T, bool),
) -> bool {
    let members: Vec<_> = items.iter_mut().filter(|t| belongs(t.as_ref())).collect();
    if members.is_empty() { return false; }
    let show = !members.iter().all(|t| visible(t.as_ref()));
    for member in members {
        if visible(member.as_ref()) != show { set(Arc::make_mut(member), show); }
    }
    true
}
