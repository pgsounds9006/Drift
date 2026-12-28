//! Process-wide display hints. Only menu workers and the cache thread touch
//! persistence. A cache miss never delays the first popup.
use super::*;
use crate::storage;
use lru::LruCache;
use prost::Message;
use std::{collections::HashSet, sync::Weak};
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
    // Exact targets are memory-only, including single files and folders.
    selection: Arc<[(OsString, MenuKind)]>,
}

impl Category {
    fn exact(&self, path: &Path) -> Self {
        Self {
            selection: vec![(path.as_os_str().to_owned(), self.kind)].into(),
            ..self.clone()
        }
    }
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

// None is unread. A live result, even if empty or specific to another
// target, must not be overwritten by a late disk restore.
#[derive(Clone)]
struct Page {
    rows: Arc<[Hint]>,
    complete: bool,
}

impl Page {
    fn unchanged(&self, other: &Self) -> bool {
        self.complete == other.complete
            && self.rows.len() == other.rows.len()
            && self
                .rows
                .iter()
                .zip(other.rows.iter())
                .all(|(a, b)| a.unchanged(b))
    }
}

type Pages = [Option<Page>; 2];
type Memory = Mutex<LruCache<Category, Pages>>;

pub(super) struct Preview {
    pub(super) key: Category,
    pub(super) scoped: Arc<[scoped::Command]>,
    pages: Pages,
}

impl Preview {
    pub(super) fn rows(&self, source: Source) -> &[Hint] {
        self.pages[source as usize]
            .as_ref()
            .map_or(&[], |page| &page.rows)
    }
}

struct Update {
    key: Category,
    source: Source,
    page: Page,
}

pub(super) struct Cache {
    memory: Arc<Memory>,
    targets: Memory,
    pub(super) scoped: scoped::Index,
    disk: Option<(async_channel::Sender<Update>, storage::CacheWorker)>,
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
            let previous = storage::cache_writes(Some(&path));
            let worker = storage::CacheWorker::spawn("drift-menu-cache", &path, move |path| {
                smol::block_on(previous);
                restore(&pages, read(path));
                while let Ok(first) = updates.recv_blocking() {
                    let _ = storage::update_cache(path, read, |cache| {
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
        Arc::new(Self {
            memory,
            disk,
            scoped: scoped::Index::new(NonZeroUsize::new(LIMIT).unwrap()),
            targets: Mutex::new(LruCache::new(NonZeroUsize::new(LIMIT).unwrap())),
        })
    }

    // Take one snapshot before starting either worker. Each source can
    // supply hints independently. Missing rows arrive on the live channel.
    pub(super) fn preview(&self, query: &Query, locale: Locale) -> Preview {
        self.lookup(Category::new(query, locale), query.single_path())
    }

    fn lookup(&self, key: Category, path: Option<&Path>) -> Preview {
        let mut pages = path
            .and_then(|path| self.targets.lock().unwrap().get(&key.exact(path)).cloned())
            .unwrap_or_default();
        if pages.iter().any(Option::is_none)
            && let Some(shared) = self.memory.lock().unwrap().get(&key)
        {
            for (slot, fallback) in pages.iter_mut().zip(shared) {
                if slot.is_none() {
                    *slot = fallback.clone();
                }
            }
        }
        Preview {
            scoped: self.scoped.get(&key, path),
            key,
            pages,
        }
    }

    pub(super) fn save(
        &self,
        key: &Category,
        source: Source,
        path: &Path,
        hints: Vec<Hint>,
        complete: bool,
    ) {
        debug_assert_ne!(key.kind, MenuKind::Selection);
        let hints: Arc<[Hint]> = hints.into();
        if complete {
            let mut targets = self.targets.lock().unwrap();
            let pages = targets.get_or_insert_mut(key.exact(path), Pages::default);
            pages[source as usize] = Some(Page {
                rows: hints.clone(),
                complete,
            });
        }
        // A proposed archive name belongs to the exact path. It should
        // neither leak into another menu nor suppress its other commands.
        let page = match hints.iter().position(|hint| !hint.reusable(path)) {
            None => Page {
                rows: hints,
                complete,
            },
            Some(first) => Page {
                rows: hints[..first]
                    .iter()
                    .chain(hints[first + 1..].iter().filter(|hint| hint.reusable(path)))
                    .cloned()
                    .collect(),
                complete: false,
            },
        };
        if self.remember(key, source, &page)
            && let Some((send, _)) = &self.disk
        {
            let _ = send.try_send(Update {
                key: key.clone(),
                source,
                page,
            });
        }
    }

    pub(super) fn remember_selection(&self, key: &Category, source: Source, hints: Vec<Hint>) {
        debug_assert_eq!(key.kind, MenuKind::Selection);
        if !key.selection.is_empty() {
            self.remember(
                key,
                source,
                &Page {
                    rows: hints.into(),
                    complete: true,
                },
            );
        }
    }

    fn remember(&self, key: &Category, source: Source, page: &Page) -> bool {
        let mut memory = self.memory.lock().unwrap();
        let previous = &mut memory.get_or_insert_mut(key.clone(), Pages::default)[source as usize];
        if previous.as_ref().is_some_and(|old| old.unchanged(page)) {
            return false;
        }
        *previous = Some(page.clone());
        true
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
            restore_rows(entry.classic, Source::Classic, entry.classic_complete),
            restore_rows(entry.packaged, Source::Packaged, entry.packaged_complete),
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

fn restore_rows(rows: Vec<MenuHint>, source: Source, complete: bool) -> Page {
    let count = rows.len();
    let rows: Arc<[_]> = unique_rows(rows)
        .filter_map(|row| decode(row, source))
        .collect();
    Page {
        complete: complete && rows.len() == count,
        rows,
    }
}

// Omit every occurrence of an ambiguous identity, including the first.
fn unique_rows(rows: Vec<MenuHint>) -> impl Iterator<Item = MenuHint> {
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    for row in &rows {
        if !seen.insert(&row.identity) {
            duplicates.insert(row.identity.clone());
        }
    }
    rows.into_iter()
        .filter(move |row| !duplicates.contains(&row.identity))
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
    let Update { key, source, page } = update;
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
    let (target, complete) = match source {
        Source::Classic => (&mut entry.classic, &mut entry.classic_complete),
        Source::Packaged => (&mut entry.packaged, &mut entry.packaged_complete),
    };
    let next: Vec<_> = unique_rows(page.rows.iter().filter_map(encode).collect()).collect();
    // Older readers only accept a complete pair. Never advertise a subset
    // as a complete menu to them.
    let full = page.complete && next.len() == page.rows.len();
    let changed = *complete != full || *target != next;
    *complete = full;
    *target = next;
    if entry.classic_complete
        || entry.packaged_complete
        || !entry.classic.is_empty()
        || !entry.packaged.is_empty()
    {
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
    fn target_specific_titles_do_not_block_shared_commands_or_cross_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("menu.pb");
        let cache = Cache::new(Some(file.clone()));
        let a = Path::new(r"C:\work\source.txt");
        let b = Path::new(r"C:\work\other.txt");
        let key = key("txt");
        let named = Hint {
            label: "source.zip 만들기".into(),
            identity: Some(Identity::Classic("archive".into())),
            ..Default::default()
        };
        let shared = Hint {
            label: "Edit".into(),
            identity: Some(Identity::Classic("edit".into())),
            ..Default::default()
        };
        let modern = Hint {
            identity: Some(Identity::Packaged(GUID::from_u128(8))),
            label: "Tools".into(),
            ..Default::default()
        };
        cache.save(&key, Source::Packaged, a, vec![modern], true);
        let hints = vec![named, shared.clone()];
        cache.save(&key, Source::Classic, a, hints, true);
        let check = |cache: &Cache| {
            let preview = cache.lookup(key.clone(), Some(b));
            let [edit] = preview.rows(Source::Classic) else {
                panic!("expected only Edit")
            };
            assert_eq!(edit.label, "Edit");
            assert_eq!(preview.rows(Source::Packaged)[0].label, "Tools");
        };
        check(&cache);
        assert_eq!(
            cache.lookup(key.clone(), Some(a)).rows(Source::Classic)[0].label,
            "source.zip 만들기"
        );
        drop(cache);
        smol::block_on(storage::cache_writes(Some(&file)));
        assert!(!String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains("source"));
        let restored = Cache::new(None);
        restore(&restored.memory, read(&file));
        check(&restored);
        restored.save(&key, Source::Classic, a, vec![shared.clone()], true);
        let preview = restored.lookup(key.clone(), Some(b));
        assert_eq!(preview.rows(Source::Classic)[0].label, "Edit");
        assert_eq!(preview.rows(Source::Packaged)[0].label, "Tools");
        restored.save(&key, Source::Classic, b, vec![], true);
        restored.save(&key, Source::Classic, a, vec![shared], true);
        assert!(
            restored
                .lookup(key, Some(b))
                .rows(Source::Classic)
                .is_empty()
        );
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
            &key("txt"),
            Source::Classic,
            path,
            vec![command.clone()],
            true,
        );
        cache.save(
            &key("txt"),
            Source::Packaged,
            path,
            vec![Hint {
                identity: Some(Identity::Packaged(GUID::from_u128(8))),
                label: "도구".into(),
                submenu: true,
                ..command
            }],
            true,
        );
        drop(cache);
        smol::block_on(storage::cache_writes(Some(&file)));
        let data = std::fs::read(&file).unwrap();
        assert!(!String::from_utf8_lossy(&data).contains("private"));
        let reopened = Cache::new(None);
        // The live Classic query may finish before disk restoration. A
        // confirmed empty result supersedes only its own provider.
        let early = Cache::new(None);
        early.save(&key("txt"), Source::Classic, path, vec![], true);
        restore(&early.memory, read(&file));
        let live = early.lookup(key("txt"), Some(Path::new("other.txt")));
        assert!(live.rows(Source::Classic).is_empty());
        assert_eq!(live.rows(Source::Packaged).len(), 1);
        restore(&reopened.memory, read(&file));
        let preview = reopened.lookup(key("txt"), Some(path));
        let classic = preview.rows(Source::Classic);
        assert_eq!(classic.len(), 1);
        assert_eq!(classic[0].label, "편집");
        assert!(classic[0].icon.is_none());
        let packaged = preview.rows(Source::Packaged);
        assert_eq!(packaged.len(), 1);
        assert!(packaged[0].submenu);
        assert_eq!(
            packaged[0].identity,
            Some(Identity::Packaged(GUID::from_u128(8)))
        );
        // Anonymous and ambiguous rows stay out of disk previews without
        // suppressing other identities or the independent provider.
        let mut disk = read(&file);
        let anonymous = Hint {
            identity: None,
            label: "Extra".into(),
            ..Default::default()
        };
        let duplicate = Hint {
            label: "Duplicate".into(),
            identity: Some(Identity::Classic("duplicate".into())),
            ..Default::default()
        };
        let update = Update {
            key: key("txt"),
            source: Source::Classic,
            page: Page {
                rows: vec![classic[0].clone(), anonymous, duplicate.clone(), duplicate].into(),
                complete: true,
            },
        };
        assert!(apply_update(&mut disk, update));
        assert!(!disk.entries[0].classic_complete);
        assert_eq!(disk.entries[0].classic.len(), 1);
        let cold = Cache::new(None);
        restore(&cold.memory, disk);
        let partial = cold.lookup(key("txt"), Some(path));
        assert_eq!(partial.rows(Source::Classic)[0].label, "편집");
        assert_eq!(partial.rows(Source::Packaged)[0].label, "도구");
        let english = Category {
            language: "en".into(),
            ..key("txt")
        };
        assert!(
            reopened
                .lookup(english, Some(path))
                .rows(Source::Classic)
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
        let preview = cache.lookup(same.clone(), None);
        assert_eq!(preview.rows(Source::Classic)[0].label, "a.txt target");
        assert!(preview.rows(Source::Packaged).is_empty());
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
            assert!(cache.lookup(other, None).rows(Source::Classic).is_empty());
        }
        drop(cache);
        smol::block_on(storage::cache_writes(Some(&file)));
        assert!(!file.exists());
    }

    #[test]
    fn least_recently_used_type_is_evicted_across_providers() {
        let cache = Cache::new(None);
        let add = |n: usize| {
            cache.save(
                &key(&n.to_string()),
                Source::Classic,
                Path::new("report.txt"),
                vec![Hint {
                    label: "Edit".into(),
                    ..Default::default()
                }],
                true,
            )
        };
        for n in 0..LIMIT {
            add(n);
        }
        assert_eq!(cache.lookup(key("0"), None).rows(Source::Classic).len(), 1);
        add(LIMIT);
        assert_eq!(cache.lookup(key("0"), None).rows(Source::Classic).len(), 1);
        assert!(
            cache
                .lookup(key("1"), None)
                .rows(Source::Classic)
                .is_empty()
        );
    }
}
