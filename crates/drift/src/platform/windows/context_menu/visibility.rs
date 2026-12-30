//! Presentation only. A normalized title must never become a native verb,
//! a prediction or a way to execute a cached command.
use super::*;
use std::{
    collections::HashSet,
    path::{Component, Prefix},
    sync::OnceLock,
};

const FILE: &str = "{filename}";
const FOLDER: &str = "{folder}";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    File,
    Folder,
    Stem,
}

#[derive(Default)]
struct Caption {
    text: String,
    lookup_only: bool,
}

// Bound the work on the first popup for a large selection. The native request
// still gets all its items; skip recording when we cannot redact all names.
#[derive(Default)]
pub(super) struct Names {
    original: Option<Vec<(String, Part)>>,
    with_target: OnceLock<Vec<(String, Part)>>,
}

fn leaf(path: &Path) -> Option<&std::ffi::OsStr> {
    path.file_name().or_else(|| {
        let mut parts = path.components();
        let Component::Prefix(prefix) = parts.next()? else {
            return None;
        };
        match prefix.kind() {
            Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share)
                if !share.is_empty() && parts.all(|c| c == Component::RootDir) =>
            {
                Some(share)
            }
            _ => None,
        }
    })
}

fn add_path(names: &mut Vec<(String, Part)>, path: &Path, file: bool) {
    if let Some(name) = leaf(path)
        && (!file || path.extension().is_some())
    {
        names.push((
            name.to_string_lossy().to_lowercase(),
            if file { Part::File } else { Part::Folder },
        ));
    }
    if file && let Some(stem) = path.file_stem() {
        names.push((stem.to_string_lossy().to_lowercase(), Part::Stem));
    }
}

fn longest_first(names: &mut Vec<(String, Part)>) {
    names.sort_unstable_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.cmp(b)));
    names.dedup();
}

// Only on the Classic STA. Read the stored path without resolving, following
// or opening the destination (which may be on an unavailable network).
fn shortcut_target(path: &Path) -> windows::core::Result<(PathBuf, bool)> {
    use windows::Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, WIN32_FIND_DATAW},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ},
    };
    let source = windows::core::HSTRING::from(path.as_os_str());
    let mut buffer = vec![0u16; 32768];
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: The STA owns the Shell link and both buffers live through GetPath.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&source, STGM_READ)?;
        link.GetPath(&mut buffer, &mut data, SLGP_RAWPATH.0 as u32)?;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
    let file =
        data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 && path.file_name().is_some();
    Ok((path, file))
}

impl Names {
    pub(super) fn new(query: &Query) -> Self {
        if query.items.len() > 128 {
            return Self::default();
        }
        let mut names = Vec::new();
        // An archive created from a group commonly uses its parent directory.
        if query.kind == MenuKind::Selection
            && !query.spans_folders()
            && let Some(parent) = query
                .items
                .first()
                .and_then(|(p, _)| p.parent())
                .and_then(leaf)
        {
            names.push((parent.to_string_lossy().to_lowercase(), Part::Folder));
        }
        for (path, kind) in &query.items {
            add_path(&mut names, path, *kind == MenuKind::File);
        }
        longest_first(&mut names);
        Self {
            original: Some(names),
            ..Self::default()
        }
    }

    pub(super) fn read_shortcut(&self, query: &Query) {
        if let [(path, MenuKind::File)] = query.items.as_slice()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && let Ok((target, file)) = shortcut_target(path)
            && let Some(mut names) = self.original.clone()
        {
            add_path(&mut names, &target, file);
            longest_first(&mut names);
            let _ = self.with_target.set(names);
        }
    }

    fn template(&self, label: &str) -> Option<Caption> {
        let names = self.with_target.get().or(self.original.as_ref())?;
        if label.trim().is_empty() || label.len() > 512 || label.chars().any(char::is_control) {
            return None;
        }
        // Match a whole name or stem, never a short stem inside a word
        // (for example, a.txt must not change the caption "Share").
        let lower = label.to_lowercase();
        // Preserve the original casing outside the substitutions. Skip unusual
        // case mappings if byte offsets could no longer address the source.
        if lower.len() != label.len() {
            return None;
        }
        let mut title = String::new();
        let mut lookup_only = false;
        let mut start = 0;
        for (i, _) in lower.char_indices() {
            if i < start || lower[..i].ends_with(char::is_alphanumeric) {
                continue;
            }
            // Archive tools may shorten the proposed output with an ellipsis.
            // Only consume it when a real input has that prefix and a suffix
            // follows it. Leave ordinary menu ellipses alone.
            if let Some((len, part)) = shortened_output(&lower[i..], names) {
                title.push_str(label.get(start..i)?);
                title.push_str(if part == Part::Folder { FOLDER } else { FILE });
                start = i + len;
                continue;
            }
            if let Some((name, part)) = names.iter().find(|(name, _)| {
                lower[i..]
                    .strip_prefix(name)
                    .is_some_and(|tail| !tail.starts_with(char::is_alphanumeric) || particle(tail))
            }) {
                // A bare stem can be an application name ("Open with Code"
                // on Code.txt). Match an existing preference literally, but
                // don't write a possible target name to the catalog.
                if *part == Part::Stem && !output_name(&lower[..i], &lower[i + name.len()..]) {
                    lookup_only = true;
                    continue;
                }
                title.push_str(label.get(start..i)?);
                title.push_str(if *part == Part::Folder { FOLDER } else { FILE });
                start = i + name.len();
            }
        }
        title.push_str(label.get(start..)?);
        if uncertain_output(&title) {
            return None;
        }
        // Allow a destination such as "Extract to {filename}\" but never
        // keep a directory or a complete output path in the settings list.
        let plain = title.replace("{filename}\\", "").replace("{folder}\\", "");
        (!plain.contains(['\\', '/'])).then_some(Caption {
            text: title,
            lookup_only,
        })
    }

    pub(super) fn describe(&self, hint: &Hint) -> (String, String) {
        let Caption {
            text: label,
            lookup_only,
        } = self.template(&hint.label).unwrap_or_default();
        let key = match &hint.identity {
            Some(Identity::Packaged(id)) => format!("packaged:{:032x}", id.to_u128()),
            // Windows can expose the same registration as both a packaged
            // command and a Classic verb. Keep the native routes independent.
            Some(Identity::Classic(verb))
                if !verb.is_empty()
                    && verb.len() <= 512
                    && !verb.contains(['\\', '/', '"'])
                    && !verb.chars().any(char::is_control) =>
            {
                if let Ok(id) = uuid::Uuid::parse_str(verb) {
                    format!("packaged:{}", id.simple())
                } else {
                    format!("classic:{verb}")
                }
            }
            // Many Classic handlers omit GCS_VERBW, notably submenu headers.
            None if !label.is_empty() => {
                let role = if hint.submenu { "menu" } else { "command" };
                format!("classic-{role}:{label}")
            }
            _ => String::new(),
        };
        (key, if lookup_only { String::new() } else { label })
    }
}

fn shortened_output(text: &str, names: &[(String, Part)]) -> Option<(usize, Part)> {
    for dots in ["...", "…"] {
        let Some((prefix, tail)) = text.split_once(dots) else {
            continue;
        };
        if !tail.starts_with('.') || !output_name("", tail) || prefix.chars().count() < 4 {
            continue;
        }
        let mut matches = names
            .iter()
            .filter(|(name, _)| name.len() > prefix.len() && name.starts_with(prefix));
        let (_, part) = matches.next()?;
        if matches.any(|(_, other)| (*other == Part::Folder) != (*part == Part::Folder)) {
            return None;
        }
        return Some((prefix.len() + dots.len(), *part));
    }
    None
}

pub(super) fn uncertain_output(title: &str) -> bool {
    // Unmatched ellipses before an extension, or literal quoted archive
    // names, can expose transformed names even when the link can't be read.
    // Keep the fixed new-archive command separate from the selection.
    if ["....", "…."].iter().any(|marker| {
        title
            .split_once(marker)
            .is_some_and(|(_, tail)| tail.starts_with(char::is_alphanumeric))
    }) {
        return true;
    }
    title.split('"').skip(1).step_by(2).any(|quoted| {
        let Some((stem, ext)) = quoted.rsplit_once('.') else {
            return false;
        };
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "zip" | "7z" | "rar" | "tar" | "gz"
        ) && !matches!(stem, "새 압축" | "New archive")
            && !stem.contains(FILE)
            && !stem.contains(FOLDER)
    })
}

fn output_name(before: &str, after: &str) -> bool {
    after
        .strip_prefix('.')
        .is_some_and(|s| s.starts_with(char::is_alphanumeric))
        || after.starts_with('\\')
        || (before.ends_with('"') && after.starts_with('"'))
        || particle(after)
}

// Korean postpositions may follow an unquoted output name without a space.
fn particle(tail: &str) -> bool {
    ["으로", "로", "에", "을", "를", "에서"]
        .iter()
        .any(|suffix| {
            tail.strip_prefix(suffix)
                .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        })
}

fn duplicates(rows: &[MenuItem]) -> HashSet<String> {
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| &row.visibility_key)
        .filter(|key| !key.is_empty() && !seen.insert(*key))
        .cloned()
        .collect()
}

pub(super) fn disambiguate(rows: &mut [MenuItem]) {
    let repeated = duplicates(rows);
    if repeated.is_empty() {
        return;
    }
    for row in &mut *rows {
        if repeated.contains(&row.visibility_key) && !row.settings_label.is_empty() {
            let role = if row.submenu { "menu" } else { "command" };
            row.visibility_key = format!("{}:{role}:{}", row.visibility_key, row.settings_label);
        }
    }
    let duplicates = duplicates(rows);
    for row in rows {
        if duplicates.contains(&row.visibility_key) {
            row.visibility_key.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(path: &str, kind: MenuKind) -> Names {
        Names::new(&Query {
            kind,
            extended: false,
            items: vec![(path.into(), kind)],
        })
    }

    #[test]
    fn titles_use_placeholders_without_changing_the_command_or_persisting_a_path() {
        let first = names(r"C:\private\보고서.txt", MenuKind::File);
        let second = names(r"C:\private\사진.png", MenuKind::File);
        let caption = |label: &str| Hint {
            label: label.into(),
            ..Default::default()
        };
        let source = caption("보고서.zip 만들기");
        let (key, title) = first.describe(&source);
        assert_eq!(title, "{filename}.zip 만들기");
        assert_eq!(
            second.describe(&caption("사진.zip 만들기")),
            (key.clone(), title)
        );
        assert!(!key.contains("보고서"));
        assert_eq!(source.label, "보고서.zip 만들기");
        assert!(source.identity.is_none());
        assert_eq!(
            first.describe(&caption("Copy \"보고서.txt\"")).1,
            "Copy \"{filename}\""
        );
        assert_eq!(
            first.describe(&caption("보고서.txt를 열기")).1,
            "{filename}를 열기"
        );
        assert_eq!(
            first.describe(&caption("보고서\\에 압축 풀기")).1,
            "{filename}\\에 압축 풀기"
        );
        assert_eq!(
            first.describe(&caption(r"Open C:\private\보고서.txt")),
            Default::default()
        );
        assert!(first.template("do\nsomething").is_none());
        let short = names(r"C:\work\a.txt", MenuKind::File);
        assert_eq!(
            short.describe(&caption("Share A.zip")).1,
            "Share {filename}.zip"
        );
        let folder = names(r"C:\work\notes.v1", MenuKind::Folder);
        assert_eq!(
            folder.describe(&caption("Compress notes.v1")).1,
            "Compress {folder}"
        );
        let group = Names::new(&Query {
            kind: MenuKind::Selection,
            extended: false,
            items: vec![
                (r"C:\자료\Résumé.pdf".into(), MenuKind::File),
                (r"C:\자료\원본".into(), MenuKind::Folder),
            ],
        });
        assert_eq!(
            group.describe(&caption("RÉSUMÉ.PDF, 원본 → 자료.zip")).1,
            "{filename}, {folder} → {folder}.zip"
        );
    }

    #[test]
    fn archive_captions_follow_stored_shortcut_targets_and_shared_roots() {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
        let _sta = Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Google Chrome.lnk");
        let target = dir.path().join("chrome.exe");
        std::fs::write(&target, []).unwrap();
        // SAFETY: Test-owned Shell link and paths on an initialized apartment.
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&windows::core::HSTRING::from(target.as_os_str()))
                .unwrap();
            link.cast::<IPersistFile>()
                .unwrap()
                .Save(&windows::core::HSTRING::from(path.as_os_str()), true)
                .unwrap();
        }
        let query = Query {
            kind: MenuKind::File,
            extended: false,
            items: vec![(path, MenuKind::File)],
        };
        let link = Names::new(&query);
        let archive = |name: &str| Hint {
            label: format!("\"{name}.zip\"으로 압축하기"),
            ..Default::default()
        };
        let chrome = archive("chrome");
        assert_eq!(link.describe(&chrome), Default::default());
        assert_eq!(
            link.describe(&Hint {
                label: "Add to \"unknown.7z\"".into(),
                ..Default::default()
            }),
            Default::default()
        );
        link.read_shortcut(&query);
        assert_eq!(
            link.describe(&chrome),
            names("chrome.exe", MenuKind::File).describe(&chrome)
        );
        assert_eq!(link.describe(&chrome).1, "\"{filename}.zip\"으로 압축하기");
        let fixed = archive("새 압축");
        assert_eq!(link.describe(&fixed).1, fixed.label);
        for (path, name) in [
            (r"\\server\amsys", "amsys"),
            (r"\\?\UNC\server\amsys\", "amsys"),
            (
                "agent-plugin.designcenter-runtime",
                "agent-plugin.designcenter-run...",
            ),
            ("한글 폴더 이름이 길 때", "한글 폴더…"),
        ] {
            let folder = names(path, MenuKind::Folder);
            assert_eq!(
                folder.describe(&archive(name)).1,
                "\"{folder}.zip\"으로 압축하기"
            );
            assert_eq!(folder.describe(&archive("unknown...")), Default::default());
        }
        let unidentified = Hint {
            identity: Some(Identity::Classic("archive".into())),
            ..archive("unknown")
        };
        assert_eq!(
            link.describe(&unidentified),
            ("classic:archive".into(), String::new())
        );
    }

    #[test]
    fn a_matching_product_name_keeps_the_same_caption_and_preference() {
        let tool = Hint {
            label: "Open with Code".into(),
            ..Default::default()
        };
        let code = names("Code.txt", MenuKind::File);
        let other = names("Notes.txt", MenuKind::File);
        let (key, label) = code.describe(&tool);
        assert_eq!(key, "classic-command:Open with Code");
        assert!(label.is_empty());
        assert_eq!(other.describe(&tool), (key, tool.label.clone()));
        let archive = Hint {
            label: "Create Code.zip".into(),
            ..tool
        };
        assert_eq!(code.describe(&archive).1, "Create {filename}.zip");
    }

    #[test]
    fn the_classic_alias_of_a_packaged_command_shares_one_preference() {
        let names = names("report.txt", MenuKind::File);
        let verb = "{1c6df0c0-192a-4451-be36-6a59a86a692e}";
        let id = GUID::from_u128(0x1c6df0c0192a4451be366a59a86a692e);
        let describe = |identity| {
            names.describe(&Hint {
                label: "Editor".into(),
                identity: Some(identity),
                ..Default::default()
            })
        };
        assert_eq!(
            describe(Identity::Classic(verb.into())),
            describe(Identity::Packaged(id))
        );
        assert!(
            describe(Identity::Classic(r"C:\private\tool.exe".into()))
                .0
                .is_empty()
        );
    }

    #[test]
    fn visibility_does_not_confuse_similar_verbs_or_duplicate_templates() {
        let names = names("report.txt", MenuKind::File);
        let hint = Hint {
            label: "Compress report".into(),
            ..Default::default()
        };
        let (key, _) = names.describe(&hint);
        let branch = Hint {
            submenu: true,
            ..hint.clone()
        };
        assert_ne!(names.describe(&branch).0, key);
        let classic = Hint {
            identity: Some(Identity::Classic("compress".into())),
            ..hint
        };
        assert_eq!(names.describe(&classic).0, "classic:compress");
        let mut rows = [false, true].map(|provisional| MenuItem {
            visibility_key: key.clone(),
            enabled: true,
            provisional,
            ..Default::default()
        });
        disambiguate(&mut rows);
        assert!(rows.iter().all(|item| item.visibility_key.is_empty()));
        assert!(rows.iter().all(|row| row.enabled));
    }
}
