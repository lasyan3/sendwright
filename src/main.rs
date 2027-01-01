#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! GPUI interface. Usage: `sendwright [export.yaml]`.
mod drafts;
mod environments;
mod input;
mod look;
mod privacy;
mod prompt;
mod runs;
mod scripts;
mod sidebar;
mod table;
mod theme;
mod workspace;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Sizable as _, Theme,
    button::{Button, ButtonRounded, ButtonVariants as _},
    checkbox::Checkbox,
    clipboard::Clipboard,
    h_flex,
    highlighter::{GrammarConfig, LanguageRegistry},
    input::{
        Editor, EditorState, InputEvent, InputState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
        TextDecoration, TextDecorationCollection,
    },
    menu::{DropdownMenu as _, PopupMenuItem},
    popover::Popover,
    radio::{Radio, RadioGroup},
    resizable::{h_resizable, resizable_panel, v_resizable},
    select::{Select, SelectEvent, SelectState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    text::TextView,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sendwright::{
    edit::{self, AUTH_TYPES, BODY_TYPES, BodyType, KEY_PLACES},
    format::{self, Language},
    history::Entry,
    http::{Client, Response},
    model::{Body, Collection, Kind, Pair, Request},
    pipeline::Outcome,
    prefs::{self, Preferences, ResponseLayout, TabLayout},
    tree::Place,
    vars::{Scope, tags},
};
use look::{Content, Method, SharedScope};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};
use sidebar::{DragLabel, Rename};
use table::{Edited, Picked, Table};
use workspace::Book;

actions!(sendwright, [Send, Open, Save, NewDraft, CloseTab, EditPreferences]);

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
/// Request tabs, in display order. The numbers are also those of `fields`, except `AUTH_TAB`.
const TABS: [(usize, &str); 6] = [
    (PARAMS_TAB, "Params"),
    (BODY_TAB, "Body"),
    (AUTH_TAB, "Auth"),
    (HEADERS_TAB, "Headers"),
    (SCRIPTS_TAB, "Scripts"),
    (ENV_TAB, "Env."),
];
const BODY_TAB: usize = 0;
const PARAMS_TAB: usize = 1;
const HEADERS_TAB: usize = 2;
const SCRIPTS_TAB: usize = 3;
const ENV_TAB: usize = 5;
const AUTH_TAB: usize = 7;
/// Position of the console among the response tabs, after the history.
const CONSOLE_TAB: usize = 3;
/// Position of the HTML preview, the last one.
const PREVIEW_TAB: usize = 4;
/// Editors of the Scripts tab.
const SCRIPTS: [(usize, &str); 2] = [(SCRIPTS_TAB, "Pre-request"), (4, "After response")];
/// GraphQL variables editor, shown below the body.
const VARIABLES: usize = 6;
/// Editors whose text can contain `{{ … }}` variables.
const TEMPLATED: [usize; 5] = [BODY_TAB, PARAMS_TAB, HEADERS_TAB, ENV_TAB, VARIABLES];
/// Beyond this, only the start of the response is shown (scripts still get the full response).
const MAX_SHOWN: usize = 5 * 1024 * 1024;

/// Editor and loaded text: only changed text is written back to the collection.
struct Field {
    state: Entity<EditorState>,
    loaded: SharedString,
    variable_text: TextDecorationCollection,
    variable_background: RangeDecorationCollection,
}

impl Field {
    fn new(language: &'static str, window: &mut Window, cx: &mut Context<LiteApp>) -> Self {
        let state = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true));
        let (variable_text, variable_background) = state.update(cx, |s, cx| {
            (s.create_decorations_collection(vec![], cx), s.create_range_decorations_collection(vec![], cx))
        });
        Self { state, loaded: SharedString::default(), variable_text, variable_background }
    }

    /// Colors the variables in the text, red if they are not found.
    fn highlight(&self, scope: &Scope, cx: &mut App) {
        let text = self.state.read(cx).value();
        let (mut texts, mut backgrounds) = (vec![], vec![]);
        for range in tags(&text) {
            let known = scope.resolve(&text[range.clone()]).value.is_ok();
            let (color, background) = look::variable_colors(known, cx);
            texts.push(TextDecoration::new(range.clone(), HighlightStyle { color: Some(color), ..Default::default() }));
            backgrounds.push(RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(background));
        }
        self.variable_text.set(texts, cx);
        self.variable_background.set(backgrounds, cx);
    }

    fn load(&mut self, text: String, window: &mut Window, cx: &mut Context<LiteApp>) {
        self.state.update(cx, |s, cx| s.set_value(text, window, cx));
        self.loaded = self.state.read(cx).value();
    }

    fn changed(&mut self, cx: &App) -> Option<SharedString> {
        let text = self.state.read(cx).value();
        (text != self.loaded).then(|| {
            self.loaded = text.clone();
            text
        })
    }
}

/// Run shown for an open request: the last one, or an older one picked from the history.
struct Sent {
    /// When it was sent, which identifies it in the history.
    at: u64,
    outcome: Outcome,
    /// Formatted response body.
    shown: SharedString,
    /// Received size; the history only keeps the start of very long responses.
    size: usize,
}

/// Authentication text field.
struct AuthField {
    label: &'static str,
    state: Entity<InputState>,
    masked: bool,
    _subscriptions: Vec<Subscription>,
}

/// Request or folder of one of the open collections.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    book: usize,
    node: usize,
}

/// Open request being dragged to another place among the tabs.
#[derive(Clone, Copy)]
struct DraggedTab(Key);

/// Tree row.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Workspace,
    Root(usize),
    Node(Key),
}

/// Settings shown in place of the request.
#[derive(Clone, Copy, PartialEq)]
enum Config {
    Auth(Target),
    Environments,
    /// Every script of a collection, read only.
    Scripts(usize),
    /// What is kept and what runs, for all collections.
    Privacy,
}

struct LiteApp {
    client: Client,
    /// Loaded collections. A collection keeps its index for the whole session; the first one, empty, is used when there is none.
    books: Vec<Book>,
    /// Collections in the tree, in display order.
    shown: Vec<usize>,
    /// Collection of the shown request or settings.
    current: usize,
    /// Input that cannot be saved, such as an environment with invalid JSON.
    invalid: Option<String>,
    /// Pending autosave; scheduling another one replaces it.
    autosave: Task<()>,
    window: AnyWindowHandle,
    /// A question is showing: avoids stacking a second one.
    asking: bool,
    /// Open requests, in tab order.
    opened: Vec<Key>,
    /// Open requests that are in no file.
    drafts: HashSet<Key>,
    /// Shown request, in the `current` collection.
    selected: Option<usize>,
    /// Request to show again when leaving the settings of another collection.
    back: Option<Key>,
    /// Environment in the editor: the collection's one, except when managing environments.
    edited_env: usize,
    env_name: Entity<InputState>,
    /// Names hidden from the history, separated by commas.
    masked: Entity<InputState>,
    tab: usize,
    response_tab: usize,
    /// Requests being sent.
    sending: HashSet<Key>,
    /// Files chosen with the file dialog, by collection: the next send does not ask about them.
    picked: HashSet<(String, PathBuf)>,
    sent: HashMap<Key, Sent>,
    /// History of the shown request.
    runs: Vec<Entry>,
    /// Reading of a run from the history.
    reading: Task<()>,
    message: Option<SharedString>,
    expanded: HashSet<Key>,
    /// Visible tree rows and their depth.
    rows: Vec<(Target, usize)>,
    rows_scroll: UniformListScrollHandle,
    rename: Option<Rename>,
    /// Where the request being dragged would go: collection and place.
    drop: Option<(usize, Place)>,
    config: Option<Config>,
    method: Entity<SelectState<Vec<Method>>>,
    env_select: Entity<SelectState<Vec<SharedString>>>,
    url: Entity<InputState>,
    /// Body, bulk parameters, headers, scripts, environment and GraphQL variables.
    fields: [Field; 7],
    params: Entity<Table>,
    headers: Entity<Table>,
    /// Tabs edited as text rather than in the table.
    bulk: HashSet<usize>,
    env_table: Entity<Table>,
    /// Why the environment table cannot be applied.
    env_error: Option<SharedString>,
    /// Editor shown in the Scripts tab.
    script: usize,
    form: Entity<Table>,
    body_file: Entity<InputState>,
    /// The body is shown in two editors: GraphQL query and variables.
    graphql: bool,
    auth_fields: Vec<AuthField>,
    response: Entity<EditorState>,
    scope: SharedScope,
    prefs: Preferences,
    prefs_open: bool,
    /// False if the preferences file is unreadable: only a user choice replaces it.
    prefs_readable: bool,
    opened_scroll: ScrollHandle,
    /// Default focus: without it, shortcuts wait for a click in a field.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn to_lines(pairs: &[Pair]) -> String {
    pairs
        .iter()
        .map(|p| format!("{}{}: {}", if p.disabled { "# " } else { "" }, p.name, p.value))
        .collect::<Vec<_>>()
        .join("\n")
}

fn from_lines(text: &str) -> Vec<Pair> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let (disabled, line) = line.strip_prefix('#').map_or((false, line), |l| (true, l));
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            Pair { name: name.trim().into(), value: value.trim().into(), disabled }
        })
        .collect()
}

fn language(response: &Response) -> Language {
    let content_type = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    Language::of(content_type.map(|(_, value)| value.as_str()), &response.body)
}

/// Response body as shown: JSON and XML are indented.
fn pretty(response: &Response) -> String {
    let bytes = &response.body[..];
    let text = match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(json) => serde_json::to_string_pretty(&json).unwrap_or_default(),
        Err(_) => {
            let text = String::from_utf8_lossy(bytes);
            let indented = (language(response) == Language::Xml && bytes.len() <= MAX_SHOWN)
                .then(|| format::format(Language::Xml, &text).ok())
                .flatten();
            indented.unwrap_or_else(|| text.into_owned())
        }
    };
    if text.len() <= MAX_SHOWN {
        return text;
    }
    let end = (0..=MAX_SHOWN).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}\n\n[… display limited to 5 MB of {} MB]", &text[..end], text.len() / 1024 / 1024)
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// Language of the body editor for a body type; `None` for plain text.
fn body_language(kind: BodyType) -> Option<Language> {
    match kind {
        BodyType::Json => Some(Language::Json),
        BodyType::Xml => Some(Language::Xml),
        BodyType::Yaml => Some(Language::Yaml),
        _ => None,
    }
}

/// The page title is not part of the page, but the text view would show it.
fn without_title(html: SharedString) -> SharedString {
    let lower = html.to_ascii_lowercase();
    let Some(start) = lower.find("<title") else { return html };
    let Some(end) = lower[start..].find("</title>") else { return html };
    format!("{}{}", &html[..start], &html[start + end + "</title>".len()..]).into()
}

/// Simplified rendering of an HTML page: no scripts and no style sheets.
fn html_preview(at: u64, html: SharedString) -> impl IntoElement {
    let html = without_title(html);
    // One identifier per response: the scroll position does not carry over.
    let view = TextView::html(("preview", at), html).scrollable(true).selectable(true).on_link_click(|url, _, _, cx| {
        // The page comes from a server: it must not make the system open a file or start a program.
        if url.starts_with("http://") || url.starts_with("https://") {
            cx.open_url(url);
        }
    });
    div().flex_1().min_h_0().text_sm().child(view)
}

fn line_hint(cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child("One entry per line: “name: value”. A leading “#” disables it.")
}

impl LiteApp {
    fn new(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let methods: Vec<Method> = METHODS.iter().map(|m| Method((*m).into())).collect();
        let method = cx.new(|cx| SelectState::new(methods, Some(IndexPath::new(0)), window, cx));
        let env_select = cx.new(|cx| SelectState::new(Vec::<SharedString>::new(), None, window, cx));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
        let fields = ["json", "text", "text", "javascript", "javascript", "json", "json"].map(|l| Field::new(l, window, cx));
        let response = cx.new(|cx| EditorState::new(window, cx).language("json").line_number(true));
        let scope: SharedScope = Rc::new(RefCell::new(Scope::new(&Collection::default(), None, 0, None)));
        for i in TEMPLATED {
            let hover = Rc::new(look::VariableHover(scope.clone()));
            fields[i].state.update(cx, |s, _| s.lsp_mut().hover_provider = Some(hover));
        }
        let params = cx.new(|_| Table::new(scope.clone()));
        let headers = cx.new(|_| Table::new(scope.clone()));
        let env_table = cx.new(|_| Table::new(scope.clone()));
        let form = cx.new(|_| Table::new(scope.clone()));
        let body_file = cx.new(|cx| InputState::new(window, cx).placeholder("file path"));
        let env_name = cx.new(|cx| InputState::new(window, cx).placeholder("Environment name"));
        let masked = cx.new(|cx| InputState::new(window, cx).placeholder("X-Secret, session_id"));
        let mut subscriptions = vec![
            cx.subscribe(&masked, |this, state, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let names = state.read(cx).value();
                    let names = names.split(',').map(str::trim).filter(|n| !n.is_empty());
                    this.prefs.masked = names.map(str::to_owned).collect();
                    this.save_prefs(cx);
                }
            }),
            cx.subscribe_in(&url, window, |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => {
                    // Applied at once, for the URL preview.
                    let url = state.read(cx).value().to_string();
                    this.edit_request(cx, |r| r.url = url);
                }
                _ => {}
            }),
            cx.subscribe(&params, |this, table, _: &Edited, cx| {
                let params = edit::pairs(&table.read(cx).parts());
                this.edit_pairs(PARAMS_TAB, params, cx);
            }),
            cx.subscribe(&headers, |this, table, _: &Edited, cx| {
                let headers = edit::pairs(&table.read(cx).parts());
                this.edit_pairs(HEADERS_TAB, headers, cx);
            }),
            cx.subscribe_in(&env_table, window, |this, table, _: &Edited, window, cx| {
                match table.read(cx).vars() {
                    // The JSON text stays the reference: the table only rewrites it.
                    Ok(vars) => {
                        this.env_error = None;
                        let text = serde_json::to_string_pretty(&vars).unwrap_or_default();
                        this.fields[ENV_TAB].state.update(cx, |s, cx| s.set_value(text, window, cx));
                        this.refresh_scope(cx);
                    }
                    Err(e) => this.env_error = Some(e.into()),
                }
                this.touch(cx);
            }),
            cx.subscribe(&form, |this, table, _: &Edited, cx| {
                let parts = table.read(cx).parts();
                this.edit_request(cx, |r| match &mut r.body {
                    Body::Form(form) => *form = edit::pairs(&parts),
                    Body::Multipart(form) => *form = parts,
                    _ => {}
                });
            }),
            cx.subscribe(&form, |this, _, Picked(path): &Picked, _| this.remember_picked(path)),
            cx.subscribe(&body_file, |this, state, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let path = state.read(cx).value().to_string();
                    this.edit_request(cx, |r| r.body = Body::File(path));
                }
            }),
            cx.subscribe(&method, |this, select, _: &SelectEvent<Vec<Method>>, cx| {
                // Applied at once so that the dropdown and the tab change color.
                if let (Some(index), Some(method)) = (this.selected, select.read(cx).selected_value().cloned())
                    && let Kind::Request(r) = &mut this.collection_mut().nodes[index].kind
                {
                    r.method = method.to_string();
                }
                this.touch_request(cx);
            }),
            cx.subscribe_in(&env_select, window, |this, select, _: &SelectEvent<Vec<SharedString>>, window, cx| {
                let Some(index) = select.read(cx).selected_index(cx) else { return };
                this.set_env(index.row, window, cx);
            }),
            cx.subscribe_in(&env_name, window, |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    let name = state.read(cx).value().trim().to_owned();
                    this.rename_env(name, window, cx);
                }
            }),
        ];
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            // Otherwise the editor variables keep the colors of the previous mode.
            this.refresh_scope(cx);
        }));
        subscriptions.extend([&url, &body_file].into_iter().flat_map(|state| input::watch(state, cx)));
        subscriptions.extend(fields.iter().enumerate().map(|(i, field)| {
            cx.subscribe(&field.state, move |this, state, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    if matches!(i, PARAMS_TAB | HEADERS_TAB) {
                        let pairs = from_lines(&state.read(cx).value());
                        this.edit_pairs(i, pairs, cx);
                    }
                    if i == ENV_TAB {
                        this.touch(cx);
                        this.refresh_scope(cx);
                    } else {
                        this.touch_request(cx);
                        if TEMPLATED.contains(&i) {
                            this.fields[i].highlight(&this.scope.borrow(), cx);
                        }
                    }
                    // The tab indicators follow the input.
                    cx.notify();
                }
            })
        }));
        // Any tab change redraws the view: tracking them here avoids missing one.
        subscriptions.push(cx.observe_self(|this, cx| this.remember_opened(cx)));
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                this.can_quit(window, cx)
            })
            .unwrap_or(true)
        });
        let (prefs, prefs_error) = match prefs::default_path().map(|path| Preferences::load(&path)) {
            Some(Err(e)) => {
                let message = format!("Preferences ignored: {e:#}. The history and the scripts are off until you turn them on.");
                (Preferences::unreadable(), Some(message))
            }
            Some(Ok(prefs)) => (prefs, None),
            None => (Preferences::default(), None),
        };
        let prefs_readable = prefs_error.is_none();
        masked.update(cx, |s, cx| s.set_value(prefs.masked.join(", "), window, cx));
        let mut this = Self {
            client: Client::default(),
            books: vec![Book::empty()],
            shown: vec![],
            current: 0,
            invalid: None,
            autosave: Task::ready(()),
            window: window.window_handle(),
            asking: false,
            opened: vec![],
            drafts: HashSet::new(),
            selected: None,
            back: None,
            edited_env: 0,
            env_name,
            masked,
            tab: PARAMS_TAB,
            response_tab: 0,
            sending: HashSet::new(),
            picked: HashSet::new(),
            sent: HashMap::new(),
            runs: vec![],
            reading: Task::ready(()),
            message: None,
            expanded: HashSet::new(),
            rows: vec![],
            rows_scroll: UniformListScrollHandle::new(),
            rename: None,
            drop: None,
            config: None,
            method,
            env_select,
            url,
            fields,
            params,
            headers,
            bulk: HashSet::new(),
            env_table,
            env_error: None,
            script: SCRIPTS_TAB,
            form,
            body_file,
            graphql: false,
            auth_fields: vec![],
            response,
            scope,
            prefs,
            prefs_open: false,
            prefs_readable,
            opened_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.focus.focus(window, cx);
        this.load_workspace(path, window, cx);
        if let Some(error) = prefs_error {
            this.message = Some(error.into());
        }
        this
    }

    fn set_tab_layout(&mut self, tabs: TabLayout, cx: &mut Context<Self>) {
        self.prefs.tabs = tabs;
        self.show_opened_tab();
        self.save_prefs(cx);
    }

    fn set_response_layout(&mut self, response: ResponseLayout, cx: &mut Context<Self>) {
        self.prefs.response = response;
        self.save_prefs(cx);
    }

    fn save_prefs(&mut self, cx: &mut Context<Self>) {
        let saved = match prefs::default_path() {
            Some(path) => self.prefs.save(&path),
            None => Err(anyhow::anyhow!("user folder not found")),
        };
        match saved {
            Ok(()) => self.prefs_readable = true,
            Err(e) => self.message = Some(format!("Preferences not saved: {e:#}").into()),
        }
        cx.notify();
    }

    /// Scrolls the open requests to the shown one.
    fn show_opened_tab(&self) {
        if let Some(position) = self.opened.iter().position(|key| Some(*key) == self.key()) {
            // Each group starts with the name of its collection, which counts in the list.
            let titles = self.opened[..=position].chunk_by(|a, b| a.book == b.book).count();
            self.opened_scroll.scroll_to_item(position + titles);
        }
    }

    /// Groups the tabs of a collection together, in the order the collections were opened.
    fn group_opened(&mut self) {
        let books: Vec<usize> = self.opened.iter().map(|key| key.book).collect();
        self.opened.sort_by_key(|key| books.iter().position(|book| *book == key.book));
    }

    /// Moves a tab to the place of another one of the same collection.
    fn move_tab(&mut self, dragged: Key, target: Key, cx: &mut Context<Self>) {
        let position = |key| self.opened.iter().position(|k| *k == key);
        if let (Some(from), Some(to)) = (position(dragged), position(target))
            && dragged.book == target.book
        {
            self.opened.remove(from);
            self.opened.insert(to, dragged);
            cx.notify();
        }
    }

    /// Tint of a collection; neutral for drafts created without a collection.
    fn book_color(&self, book: usize, cx: &App) -> Hsla {
        let rank = self.shown.iter().position(|b| *b == book);
        rank.map_or(cx.theme().muted_foreground, |rank| look::collection_color(rank, cx))
    }

    fn request(&self) -> Option<&Request> {
        match &self.collection().nodes[self.selected?].kind {
            Kind::Request(r) => Some(r),
            _ => None,
        }
    }

    /// Edits the shown request.
    fn edit_request(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Request)) {
        let Some(index) = self.selected else { return };
        if let Kind::Request(r) = &mut self.collection_mut().nodes[index].kind {
            change(r);
            self.touch_request(cx);
        }
    }

    /// Replaces the parameters or headers of the request.
    fn edit_pairs(&mut self, tab: usize, pairs: Vec<Pair>, cx: &mut Context<Self>) {
        if tab == PARAMS_TAB {
            self.edit_request(cx, |r| r.params = pairs);
        } else if let Some(index) = self.selected {
            self.collection_mut().nodes[index].headers = pairs;
            self.touch_request(cx);
        }
    }

    /// Shows the parameters or headers of the request, in the table and as text.
    fn load_pairs(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (pairs, table) = match tab {
            PARAMS_TAB => (self.request().map(|r| r.params.clone()), &self.params),
            _ => (self.selected.map(|i| self.collection().nodes[i].headers.clone()), &self.headers),
        };
        let pairs = pairs.unwrap_or_default();
        table.update(cx, |t, cx| t.load(edit::parts(&pairs), table::Content::Pairs, window, cx));
        self.fields[tab].load(to_lines(&pairs), window, cx);
        self.fields[tab].highlight(&self.scope.borrow(), cx);
    }

    /// Moves the parameters written in the URL to the table.
    fn import_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((url, params)) = self.request().and_then(|r| edit::split_query(&r.url, r.encode_url)) else { return };
        self.url.update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        self.edit_request(cx, |r| {
            r.url = url;
            r.params.extend(params);
        });
        self.load_pairs(PARAMS_TAB, window, cx);
    }

    /// Shows the request body in the editor that suits its type.
    fn load_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (kind, body) = self.request().map_or((BodyType::None, Body::None), |r| (BodyType::of(r), r.body.clone()));
        let (mut text, mut variables, mut parts, mut path) = (String::new(), String::new(), vec![], String::new());
        self.graphql = false;
        let content = if matches!(body, Body::Multipart(_)) { table::Content::Files } else { table::Content::Pairs };
        match body {
            Body::Text(t) => match edit::graphql_parts(&t).filter(|_| kind == BodyType::GraphQl) {
                Some(graphql) => {
                    self.graphql = true;
                    (text, variables) = graphql;
                }
                None => text = t,
            },
            Body::Form(form) => parts = edit::parts(&form),
            Body::Multipart(form) => parts = form,
            Body::File(file) => path = file,
            Body::None => {}
        }
        let language = body_language(kind).map_or("text", Language::highlighter);
        self.fields[BODY_TAB].state.update(cx, |s, cx| s.set_highlighter(language, cx));
        self.fields[BODY_TAB].load(text, window, cx);
        self.fields[VARIABLES].load(variables, window, cx);
        for i in [BODY_TAB, VARIABLES] {
            self.fields[i].highlight(&self.scope.borrow(), cx);
        }
        self.form.update(cx, |t, cx| t.load(parts, content, window, cx));
        self.body_file.update(cx, |s, cx| s.set_value(path, window, cx));
    }

    /// Indents the body, or the GraphQL variables. The change can be undone in the editor.
    fn format_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.request() else { return };
        let (field, language) = match body_language(BodyType::of(request)) {
            _ if self.graphql => (VARIABLES, Language::Json),
            Some(language @ (Language::Json | Language::Xml)) => (BODY_TAB, language),
            _ => return,
        };
        let text = self.fields[field].state.read(cx).value();
        if text.trim().is_empty() {
            return;
        }
        let formatted = match format::format(language, &text) {
            Ok(formatted) => formatted,
            Err(e) => {
                self.message = Some(format!("Not formatted: {e:#}.").into());
                cx.notify();
                return;
            }
        };
        self.message = None;
        if formatted != text.as_ref() {
            self.fields[field].state.update(cx, |s, cx| s.replace_all(formatted, window, cx));
            self.fields[field].highlight(&self.scope.borrow(), cx);
            self.touch_request(cx);
        }
        cx.notify();
    }

    /// Shows a response body in the response editor, with the colors of its language.
    fn show_body(&mut self, key: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        let sent = key.and_then(|key| self.sent.get(&key));
        let shown = sent.map(|s| s.shown.clone()).unwrap_or_default();
        let language = sent.and_then(|s| s.outcome.response.as_ref()).map_or(Language::Json, language);
        self.response.update(cx, |s, cx| {
            s.set_highlighter(language.highlighter(), cx);
            s.set_value(shown, window, cx);
        });
    }

    fn change_body_type(&mut self, kind: BodyType, window: &mut Window, cx: &mut Context<Self>) {
        // The current input is carried over to the new type.
        if !self.commit(cx) || self.request().is_none_or(|r| BodyType::of(r) == kind) {
            return;
        }
        let Some(key) = self.key() else { return };
        let apply = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            edit::set_body_type(&mut this.books[key.book].collection.nodes[key.node], kind);
            this.touch_target(Target::Node(key), cx);
            if this.key() == Some(key) {
                this.load_body(window, cx);
                this.load_pairs(HEADERS_TAB, window, cx);
            }
            cx.notify();
        };
        if self.request().is_some_and(|r| edit::body_type_erases(r, kind)) {
            let detail = format!("It cannot be converted to “{}”.", kind.label());
            self.ask("Clear the current body?", &detail, &["Clear", "Cancel"], window, cx, move |this, answer, window, cx| {
                if answer == 0 {
                    apply(this, window, cx);
                }
            });
        } else {
            apply(self, window, cx);
        }
    }

    fn choose_body_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.key();
        let paths = cx.prompt_for_paths(table::one_file());
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    if this.key() == selected && matches!(this.request(), Some(r) if matches!(r.body, Body::File(_))) {
                        this.remember_picked(&path);
                        let path = path.display().to_string();
                        this.edit_request(cx, |r| r.body = Body::File(path.clone()));
                        this.body_file.update(cx, |s, cx| s.set_value(path, window, cx));
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn collection(&self) -> &Collection {
        &self.books[self.current].collection
    }

    fn collection_mut(&mut self) -> &mut Collection {
        &mut self.books[self.current].collection
    }

    /// Shown request.
    fn key(&self) -> Option<Key> {
        self.selected.map(|node| Key { book: self.current, node })
    }

    /// Item whose authentication is shown.
    fn target(&self) -> Option<Target> {
        match self.config {
            Some(Config::Auth(target)) => Some(target),
            _ => self.key().map(Target::Node),
        }
    }

    fn auth(&self) -> &Value {
        match self.target() {
            Some(Target::Root(book)) => &self.books[book].collection.auth,
            Some(Target::Node(key)) => &self.books[key.book].collection.nodes[key.node].auth,
            _ => &Value::Null,
        }
    }

    /// Changes the authentication of an item and saves its collection.
    fn set_auth(&mut self, target: Target, cx: &mut Context<Self>, change: impl FnOnce(&mut Value)) {
        change(match target {
            Target::Root(book) => &mut self.books[book].collection.auth,
            Target::Node(Key { book, node }) => &mut self.books[book].collection.nodes[node].auth,
            Target::Workspace => return,
        });
        self.touch_target(target, cx);
    }

    fn edit_auth(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        if let Some(target) = self.target() {
            self.set_auth(target, cx, |auth| auth[key] = value);
        }
    }

    /// Shows settings in place of the request.
    fn show_config(&mut self, config: Config, window: &mut Window, cx: &mut Context<Self>) {
        let book = match config {
            Config::Auth(Target::Root(book) | Target::Node(Key { book, .. })) | Config::Scripts(book) => book,
            _ => self.current,
        };
        let shown = self.key();
        if self.config == Some(config) || !self.leave_config(window, cx) || !self.activate(book, window, cx) {
            return;
        }
        if shown.is_some() {
            self.back = shown;
        }
        self.config = Some(config);
        self.load_auth(window, cx);
        cx.notify();
    }

    /// Closes the settings. `false` if the environment being edited is invalid.
    fn leave_config(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(config) = self.config else { return true };
        if config == Config::Environments {
            if !self.commit(cx) {
                return false;
            }
            self.edit_env(self.books[self.current].env, window, cx);
        }
        self.config = None;
        self.load_auth(window, cx);
        cx.notify();
        true
    }

    /// Closes the settings and shows the last request again.
    fn close_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_config(window, cx) && self.selected.is_none() {
            let back = self.back.filter(|key| self.opened.contains(key)).or(self.opened.last().copied());
            if let Some(key) = back {
                self.select(key, window, cx);
            }
        }
    }

    /// Creates the fields of the request's authentication type.
    fn load_auth(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let auth = self.auth().clone();
        let fields = AUTH_TYPES.iter().find(|t| t.id == edit::auth_type(&auth)).map_or(&[][..], |t| t.fields);
        self.auth_fields = fields
            .iter()
            .map(|(key, label)| {
                let key = *key;
                let masked = key == "password";
                let value = auth[key].as_str().unwrap_or_default().to_owned();
                let hint = if key == "prefix" { "Bearer" } else { "" };
                let state = cx.new(|cx| InputState::new(window, cx).masked(masked).placeholder(hint).default_value(value));
                input::mark(&state, cx);
                let mut subscriptions = Vec::from(input::watch(&state, cx));
                subscriptions.push(cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        let value = json!(state.read(cx).value().as_ref());
                        this.edit_auth(key, value, cx);
                    }
                }));
                AuthField { label, state, masked, _subscriptions: subscriptions }
            })
            .collect();
    }

    fn change_auth_type(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target() else { return };
        if edit::auth_type(self.auth()) == id {
            return;
        }
        let apply = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.set_auth(target, cx, |auth| *auth = edit::new_auth(id));
            if this.target() == Some(target) {
                this.load_auth(window, cx);
            }
            cx.notify();
        };
        if edit::auth_is_filled(self.auth()) {
            let detail = "What you typed in will be lost.";
            self.ask("Change the authentication?", detail, &["Change", "Cancel"], window, cx, move |this, answer, window, cx| {
                if answer == 0 {
                    apply(this, window, cx);
                }
            });
        } else {
            apply(self, window, cx);
        }
    }

    /// Asks a question, then calls `then` with the index of the answer.
    fn ask(
        &mut self,
        message: &str,
        detail: &str,
        answers: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.asking {
            return;
        }
        self.asking = true;
        // The last answer is the cancellation, also triggered by Escape.
        let last = answers.len() - 1;
        let answers: Vec<_> = answers
            .iter()
            .enumerate()
            .map(|(i, a)| if i == last { PromptButton::cancel(*a) } else { PromptButton::new(*a) })
            .collect();
        let answer = window.prompt(PromptLevel::Warning, message, Some(detail), &answers, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                this.asking = false;
                if let Ok(answer) = answer {
                    then(this, answer, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.collection().envs.get(self.edited_env).and_then(|e| serde_json::to_string_pretty(&e.data).ok());
        self.fields[ENV_TAB].load(text.unwrap_or_default(), window, cx);
        self.load_env_table(window, cx);
        self.refresh_scope(cx);
    }

    /// Fills the table from the JSON text of the environment. `false` if that text is invalid.
    fn load_env_table(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.fields[ENV_TAB].state.read(cx).value();
        let vars = match serde_json::from_str(if text.trim().is_empty() { "{}" } else { &text }) {
            Ok(vars) => vars,
            Err(e) => {
                self.message = Some(format!("Environment: invalid JSON ({e})").into());
                return false;
            }
        };
        self.env_error = None;
        self.env_table.update(cx, |t, cx| t.load_vars(&vars, window, cx));
        true
    }

    fn toggle_env_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.env_table {
            // The text does not hold an invalid input yet: it would be lost.
            if self.env_error.is_some() {
                return;
            }
        } else if !self.load_env_table(window, cx) {
            cx.notify();
            return;
        }
        self.message = None;
        self.prefs.env_table = !self.prefs.env_table;
        self.save_prefs(cx);
    }

    /// Recomputes the visible variables, then their display everywhere.
    fn refresh_scope(&mut self, cx: &mut Context<Self>) {
        let live = serde_json::from_str(&self.fields[ENV_TAB].state.read(cx).value()).ok();
        let live = live.map(|vars| (self.edited_env, vars));
        *self.scope.borrow_mut() = Scope::new(self.collection(), self.selected, self.books[self.current].env, live);
        for i in TEMPLATED {
            self.fields[i].highlight(&self.scope.borrow(), cx);
        }
        // An unchanged chip can have a new value.
        for state in [&self.url, &self.body_file].into_iter().chain(self.auth_fields.iter().map(|f| &f.state)) {
            input::mark(state, cx);
            state.update(cx, |_, cx| cx.notify());
        }
        for table in [&self.params, &self.headers, &self.form, &self.env_table] {
            table.update(cx, |t, cx| t.refresh(cx));
        }
    }

    /// Empties the request fields, when none is shown.
    fn clear_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.runs.clear();
        for (i, _) in SCRIPTS {
            self.fields[i].load(String::new(), window, cx);
        }
        self.load_pairs(PARAMS_TAB, window, cx);
        self.load_pairs(HEADERS_TAB, window, cx);
        self.load_body(window, cx);
        self.load_auth(window, cx);
        self.url.update(cx, |s, cx| s.set_value("", window, cx));
        self.show_body(None, window, cx);
        self.refresh_scope(cx);
    }

    /// Closes a tab, after confirmation if an unsaved request would be lost.
    fn close_tab(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        // An invalid input also counts as content: the error does not need reporting here.
        if !self.is_draft(key) || (self.sync(cx).is_ok() && self.is_blank(key)) {
            return self.drop_tab(key, window, cx);
        }
        let question = format!("Close “{}” without saving?", self.node(key).name);
        let detail = "This request is in no collection: it will be lost.";
        self.ask(&question, detail, &["Close without saving", "Cancel"], window, cx, move |this, answer, window, cx| {
            if answer == 0 {
                this.drop_tab(key, window, cx);
            }
        });
    }

    fn drop_tab(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.opened.iter().position(|k| *k == key) else { return };
        if self.key() == Some(key) {
            // The neighbor from the same collection first.
            let neighbours = [self.opened.get(position + 1).copied(), self.opened[..position].last().copied()];
            let mut neighbours = neighbours.into_iter().flatten();
            let next = neighbours.clone().find(|k| k.book == key.book).or_else(|| neighbours.next());
            match next {
                Some(next) => self.select(next, window, cx),
                None if self.commit(cx) => self.clear_request(window, cx),
                None => {}
            }
            // An invalid environment prevents leaving the request.
            if self.key() == Some(key) {
                return;
            }
        }
        self.opened.remove(position);
        self.sent.remove(&key);
        self.drafts.remove(&key);
        self.drop_rename(key);
        cx.notify();
    }

    fn select(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_config(window, cx) {
            return;
        }
        if self.key() == Some(key) {
            self.show_in_tree(cx);
            return;
        }
        if !self.commit(cx) {
            return;
        }
        let node = &self.books[key.book].collection.nodes[key.node];
        let Kind::Request(r) = &node.kind else { return };
        let texts = [node.scripts.pre.clone(), node.scripts.after.clone()];
        let (method, url) = (r.method.clone(), r.url.clone());
        if !self.activate(key.book, window, cx) {
            return;
        }
        self.selected = Some(key.node);
        if !self.opened.contains(&key) {
            self.opened.push(key);
            self.group_opened();
        }
        self.show_opened_tab();
        for (field, text) in self.fields[SCRIPTS_TAB..].iter_mut().zip(texts) {
            field.load(text, window, cx);
        }
        self.load_pairs(PARAMS_TAB, window, cx);
        self.load_pairs(HEADERS_TAB, window, cx);
        self.load_body(window, cx);
        self.load_auth(window, cx);
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.method.update(cx, |s, cx| {
            let mut methods: Vec<Method> = METHODS.iter().map(|m| Method((*m).into())).collect();
            if !METHODS.contains(&method.as_str()) {
                methods.push(Method(method.clone().into()));
            }
            let row = methods.iter().position(|m| m.0.as_ref() == method).unwrap_or(0);
            s.set_items(methods, window, cx);
            s.set_selected_index(Some(IndexPath::new(row)), window, cx);
        });
        self.show_body(Some(key), window, cx);
        self.load_runs(key, window, cx);
        self.refresh_scope(cx);
        self.show_in_tree(cx);
        cx.notify();
    }

    /// Applies the editors to the in-memory collection. `false`, with a message, if an input is invalid.
    fn commit(&mut self, cx: &mut Context<Self>) -> bool {
        let result = self.sync(cx);
        let valid = result.is_ok();
        self.message = result.err().map(|(tab, error)| {
            self.tab = tab;
            error.into()
        });
        cx.notify();
        valid
    }

    /// Like `commit`, without changing anything on screen. An invalid input does not prevent applying the others;
    /// the error gives the tab concerned.
    fn sync(&mut self, cx: &App) -> Result<(), (usize, String)> {
        let mut result = Ok(());
        let collection = &mut self.books[self.current].collection;
        let previous = self.fields[ENV_TAB].loaded.clone();
        if let Some(error) = &self.env_error {
            result = Err((ENV_TAB, format!("Environment: {error}")));
        } else if let Some(text) = self.fields[ENV_TAB].changed(cx) {
            match serde_json::from_str(if text.trim().is_empty() { "{}" } else { &text }) {
                Ok(data) => collection.envs[self.edited_env].data = data,
                Err(e) => {
                    self.fields[ENV_TAB].loaded = previous;
                    result = Err((ENV_TAB, format!("Environment: invalid JSON ({e})")));
                }
            }
        }
        let Some(index) = self.selected else { return result };
        let node = &mut collection.nodes[index];
        if self.graphql {
            let previous = [BODY_TAB, VARIABLES].map(|i| self.fields[i].loaded.clone());
            let changed = [BODY_TAB, VARIABLES].map(|i| self.fields[i].changed(cx).is_some());
            if changed.contains(&true)
                && let Kind::Request(r) = &mut node.kind
                && let Body::Text(text) = &mut r.body
            {
                match edit::graphql_body(text, &self.fields[BODY_TAB].loaded, &self.fields[VARIABLES].loaded) {
                    Ok(body) => *text = body,
                    Err(e) => {
                        [self.fields[BODY_TAB].loaded, self.fields[VARIABLES].loaded] = previous;
                        result = result.and(Err((BODY_TAB, format!("GraphQL variables: invalid JSON ({e:#})"))));
                    }
                }
            }
        }
        let [body, params, headers, pre, after, ..] = &mut self.fields;
        if let Some(text) = headers.changed(cx) {
            node.headers = from_lines(&text);
        }
        if let Some(text) = pre.changed(cx) {
            node.scripts.pre = text.to_string();
        }
        if let Some(text) = after.changed(cx) {
            node.scripts.after = text.to_string();
        }
        if let Kind::Request(r) = &mut node.kind {
            r.url = self.url.read(cx).value().to_string();
            if let Some(method) = self.method.read(cx).selected_value() {
                r.method = method.to_string();
            }
            if let Some(text) = params.changed(cx) {
                r.params = from_lines(&text);
            }
            // In GraphQL, the editor only holds part of the body, applied above.
            if !self.graphql && let Some(text) = body.changed(cx) {
                r.body = Body::Text(text.to_string());
            }
        }
        result
    }

    /// Preferences button and its panel.
    fn preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const LAYOUTS: [TabLayout; 2] = [TabLayout::Vertical, TabLayout::Horizontal];
        const RESPONSES: [ResponseLayout; 2] = [ResponseLayout::Below, ResponseLayout::Beside];
        let view = cx.entity();
        let response = RESPONSES.iter().position(|l| *l == self.prefs.response);
        let selected = LAYOUTS.iter().position(|l| *l == self.prefs.tabs);
        Popover::new("preferences")
            .open(self.prefs_open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.prefs_open = *open;
                cx.notify();
            }))
            .trigger(Button::new("edit-preferences").ghost().small().icon(IconName::Settings).tooltip("Preferences (Ctrl+,)"))
            .content(move |_, _, cx| {
                let (view, response_view, privacy_view) = (view.clone(), view.clone(), view.clone());
                v_flex()
                    .w(px(250.))
                    .gap_2()
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Preferences"))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Open requests"))
                    .child(
                        RadioGroup::vertical("tab-layout")
                            .selected_index(selected)
                            .child(Radio::new("vertical").label("Vertical tabs, on the right"))
                            .child(Radio::new("horizontal").label("Horizontal tabs, on top"))
                            .on_change(move |index, _, cx| {
                                view.update(cx, |this, cx| this.set_tab_layout(LAYOUTS[*index], cx));
                            }),
                    )
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Response"))
                    .child(
                        RadioGroup::vertical("response-layout")
                            .selected_index(response)
                            .child(Radio::new("below").label("Below the request"))
                            .child(Radio::new("beside").label("Beside the request"))
                            .on_change(move |index, _, cx| {
                                response_view.update(cx, |this, cx| this.set_response_layout(RESPONSES[*index], cx));
                            }),
                    )
                    .child(Button::new("privacy").small().h(theme::FIELD).label("History and security…").on_click(move |_, window, cx| {
                        privacy_view.update(cx, |this, cx| {
                            this.prefs_open = false;
                            this.show_config(Config::Privacy, window, cx);
                        });
                    }))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(concat!("Sendwright v", env!("CARGO_PKG_VERSION"))))
            })
    }

    /// Open requests, as vertical or horizontal tabs.
    fn opened_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs = vec![];
        for group in self.opened.chunk_by(|a, b| a.book == b.book) {
            tabs.push(self.group_title(group[0].book, tabs.is_empty(), cx).into_any_element());
            tabs.extend(group.iter().map(|key| self.opened_tab(*key, cx).into_any_element()));
        }
        let pane = div().id("opened").flex().track_scroll(&self.opened_scroll).children(tabs);
        let add = Button::new("new-draft").ghost().small().icon(IconName::Plus)
            .tooltip("New request, without saving it (Ctrl+N)")
            .on_click(cx.listener(|this, _, window, cx| this.new_draft(window, cx)));
        match self.prefs.tabs {
            TabLayout::Vertical => v_flex()
                .size_full()
                .p(theme::GAP)
                .child(
                    h_flex().flex_none().justify_between().pl_2().py_1()
                        .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Open requests"))
                        .child(add),
                )
                .child(pane.flex_col().gap_1().flex_1().min_h_0().w_full().overflow_y_scroll()),
            // The wheel also scrolls horizontal tabs.
            TabLayout::Horizontal => {
                h_flex().flex_none().w_full().p(theme::GAP).pb_0().gap_1().child(pane.min_w_0().gap_1().overflow_x_scroll()).child(add.flex_none())
            }
        }
    }

    /// Collection name above its tabs, or to their left.
    fn group_title(&self, book: usize, first: bool, cx: &App) -> Div {
        let name = if book == 0 { "No collection".to_owned() } else { self.books[book].name() };
        h_flex()
            .flex_none()
            .gap_2()
            .px_2()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .map(|el| match self.prefs.tabs {
                TabLayout::Vertical => el.w_full().h(px(24.)).when(!first, |el| el.mt_2()),
                TabLayout::Horizontal => el.h(px(34.)).max_w(px(180.)).when(!first, |el| el.ml_2()),
            })
            .child(look::collection_dot(self.book_color(book, cx)))
            .child(div().min_w_0().truncate().child(name))
    }

    fn opened_tab(&self, key: Key, cx: &mut Context<Self>) -> impl IntoElement {
        let rename = self.name_input(Target::Node(key), true, cx);
        let draft = self.is_draft(key);
        let theme = cx.theme();
        let collection = &self.books[key.book].collection;
        let node = &collection.nodes[key.node];
        let method = match &node.kind {
            Kind::Request(r) => r.method.as_str(),
            _ => "—",
        };
        let selected = self.key() == Some(key) && self.config.is_none();
        let hover = theme.accent;
        let path = match (draft, key.book) {
            (true, 0) => "Unsaved request".to_owned(),
            (true, book) => format!("Unsaved request, using the environment of “{}”", self.books[book].name()),
            _ => {
                let mut path = vec![collection.name.as_str()];
                path.extend(collection.ancestors(key.node).into_iter().map(|i| collection.nodes[i].name.as_str()));
                path.push(&node.name);
                path.join(" / ")
            }
        };
        let path = SharedString::from(path);
        let group = SharedString::from(format!("opened-{}-{}", key.book, key.node));
        let tab = h_flex()
            .id(group.clone())
            .group(group.clone())
            .flex_none()
            .h(px(34.))
            .pl_2()
            .pr_1()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .rounded(theme.radius)
            .map(|el| match self.prefs.tabs {
                TabLayout::Vertical => el.w_full(),
                TabLayout::Horizontal => el.min_w(px(120.)).max_w(px(260.)),
            })
            .map(|el| match selected {
                true => el.font_weight(FontWeight::SEMIBOLD).bg(match self.prefs.tabs {
                    TabLayout::Vertical => theme::selected(cx),
                    TabLayout::Horizontal => theme.background,
                }),
                false => el.text_color(theme.muted_foreground).hover(move |s| s.bg(hover)),
            })
            .child(look::method_tag(method))
            .when(self.sending.contains(&key), |el| el.child(Spinner::new().xsmall()));
        if let Some(input) = rename {
            // Wide enough to read the name, even in a narrow horizontal tab.
            return tab.when(self.prefs.tabs == TabLayout::Horizontal, |el| el.w(px(260.))).child(input);
        }
        let name = SharedString::from(node.name.clone());
        let drop_mark = theme::selected(cx);
        tab.on_drag(DraggedTab(key), move |_, grip, _, cx| cx.new(|_| DragLabel { name: name.clone(), grip }))
            // Tabs stay grouped by collection.
            .drag_over::<DraggedTab>(move |style, dragged, _, _| {
                if dragged.0.book == key.book && dragged.0 != key { style.bg(drop_mark) } else { style }
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| this.move_tab(dragged.0, key, cx)))
            .child(div().flex_auto().min_w_0().truncate().when(draft, |el| el.italic()).child(node.name.clone()))
            .child(
                div().when(!selected, |el| el.invisible().group_hover(group, |s| s.visible())).child(
                    Button::new("close").ghost().xsmall().icon(IconName::Close).on_click(
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(key, window, cx);
                        }),
                    ),
                ),
            )
            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| match event.click_count() {
                // The first click has already shown the request.
                2 => this.rename_tab(key, window, cx),
                1 => this.select(key, window, cx),
                _ => {}
            }))
            .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_tab(key, window, cx)))
    }

    /// What the `tab` tab of the request contains, including the current input.
    fn content(&self, tab: usize, cx: &App) -> Content {
        let enabled = |pairs: &[Pair]| Content::count(pairs.iter().filter(|p| !p.disabled).count());
        if tab == AUTH_TAB {
            let auth = self.auth();
            return Content::present(!matches!(edit::auth_type(auth), "" | "none") && auth["disabled"] != true);
        }
        let text = self.fields[tab].state.read(cx).value();
        match (tab, self.request().map(|r| (&r.params, &r.body))) {
            (BODY_TAB, Some((_, Body::Multipart(parts)))) => Content::count(parts.iter().filter(|p| !p.disabled).count()),
            (BODY_TAB, Some((_, Body::File(path)))) => Content::present(!path.is_empty()),
            (BODY_TAB, Some((_, Body::Form(form)))) => enabled(form),
            (PARAMS_TAB, Some((params, _))) => enabled(params),
            (HEADERS_TAB, _) => self.selected.map_or(Content::Empty, |i| enabled(&self.collection().nodes[i].headers)),
            (SCRIPTS_TAB, _) => Content::present(SCRIPTS.iter().any(|(i, _)| self.has_text(*i, cx))),
            (ENV_TAB, _) => Content::present(!matches!(text.trim(), "" | "{}")),
            _ => Content::present(!text.trim().is_empty()),
        }
    }

    fn has_text(&self, field: usize, cx: &App) -> bool {
        !self.fields[field].state.read(cx).value().trim().is_empty()
    }

    fn editor(&self, field: usize) -> Div {
        div().flex_1().min_h_0().child(Editor::new(&self.fields[field].state).appearance(false).h_full())
    }

    fn params_tab(&self, request: &Request, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let preview = self.scope.borrow().url(request);
        let url = SharedString::from(preview.clone().unwrap_or_default());
        let (text, color) = match preview {
            Ok(url) => (url, theme.foreground),
            Err(error) => (error, theme.danger),
        };
        let importable = edit::split_query(&request.url, request.encode_url).is_some_and(|(_, params)| !params.is_empty());
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                v_flex()
                    .flex_none()
                    .gap_1()
                    .p_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .h(px(20.))
                            .justify_between()
                            .child(div().text_xs().text_color(theme.muted_foreground).child("URL preview"))
                            .when(!url.is_empty(), |el| el.child(Clipboard::new("copy-url").value(url).tooltip("Copy URL"))),
                    )
                    .child(
                        div()
                            .id("url-preview")
                            .max_h(px(90.))
                            .overflow_y_scroll()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(color)
                            .child(text),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        Button::new("import-query").small().h(theme::FIELD).label("Import from URL").disabled(!importable)
                            .tooltip("Moves the parameters written in the URL to this list")
                            .on_click(cx.listener(|this, _, window, cx| this.import_query(window, cx))),
                    )
                    .child(self.bulk_button(PARAMS_TAB, cx)),
            )
            .child(self.pairs(PARAMS_TAB, cx))
    }

    fn bulk_button(&self, tab: usize, cx: &mut Context<Self>) -> Button {
        let label = if self.bulk.contains(&tab) { "Table edit" } else { "Bulk edit" };
        Button::new("bulk").small().h(theme::FIELD).label(label).on_click(cx.listener(move |this, _, window, cx| {
            if !this.bulk.remove(&tab) {
                this.bulk.insert(tab);
            }
            this.load_pairs(tab, window, cx);
            cx.notify();
        }))
    }

    /// Parameters or headers, as a table or as text.
    fn pairs(&self, tab: usize, cx: &App) -> Div {
        let table = if tab == PARAMS_TAB { &self.params } else { &self.headers };
        let pane = v_flex().flex_1().min_h_0().gap_2();
        match self.bulk.contains(&tab) {
            true => pane.child(line_hint(cx)).child(self.editor(tab)),
            false => pane.child(div().flex_1().min_h_0().child(table.clone())),
        }
    }

    fn headers_tab(&self, cx: &mut Context<Self>) -> Div {
        let button = h_flex().flex_none().child(self.bulk_button(HEADERS_TAB, cx));
        v_flex().flex_1().min_h_0().gap_2().child(button).child(self.pairs(HEADERS_TAB, cx))
    }

    fn scripts_tab(&self, cx: &mut Context<Self>) -> Div {
        let tabs = TabBar::new("script-tabs")
            .segmented()
            .small()
            .selected_index(SCRIPTS.iter().position(|(i, _)| *i == self.script).unwrap_or(0))
            .children(SCRIPTS.iter().map(|(i, label)| {
                Tab::new().label(*label).when_some(Content::present(self.has_text(*i, cx)).badge(cx), |tab, badge| tab.suffix(badge))
            }))
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.script = SCRIPTS[*index].0;
                cx.notify();
            }));
        v_flex().flex_1().min_h_0().gap_2().child(h_flex().flex_none().child(tabs)).child(self.editor(self.script))
    }

    fn env_tab(&self, cx: &mut Context<Self>) -> Div {
        let table = self.prefs.env_table;
        let button = Button::new("env-table")
            .small()
            .h(theme::FIELD)
            .label(if table { "JSON edit" } else { "Table edit" })
            .disabled(self.env_error.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_env_table(window, cx)));
        let error = self.env_error.clone().map(|e| div().text_sm().text_color(cx.theme().danger).child(format!("Not saved: {e}.")));
        let managing = self.config == Some(Config::Environments);
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(h_flex().flex_none().gap_2().child(button).when(!managing && self.current != 0, |el| {
                let name = self.collection().env_label(self.edited_env);
                el.child(
                    Button::new("manage-envs").small().h(theme::FIELD).label("Manage environments…")
                        .on_click(cx.listener(|this, _, window, cx| this.show_config(Config::Environments, window, cx))),
                )
                .child(div().min_w_0().truncate().text_sm().text_color(cx.theme().muted_foreground).child(name))
            }))
            .children(error)
            .child(if table { div().flex_1().min_h_0().child(self.env_table.clone()) } else { self.editor(ENV_TAB) })
    }

    /// Body type choice, at the end of the tabs.
    fn body_menu(&self, request: &Request, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let kind = BodyType::of(request);
        let view = cx.entity();
        Button::new("body-type").ghost().small().label(kind.label()).dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for (group, types) in BODY_TYPES {
                menu = menu.label(group);
                for choice in types {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(choice.label()).checked(*choice == kind).on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.change_body_type(*choice, window, cx));
                    }));
                }
            }
            menu
        })
    }

    /// Shown when the editor holds a language that can be indented.
    fn format_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let request = self.request()?;
        (self.graphql || matches!(BodyType::of(request), BodyType::Json | BodyType::Xml)).then(|| {
            let tooltip = if self.graphql { "Indents the variables" } else { "Indents the body" };
            Button::new("format-body").ghost().small().label("Format").tooltip(tooltip)
                .on_click(cx.listener(|this, _, window, cx| this.format_body(window, cx)))
        })
    }

    fn body_tab(&self, request: &Request, cx: &mut Context<Self>) -> Div {
        let kind = BodyType::of(request);
        let muted = cx.theme().muted_foreground;
        let pane = v_flex().flex_1().min_h_0().gap_2();
        match &request.body {
            Body::Form(_) | Body::Multipart(_) => pane.child(div().flex_1().min_h_0().child(self.form.clone())),
            Body::File(_) => pane.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(theme::field(input::view(&self.body_file, &self.scope).small(), cx)))
                    .child(
                        Button::new("choose-body").small().h(theme::FIELD).label("Choose…")
                            .on_click(cx.listener(|this, _, window, cx| this.choose_body_file(window, cx))),
                    ),
            ),
            Body::None if kind == BodyType::None => {
                pane.child(div().text_sm().text_color(muted).child("This request sends no body."))
            }
            _ if self.graphql => pane
                .child(self.editor(BODY_TAB))
                .child(div().text_xs().text_color(muted).child("Variables (JSON)"))
                .child(self.editor(VARIABLES).max_h(px(200.))),
            _ => pane.child(self.editor(BODY_TAB)),
        }
    }

    fn auth_editor(&self, target: Target, cx: &mut Context<Self>) -> Div {
        let auth = self.auth();
        let id = edit::auth_type(auth).to_owned();
        let view = cx.entity();
        let root = matches!(target, Target::Root(_));
        let label = if root && id.is_empty() { edit::auth_label("none") } else { edit::auth_label(&id) };
        let menu = Button::new("auth-type").small().h(theme::FIELD).label(label).dropdown_caret(true).dropdown_menu({
            let id = id.clone();
            move |mut menu, _, _| {
                let types: Vec<&str> = AUTH_TYPES.iter().map(|t| t.id).collect();
                // The root has no parent to inherit from.
                let others = if root { &["none"][..] } else { &["", "none"] };
                for (group, choices) in [("Authentication types", &types[..]), ("Other", others)] {
                    menu = menu.label(group);
                    for choice in choices {
                        let (view, choice) = (view.clone(), *choice);
                        menu = menu.item(PopupMenuItem::new(edit::auth_label(choice)).checked(choice == id).on_click(
                            move |_, window, cx| view.update(cx, |this, cx| this.change_auth_type(choice, window, cx)),
                        ));
                    }
                }
                menu
            }
        });
        let muted = cx.theme().muted_foreground;
        let own = !matches!(id.as_str(), "" | "none");
        let disabled = auth["disabled"] == true;
        let note = match id.as_str() {
            "" | "none" if root => None,
            "none" => Some("No authentication is sent, even if a parent defines one.".to_owned()),
            "" => Some(self.inherited(target)),
            _ if disabled => Some(format!("Disabled. {}", self.inherited(target))),
            _ if !AUTH_TYPES.iter().any(|t| t.id == id) => {
                Some("This type is kept in the file, but sending will fail.".to_owned())
            }
            _ => None,
        };
        let line = |label: &'static str| {
            h_flex().w_full().max_w(px(560.)).gap_2().child(div().flex_none().w(px(110.)).text_sm().text_color(muted).child(label))
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(h_flex().flex_none().gap_3().child(menu).when(own, |el| {
                el.child(
                    Checkbox::new("auth-enabled").label("Enabled").checked(!disabled)
                        .on_change(cx.listener(|this, on: &bool, _, cx| this.edit_auth("disabled", json!(!*on), cx))),
                )
            }))
            .children(self.auth_fields.iter().map(|field| {
                let input = theme::field(input::view(&field.state, &self.scope).small(), cx);
                line(field.label).child(div().flex_1().min_w_0().child(if field.masked { input.mask_toggle() } else { input }))
            }))
            .when(id == "apikey", |el| {
                let place = auth["addTo"].as_str().unwrap_or("header").to_owned();
                let label = KEY_PLACES.iter().find(|(p, _)| *p == place).map_or(place.clone(), |(_, label)| (*label).into());
                let view = cx.entity();
                el.child(line("Add to").child(Button::new("key-place").small().h(theme::FIELD).label(label).dropdown_caret(true).dropdown_menu(
                    move |mut menu, _, _| {
                        for (value, label) in KEY_PLACES {
                            let view = view.clone();
                            menu = menu.item(PopupMenuItem::new(label).checked(value == place).on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.edit_auth("addTo", json!(value), cx));
                            }));
                        }
                        menu
                    },
                )))
            })
            .when_some(note, |el, note| el.child(div().text_sm().text_color(muted).child(note)))
    }

    /// Sentence describing the authentication received from the parent.
    fn inherited(&self, target: Target) -> String {
        let Target::Node(key) = target else { return String::new() };
        match edit::inherited_auth(&self.books[key.book].collection, key.node) {
            Some((_, "none")) | None => "No parent defines an authentication.".into(),
            Some((name, id)) => format!("“{name}” provides the authentication: {}.", edit::auth_label(id)),
        }
    }

    /// Method, URL and send button, in a single field.
    fn url_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let save = self.save_draft_button(cx);
        let theme = cx.theme();
        let none = self.selected.is_none();
        let focused = self.url.focus_handle(cx).is_focused(window);
        // The button follows the rounding of the field, minus the border.
        let corner = theme.radius_lg - px(1.);
        div().flex_none().w_full().p(theme::GAP).child(
            theme::panel(cx)
                .flex()
                .items_center()
                .h(px(42.))
                .when(focused, |el| el.border_color(theme.ring))
                .child(div().flex_none().w(px(112.)).child(Select::new(&self.method).appearance(false).disabled(none)))
                .child(div().flex_none().w(px(1.)).h_full().bg(theme.border))
                .child(div().flex_1().min_w_0().child(input::view(&self.url, &self.scope).appearance(false).disabled(none)))
                .children(save)
                .child(
                    Button::new("send").primary().label("Send").loading(self.is_sending()).disabled(none)
                        .rounded(ButtonRounded::None)
                        .rounded_r(corner)
                        .h_full()
                        .px_6()
                        .font_weight(FontWeight::BOLD)
                        .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                ),
        )
    }

    fn request_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match (self.tab, self.selected, self.request()) {
            (ENV_TAB, ..) if self.current != 0 => self.env_tab(cx),
            (PARAMS_TAB, _, Some(request)) => self.params_tab(request, cx),
            (BODY_TAB, _, Some(request)) => self.body_tab(request, cx),
            (AUTH_TAB, Some(node), _) => self.auth_editor(Target::Node(Key { book: self.current, node }), cx),
            (HEADERS_TAB, Some(_), _) => self.headers_tab(cx),
            (SCRIPTS_TAB, Some(_), _) => self.scripts_tab(cx),
            (ENV_TAB, Some(_), _) => div().flex_1().text_sm().child("This request has no environment: no collection is open."),
            _ => div().flex_1().text_sm().child("Choose a request in the list on the left, or create one with Ctrl+N."),
        };
        let body_menu = self.request().filter(|_| self.tab == BODY_TAB).map(|request| self.body_menu(request, cx));
        div().size_full().p(theme::GAP).child(theme::panel(cx).flex().flex_col().size_full()
            .child(
                TabBar::new("request-tabs").underline().flex_none().px_3().menu(true).selected_index(TABS.iter().position(|(tab, _)| *tab == self.tab).unwrap_or(0))
                    .children(TABS.iter().map(|(tab, label)| {
                        Tab::new().label(*label).when_some(self.content(*tab, cx).badge(cx), |tab, badge| tab.suffix(badge))
                    }))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.tab = TABS[*index].0;
                        cx.notify();
                    }))
                    .when_some(body_menu, |bar, menu| {
                        let format = self.format_button(cx);
                        bar.suffix(h_flex().flex_none().gap_1().ml_1().pl_1().border_l_1().border_color(cx.theme().border).children(format).child(menu))
                    }),
            )
            .child(v_flex().flex_1().min_h_0().p_2().child(content)))
    }

    fn response_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let sent = self.key().and_then(|key| self.sent.get(&key));
        let outcome = sent.map(|s| &s.outcome);
        let response = outcome.and_then(|o| o.response.as_ref());
        let status = match (self.is_sending(), response) {
            (true, _) => div().child("Sending…"),
            (_, Some(r)) => h_flex()
                .gap_4()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if r.status < 400 { theme.success } else { theme.danger })
                        .child(format!("{} {}", r.status, r.reason)),
                )
                .child(format!("{} ms", r.elapsed.as_millis()))
                .child(size(sent.map_or(0, |s| s.size)))
                .children(sent.map(|s| runs::date(s.at))),
            _ => div().text_color(theme.muted_foreground).child("No response"),
        };
        let headers: Vec<AnyElement> = response.into_iter().flat_map(|r| &r.headers)
            .map(|(k, v)| div().child(format!("{k}: {v}")).into_any_element())
            .collect();
        let html = sent.filter(|s| s.outcome.response.as_ref().is_some_and(|r| language(r) == Language::Html));
        let preview = html.map(|s| (s.at, s.shown.clone()));
        let traces = outcome.map_or(0, |o| o.calls.len() + o.logs.len());
        // The preview tab only exists for HTML: another response shows its body.
        let tab = if self.response_tab == PREVIEW_TAB && preview.is_none() { 0 } else { self.response_tab };
        div().size_full().p(theme::GAP).child(theme::panel(cx).flex().flex_col().size_full()
            .child(
                TabBar::new("response-tabs").underline().flex_none().px_3().selected_index(tab)
                    .child(Tab::new().label("Response"))
                    .child(
                        Tab::new().label("Headers")
                            .when_some(Content::count(response.map_or(0, |r| r.headers.len())).badge(cx), |tab, badge| tab.suffix(badge)),
                    )
                    .child(Tab::new().label("History").when_some(Content::count(self.runs.len()).badge(cx), |tab, badge| tab.suffix(badge)))
                    .child(Tab::new().label("Console").when_some(Content::count(traces).badge(cx), |tab, badge| tab.suffix(badge)))
                    .when(preview.is_some(), |bar| bar.child(Tab::new().label("Preview")))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.response_tab = *index;
                        cx.notify();
                    }))
                    .suffix(status.flex_none().pl_3().text_sm().text_color(theme.muted_foreground)),
            )
            .when_some(outcome.and_then(|o| o.error.clone()), |el, error| {
                el.child(div().flex_none().px_3().pt_2().text_sm().text_color(theme.danger).child(error))
            })
            .when(outcome.is_some_and(|o| o.scripts_skipped), |el| {
                let note = "Scripts are turned off: those of this request did not run.";
                el.child(div().flex_none().px_3().pt_2().text_sm().text_color(theme.warning).child(note))
            })
            .child(v_flex().flex_1().min_h_0().p_2().child(if let (PREVIEW_TAB, Some((at, html))) = (tab, preview) {
                html_preview(at, html).into_any_element()
            } else if tab == CONSOLE_TAB {
                self.console_tab(cx).into_any_element()
            } else if tab == runs::TAB {
                self.runs_tab(cx).into_any_element()
            } else if tab == 0 {
                div().flex_1().min_h_0().child(Editor::new(&self.response).appearance(false).h_full().readonly(true)).into_any_element()
            } else {
                v_flex()
                    .id("response-headers")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .overflow_y_scroll()
                    .text_sm()
                    .font_family(cx.theme().mono_font_family.clone())
                    .children(headers)
                    .into_any_element()
            })))
    }
}

impl LiteApp {
    /// What the scripts did: the requests they sent, then what they printed.
    fn console_tab(&self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let outcome = self.key().and_then(|key| self.sent.get(&key)).map(|s| &s.outcome);
        let heading = |text: &'static str| div().flex_none().font_weight(FontWeight::SEMIBOLD).child(text);
        let calls: Vec<_> = outcome
            .into_iter()
            .flat_map(|o| &o.calls)
            .map(|call| {
                let (status, color) = match call.status {
                    Some(status) if status < 400 => (status.to_string(), theme.success),
                    Some(status) => (status.to_string(), theme.danger),
                    None => ("Failed".into(), theme.danger),
                };
                let error = call.error.as_ref().map(|e| div().w_full().text_color(theme.danger).child(e.clone()));
                v_flex()
                    .flex_none()
                    .w_full()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .child(look::method_tag(&call.method))
                            .child(div().flex_none().w(px(45.)).text_color(color).child(status))
                            .child(div().flex_none().w(px(70.)).text_color(theme.muted_foreground).child(format!("{} ms", call.elapsed.as_millis())))
                            .child(div().flex_1().min_w_0().child(call.url.clone())),
                    )
                    .children(error)
            })
            .collect();
        let logs: Vec<_> = outcome
            .into_iter()
            .flat_map(|o| &o.logs)
            .map(|log| {
                let color = match log.level.as_str() {
                    "error" => theme.danger,
                    "warn" => theme.warning,
                    _ => theme.foreground,
                };
                div().flex_none().w_full().text_color(color).child(log.text.clone())
            })
            .collect();
        let empty = calls.is_empty() && logs.is_empty();
        v_flex()
            .id("console")
            .flex_1()
            .min_h_0()
            .gap_1()
            .overflow_y_scroll()
            .text_sm()
            .when(empty, |el| el.child(div().text_color(theme.muted_foreground).child("The scripts sent no request and printed nothing.")))
            .when(!calls.is_empty(), |el| el.child(heading("Requests sent by the scripts")).children(calls))
            .when(!logs.is_empty(), |el| el.child(heading("Console output")).children(logs))
    }
}

impl Render for LiteApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.config {
            Some(Config::Auth(target)) => self.config_pane(target, cx).into_any_element(),
            Some(Config::Environments) => self.environments_pane(cx).into_any_element(),
            Some(Config::Scripts(book)) => self.scripts_pane(book, cx).into_any_element(),
            Some(Config::Privacy) => self.privacy_pane(cx).into_any_element(),
            None => {
                // One identifier per layout: sizes set in one do not apply to the other.
                let group = match self.prefs.response {
                    ResponseLayout::Below => v_resizable("request-over-response"),
                    ResponseLayout::Beside => h_resizable("request-response"),
                };
                let panes = group
                    .with_handle_appearance(look::resize_handle())
                    .child(resizable_panel().child(self.request_pane(cx)))
                    .child(resizable_panel().child(self.response_pane(cx)));
                v_flex().size_full().child(self.url_bar(window, cx)).child(div().flex_1().min_h_0().child(panes)).into_any_element()
            }
        };
        let opened = self.opened_pane(cx);
        let content = match self.prefs.tabs {
            TabLayout::Vertical => h_resizable("content-tabs")
                .with_handle_appearance(look::resize_handle())
                .child(resizable_panel().child(content))
                .child(resizable_panel().size(px(210.)).child(opened))
                .into_any_element(),
            TabLayout::Horizontal => {
                v_flex().size_full().child(opened).child(div().flex_1().min_h_0().child(content)).into_any_element()
            }
        };
        let panes = h_resizable("panes")
            .with_handle_appearance(look::resize_handle())
            .child(resizable_panel().size(px(270.)).child(self.sidebar(cx)))
            .child(resizable_panel().child(content));
        v_flex()
            .size_full()
            .key_context("Sendwright")
            .track_focus(&self.focus)
            .p(theme::GAP)
            .bg(theme::ground(cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save_now(window, cx);
                this.save_shown_draft(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewDraft, window, cx| this.new_draft(window, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.pick_files(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.config.is_some() {
                    this.close_config(window, cx);
                } else if let Some(key) = this.key() {
                    this.close_tab(key, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EditPreferences, _, cx| {
                this.prefs_open = !this.prefs_open;
                cx.notify();
            }))
            .when_some(self.message.clone(), |el, message| {
                el.child(div().p_2().text_sm().text_color(cx.theme().warning).child(message))
            })
            .child(div().flex_1().min_h_0().child(panes))
    }
}

fn main() {
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        // Windows draws its own questions.
        if !cfg!(windows) {
            cx.set_prompt_builder(prompt::render);
        }
        let xml = tree_sitter_xml::LANGUAGE_XML.into();
        LanguageRegistry::singleton()
            .register("xml", &GrammarConfig::new("xml", xml, vec![], tree_sitter_xml::XML_HIGHLIGHT_QUERY, "", ""));
        cx.bind_keys([
            KeyBinding::new("ctrl-enter", Send, None),
            KeyBinding::new("ctrl-o", Open, None),
            KeyBinding::new("ctrl-s", Save, None),
            KeyBinding::new("ctrl-n", NewDraft, None),
            KeyBinding::new("ctrl-w", CloseTab, None),
            KeyBinding::new("ctrl-,", EditPreferences, None),
        ]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size_of_window(), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some(concat!("Sendwright v", env!("CARGO_PKG_VERSION")).into()), ..Default::default() }),
            // Links the window to `assets/linux/sendwright.desktop`, for its name and icon.
            app_id: Some("sendwright".into()),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            theme::install(window, cx);
            cx.new(|cx| LiteApp::new(path, window, cx))
        })
        .detach_and_log_err(cx);
    });
}

fn size_of_window() -> Size<Pixels> {
    gpui_kit::size(px(1400.), px(850.))
}
