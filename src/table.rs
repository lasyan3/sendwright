//! Name / value table: URL parameters, headers, forms and environment variables.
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
use sendwright::model::{FormPart, Vars};
use serde_json::Value;
use std::path::PathBuf;

/// Emitted after each change made by the user.
pub struct Edited;

/// Emitted when the user chooses a file with the file dialog.
pub struct Picked(pub PathBuf);

#[derive(Clone, Copy, PartialEq)]
pub enum Content {
    /// Text, with a checkbox to disable the entry.
    Pairs,
    /// Like `Pairs`, but each entry can be a file.
    Files,
    /// Variables: text or JSON value, always active.
    Variables,
}

struct Row {
    id: usize,
    part: FormPart,
    /// The value is JSON (number, boolean, list, object) and not text.
    json: bool,
    name: Entity<InputState>,
    /// Value, or path if the entry is a file.
    value: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// Height of a row, line included.
const ROW: Pixels = px(32.);
/// Widths of the columns around the name and the value.
const CHECK: Pixels = px(34.);
const KIND: Pixels = px(62.);
const DELETE: Pixels = px(32.);

pub struct Table {
    rows: Vec<Row>,
    next_id: usize,
    content: Content,
    scope: SharedScope,
}

impl EventEmitter<Edited> for Table {}
impl EventEmitter<Picked> for Table {}

impl Table {
    pub fn new(scope: SharedScope) -> Self {
        Self { rows: vec![], next_id: 0, content: Content::Pairs, scope }
    }

    pub fn load(&mut self, parts: Vec<FormPart>, content: Content, window: &mut Window, cx: &mut Context<Self>) {
        self.content = content;
        self.rows.clear();
        for part in parts {
            self.add(part, false, window, cx);
        }
        cx.notify();
    }

    pub fn load_vars(&mut self, vars: &Vars, window: &mut Window, cx: &mut Context<Self>) {
        self.load(vec![], Content::Variables, window, cx);
        for (name, value) in vars {
            let (value, json) = value.as_str().map_or_else(|| (value.to_string(), true), |text| (text.to_owned(), false));
            self.add(FormPart { name: name.clone(), value, ..Default::default() }, json, window, cx);
        }
    }

    /// Variables of the table, or why they are invalid.
    pub fn vars(&self) -> Result<Vars, String> {
        let mut vars = Vars::new();
        for row in &self.rows {
            let FormPart { name, value, .. } = &row.part;
            if name.is_empty() && value.is_empty() {
                continue;
            }
            if name.is_empty() {
                return Err(format!("the value “{value}” has no name"));
            }
            let value = match row.json {
                true => serde_json::from_str(value).map_err(|_| format!("the value of “{name}” is not valid JSON"))?,
                false => Value::String(value.clone()),
            };
            if vars.insert(name.clone(), value).is_some() {
                return Err(format!("“{name}” is defined twice"));
            }
        }
        Ok(vars)
    }

    /// Entries of the table, except rows left empty.
    pub fn parts(&self) -> Vec<FormPart> {
        let blank = |p: &FormPart| p.name.is_empty() && p.value.is_empty() && p.file.as_ref().is_none_or(String::is_empty);
        self.rows.iter().map(|r| &r.part).filter(|p| !blank(p)).cloned().collect()
    }

    /// Refreshes the chips, whose value may have changed.
    pub fn refresh(&self, cx: &mut App) {
        for state in self.rows.iter().flat_map(|r| [&r.name, &r.value]) {
            state.update(cx, |_, cx| cx.notify());
        }
    }

    fn add(&mut self, part: FormPart, json: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("name").default_value(part.name.clone()));
        let shown = part.file.clone().unwrap_or_else(|| part.value.clone());
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("value").default_value(shown));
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
        self.rows.push(Row { id, part, json, name, value, _subscriptions: subscriptions });
    }

    fn edit(&mut self, id: usize, cx: &mut Context<Self>, change: impl FnOnce(&mut FormPart)) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == id) {
            change(&mut row.part);
            cx.emit(Edited);
            cx.notify();
        }
    }

    /// Switches an entry from text to file, or back.
    fn toggle_file(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(id, cx, |part| part.file = if part.file.is_some() { None } else { Some(String::new()) });
        self.show_value(id, window, cx);
    }

    fn toggle_json(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == id) {
            row.json = !row.json;
            cx.emit(Edited);
            cx.notify();
        }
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
                    cx.emit(Picked(path.clone()));
                    this.edit(id, cx, |part| part.file = Some(path.display().to_string()));
                    this.show_value(id, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// The entries have a type, chosen in its own column.
    fn typed(&self) -> bool {
        self.content != Content::Pairs
    }

    /// Titles of the columns, whose widths match those of `row`.
    fn header(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let title = |text: &'static str| h_flex().flex_1().min_w_0().h_full().px_2().child(text);
        h_flex()
            .flex_none()
            .w_full()
            .h(px(26.))
            .bg(theme.muted)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .when(self.content != Content::Variables, |el| el.child(div().flex_none().w(CHECK).h_full().border_r_1().border_color(theme.input)))
            .child(title("Name"))
            .child(title("Value").border_l_1().border_color(theme.input))
            .when(self.typed(), |el| el.child(div().flex_none().w(KIND).text_center().child("Type")))
            .child(div().flex_none().w(DELETE))
    }

    /// Field filling a cell; the cell is outlined while it has the focus.
    fn cell(&self, state: &Entity<InputState>, disabled: bool, window: &Window, cx: &App) -> Div {
        let focused = state.focus_handle(cx).is_focused(window);
        h_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div().flex_1().min_w_0().when(disabled, |el| el.opacity(0.5))
                    .child(input::view(state, &self.scope).small().appearance(false).h(ROW - px(1.))),
            )
            .when(focused, |el| el.child(div().absolute().inset_0().border_2().border_color(cx.theme().ring)))
    }

    fn row(&self, row: &Row, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = row.id;
        let file = row.part.file.is_some();
        let line = cx.theme().input;
        let kind = match (self.content, file, row.json) {
            (Content::Files, true, _) => "File",
            (Content::Variables, _, true) => "JSON",
            _ => "Text",
        };
        h_flex()
            .flex_none()
            .w_full()
            .h(ROW)
            .border_t_1()
            .border_color(line)
            .when(self.content != Content::Variables, |el| {
                el.child(
                    h_flex().flex_none().w(CHECK).h_full().justify_center().border_r_1().border_color(line).child(
                        Checkbox::new(("enabled", id))
                            .checked(!row.part.disabled)
                            .tooltip("Send this entry")
                            .on_change(cx.listener(move |this, on: &bool, _, cx| this.edit(id, cx, |p| p.disabled = !*on))),
                    ),
                )
            })
            .child(self.cell(&row.name, row.part.disabled, window, cx))
            .child(self.cell(&row.value, row.part.disabled, window, cx).border_l_1().border_color(line).when(file, |el| {
                el.child(
                    Button::new(("choose", id)).ghost().small().mr_1().icon(IconName::FolderOpen).tooltip("Choose a file")
                        .on_click(cx.listener(move |this, _, window, cx| this.choose_file(id, window, cx))),
                )
            }))
            .when(self.typed(), |el| {
                let files = self.content == Content::Files;
                el.child(
                    Button::new(("kind", id)).ghost().small().w(KIND).label(kind)
                        .tooltip(if files { "Change the entry type" } else { "Change the value type" })
                        .on_click(cx.listener(move |this, _, window, cx| match files {
                            true => this.toggle_file(id, window, cx),
                            false => this.toggle_json(id, cx),
                        })),
                )
            })
            .child(
                h_flex().flex_none().w(DELETE).justify_center().child(
                    Button::new(("delete", id)).ghost().small().icon(IconName::Close).tooltip("Delete").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.rows.retain(|r| r.id != id);
                            cx.emit(Edited);
                            cx.notify();
                        },
                    )),
                ),
            )
    }
}

pub fn one_file() -> PathPromptOptions {
    PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) }
}

impl Render for Table {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self.rows.iter().map(|row| self.row(row, window, cx).into_any_element()).collect();
        v_flex()
            .id("table")
            .size_full()
            .gap_1()
            .overflow_y_scroll()
            .when(rows.is_empty(), |el| el.child(div().text_sm().text_color(cx.theme().muted_foreground).child("No entries.")))
            .when(!rows.is_empty(), |el| {
                el.child(v_flex().flex_none().w_full().border_1().border_color(cx.theme().input).child(self.header(cx)).children(rows))
            })
            .child(
                h_flex().flex_none().child(Button::new("add").ghost().small().icon(IconName::Plus).label("Add").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.add(FormPart::default(), false, window, cx);
                        if let Some(row) = this.rows.last() {
                            row.name.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    },
                ))),
            )
    }
}
