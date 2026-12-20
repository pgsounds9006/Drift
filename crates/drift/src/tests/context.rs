use super::*;
use crate::context::resolve;
use drift_core::v1::{
    NoContextReason, ReadCurrentContext, SearchHit, SearchResult, SelectionUnavailableReason,
    WorkContext, context_result::Outcome, context_selection::State, context_target::Kind,
};

fn read(view: &Explorer) -> WorkContext {
    let result = resolve(view.current_context("first", ReadCurrentContext {}));
    let Some(Outcome::Context(context)) = result.outcome else {
        panic!("expected context, got {result:?}");
    };
    context
}

fn selection(context: WorkContext) -> State {
    context.selection.unwrap().state.unwrap()
}

#[gpui_kit::test]
fn capture_is_atomic_and_revision_ignores_sort_and_settings(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(2, "b.txt"), entry(5, "a.txt")]);
    cx.run_until_parked();
    let (snapshot, revision) = cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            let initial = read(view);
            assert_eq!(initial.tab.as_ref().unwrap().window_id, "first");
            let before = initial.revision;
            assert!(matches!(selection(initial), State::Resolved(s) if s.items.is_empty()));
            let listing = view.listings.get_mut(&view.session.active_tab_id).unwrap();
            listing.select(2, false, false);
            let revision = read(view).revision;
            assert!(revision > before);
            let snapshot = view.current_context("first", ReadCurrentContext {});
            view.sort(crate::listing::Column::Name, cx);
            (snapshot, revision)
        })
    });
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        assert_eq!(read(app.view.read(cx)).revision, revision);
        window.press("ctrl-,", cx);
        let view = app.view.read(cx);
        assert_eq!(
            resolve(view.current_context("first", ReadCurrentContext {})).outcome,
            Some(Outcome::NoContext(NoContextReason::Settings.into()))
        );
        window.press("escape", cx);
        app.view.update(cx, |view, _| {
            assert_eq!(read(view).revision, revision);
            let listing = view.listings.get_mut(&view.session.active_tab_id).unwrap();
            listing.select(5, false, false);
            listing.select(2, false, false);
            assert!(read(view).revision > revision);
            view.listings
                .get_mut(&view.session.active_tab_id)
                .unwrap()
                .clear_selection();
        });
    })
    .unwrap();
    let Some(Outcome::Context(old)) = resolve(snapshot).outcome else {
        panic!()
    };
    assert!(matches!(selection(old), State::Resolved(s)
        if s.items == [filesystem::item_target(r"C:\work\b.txt".as_ref(), false)]));
    assert!(app.requests.is_empty() && app.searches.is_empty() && app.opened.is_empty());
}

#[gpui_kit::test]
fn navigation_moves_the_target_before_the_new_selection_is_known(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "previous")]);
    cx.run_until_parked();
    let next = PathBuf::from(r"D:\other");
    let revision = cx
        .update_window(app.window.into(), |_, window, cx| {
            app.view.update(cx, |view, cx| {
                view.listings
                    .get_mut(&view.session.active_tab_id)
                    .unwrap()
                    .select(1, false, false);
                let before = read(view);
                view.dispatch(
                    drift_core::v1::event::Action::Navigate(filesystem::location(&next)),
                    window,
                    cx,
                );
                let pending = read(view);
                assert_eq!(before.tab, pending.tab);
                assert!(pending.revision > before.revision);
                assert!(
                    matches!(&pending.target.as_ref().unwrap().kind, Some(Kind::Folder(folder))
                if folder.path == Some(crate::platform::encode(next.as_os_str())))
                );
                let revision = pending.revision;
                assert_eq!(
                    selection(pending),
                    State::Unavailable(SelectionUnavailableReason::Pending.into())
                );
                revision
            })
        })
        .unwrap();
    scan(&app, vec![entry(1, "different")]);
    cx.run_until_parked();
    cx.update(|cx| {
        let ready = read(app.view.read(cx));
        assert!(ready.revision > revision);
        assert!(matches!(selection(ready), State::Resolved(s) if s.items.is_empty()));
    });
}

#[gpui_kit::test]
fn missing_stale_and_oversized_selections_never_return_partial_items(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(2, "a.txt")]);
    cx.run_until_parked();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            let id = view.session.active_tab_id;
            let unavailable = |view: &Explorer, reason: SelectionUnavailableReason| {
                assert_eq!(selection(read(view)), State::Unavailable(reason.into()));
            };
            view.listings.get_mut(&id).unwrap().selection.ordinals = vec![2, 9];
            unavailable(view, SelectionUnavailableReason::Unresolved);
            view.listings.get_mut(&id).unwrap().selection.ordinals = (0..1025).collect();
            unavailable(view, SelectionUnavailableReason::TooLarge);
            view.listings.get_mut(&id).unwrap().selection.request_id += 1;
            unavailable(view, SelectionUnavailableReason::Stale);
        })
    });
}

#[gpui_kit::test]
fn applied_queries_do_not_inherit_the_origin_or_old_hits(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "notes.md")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        window.input("NOTES", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        let folder = read(app.view.read(cx));
        assert!(matches!(folder.target.unwrap().kind, Some(Kind::Folder(f))
            if f.filter.as_deref() == Some("notes")));
        app.view.update(cx, |view, cx| {
            let before = read(view);
            view.sort(crate::listing::Column::Name, cx);
            assert_eq!(read(view), before);
        });
        window.press("escape", cx);
        window.press("ctrl-p", cx);
        window.render_frame(cx);
        window.input("report", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    let remote = PathBuf::from(r"\\host\share\report.pdf");
    reply
        .try_send(SearchResult {
            query_id: request.query_id,
            total: 1,
            hits: vec![SearchHit {
                path: Some(crate::platform::encode(remote.as_os_str())),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    let previous = cx
        .update_window(app.window.into(), |_, window, cx| {
            let result = read(app.view.read(cx));
            let previous = result.revision;
            assert!(matches!(selection(result), State::Resolved(s)
            if s.items == [filesystem::item_target(&remote, false)]));
            window.input("2", cx);
            previous
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        let next = read(app.view.read(cx));
        assert!(next.revision > previous);
        assert!(
            matches!(next.target.as_ref().unwrap().kind.as_ref(), Some(Kind::Search(s))
            if s.query == "report2" && s.provider == "test-index")
        );
        assert_eq!(
            selection(next),
            State::Unavailable(SelectionUnavailableReason::Pending.into())
        );
        window.press("ctrl-h", cx);
        window.render_frame(cx);
        window.input("work", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let recent = read(app.view.read(cx));
        assert!(matches!(recent.target.unwrap().kind, Some(Kind::Recent(r))
            if r.filter.as_deref() == Some("work")));
    });
    assert!(app.requests.is_empty() && app.searches.is_empty());
}
