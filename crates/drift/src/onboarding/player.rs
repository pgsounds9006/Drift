use std::{collections::VecDeque, time::Duration};

use drift_core::v1::{Empty, Shortcut, ShortcutEdit, event::Action, shortcut_edit::Operation};
use gpui_kit::{Context, Pixels, Window, point, px};

use super::{
    anchors::{self, Position},
    lesson::{Script, step::Gesture},
    overlay::Removal,
};
use crate::{
    explorer::Explorer,
    feedback::Notice,
    filesystem::{location, path},
    localization::text,
    platform,
    view::DragPreview,
};

#[derive(Default)]
pub(super) struct Frame {
    pub pointer: Option<Position>,
    pub preview: Option<DragPreview>,
    pub removal: Option<Removal>,
    pub pressed: bool,
}

#[derive(Default)]
pub(super) struct Pace {
    pulse: Duration,
}

impl Pace {
    pub fn hurry(&mut self) {
        self.pulse = Duration::from_millis(100);
    }

    fn advance(&mut self, dt: Duration) -> f32 {
        let boosted = self.pulse.min(dt);
        self.pulse = self.pulse.saturating_sub(dt);
        // Cap long frames without extending the pulse in wall time.
        (dt.as_secs_f32() + 6. * boosted.as_secs_f32()).min(0.14)
    }
}

#[test]
fn hurry_lasts_a_tenth_of_a_second_and_does_not_stack() {
    let mut pace = Pace::default();
    let dt = Duration::from_millis(10);
    let normal = pace.advance(dt);
    pace.hurry();
    pace.hurry();
    let fast = pace.advance(dt);
    assert!(fast > normal);
    for _ in 1..10 {
        assert_eq!(pace.advance(dt), fast);
    }
    assert_eq!(pace.advance(dt), normal);
}

pub(super) struct Player {
    steps: VecDeque<Gesture>,
    elapsed: f32,
    waiting: f32,
    start: Option<Position>,
    pickup: Option<Position>,
    drops: usize,
    restore_slot: Option<usize>,
    offset: Pixels,
    added_tabs: Vec<u64>,
    pub pace: Pace,
    pub frame: Frame,
}

fn glide(a: Position, b: Position, progress: f32) -> Position {
    let t = progress.clamp(0., 1.);
    let eased = t * t * (3. - 2. * t);
    a + (b - a) * eased
}

// Align with the entry slot before crossing into the tree.
fn sweep(from: Position, lane: &anchors::Lane, t: f32, show_reorder: bool) -> (Position, bool) {
    let left = from.x < lane.first.x;
    let edge = if left {
        lane.bounds.left() - px(10.)
    } else {
        lane.bounds.right() + px(10.)
    };
    let entry = point(edge, lane.first.y);
    let turn = if left { 0.28 } else { 0.48 };
    let across = turn + 0.32;
    let descend = across + 0.20;
    let pause = descend + (0.46 + lane.rows as f32 * 0.065).min(1.6);
    let last = if show_reorder {
        lane.before_last
    } else {
        lane.end
    };
    let at = if t < turn {
        glide(from, entry, t / turn)
    } else if t < across {
        glide(entry, lane.first, (t - turn) / (across - turn))
    } else if t < pause || !show_reorder {
        glide(lane.first, last, (t - descend) / (pause - descend))
    } else {
        // Let the user see the gap above the last shortcut, then the one below.
        glide(last, lane.end, (t - pause - 0.34) / 0.38)
    };
    let release = pause + if show_reorder { 0.72 } else { 0. } + 0.38;
    (at, t >= release)
}

impl Player {
    pub fn new(script: Script) -> Self {
        Self {
            steps: script.steps.into_iter().filter_map(|s| s.gesture).collect(),
            drops: 0,
            restore_slot: None,
            offset: px(0.),
            added_tabs: Vec::new(),
            elapsed: 0.,
            waiting: 0.,
            pace: Pace::default(),
            start: None,
            pickup: None,
            frame: Frame::default(),
        }
    }

    fn next(&mut self) {
        self.steps.pop_front();
        self.restore_slot = None;
        self.reset_motion();
    }

    fn reset_motion(&mut self) {
        self.elapsed = 0.;
        self.waiting = 0.;
        self.start = self.frame.pointer;
        self.pickup = None;
        self.frame = Frame {
            pointer: self.start,
            ..Default::default()
        };
    }

    fn tab_id(&self, view: &Explorer, target: &Shortcut) -> Option<u64> {
        // A real tab at the same path must never stand in for a demo tab.
        view.tabs.ordered().iter().find_map(|tab| {
            if !self.added_tabs.contains(&tab.id) {
                return None;
            }
            (platform::path_key(&path(tab.location()?)?) == target.key).then_some(tab.id)
        })
    }

    fn navigate(
        &mut self,
        delta: f32,
        dt: Duration,
        view: &mut Explorer,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> bool {
        let Some(step) = self.steps.front() else {
            return false;
        };
        let mut folder = None;
        let active = view.tabs.active_id();
        let mut switch = None;
        let at = match step {
            Gesture::AddTab(_) => view.tab_buttons.add.get(),
            Gesture::CloseAddedTab(_) => {
                if !self.added_tabs.contains(&active) {
                    return false;
                }
                anchors::tab(view, active).and_then(|_| {
                    view.tab_buttons
                        .close
                        .get()
                        .and_then(|(id, at)| (id == active).then_some(at))
                })
            }
            Gesture::SwitchTab(target) => {
                switch = self.tab_id(view, target);
                switch.and_then(|id| anchors::tab(view, id))
            }
            Gesture::OpenRoot(target) => {
                folder = anchors::path(target);
                anchors::shortcut(view, target, cx)
            }
            Gesture::EnterFolder(target) | Gesture::OpenChildTab(target) => {
                folder = anchors::path(target);
                folder.as_ref().and_then(|p| anchors::folder(view, p, true))
            }
            _ => return false,
        };
        let child = matches!(step, Gesture::OpenChildTab(_));
        let double = matches!(step, Gesture::EnterFolder(_));
        let loading = (double || child) && anchors::loading(view);
        if at.is_none() || loading {
            self.waiting += dt.as_secs_f32();
            if self.waiting < if loading { 2.0 } else { 0.5 } {
                return true;
            }
        }
        let Some(at) = at.filter(|_| !loading) else {
            // A share or a hidden ancestor can have no visible row. Resolve
            // its original absolute path without clicking a different entry.
            if let Some(path) = folder {
                if child {
                    view.dispatch(Action::OpenTab(location(&path)), window, cx);
                    self.added_tabs.push(view.tabs.active_id());
                } else {
                    view.open_item(path, true, window, cx);
                }
                self.next();
                return true;
            }
            return false;
        };
        if child {
            view.feedback.hint(text::DEMO_MIDDLE_CLICK);
        }
        let start = self.start.unwrap_or(at + point(px(40.), px(28.)));
        self.elapsed += delta;
        let t = self.elapsed;
        self.frame.pointer = Some(glide(start, at, t / 0.4));
        self.frame.pressed = (0.46..0.58).contains(&t) || (double && (0.68..0.8).contains(&t));
        if (double || child)
            && t >= 0.58
            && self.pickup.is_none()
            && let Some(name) = folder.as_deref().map(platform::folder_name)
            && let Some(ordinal) = view
                .active()
                .rows
                .iter()
                .find(|row| row.directory && row.name.eq_ignore_ascii_case(name))
                .map(|row| row.ordinal)
        {
            view.tabs.active_mut().select(ordinal, false, false);
            self.pickup = Some(at);
        }
        if t < if double { 0.8 } else { 0.58 } {
            return true;
        }
        match step {
            Gesture::AddTab(_) | Gesture::OpenChildTab(_) => {
                if let Some(path) = folder {
                    view.dispatch(Action::OpenTab(location(&path)), window, cx);
                    view.notify(Notice::Message(text::DEMO_MIDDLE_CLICK), cx);
                } else {
                    view.new_tab(window, cx);
                }
                let added = view.tabs.active_id();
                if added == active {
                    return false;
                }
                self.added_tabs.push(added);
            }
            Gesture::SwitchTab(_) => {
                let Some(id) = switch else { return false };
                view.dispatch(Action::ActivateTab(id), window, cx)
            }
            Gesture::CloseAddedTab(_) => {
                self.added_tabs.retain(|&id| id != active);
                view.dispatch(Action::CloseTab(active), window, cx);
            }
            _ => {
                let Some(path) = folder else { return false };
                view.open_item(path, true, window, cx);
            }
        }
        self.next();
        true
    }

    // Rehearse removal only on the disposable explorer. Keep the same pickup
    // step queued so the folder returns to its previous slot.
    fn unpin(
        &mut self,
        target: Shortcut,
        delta: f32,
        view: &mut Explorer,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) {
        // A demo can only remove and restore an unambiguous root slot.
        // An identical path inside a section may even share its visual level.
        let mut matches = view
            .tree
            .shortcut_state()
            .visible()
            .filter(|s| s.key == target.key);
        let Some(occurrence) = matches
            .next()
            .filter(|s| s.parent == 0 && matches.next().is_none())
        else {
            self.next();
            return;
        };
        let occurrence = occurrence.clone();
        drop(matches);
        let Some(origin) = anchors::shortcut(view, &target, cx) else {
            self.waiting += delta;
            if self.waiting >= 1.5 {
                self.next();
            }
            return;
        };
        let start = self.start.unwrap_or(origin + point(px(26.), px(27.)));
        self.elapsed += delta;
        let t = self.elapsed;
        self.frame.pointer = Some(glide(start, origin, t / 0.42));
        self.frame.pressed = (0.42..0.55).contains(&t);
        if t < 0.55 {
            return;
        }

        let menu = self
            .frame
            .removal
            .get_or_insert_with(|| Removal::new(origin, view.locale, window, cx));
        let Some(button) = menu.target() else {
            self.elapsed -= delta;
            self.waiting += delta;
            if self.waiting >= 1.5 {
                self.next();
            }
            return;
        };
        let at = glide(origin, button, (t - 0.60) / 0.34);
        menu.point_at(at, cx);
        self.frame.pointer = Some(at);
        self.frame.pressed = (1.04..1.18).contains(&t);
        if t < 1.18 {
            return;
        }

        self.restore_slot = view
            .tree
            .shortcut_state()
            .children(0)
            .position(|s| s.id == occurrence.id);
        if view
            .edit_shortcut(
                ShortcutEdit {
                    target: Some(occurrence),
                    operation: Some(Operation::Remove(Empty {})),
                    ..Default::default()
                },
                cx,
            )
            .is_some()
        {
            self.reset_motion();
        } else {
            self.next();
        }
    }

    pub fn advance(
        &mut self,
        dt: Duration,
        view: &mut Explorer,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> bool {
        if cx.has_active_drag() {
            return false;
        }
        // Readiness timeouts use wall time, even when gestures accelerate.
        let speed = match self.drops {
            0 => 1.,
            1 => 1.6,
            n => (n as f32 * 1.8).min(12.),
        };
        let delta = (self.pace.advance(dt) * speed).min(0.28);
        let Some(step) = self.steps.front() else {
            self.elapsed += delta;
            return self.elapsed < 0.34;
        };
        let target = match step {
            Gesture::FromTab(s) | Gesture::FromList(s) => s,
            _ => return self.navigate(delta, dt, view, window, cx),
        };
        let Some(path) = anchors::path(target) else {
            self.next();
            return true;
        };
        if view.tree.shortcut_state().pinned(&target.key) {
            self.unpin(target.clone(), delta, view, window, cx);
            return true;
        }
        let from_list = matches!(step, Gesture::FromList(_));
        if self.pickup.is_none() {
            let source = if from_list {
                anchors::folder(view, &path, true)
            } else if view
                .current_path()
                .is_some_and(|p| platform::path_key(&p) == target.key)
            {
                anchors::tab(view, view.tabs.active_id())
            } else {
                None
            };
            let loading = from_list && anchors::loading(view);
            if source.is_none() || loading {
                self.waiting += dt.as_secs_f32();
                if self.waiting < if loading { 2. } else { 0.5 } {
                    return true;
                }
                // No synthetic pickup for an unavailable folder. The original
                // selection was already saved before starting the demo.
                self.next();
                return true;
            }
            if self.drops > 0 {
                self.offset = view.tree.layout.scroll.offset().y;
            }
            self.pickup = source;
            self.waiting = 0.;
        }
        let pickup = self.pickup.unwrap();
        let start = self.start.unwrap_or(pickup + point(px(26.), px(27.)));
        self.elapsed += delta;
        let t = self.elapsed;
        self.frame.pressed = (0.42..0.55).contains(&t);
        self.frame.pointer = Some(glide(start, pickup, t / 0.42));
        if t < 0.55 {
            return true;
        }

        let edit = {
            if view.drag.shortcut().is_none() {
                view.begin_shortcut(target.clone(), cx);
                self.frame.preview.get_or_insert_with(|| {
                    DragPreview::new(view, &path, Position::default(), window.scale_factor())
                });
            }
            if view.drag.shortcut().is_none() {
                self.next();
                return true;
            }
            let gap = self
                .restore_slot
                .unwrap_or_else(|| view.tree.shortcut_count());
            let Some(lane) = anchors::lane(view, gap, self.drops == 0, self.offset) else {
                self.waiting += delta;
                self.elapsed -= delta;
                cx.notify();
                if self.waiting >= 1.5 {
                    return false;
                }
                return true;
            };
            // Always paint one frame at the actual pickup before a fast drag.
            let travel = (t - 0.55 - delta).max(0.);
            let (at, release) = if self.drops >= 2 {
                // Reveal the destination once up front. Crossing another row
                // on the way there must not flash its insertion marker.
                let end = lane.reveal(view, lane.end);
                if travel < 0.7 {
                    self.frame.pointer = Some(glide(pickup, end, travel / 0.7));
                    return true;
                }
                (end, travel >= 1.)
            } else {
                let (at, release) = sweep(pickup, &lane, travel, self.drops == 1 && gap > 0);
                (lane.reveal(view, at), release)
            };
            self.frame.pointer = Some(at);
            view.aim_shortcut(at, cx);
            if !release {
                return true;
            }
            if view
                .drag
                .shortcut()
                .is_none_or(|drag| drag.parent != 0 || drag.gap != Some(gap as u64))
            {
                self.waiting += delta;
                return self.waiting <= 0.5;
            }
            let Some(edit) = view.release_shortcut(at, cx) else {
                return false;
            };
            edit
        };
        if view.edit_shortcut(edit, cx).is_some() {
            self.drops += 1;
        }
        self.next();
        true
    }
}
