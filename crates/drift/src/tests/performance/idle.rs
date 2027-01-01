//! Native idle probe. Run alone in an isolated profile, with the Windows
//! GPU engine counters sampled externally so observation never drives frames.
use super::{Explorer, Host, process_cpu};
use gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, WindowBounds,
    WindowOptions, application, canvas, component::TitleBar, div, px, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

struct Probe {
    view: Entity<Explorer>,
    paints: Rc<Cell<u64>>,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let paints = self.paints.clone();
        div().size_full().child(self.view.clone()).child(
            canvas(|_, _, _| (), move |_, _, _, _| paints.set(paints.get() + 1))
                .absolute()
                .size_full(),
        )
    }
}

#[test]
#[ignore = "native GPUI and Windows GPU counters, run alone with an isolated profile"]
fn native_idle_window() {
    use windows::{
        Win32::{
            Foundation::GENERIC_ALL,
            System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop},
        },
        core::{HSTRING, PCWSTR},
    };
    // The normal frame scheduler suspends hidden windows. Leave this desktop
    // off screen and run the test alone so the OS closes its handle on exit.
    let name = HSTRING::from(format!("DriftPerf-{}", uuid::Uuid::new_v4()));
    // SAFETY: bind this thread before it creates any window or starts GPUI.
    // Never switch the input desktop.
    unsafe {
        let desktop = CreateDesktopW(
            &name,
            PCWSTR::null(),
            None,
            Default::default(),
            GENERIC_ALL.0,
            None,
        )
        .unwrap();
        SetThreadDesktop(desktop).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_owned();
    for i in 0..100 {
        std::fs::File::create_new(folder.join(format!("item-{i}.txt"))).unwrap();
    }
    let paints = Rc::new(Cell::new(0));
    let verified = Rc::new(Cell::new(false));
    let success = verified.clone();
    application()
        .with_assets(crate::icons::AppAssets)
        .run(move |cx| {
            crate::init(cx);
            let counter = paints.clone();
            let options = WindowOptions {
                show: true,
                focus: false,
                window_bounds: Some(WindowBounds::centered(None, size(px(1080.), px(680.)), cx)),
                ..TitleBar::window_options()
            };
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                crate::theme::prepare_window(window, cx);
                crate::platform::attach_window(window, cx);
                let view = cx.new(|cx| {
                    let mut host = Host::system(window, cx);
                    host.shortcuts = None;
                    host.size_cache = None;
                    Explorer::new(vec![folder], host, Default::default(), window, cx)
                });
                crate::platform::redraw_on_change(&view, window, cx);
                cx.new(|_| Probe {
                    view,
                    paints: counter,
                })
            });
            cx.spawn(async move |cx| {
                let Ok((window, probe)) = opened.await else {
                    cx.update(|cx| cx.quit());
                    return;
                };
                let timer = cx.background_executor().clone();
                // Windows may override the first show request when launched
                // by a hidden test runner. Only show our private desktop HWND.
                cx.update_window(window, |_, w, _| {
                    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                    use windows::Win32::{
                        Foundation::HWND,
                        UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow},
                    };
                    let RawWindowHandle::Win32(raw) =
                        HasWindowHandle::window_handle(w).unwrap().as_raw()
                    else {
                        unreachable!()
                    };
                    // SAFETY: GPUI owns this HWND on the current thread.
                    unsafe {
                        let _ = ShowWindow(HWND(raw.hwnd.get() as _), SW_SHOWNOACTIVATE);
                    }
                })
                .unwrap();
                timer.timer(Duration::from_secs(3)).await;
                let visible = cx.update_window(window, |_, w, _| w.is_visible()).unwrap();
                println!("visible={visible} utc={}", chrono::Utc::now());
                let rows = cx.update(|cx| probe.read(cx).view.read(cx).active().rows.len());
                let initial = paints.get();
                println!(
                    "idle_begin pid={} rows={rows} initial_paints={initial}",
                    std::process::id()
                );
                let start = Instant::now();
                let cpu = process_cpu();
                timer.timer(Duration::from_secs(15)).await;
                let used = process_cpu() - cpu;
                let after = paints.get();
                println!(
                    "idle_end elapsed_ms={} paints={} cpu_ms={:.3}",
                    start.elapsed().as_millis(),
                    after - initial,
                    used.as_secs_f64() * 1e3
                );
                // A silent counter is meaningful only if forced redraws register.
                for _ in 0..60 {
                    if cx
                        .update_window(window, |_, window, cx| {
                            probe.read(cx).view.clone().update(cx, |_, cx| cx.notify());
                            window.refresh();
                            crate::platform::redraw_after_delay(window);
                        })
                        .is_err()
                    {
                        break;
                    }
                    timer.timer(Duration::from_millis(50)).await;
                }
                let control = paints.get() - after;
                println!("control_paints={control}");
                success.set(visible && rows == 100 && initial > 0 && control > 0);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(
        verified.get(),
        "native window did not exercise the paint path"
    );
}
