//! Independently sampled Classic commands. Only the restricted menu that
//! reissues the command on this click can supply its invocation token.
use super::*;
use classic::Scope;
use std::{os::windows::fs::MetadataExt, sync::OnceLock};

// The display cache can span volumes. Handler samples stay on the same
// drive, or on the exact set of paths already included in a selection key.
type Key = (cache::Category, Option<u8>);

struct Sample {
    registrations: Arc<[GUID]>,
    observed: Vec<Hint>,
    commands: Arc<[Command]>,
}

impl Sample {
    // A first successful menu can still omit commands that appear later.
    // Ignore reordering and target-specific captions when deciding to resample.
    fn covers(&self, ids: &[GUID], hints: &[Hint], path: Option<&Path>) -> bool {
        self.registrations.as_ref() == ids
            && hints.iter().all(|hint| {
                !hint.enabled
                    || hint.submenu
                    || path.is_some_and(|p| !hint.reusable(p))
                    || self.observed.iter().any(|old| old.same_row(hint))
            })
    }
}

pub(super) struct Index {
    entries: Arc<Mutex<lru::LruCache<Key, Arc<Sample>>>>,
    worker: OnceLock<sta::Pool>,
}

const MAX_TARGETS: usize = 16;
const MAX_HANDLERS: usize = 32;

impl Index {
    pub(super) fn new(limit: NonZeroUsize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(lru::LruCache::new(limit))),
            worker: OnceLock::new(),
        }
    }

    pub(super) fn get(&self, key: &cache::Category, path: Option<&Path>) -> Arc<[Command]> {
        let drive = path.and_then(crate::platform::drives::letter);
        self.entries
            .lock()
            .unwrap()
            .get(&(key.clone(), drive))
            .map(|sample| sample.commands.clone())
            .unwrap_or_default()
    }

    pub(super) fn learn(&self, key: &cache::Category, query: Arc<Query>, hints: Vec<Hint>) {
        if query.items.len() > MAX_TARGETS || !hints.iter().any(|h| h.enabled && !h.submenu) {
            return;
        }
        let key = (
            key.clone(),
            query
                .single_path()
                .and_then(crate::platform::drives::letter),
        );
        let entries = Arc::downgrade(&self.entries);
        let queued = std::time::Instant::now();
        // Only this worker writes samples. Drop stale queued work and never
        // hold an index lock across file, registry or Shell calls.
        let worker = self
            .worker
            .get_or_init(|| sta::Pool::new("drift-menu-sample", 1));
        let _ = worker.submit(move || async move {
            let Some(entries) = entries.upgrade() else {
                return;
            };
            if queued.elapsed() >= crate::menu::LOOKUP_LIMIT || !eligible(&query) {
                return;
            }
            let Some(ids) = registrations(&query) else {
                entries.lock().unwrap().pop(&key);
                return;
            };
            let previous = entries.lock().unwrap().peek(&key).cloned();
            if previous.is_some_and(|old| old.covers(&ids, &hints, query.single_path())) {
                return;
            }
            entries.lock().unwrap().pop(&key);
            let registrations: Arc<[GUID]> = ids.into();
            if let Ok(commands) = discover(&query, &hints, registrations.clone()) {
                entries.lock().unwrap().put(
                    key,
                    Arc::new(Sample {
                        registrations,
                        observed: hints,
                        commands: commands.into(),
                    }),
                );
            }
        });
    }
}

// Keep speculative queries away from remote paths, placeholders, reparse
// points and large groups. Regular popup discovery remains available there.
fn eligible(query: &Query) -> bool {
    !query.items.is_empty()
        && query.items.len() <= MAX_TARGETS
        && !query.spans_folders()
        && query.items.iter().all(|(path, kind)| {
            crate::platform::drives::local(path)
                && std::fs::symlink_metadata(path).is_ok_and(|meta| {
                    !crate::platform::cloud::needs_check(meta.file_attributes())
                        && meta.is_dir() == (*kind != MenuKind::File)
                })
        })
}

fn clsid(text: &str) -> Option<GUID> {
    GUID::try_from(text.trim().trim_matches(['{', '}']))
        .ok()
        .filter(|id| *id != GUID::zeroed())
}

// Use the common Shell registration classes that apply to every target.
// Other associations stay on the regular Shell path.
fn registrations(query: &Query) -> Option<Vec<GUID>> {
    let classes: &[&str] = if query.kind == MenuKind::Background {
        &[r"Directory\Background"]
    } else if query.items.iter().all(|(_, kind)| *kind == MenuKind::File) {
        &["AllFilesystemObjects", "*"]
    } else if query
        .items
        .iter()
        .all(|(_, kind)| *kind == MenuKind::Folder)
    {
        &["AllFilesystemObjects", "Directory", "Folder"]
    } else {
        &["AllFilesystemObjects"]
    };
    let mut ids = Vec::new();
    for key in classes {
        let root = windows_registry::CLASSES_ROOT
            .open(format!(r"{key}\shellex\ContextMenuHandlers"))
            .ok()?;
        for name in root.keys().ok()? {
            let id = clsid(&name).or_else(|| clsid(&root.open(name).ok()?.get_string("").ok()?))?;
            if !ids.contains(&id) {
                ids.push(id);
                if ids.len() > MAX_HANDLERS {
                    return None;
                }
            }
        }
    }
    ids.sort_unstable_by_key(GUID::to_u128);
    Some(ids)
}

fn load(owner: HWND, query: &Query, scope: Scope) -> Result<Session, ActionError> {
    let classic = Classic::scoped(owner, query, scope).map_err(|_| ActionError::Unavailable)?;
    let session = Session::from_classic(classic);
    if let Some(error) = session.failure {
        return Err(error);
    }
    Ok(session)
}

// A restricted background menu can still include built-in commands.
fn control(owner: HWND, query: &Query) -> Result<Vec<Hint>, ActionError> {
    let unused = GUID::new().map_err(|_| ActionError::Unavailable)?;
    Ok(load(owner, query, Scope::Handler(unused))?.hints())
}

#[derive(Clone)]
pub(super) struct Command {
    scope: Scope,
    hint: Hint,
    registrations: Arc<[GUID]>,
}

fn candidate(wanted: &Hint, other: &Hint) -> bool {
    if wanted.identity.is_some() {
        wanted.identity == other.identity
    } else {
        wanted.same_presentation(other)
    }
}

pub(super) fn unique(rows: &[Hint], wanted: &Hint) -> Option<usize> {
    let mut matches = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| candidate(wanted, row));
    let (index, row) = matches.next()?;
    (matches.next().is_none() && wanted.same_row(row)).then_some(index)
}

fn resolve(scope: Scope, wanted: &Hint, rows: &[Hint], baseline: &[Hint]) -> Option<usize> {
    if !wanted.enabled
        || wanted.submenu
        || wanted.label.trim().is_empty()
        || baseline.iter().any(|row| candidate(wanted, row))
    {
        return None;
    }
    let index = unique(rows, wanted)?;
    if wanted.identity.is_none() {
        // Only a single command contributed by this handler can stand in
        // for a missing verb. Count disabled siblings and submenus too.
        if wanted.icon.is_none()
            || scope == Scope::Static
            || rows
                .iter()
                .enumerate()
                .any(|(i, row)| i != index && !baseline.iter().any(|base| base.same_row(row)))
        {
            return None;
        }
    }
    Some(index)
}

impl Command {
    pub(super) fn hint(&self) -> &Hint {
        &self.hint
    }

    pub(super) fn matches(&self, preview: &[Hint], hint: &Hint) -> bool {
        self.hint.same_row(hint) && unique(preview, hint).is_some()
    }

    pub(super) fn confirm(
        &self,
        owner: HWND,
        query: &Query,
    ) -> Result<(Session, usize), ActionError> {
        if !eligible(query)
            || registrations(query).as_deref() != Some(&self.registrations)
            || matches!(self.scope, Scope::Handler(id) if !self.registrations.contains(&id))
        {
            return Err(ActionError::ExpiredChoice);
        }
        let baseline = match self.scope {
            Scope::Handler(_) => control(owner, query)?,
            Scope::Static => Vec::new(),
        };
        let session = load(owner, query, self.scope)?;
        let index = resolve(self.scope, &self.hint, &session.hints(), &baseline)
            .ok_or(ActionError::ExpiredChoice)?;
        Ok((session, index))
    }
}

fn select(
    merged: &[Hint],
    baseline: &[Hint],
    probes: &[(Scope, Vec<Hint>)],
    registrations: Arc<[GUID]>,
) -> Vec<Command> {
    let mut commands = Vec::new();
    for &(scope, ref rows) in probes {
        for hint in rows {
            if unique(merged, hint).is_some()
                && resolve(scope, hint, rows, baseline).is_some()
                && !probes.iter().any(|(other, items)| {
                    *other != scope && items.iter().any(|row| candidate(hint, row))
                })
            {
                commands.push(Command {
                    scope,
                    hint: hint.clone(),
                    registrations: registrations.clone(),
                });
            }
        }
    }
    commands
}

fn discover(query: &Query, merged: &[Hint], ids: Arc<[GUID]>) -> Result<Vec<Command>, ActionError> {
    let owner = HWND::default();
    let baseline = control(owner, query)?;
    let mut probes = Vec::new();
    for scope in std::iter::once(Scope::Static).chain(ids.iter().copied().map(Scope::Handler)) {
        let session = load(owner, query, scope)?;
        probes.push((scope, session.hints()));
    }
    Ok(select(merged, &baseline, &probes, ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn example() -> Hint {
        Hint {
            label: "Example".into(),
            enabled: true,
            icon: Some(Arc::new(icons::Artwork::Bitmap(MenuBitmap {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255],
            }))),
            ..Default::default()
        }
    }

    #[test]
    fn resample_when_more_commands_appear_or_registrations_change() {
        let row = example();
        let extra = Hint {
            label: "More".into(),
            ..row.clone()
        };
        let sample = Sample {
            registrations: vec![GUID::from_u128(1)].into(),
            observed: vec![row.clone(), extra.clone()],
            commands: Arc::default(),
        };
        assert!(sample.covers(&sample.registrations, &[extra.clone(), row.clone()], None));
        assert!(!sample.covers(&[], std::slice::from_ref(&row), None));
        let new = Hint {
            label: "New".into(),
            ..row
        };
        assert!(!sample.covers(&sample.registrations, &[new.clone(), extra], None));
        assert!(sample.covers(&sample.registrations, &[new], Some(Path::new("New.txt"))));
    }

    #[test]
    fn a_handler_needs_one_independent_unambiguous_command() {
        let row = example();
        let scope = Scope::Handler(GUID::from_u128(1));
        let other = Scope::Handler(GUID::from_u128(2));
        let command = (scope, vec![row.clone()]);
        let one = std::slice::from_ref(&row);
        let probes = std::slice::from_ref(&command);
        let learn = |merged: &[Hint], baseline: &[Hint], sources: &[(Scope, Vec<Hint>)]| {
            select(merged, baseline, sources, Arc::default())
        };
        let known = learn(one, &[], probes);
        assert_eq!(known.len(), 1);
        assert!(known[0].matches(one, &row));
        let disabled = Hint {
            enabled: false,
            ..row.clone()
        };
        let collision = [row.clone(), disabled.clone()];
        assert!(!known[0].matches(&collision, &row));
        assert!(learn(&collision, &[], probes).is_empty());
        assert!(learn(one, one, probes).is_empty());
        assert!(learn(one, &[], &[command.clone(), (other, vec![disabled])]).is_empty());
        assert!(learn(one, &[], &[(Scope::Static, vec![row.clone()])]).is_empty());
        let builtin = Hint {
            label: "Windows".into(),
            ..row.clone()
        };
        let rows = [builtin.clone(), row.clone()];
        assert_eq!(resolve(scope, &row, &rows, &[]), None);
        assert_eq!(resolve(scope, &row, &rows, &[builtin]), Some(1));
        for changed in [
            Hint {
                label: "Other".into(),
                ..row.clone()
            },
            Hint {
                checked: true,
                ..row.clone()
            },
            Hint {
                enabled: false,
                ..row.clone()
            },
            Hint {
                submenu: true,
                ..row.clone()
            },
            Hint {
                identity: Some(Identity::Classic("new".into())),
                ..row.clone()
            },
            Hint {
                icon: None,
                ..row.clone()
            },
        ] {
            assert!(!known[0].matches(one, &changed));
            assert_eq!(resolve(scope, &row, &[changed], &[]), None);
        }
        let no_icon = Hint { icon: None, ..row };
        assert_eq!(
            resolve(scope, &no_icon, std::slice::from_ref(&no_icon), &[]),
            None
        );
    }

    #[test]
    fn anonymous_preview_never_queues_on_the_display_sta_or_retries_a_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let query = Arc::new(Query {
            kind: MenuKind::File,
            extended: false,
            items: vec![(dir.path().join("absent.txt"), MenuKind::File)],
        });
        let row = example();
        let handlers = [(Scope::Handler(GUID::from_u128(1)), vec![row.clone()])];
        let plan = execution::Plan {
            place: Invocation {
                hwnd: 0,
                at: POINT::default(),
            },
            workers: sta::Pool::new("drift-click-test", 1),
            query: query.clone(),
            catalog: Arc::default(),
            classic: select(std::slice::from_ref(&row), &[], &handlers, Arc::default()).into(),
        };
        let actions = Commands::new(1, &query, Some(plan));
        let (send, display) = async_channel::unbounded();
        let preview = actions.item(&row, None, &send);
        assert!(preview.provisional && preview.enabled && preview.preview_slot == 0);
        let live = actions.item(&row, Some(7), &send);
        actions.reconcile(preview.choice, live.choice);
        let choice = preview.choice.unwrap();
        let result = actions.invoke(choice).unwrap();
        actions.reconcile(preview.choice, live.choice);
        assert_eq!(
            actions.invoke(choice).unwrap_err(),
            ActionError::ExpiredChoice
        );
        drop(actions);
        assert!(display.is_empty());
        assert_eq!(
            result.recv_blocking().unwrap().failure(),
            Some(ActionError::ExpiredChoice)
        );
        assert!(display.is_empty());
    }

    #[test]
    #[ignore = "observes installed handlers on disposable targets without invoking them"]
    fn native_scoped_commands() {
        let _sta = Apartment::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("first.txt");
        let second = root.path().join("second.txt");
        std::fs::write(&file, "test").unwrap();
        std::fs::write(&second, "test").unwrap();
        use MenuKind::*;
        for (kind, items) in [
            (File, vec![(file.clone(), File)]),
            (Folder, vec![(root.path().to_owned(), Folder)]),
            (Background, vec![(root.path().to_owned(), Background)]),
            (Selection, vec![(file, File), (second, File)]),
        ] {
            for extended in [false, true] {
                let query = Arc::new(Query {
                    kind,
                    items: items.clone(),
                    extended,
                });
                let owner = HWND::default();
                let start = Instant::now();
                let merged = Session::classic(owner, &query).unwrap().hints();
                let full = start.elapsed();
                let cache = Cache::new(None);
                let key = cache::Category::new(&query, Locale::english());
                let start = Instant::now();
                cache.scoped.learn(&key, query.clone(), merged.clone());
                let worker = cache.scoped.worker.get().unwrap();
                smol::block_on(worker.request(|| Ok(()))).unwrap();
                let commands = cache.preview(&query, Locale::english()).scoped;
                let plan = execution::Plan {
                    query: query.clone(),
                    place: Invocation {
                        hwnd: 0,
                        at: POINT::default(),
                    },
                    workers: sta::Pool::new("drift-test-click", 1),
                    catalog: Arc::default(),
                    classic: commands.clone(),
                };
                let learned = start.elapsed();
                let leaves = merged.iter().filter(|r| r.enabled && !r.submenu);
                let anonymous = leaves.clone().filter(|r| r.identity.is_none()).count();
                let direct = commands
                    .iter()
                    .filter(|cmd| cmd.hint.identity.is_none())
                    .count();
                eprintln!(
                    "{kind:?} shift={extended} merged={full:?} learning={learned:?} direct={}/{} anonymous={direct}/{anonymous}",
                    commands.len(),
                    leaves.count()
                );
                for command in commands.iter() {
                    let selected = plan.select(command.hint(), &merged).unwrap();
                    let start = Instant::now();
                    plan.check_only(selected).unwrap();
                    eprintln!(
                        "  {:?} verb={} verified={:?}",
                        command.scope,
                        command.hint.identity.is_some(),
                        start.elapsed()
                    );
                }
            }
        }
    }
}
