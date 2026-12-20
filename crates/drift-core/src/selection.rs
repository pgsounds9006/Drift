use crate::v1::{
    EntryDrag, EntryPress, EntrySelection, RestoreSelection, SelectionInput, SelectionKeys,
    SelectionRestoreResult,
    entry_drag::Intent,
    selection_input::Mode,
    selection_restore_result::{Failure, Outcome},
};
use std::collections::HashMap;

impl RestoreSelection {
    pub fn resolve(self) -> SelectionRestoreResult {
        let outcome = self
            .remap()
            .map(Outcome::Restored)
            .unwrap_or_else(|error| Outcome::Failed(error.into()));
        SelectionRestoreResult {
            outcome: Some(outcome),
        }
    }

    fn remap(self) -> Result<EntrySelection, Failure> {
        let bookmark = self.bookmark.ok_or(Failure::InvalidInput)?;
        let selected = bookmark.selection.ok_or(Failure::InvalidInput)?;
        let source = bookmark.source.ok_or(Failure::InvalidInput)?;
        let target = self.target.ok_or(Failure::InvalidInput)?;
        if source.request_id == 0
            || source.request_id != selected.request_id
            || target.request_id == 0
            || target.request_id == source.request_id
            || !selected.ordinals.windows(2).all(|pair| pair[0] < pair[1])
        {
            return Err(Failure::InvalidInput);
        }
        if source.folder_key.is_empty() || target.folder_key.is_empty() {
            return Err(Failure::FolderUnverified);
        }
        if source.folder_key != target.folder_key {
            return Err(Failure::DifferentFolder);
        }
        fn unique(keys: &SelectionKeys) -> HashMap<&[u8], Option<u64>> {
            let mut index = HashMap::new();
            for (&id, key) in &keys.by_ordinal {
                if !key.is_empty() {
                    index
                        .entry(key.as_slice())
                        .and_modify(|prior| *prior = None)
                        .or_insert(Some(id));
                }
            }
            index
        }
        let before = unique(&source);
        let after = unique(&target);
        let remap = |old| {
            let key = source.by_ordinal.get(&old)?.as_slice();
            if before.get(key)? != &Some(old) {
                return None;
            }
            *after.get(key)?
        };
        let mut ordinals: Vec<_> = selected.ordinals.into_iter().filter_map(remap).collect();
        ordinals.sort_unstable();
        Ok(EntrySelection {
            request_id: target.request_id,
            ordinals,
            anchor: selected.anchor.and_then(remap),
            cursor: selected.cursor.and_then(remap),
        })
    }
}

impl EntrySelection {
    /// Live changes retire ordinals. No newly inserted row may inherit them.
    pub fn forget(&mut self, removed: &std::collections::HashSet<u64>) {
        self.ordinals.retain(|id| !removed.contains(id));
        self.anchor = self.anchor.filter(|id| !removed.contains(id));
        self.cursor = self.cursor.filter(|id| !removed.contains(id));
    }

    pub fn contains(&self, ordinal: u64) -> bool {
        self.ordinals.binary_search(&ordinal).is_ok()
    }

    pub fn single(&self) -> Option<u64> {
        match self.ordinals.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    pub fn preview(&self, mut input: SelectionInput) -> Option<Self> {
        if input.request_id != self.request_id {
            return None;
        }
        let mode = Mode::try_from(input.mode).ok()?;
        input.hits.sort_unstable();
        input.hits.dedup();
        let ordinals = match mode {
            Mode::Replace => input.hits,
            Mode::Add | Mode::Toggle => {
                let mut next = self.ordinals.clone();
                if mode == Mode::Toggle {
                    next.retain(|id| input.hits.binary_search(id).is_err());
                }
                next.extend(input.hits.into_iter().filter(|id| !self.contains(*id)));
                next.sort_unstable();
                next
            }
        };
        Some(Self {
            request_id: self.request_id,
            ordinals,
            anchor: input.anchor,
            cursor: input.cursor,
        })
    }

    pub fn begin_drag(&self, press: EntryPress) -> Option<EntryDrag> {
        if self.request_id != press.request_id {
            return None;
        }
        let intent = match press.ordinal {
            None => Intent::Area(self.clone()),
            Some(id) if self.contains(id) => Intent::Items(self.clone()),
            Some(id) => Intent::Items(Self {
                request_id: press.request_id,
                ordinals: vec![id],
                anchor: Some(id),
                cursor: Some(id),
            }),
        };
        Some(EntryDrag {
            intent: Some(intent),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn only_unique_matches_restore_and_the_cursor_can_be_unselected() {
        let keys = |request_id, ids: &[(u64, u8)]| SelectionKeys {
            request_id,
            folder_key: vec![42],
            by_ordinal: ids.iter().map(|&(id, key)| (id, vec![key])).collect(),
        };
        let mut request = RestoreSelection {
            bookmark: Some(crate::v1::SelectionBookmark {
                selection: Some(EntrySelection {
                    request_id: 1,
                    ordinals: vec![0, 1, 2, 3, 4],
                    anchor: Some(1),
                    cursor: Some(5),
                }),
                source: Some(keys(
                    1,
                    &[(0, 10), (1, 11), (2, 12), (3, 12), (4, 14), (5, 15)],
                )),
            }),
            target: Some(keys(
                2,
                &[(7, 10), (2, 11), (3, 11), (4, 12), (1, 14), (6, 15)],
            )),
        };
        assert_eq!(
            request.clone().remap(),
            Ok(EntrySelection {
                request_id: 2,
                ordinals: vec![1, 7],
                anchor: None,
                cursor: Some(6)
            })
        );
        request.target.as_mut().unwrap().folder_key = vec![43];
        assert_eq!(request.clone().remap(), Err(Failure::DifferentFolder));
        request.target.as_mut().unwrap().folder_key.clear();
        assert_eq!(request.clone().remap(), Err(Failure::FolderUnverified));
        request.target.as_mut().unwrap().request_id = 1;
        assert_eq!(request.remap(), Err(Failure::InvalidInput));
    }

    #[test]
    fn dragging_a_member_carries_the_group_and_rejects_a_reused_row_id() {
        let selected = EntrySelection {
            request_id: 7,
            ordinals: vec![0, 8],
            anchor: Some(8),
            cursor: Some(0),
        };
        let press = EntryPress {
            request_id: 7,
            ordinal: Some(0),
        };
        let drag = selected.begin_drag(press).unwrap();
        let replay = EntryDrag::decode(drag.encode_to_vec().as_slice()).unwrap();
        assert_eq!(replay.intent, Some(Intent::Items(selected.clone())));
        let single = selected
            .begin_drag(EntryPress {
                ordinal: Some(3),
                ..press
            })
            .unwrap();
        assert!(matches!(single.intent, Some(Intent::Items(s)) if s.single() == Some(3)));
        assert!(
            selected
                .begin_drag(EntryPress {
                    request_id: 8,
                    ..press
                })
                .is_none()
        );
        let area = selected
            .begin_drag(EntryPress {
                ordinal: None,
                ..press
            })
            .unwrap();
        let Some(Intent::Area(base)) = area.intent else {
            panic!()
        };
        let hits = SelectionInput {
            request_id: 7,
            hits: vec![8, 9, 9],
            mode: Mode::Toggle.into(),
            anchor: Some(9),
            cursor: Some(8),
        };
        let preview = base.preview(hits.clone()).unwrap();
        assert_eq!(preview.ordinals, [0, 9]);
        assert_eq!(preview.cursor, Some(8)); // Toggling off an item can leave the cursor there.
        assert_eq!(
            base.preview(SelectionInput {
                hits: vec![],
                ..hits.clone()
            })
            .unwrap()
            .ordinals,
            [0, 8]
        );
        assert!(
            base.preview(SelectionInput {
                request_id: 8,
                ..hits
            })
            .is_none()
        );
        assert_eq!(base, selected);
    }
}
