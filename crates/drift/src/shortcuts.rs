//! Ordered shortcuts belong to this user, not the folders they point to.
use drift_core::v1::{ActionError, Shortcuts};
use std::path::PathBuf;

pub type Store = crate::storage::Store<Shortcuts>;

// XDG is an explicit per-process override on every OS. Never resolve a
// relative setting against the directory the user happened to open.
fn settings_dir(
    override_dir: Option<PathBuf>,
    native: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    override_dir
        .filter(|dir| dir.is_absolute())
        .or_else(native)
        .filter(|base| base.is_absolute())
        .map(|base| base.join("Drift"))
}

impl Store {
    pub fn user_file() -> Option<PathBuf> {
        settings_dir(
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            dirs::config_dir,
        )
        .map(|dir| dir.join("shortcuts.pb"))
    }
    pub fn for_user() -> Option<Self> {
        Self::user_file().map(Self::new)
    }

    pub fn load(&mut self) -> Result<Shortcuts, ActionError> {
        self.read(Shortcuts::valid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform;
    use drift_core::v1::ActionResult;
    use std::fs;
    #[test]
    fn absolute_xdg_overrides_the_system_location() {
        let xdg = PathBuf::from(r"D:\개인 설정");
        assert_eq!(
            settings_dir(Some(xdg.clone()), || panic!(
                "native lookup should be skipped"
            )),
            Some(xdg.join("Drift"))
        );
        let base = PathBuf::from(r"C:\profile");
        for v in [None, Some(PathBuf::new()), Some(PathBuf::from("relative"))] {
            assert_eq!(
                settings_dir(v, || Some(base.clone())),
                Some(base.join("Drift"))
            );
        }
    }
    #[test]
    fn a_stale_writer_cannot_replace_another_windows_shortcuts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shortcuts.pb");
        let mut first = Store::new(path.clone());
        let mut other = Store::new(path.clone());
        let mut a = first.load().unwrap();
        let mut b = other.load().unwrap();
        a.folders.push(platform::encode(r"C:\One".as_ref()));
        b.folders.push(platform::encode(r"C:\Two".as_ref()));

        let save = |store: &mut Store, data| store.save(data).unwrap().recv_blocking().unwrap();
        assert_eq!(save(&mut first, a.clone()), ActionResult::completed());
        assert_eq!(
            save(&mut other, b.clone()).failure(),
            Some(ActionError::Conflict)
        );
        assert_eq!(other.load().unwrap(), a);
        b.folders.extend(a.folders);
        assert_eq!(save(&mut other, b.clone()), ActionResult::completed());
        assert_eq!(
            save(&mut first, Shortcuts::default()).failure(),
            Some(ActionError::Conflict)
        );
        assert_eq!(Store::new(path).load().unwrap(), b);
    }

    #[test]
    fn closing_after_reorder_keeps_the_last_snapshot_and_preserves_bad_data() {
        use prost::Message;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.pb");
        let mut store = Store::new(path.clone());
        assert!(store.load().unwrap().folders.is_empty());
        let mut saved = Shortcuts {
            folders: [r"C:\폴더", r"\\host\자료"]
                .map(|s| platform::encode(s.as_ref()))
                .into(),
            ..Default::default()
        };
        let first = store.save(saved.clone()).unwrap();
        saved.folders.reverse();
        let last = store.save(saved.clone()).unwrap();
        drop(store);
        assert_eq!(first.recv_blocking().unwrap(), ActionResult::completed());
        assert_eq!(last.recv_blocking().unwrap(), ActionResult::completed());
        let mut next = Store::new(path.clone());
        assert_eq!(next.load().unwrap(), saved);
        // Even a valid path stream must not replace an unreadable layout.
        let orphan = Shortcuts {
            folders: saved.folders.clone(),
            layout: vec![
                drift_core::v1::ShortcutNode {
                    id: 1,
                    parent: 2,
                    group: None,
                },
                drift_core::v1::ShortcutNode {
                    id: 2,
                    ..Default::default()
                },
            ],
        }
        .encode_to_vec();
        for bad in [&[0xff][..], &[0x0a, 0x00], &orphan] {
            fs::write(&path, bad).unwrap();
            assert_eq!(next.load(), Err(ActionError::InvalidData));
            assert_eq!(
                next.save(Shortcuts::default()).unwrap_err(),
                ActionError::InvalidData
            );
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
    }
}
