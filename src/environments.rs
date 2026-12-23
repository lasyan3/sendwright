//! Gestion des environnements d'une collection : liste, ajout, copie, suppression et contenu.
use crate::{LiteApp, theme};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

impl LiteApp {
    /// Remplit la liste de choix de l'environnement actif.
    pub fn list_envs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let collection = self.collection();
        let names: Vec<SharedString> = (0..collection.envs.len())
            .map(|i| if i == 0 { "Base (aucun sous-environnement)".into() } else { collection.env_label(i).into() })
            .collect();
        let active = IndexPath::new(self.books[self.current].env);
        self.env_select.update(cx, |s, cx| {
            s.set_items(names, window, cx);
            s.set_selected_index(Some(active), window, cx);
        });
    }

    /// Change l'environnement actif de la collection affichée.
    pub fn set_env(&mut self, env: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.current != 0 && self.commit(cx) {
            self.books[self.current].env = env;
            self.save_active_env(cx);
            if self.config != Some(crate::Config::Environments) {
                self.edit_env(env, window, cx);
            }
            self.refresh_scope(cx);
        }
        // Remet la liste sur l'environnement actif en cas de refus.
        self.list_envs(window, cx);
        cx.notify();
    }

    fn save_active_env(&mut self, cx: &mut Context<Self>) {
        let book = &self.books[self.current];
        let id = if book.env == 0 { "" } else { book.collection.envs[book.env].id.as_str() };
        self.prefs.set_active_env(&book.path, id);
        if self.prefs_readable {
            self.save_prefs(cx);
        }
    }

    /// Affiche un environnement dans l'éditeur, en abandonnant une saisie non reportée.
    pub fn edit_env(&mut self, env: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edited_env = env;
        let name = self.collection().envs[env].name.clone();
        self.env_name.update(cx, |s, cx| s.set_value(name, window, cx));
        self.load_env(window, cx);
        cx.notify();
    }

    pub fn rename_env(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.edited_env;
        if env > 0 && self.collection().envs[env].name != name {
            self.collection_mut().envs[env].name = name;
            self.touch(cx);
            self.list_envs(window, cx);
            self.refresh_scope(cx);
        }
    }

    /// Ajoute un environnement, vide ou copié de celui affiché.
    fn add_env(&mut self, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Un envoi en cours désigne les environnements par leur rang.
        if self.is_busy(self.current) || !self.commit(cx) {
            return;
        }
        let edited = self.edited_env;
        let added = match copy {
            true => self.collection_mut().duplicate_env(edited),
            false => self.collection_mut().add_env("Nouvel environnement"),
        };
        let active = &mut self.books[self.current].env;
        if *active >= added {
            *active += 1;
        }
        self.touch(cx);
        self.edit_env(added, window, cx);
        self.list_envs(window, cx);
        let end = self.env_name.read(cx).value().len();
        self.env_name.update(cx, |s, cx| {
            s.set_selected_range(0..end, cx);
            s.focus(window, cx);
        });
    }

    fn delete_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (book, env) = (self.current, self.edited_env);
        if self.is_busy(self.current) || env == 0 {
            return;
        }
        let question = format!("Supprimer « {} » ?", self.collection().env_label(env));
        self.ask(&question, "Ses variables seront perdues.", &["Supprimer", "Annuler"], window, cx, move |this, answer, window, cx| {
            if answer != 0 || this.is_busy(book) || (this.current, this.edited_env) != (book, env) {
                return;
            }
            this.collection_mut().envs.remove(env);
            let active = &mut this.books[book].env;
            *active = match *active {
                a if a == env => 0,
                a if a > env => a - 1,
                a => a,
            };
            this.touch(cx);
            this.save_active_env(cx);
            this.edit_env(env - 1, window, cx);
            this.list_envs(window, cx);
        });
    }

    pub fn environments_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let collection = self.collection();
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.accent);
        let (active, edited) = (self.books[self.current].env, self.edited_env);
        let rows: Vec<_> = (0..collection.envs.len())
            .map(|i| {
                h_flex()
                    .id(("env", i))
                    .flex_none()
                    .w_full()
                    .h(px(30.))
                    .pl(if i == 0 { px(8.) } else { px(20.) })
                    .pr_2()
                    .gap_2()
                    .rounded(px(6.))
                    .text_sm()
                    .cursor_pointer()
                    .map(|el| match i == edited {
                        true => el.bg(theme::selected(cx)).font_weight(FontWeight::SEMIBOLD),
                        false => el.hover(move |s| s.bg(hover)),
                    })
                    .child(div().flex_1().min_w_0().truncate().child(collection.env_label(i)))
                    .when(i == active, |el| el.child(div().flex_none().text_xs().text_color(theme.success).child("actif")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.edited_env != i && this.commit(cx) {
                            this.edit_env(i, window, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let list = v_flex()
            .flex_none()
            .w(px(230.))
            .h_full()
            .gap_2()
            .child(div().id("envs").flex().flex_col().flex_1().min_h_0().gap_1().overflow_y_scroll().children(rows))
            .child(
                Button::new("add-env").small().icon(IconName::Plus).label("Ajouter").disabled(self.is_busy(self.current))
                    .on_click(cx.listener(|this, _, window, cx| this.add_env(false, window, cx))),
            );
        let title = match edited {
            0 => div().flex_1().min_w_0().text_sm().text_color(muted).child("Environnement de base : ses variables valent dans tous les autres, qui peuvent les redéfinir."),
            _ => div().flex_1().min_w_0().child(Input::new(&self.env_name).small()),
        };
        let content = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(title)
                    .child(
                        Button::new("use-env").small().label(if edited == active { "Actif" } else { "Activer" })
                            .disabled(edited == active)
                            .on_click(cx.listener(move |this, _, window, cx| this.set_env(edited, window, cx))),
                    )
                    .child(
                        Button::new("copy-env").small().label("Dupliquer").disabled(self.is_busy(self.current))
                            .on_click(cx.listener(|this, _, window, cx| this.add_env(true, window, cx))),
                    )
                    .when(edited > 0, |el| {
                        el.child(
                            Button::new("delete-env").small().danger().label("Supprimer…").disabled(self.is_busy(self.current))
                                .on_click(cx.listener(|this, _, window, cx| this.delete_env(window, cx))),
                        )
                    }),
            )
            .child(self.env_tab(cx));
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
                            .child(format!("Environnements de « {} »", self.books[self.current].name())),
                    )
                    .child(
                        Button::new("close-config").ghost().small().icon(IconName::Close).tooltip("Revenir à la requête")
                            .on_click(cx.listener(|this, _, window, cx| this.close_config(window, cx))),
                    ),
            )
            .child(h_flex().flex_1().min_h_0().w_full().items_start().gap_3().child(list).child(content));
        div().size_full().p(theme::GAP).child(pane)
    }
}
