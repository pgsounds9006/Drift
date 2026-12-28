//! Opt-in observation only. No command bindings, invocation or user files.
//! Compare aliases only across runs of the same test binary.
use super::*;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

fn alias(value: impl Hash) -> String {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

struct Observation {
    hint: Hint,
    id: u32,
    ansi: Option<Vec<u8>>,
}

fn observe(
    query: &Arc<Query>,
    catalog: &packaged::Catalog,
    source: Source,
) -> Result<Vec<Observation>, ActionError> {
    let mut rows = Vec::new();
    match source {
        Source::Classic => {
            let flags = if query.extended {
                CMF_EXTENDEDVERBS
            } else {
                CMF_NORMAL
            };
            let menu = Classic::new(HWND::default(), query, flags)
                .map_err(|_| ActionError::Unavailable)?;
            let root = menu.roots();
            if let Some(error) = root.failure {
                return Err(error);
            }
            for slot in root.slots {
                let Action::Classic { id, .. } = slot.action else {
                    unreachable!()
                };
                let ansi = if slot.hint.submenu {
                    None
                } else {
                    menu.ansi_verb(id)
                };
                rows.push(Observation {
                    hint: slot.hint,
                    id,
                    ansi,
                });
            }
        }
        Source::Packaged => {
            let handlers = catalog.handlers(query)?;
            if handlers.incomplete {
                return Err(ActionError::Interrupted);
            }
            for id in handlers.ids {
                if let Some(slot) = packaged::load(id, query)? {
                    rows.push(Observation {
                        hint: slot.hint,
                        id: 0,
                        ansi: None,
                    });
                }
            }
        }
    }
    Ok(rows)
}

#[test]
#[ignore = "requires disposable fixtures and installed Windows Shell extensions"]
fn native_menu_identity_study() {
    let _sta = Apartment::new().unwrap();
    let root = PathBuf::from(std::env::var_os("DRIFT_MENU_STUDY").expect("set fixture directory"));
    let a = root.join("alpha-sample.txt");
    let b = root.join("beta-sample.TXT");
    let zip = root.join("archive-sample.zip");
    let folder = root.join("folder-sample");
    assert!(a.is_file() && b.is_file() && zip.is_file() && folder.is_dir());
    let catalog = packaged::Catalog::default();
    let cache = Cache::new(None);
    use MenuKind::{Background, File, Folder, Selection};
    for round in 1..=5 {
        for extended in [false, true] {
            for (case, kind, paths) in [
                ("a", File, vec![&a]),
                ("b", File, vec![&b]),
                ("zip", File, vec![&zip]),
                ("folder", Folder, vec![&folder]),
                ("background", Background, vec![&folder]),
                ("pair", Selection, vec![&a, &b]),
                ("reverse", Selection, vec![&b, &a]),
            ] {
                let query = Arc::new(Query {
                    extended,
                    kind,
                    items: paths
                        .into_iter()
                        .map(|path| (path.clone(), if kind == Selection { File } else { kind }))
                        .collect(),
                });
                let snapshot = cache.preview(&query, Locale::english());
                let names = visibility::Names::new(&query);
                for (name, source) in [("classic", Source::Classic), ("packaged", Source::Packaged)]
                {
                    let key = format!("{round}\t{case}\t{extended}\t{name}");
                    let start = Instant::now();
                    let result = observe(&query, &catalog, source);
                    let elapsed = start.elapsed();
                    if elapsed >= crate::menu::LOOKUP_LIMIT {
                        println!("study\t{key}\tlate");
                        continue;
                    }
                    let Ok(rows) = result else {
                        println!("study\t{key}\tfailed");
                        continue;
                    };
                    println!("study\t{key}\tok");
                    for (index, hint) in snapshot.rows(source).iter().enumerate() {
                        record(&key, "preview", &names, index, hint, 0, None);
                    }
                    for (index, row) in rows.iter().enumerate() {
                        record(
                            &key,
                            "actual",
                            &names,
                            index,
                            &row.hint,
                            row.id,
                            row.ansi.as_ref(),
                        );
                    }
                    let hints = rows.into_iter().map(|row| row.hint).collect();
                    if let Some(path) = query.single_path() {
                        cache.save(&snapshot.key, source, path, hints, true);
                    } else {
                        cache.remember_selection(&snapshot.key, source, hints);
                    }
                }
            }
        }
    }
}

fn record(
    key: &str,
    phase: &str,
    names: &visibility::Names,
    index: usize,
    hint: &Hint,
    id: u32,
    ansi: Option<&Vec<u8>>,
) {
    let native = hint.identity.as_ref().map(alias).unwrap_or_default();
    let ansi = ansi.map(alias).unwrap_or_default();
    let title = alias(&hint.label);
    let template = names.describe(hint).1;
    let template = if template.is_empty() {
        String::new()
    } else {
        alias(template)
    };
    let art = match hint.icon.as_deref() {
        Some(icons::Artwork::Bitmap(b)) => alias((b.width, b.height, &b.rgba)),
        Some(icons::Artwork::Resource(path, _)) => alias(path),
        None => String::new(),
    };
    println!(
        "study\t{key}\t{phase}\t{index}\t{id}\t{native}\t{ansi}\t{title}\t{template}\t{art}\t{}\t{}\t{}",
        hint.enabled, hint.checked, hint.submenu
    );
}
