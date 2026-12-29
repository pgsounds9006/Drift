//! Optional composition around an ordinary Explorer. The live explorer never
//! needs to know who is demonstrating a gesture or how far it has progressed.
mod anchors;
mod disks;
mod lesson;
mod overlay;
mod picker;
mod player;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use drift_core::v1::{ActionError, ActionResult, Shortcut};
use gpui_kit::{prelude::*, *};

use crate::{
    explorer::{Explorer, TabMemory},
    filesystem::Host,
    platform,
    shortcuts::Store,
    tree::shortcut,
};
use player::Player;

pub struct Import;
impl EventEmitter<Import> for Explorer {}

pub enum Entry {
    First(Vec<Shortcut>),
    Upgrade,
    Settings,
}

pub fn startup(folders: &mut Vec<PathBuf>, file: Option<&Path>) -> Option<Entry> {
    if !folders.is_empty() {
        return None;
    }
    let file = file?;
    if file.try_exists().ok()? || file.with_file_name(TabMemory::FILE).try_exists().ok()? {
        return Some(Entry::Upgrade);
    }
    let home = dirs::home_dir().filter(|p| p.is_absolute())?;
    let initial = defaults(&home, dirs::download_dir());
    folders.push(home);
    Some(Entry::First(initial))
}

fn defaults(home: &Path, downloads: Option<PathBuf>) -> Vec<Shortcut> {
    let downloads = downloads
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join("Downloads"));
    let mut folders = vec![shortcut(home)];
    let download = shortcut(&downloads);
    if download.key != folders[0].key {
        folders.push(download);
    }
    folders
}

pub fn attach(
    live: Entity<Explorer>,
    startup: Option<Entry>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Workspace> {
    let workspace = cx.new(|cx| {
        cx.subscribe_in(
            &live,
            window,
            |this: &mut Workspace, _, _: &Import, window, cx| {
                this.choose(Entry::Settings, window, cx);
            },
        )
        .detach();
        let mut shell = Workspace {
            live,
            copy: None,
            picker: None,
            disks: None,
            player: None,
            animation: None,
        };
        if let Some(entry) = startup {
            shell.choose(entry, window, cx);
        }
        cx.observe_global_in::<crate::index::manager::Service>(window, |shell, window, cx| {
            shell.offer_index(window, cx)
        })
        .detach();
        shell.offer_index(window, cx);
        shell
    });
    platform::redraw_on_change(&workspace, window, cx);
    workspace
}

pub struct Workspace {
    live: Entity<Explorer>,
    copy: Option<Entity<Explorer>>,
    picker: Option<picker::Picker>,
    disks: Option<disks::Choice>,
    player: Option<Player>,
    animation: Option<Task<()>>,
}

impl Workspace {
    pub(crate) fn context_entity(&self, cx: &App) -> Option<Entity<Explorer>> {
        self.context_source(cx).map(|_| self.live.clone())
    }

    pub(crate) fn context_source<'a>(&self, cx: &'a App) -> Option<&'a Explorer> {
        if self.copy.is_some()
            || self.picker.is_some()
            || self.player.is_some()
            || self.disks.is_some()
        {
            return None;
        }
        Some(self.live.read(cx))
    }

    fn visible(&self) -> &Entity<Explorer> {
        self.copy.as_ref().unwrap_or(&self.live)
    }

    fn preview(&mut self, first: bool, window: &mut Window, cx: &mut Context<Self>) {
        let live = self.live.read(cx);
        let snapshot = if first {
            Default::default()
        } else {
            live.tree.snapshot()
        };
        // A disposable view has its own focus, tree, requests and scroll
        // handles. No writer or shell commands can escape this view.
        let host = Host {
            analyze: Box::new(|_| Err(drift_core::v1::DirectoryError::UnsupportedLocation)),
            analysis_files: Box::new(|_| async_channel::bounded(1).1),
            size_cache: None,
            watches: None,
            places: live.host.places.clone(),
            icons: live.host.icons.clone(),
            shortcuts: None,
            favorites: || Box::pin(async { Err(ActionError::Unavailable) }),
            pin_favorite: Box::new(|_| Box::pin(async { Err(ActionError::Unavailable) })),
            trash: || Box::pin(async { Err(ActionError::Unavailable) }),
            scan: live.host.scan.clone(),
            child_probe: live.host.child_probe.clone(),
            address_file: live.host.address_file.clone(),
            server_hints: live.host.server_hints,
            search: None,
            copy: Box::new(|_| ActionResult::failed(ActionError::Unavailable)),
            can_paste: || false,
            transfer: Box::new(|_| Err(ActionError::Unavailable)),
            item_command: Box::new(|_| Err(ActionError::Unavailable)),
            open: Box::new(|_| Err(ActionError::Unavailable)),
            terminal: Box::new(|_| Err(ActionError::Unavailable)),
            menu: Box::new(|_, _| Err(ActionError::Unavailable)),
        };
        let source = self.live.clone();
        let copy = cx.new(|cx| {
            let mut view = Explorer::from_snapshot(host, snapshot, window, cx);
            let live = source.read(cx);
            view.settings.values = live.settings.values.clone();
            view.locale = live.locale;
            // Copy only the current presentation. Never rescan every open
            // location (possibly an unavailable network share) during import.
            view.panes = live.panes;
            let origin = if live.tab_has_tree() {
                None
            } else {
                live.new_tab_target()
            };
            view.tabs = live.tabs.preview(origin);
            view.show_page(None, window, cx);
            view
        });
        platform::redraw_on_change(&copy, window, cx);
        self.copy = Some(copy);
    }

    fn animate(&mut self, script: lesson::Script, window: &mut Window, cx: &mut Context<Self>) {
        self.player = Some(Player::new(script));
        cx.notify();
        self.animation = Some(cx.spawn_in(window, async move |shell, cx| {
            let mut last = cx.background_executor().now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let now = cx.background_executor().now();
                let running =
                    shell.update_in(cx, |shell, window, cx| shell.tick(now - last, window, cx));
                last = now;
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, dt: Duration, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let view = self.visible().clone();
        let Some(player) = &mut self.player else {
            return false;
        };
        let running = view.update(cx, |view, cx| {
            let running = player.advance(dt, view, window, cx);
            view.pointer = if running && player.frame.removal.is_none() {
                player.frame.pointer
            } else {
                None
            };
            if !running && !cx.has_active_drag() {
                view.clear_drag();
            }
            cx.notify();
            running
        });
        if !running {
            self.player = None;
            self.copy = None;
            self.live.read(cx).focus.clone().focus(window, cx);
            self.offer_index(window, cx);
        }
        cx.notify();
        running
    }

    fn accelerate(&mut self) {
        if let Some(player) = &mut self.player {
            player.pace.hurry();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let container = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.visible().clone());
        if let Some(choice) = &self.disks {
            return container
                .child(choice.draw(self.live.read(cx), window, cx))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_index(false, window, cx);
                    } else if !this
                        .disks
                        .as_ref()
                        .is_some_and(|choice| choice.focus.contains_focused(window, cx))
                    {
                        cx.stop_propagation();
                    }
                }));
        }
        if let Some(picker) = &self.picker {
            return container
                .child(picker.draw(self.live.read(cx), window, cx))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.dismiss(window, cx);
                    } else if !this
                        .picker
                        .as_ref()
                        .is_some_and(|p| p.focus.contains_focused(window, cx))
                    {
                        cx.stop_propagation();
                    }
                }));
        }
        let Some(player) = &self.player else {
            return container;
        };
        // Keep the physical pointer out of both the explorer's and the menu's
        // hit tests. A press here can only hurry playback, never activate a row.
        let shield = div()
            .absolute()
            .inset_0()
            .occlude()
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.accelerate();
                window.prevent_default();
                cx.stop_propagation();
            }))
            .capture_any_mouse_up(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.accelerate();
                cx.stop_propagation();
            }));
        container
            .capture_key_down(cx.listener(|this, key: &KeyDownEvent, window, cx| {
                cx.stop_propagation();
                if key.keystroke.key == "escape" && this.copy.take().is_some() {
                    this.animation = None;
                    this.player = None;
                    this.live.read(cx).focus.clone().focus(window, cx);
                    cx.notify();
                } else {
                    this.accelerate();
                }
            }))
            .when_some(player.frame.pointer, |root, at| {
                root.child(overlay::draw(&player.frame, at, cx))
            })
            .child(shield)
    }
}
