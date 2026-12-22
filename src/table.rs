//! Tableau nom / valeur : paramètres d'URL et formulaires.
use crate::{input, look::SharedScope};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::model::FormPart;

/// Émis après chaque modification faite par l'utilisateur.
pub struct Edited;

struct Row {
    id: usize,
    part: FormPart,
    name: Entity<InputState>,
    /// Valeur, ou chemin si l'entrée est un fichier.
    value: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

pub struct Table {
    rows: Vec<Row>,
    next_id: usize,
    /// Les entrées peuvent être des fichiers.
    files: bool,
    scope: SharedScope,
}

impl EventEmitter<Edited> for Table {}

impl Table {
    pub fn new(scope: SharedScope) -> Self {
        Self { rows: vec![], next_id: 0, files: false, scope }
    }

    pub fn load(&mut self, parts: Vec<FormPart>, files: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.files = files;
        self.rows.clear();
        for part in parts {
            self.add(part, window, cx);
        }
        cx.notify();
    }

    /// Entrées du tableau, sauf les lignes laissées vides.
    pub fn parts(&self) -> Vec<FormPart> {
        let blank = |p: &FormPart| p.name.is_empty() && p.value.is_empty() && p.file.as_ref().is_none_or(String::is_empty);
        self.rows.iter().map(|r| &r.part).filter(|p| !blank(p)).cloned().collect()
    }

    /// Réaffiche les pastilles, dont la valeur a pu changer.
    pub fn refresh(&self, cx: &mut App) {
        for state in self.rows.iter().flat_map(|r| [&r.name, &r.value]) {
            state.update(cx, |_, cx| cx.notify());
        }
    }

    fn add(&mut self, part: FormPart, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("nom").default_value(part.name.clone()));
        let shown = part.file.clone().unwrap_or_else(|| part.value.clone());
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("valeur").default_value(shown));
        let mut subscriptions = vec![];
        for (state, is_name) in [(&name, true), (&value, false)] {
            input::mark(state, cx);
            subscriptions.extend(input::watch(state, cx));
            subscriptions.push(cx.subscribe(state, move |this, state, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let text = state.read(cx).value().to_string();
                    this.edit(id, cx, |part| match &mut part.file {
                        _ if is_name => part.name = text,
                        Some(path) => *path = text,
                        None => part.value = text,
                    });
                }
            }));
        }
        self.rows.push(Row { id, part, name, value, _subscriptions: subscriptions });
    }

    fn edit(&mut self, id: usize, cx: &mut Context<Self>, change: impl FnOnce(&mut FormPart)) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == id) {
            change(&mut row.part);
            cx.emit(Edited);
            cx.notify();
        }
    }

    /// Passe une entrée de texte à fichier, ou l'inverse.
    fn toggle_file(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(id, cx, |part| part.file = if part.file.is_some() { None } else { Some(String::new()) });
        self.show_value(id, window, cx);
    }

    fn show_value(&self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.iter().find(|r| r.id == id) {
            let shown = row.part.file.clone().unwrap_or_else(|| row.part.value.clone());
            row.value.update(cx, |s, cx| s.set_value(shown, window, cx));
        }
    }

    fn choose_file(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(one_file());
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    this.edit(id, cx, |part| part.file = Some(path.display().to_string()));
                    this.show_value(id, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn row(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = row.id;
        let file = row.part.file.is_some();
        h_flex()
            .flex_none()
            .w_full()
            .gap_2()
            .child(
                Checkbox::new(("enabled", id))
                    .checked(!row.part.disabled)
                    .tooltip("Envoyer cette entrée")
                    .on_change(cx.listener(move |this, on: &bool, _, cx| this.edit(id, cx, |p| p.disabled = !*on))),
            )
            .child(div().flex_1().min_w_0().when(row.part.disabled, |el| el.opacity(0.5)).child(input::view(&row.name, &self.scope).small()))
            .child(div().flex_1().min_w_0().when(row.part.disabled, |el| el.opacity(0.5)).child(input::view(&row.value, &self.scope).small()))
            .when(file, |el| {
                el.child(
                    Button::new(("choose", id)).small().icon(IconName::FolderOpen).tooltip("Choisir un fichier")
                        .on_click(cx.listener(move |this, _, window, cx| this.choose_file(id, window, cx))),
                )
            })
            .when(self.files, |el| {
                el.child(
                    Button::new(("kind", id)).ghost().small().w(px(62.)).label(if file { "Fichier" } else { "Texte" })
                        .tooltip("Changer le type de l'entrée")
                        .on_click(cx.listener(move |this, _, window, cx| this.toggle_file(id, window, cx))),
                )
            })
            .child(
                Button::new(("delete", id)).ghost().small().icon(IconName::Close).tooltip("Supprimer").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.rows.retain(|r| r.id != id);
                        cx.emit(Edited);
                        cx.notify();
                    },
                )),
            )
    }
}

pub fn one_file() -> PathPromptOptions {
    PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choisir".into()) }
}

impl Render for Table {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self.rows.iter().map(|row| self.row(row, cx).into_any_element()).collect();
        v_flex()
            .id("table")
            .size_full()
            .gap_1()
            .overflow_y_scroll()
            .when(rows.is_empty(), |el| el.child(div().text_sm().text_color(cx.theme().muted_foreground).child("Aucune entrée.")))
            .children(rows)
            .child(
                h_flex().flex_none().child(Button::new("add").ghost().small().icon(IconName::Plus).label("Ajouter").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.add(FormPart::default(), window, cx);
                        if let Some(row) = this.rows.last() {
                            row.name.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    },
                ))),
            )
    }
}
