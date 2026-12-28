//! Selected previews use their own STA queue. No query is started until a
//! click, and a failed check never transfers the click to another session.
use super::*;
use session::{Dispatch, Target};

pub(super) struct Plan {
    pub(super) place: Invocation,
    pub(super) query: Arc<Query>,
    pub(super) workers: sta::Pool,
    pub(super) catalog: Arc<packaged::Catalog>,
    pub(super) classic: Arc<[scoped::Command]>,
}

#[derive(Clone)]
pub(super) enum Selected {
    Packaged(GUID, Hint),
    Classic(scoped::Command),
}

impl Plan {
    // Pure lookup on the UI thread. Never promote a submenu or a duplicate.
    pub(super) fn select(&self, hint: &Hint, siblings: &[Hint]) -> Option<Selected> {
        if hint.submenu {
            return None;
        }
        if let Some(Identity::Packaged(id)) = hint.identity {
            return prediction::accepts_preview(siblings, hint)
                .then(|| Selected::Packaged(id, hint.clone()));
        }
        let mut candidates = self.classic.iter().filter(|c| c.matches(siblings, hint));
        let command = candidates.next()?;
        candidates
            .next()
            .is_none()
            .then(|| Selected::Classic(command.clone()))
    }

    pub(super) fn submit(&self, selected: Selected, dispatch: Dispatch) -> Result<(), ActionError> {
        let place = self.place;
        let query = self.query.clone();
        let catalog = self.catalog.clone();
        self.workers.submit(move || async move {
            if dispatch.cancelled() {
                return;
            }
            let result = selected.confirm(place.owner(), &query, &catalog);
            match result {
                Ok((session, target)) => session.execute(place, target, dispatch),
                Err(error) => dispatch.finish(|| ActionResult::failed(error)),
            }
        })
    }

    // Exercise the real foreground queue and state checks with no invocation.
    #[cfg(test)]
    pub(super) fn check_only(&self, selected: Selected) -> Result<(), ActionError> {
        let place = self.place;
        let query = self.query.clone();
        let catalog = self.catalog.clone();
        smol::block_on(self.workers.request(move || {
            let (session, target) = selected.confirm(place.owner(), &query, &catalog)?;
            session.resolve(target, false).map(|_| ())
        }))
    }
}

impl Selected {
    pub(super) fn hint(&self) -> &Hint {
        match self {
            Self::Packaged(_, hint) => hint,
            Self::Classic(command) => command.hint(),
        }
    }

    fn confirm(
        self,
        owner: HWND,
        query: &Arc<Query>,
        catalog: &packaged::Catalog,
    ) -> Result<(Session, Target), ActionError> {
        match self {
            Self::Packaged(id, hint) => {
                let slot = catalog.selected(id, query)?;
                Ok((Session::packaged(slot), Target::Predicted(hint)))
            }
            Self::Classic(command) => {
                let (session, index) = command.confirm(owner, query)?;
                Ok((session, Target::Live(index)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "checks applicable package registrations on local samples without invoking commands"]
    fn native_selected_packages() {
        let _sta = Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, "test").unwrap();
        let catalog = Arc::new(packaged::Catalog::default());
        let workers = sta::Pool::new("drift-test-click", 1);
        for (kind, path) in [
            (MenuKind::File, file.as_path()),
            (MenuKind::Folder, dir.path()),
            (MenuKind::Background, dir.path()),
        ] {
            let query = Arc::new(Query {
                kind,
                extended: false,
                items: vec![(path.to_owned(), kind)],
            });
            let plan = Plan {
                query: query.clone(),
                place: Invocation {
                    hwnd: 0,
                    at: POINT::default(),
                },
                workers: workers.clone(),
                catalog: catalog.clone(),
                classic: Arc::default(),
            };
            let mut hints = Vec::new();
            for id in catalog.handlers(&query).unwrap().ids {
                if let Ok(Some(slot)) = packaged::load(id, &query) {
                    hints.push(slot.hint);
                }
            }
            for hint in &hints {
                let Some(selected) = plan.select(hint, &hints) else {
                    continue;
                };
                let start = Instant::now();
                plan.check_only(selected).unwrap();
                eprintln!("{kind:?} package verified={:?}", start.elapsed());
            }
            let missing = Hint {
                identity: Some(Identity::Packaged(GUID::new().unwrap())),
                label: "Removed".into(),
                enabled: true,
                ..Hint::default()
            };
            let removed = plan
                .select(&missing, std::slice::from_ref(&missing))
                .unwrap();
            assert_eq!(plan.check_only(removed), Err(ActionError::ExpiredChoice));
        }
    }
}
