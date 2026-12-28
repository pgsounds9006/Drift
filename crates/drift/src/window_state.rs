//! Logical display coordinates only. No native monitor or window handles persist.
use crate::{explorer::Explorer, shortcuts, storage::Store};
use drift_core::v1::WindowPlacement;
use gpui_kit::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};

pub(crate) struct Placement {
    file: Store<WindowPlacement>,
    last: WindowPlacement,
}

fn restored(
    data: &WindowPlacement,
    screens: impl Iterator<Item = (DisplayId, Bounds<Pixels>)>,
) -> Option<(DisplayId, WindowBounds)> {
    if !(540..=65535).contains(&data.width) || !(320..=65535).contains(&data.height) {
        return None;
    }
    let origin = point(px(data.x as f32), px(data.y as f32));
    let desired = size(px(data.width as f32), px(data.height as f32));
    let (id, area) = screens
        .filter(|(_, b)| b.size.width >= px(540.) && b.size.height >= px(320.))
        .filter_map(|(id, display)| {
            let overlap = Bounds::new(origin, desired).intersect(&display);
            (overlap.size.width > px(0.) && overlap.size.height > px(0.)).then_some((
                (f32::from(overlap.size.width) * f32::from(overlap.size.height)) as u64,
                (id, display),
            ))
        })
        .max_by_key(|(pixels, _)| *pixels)?
        .1;
    let width = desired.width.min(area.size.width);
    let height = desired.height.min(area.size.height);
    let rect = Bounds::new(
        point(
            origin.x.clamp(area.left(), area.right() - width),
            origin.y.clamp(area.top(), area.bottom() - height),
        ),
        size(width, height),
    );
    let bounds = if data.maximized {
        WindowBounds::Maximized(rect)
    } else {
        WindowBounds::Windowed(rect)
    };
    Some((id, bounds))
}

impl Placement {
    pub fn load() -> Option<Self> {
        Self::from_store(&shortcuts::Store::for_user()?)
    }

    pub(crate) fn from_store(store: &shortcuts::Store) -> Option<Self> {
        let mut file = store.sibling::<WindowPlacement>("window.pb");
        let last = file.read(|_| true).ok()?;
        Some(Self { file, last })
    }

    pub fn restore(&self, cx: &App) -> Option<(DisplayId, WindowBounds)> {
        restored(
            &self.last,
            cx.displays().iter().map(|d| (d.id(), d.visible_bounds())),
        )
    }

    fn observe(&mut self, window: &Window) {
        let state = window.window_bounds();
        if matches!(state, WindowBounds::Fullscreen(_)) {
            return;
        }
        let rect = state.get_bounds();
        if rect.size.width < px(540.) || rect.size.height < px(320.) || rect.top() <= px(-30000.) {
            return;
        }
        self.last = WindowPlacement {
            x: f32::from(rect.left()).round() as i32,
            y: f32::from(rect.top()).round() as i32,
            width: f32::from(rect.size.width).round() as u32,
            height: f32::from(rect.size.height).round() as u32,
            maximized: matches!(state, WindowBounds::Maximized(_)),
        };
    }
}

impl Explorer {
    pub(crate) fn track_placement(
        &mut self,
        mut placement: Placement,
        window: &mut Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        placement.observe(window);
        self.placement = Some(placement);
        cx.observe_window_bounds(window, |view, window, _| {
            if let Some(placement) = &mut view.placement {
                placement.observe(window);
            }
        })
        .detach();
        // Update now quits before the view is released. Drain the store while
        // quit observers are still running, even if the window remains alive.
        cx.on_app_quit(|view, _| {
            drop(view.placement.take());
            std::future::ready(())
        })
        .detach();
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        if self.last.width != 0 {
            let _ = self.file.save(self.last);
        }
    }
}

#[test]
fn secondary_display_and_saved_bounds_are_restored_together() {
    let primary = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
    let second = Bounds::new(point(px(1920.), px(0.)), size(px(1280.), px(720.)));
    let saved = WindowPlacement {
        x: 2020,
        y: 45,
        width: 764,
        height: 481,
        maximized: false,
    };
    let screens = [(DisplayId::new(1), primary), (DisplayId::new(2), second)];
    let Some((id, WindowBounds::Windowed(bounds))) = restored(&saved, screens.into_iter()) else {
        panic!()
    };
    assert_eq!(id, DisplayId::new(2));
    assert_eq!(
        bounds,
        Bounds::new(point(px(2020.), px(45.)), size(px(764.), px(481.)))
    );
}

#[test]
fn detached_monitors_and_smaller_work_areas_are_safe() {
    let area = Bounds::new(point(px(-1280.), px(0.)), size(px(1280.), px(720.)));
    let mut saved = WindowPlacement {
        x: 3000,
        y: 30,
        width: 1600,
        height: 1024,
        maximized: true,
    };
    let screen = (DisplayId::new(2), area);
    assert!(restored(&saved, std::iter::once(screen)).is_none());
    saved.x = -1120;
    let Some((id, WindowBounds::Maximized(bounds))) = restored(&saved, std::iter::once(screen))
    else {
        panic!()
    };
    assert_eq!(id, screen.0);
    assert_eq!(bounds, area);
}
