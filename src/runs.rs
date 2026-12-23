//! Envoi d'une requête et historique de ses exécutions.
use crate::{Key, LiteApp, Sent, look, pretty, size, theme, workspace::history_root};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    history::{self, History},
    model::Kind,
    pipeline,
};
use std::time::{SystemTime, UNIX_EPOCH};

/// Rang de l'historique dans les onglets de la réponse.
pub const TAB: usize = 3;

/// Date locale d'un envoi.
pub fn date(at: u64) -> String {
    let date = jiff::Timestamp::from_millisecond(at as i64).map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()));
    date.map(|d| d.strftime("%d/%m/%Y %H:%M:%S").to_string()).unwrap_or_default()
}

/// Refus d'une action qui retirerait ce dont un envoi en cours a besoin.
pub const BUSY: &str = "Un envoi est en cours : réessaie une fois la réponse reçue.";

impl LiteApp {
    /// Un envoi de cette collection est en cours. Il désigne ses environnements par leur rang.
    pub fn is_busy(&self, book: usize) -> bool {
        self.sending.iter().any(|key| key.book == book)
    }

    /// La requête affichée est en cours d'envoi.
    pub fn is_sending(&self) -> bool {
        self.key().is_some_and(|key| self.sending.contains(&key))
    }

    pub fn history(&self, key: Key) -> Option<History> {
        // L'historique d'un brouillon resterait sur le disque sans requête à laquelle le rattacher.
        if self.is_draft(key) {
            return None;
        }
        let book = &self.books[key.book];
        Some(History::new(&history_root()?, &book.path, &book.collection.nodes[key.node].id))
    }

    /// Lit l'historique de la requête qui vient d'être affichée, et sa dernière réponse si elle n'est plus en mémoire.
    pub fn load_runs(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.reading = Task::ready(());
        self.runs = self.history(key).map(|h| h.entries()).unwrap_or_default();
        if !self.sent.contains_key(&key)
            && let Some(last) = self.runs.first()
        {
            self.show_run(last.at, window, cx);
        }
    }

    /// Affiche un envoi de l'historique de la requête.
    fn show_run(&mut self, at: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, history)) = self.key().and_then(|key| Some((key, self.history(key)?))) else { return };
        let work = cx.background_spawn(async move {
            let (entry, outcome) = history.read(at)?;
            let shown = outcome.response.as_ref().map(|r| pretty(&r.body)).unwrap_or_default();
            anyhow::Ok(Sent { at, outcome, shown: shown.into(), size: entry.size })
        });
        // Un autre choix ou un envoi abandonne cette lecture.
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
        self.response.update(cx, |s, cx| s.set_value(sent.shown.clone(), window, cx));
        self.sent.insert(key, sent);
    }

    fn clear_runs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, history)) = self.key().and_then(|key| Some((key, self.history(key)?))) else { return };
        let detail = "Les réponses conservées pour cette requête seront supprimées.";
        self.ask("Effacer l'historique ?", detail, &["Effacer", "Annuler"], window, cx, move |this, answer, _, cx| {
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
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let (collection, env, client) = (self.collection().clone(), self.books[key.book].env, self.client.clone());
        let history = self.history(key);
        let work = cx.background_spawn(async move {
            let outcome = pipeline::run(&collection, key.node, env, &client);
            let shown = outcome.response.as_ref().map(|r| pretty(&r.body)).unwrap_or_default();
            let method = match &collection.nodes[key.node].kind {
                Kind::Request(r) => r.method.as_str(),
                _ => "",
            };
            let recorded = history.map_or(Ok(at), |h| h.record(at, method, &collection.env_label(env), &outcome));
            (outcome, SharedString::from(shown), recorded, collection)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut outcome, shown, recorded, before) = work.await;
            this.update_in(cx, |this, window, cx| {
                this.sending.remove(&key);
                // Une saisie invalide dans la même collection serait perdue en rechargeant l'éditeur.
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
                    this.message = Some(format!("Envoi absent de l'historique : {e:#}").into());
                    at
                });
                let size = outcome.response.as_ref().map_or(0, |r| r.body.len());
                let failed = outcome.response.is_none();
                let sent = Sent { at, outcome, shown, size };
                if this.key() == Some(key) {
                    // La réponse remplace un ancien envoi encore en cours de lecture.
                    this.reading = Task::ready(());
                    this.response_tab = if failed { 2 } else { 0 };
                    this.show_sent(key, sent, window, cx);
                    this.runs = this.history(key).map(|h| h.entries()).unwrap_or_default();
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
                    None => ("Échec".into(), theme.danger),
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
                "L'historique commence une fois la requête enregistrée.".to_owned()
            }
            true => "Aucun envoi pour l'instant.".to_owned(),
            false => format!("Clique sur un envoi pour revoir sa réponse. Les {} derniers sont conservés.", history::KEPT),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .text_sm()
            .child(
                h_flex().flex_none().justify_between().gap_2().child(div().min_w_0().truncate().text_color(muted).child(note)).when(!empty, |el| {
                    el.child(
                        Button::new("clear-runs").ghost().small().label("Effacer l'historique…")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_runs(window, cx))),
                    )
                }),
            )
            .child(div().id("runs").flex().flex_col().flex_1().min_h_0().gap_1().overflow_y_scroll().children(rows))
    }
}
