//! The only boundary that knows how pre-session windows encoded their tabs.
use super::*;
use crate::v1::{
    ItemTarget, LegacyReplayEntries, LegacySavedEntries, LegacySavedTab, LegacyTab, SavedAnalysis,
    SavedNavigation, SavedRecent, SavedSearch, SavedTab, SavedTabs, legacy_tab::Load as LegacyLoad,
    saved_tab::Content as Saved,
};
use prost::Message;

impl SavedTabs {
    /// Drift writes compact protobufs. Refuse to replace a file if decoding
    /// discarded data (e.g. an unknown session or competing oneof members).
    pub fn from_storage(bytes: &[u8]) -> Option<Self> {
        let mut saved = Self::decode(bytes).ok()?;
        let current = saved.encoded_len();
        if saved.tabs.is_empty() {
            let old = LegacySavedEntries::decode(bytes).ok()?;
            if old.tabs.is_empty() || current + old.encoded_len() != bytes.len() {
                return None;
            }
            saved.tabs = old
                .tabs
                .into_iter()
                .map(convert_saved)
                .collect::<Option<_>>()?;
        } else if current != bytes.len() {
            return None;
        }
        if saved
            .tabs
            .iter()
            .any(|t| matches!(t.content, Some(Saved::LegacyAnalysis(_))))
        {
            saved.migrate_analysis()?;
        }
        Some(saved)
    }

    // Old archive IDs and the archive catalog have no target paths. Skip only
    // those tabs, preserving the independent display and creation orders.
    fn migrate_analysis(&mut self) -> Option<()> {
        use crate::v1::legacy_saved_analysis::Input;
        let count = self.tabs.len();
        let mut order = vec![None; count];
        let mut new_index = vec![None; count];
        let mut kept = Vec::new();
        for (i, mut entry) in self.tabs.drain(..).enumerate() {
            if order.get_mut(entry.position as usize)?.replace(i).is_some()
                || entry
                    .return_index
                    .is_some_and(|r| r as usize >= count || r as usize == i)
            {
                return None;
            }
            if let Some(Saved::LegacyAnalysis(legacy)) = entry.content {
                match legacy.input? {
                    Input::Targets(targets) if valid_targets(&targets.folders) => {
                        entry.content = Some(saved_analysis(&targets.folders));
                    }
                    Input::ResultId(1..) | Input::Catalog(_) => continue,
                    _ => return None,
                }
            }
            new_index[i] = Some(kept.len() as u32);
            kept.push(entry);
        }
        // A reused history tab can point to a tab created later.
        for tab in &mut kept {
            tab.return_index = tab.return_index.and_then(|i| new_index[i as usize]);
        }
        let active = self.active_position as usize;
        order.get(active)?;
        self.active_position = 0;
        let mut position = 0;
        for (old, i) in order.into_iter().enumerate() {
            if let Some(index) = new_index[i?] {
                kept[index as usize].position = position;
                if old <= active {
                    self.active_position = position;
                }
                position += 1;
            }
        }
        self.tabs = kept;
        Some(())
    }

    /// Resolve creation-order references before applying the visual permutation.
    pub fn resume(&self) -> Option<SessionState> {
        let mut tabs = vec![Tab::default(); self.tabs.len()];
        for (index, entry) in self.tabs.iter().enumerate() {
            let slot = tabs.get_mut(entry.position as usize)?;
            if slot.id != 0 {
                return None;
            }
            let content = match entry.content.as_ref()? {
                Saved::LegacyAnalysis(_) => return None,
                Saved::Analysis(saved) => Content::Analysis(AnalysisSession {
                    folders: saved
                        .folders
                        .iter()
                        .map(|path| ItemTarget {
                            path: Some(path.clone()),
                            kind: ItemKind::Folder.into(),
                            expected_identity: None,
                        })
                        .collect(),
                    request_id: 0,
                }),
                Saved::Navigation(saved) => {
                    let current = saved.location.as_ref()?;
                    Content::Navigation(NavigationSession {
                        history: saved
                            .back
                            .iter()
                            .chain([current])
                            .chain(&saved.forward)
                            .cloned()
                            .collect(),
                        cursor: saved.back.len().try_into().ok()?,
                        snapshot: None,
                        load: Some(Load::Dormant(Empty {})),
                    })
                }
                Saved::Search(s) => {
                    Content::Search(SearchSession::idle(s.origin.clone(), s.query.clone()))
                }
                Saved::Recent(r) => Content::Recent(RecentSession {
                    origin: r.origin.clone(),
                    ..Default::default()
                }),
            };
            *slot = Tab {
                id: index as u64 + 1,
                return_to: entry.return_index.map(|i| u64::from(i) + 1),
                content: Some(content),
            };
        }
        let state = SessionState {
            last_id: self.tabs.len() as u64,
            active_tab_id: tabs.get(self.active_position as usize)?.id,
            tabs,
        };
        state.valid().then_some(state)
    }
}

fn saved_analysis(folders: &[ItemTarget]) -> Saved {
    Saved::Analysis(SavedAnalysis {
        folders: folders
            .iter()
            .map(|t| t.path.clone().expect("validated folder"))
            .collect(),
    })
}

impl SessionState {
    /// The host adds view widths, expanded branches and verified bookmarks.
    pub fn saved_tabs(&self) -> SavedTabs {
        let mut entries: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.collection().is_none())
            .enumerate()
            .collect();
        let mut active = self.active_tab();
        while let Some(tab) = active.filter(|t| t.collection().is_some()) {
            active = tab
                .return_to
                .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        }
        entries.sort_unstable_by_key(|(_, tab)| tab.id);
        let mut saved = SavedTabs::default();
        for &(position, tab) in &entries {
            if active.is_some_and(|t| t.id == tab.id) {
                saved.active_position = position as u32;
            }
            let return_index = tab.return_to.and_then(|id| {
                entries
                    .binary_search_by_key(&id, |(_, t)| t.id)
                    .ok()
                    .map(|i| i as u32)
            });
            let content = match tab.content.as_ref().expect("validated session") {
                Content::Collection(_) => unreachable!("transient tab"),
                Content::Analysis(a) => saved_analysis(&a.folders),
                Content::Navigation(nav) => {
                    let at = nav.cursor as usize;
                    Saved::Navigation(SavedNavigation {
                        location: nav.location().cloned(),
                        back: nav.history[..at].to_vec(),
                        forward: nav.history[at + 1..].to_vec(),
                        ..Default::default()
                    })
                }
                Content::Search(s) => Saved::Search(SavedSearch {
                    origin: s.origin.clone(),
                    query: s.query.clone(),
                }),
                Content::Recent(r) => Saved::Recent(SavedRecent {
                    origin: r.origin.clone(),
                }),
            };
            saved.tabs.push(SavedTab {
                position: position as u32,
                return_index,
                content: Some(content),
            });
        }
        saved
    }

    pub fn decode_replay(bytes: &[u8]) -> Option<Self> {
        let mut state = Self::decode(bytes).ok()?;
        let old = LegacyReplayEntries::decode(bytes).ok()?;
        if !old.tabs.is_empty() {
            if !state.tabs.is_empty() || state.encoded_len() + old.encoded_len() != bytes.len() {
                return None;
            }
            let alive: BTreeSet<_> = old.tabs.iter().map(|t| t.id).collect();
            state.tabs = old
                .tabs
                .into_iter()
                .map(|t| convert_live(t, &alive, state.last_id))
                .collect::<Option<_>>()?;
        } else if state.encoded_len() != bytes.len() {
            return None;
        }
        state.valid().then_some(state)
    }
}

fn convert_saved(entry: LegacySavedTab) -> Option<SavedTab> {
    let origin = entry.location;
    let content = if entry.recent || entry.search_query.is_some() {
        if !entry.back.is_empty()
            || origin.is_none()
            || !entry.forward.is_empty()
            || entry.bookmark.is_some()
            || entry.top_row != 0
        {
            return None;
        }
        match (entry.recent, entry.search_query) {
            (true, None) => Saved::Recent(SavedRecent { origin }),
            (false, Some(query)) => Saved::Search(SavedSearch { origin, query }),
            _ => return None,
        }
    } else {
        Saved::Navigation(SavedNavigation {
            location: origin,
            back: entry.back,
            forward: entry.forward,
            bookmark: entry.bookmark,
            top_row: entry.top_row,
        })
    };
    Some(SavedTab {
        position: entry.position,
        return_index: entry.return_index,
        content: Some(content),
    })
}

fn convert_live(mut entry: LegacyTab, alive: &BTreeSet<u64>, last: u64) -> Option<Tab> {
    let mut tab = Tab {
        id: entry.id,
        ..Default::default()
    };
    let load = match entry.load? {
        LegacyLoad::Search(id) | LegacyLoad::Recent(id) => {
            let search = matches!(entry.load, Some(LegacyLoad::Search(_)));
            if entry.history.len() != 1
                || entry.cursor != 0
                || entry.snapshot.is_some()
                || id == 0
                || id > last
                || id == entry.id
                || (search && id >= entry.id)
            {
                return None;
            }
            tab.return_to = alive.contains(&id).then_some(id);
            let origin = entry.history.pop()?;
            tab.content = Some(if search {
                Content::Search(SearchSession::idle(Some(origin), String::new()))
            } else {
                Content::Recent(RecentSession {
                    origin: Some(origin),
                    ..Default::default()
                })
            });
            return Some(tab);
        }
        LegacyLoad::Pending(p) => Load::Pending(p),
        LegacyLoad::Ready(e) => Load::Ready(e),
        LegacyLoad::Failed(e) => Load::Failed(e),
        LegacyLoad::Cancelled(e) => Load::Cancelled(e),
        LegacyLoad::Dormant(e) => Load::Dormant(e),
    };
    tab.content = Some(Content::Navigation(NavigationSession {
        history: entry.history,
        cursor: entry.cursor,
        snapshot: entry.snapshot,
        load: Some(load),
    }));
    Some(tab)
}
