#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod changes;
mod context;
mod explorer;
mod feedback;
mod filesystem;
mod icons;
pub mod index;
mod lifetime;
mod listing;
mod localization;
mod menu;
#[cfg(feature = "onboarding")]
mod onboarding;
mod places;
#[path = "platform/windows/mod.rs"]
mod platform;
mod recent;
mod search;
mod settings;
mod shortcuts;
mod storage;
mod theme;
mod tree;
mod view;
mod window_state;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use gpui_kit::{component::TitleBar, *};

fn init(cx: &mut App) {
    gpui_kit::init(cx);
    // Typing a query and pressing Enter must leave the pointer available
    // for native launch feedback, even if the mouse hasn't moved.
    cx.set_cursor_hide_mode(CursorHideMode::Never);
    // The base tree binds arrows but leaves confirmation to the application.
    cx.bind_keys([KeyBinding::new(
        "enter",
        base::actions::Confirm { secondary: false },
        Some(base::tree_key_context()),
    )]);
}

fn main() {
    if std::env::args_os().skip(1).eq([drift_launch::RESTORE]) {
        std::process::exit(i32::from(!drift_launch::restore_defaults()));
    }
    let new_tab = std::env::args_os().skip(1).eq([drift_launch::NEW_TAB]);
    let background = std::env::args_os().skip(1).eq([drift_launch::BACKGROUND]);
    let plain = std::env::args_os().len() == 1;
    let starting = (new_tab || plain || background)
        .then(platform::launch::Starting::acquire)
        .flatten();
    if new_tab && std::env::current_exe().is_ok_and(|p| drift_launch::handoff::new_tab(&p)) {
        return;
    }
    if (plain || background) && drift_launch::handoff::resident(plain) {
        return;
    }
    let guard = platform::launch::installation_guard();
    let quick = drift_launch::quick_enabled();
    if background {
        if !quick {
            return;
        }
        // A login launch has no meaningful shell working directory.
        if let Some(home) = dirs::home_dir() {
            let _ = std::env::set_current_dir(home);
        }
    }
    if let Err(error) = localization::load() {
        platform::launch::language_error(&error);
        std::process::exit(1);
    }
    let mut folders = Vec::new();
    let mut address = None;
    for arg in std::env::args_os()
        .skip(1)
        .filter(|arg| !background && !new_tab && !arg.is_empty())
    {
        if let Some(text) = arg
            .to_str()
            .filter(|s| drift_core::InternalUri::has_scheme(platform::address_input(s)))
        {
            address = Some(text.to_owned());
        } else {
            folders.push(PathBuf::from(arg));
        }
    }

    let pending = guard.as_ref().map(|_| settings::update::Pending::default());
    let session = pending.clone();
    application().with_assets(icons::AppAssets).run(move |cx| {
        init(cx);
        index::manager::Service::start(cx);
        if let Some(session) = session {
            session.register(background, cx);
        }
        lifetime::run(
            cx,
            quick,
            starting,
            (!background).then_some((folders, address)),
        );
    });
    drop(guard);
    if let Some(pending) = pending {
        pending.install();
    }
}

fn open_window(folders: Vec<PathBuf>, address: Option<String>, cx: &mut App) -> Task<bool> {
    let explicit_folders = !folders.is_empty();
    #[cfg(feature = "onboarding")]
    let (folders, startup) = if address.is_none() {
        let mut folders = folders;
        let startup = onboarding::startup(&mut folders, shortcuts::Store::user_file().as_deref());
        (folders, startup)
    } else {
        (folders, None)
    };

    let headless = cfg!(all(feature = "driver", debug_assertions))
        && std::env::var("GPUI_KIT_DRIVER").as_deref() == Ok("stdin")
        && std::env::var("GPUI_KIT_DRIVER_FOREGROUND").as_deref() != Ok("1");
    let placement = (!headless).then(window_state::Placement::load).flatten();
    let (display_id, bounds) = placement.as_ref().and_then(|s| s.restore(cx)).unzip();
    let options = WindowOptions {
        show: !headless,
        focus: !headless,
        display_id,
        window_bounds: Some(
            bounds.unwrap_or_else(|| WindowBounds::centered(None, size(px(1080.), px(680.)), cx)),
        ),
        window_min_size: Some(size(px(540.), px(320.))),
        ..TitleBar::window_options()
    };
    let open = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("Drift");
        theme::prepare_window(window, cx);
        platform::attach_window(window, cx);
        let view = cx.new(|cx| {
            let host = filesystem::Host::system(window, cx);
            let recent = recent::Recent::load(host.shortcuts.as_ref());
            let mut view = explorer::Explorer::new(folders, host, recent, window, cx);
            if explicit_folders {
                view.remember_tabs(cx);
            }
            view
        });
        if let Some(placement) = placement {
            view.update(cx, |view, cx| view.track_placement(placement, window, cx));
        }
        lifetime::attach(&view, window, cx);
        if let Some(text) = address {
            view.update(cx, |view, cx| view.submit_address(&text, window, cx));
        }
        platform::redraw_on_change(&view, window, cx);
        platform::redraw_on_change(&view.read(cx).address.input().clone(), window, cx);
        platform::redraw_on_change(&view.read(cx).tree.state.clone(), window, cx);
        #[cfg(feature = "onboarding")]
        let view = onboarding::attach(view, startup, window, cx);
        context::listen(&view, window, cx);
        view
    });
    cx.spawn(async move |cx| {
        if open.await.is_err() {
            return false;
        }
        if !headless {
            cx.update(|cx| cx.activate(true));
        }
        true
    })
}
