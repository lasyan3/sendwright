#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Interface GPUI. Usage : `insomnia-lite [export.yaml]`.
mod input;
mod look;
mod sidebar;
mod table;
mod theme;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Sizable as _, Theme,
    button::{Button, ButtonRounded, ButtonVariants as _},
    checkbox::Checkbox,
    clipboard::Clipboard,
    h_flex,
    input::{
        Editor, EditorState, InputEvent, InputState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
        TextDecoration, TextDecorationCollection,
    },
    menu::{DropdownMenu as _, PopupMenuItem},
    popover::Popover,
    radio::{Radio, RadioGroup},
    resizable::{h_resizable, resizable_panel, v_resizable},
    select::{Select, SelectEvent, SelectState},
    tab::{Tab, TabBar},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    edit::{self, AUTH_TYPES, BODY_TYPES, BodyType, KEY_PLACES},
    http::Client,
    model::{Body, Collection, Kind, Pair, Request},
    pipeline::{self, Outcome},
    prefs::{self, Preferences, ResponseLayout, TabLayout},
    save::Document,
    vars::{Scope, tags},
};
use look::{Content, Method, SharedScope};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};
use sidebar::Rename;
use table::{Edited, Table};

actions!(insomnia_lite, [Send, Open, Save, CloseTab, EditPreferences]);

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
/// Onglets de la requête, dans l'ordre d'affichage. Les numéros sont aussi ceux de `fields`, sauf `AUTH_TAB`.
const TABS: [(usize, &str); 6] = [
    (PARAMS_TAB, "Paramètres"),
    (BODY_TAB, "Corps"),
    (AUTH_TAB, "Auth"),
    (HEADERS_TAB, "En-têtes"),
    (SCRIPTS_TAB, "Scripts"),
    (ENV_TAB, "Env."),
];
const BODY_TAB: usize = 0;
const PARAMS_TAB: usize = 1;
const HEADERS_TAB: usize = 2;
const SCRIPTS_TAB: usize = 3;
const ENV_TAB: usize = 5;
const AUTH_TAB: usize = 7;
/// Éditeurs de l'onglet Scripts.
const SCRIPTS: [(usize, &str); 2] = [(SCRIPTS_TAB, "Avant la requête"), (4, "Après la réponse")];
/// Éditeur des variables GraphQL, affiché sous le corps.
const VARIABLES: usize = 6;
/// Éditeurs dont le texte peut contenir des variables `{{ … }}`.
const TEMPLATED: [usize; 5] = [BODY_TAB, PARAMS_TAB, HEADERS_TAB, ENV_TAB, VARIABLES];
/// Au-delà, seul le début de la réponse est affiché (la réponse complète reste accessible aux scripts).
const MAX_SHOWN: usize = 5 * 1024 * 1024;

/// Éditeur et texte chargé : seul un texte modifié est réécrit dans la collection.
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

    /// Colore les variables du texte, en rouge si elles sont introuvables.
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

/// Dernier envoi d'une requête ouverte, conservé tant que son onglet existe.
struct Sent {
    outcome: Outcome,
    /// Corps de la réponse mis en forme.
    shown: SharedString,
}

/// Champ de texte de l'authentification.
struct AuthField {
    label: &'static str,
    state: Entity<InputState>,
    masked: bool,
    _subscriptions: Vec<Subscription>,
}

/// Élément dont on règle l'authentification.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Root,
    Node(usize),
}

struct LiteApp {
    client: Client,
    collection: Collection,
    document: Option<Document>,
    /// Modifications pas encore enregistrées.
    dirty: bool,
    /// Une question est affichée : évite d'en empiler une seconde.
    asking: bool,
    /// Requêtes ouvertes, dans l'ordre des onglets.
    opened: Vec<usize>,
    selected: Option<usize>,
    env: usize,
    tab: usize,
    response_tab: usize,
    sending: bool,
    sent: HashMap<usize, Sent>,
    message: Option<SharedString>,
    expanded: HashSet<usize>,
    /// Lignes visibles de l'arbre : nœud (`None` pour la racine) et profondeur.
    rows: Vec<(Option<usize>, usize)>,
    rows_scroll: UniformListScrollHandle,
    rename: Option<Rename>,
    /// Dossier ou racine dont les réglages remplacent la requête à l'écran.
    config: Option<Target>,
    method: Entity<SelectState<Vec<Method>>>,
    env_select: Entity<SelectState<Vec<SharedString>>>,
    url: Entity<InputState>,
    /// Corps, paramètres en bloc, en-têtes, scripts, environnement et variables GraphQL.
    fields: [Field; 7],
    params: Entity<Table>,
    headers: Entity<Table>,
    /// Onglets modifiés en texte plutôt que dans le tableau.
    bulk: HashSet<usize>,
    env_table: Entity<Table>,
    /// Raison pour laquelle le tableau de l'environnement ne peut pas être repris.
    env_error: Option<SharedString>,
    /// Éditeur affiché dans l'onglet Scripts.
    script: usize,
    form: Entity<Table>,
    body_file: Entity<InputState>,
    /// Le corps est affiché en deux éditeurs : requête et variables GraphQL.
    graphql: bool,
    auth_fields: Vec<AuthField>,
    response: Entity<EditorState>,
    scope: SharedScope,
    icon: Arc<Image>,
    prefs: Preferences,
    prefs_open: bool,
    /// Faux si le fichier de préférences est illisible : seul un choix de l'utilisateur le remplace.
    prefs_readable: bool,
    opened_scroll: ScrollHandle,
    /// Focus par défaut : sans lui, les raccourcis attendent un clic dans un champ.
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

fn pretty(bytes: &[u8]) -> String {
    let text = match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(json) => serde_json::to_string_pretty(&json).unwrap_or_default(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    };
    if text.len() <= MAX_SHOWN {
        return text;
    }
    let end = (0..=MAX_SHOWN).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}\n\n[… affichage limité à 5 Mo sur {} Mo]", &text[..end], text.len() / 1024 / 1024)
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} o"),
        1024..1_048_576 => format!("{:.1} Ko", bytes as f64 / 1024.0),
        _ => format!("{:.1} Mo", bytes as f64 / 1_048_576.0),
    }
}

fn line_hint(cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child("Une ligne par entrée : « nom: valeur ». « # » en début de ligne la désactive.")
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
        let body_file = cx.new(|cx| InputState::new(window, cx).placeholder("chemin du fichier"));
        let mut subscriptions = vec![
            cx.subscribe_in(&url, window, |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => {
                    // Reporté aussitôt, pour l'aperçu de l'URL.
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
                    // Le texte JSON reste la référence : le tableau ne fait que le réécrire.
                    Ok(vars) => {
                        this.env_error = None;
                        let text = serde_json::to_string_pretty(&vars).unwrap_or_default();
                        this.fields[ENV_TAB].state.update(cx, |s, cx| s.set_value(text, window, cx));
                        this.refresh_scope(cx);
                    }
                    Err(e) => this.env_error = Some(e.into()),
                }
                this.dirty = true;
                cx.notify();
            }),
            cx.subscribe(&form, |this, table, _: &Edited, cx| {
                let parts = table.read(cx).parts();
                this.edit_request(cx, |r| match &mut r.body {
                    Body::Form(form) => *form = edit::pairs(&parts),
                    Body::Multipart(form) => *form = parts,
                    _ => {}
                });
            }),
            cx.subscribe(&body_file, |this, state, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let path = state.read(cx).value().to_string();
                    this.edit_request(cx, |r| r.body = Body::File(path));
                }
            }),
            cx.subscribe(&method, |this, select, _: &SelectEvent<Vec<Method>>, cx| {
                // Reporté aussitôt pour que la liste et l'onglet changent de couleur.
                if let (Some(index), Some(method)) = (this.selected, select.read(cx).selected_value().cloned())
                    && let Kind::Request(r) = &mut this.collection.nodes[index].kind
                {
                    r.method = method.to_string();
                }
                this.set_dirty(true, cx);
                cx.notify();
            }),
            cx.subscribe_in(&env_select, window, |this, select, _: &SelectEvent<Vec<SharedString>>, window, cx| {
                let Some(index) = select.read(cx).selected_index(cx) else { return };
                if this.commit(cx) {
                    this.env = index.row;
                    this.load_env(window, cx);
                } else {
                    let current = Some(IndexPath::new(this.env));
                    select.clone().update(cx, |s, cx| s.set_selected_index(current, window, cx));
                }
                cx.notify();
            }),
        ];
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            // Les variables des éditeurs gardent sinon les couleurs de l'ancien mode.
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
                    this.set_dirty(true, cx);
                    if i == ENV_TAB {
                        this.refresh_scope(cx);
                    } else if TEMPLATED.contains(&i) {
                        this.fields[i].highlight(&this.scope.borrow(), cx);
                    }
                    // Les indicateurs des onglets suivent la saisie.
                    cx.notify();
                }
            })
        }));
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                if this.dirty {
                    this.confirm_unsaved(window, cx, |_, window, _| window.remove_window());
                }
                !this.dirty
            })
            .unwrap_or(true)
        });
        let (prefs, prefs_error) = match prefs::default_path().map(|path| Preferences::load(&path)) {
            Some(Err(e)) => (Preferences::default(), Some(format!("Préférences ignorées : {e:#}"))),
            Some(Ok(prefs)) => (prefs, None),
            None => (Preferences::default(), None),
        };
        let prefs_readable = prefs_error.is_none();
        let mut this = Self {
            client: Client::default(),
            collection: Collection::default(),
            document: None,
            dirty: false,
            asking: false,
            opened: vec![],
            selected: None,
            env: 0,
            tab: PARAMS_TAB,
            response_tab: 0,
            sending: false,
            sent: HashMap::new(),
            message: None,
            expanded: HashSet::new(),
            rows: vec![],
            rows_scroll: UniformListScrollHandle::new(),
            rename: None,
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
            icon: look::app_icon(),
            prefs,
            prefs_open: false,
            prefs_readable,
            opened_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.focus.focus(window, cx);
        match path {
            Some(path) => this.load(path, window, cx),
            None => this.message = Some("Ouvre un export Insomnia v5 (.yaml) pour commencer.".into()),
        }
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
            None => Err(anyhow::anyhow!("dossier de l'utilisateur introuvable")),
        };
        match saved {
            Ok(()) => self.prefs_readable = true,
            Err(e) => self.message = Some(format!("Préférences non enregistrées : {e:#}").into()),
        }
        cx.notify();
    }

    /// Fait défiler les requêtes ouvertes jusqu'à celle affichée.
    fn show_opened_tab(&self) {
        if let Some(position) = self.opened.iter().position(|i| Some(*i) == self.selected) {
            self.opened_scroll.scroll_to_item(position);
        }
    }

    fn request(&self) -> Option<&Request> {
        match &self.collection.nodes[self.selected?].kind {
            Kind::Request(r) => Some(r),
            _ => None,
        }
    }

    /// Modifie la requête affichée.
    fn edit_request(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Request)) {
        let Some(index) = self.selected else { return };
        if let Kind::Request(r) = &mut self.collection.nodes[index].kind {
            change(r);
            self.dirty = true;
            cx.notify();
        }
    }

    /// Remplace les paramètres ou les en-têtes de la requête.
    fn edit_pairs(&mut self, tab: usize, pairs: Vec<Pair>, cx: &mut Context<Self>) {
        if tab == PARAMS_TAB {
            self.edit_request(cx, |r| r.params = pairs);
        } else if let Some(index) = self.selected {
            self.collection.nodes[index].headers = pairs;
            self.dirty = true;
            cx.notify();
        }
    }

    /// Affiche les paramètres ou les en-têtes de la requête, dans le tableau et en texte.
    fn load_pairs(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (pairs, table) = match tab {
            PARAMS_TAB => (self.request().map(|r| r.params.clone()), &self.params),
            _ => (self.selected.map(|i| self.collection.nodes[i].headers.clone()), &self.headers),
        };
        let pairs = pairs.unwrap_or_default();
        table.update(cx, |t, cx| t.load(edit::parts(&pairs), table::Content::Pairs, window, cx));
        self.fields[tab].load(to_lines(&pairs), window, cx);
        self.fields[tab].highlight(&self.scope.borrow(), cx);
    }

    /// Déplace les paramètres écrits dans l'URL vers le tableau.
    fn import_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((url, params)) = self.request().and_then(|r| edit::split_query(&r.url, r.encode_url)) else { return };
        self.url.update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        self.edit_request(cx, |r| {
            r.url = url;
            r.params.extend(params);
        });
        self.load_pairs(PARAMS_TAB, window, cx);
    }

    /// Affiche le corps de la requête dans l'éditeur qui convient à son type.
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
        let language = if kind == BodyType::Json { "json" } else { "text" };
        self.fields[BODY_TAB].state.update(cx, |s, cx| s.set_highlighter(language, cx));
        self.fields[BODY_TAB].load(text, window, cx);
        self.fields[VARIABLES].load(variables, window, cx);
        for i in [BODY_TAB, VARIABLES] {
            self.fields[i].highlight(&self.scope.borrow(), cx);
        }
        self.form.update(cx, |t, cx| t.load(parts, content, window, cx));
        self.body_file.update(cx, |s, cx| s.set_value(path, window, cx));
    }

    fn change_body_type(&mut self, kind: BodyType, window: &mut Window, cx: &mut Context<Self>) {
        // La saisie en cours est reprise dans le nouveau type.
        if !self.commit(cx) || self.request().is_none_or(|r| BodyType::of(r) == kind) {
            return;
        }
        let Some(index) = self.selected else { return };
        let apply = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            edit::set_body_type(&mut this.collection.nodes[index], kind);
            this.set_dirty(true, cx);
            if this.selected == Some(index) {
                this.load_body(window, cx);
                this.load_pairs(HEADERS_TAB, window, cx);
            }
            cx.notify();
        };
        if self.request().is_some_and(|r| edit::body_type_erases(r, kind)) {
            let detail = format!("Il ne peut pas être converti en « {} ».", kind.label());
            self.ask("Effacer le corps actuel ?", &detail, &["Effacer", "Annuler"], window, cx, move |this, answer, window, cx| {
                if answer == 0 {
                    apply(this, window, cx);
                }
            });
        } else {
            apply(self, window, cx);
        }
    }

    fn choose_body_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected;
        let paths = cx.prompt_for_paths(table::one_file());
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    if this.selected == selected && matches!(this.request(), Some(r) if matches!(r.body, Body::File(_))) {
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

    /// Élément dont l'authentification est affichée.
    fn target(&self) -> Option<Target> {
        self.config.or(self.selected.map(Target::Node))
    }

    fn auth(&self) -> &Value {
        match self.target() {
            Some(Target::Root) => &self.collection.auth,
            Some(Target::Node(i)) => &self.collection.nodes[i].auth,
            None => &Value::Null,
        }
    }

    fn auth_mut(&mut self, target: Target) -> &mut Value {
        match target {
            Target::Root => &mut self.collection.auth,
            Target::Node(i) => &mut self.collection.nodes[i].auth,
        }
    }

    fn edit_auth(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        if let Some(target) = self.target() {
            self.auth_mut(target)[key] = value;
            self.dirty = true;
            cx.notify();
        }
    }

    /// Affiche les réglages d'un dossier ou de la racine, ou revient à la requête.
    fn show_config(&mut self, config: Option<Target>, window: &mut Window, cx: &mut Context<Self>) {
        if self.config != config {
            self.config = config;
            self.load_auth(window, cx);
            cx.notify();
        }
    }

    /// Crée les champs du type d'authentification de la requête.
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
            *this.auth_mut(target) = edit::new_auth(id);
            this.set_dirty(true, cx);
            if this.target() == Some(target) {
                this.load_auth(window, cx);
            }
            cx.notify();
        };
        if edit::auth_is_filled(self.auth()) {
            let detail = "Les informations saisies seront perdues.";
            self.ask("Changer d'authentification ?", detail, &["Changer", "Annuler"], window, cx, move |this, answer, window, cx| {
                if answer == 0 {
                    apply(this, window, cx);
                }
            });
        } else {
            apply(self, window, cx);
        }
    }

    fn set_dirty(&mut self, dirty: bool, cx: &mut Context<Self>) {
        if self.dirty != dirty {
            self.dirty = dirty;
            cx.notify();
        }
    }

    /// Pose une question puis appelle `then` avec l'indice de la réponse.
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
        // La dernière réponse est l'annulation, aussi déclenchée par Échap.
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

    /// Propose d'enregistrer avant de quitter ou de changer de fichier ; `then` n'est pas appelé en cas d'annulation.
    fn confirm_unsaved(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let answers = ["Enregistrer", "Ne pas enregistrer", "Annuler"];
        let detail = "Sans enregistrement, elles seront perdues.";
        self.ask("Enregistrer les modifications ?", detail, &answers, window, cx, |this, answer, window, cx| match answer {
            0 => {
                this.save(window, cx);
                if !this.dirty {
                    then(this, window, cx);
                }
            }
            1 => then(this, window, cx),
            _ => {}
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &self.document else { return };
        let changed = document.changed_on_disk();
        if !self.commit(cx) {
            return;
        }
        if changed {
            let detail = "Le remplacer effacera les changements faits ailleurs.";
            let answers = ["Remplacer", "Annuler"];
            self.ask("Le fichier a été modifié ou supprimé par un autre programme.", detail, &answers, window, cx, |this, answer, _, cx| {
                if answer == 0 {
                    this.write(cx);
                }
            });
        } else {
            self.write(cx);
        }
    }

    fn write(&mut self, cx: &mut Context<Self>) {
        let Some(document) = &mut self.document else { return };
        match document.save(&mut self.collection) {
            Ok(()) => self.dirty = false,
            Err(e) => self.message = Some(format!("Enregistrement impossible : {e:#}").into()),
        }
        cx.notify();
    }

    fn load(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Un envoi en cours se termine sur la collection qui l'a lancé.
        if self.sending {
            self.message = Some("Attends la fin de l'envoi avant d'ouvrir un autre fichier.".into());
            cx.notify();
            return;
        }
        match Document::open(&path) {
            Err(e) => self.message = Some(format!("{e:#}").into()),
            Ok((document, collection)) => {
                self.document = Some(document);
                self.collection = collection;
                self.dirty = false;
                self.opened.clear();
                self.sent.clear();
                self.rename = None;
                self.config = None;
                self.clear_request(window, cx);
                self.message = None;
                self.env = 0;
                self.expanded = self.collection.roots.iter().copied().collect();
                self.rebuild_rows();
                let names: Vec<SharedString> = self
                    .collection
                    .envs
                    .iter()
                    .enumerate()
                    .map(|(i, e)| match (i, e.name.is_empty()) {
                        (0, _) => "Base (aucun sous-environnement)".into(),
                        (_, true) => format!("Environnement {i}").into(),
                        _ => e.name.clone().into(),
                    })
                    .collect();
                self.env_select.update(cx, |s, cx| {
                    s.set_items(names, window, cx);
                    s.set_selected_index(Some(IndexPath::new(0)), window, cx);
                });
                self.load_env(window, cx);
                let first = self.collection.nodes.iter().position(|n| matches!(n.kind, Kind::Request(_)));
                if let Some(first) = first {
                    self.select(first, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty {
            self.confirm_unsaved(window, cx, |this, window, cx| this.pick_file(window, cx));
        } else {
            self.pick_file(window, cx);
        }
    }

    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Ouvrir".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| this.load(path, window, cx)).ok();
            }
        })
        .detach();
    }

    fn load_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.collection.envs.get(self.env).and_then(|e| serde_json::to_string_pretty(&e.data).ok());
        self.fields[ENV_TAB].load(text.unwrap_or_default(), window, cx);
        self.load_env_table(window, cx);
        self.refresh_scope(cx);
    }

    /// Remplit le tableau depuis le texte JSON de l'environnement. `false` si ce texte est invalide.
    fn load_env_table(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.fields[ENV_TAB].state.read(cx).value();
        let vars = match serde_json::from_str(if text.trim().is_empty() { "{}" } else { &text }) {
            Ok(vars) => vars,
            Err(e) => {
                self.message = Some(format!("Environnement : JSON invalide ({e})").into());
                return false;
            }
        };
        self.env_error = None;
        self.env_table.update(cx, |t, cx| t.load_vars(&vars, window, cx));
        true
    }

    fn toggle_env_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.env_table {
            // Le texte ne contient pas encore une saisie invalide : elle serait perdue.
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

    /// Recalcule les variables visibles, puis leur affichage partout.
    fn refresh_scope(&mut self, cx: &mut Context<Self>) {
        let live = serde_json::from_str(&self.fields[ENV_TAB].state.read(cx).value()).ok();
        *self.scope.borrow_mut() = Scope::new(&self.collection, self.selected, self.env, live);
        for i in TEMPLATED {
            self.fields[i].highlight(&self.scope.borrow(), cx);
        }
        // Une pastille inchangée peut avoir une nouvelle valeur.
        for state in [&self.url, &self.body_file].into_iter().chain(self.auth_fields.iter().map(|f| &f.state)) {
            input::mark(state, cx);
            state.update(cx, |_, cx| cx.notify());
        }
        for table in [&self.params, &self.headers, &self.form, &self.env_table] {
            table.update(cx, |t, cx| t.refresh(cx));
        }
    }

    /// Vide les champs de la requête, quand aucune n'est affichée.
    fn clear_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        for (i, _) in SCRIPTS {
            self.fields[i].load(String::new(), window, cx);
        }
        self.load_pairs(PARAMS_TAB, window, cx);
        self.load_pairs(HEADERS_TAB, window, cx);
        self.load_body(window, cx);
        self.load_auth(window, cx);
        self.url.update(cx, |s, cx| s.set_value("", window, cx));
        self.response.update(cx, |s, cx| s.set_value("", window, cx));
        self.refresh_scope(cx);
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.opened.iter().position(|i| *i == index) else { return };
        // Pendant un envoi, la réponse a besoin de son onglet.
        if self.sending {
            return;
        }
        if self.selected == Some(index) {
            let next = self.opened.get(position + 1).or_else(|| self.opened[..position].last()).copied();
            match next {
                Some(next) => self.select(next, window, cx),
                None if self.commit(cx) => self.clear_request(window, cx),
                None => {}
            }
            // Un environnement invalide empêche de quitter la requête.
            if self.selected == Some(index) {
                return;
            }
        }
        self.opened.remove(position);
        self.sent.remove(&index);
        cx.notify();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.show_config(None, window, cx);
        if self.sending || self.selected == Some(index) || !self.commit(cx) {
            return;
        }
        let node = &self.collection.nodes[index];
        let Kind::Request(r) = &node.kind else { return };
        let texts = [node.scripts.pre.clone(), node.scripts.after.clone()];
        let (method, url) = (r.method.clone(), r.url.clone());
        self.selected = Some(index);
        if !self.opened.contains(&index) {
            self.opened.push(index);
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
        let shown = self.sent.get(&index).map(|s| s.shown.clone()).unwrap_or_default();
        self.response.update(cx, |s, cx| s.set_value(shown, window, cx));
        self.refresh_scope(cx);
        cx.notify();
    }

    /// Reporte les éditeurs dans la collection en mémoire. `false` si l'environnement est invalide.
    fn commit(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(error) = &self.env_error {
            self.message = Some(format!("Environnement : {error}").into());
            self.tab = ENV_TAB;
            cx.notify();
            return false;
        }
        let previous = self.fields[ENV_TAB].loaded.clone();
        if let Some(text) = self.fields[ENV_TAB].changed(cx) {
            match serde_json::from_str(&text) {
                Ok(data) => self.collection.envs[self.env].data = data,
                Err(e) => {
                    self.fields[ENV_TAB].loaded = previous;
                    self.tab = ENV_TAB;
                    self.message = Some(format!("Environnement : JSON invalide ({e})").into());
                    cx.notify();
                    return false;
                }
            }
        }
        if self.graphql {
            let previous = [BODY_TAB, VARIABLES].map(|i| self.fields[i].loaded.clone());
            let changed = [BODY_TAB, VARIABLES].map(|i| self.fields[i].changed(cx).is_some());
            if changed.contains(&true)
                && let Some(Request { body: Body::Text(text), .. }) = self.request()
            {
                match edit::graphql_body(text, &self.fields[BODY_TAB].loaded, &self.fields[VARIABLES].loaded) {
                    Ok(text) => self.edit_request(cx, |r| r.body = Body::Text(text)),
                    Err(e) => {
                        [self.fields[BODY_TAB].loaded, self.fields[VARIABLES].loaded] = previous;
                        self.tab = BODY_TAB;
                        self.message = Some(format!("Variables GraphQL : JSON invalide ({e:#})").into());
                        cx.notify();
                        return false;
                    }
                }
            }
        }
        self.message = None;
        let Some(index) = self.selected else { return true };
        let [body, params, headers, pre, after, ..] = &mut self.fields;
        let node = &mut self.collection.nodes[index];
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
            if let Some(text) = body.changed(cx) {
                r.body = Body::Text(text.to_string());
            }
        }
        true
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.selected.filter(|_| !self.sending) else { return };
        if !self.commit(cx) {
            return;
        }
        self.sending = true;
        self.mark_used(node, cx);
        cx.notify();
        let (collection, env, client) = (self.collection.clone(), self.env, self.client.clone());
        let work = cx.background_spawn(async move {
            let outcome = pipeline::run(&collection, node, env, &client);
            let shown = outcome.response.as_ref().map(|r| pretty(&r.body)).unwrap_or_default();
            (outcome, SharedString::from(shown))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut outcome, shown) = work.await;
            this.update_in(cx, |this, window, cx| {
                // L'environnement a pu être modifié pendant l'envoi : cette saisie est gardée.
                let edited = this.env_error.is_some()
                    || this.fields[ENV_TAB].state.read(cx).value() != this.fields[ENV_TAB].loaded;
                if edited {
                    outcome.envs.clear();
                }
                this.dirty |= outcome.apply(&mut this.collection);
                if !edited {
                    this.load_env(window, cx);
                }
                this.response_tab = if outcome.response.is_none() { 2 } else { 0 };
                this.response.update(cx, |s, cx| s.set_value(shown.clone(), window, cx));
                this.sent.insert(node, Sent { outcome, shown });
                this.sending = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Bouton des préférences et son panneau.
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
            .trigger(Button::new("edit-preferences").ghost().small().icon(IconName::Settings).tooltip("Préférences (Ctrl+,)"))
            .content(move |_, _, cx| {
                let (view, response_view) = (view.clone(), view.clone());
                v_flex()
                    .w(px(250.))
                    .gap_2()
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Préférences"))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Requêtes ouvertes"))
                    .child(
                        RadioGroup::vertical("tab-layout")
                            .selected_index(selected)
                            .child(Radio::new("vertical").label("Onglets verticaux, à droite"))
                            .child(Radio::new("horizontal").label("Onglets horizontaux, en haut"))
                            .on_change(move |index, _, cx| {
                                view.update(cx, |this, cx| this.set_tab_layout(LAYOUTS[*index], cx));
                            }),
                    )
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Réponse"))
                    .child(
                        RadioGroup::vertical("response-layout")
                            .selected_index(response)
                            .child(Radio::new("below").label("Sous la requête"))
                            .child(Radio::new("beside").label("À droite de la requête"))
                            .on_change(move |index, _, cx| {
                                response_view.update(cx, |this, cx| this.set_response_layout(RESPONSES[*index], cx));
                            }),
                    )
            })
    }

    /// Requêtes ouvertes, en onglets verticaux ou horizontaux.
    fn opened_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = self.opened.iter().map(|index| self.opened_tab(*index, cx).into_any_element()).collect();
        let pane = div().id("opened").flex().track_scroll(&self.opened_scroll).children(tabs);
        match self.prefs.tabs {
            TabLayout::Vertical => v_flex()
                .size_full()
                .p(theme::GAP)
                .child(div().flex_none().p_2().text_sm().text_color(cx.theme().muted_foreground).child("Requêtes ouvertes"))
                .child(pane.flex_col().gap_1().flex_1().min_h_0().w_full().overflow_y_scroll()),
            // La molette fait aussi défiler les onglets horizontaux.
            TabLayout::Horizontal => {
                div().flex_none().w_full().p(theme::GAP).pb_0().child(pane.w_full().gap_1().overflow_x_scroll())
            }
        }
    }

    fn opened_tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let node = &self.collection.nodes[index];
        let method = match &node.kind {
            Kind::Request(r) => r.method.as_str(),
            _ => "—",
        };
        let selected = self.selected == Some(index) && self.config.is_none();
        let hover = theme.accent;
        let mut path: Vec<&str> = self.collection.ancestors(index).into_iter().map(|i| self.collection.nodes[i].name.as_str()).collect();
        path.push(&node.name);
        let path = SharedString::from(path.join(" / "));
        let group = SharedString::from(format!("opened-{index}"));
        h_flex()
            .id(("opened", index))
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
            .child(div().flex_auto().min_w_0().truncate().child(node.name.clone()))
            .child(
                div().when(!selected, |el| el.invisible().group_hover(group, |s| s.visible())).child(
                    Button::new(("close", index)).ghost().xsmall().icon(IconName::Close).disabled(self.sending).on_click(
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, window, cx);
                        }),
                    ),
                ),
            )
            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.select(index, window, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx)))
    }

    /// Ce que contient l'onglet `tab` de la requête, saisie en cours comprise.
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
            (HEADERS_TAB, _) => self.selected.map_or(Content::Empty, |i| enabled(&self.collection.nodes[i].headers)),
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
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .h(px(20.))
                            .justify_between()
                            .child(div().text_xs().text_color(theme.muted_foreground).child("Aperçu de l'URL"))
                            .when(!url.is_empty(), |el| el.child(Clipboard::new("copy-url").value(url).tooltip("Copier l'URL"))),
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
                        Button::new("import-query").small().label("Importer depuis l'URL").disabled(!importable)
                            .tooltip("Déplace les paramètres écrits dans l'URL vers cette liste")
                            .on_click(cx.listener(|this, _, window, cx| this.import_query(window, cx))),
                    )
                    .child(self.bulk_button(PARAMS_TAB, cx)),
            )
            .child(self.pairs(PARAMS_TAB, cx))
    }

    fn bulk_button(&self, tab: usize, cx: &mut Context<Self>) -> Button {
        let label = if self.bulk.contains(&tab) { "Édition en tableau" } else { "Édition en bloc" };
        Button::new("bulk").small().label(label).on_click(cx.listener(move |this, _, window, cx| {
            if !this.bulk.remove(&tab) {
                this.bulk.insert(tab);
            }
            this.load_pairs(tab, window, cx);
            cx.notify();
        }))
    }

    /// Paramètres ou en-têtes, en tableau ou en texte.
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
            .label(if table { "Édition en JSON" } else { "Édition en tableau" })
            .disabled(self.env_error.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_env_table(window, cx)));
        let error = self.env_error.clone().map(|e| div().text_sm().text_color(cx.theme().danger).child(format!("Non enregistré : {e}.")));
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(h_flex().flex_none().child(button))
            .children(error)
            .child(if table { div().flex_1().min_h_0().child(self.env_table.clone()) } else { self.editor(ENV_TAB) })
    }

    /// Choix du type de corps, au bout des onglets.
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

    fn body_tab(&self, request: &Request, cx: &mut Context<Self>) -> Div {
        let kind = BodyType::of(request);
        let muted = cx.theme().muted_foreground;
        let pane = v_flex().flex_1().min_h_0().gap_2();
        match &request.body {
            Body::Form(_) | Body::Multipart(_) => pane.child(div().flex_1().min_h_0().child(self.form.clone())),
            Body::File(_) => pane.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input::view(&self.body_file, &self.scope).small()))
                    .child(
                        Button::new("choose-body").small().label("Choisir…")
                            .on_click(cx.listener(|this, _, window, cx| this.choose_body_file(window, cx))),
                    ),
            ),
            Body::None if kind == BodyType::None => {
                pane.child(div().text_sm().text_color(muted).child("Cette requête n'envoie pas de corps."))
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
        let root = target == Target::Root;
        let label = if root && id.is_empty() { edit::auth_label("none") } else { edit::auth_label(&id) };
        let menu = Button::new("auth-type").small().label(label).dropdown_caret(true).dropdown_menu({
            let id = id.clone();
            move |mut menu, _, _| {
                let types: Vec<&str> = AUTH_TYPES.iter().map(|t| t.id).collect();
                // La racine n'a pas de parent dont hériter.
                let others = if root { &["none"][..] } else { &["", "none"] };
                for (group, choices) in [("Types d'authentification", &types[..]), ("Autre", others)] {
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
            "none" => Some("Aucune authentification n'est envoyée, même si un parent en définit une.".to_owned()),
            "" => Some(self.inherited(target)),
            _ if disabled => Some(format!("Désactivée. {}", self.inherited(target))),
            _ if !AUTH_TYPES.iter().any(|t| t.id == id) => {
                Some("Ce type est conservé dans le fichier, mais l'envoi échouera.".to_owned())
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
                    Checkbox::new("auth-enabled").label("Activée").checked(!disabled)
                        .on_change(cx.listener(|this, on: &bool, _, cx| this.edit_auth("disabled", json!(!*on), cx))),
                )
            }))
            .children(self.auth_fields.iter().map(|field| {
                let input = input::view(&field.state, &self.scope).small();
                line(field.label).child(div().flex_1().min_w_0().child(if field.masked { input.mask_toggle() } else { input }))
            }))
            .when(id == "apikey", |el| {
                let place = auth["addTo"].as_str().unwrap_or("header").to_owned();
                let label = KEY_PLACES.iter().find(|(p, _)| *p == place).map_or(place.clone(), |(_, label)| (*label).into());
                let view = cx.entity();
                el.child(line("Ajouter à").child(Button::new("key-place").small().label(label).dropdown_caret(true).dropdown_menu(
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

    /// Phrase décrivant l'authentification reçue du parent.
    fn inherited(&self, target: Target) -> String {
        let Target::Node(index) = target else { return String::new() };
        match edit::inherited_auth(&self.collection, index) {
            Some((_, "none")) | None => "Aucun parent ne définit d'authentification.".into(),
            Some((name, id)) => format!("« {name} » fournit l'authentification : {}.", edit::auth_label(id)),
        }
    }

    /// Méthode, URL et envoi, en un seul champ.
    fn url_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let none = self.selected.is_none();
        let focused = self.url.focus_handle(cx).is_focused(window);
        // Le bouton suit l'arrondi du champ, bordure déduite.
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
                .child(
                    Button::new("send").primary().label("Envoyer").loading(self.sending).disabled(none)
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
            (ENV_TAB, ..) => self.env_tab(cx),
            (PARAMS_TAB, _, Some(request)) => self.params_tab(request, cx),
            (BODY_TAB, _, Some(request)) => self.body_tab(request, cx),
            (AUTH_TAB, Some(index), _) => self.auth_editor(Target::Node(index), cx),
            (HEADERS_TAB, Some(_), _) => self.headers_tab(cx),
            (SCRIPTS_TAB, Some(_), _) => self.scripts_tab(cx),
            _ => div().flex_1().text_sm().child("Choisis une requête dans la liste de gauche."),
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
                    .when_some(body_menu, |bar, menu| bar.suffix(div().flex_none().ml_1().pl_1().border_l_1().border_color(cx.theme().border).child(menu))),
            )
            .child(v_flex().flex_1().min_h_0().p_2().child(content)))
    }

    fn response_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let outcome = self.selected.and_then(|i| self.sent.get(&i)).map(|s| &s.outcome);
        let response = outcome.and_then(|o| o.response.as_ref());
        let status = match (self.sending, response) {
            (true, _) => div().child("Envoi…"),
            (_, Some(r)) => h_flex()
                .gap_4()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if r.status < 400 { theme.success } else { theme.danger })
                        .child(format!("{} {}", r.status, r.reason)),
                )
                .child(format!("{} ms", r.elapsed.as_millis()))
                .child(size(r.body.len())),
            _ => div().text_color(theme.muted_foreground).child("Aucune réponse"),
        };
        let (passed, total) = outcome.map_or((0, 0), |o| (o.tests.iter().filter(|t| t.status == "passed").count(), o.tests.len()));
        let lines: Vec<AnyElement> = match (self.response_tab, outcome) {
            (1, Some(_)) => response.into_iter().flat_map(|r| &r.headers)
                .map(|(k, v)| div().child(format!("{k}: {v}")).into_any_element())
                .collect(),
            (2, Some(o)) => {
                let tests = o.tests.iter().map(|t| {
                    let (mark, color) = match t.status.as_str() {
                        "passed" => ("✓", theme.success),
                        "failed" => ("✗", theme.danger),
                        _ => ("–", theme.muted_foreground),
                    };
                    let detail = t.error.as_ref().map(|e| format!(" : {e}")).unwrap_or_default();
                    div().text_color(color).child(format!("{mark} {}{detail}", t.name)).into_any_element()
                });
                let logs = o.logs.iter().map(|l| {
                    let color = match l.level.as_str() {
                        "error" => theme.danger,
                        "warn" => theme.warning,
                        _ => theme.foreground,
                    };
                    div().text_color(color).child(format!("[{}] {}", l.level, l.text)).into_any_element()
                });
                let url = (!o.url.is_empty()).then(|| {
                    div().text_color(theme.muted_foreground).child(format!("→ {}", o.url)).into_any_element()
                });
                url.into_iter().chain(tests).chain(logs).collect()
            }
            _ => vec![],
        };
        div().size_full().p(theme::GAP).child(theme::panel(cx).flex().flex_col().size_full()
            .child(
                TabBar::new("response-tabs").underline().flex_none().px_3().selected_index(self.response_tab)
                    .child(Tab::new().label("Réponse"))
                    .child(
                        Tab::new().label("En-têtes")
                            .when_some(Content::count(response.map_or(0, |r| r.headers.len())).badge(cx), |tab, badge| tab.suffix(badge)),
                    )
                    .child(Tab::new().label(if total > 0 { format!("Console et tests ({passed}/{total})") } else { "Console et tests".into() })
                        .when_some(Content::count(outcome.map_or(0, |o| o.logs.len())).badge(cx), |tab, badge| tab.suffix(badge)))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.response_tab = *index;
                        cx.notify();
                    }))
                    .suffix(status.flex_none().pl_3().text_sm().text_color(theme.muted_foreground)),
            )
            .when_some(outcome.and_then(|o| o.error.clone()), |el, error| {
                el.child(div().flex_none().px_3().pt_2().text_sm().text_color(theme.danger).child(error))
            })
            .child(v_flex().flex_1().min_h_0().p_2().child(if self.response_tab == 0 {
                div().flex_1().min_h_0().child(Editor::new(&self.response).appearance(false).h_full().readonly(true)).into_any_element()
            } else {
                v_flex()
                    .id("response-lines")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .overflow_y_scroll()
                    .text_sm()
                    .font_family(cx.theme().mono_font_family.clone())
                    .children(lines)
                    .into_any_element()
            })))
    }
}

impl Render for LiteApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.config {
            Some(target) => self.config_pane(target, cx).into_any_element(),
            None => {
                // Un identifiant par disposition : les tailles réglées dans l'une ne s'appliquent pas à l'autre.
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
            .key_context("InsomniaLite")
            .track_focus(&self.focus)
            .p(theme::GAP)
            .bg(theme::ground(cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.config.is_some() {
                    this.show_config(None, window, cx);
                } else if let Some(index) = this.selected {
                    this.close_tab(index, window, cx);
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
        cx.bind_keys([
            KeyBinding::new("ctrl-enter", Send, None),
            KeyBinding::new("ctrl-o", Open, None),
            KeyBinding::new("ctrl-s", Save, None),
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
            titlebar: Some(TitlebarOptions { title: Some("Insomnia Lite".into()), ..Default::default() }),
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
