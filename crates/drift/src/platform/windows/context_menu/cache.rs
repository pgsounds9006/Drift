//! Process-wide display hints. Only menu workers and the cache thread touch
//! persistence. A cache miss never delays the first popup.
use super::*;
use crate::storage;
use lru::LruCache;
use prost::Message;
use std::{collections::HashSet, sync::Weak, thread};
use wire::{MenuHint, MenuPreview, MenuPreviewCache};

mod wire {
    include!(concat!(env!("OUT_DIR"), "/drift.windows.v1.rs"));
}

const LIMIT: usize = 256;
const MAX_BYTES: usize = 8 * 1024 * 1024;
// Bound the cost of copying and sorting paths before the first popup.
// An oversized group is queried normally, without keeping a partial key.
const MAX_SELECTION_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Source {
    Classic,
    Packaged,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Category {
    pub kind: MenuKind,
    pub extension: Option<OsString>,
    pub extended: bool,
    pub language: String,
    // Only exact multi-selection previews hold names, and only in memory.
    selection: Arc<[(OsString, MenuKind)]>,
}

impl Category {
    pub(super) fn new(query: &Query, locale: Locale) -> Self {
        let extension = if query.kind == MenuKind::File {
            query
                .single_path()
                .and_then(Path::extension)
                .map(|s| s.to_ascii_lowercase())
        } else {
            None
        };
        let mut selection = Vec::new();
        if query.kind == MenuKind::Selection
            && query
                .items
                .iter()
                .map(|(path, _)| {
                    path.as_os_str().len() + std::mem::size_of::<(OsString, MenuKind)>()
                })
                .sum::<usize>()
                <= MAX_SELECTION_BYTES
        {
            selection.extend(
                query
                    .items
                    .iter()
                    .map(|(path, kind)| (path.as_os_str().to_owned(), *kind)),
            );
            // Canonicalize only the cache key. The live query keeps display order.
            selection.sort_unstable();
        }
        Self {
            selection: selection.into(),
            kind: query.kind,
            extension,
            extended: query.extended,
            language: locale.tag().into(),
        }
    }

    fn matches(&self, entry: &MenuPreview) -> bool {
        self.kind == entry.kind()
            && self.extended == entry.extended
            && self.language == entry.language
            && self.extension.as_deref() == entry.extension.as_deref().map(std::ffi::OsStr::new)
    }
}

// Unread and confirmed empty are different during asynchronous startup.
type Pages = [Option<Arc<[Hint]>>; 2];
type Memory = Mutex<LruCache<Category, Pages>>;

struct Update {
    key: Category,
    source: Source,
    hints: Arc<[Hint]>,
}

pub(super) struct Cache {
    memory: Arc<Memory>,
    disk: Option<(async_channel::Sender<Update>, thread::JoinHandle<()>)>,
}

impl Cache {
    pub(super) fn system() -> Arc<Self> {
        static SHARED: Mutex<Weak<Cache>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        if let Some(cache) = shared.upgrade() {
            return cache;
        }
        let path = storage::cache_dir().map(|p| p.join("menu-v1.pb"));
        let cache = Self::new(path);
        *shared = Arc::downgrade(&cache);
        cache
    }

    pub(super) fn new(path: Option<PathBuf>) -> Arc<Self> {
        let memory = Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(LIMIT).unwrap())));
        let disk = path.and_then(|path| {
            let (send, updates) = async_channel::bounded::<Update>(32);
            let pages = memory.clone();
            let worker = thread::Builder::new()
                .name("drift-menu-cache".into())
                .spawn(move || {
                    restore(&pages, read(&path));
                    while let Ok(first) = updates.recv_blocking() {
                        let _ = storage::update_cache(&path, read, |cache| {
                            let mut changed = apply_update(cache, first);
                            while let Ok(update) = updates.try_recv() {
                                changed |= apply_update(cache, update);
                            }
                            changed
                        });
                    }
                })
                .ok()?;
            Some((send, worker))
        });
        Arc::new(Self { memory, disk })
    }

    pub(super) fn get(&self, key: &Category, source: Source) -> Arc<[Hint]> {
        self.memory
            .lock()
            .unwrap()
            .get(key)
            .and_then(|pages| pages[source as usize].clone())
            .unwrap_or_default()
    }

    pub(super) fn save(&self, key: Category, source: Source, path: &Path, hints: Vec<Hint>) {
        if key.kind == MenuKind::Selection {
            return;
        }
        let hints: Arc<[Hint]> = hints.into_iter().filter(|h| h.reusable(path)).collect();
        if self.remember(&key, source, &hints)
            && let Some((send, _)) = &self.disk
        {
            let _ = send.try_send(Update { key, source, hints });
        }
    }

    pub(super) fn remember_selection(&self, key: &Category, source: Source, hints: Vec<Hint>) {
        debug_assert_eq!(key.kind, MenuKind::Selection);
        if !key.selection.is_empty() {
            self.remember(key, source, &hints.into());
        }
    }

    fn remember(&self, key: &Category, source: Source, hints: &Arc<[Hint]>) -> bool {
        let mut memory = self.memory.lock().unwrap();
        let previous = &mut memory.get_or_insert_mut(key.clone(), Pages::default)[source as usize];
        if let Some(previous) = previous
            && previous.len() == hints.len()
            && previous
                .iter()
                .zip(hints.iter())
                .all(|(a, b)| a.unchanged(b))
        {
            return false;
        }
        *previous = Some(hints.clone());
        true
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some((send, worker)) = self.disk.take() {
            send.close();
            let _ = worker.join();
        }
    }
}

fn read(path: &Path) -> MenuPreviewCache {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.len() <= MAX_BYTES as u64)
        .and_then(|_| std::fs::read(path).ok())
        .and_then(|bytes| MenuPreviewCache::decode(bytes.as_slice()).ok())
        .filter(|cache| cache.entries.len() <= LIMIT)
        .unwrap_or_default()
}

fn restore(memory: &Memory, cache: MenuPreviewCache) {
    for entry in cache.entries {
        if !matches!(
            entry.kind(),
            MenuKind::File | MenuKind::Folder | MenuKind::Background
        ) {
            continue;
        }
        let key = Category {
            kind: entry.kind(),
            selection: Default::default(),
            extension: entry.extension.map(Into::into),
            extended: entry.extended,
            language: entry.language,
        };
        let pages = [
            restore_rows(entry.classic, Source::Classic),
            restore_rows(entry.packaged, Source::Packaged),
        ];
        let mut memory = memory.lock().unwrap();
        if let Some(live) = memory.peek_mut(&key) {
            for (slot, restored) in live.iter_mut().zip(pages) {
                slot.get_or_insert(restored);
            }
        } else if memory.len() < LIMIT {
            // A late startup read must never evict a more recent live result.
            memory.put(key.clone(), pages.map(Some));
            memory.demote(&key);
        }
    }
}

fn restore_rows(rows: Vec<MenuHint>, source: Source) -> Arc<[Hint]> {
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter_map(|h| decode(h, source))
        .filter(|h| seen.insert(h.identity.clone()))
        .collect()
}

fn safe_label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.contains(['\\', '/', '"', '\0', '\n', '\r'])
}

fn encode(hint: &Hint) -> Option<MenuHint> {
    let identity = match hint.identity.as_ref()? {
        Identity::Classic(verb) if safe_label(verb) => verb.as_bytes().to_vec(),
        Identity::Packaged(id) => id.to_u128().to_be_bytes().to_vec(),
        _ => return None,
    };
    if !safe_label(&hint.label) {
        return None;
    }
    // Never resolve or retain a shell resource path for the disk cache.
    let bitmap = match hint.icon.as_ref().and_then(|icon| icon.preview()) {
        Some(menu_item::Icon::Bitmap(image)) if image.valid() => Some(image),
        _ => None,
    };
    Some(MenuHint {
        identity,
        label: hint.label.clone(),
        enabled: hint.enabled,
        checked: hint.checked,
        submenu: hint.submenu,
        separator_before: hint.separator,
        separator_after: hint.after,
        bitmap,
    })
}

fn decode(hint: MenuHint, source: Source) -> Option<Hint> {
    if !safe_label(&hint.label) {
        return None;
    }
    let identity = match source {
        Source::Classic => {
            let verb = String::from_utf8(hint.identity).ok()?;
            if !safe_label(&verb) {
                return None;
            }
            Identity::Classic(verb)
        }
        Source::Packaged => Identity::Packaged(GUID::from_u128(u128::from_be_bytes(
            hint.identity.try_into().ok()?,
        ))),
    };
    Some(Hint {
        identity: Some(identity),
        label: hint.label,
        enabled: hint.enabled,
        checked: hint.checked,
        submenu: hint.submenu,
        separator: hint.separator_before,
        after: hint.separator_after,
        icon: hint
            .bitmap
            .filter(MenuBitmap::valid)
            .map(|image| Arc::new(icons::Artwork::Bitmap(image))),
    })
}

fn apply_update(cache: &mut MenuPreviewCache, update: Update) -> bool {
    let Update { key, source, hints } = update;
    if key.extension.as_ref().is_some_and(|s| s.to_str().is_none()) {
        return false;
    }
    let position = cache.entries.iter().position(|e| key.matches(e));
    let mut entry = position
        .map(|i| cache.entries.remove(i))
        .unwrap_or_else(|| MenuPreview {
            kind: key.kind.into(),
            extension: key.extension.map(|s| s.into_string().unwrap()),
            extended: key.extended,
            language: key.language,
            ..Default::default()
        });
    let target = match source {
        Source::Classic => &mut entry.classic,
        Source::Packaged => &mut entry.packaged,
    };
    // An ambiguous identity cannot be rebound safely in a later popup.
    let mut unique = HashSet::new();
    let duplicates: HashSet<_> = hints
        .iter()
        .filter_map(|h| h.identity.as_ref())
        .filter(|id| !unique.insert(*id))
        .collect();
    let next: Vec<_> = hints
        .iter()
        .filter(|h| {
            h.identity
                .as_ref()
                .is_some_and(|id| !duplicates.contains(id))
        })
        .filter_map(encode)
        .collect();
    let changed = *target != next;
    *target = next;
    if !entry.classic.is_empty() || !entry.packaged.is_empty() {
        cache.entries.insert(0, entry);
    }
    cache.entries.truncate(LIMIT);
    while cache.encoded_len() > MAX_BYTES {
        cache.entries.pop();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_existing_menu_v1_bytes_after_moving_the_cache_to_the_adapter() {
        // Folder, ko, one classic hint with a verb and label.
        let bytes = b"\x0a\x0e\x08\x02\x22\x02ko\x2a\x06\x0a\x01v\x12\x01L";
        let cache = MenuPreviewCache::decode(&bytes[..]).unwrap();
        let entry = &cache.entries[0];
        assert_eq!(entry.kind(), MenuKind::Folder);
        assert_eq!(entry.language, "ko");
        assert_eq!(entry.classic[0].identity, b"v");
        assert_eq!(entry.classic[0].label, "L");
        assert_eq!(cache.encode_to_vec(), bytes);
    }

    fn key(extension: &str) -> Category {
        Category {
            extension: Some(extension.into()),
            selection: Default::default(),
            kind: MenuKind::File,
            extended: false,
            language: "ko".into(),
        }
    }

    #[test]
    fn restart_recovers_both_providers_without_targets_or_executable_state() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("menu-v1.pb");
        std::fs::write(&file, b"\xffbroken").unwrap();
        let path = Path::new(r"C:\private\proposal.txt");
        let cache = Cache::new(Some(file.clone()));
        let command = Hint {
            label: "편집".into(),
            enabled: true,
            identity: Some(Identity::Classic("edit".into())),
            icon: Some(Arc::new(icons::Artwork::Resource(
                r"C:\private\icon.dll".into(),
                Default::default(),
            ))),
            ..Default::default()
        };
        cache.save(
            key("txt"),
            Source::Classic,
            path,
            vec![
                command.clone(),
                Hint {
                    label: "proposal.zip".into(),
                    ..command.clone()
                },
                Hint {
                    identity: None,
                    ..command.clone()
                },
            ],
        );
        cache.save(
            key("txt"),
            Source::Packaged,
            path,
            vec![Hint {
                identity: Some(Identity::Packaged(GUID::from_u128(8))),
                label: "도구".into(),
                submenu: true,
                ..command
            }],
        );
        drop(cache);
        let data = std::fs::read(&file).unwrap();
        assert!(!String::from_utf8_lossy(&data).contains("private"));
        let reopened = Cache::new(None);
        // The live Classic query may finish before disk restoration. A
        // confirmed empty result supersedes only its own provider.
        let early = Cache::new(None);
        early.save(key("txt"), Source::Classic, path, vec![]);
        restore(&early.memory, read(&file));
        assert!(early.get(&key("txt"), Source::Classic).is_empty());
        assert_eq!(early.get(&key("txt"), Source::Packaged).len(), 1);
        restore(&reopened.memory, read(&file));
        let classic = reopened.get(&key("txt"), Source::Classic);
        assert_eq!(classic.len(), 1);
        assert_eq!(classic[0].label, "편집");
        assert!(classic[0].icon.is_none());
        let packaged = reopened.get(&key("txt"), Source::Packaged);
        assert_eq!(packaged.len(), 1);
        assert!(packaged[0].submenu);
        assert_eq!(
            packaged[0].identity,
            Some(Identity::Packaged(GUID::from_u128(8)))
        );
        assert!(
            reopened
                .get(
                    &Category {
                        language: "en".into(),
                        ..key("txt")
                    },
                    Source::Classic
                )
                .is_empty()
        );
    }

    #[test]
    fn a_selection_preview_belongs_only_to_the_same_set_and_never_reaches_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("menu.pb");
        let cache = Cache::new(Some(file.clone()));
        let make = |second: &str, kind, reverse, extended| {
            let mut items = vec![
                (PathBuf::from(r"C:\work\a.txt"), MenuKind::File),
                (PathBuf::from(second), kind),
            ];
            if reverse {
                items.reverse();
            }
            Category::new(
                &Query {
                    kind: MenuKind::Selection,
                    extended,
                    items,
                },
                Locale::english(),
            )
        };
        let path = r"C:\work\b.txt";
        let selected = make(path, MenuKind::File, false, false);
        let same = make(path, MenuKind::File, true, false);
        let command = Hint {
            label: "a.txt target".into(),
            identity: Some(Identity::Classic("edit".into())),
            enabled: true,
            ..Default::default()
        };
        cache.remember_selection(&selected, Source::Classic, vec![command]);
        assert_eq!(cache.get(&same, Source::Classic)[0].label, "a.txt target");
        for other in [
            make(r"C:\other\b.txt", MenuKind::File, false, false),
            make(path, MenuKind::Folder, false, false),
            make(path, MenuKind::File, false, true),
            Category {
                language: "other".into(),
                ..same.clone()
            },
            key("txt"),
        ] {
            assert!(cache.get(&other, Source::Classic).is_empty());
        }
        assert!(cache.get(&same, Source::Packaged).is_empty());
        drop(cache);
        assert!(!file.exists());
    }

    #[test]
    fn least_recently_used_type_is_evicted_across_providers() {
        let cache = Cache::new(None);
        let add = |n: usize| {
            cache.save(
                key(&n.to_string()),
                Source::Classic,
                Path::new("report.txt"),
                vec![Hint {
                    label: "Edit".into(),
                    ..Default::default()
                }],
            )
        };
        for n in 0..LIMIT {
            add(n);
        }
        assert_eq!(cache.get(&key("0"), Source::Classic).len(), 1);
        add(LIMIT);
        assert_eq!(cache.get(&key("0"), Source::Classic).len(), 1);
        assert!(cache.get(&key("1"), Source::Classic).is_empty());
    }
}
