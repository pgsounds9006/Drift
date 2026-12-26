//! Live tokens, their preview identities, and native commands for a single popup.
use super::*;
use std::collections::HashMap;

// Execution resources are scoped to a popup. A choice can never address a
// different popup, and the token is unrelated to any platform command ID.
#[derive(Clone)]
enum Binding {
    Local(ShellAction),
    PreviewOnly,
    Remote {
        target: Target,
        send: async_channel::Sender<Job>,
        icon: Option<Arc<icons::Artwork>>,
    },
}
pub(super) struct Commands {
    pub(super) id: u64,
    path: Option<PathBuf>,
    names: visibility::Names,
    bindings: Mutex<Vec<Binding>>,
}

impl Commands {
    pub(super) fn new(id: u64, query: &Query) -> Self {
        Self {
            id,
            path: query.single_path().map(Path::to_owned),
            names: visibility::Names::new(query),
            bindings: Mutex::default(),
        }
    }

    fn register(&self, binding: Binding) -> MenuChoice {
        let mut bindings = self.bindings.lock().unwrap();
        bindings.push(binding);
        MenuChoice {
            request_id: self.id,
            token: bindings.len() as u64,
        }
    }

    fn binding(&self, choice: MenuChoice) -> Option<Binding> {
        if choice.request_id != self.id {
            return None;
        }
        let index = usize::try_from(choice.token.checked_sub(1)?).ok()?;
        self.bindings.lock().unwrap().get(index).cloned()
    }

    pub(super) fn local(&self, locale: Locale, action: ShellAction) -> MenuItem {
        let (label, symbol) = match action {
            ShellAction::OpenWith => (text::MENU_OPEN_WITH, MenuSymbol::OpenWith),
            ShellAction::Properties => (text::MENU_PROPERTIES, MenuSymbol::Properties),
            ShellAction::Open => (text::MENU_OPEN, MenuSymbol::Unspecified),
        };
        MenuItem {
            icon: Some(menu_item::Icon::Symbol(symbol.into())),
            choice: Some(self.register(Binding::Local(action))),
            visibility_key: label.id().into(),
            label: locale.text(label).into(),
            enabled: true,
            ..Default::default()
        }
    }

    pub(super) fn item(
        &self,
        hint: &Hint,
        index: Option<usize>,
        send: &async_channel::Sender<Job>,
    ) -> MenuItem {
        self.row(hint, index, false, send)
    }

    fn row(
        &self,
        hint: &Hint,
        index: Option<usize>,
        ambiguous: bool,
        send: &async_channel::Sender<Job>,
    ) -> MenuItem {
        let preview_only =
            index.is_none() && (ambiguous || (hint.identity.is_none() && !hint.submenu));
        let binding = if preview_only {
            Binding::PreviewOnly
        } else {
            Binding::Remote {
                target: index.map_or_else(|| Target::Predicted(hint.clone()), Target::Live),
                send: send.clone(),
                icon: hint.icon.clone(),
            }
        };
        let choice = self.register(binding);
        let (visibility_key, settings_label) = self.names.describe(hint);
        MenuItem {
            choice: Some(choice),
            preview_slot: if preview_only && hint.enabled && !hint.submenu {
                choice.token
            } else {
                0
            },
            icon: hint.icon.as_ref().and_then(|icon| icon.preview()),
            label: hint.label.clone(),
            enabled: hint.enabled && !preview_only,
            visibility_key,
            settings_label,
            checked: hint.checked,
            submenu: hint.submenu,
            separator_before: hint.separator,
            provisional: index.is_none(),
        }
    }

    pub(super) fn rows(
        &self,
        hints: &[Hint],
        offset: Option<usize>,
        send: &async_channel::Sender<Job>,
    ) -> Vec<MenuItem> {
        let mut rows: Vec<_> = hints
            .iter()
            .enumerate()
            .map(|(i, hint)| {
                let ambiguous = offset.is_none()
                    && hints
                        .iter()
                        .filter(|other| {
                            if hint.identity.is_some() {
                                other.identity == hint.identity
                            } else {
                                other.submenu && other.label == hint.label
                            }
                        })
                        .count()
                        > 1;
                let mut item = self.row(hint, offset.map(|n| n + i), ambiguous, send);
                item.separator_before = i != 0 && (hint.separator || hints[i - 1].after);
                item
            })
            .collect();
        visibility::disambiguate(&mut rows);
        rows
    }
}

impl MenuActions for Commands {
    fn icon(&self, choice: MenuChoice) -> Option<MenuBitmap> {
        match self.binding(choice)? {
            Binding::Remote {
                icon: Some(icon), ..
            } => icon.resolve(),
            _ => None,
        }
    }

    fn invoke(&self, choice: MenuChoice) -> Result<OpenReply, ActionError> {
        match self.binding(choice).ok_or(ActionError::ExpiredChoice)? {
            Binding::PreviewOnly => Err(ActionError::Disabled),
            Binding::Local(action) => {
                run_shell(action, self.path.clone().ok_or(ActionError::InvalidInput)?)
            }
            Binding::Remote { target, send, .. } => {
                let (tx, rx) = async_channel::bounded(1);
                send.try_send(Job::Invoke(target, tx))
                    .map_err(|_| ActionError::ExpiredChoice)?;
                Ok(rx)
            }
        }
    }

    fn expand(self: Arc<Self>, choice: MenuChoice) -> async_channel::Receiver<MenuPage> {
        let (tx, rx) = async_channel::bounded(1);
        let failure = match self.binding(choice) {
            Some(Binding::Remote { target, send, .. }) => {
                if send
                    .try_send(Job::Expand(
                        target,
                        Arc::downgrade(&self),
                        send.clone(),
                        tx.clone(),
                    ))
                    .is_ok()
                {
                    return rx;
                }
                ActionError::ExpiredChoice
            }
            Some(Binding::Local(_)) => ActionError::NoSubmenu,
            None | Some(Binding::PreviewOnly) => ActionError::ExpiredChoice,
        };
        let _ = tx.try_send(MenuPage::failed(choice.request_id, failure));
        rx
    }
}
// Hints never retain a target, a native menu, an executable callback or a numeric offset.
// Only an unambiguous stable identity may be rebound to a fresh command.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Identity {
    Packaged(GUID),
    Classic(String),
}

#[derive(Clone, Default)]
pub(super) struct Hint {
    pub(super) label: String,
    pub(super) icon: Option<Arc<icons::Artwork>>,
    pub(super) identity: Option<Identity>,
    pub(super) submenu: bool,
    pub(super) enabled: bool,
    pub(super) checked: bool,
    pub(super) separator: bool,
    pub(super) after: bool,
}

impl Hint {
    // An unchanged preview can keep its original choice. A click still goes
    // through resolve_prediction on this popup's fresh session.
    pub(super) fn unchanged(&self, actual: &Self) -> bool {
        self.separator == actual.separator && self.after == actual.after && self.same_row(actual)
    }

    pub(super) fn same_row(&self, actual: &Self) -> bool {
        self.identity == actual.identity
            && self.label == actual.label
            && self.enabled == actual.enabled
            && self.checked == actual.checked
            && self.submenu == actual.submenu
            && match (self.icon.as_deref(), actual.icon.as_deref()) {
                (None, None) => true,
                (Some(icons::Artwork::Bitmap(a)), Some(icons::Artwork::Bitmap(b))) => a == b,
                (Some(icons::Artwork::Resource(a, _)), Some(icons::Artwork::Resource(b, _))) => {
                    a == b
                }
                _ => false,
            }
    }

    // Some commands include the source file name or a proposed output path.
    // Never show those captions on a different member of the same category.
    pub(super) fn reusable(&self, path: &Path) -> bool {
        let label = self.label.to_lowercase();
        !label.contains(['\\', '/', '"'])
            && ![path.file_name(), path.file_stem()]
                .into_iter()
                .flatten()
                .filter_map(|name| name.to_str())
                .any(|name| !name.is_empty() && label.contains(&name.to_lowercase()))
    }
}
#[derive(Clone)]
pub(super) enum Target {
    Live(usize),
    Predicted(Hint),
}

pub(super) enum Job {
    Invoke(Target, async_channel::Sender<ActionResult>),
    Expand(
        Target,
        std::sync::Weak<Commands>,
        async_channel::Sender<Job>,
        async_channel::Sender<MenuPage>,
    ),
}
pub(super) struct Slot {
    pub(super) hint: Hint,
    pub(super) action: Action,
}
pub(super) enum Action {
    Classic {
        menu: HMENU,
        index: u32,
        id: u32,
        child: HMENU,
    },
    Packaged(packaged::Command),
}

fn resolve_prediction<'a>(hints: impl Iterator<Item = &'a Hint>, wanted: &Hint) -> Option<usize> {
    let id = wanted.identity.as_ref()?;
    let mut matches = hints
        .enumerate()
        .filter(|(_, h)| h.identity.as_ref() == Some(id));
    let (i, actual) = matches.next()?;
    (wanted.enabled
        && matches.next().is_none()
        && actual.enabled
        && actual.label == wanted.label
        && actual.submenu == wanted.submenu
        && actual.checked == wanted.checked)
        .then_some(i)
}

pub(super) struct Session {
    pub(super) failure: Option<ActionError>,
    expanded: HashMap<usize, MenuPage>,
    classic: Option<Classic>,
    slots: Vec<Slot>,
    roots: usize,
}

impl Session {
    pub(super) fn classic(owner: HWND, request: &Query) -> windows::core::Result<Self> {
        let flags = if request.extended {
            CMF_EXTENDEDVERBS
        } else {
            CMF_NORMAL
        };
        let classic = Classic::new(owner, request, flags)?;
        let Collected { slots, failure } = classic.roots();
        Ok(Self {
            failure,
            expanded: HashMap::new(),
            classic: Some(classic),
            roots: slots.len(),
            slots,
        })
    }

    pub(super) fn packaged(slot: Slot) -> Self {
        Self {
            failure: None,
            classic: None,
            slots: vec![slot],
            roots: 1,
            expanded: HashMap::new(),
        }
    }

    pub(super) fn hints(&self) -> Vec<Hint> {
        self.slots[..self.roots]
            .iter()
            .map(|s| s.hint.clone())
            .collect()
    }

    pub(super) async fn serve(mut self, place: Invocation, receive: async_channel::Receiver<Job>) {
        while let Ok(job) = receive.recv().await {
            match job {
                Job::Invoke(target, reply) => {
                    let result = self
                        .resolve(target, false)
                        .map(|i| self.invoke(place.owner(), place.at, i))
                        .unwrap_or_else(ActionResult::failed);
                    let _ = reply.try_send(result);
                    break;
                }
                Job::Expand(target, actions, send, reply) => {
                    if !reply.is_closed()
                        && let Some(actions) = actions.upgrade()
                    {
                        let result = self
                            .resolve(target, true)
                            .and_then(|i| self.expand(i, &actions, &send))
                            .unwrap_or_else(|e| MenuPage::failed(actions.id, e));
                        let _ = reply.try_send(result);
                    }
                }
            }
        }
    }

    fn resolve(&self, target: Target, expanding: bool) -> Result<usize, ActionError> {
        let index = match target {
            Target::Live(i) => Some(i),
            Target::Predicted(_) if self.failure.is_some() => None,
            // A caption can locate a submenu for inspection only. Children
            // receive fresh live choices. Never dispatch a leaf by caption.
            Target::Predicted(hint) if expanding && hint.submenu && hint.identity.is_none() => {
                let mut matches = self.slots[..self.roots]
                    .iter()
                    .enumerate()
                    .filter(|(_, slot)| slot.hint.submenu && slot.hint.label == hint.label);
                matches.next().and_then(|(i, slot)| {
                    (hint.enabled && matches.next().is_none() && slot.hint.checked == hint.checked)
                        .then_some(i)
                })
            }
            Target::Predicted(hint) => {
                resolve_prediction(self.slots[..self.roots].iter().map(|s| &s.hint), &hint)
            }
        }
        .ok_or(ActionError::ExpiredChoice)?;
        let slot = self.slots.get(index).ok_or(ActionError::ExpiredChoice)?;
        if !slot.hint.enabled {
            return Err(ActionError::Disabled);
        }
        if let Action::Classic {
            menu,
            index,
            id,
            child,
        } = slot.action
        {
            let item = classic::item_info(menu, index).ok_or(ActionError::ExpiredChoice)?;
            if item.fType.contains(MFT_SEPARATOR)
                || item.fState.0 & MFS_DISABLED.0 != 0
                || item.wID != id
                || item.hSubMenu != child
            {
                return Err(ActionError::ExpiredChoice);
            }
        }
        Ok(index)
    }

    fn expand(
        &mut self,
        i: usize,
        actions: &Commands,
        send: &async_channel::Sender<Job>,
    ) -> Result<MenuPage, ActionError> {
        if !self.slots[i].hint.submenu {
            return Err(ActionError::NoSubmenu);
        }
        if let Some(page) = self.expanded.get(&i) {
            return Ok(page.clone());
        }
        let Collected {
            slots: children,
            failure,
        } = match &self.slots[i].action {
            Action::Packaged(command) => command.children(),
            Action::Classic { index, child, .. } => {
                self.classic.as_ref().unwrap().expand(*index, *child)
            }
        };
        let hints: Vec<_> = children.iter().map(|item| item.hint.clone()).collect();
        let rows = actions.rows(&hints, Some(self.slots.len()), send);
        let entries = MenuPage::finished(actions.id, rows, failure);
        self.slots.extend(children);
        self.expanded.insert(i, entries.clone());
        Ok(entries)
    }

    fn invoke(&self, owner: HWND, at: POINT, i: usize) -> ActionResult {
        // SAFETY: IsWindow only inspects the borrowed owner handle.
        if self.slots[i].hint.submenu || !unsafe { IsWindow(Some(owner)) }.as_bool() {
            return ActionResult::failed(ActionError::ExpiredChoice);
        }
        action_result(match &self.slots[i].action {
            Action::Packaged(command) => command.invoke(),
            Action::Classic { id, .. } => self.classic.as_ref().unwrap().invoke(owner, at, *id),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_receives_all_items_in_one_array_and_binds_one_group_menu() {
        let _sta = Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut request = MenuRequest {
            request_id: 1,
            kind: MenuKind::Selection.into(),
            ..Default::default()
        };
        for name in ["첫 파일.txt", "second.txt"] {
            let file = dir.path().join(name);
            std::fs::write(&file, []).unwrap();
            request
                .items
                .push(crate::filesystem::item_target(&file, false));
        }
        let query = Query::from_request(&request).unwrap();
        // Query only. No shell command is invoked and the clipboard is untouched.
        assert_eq!(
            unsafe { query.item_array().unwrap().GetCount().unwrap() },
            2
        );
        let single = Query::from_items(&request.items[..1], false).unwrap();
        let folder = dir.path().join("하위 폴더");
        std::fs::create_dir(&folder).unwrap();
        request.items[1] = crate::filesystem::item_target(&folder, true);
        let mixed = Query::from_items(&request.items, false).unwrap();
        for target in [single, query, mixed] {
            Classic::new(HWND::default(), &target, CMF_ITEMMENU).unwrap();
        }
        let nested = dir.path().join("sub");
        std::fs::create_dir(&nested).unwrap();
        let other = nested.join("첫 파일.txt");
        std::fs::write(&other, []).unwrap();
        request.items[1] = crate::filesystem::item_target(&other, false);
        let mixed = Query::from_request(&request).unwrap();
        let items = mixed.item_array().unwrap();
        // SAFETY: query only the count on this thread's live shell array.
        assert_eq!(unsafe { items.GetCount().unwrap() }, 2);
        assert!(mixed.spans_folders());
        request.items[1].path = request.items[0].path.take();
        assert!(Query::from_request(&request).is_err());

        // Different servers are valid command data, with no implicit common folder.
        for (item, path) in request.items.iter_mut().zip([r"\\host\A", r"\\other\B"]) {
            *item = crate::filesystem::item_target(Path::new(path), true);
        }
        let mixed = Query::from_request(&request).unwrap();
        assert!(mixed.single_path().is_none());
        assert_eq!(mixed.items[1].0, Path::new(r"\\other\B"));
    }

    #[test]
    fn stale_choices_fail_before_dispatch_for_both_operations() {
        let actions = Arc::new(commands(2));
        let mut choice = actions.register(Binding::Local(ShellAction::Properties));
        choice.request_id = 1;
        assert_eq!(
            actions.invoke(choice).unwrap_err(),
            ActionError::ExpiredChoice
        );
        assert_eq!(
            actions.expand(choice).recv_blocking().unwrap(),
            MenuPage::failed(1, ActionError::ExpiredChoice),
        );
    }

    fn commands(id: u64) -> Commands {
        Commands::new(
            id,
            &Query {
                kind: MenuKind::File,
                extended: false,
                items: vec![(r"C:\work\sample.txt".into(), MenuKind::File)],
            },
        )
    }

    fn hint() -> Hint {
        Hint {
            label: "선택한 명령".into(),
            icon: None,
            identity: Some(Identity::Classic("example".into())),
            submenu: false,
            enabled: true,
            checked: false,
            separator: false,
            after: false,
        }
    }

    #[test]
    fn preview_matches_a_unique_enabled_command_not_a_previous_offset() {
        let cached = hint();
        let other = Hint {
            identity: Some(Identity::Classic("other".into())),
            ..hint()
        };
        assert_eq!(
            resolve_prediction([&other, &cached].into_iter(), &cached),
            Some(1)
        );
        assert_eq!(
            resolve_prediction([&cached, &cached].into_iter(), &cached),
            None
        );
        for stale in [
            other,
            Hint {
                label: "다른 명령".into(),
                ..hint()
            },
            Hint {
                checked: true,
                ..hint()
            },
            Hint {
                enabled: false,
                ..hint()
            },
            Hint {
                identity: None,
                ..hint()
            },
        ] {
            assert_eq!(resolve_prediction([&stale].into_iter(), &cached), None);
        }
        let name = Hint {
            label: "검토.zip 만들기".into(),
            ..hint()
        };
        assert!(!name.reusable(Path::new(r"C:\자료\검토.txt")));
        assert_eq!(caption("기획 && 검토(&N)\tAlt+N"), "기획 & 검토");
    }

    #[test]
    fn queued_click_survives_popup_close_and_only_resolves_a_verified_live_verb() {
        let commands = commands(9);
        let (send, jobs) = async_channel::unbounded();
        let original = hint();
        let choice = commands.item(&original, None, &send).choice.unwrap();
        let reply = commands.invoke(choice).unwrap();
        drop(commands);
        drop(send);
        let Job::Invoke(Target::Predicted(wanted), finish) = jobs.try_recv().unwrap() else {
            panic!("preview must queue a prediction");
        };
        assert!(jobs.is_empty() && reply.is_empty());
        let other = Hint {
            identity: Some(Identity::Classic("different".into())),
            ..hint()
        };
        assert_eq!(
            resolve_prediction([&other, &original].into_iter(), &wanted),
            Some(1)
        );
        assert_eq!(resolve_prediction([&other].into_iter(), &wanted), None);
        finish
            .try_send(ActionResult::failed(ActionError::ExpiredChoice))
            .unwrap();
        assert_eq!(
            reply.recv_blocking().unwrap().failure(),
            Some(ActionError::ExpiredChoice)
        );
    }

    #[test]
    fn anonymous_submenus_can_be_inspected_but_not_invoked_and_duplicate_verbs_are_locked() {
        let commands = commands(11);
        let (send, _jobs) = async_channel::unbounded();
        let branch = Hint {
            identity: None,
            submenu: true,
            ..hint()
        };
        let rows = commands.rows(&[branch.clone(), hint(), hint()], None, &send);
        assert!(rows[0].enabled);
        assert!(!rows[0].visibility_key.is_empty());
        assert!(rows[1..].iter().all(|row| row.visibility_key.is_empty()));
        assert!(rows[1..].iter().all(|row| !row.enabled));
        assert_eq!(resolve_prediction([&branch].into_iter(), &branch), None);
    }
}
