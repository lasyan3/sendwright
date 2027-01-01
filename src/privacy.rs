//! Settings of what is kept on disk and what runs, shown in place of the request.
use crate::{LiteApp, runs, theme, workspace::history_root};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::Input,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sendwright::history::History;

const RUNS: [usize; 4] = [5, 20, 50, 100];
const DAYS: [(u64, &str); 5] = [(0, "No limit"), (1, "1 day"), (7, "7 days"), (30, "30 days"), (90, "90 days")];

impl LiteApp {
    fn set_history(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.history = on;
        self.save_prefs(cx);
        if on || !history_root().is_some_and(|root| root.exists()) {
            return;
        }
        let detail = "No new run will be kept. Those already on disk stay there unless you delete them.";
        self.ask("Delete the history already kept?", detail, &["Delete all history", "Keep it"], window, cx, |this, answer, _, cx| {
            if answer == 0 {
                this.delete_all_history(cx);
            }
        });
    }

    fn confirm_delete_all_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let detail = "The runs and responses kept for every request, of all collections, will be deleted. This cannot be undone.";
        self.ask("Delete all history?", detail, &["Delete all history", "Cancel"], window, cx, |this, answer, _, cx| {
            if answer == 0 {
                this.delete_all_history(cx);
            }
        });
    }

    fn delete_all_history(&mut self, cx: &mut Context<Self>) {
        // A response on its way would be written after the deletion.
        if !self.sending.is_empty() {
            self.message = Some(runs::BUSY.into());
        } else if let Some(Err(e)) = history_root().map(|root| History::delete_all(&root)) {
            self.message = Some(format!("{e:#}").into());
        }
        self.list_runs();
        cx.notify();
    }

    fn set_retention(&mut self, runs: usize, days: u64, cx: &mut Context<Self>) {
        (self.prefs.history_runs, self.prefs.history_days) = (runs, days);
        self.save_prefs(cx);
        self.apply_retention();
        cx.notify();
    }

    fn history_settings(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let (kept, days) = (self.prefs.history_runs, self.prefs.history_days);
        let line = |label: &'static str| h_flex().gap_2().child(div().flex_none().w(px(230.)).child(label));
        let view = cx.entity();
        let runs_menu = Button::new("history-runs").small().h(theme::FIELD).label(kept.to_string()).dropdown_caret(true).dropdown_menu(
            move |mut menu, _, _| {
                for choice in RUNS {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(choice.to_string()).checked(choice == kept).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_retention(choice, days, cx));
                    }));
                }
                menu
            },
        );
        let view = cx.entity();
        let age = DAYS.iter().find(|(d, _)| *d == days).map_or_else(|| format!("{days} days"), |(_, label)| (*label).into());
        let age_menu = Button::new("history-days").small().h(theme::FIELD).label(age).dropdown_caret(true).dropdown_menu(
            move |mut menu, _, _| {
                for (choice, label) in DAYS {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(choice == days).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_retention(kept, choice, cx));
                    }));
                }
                menu
            },
        );
        let folder = history_root().map(|root| root.display().to_string()).unwrap_or_default();
        v_flex()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("History"))
            .child(
                Checkbox::new("history-enabled").label("Keep the history of sent requests").checked(self.prefs.history)
                    .on_change(cx.listener(|this, on: &bool, window, cx| this.set_history(*on, window, cx))),
            )
            .child(line("Runs kept for each request").child(runs_menu))
            .child(line("Delete runs older than").child(age_menu))
            .child(div().text_xs().text_color(muted).child("Runs beyond these limits are deleted at once and at each start."))
            .child(div().child("Secrets are masked before a run is written: authorization, cookies, API keys, tokens and passwords."))
            .child(line("Also mask these names").child(div().w(px(320.)).child(theme::field(Input::new(&self.masked).small(), cx))))
            .when(!folder.is_empty(), |el| el.child(div().text_xs().text_color(muted).child(format!("Stored, unencrypted, in {folder}"))))
            .child(
                h_flex().child(
                    Button::new("delete-history").small().h(theme::FIELD).danger().label("Delete all history…")
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_delete_all_history(window, cx))),
                ),
            )
    }

    fn script_settings(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Scripts"))
            .child(
                Checkbox::new("scripts-enabled").label("Run the scripts of the collections").checked(self.prefs.scripts)
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.prefs.scripts = *on;
                        this.save_prefs(cx);
                    })),
            )
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(
                "Scripts can change variables and send requests to any server. Those requests and what the scripts print \
                 are shown in the Console tab of the response.",
            ))
    }

    pub fn privacy_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (history, scripts) = (self.history_settings(cx), self.script_settings(cx));
        let pane = theme::panel(cx)
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("History and security"))
                    .child(
                        Button::new("close-config").ghost().small().icon(IconName::Close).tooltip("Back to the request")
                            .on_click(cx.listener(|this, _, window, cx| this.close_config(window, cx))),
                    ),
            )
            .child(div().id("privacy").flex().flex_col().flex_1().min_h_0().gap_4().overflow_y_scroll().text_sm().child(history).child(scripts));
        div().size_full().p(theme::GAP).child(pane)
    }
}
