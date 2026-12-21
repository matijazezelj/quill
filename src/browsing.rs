use super::{
    Browser, CmdTarget, NamedSession, Pick, PickAction, START_URL, Sessions, Tab, Uuid, session,
};
use serde_json::json;

#[derive(Default)]
pub(super) struct LiveSession {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub previous: Option<u64>,
    pub closed: Vec<String>,
}

impl LiveSession {
    fn snapshot(&self) -> session::Session {
        let mut saved = session::Session::default();
        for (i, tab) in self.tabs.iter().enumerate() {
            if tab.private {
                continue;
            }
            if i <= self.active {
                saved.active = saved.tabs.len();
            }
            saved.tabs.push(session::SavedTab {
                url: tab.pending_url.as_ref().unwrap_or(&tab.url).clone(),
                title: tab.title.clone(),
            });
        }
        if matches!(saved.tabs.as_slice(), [t] if t.url == START_URL) {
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

    pub(super) fn save_session(&mut self) {
        if let Err(e) = self.sessions.save(self.snapshot()) {
            eprintln!("quill: cannot save sessions: {e}");
            if !self.current.tabs.is_empty() {
                self.note("could not save sessions");
            }
        }
    }

    pub(super) fn open_sessions(&mut self) {
        let data = self.snapshot();
        let picks = data
            .sessions
            .into_iter()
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
                    action: PickAction::Session(s.id),
                }
            })
            .collect();
        self.open_pick("session", picks);
    }

    pub(super) fn edit_session(&mut self, edit: SessionEdit) {
        let current = self.sessions.data.active();
        let (prompt, text) = match edit {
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
        self.refresh_chrome();
        self.announce_session();
    }

    pub(super) fn switch_session(&mut self, id: Uuid) {
        if id != self.sessions.data.active {
            self.attach(self.snapshot(), id);
        }
    }

    fn attach(&mut self, mut data: Sessions, id: Uuid) {
        let old = data.active;
        data.previous = Some(old);
        data.active = id;
        // Don't hide the current pages until the switch is durable.
        if let Err(e) = self.sessions.save(data) {
            return self.note(&e);
        }
        let _ = self.current.tabs[self.current.active]
            .webview
            .set_visible(false);
        self.detached.insert(old, std::mem::take(&mut self.current));
        self.notify_session = None;
        if let Some(live) = self.detached.remove(&id) {
            self.current = live;
            self.activate(self.current.active);
        } else {
            self.restore(self.sessions.data.active().session.clone());
            if self.current.tabs.is_empty() {
                self.open_tab(START_URL, false);
            }
        }
        let active = &self.current.tabs[self.current.active];
        if active.blank_ready {
            self.announce_session();
        } else {
            self.notify_session = Some(active.id);
        }
    }

    pub(super) fn announce_session(&mut self) {
        self.notify_session = None;
        let s = self.sessions.data.active();
        self.note(&format!("session · {}", s.name));
    }
}
