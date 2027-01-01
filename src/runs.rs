//! Sending a request and the history of its runs.
use crate::{CONSOLE_TAB, Key, LiteApp, PREVIEW_TAB, Sent, look, pretty, size, theme, workspace::history_root};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sendwright::{
    attach::{self, Attachment},
    history::History,
    model::Kind,
    pipeline::{self, Options, Staged},
};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Position of the history among the response tabs.
pub const TAB: usize = 2;

/// Local date of a run.
pub fn date(at: u64) -> String {
    let date = jiff::Timestamp::from_millisecond(at as i64).map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()));
    date.map(|d| d.strftime("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
}

/// Time in milliseconds, which dates the runs.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Line of the question about a file.
fn describe(file: &Attachment) -> String {
    let size = file.size.map_or("network location".to_owned(), |s| size(s as usize));
    format!("{} ({size})", attach::shown(&file.path))
}

/// Refusal of an action that would remove what a request being sent needs.
pub const BUSY: &str = "A request is being sent: try again once the response has arrived.";

impl LiteApp {
    /// A request of this collection is being sent. It refers to its environments by index.
    pub fn is_busy(&self, book: usize) -> bool {
        self.sending.iter().any(|key| key.book == book)
    }

    /// The shown request is being sent.
    pub fn is_sending(&self) -> bool {
        self.key().is_some_and(|key| self.sending.contains(&key))
    }

    pub fn history(&self, key: Key) -> Option<History> {
        // The history of a draft would stay on disk with no request to attach it to.
        if self.is_draft(key) {
            return None;
        }
        let book = &self.books[key.book];
        Some(History::new(&history_root()?, &book.path, &book.collection.nodes[key.node].id))
    }

    /// Deletes the runs that the preferences no longer keep.
    pub fn apply_retention(&mut self) {
        // Unreadable preferences: the retention the user chose is unknown.
        if !self.prefs_readable {
            return;
        }
        if let Some(Err(e)) = history_root().map(|root| History::prune_all(&root, self.prefs.retention(), now())) {
            self.message = Some(format!("{e:#}").into());
        }
        self.list_runs();
    }

    /// Reads the history of the shown request again.
    pub fn list_runs(&mut self) {
        self.runs = self.key().and_then(|key| self.history(key)).map(|h| h.entries()).unwrap_or_default();
    }

    /// Reads the history of the request just shown, and its last response if it is no longer in memory.
    pub fn load_runs(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.reading = Task::ready(());
        let history = self.history(key);
        if self.prefs_readable
            && let Some(Err(e)) = history.as_ref().map(|h| h.prune(self.prefs.retention(), now()))
        {
            self.message = Some(format!("{e:#}").into());
        }
        self.runs = history.map(|h| h.entries()).unwrap_or_default();
        if !self.sent.contains_key(&key)
            && let Some(last) = self.runs.first()
        {
            self.show_run(last.at, window, cx);
        }
    }

    /// Shows a run from the history of the request.
    fn show_run(&mut self, at: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, history)) = self.key().and_then(|key| Some((key, self.history(key)?))) else { return };
        let work = cx.background_spawn(async move {
            let (entry, outcome) = history.read(at)?;
            let shown = outcome.response.as_ref().map(pretty).unwrap_or_default();
            anyhow::Ok(Sent { at, outcome, shown: shown.into(), size: entry.size })
        });
        // Another choice or a new run drops this read.
        self.reading = cx.spawn_in(window, async move |this, cx| {
            let sent = work.await;
            this.update_in(cx, |this, window, cx| {
                match sent {
                    Ok(sent) if this.key() == Some(key) => this.show_sent(key, sent, window, cx),
                    Ok(_) => {}
                    Err(e) => this.message = Some(format!("{e:#}").into()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn show_sent(&mut self, key: Key, sent: Sent, window: &mut Window, cx: &mut Context<Self>) {
        self.sent.insert(key, sent);
        self.show_body(Some(key), window, cx);
    }

    fn clear_runs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, history)) = self.key().and_then(|key| Some((key, self.history(key)?))) else { return };
        let detail = "The responses kept for this request will be deleted.";
        self.ask("Clear the history?", detail, &["Clear", "Cancel"], window, cx, move |this, answer, _, cx| {
            if answer == 0 && !this.sending.contains(&key) {
                if let Err(e) = history.clear() {
                    this.message = Some(format!("{e:#}").into());
                }
                if this.key() == Some(key) {
                    this.runs = history.entries();
                }
                cx.notify();
            }
        });
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.key().filter(|key| !self.sending.contains(key) && self.config.is_none()) else { return };
        if !self.commit(cx) {
            return;
        }
        self.sending.insert(key);
        self.reading = Task::ready(());
        if !self.is_draft(key) {
            self.mark_used(key.node, cx);
        }
        cx.notify();
        let at = now();
        let (collection, env, client) = (self.collection().clone(), self.books[key.book].env, self.client.clone());
        let options = Options { scripts: self.prefs.scripts, ..Default::default() };
        let work = cx.background_spawn(async move { pipeline::prepare(collection, key.node, env, client, options) });
        cx.spawn_in(window, async move |this, cx| {
            let staged = work.await;
            this.update_in(cx, |this, window, cx| this.confirm_files(key, at, staged, window, cx)).ok();
        })
        .detach();
    }

    /// A file chosen in the file dialog is accepted by that very choice.
    pub fn remember_picked(&mut self, path: &Path) {
        if let Ok(path) = std::fs::canonicalize(path) {
            self.picked.insert((self.books[self.current].path.clone(), path));
        }
    }

    /// Asks before sending files of this computer that the user has not accepted for this destination: a collection
    /// coming from elsewhere can name any of them.
    fn confirm_files(&mut self, key: Key, at: u64, staged: Staged, window: &mut Window, cx: &mut Context<Self>) {
        let (collection, to) = (self.books[key.book].path.clone(), staged.destination());
        let mut unknown = vec![];
        let mut accepted = false;
        for file in staged.files() {
            let name = file.path.display().to_string();
            if self.picked.remove(&(collection.clone(), file.path.clone())) {
                self.prefs.allow_file(&collection, &name, &to);
                accepted = true;
            } else if !self.prefs.file_allowed(&collection, &name, &to) {
                unknown.push(file.clone());
            }
        }
        if accepted && self.prefs_readable {
            self.save_prefs(cx);
        }
        if unknown.is_empty() {
            return self.deliver(key, at, staged, None, window, cx);
        }
        // Only one question at a time: dropping this one would leave the request waiting forever.
        if self.asking {
            let reason = "not sent: answer the open question, then send again";
            return self.deliver(key, at, staged, Some(reason), window, cx);
        }
        let message = match unknown.len() {
            1 => "Send this file of your computer?".to_owned(),
            n => format!("Send these {n} files of your computer?"),
        };
        let detail = format!(
            "“{}” sends to {to}:\n\n{}\n\nOnly accept if you expect it.",
            self.node(key).name,
            unknown.iter().map(describe).collect::<Vec<_>>().join("\n")
        );
        self.ask(&message, &detail, &["Send", "Cancel"], window, cx, move |this, answer, window, cx| {
            if answer != 0 {
                return this.deliver(key, at, staged, Some("not sent: sending the file was cancelled"), window, cx);
            }
            for file in &unknown {
                this.prefs.allow_file(&collection, &file.path.display().to_string(), &to);
            }
            if this.prefs_readable {
                this.save_prefs(cx);
            }
            this.deliver(key, at, staged, None, window, cx);
        });
    }

    /// Sends a prepared request, or gives up for `refused`, then shows and records the run.
    fn deliver(
        &mut self,
        key: Key,
        at: u64,
        staged: Staged,
        refused: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let env = self.books[key.book].env;
        let history = self.history(key).filter(|_| self.prefs.history);
        let (retention, masked) = (self.prefs.retention(), self.prefs.masked.clone());
        let work = cx.background_spawn(async move {
            let method = match &staged.collection().nodes[key.node].kind {
                Kind::Request(r) => r.method.clone(),
                _ => String::new(),
            };
            let (outcome, collection) = match refused {
                Some(reason) => staged.refuse(reason),
                None => staged.send(),
            };
            let shown = outcome.response.as_ref().map(pretty).unwrap_or_default();
            let recorded = history
                .map_or(Ok(at), |h| h.record(at, &method, &collection.env_label(env), &outcome, retention, &masked));
            (outcome, SharedString::from(shown), recorded, collection)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut outcome, shown, recorded, before) = work.await;
            this.update_in(cx, |this, window, cx| {
                this.sending.remove(&key);
                // An invalid input in the same collection would be lost when reloading the editor.
                if this.sync(cx).is_err() && this.current == key.book {
                    outcome.envs.clear();
                }
                let shown_env = this.collection().envs[this.edited_env].data.clone();
                if outcome.apply(&mut this.books[key.book].collection, &before) {
                    this.touch_book(key.book, cx);
                    if this.collection().envs[this.edited_env].data != shown_env {
                        this.load_env(window, cx);
                    }
                    this.refresh_scope(cx);
                }
                let at = recorded.unwrap_or_else(|e| {
                    this.message = Some(format!("Run missing from the history: {e:#}").into());
                    at
                });
                let size = outcome.response.as_ref().map_or(0, |r| r.body.len());
                let sent = Sent { at, outcome, shown, size };
                if this.key() == Some(key) {
                    // The response replaces an older run still being read.
                    this.reading = Task::ready(());
                    // Someone looking at the preview or the console keeps it for the new response.
                    if !matches!(this.response_tab, PREVIEW_TAB | CONSOLE_TAB) {
                        this.response_tab = 0;
                    }
                    this.show_sent(key, sent, window, cx);
                    this.list_runs();
                } else if this.opened.contains(&key) {
                    this.sent.insert(key, sent);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn runs_tab(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.accent);
        let shown = self.key().and_then(|key| self.sent.get(&key)).map(|s| s.at);
        let rows: Vec<_> = self
            .runs
            .iter()
            .map(|run| {
                let at = run.at;
                let (status, color) = match run.status {
                    Some(status) if status < 400 => (status.to_string(), theme.success),
                    Some(status) => (status.to_string(), theme.danger),
                    None => ("Failed".into(), theme.danger),
                };
                let detail = if run.url.is_empty() { run.error.clone().unwrap_or_default() } else { run.url.clone() };
                h_flex()
                    .id(("run", at as usize))
                    .flex_none()
                    .w_full()
                    .h(px(30.))
                    .px_2()
                    .gap_3()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .map(|el| match shown == Some(at) {
                        true => el.bg(theme::selected(cx)),
                        false => el.hover(move |s| s.bg(hover)),
                    })
                    .child(div().flex_none().w(px(140.)).child(date(at)))
                    .child(look::method_tag(&run.method))
                    .child(div().flex_none().w(px(45.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(status))
                    .child(div().flex_none().w(px(70.)).text_color(muted).child(format!("{} ms", run.elapsed.as_millis())))
                    .child(div().flex_none().w(px(65.)).text_color(muted).child(size(run.size)))
                    .child(div().flex_none().w(px(150.)).truncate().text_color(muted).child(run.env.clone()))
                    .child(div().flex_1().min_w_0().truncate().child(detail))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.is_sending() {
                            this.show_run(at, window, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        let note = match empty {
            true if self.key().is_some_and(|key| self.is_draft(key)) => {
                "The history starts once the request is saved.".to_owned()
            }
            true => "Nothing sent yet.".to_owned(),
            false => format!("Click a run to see its response again. The last {} are kept.", self.prefs.history_runs),
        };
        let note = match self.prefs.history {
            true => note,
            false => "The history is turned off: new runs are not kept.".to_owned(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .text_sm()
            .child(
                h_flex().flex_none().justify_between().gap_2().child(div().min_w_0().truncate().text_color(muted).child(note)).when(!empty, |el| {
                    el.child(
                        Button::new("clear-runs").ghost().small().label("Clear history…")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_runs(window, cx))),
                    )
                }),
            )
            .child(div().id("runs").flex().flex_col().flex_1().min_h_0().gap_1().overflow_y_scroll().children(rows))
    }
}
