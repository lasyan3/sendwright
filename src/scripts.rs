//! Scripts of a collection: the warning when a file brings some, and the view that shows them all.
use crate::{Config, LiteApp, theme};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;

impl LiteApp {
    /// Tells that these collections run code when their requests are sent, if any of them does.
    pub fn warn_about_scripts(&mut self, books: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        let with_scripts: Vec<usize> =
            books.iter().copied().filter(|book| !self.books[*book].collection.all_scripts().is_empty()).collect();
        let Some(&first) = with_scripts.first() else { return };
        let names: Vec<String> = with_scripts.iter().map(|book| format!("“{}”", self.books[*book].name())).collect();
        let message = if names.len() == 1 { "This collection has scripts" } else { "These collections have scripts" };
        let when = match self.prefs.scripts {
            true => "Scripts run when you send a request, without asking.",
            false => "Scripts are turned off for now. Once turned on, they run when you send a request, without asking.",
        };
        let detail = format!(
            "{}\n\n{when} They can change variables and send requests to any server.\n\n\
             Only send requests from collections you trust.",
            names.join("\n")
        );
        self.ask(message, &detail, &["Show scripts", "Close"], window, cx, move |this, answer, window, cx| {
            if answer == 0 {
                this.show_scripts(first, window, cx);
            }
        });
    }

    /// Shows every script of a collection in place of the request.
    pub fn show_scripts(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        // What is being typed in a script is listed too.
        if self.commit(cx) {
            self.show_config(Config::Scripts(book), window, cx);
        }
    }

    pub fn scripts_pane(&self, book: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, border, mono) = (theme.muted_foreground, theme.border, theme.mono_font_family.clone());
        let blocks: Vec<_> = self.books[book]
            .collection
            .all_scripts()
            .into_iter()
            .map(|script| {
                let when = if script.after { "after response" } else { "pre-request" };
                v_flex()
                    .flex_none()
                    .w_full()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{} · {when}", script.place)))
                    .child(
                        div()
                            .w_full()
                            .p_2()
                            .border_1()
                            .border_color(border)
                            .rounded(px(6.))
                            .font_family(mono.clone())
                            .child(script.source.to_owned()),
                    )
            })
            .collect();
        let note = match blocks.is_empty() {
            true => "This collection has no script.",
            false => {
                "Sending a request runs the scripts of the collection, then of its folders, then its own. \
                 A request's scripts are edited in its Scripts tab."
            }
        };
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
                    .child(
                        div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Scripts of “{}”", self.books[book].name())),
                    )
                    .child(
                        Button::new("close-config").ghost().small().icon(IconName::Close).tooltip("Back to the request")
                            .on_click(cx.listener(|this, _, window, cx| this.close_config(window, cx))),
                    ),
            )
            .child(div().flex_none().text_sm().text_color(muted).child(note))
            .child(div().id("all-scripts").flex().flex_col().flex_1().min_h_0().gap_3().overflow_y_scroll().text_sm().children(blocks));
        div().size_full().p(theme::GAP).child(pane)
    }
}
