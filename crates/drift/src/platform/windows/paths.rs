//! Windows path hierarchy for navigation and display. Resolve lexically,
//! without probing drives, contacting servers or rebuilding names from text.
use std::{
    borrow::Cow,
    ffi::{OsStr, OsString},
    ops::Range,
    path::{Component, Path, PathBuf, Prefix},
};

// Expand a leading variable once, only for typed addresses. A literal
// percent sign elsewhere in a filename never changes its meaning.
pub(crate) fn address_variable(text: &str) -> Option<PathBuf> {
    let (name, tail) = text.strip_prefix('%')?.split_once('%')?;
    if name.is_empty()
        || name.contains(['=', '\\', '/', '\0'])
        || !(tail.is_empty() || tail.starts_with(['\\', '/']))
    {
        return None;
    }
    let mut value = std::env::var_os(name).filter(|v| !v.is_empty())?;
    value.push(tail);
    Some(value.into())
}

pub(crate) fn address_path(base: Option<&Path>, text: &str) -> Option<PathBuf> {
    if let Some(root) = address_drive(text) {
        return Some(root);
    }
    let expanded = address_variable(text);
    let input = expanded.as_deref().unwrap_or_else(|| Path::new(text));
    (base.is_some() || input.has_root()).then(|| resolve(base, input))
}

// A bare drive in the address bar means its root, never its process-local
// working directory. Leave drive-relative paths such as C:notes alone.
pub(crate) fn address_drive(text: &str) -> Option<PathBuf> {
    match text.as_bytes() {
        [letter, b':'] if letter.is_ascii_alphabetic() => Some(PathBuf::from(format!(
            "{}:\\",
            char::from(letter.to_ascii_uppercase())
        ))),
        _ => None,
    }
}

// Drive captions are only for the root itself, never UNC shares or drive-relative paths.
pub fn drive_letter(path: &Path) -> Option<u8> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)
            if parts.next() == Some(Component::RootDir) && parts.next().is_none() =>
        {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

pub fn server(path: &Path) -> Option<&str> {
    let raw = path.to_str()?.trim_end_matches(['\\', '/']);
    let host = raw.strip_prefix(r"\\")?;
    if matches!(host, "" | "." | "..") || host.contains(['\\', '/', ':', '?', '*', '\0']) {
        return None;
    }
    Some(raw)
}

pub fn resolve(base: Option<&Path>, input: &Path) -> PathBuf {
    if let Some(raw) = input.to_str() {
        if raw.starts_with(r"\\") || raw.starts_with("//") {
            // Pasting an extra leading slash must not turn a UNC host into
            // a relative directory on the current drive.
            let tail = raw.trim_start_matches(['\\', '/']);
            if !tail.is_empty() && !tail.starts_with(r"?\") && !tail.starts_with(r".\") {
                let mut network = PathBuf::from(format!(r"\\{}", tail.replace('/', r"\")));
                if let Some(name) = server(&network) {
                    return PathBuf::from(format!("{name}\\"));
                }
                network = std::path::absolute(&network).unwrap_or(network);
                return network;
            }
        }
        if raw == ".."
            && let Some(base) = base
        {
            return parent(base).unwrap_or_else(|| base.to_owned());
        }
    }
    let path = base.map_or_else(|| input.to_owned(), |dir| dir.join(input));
    std::path::absolute(&path).unwrap_or(path)
}

// Keep a server or filesystem root intact when a caption must elide its middle.
pub fn split_root(path: &Path) -> (&Path, &Path) {
    if server(path).is_some() {
        return (path, Path::new(""));
    }
    let root = path.ancestors().last().unwrap_or(path);
    (root, path.strip_prefix(root).unwrap_or(Path::new("")))
}

// These cases are private to the adapter. Windows considers a share a
// filesystem root, while the explorer exposes it as a child of the server.
enum Part<'a> {
    Root,
    Server(&'a str),
    Share { host: &'a OsStr, name: &'a OsStr },
    Child { parent: &'a Path, name: &'a OsStr },
}

fn part(path: &Path) -> Part<'_> {
    if let Some(address) = server(path) {
        return Part::Server(address);
    }
    if let Some(name) = path.file_name()
        && let Some(parent) = path.parent()
    {
        return Part::Child { parent, name };
    }
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::UNC(host, name) = prefix.kind()
        && !name.is_empty()
    {
        return Part::Share { host, name };
    }
    Part::Root
}

pub fn folder_name(path: &Path) -> &OsStr {
    match part(path) {
        Part::Root | Part::Server(_) => path.as_os_str(),
        Part::Share { name, .. } | Part::Child { name, .. } => name,
    }
}

pub(super) fn parent_path(path: &Path) -> Option<Cow<'_, Path>> {
    match part(path) {
        Part::Root | Part::Server(_) => None,
        Part::Child { parent, .. } => Some(Cow::Borrowed(parent)),
        Part::Share { host, .. } => {
            let mut root = OsString::from(r"\\");
            root.push(host);
            root.push(r"\");
            Some(Cow::Owned(root.into()))
        }
    }
}

pub fn parent(path: &Path) -> Option<PathBuf> {
    parent_path(path).map(Cow::into_owned)
}

pub fn ancestors(path: &Path) -> impl Iterator<Item = Cow<'_, Path>> {
    std::iter::successors(Some(Cow::Borrowed(path)), |at| match at {
        Cow::Borrowed(path) => parent_path(path),
        Cow::Owned(path) => parent(path).map(Cow::Owned),
    })
}

// The input reports a UTF-8 caret offset, including the right edge of a
// glyph. Keep the original native destination even for lossy display text.
pub fn address_link(path: &Path, offset: usize) -> Option<(Cow<'_, Path>, Range<usize>)> {
    ancestors(path).skip(1).find_map(|target| {
        let range = match part(&target) {
            Part::Root => 0..target.to_string_lossy().len(),
            Part::Server(address) => 0..address.len(),
            Part::Child { name, .. } | Part::Share { name, .. } => {
                let end = target.to_string_lossy().trim_end_matches(['\\', '/']).len();
                end - name.to_string_lossy().len()..end
            }
        };
        (range.start <= offset && offset <= range.end).then_some((target, range))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_share_round_trip_without_touching_the_network() {
        for input in [r"\\host", r"\\host\", r"\\\host\", "//host/"] {
            let root = resolve(Some(Path::new(r"C:\work")), Path::new(input));
            assert_eq!(root.as_os_str(), OsStr::new(r"\\host\"));
            assert_eq!(server(&root), Some(r"\\host"));
            assert_eq!(parent(&root), None);
            let share = root.join("공유 자료");
            assert_eq!(share.as_os_str(), OsStr::new(r"\\host\공유 자료"));
            assert_eq!(server(&share), None);
            assert_eq!(folder_name(&share), "공유 자료");
            assert_eq!(parent(&share), Some(root));
            assert_eq!(parent(&share.join("도면")), Some(share));
        }
    }

    #[test]
    fn address_links_keep_native_targets_and_exclude_the_current_component() {
        use std::os::windows::ffi::OsStringExt;
        let native = OsString::from_wide(&[0x61, 0xd800, 0x62]);
        let share = Path::new(r"\\사내서버\공유 자료");
        let folder = share.join(&native);
        let path = folder.join("도면");
        let text = path.to_string_lossy();
        for (part, target) in [
            (r"\\사내서버", Path::new(r"\\사내서버\")),
            ("공유 자료", share),
            ("a�b", folder.as_path()),
        ] {
            let (actual, range) = address_link(&path, text.find(part).unwrap()).unwrap();
            assert_eq!(&text[range], part);
            assert_eq!(actual.as_ref(), target);
        }
        assert!(address_link(&path, text.find("도면").unwrap()).is_none());
        assert_eq!(ancestors(share).count(), 2);
        assert_eq!(ancestors(Path::new(r"C:\")).count(), 1);
    }
}
