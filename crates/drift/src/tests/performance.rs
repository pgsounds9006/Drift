//! Opt-in measurements. Real local files and Shell queries, test
//! window, isolated preview cache, no system clipboard or external launches.
mod idle;

use super::*;
use std::time::{Duration, Instant};

pub(crate) fn memory_mib() -> (f64, f64, f64) {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let len = size_of_val(&counters) as u32;
    // SAFETY: the process pseudo-handle stays valid and the extended
    // counters struct is writable through the full requested length.
    unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), len).unwrap();
    }
    let mib = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    (
        mib(counters.PrivateUsage),
        mib(counters.WorkingSetSize),
        mib(counters.PeakWorkingSetSize),
    )
}

fn process_cpu() -> Duration {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the current-process pseudo-handle stays valid and each output
    // points to a separate, writable FILETIME for the duration of this call.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        )
        .unwrap();
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

fn measure_sort(cumulative: bool) {
    use crate::listing::{Rows, append_sorted};
    const COUNT: usize = 100_000;
    let before = memory_mib();
    // A fixed permutation so that every batch interleaves with previous rows.
    // Exclude input generation and the filesystem from the timed interval.
    let mut source = (0..COUNT).map(|i| entry(i as u64, &format!("file-{}.txt", i * 7919 % COUNT)));
    let mut batches = Vec::new();
    let mut limit = if cumulative { 64 } else { COUNT };
    while source.len() != 0 {
        batches.push(source.by_ref().take(limit).collect::<Vec<_>>());
        limit = (limit * 2).min(16384);
    }
    let mut rows = Rows::default();
    let mut processed = 0;
    let n = batches.len();
    let cpu = process_cpu();
    let start = Instant::now();
    for entries in batches {
        // The foreground retains the last published snapshot during the sort.
        let published = rows.clone();
        rows = append_sorted(rows, entries, Default::default()).unwrap();
        processed += rows.len();
        drop(published);
    }
    let wall = start.elapsed();
    let cpu = process_cpu() - cpu;
    let loaded = memory_mib();
    assert_eq!(rows.len(), COUNT);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.label.as_ref(), format!("file-{i}.txt"));
    }
    println!(
        "sort batches={n} processed={processed} wall_ms={:.3} cpu_ms={:.3} private_delta_mib={:.2} peak_ws_delta_mib={:.2}",
        wall.as_secs_f64() * 1e3,
        cpu.as_secs_f64() * 1e3,
        loaded.0 - before.0,
        loaded.2 - before.2
    );
}

#[test]
#[ignore = "release baseline with 100,000 synthetic directory entries"]
fn single_batch_sort() {
    measure_sort(false);
}

#[test]
#[ignore = "release baseline retaining each previous snapshot while the next is sorted"]
fn cumulative_batch_sort() {
    measure_sort(true);
}

#[gpui_kit::test]
#[ignore = "measure private bytes and row lifetime while replacing a large listing"]
fn navigation_reclamation(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "small")]);
    frame(&app, cx);
    let navigate = |cx: &mut TestAppContext, path: &str, entries| {
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |v, cx| v.submit_address(path, w, cx));
        })
        .unwrap();
        cx.run_until_parked();
        scan(&app, entries);
        frame(&app, cx);
    };
    let before = memory_mib().0;
    for pass in 1..=50 {
        navigate(
            cx,
            r"C:\work\large",
            (0..10_000)
                .map(|i| entry(i, &format!("item-{i}.txt")))
                .collect(),
        );
        let samples = cx.update(|cx| {
            let rows = &app.view.read(cx).active().rows;
            assert_eq!(rows.len(), 10_000);
            [0, 5000, 9999].map(|i| Arc::downgrade(&rows[i]))
        });
        let large = memory_mib().0;
        navigate(cx, LOCAL, vec![entry(0, "small")]);
        assert!(samples.iter().all(|weak| weak.upgrade().is_none()));
        if matches!(pass, 1 | 5 | 10 | 25 | 50) {
            println!(
                "navigation pass={pass} before={before:.2} large={large:.2} returned={:.2}",
                memory_mib().0
            );
        }
    }
}

#[gpui_kit::test]
#[ignore = "measure the Windows Shell worker and its LRU with 640 temporary text files"]
fn shell_icon_latency(cx: &mut TestAppContext) {
    use crate::icons::{Scan, SystemIcons};
    // The real Shell worker wakes the test executor from a native thread.
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..640)
        .map(|i| {
            let path = dir.path().join(format!("item-{i}.txt"));
            std::fs::File::create_new(&path).unwrap();
            path
        })
        .collect();
    let app = open(cx, &[dir.path()]);
    let icons = cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            let icons = Rc::new(SystemIcons::start(cx).unwrap());
            view.host.icons = Some(icons.clone());
            icons
        })
    });
    let get = |path: &PathBuf| {
        icons
            .get(path, 1., Scan::Directory(1).probe(false, false))
            .image
    };
    let mut waits = Vec::new();
    let mut hits = Duration::ZERO;
    for page in paths.chunks(40) {
        let mut pending: Vec<_> = page.iter().collect();
        let start = Instant::now();
        for path in page {
            assert!(get(path).is_none());
        }
        while !pending.is_empty() {
            cx.run_until_parked();
            pending.retain(|path| {
                if get(path).is_some() {
                    waits.push(start.elapsed());
                    false
                } else {
                    true
                }
            });
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "missing Shell image"
            );
            std::thread::yield_now();
        }
        let start = Instant::now();
        for path in page {
            assert!(get(path).is_some());
        }
        hits += start.elapsed();
    }
    waits.sort_unstable();
    let (entries, bytes) = icons.cache_usage();
    assert_eq!(waits.len(), paths.len());
    assert_eq!(entries, 512);
    assert!(bytes > 0);
    println!(
        "icons n={} median_us={} p95_us={} max_us={} hit_ns={} cached={entries} pixels_bytes={bytes}",
        waits.len(),
        waits[(waits.len() - 1) / 2].as_micros(),
        waits[waits.len() * 95 / 100 - 1].as_micros(),
        waits.last().unwrap().as_micros(),
        hits.as_nanos() / paths.len() as u128
    );
}

fn frame(app: &Fixture, cx: &mut TestAppContext) {
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| w.render_frame(cx))
        .unwrap();
}

fn measure_folder(
    app: &Fixture,
    cx: &mut TestAppContext,
    size: usize,
    initial: (ListDirectory, async_channel::Sender<Batch>),
) {
    let mut initial = Some(initial);
    for pass in ["first", "refresh"] {
        if pass == "refresh" {
            cx.update_window(app.window.into(), |_, w, cx| w.press("f5", cx))
                .unwrap();
            cx.run_until_parked();
        }
        let (request, output) = initial
            .take()
            .unwrap_or_else(|| app.requests.try_recv().unwrap());
        let started = Instant::now();
        let input = filesystem::scan(request, None).unwrap();
        let mut first = None;
        loop {
            let batch = input.recv_blocking().unwrap().unwrap();
            let complete = batch.complete;
            output.try_send(Ok(batch)).unwrap();
            frame(app, cx);
            let rows = cx.update(|cx| app.view.read(cx).active().rows.len());
            if rows != 0 {
                first.get_or_insert(started.elapsed());
            }
            if complete {
                assert_eq!(rows, size);
                eprintln!(
                    "list {rows} {pass} visible={:?} complete={:?}",
                    first.unwrap(),
                    started.elapsed()
                );
                break;
            }
        }
    }
}

#[gpui_kit::test]
#[ignore = "opt-in cancellation measurement with 100 local files and simulated stalled reads"]
fn cancelled_share_scans(cx: &mut TestAppContext) {
    use std::sync::mpsc;
    const ATTEMPTS: u64 = 32;
    let dir = tempfile::tempdir().unwrap();
    for i in 0..100 {
        std::fs::File::create_new(dir.path().join(format!("item-{i:03}.txt"))).unwrap();
    }
    let remote = PathBuf::from(r"\\test-host\pending");
    let request = |request_id| ListDirectory {
        request_id,
        location: Some(filesystem::location(&remote)),
    };
    // Arm is deliberately never signalled. No real network calls are made.
    let (arm, ready) = async_channel::bounded(1);
    let (errors, cancelled) = mpsc::channel();
    for i in 1..=ATTEMPTS {
        let errors = errors.clone();
        drop(
            filesystem::scan_with(request(i), Some(ready.clone()), move |_, id, _| {
                let _ = errors.send(id);
                Ok(())
            })
            .unwrap(),
        );
    }
    drop(errors);
    drop(ready);
    std::thread::sleep(Duration::from_millis(100));
    let waiting = arm.receiver_count();
    eprintln!("cancelled before registration: {waiting}/{ATTEMPTS} still waiting at 100 ms");
    assert_eq!(
        cancelled.recv_timeout(Duration::from_secs(3)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    drop(arm);

    // Each entered callback represents one synchronous OS call. Hold even
    // cancelled calls until the local list and keyboard checks have finished.
    let (release, block) = async_channel::bounded::<()>(1);
    let (entered, events) = mpsc::channel();
    let mut pending = Vec::new();
    for i in 1..=ATTEMPTS {
        let gate = block.clone();
        let started = entered.clone();
        pending.push(
            filesystem::scan_with(request(i), None, move |_, id, _| {
                started.send(id).unwrap();
                let _ = gate.recv_blocking();
                Ok(())
            })
            .unwrap(),
        );
    }
    drop((entered, block));
    for _ in 0..filesystem::DIRECTORY_LIMIT {
        events.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    let running = filesystem::DIRECTORY_LIMIT
        + std::iter::from_fn(|| events.recv_timeout(Duration::from_millis(100)).ok()).count();
    drop(pending);
    eprintln!("cancelled in read: {running}/{ATTEMPTS} still blocked");
    assert_eq!(running, filesystem::DIRECTORY_LIMIT);
    let app = open(cx, &[remote.as_path(), dir.path()]);
    let (_, stalled) = app.requests.try_recv().unwrap();
    for pass in 0..5 {
        if pass > 0 {
            keys(&app, cx, &["f5"]);
        }
        let initial = app.requests.try_recv().unwrap();
        measure_folder(&app, cx, 100, initial);
        let start = Instant::now();
        keys(&app, cx, &["end"]);
        frame(&app, cx);
        eprintln!("end to frame={:?}", start.elapsed());
        cx.update(|cx| assert!(app.view.read(cx).active().selection.single().is_some()));
    }
    assert!(!stalled.is_closed());
    drop(release);
    assert_eq!(
        events.recv_timeout(Duration::from_secs(3)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[gpui_kit::test]
#[ignore = "creates 100,100 temporary files and reads installed menu extensions"]
fn release_responsiveness(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let small = root.path().join("small");
    let large = root.path().join("large");
    for (path, count) in [(&small, 100), (&large, 100_000)] {
        std::fs::create_dir(path).unwrap();
        for i in 0..count {
            std::fs::File::create_new(path.join(format!("item-{i:06}.txt"))).unwrap();
        }
        eprintln!("prepared {count} files");
    }
    let remote = PathBuf::from(r"\\test-host\pending");
    let app = open(cx, &[&remote, &large, &small]);
    let (_, _stall) = app.requests.try_recv().unwrap();
    let large_request = app.requests.try_recv().unwrap();
    // Select each listing while forwarding the real scanner's batches.
    let small_request = app.requests.try_recv().unwrap();
    let dispatch = |keys: &str, cx: &mut TestAppContext| {
        let start = Instant::now();
        cx.update_window(app.window.into(), |_, w, cx| w.press(keys, cx))
            .unwrap();
        frame(&app, cx);
        eprintln!("key {keys} {:?}", start.elapsed());
    };
    measure_folder(&app, cx, 100, small_request);
    dispatch("ctrl-2", cx);
    measure_folder(&app, cx, 100_000, large_request);
    dispatch("ctrl-3", cx);
    dispatch("ctrl-2", cx);
    dispatch("ctrl-3", cx);
    app.busy_after_ms(cx, 3100);
    dispatch("ctrl-1", cx);
    dispatch("ctrl-3", cx);
    dispatch("end", cx);
    dispatch("ctrl-shift-c", cx);
    assert_eq!(app.copied.borrow().len(), 1);
    dispatch("enter", cx);
    let (_, done) = app.opened.try_recv().unwrap();
    done.try_send(ActionResult::completed()).unwrap();
    let start = Instant::now();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.scroll(
            "entry-area",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(250.))),
            cx,
        );
    })
    .unwrap();
    frame(&app, cx);
    eprintln!("scroll {:?}", start.elapsed());
    dispatch("home", cx);
    measure_menu(&app, cx);
}

#[gpui_kit::test]
#[ignore = "queries installed Explorer extensions for two temporary files"]
fn menu_responsiveness(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let names = ["drift-probe-a.txt", "drift-probe-b.txt"];
    for name in names {
        std::fs::write(root.path().join(name), []).unwrap();
    }
    let app = open(cx, &[root.path()]);
    scan(&app, vec![entry(1, names[0]), entry(2, names[1])]);
    frame(&app, cx);
    measure_menu(&app, cx);
}

fn measure_menu(app: &Fixture, cx: &mut TestAppContext) {
    let [first, second] = cx.update(|cx| {
        let rows = &app.view.read(cx).active().rows;
        [rows[0].ordinal, rows[1].ordinal]
    });
    // Native STA threads may not wake the deterministic test scheduler.
    // Poll their real replies here and deliver them from the test thread.
    let provider = crate::platform::isolated_menu_provider();
    let replies = Rc::new(RefCell::new(Vec::new()));
    let inbox = replies.clone();
    let mut fake = Some(cx.update(|cx| {
        app.view.update(cx, |view, _| {
            std::mem::replace(
                &mut view.host.menu,
                Box::new(move |request, locale| {
                    let mut content = provider(request, locale)?;
                    for section in &mut content.sections {
                        let (tx, rx) = async_channel::unbounded();
                        let native = std::mem::replace(&mut section.additional, rx);
                        inbox.borrow_mut().push((native, tx));
                    }
                    Ok(content)
                }),
            )
        })
    }));
    for (pass, ordinal) in [
        ("first", first),
        ("shared", second),
        ("repeat", first),
        ("stalled", first),
    ] {
        if pass == "stalled" {
            cx.update(|cx| {
                app.view
                    .update(cx, |view, _| view.host.menu = fake.take().unwrap())
            });
        }
        let start = Instant::now();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.right_click(("entry-name", ordinal), cx);
            w.render_frame(cx);
            w.find_by_label(app.view.read(cx).locale.text(text::MENU_OPEN));
        })
        .unwrap();
        let basic = start.elapsed();

        let (preview, _, _) =
            cx.update(|cx| app.view.read(cx).menu.active().unwrap().measurement());
        if pass == "stalled" {
            app.busy_after_ms(cx, 3100);
        }
        let mut visible = (preview > 0).then_some(basic);
        let (rows, failed) = loop {
            replies.borrow_mut().retain(|(rx, tx)| {
                while let Ok(page) = rx.try_recv() {
                    let done = !page.is_pending();
                    tx.try_send(page).unwrap();
                    if done {
                        return false;
                    }
                }
                !rx.is_closed()
            });
            frame(app, cx);
            let (rows, pending, failed) =
                cx.update(|cx| app.view.read(cx).menu.active().unwrap().measurement());
            if rows > 0 {
                visible.get_or_insert(start.elapsed());
            }
            if !pending {
                break (rows, failed);
            }
            if start.elapsed() >= Duration::from_secs(3) {
                app.busy_after_ms(cx, 3100);
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        };
        eprintln!(
            "menu {pass} basic={basic:?} preview={preview} first_extension={visible:?} rows={rows} failed={failed} total={:?}",
            start.elapsed()
        );
        keys(app, cx, &["escape"]);
        replies.borrow_mut().clear();
    }
}
