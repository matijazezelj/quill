use super::{
    Browser, CmdTarget, Duration, Instant, NamedSession, Pick, PickAction, START_URL, Sessions,
    Tab, TabTarget, Uuid, is_allowed_url, session,
};
use serde_json::json;
#[cfg(target_os = "macos")]
use wry::WebViewExtMacOS;

#[derive(Default)]
pub(super) struct LiveSession {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub previous: Option<u64>,
    pub closed: Vec<String>,
    // A move into an unopened session keeps only the incoming tabs live.
    deferred: session::Session,
}

impl LiveSession {
    pub(super) fn pinned_count(&self) -> usize {
        self.tabs.partition_point(|t| t.pinned)
    }

    fn snapshot(&self) -> session::Session {
        let mut saved = self.deferred.clone();
        let mut pinned = saved.tabs.partition_point(|t| t.pinned);
        for (i, tab) in self.tabs.iter().enumerate() {
            if tab.private {
                continue;
            }
            let index = if tab.pinned {
                pinned += 1;
                pinned - 1
            } else {
                saved.tabs.len()
            };
            if i <= self.active {
                saved.active = index;
            } else if index <= saved.active && !saved.tabs.is_empty() {
                saved.active += 1;
            }
            saved.tabs.insert(
                index,
                session::SavedTab {
                    url: tab.pending_url.as_ref().unwrap_or(&tab.url).clone(),
                    title: tab.title.clone(),
                    pinned: tab.pinned,
                },
            );
        }
        if matches!(saved.tabs.as_slice(), [t] if !t.pinned && t.url == START_URL) {
            saved.tabs.clear();
        }
        saved
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SessionEdit {
    New,
    Rename,
    Color,
    Delete(Uuid),
}

impl Browser {
    pub(super) fn all_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.current
            .tabs
            .iter()
            .chain(self.detached.values().flat_map(|s| &s.tabs))
    }

    pub(super) fn live_tab(&mut self, id: u64) -> Option<&mut Tab> {
        self.current
            .tabs
            .iter_mut()
            .chain(self.detached.values_mut().flat_map(|s| &mut s.tabs))
            .find(|t| t.id == id)
    }

    pub(super) fn can_quit_on_close(&self) -> bool {
        self.sessions.data.sessions.len() == 1 && self.in_flight.borrow().is_empty()
    }

    fn snapshot(&self) -> Sessions {
        let mut data = self.sessions.data.clone();
        for entry in &mut data.sessions {
            if entry.id == data.active {
                entry.session = self.current.snapshot();
            } else if let Some(live) = self.detached.get(&entry.id) {
                entry.session = live.snapshot();
            }
        }
        data
    }

    pub(super) fn autosave(&mut self) {
        self.save_due = None;
        if self.sessions.saving() {
            return self.schedule_save();
        }
        let proxy = self.proxy.clone();
        self.sessions.save_background(self.snapshot(), move || {
            let _ = proxy.send_event(super::UserEvent::SessionSaved);
        });
    }

    pub(super) fn save_session(&mut self) {
        self.save_due = None;
        if let Err(e) = self.sessions.save(self.snapshot()) {
            eprintln!("quill: cannot save sessions: {e}");
            if !self.current.tabs.is_empty() {
                self.note("could not save sessions");
            }
        }
    }

    pub(super) fn open_sessions(&mut self, moving: bool) {
        let tab = self.current.tabs[self.current.active].id;
        let data = self.snapshot();
        if moving && data.sessions.len() == 1 {
            return self.note("create another session with SPC s n");
        }
        let picks = data
            .sessions
            .into_iter()
            .filter(|s| !moving || s.id != data.active)
            .map(|s| {
                let state = if s.id == data.active {
                    "active"
                } else if self.detached.contains_key(&s.id) {
                    "live"
                } else {
                    "saved"
                };
                let count = s.session.tabs.len();
                let unit = if count == 1 { "tab" } else { "tabs" };
                Pick {
                    kind: String::new(),
                    title: s.name,
                    detail: format!("{count} {unit} · {state}"),
                    action: if moving {
                        PickAction::MoveTo(s.id, tab)
                    } else {
                        PickAction::Session(s.id)
                    },
                }
            })
            .collect();
        self.open_pick(if moving { "move to session" } else { "session" }, picks);
    }

    pub(super) fn edit_session(&mut self, edit: SessionEdit) {
        let current = self.sessions.data.active();
        let confirm;
        let (prompt, text) = match edit {
            SessionEdit::Delete(_) => {
                if self.sessions.data.sessions.len() == 1 {
                    return self.note("cannot delete the only session");
                }
                confirm = format!("delete session and close tabs · type {}", current.name);
                (confirm.as_str(), "")
            }
            SessionEdit::New => ("new session", ""),
            SessionEdit::Rename => ("rename session", current.name.as_str()),
            SessionEdit::Color => ("session color (#rrggbb)", current.color.as_str()),
        };
        self.show_cmdline(
            CmdTarget::Session(edit),
            &format!("openCmd({}, {}, [])", json!(prompt), json!(text)),
        );
    }

    pub(super) fn submit_session(&mut self, edit: SessionEdit, text: &str) {
        let mut data = self.snapshot();
        let entry = data
            .sessions
            .iter_mut()
            .find(|s| s.id == data.active)
            .unwrap();
        match edit {
            SessionEdit::Delete(id) => {
                if entry.id != id || text != entry.name || data.sessions.len() <= 1 {
                    return self.note("session deletion cancelled");
                }
                data.sessions.retain(|s| s.id != id);
                let next = data.previous.unwrap_or(data.sessions[0].id);
                return self.attach(data, next);
            }
            SessionEdit::New => {
                let colors = ["#80b5ff", "#64d6ac", "#ffc165", "#fc8c97", "#62d5ed"];
                let color = colors[data.sessions.len() % colors.len()];
                let new = NamedSession::new(text.into(), color.into());
                let id = new.id;
                data.sessions.push(new);
                return self.attach(data, id);
            }
            SessionEdit::Rename => entry.name = text.into(),
            SessionEdit::Color => entry.color = text.into(),
        }
        if let Err(e) = self.sessions.save(data) {
            return self.note(&e);
        }
        self.announce_session();
    }

    pub(super) fn switch_session(&mut self, id: Uuid) {
        if id != self.sessions.data.active {
            self.attach(self.snapshot(), id);
        }
    }

    fn attach(&mut self, mut data: Sessions, id: Uuid) {
        let old = data.active;
        data.previous = data.sessions.iter().any(|s| s.id == old).then_some(old);
        data.active = id;
        // Don't hide the current pages until the switch is durable.
        if let Err(e) = self.sessions.save(data) {
            return self.note(&e);
        }
        self.hide_pip(false);
        let _ = self.current.tabs[self.current.active]
            .webview
            .set_visible(false);
        let previous = std::mem::take(&mut self.current);
        if self.sessions.data.previous.is_some() {
            self.detached.insert(old, previous);
        } else {
            #[cfg(target_os = "macos")]
            for tab in &previous.tabs {
                super::macos::suspend_media(&tab.webview.webview());
            }
            drop(previous);
            #[cfg(target_os = "macos")]
            if !self.all_tabs().any(|t| t.private) {
                self.private_store = None;
            }
        }
        self.restore_deferred(id, None);
        if let Some(live) = self.detached.remove(&id) {
            self.current = live;
            self.activate(self.current.active);
        } else {
            self.restore(self.sessions.data.active().session.clone());
            if self.current.tabs.is_empty() {
                self.open_tab(START_URL, false);
            }
        }
        self.announce_session();
    }

    fn restore_deferred(&mut self, id: Uuid, selected: Option<usize>) -> Option<u64> {
        let live = self.detached.get_mut(&id)?;
        if live.deferred.tabs.is_empty() {
            return None;
        }
        let mut saved = std::mem::take(&mut live.deferred);
        if let Some(index) = selected {
            saved.active = index;
        }
        let mut restored = self.lazy_session(saved);
        let target = restored.tabs.get(restored.active).map(|tab| tab.id);
        let live = self.detached.get_mut(&id).unwrap();
        let active = live.tabs[live.active].id;
        restored.tabs.append(&mut live.tabs);
        restored.tabs.sort_by_key(|t| !t.pinned);
        live.tabs = restored.tabs;
        live.active = live.tabs.iter().position(|t| t.id == active).unwrap();
        target
    }

    fn announce_session(&mut self) {
        self.session_until = Some(Instant::now() + Duration::from_secs(2));
        if !self.strip_shown.get() {
            self.raise(&self.strip);
            let _ = self.strip.set_visible(true);
        }
        self.refresh_chrome();
    }

    pub(super) fn pin_tab(&mut self) {
        let mut tab = self.current.tabs.remove(self.current.active);
        tab.pinned = !tab.pinned;
        let index = self.current.pinned_count();
        self.current.tabs.insert(index, tab);
        self.current.active = index;
        self.refresh_chrome();
    }

    pub(super) fn move_tab(&mut self, delta: isize) {
        let index = self.current.active;
        let next = index.saturating_add_signed(delta);
        let tabs = &mut self.current.tabs;
        if tabs
            .get(next)
            .is_some_and(|t| t.pinned == tabs[index].pinned)
        {
            tabs.swap(index, next);
            self.current.active = next;
            self.refresh_chrome();
        }
    }

    pub(super) fn move_to_session(&mut self, id: Uuid, tab: u64) {
        if self.current.tabs[self.current.active].id != tab || id == self.sessions.data.active {
            return;
        }
        let Some(entry) = self.sessions.data.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        let name = entry.name.clone();
        let was_saved = !self.detached.contains_key(&id);
        if was_saved {
            self.detached.insert(
                id,
                LiveSession {
                    deferred: entry.session.clone(),
                    ..LiveSession::default()
                },
            );
        }
        let destination = self.detached.get_mut(&id).unwrap();
        let source_index = self.current.active;
        let old_active = destination.active;
        let tab = self.current.tabs.remove(source_index);
        let index = if tab.pinned {
            destination.pinned_count()
        } else {
            destination.tabs.len()
        };
        destination.tabs.insert(index, tab);
        destination.active = index;
        self.current.active = source_index.min(self.current.tabs.len().saturating_sub(1));
        if let Err(e) = self.sessions.save(self.snapshot()) {
            let destination = self.detached.get_mut(&id).unwrap();
            destination.active = old_active;
            let tab = destination.tabs.remove(index);
            if was_saved {
                self.detached.remove(&id);
            }
            self.current.tabs.insert(source_index, tab);
            self.current.active = source_index;
            return self.note(&e);
        }
        let _ = self.detached[&id].tabs[index].webview.set_visible(false);
        if self.current.tabs.is_empty() {
            self.open_tab(START_URL, false);
        } else {
            self.activate(self.current.active);
        }
        self.note(&format!("moved tab to {name}"));
    }

    pub(super) fn open_global_tabs(&mut self) {
        let mut picks = Vec::new();
        for entry in &self.sessions.data.sessions {
            let live = if entry.id == self.sessions.data.active {
                Some(&self.current)
            } else {
                self.detached.get(&entry.id)
            };
            let mut add = |title: &str, url: &str, target| {
                picks.push(Pick {
                    kind: "tab".into(),
                    title: format!("{} · {title}", entry.name),
                    detail: url.into(),
                    action: PickAction::GlobalTab(entry.id, target),
                });
            };
            if let Some(live) = live {
                for tab in live.tabs.iter().filter(|t| !t.private) {
                    add(
                        &tab.title,
                        tab.pending_url.as_ref().unwrap_or(&tab.url),
                        TabTarget::Live(tab.id),
                    );
                }
            }
            let saved = live.map_or(&entry.session, |s| &s.deferred);
            for (i, tab) in saved.tabs.iter().enumerate() {
                if is_allowed_url(&tab.url) {
                    add(&tab.title, &tab.url, TabTarget::Saved(i));
                }
            }
        }
        if picks.is_empty() {
            return self.note("no regular tabs");
        }
        self.open_pick("all tabs", picks);
    }

    pub(super) fn focus_global(&mut self, id: Uuid, target: TabTarget) {
        if id == self.sessions.data.active {
            if let TabTarget::Live(tab) = target
                && let Some(i) = self.index_of(tab)
            {
                self.activate(i);
            }
            return;
        }
        let target = match target {
            TabTarget::Saved(index) if self.detached.contains_key(&id) => {
                let Some(tab) = self.restore_deferred(id, Some(index)) else {
                    return;
                };
                TabTarget::Live(tab)
            }
            other => other,
        };
        let mut data = self.snapshot();
        let Some(entry) = data.sessions.iter_mut().find(|s| s.id == id) else {
            return;
        };
        let mut old_active = None;
        match target {
            TabTarget::Saved(index) => entry.session.active = index,
            TabTarget::Live(tab) => {
                let Some(live) = self.detached.get_mut(&id) else {
                    return;
                };
                let Some(index) = live.tabs.iter().position(|t| t.id == tab) else {
                    return;
                };
                old_active = Some(live.active);
                live.active = index;
                entry.session = live.snapshot();
            }
        }
        self.attach(data, id);
        if let Some(previous) = old_active
            && let Some(live) = self.detached.get_mut(&id)
        {
            live.active = previous;
        }
    }
}
