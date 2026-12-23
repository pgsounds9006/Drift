//! The view never waits on name resolution. Cache misses as well as successes,
//! and retry when the user explicitly refreshes the tree.
use super::*;

#[derive(Default)]
pub(super) struct Hints {
    pub(super) dirty: bool,
    labels: HashMap<String, String>,
    worker: Option<Task<()>>,
}

impl FolderTree {
    pub(crate) fn server_hint(&self, host: &str) -> Option<&str> {
        self.hints
            .labels
            .get(host)
            .filter(|label| !label.is_empty())
            .map(String::as_str)
    }

    pub(crate) fn request_hints(&mut self, host: &Host, cx: &mut Context<Explorer>) {
        if self.hide_paths || !self.hints.dirty || self.hints.worker.is_some() {
            return;
        }
        self.hints.dirty = false;
        let hosts: Vec<_> = self
            .roots
            .iter()
            .filter_map(|r| platform::named_server(self.paths.get(&r.id)?))
            .map(str::to_owned)
            .collect();
        self.hints.labels.retain(|h, _| hosts.contains(h));
        let missing: Vec<_> = hosts
            .into_iter()
            .filter(|h| !self.hints.labels.contains_key(h))
            .collect();
        if missing.is_empty() {
            return;
        }
        let Some(rx) = (host.server_hints)(missing) else {
            return;
        };
        self.hints.worker = Some(cx.spawn(async move |view, cx| {
            while let Ok(answer) = rx.recv().await {
                if view
                    .update(cx, |this, cx| {
                        this.tree
                            .hints
                            .labels
                            .insert(answer.host, answer.addresses.join(" · "));
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |this, cx| {
                this.tree.hints.worker = None;
                if this.tree.hints.dirty {
                    cx.notify()
                }
            });
        }));
    }

    pub(crate) fn refresh_hints(&mut self) {
        self.hints.labels.clear();
        self.hints.dirty = true;
    }
}
