//! Plan the route in pin order. Tabs are identified by native path keys,
//! never by a translated label or by a position in the user's tab strip.
use super::{anchors, platform, shortcut};
use drift_core::v1::{Empty, Shortcut};
use std::collections::HashSet;

include!(concat!(env!("OUT_DIR"), "/drift.onboarding.v1.rs"));
use step::Gesture;

fn route(folder: &Shortcut) -> Vec<Shortcut> {
    let Some(path) = anchors::path(folder) else {
        return vec![];
    };
    let mut route: Vec<_> = platform::ancestors(&path)
        // Start a UNC route at the share. Listing every share on the server
        // would be unnecessary and may require different access rights.
        .filter(|p| platform::server(p).is_none())
        .map(|p| shortcut(&p))
        .collect();
    route.reverse();
    route
}

pub fn import(lesson: Lesson) -> Script {
    let folders = lesson.folders;
    let paths: Vec<_> = folders.iter().map(route).collect();
    let mut steps = Vec::new();
    let mut push = |gesture| {
        steps.push(Step {
            gesture: Some(gesture),
        })
    };
    let mut open = HashSet::new();
    let mut active = None;
    for (i, (target, path)) in folders.iter().zip(&paths).enumerate() {
        if path.is_empty() {
            continue;
        }
        // Demonstrate dragging a tab first. A selected ancestor is itself a
        // useful tab, while a leaf can be dragged straight from its parent.
        let from_tab = i == 0
            || path.len() == 1
            || paths
                .iter()
                .any(|other| other.len() > path.len() && other[path.len() - 1].key == target.key);
        let visit = &path[..path.len() - usize::from(!from_tab)];
        let start = if let Some(index) = visit.iter().rposition(|p| open.contains(&p.key)) {
            let ancestor = &visit[index];
            if active != Some(&ancestor.key) {
                push(Gesture::SwitchTab(ancestor.clone()));
            }
            index
        } else {
            push(Gesture::AddTab(Empty {}));
            push(Gesture::OpenRoot(visit[0].clone()));
            open.insert(visit[0].key.clone());
            0
        };
        for (depth, pair) in visit.windows(2).enumerate().skip(start) {
            let (parent, child) = (&pair[0], &pair[1]);
            // Keep a pinned parent or a branch point that we will revisit.
            let keep = folders[..i].iter().any(|p| p.key == parent.key)
                || paths[i + 1..].iter().any(|other| {
                    other.get(depth).is_some_and(|p| p.key == parent.key)
                        && other.get(depth + 1).is_none_or(|p| p.key != child.key)
                });
            if keep {
                push(Gesture::OpenChildTab(child.clone()));
            } else {
                open.remove(&parent.key);
                push(Gesture::EnterFolder(child.clone()));
            }
            open.insert(child.key.clone());
        }
        active = Some(&visit.last().unwrap().key);
        push(if from_tab {
            Gesture::FromTab(target.clone())
        } else {
            Gesture::FromList(target.clone())
        });
    }
    for _ in 0..open.len() {
        push(Gesture::CloseAddedTab(Empty {}));
    }
    Script { steps }
}
