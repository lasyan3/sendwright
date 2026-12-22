#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Interface GPUI. Usage : `insomnia-lite [export.yaml]`.
mod look;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Editor, EditorState, InlineToken, Input, InputContent, InputEvent, InputState, RangeDecoration,
        RangeDecorationCollection, RangeDecorationStyle, TextDecoration, TextDecorationCollection,
    },
    popover::Popover,
    radio::{Radio, RadioGroup},
    resizable::{h_resizable, resizable_panel},
    select::{Select, SelectEvent, SelectState},
    tab::{Tab, TabBar},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    http::Client,
    model::{Body, Collection, Kind, Pair},
    pipeline::{self, Outcome},
    prefs::{self, Preferences, TabLayout},
    save::Document,
    vars::{Scope, tags},
};
use look::{Content, Method, SharedScope};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

actions!(insomnia_lite, [Send, Open, Save, CloseTab, EditPreferences]);

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const TABS: [&str; 6] = ["Corps", "Paramètres", "En-têtes", "Script avant", "Script après", "Env."];
const ENV_TAB: usize = 5;
/// Onglets dont le texte peut contenir des variables `{{ … }}`.
const TEMPLATED: [usize; 4] = [0, 1, 2, ENV_TAB];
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
            let color: Hsla = rgb(if known { look::KNOWN } else { look::UNKNOWN }).into();
            texts.push(TextDecoration::new(range.clone(), HighlightStyle { color: Some(color), ..Default::default() }));
            backgrounds.push(RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.18)));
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
    /// Lignes visibles de l'arbre : nœud et profondeur.
    rows: Vec<(usize, usize)>,
    method: Entity<SelectState<Vec<Method>>>,
    env_select: Entity<SelectState<Vec<SharedString>>>,
    url: Entity<InputState>,
    /// Même ordre que `TABS`.
    fields: [Field; 6],
    response: Entity<EditorState>,
    scope: SharedScope,
    icon: Arc<Image>,
    prefs: Preferences,
    prefs_open: bool,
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

impl LiteApp {
    fn new(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let methods: Vec<Method> = METHODS.iter().map(|m| Method((*m).into())).collect();
        let method = cx.new(|cx| SelectState::new(methods, Some(IndexPath::new(0)), window, cx));
        let env_select = cx.new(|cx| SelectState::new(Vec::<SharedString>::new(), None, window, cx));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
        let fields = ["json", "text", "text", "javascript", "javascript", "json"].map(|l| Field::new(l, window, cx));
        let response = cx.new(|cx| EditorState::new(window, cx).language("json").line_number(true));
        let scope: SharedScope = Rc::new(RefCell::new(Scope::new(&Collection::default(), None, 0, None)));
        for i in TEMPLATED {
            let hover = Rc::new(look::VariableHover(scope.clone()));
            fields[i].state.update(cx, |s, _| s.lsp_mut().hover_provider = Some(hover));
        }
        let mut subscriptions = vec![
            cx.subscribe_in(&url, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => this.set_dirty(true, cx),
                InputEvent::Blur => this.leave_variable(cx),
                _ => {}
            }),
            // Suit la saisie et le curseur : une variable redevient une pastille dès que le curseur en sort.
            cx.observe(&url, |this, _, cx| this.mark_url(cx)),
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
        subscriptions.extend(fields.iter().enumerate().map(|(i, field)| {
            cx.subscribe(&field.state, move |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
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
        let mut this = Self {
            client: Client::default(),
            collection: Collection::default(),
            document: None,
            dirty: false,
            asking: false,
            opened: vec![],
            selected: None,
            env: 0,
            tab: 0,
            response_tab: 0,
            sending: false,
            sent: HashMap::new(),
            message: None,
            expanded: HashSet::new(),
            rows: vec![],
            method,
            env_select,
            url,
            fields,
            response,
            scope,
            icon: look::app_icon(),
            prefs,
            prefs_open: false,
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
        let saved = match prefs::default_path() {
            Some(path) => self.prefs.save(&path),
            None => Err(anyhow::anyhow!("dossier de l'utilisateur introuvable")),
        };
        if let Err(e) = saved {
            self.message = Some(format!("Préférences non enregistrées : {e:#}").into());
        }
        cx.notify();
    }

    /// Fait défiler les requêtes ouvertes jusqu'à celle affichée.
    fn show_opened_tab(&self) {
        if let Some(position) = self.opened.iter().position(|i| Some(*i) == self.selected) {
            self.opened_scroll.scroll_to_item(position);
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
        match document.save(&self.collection) {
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

    fn rebuild_rows(&mut self) {
        let mut rows = vec![];
        let mut stack: Vec<_> = self.collection.roots.iter().rev().map(|i| (*i, 0)).collect();
        while let Some((index, depth)) = stack.pop() {
            rows.push((index, depth));
            if self.expanded.contains(&index) {
                stack.extend(self.collection.nodes[index].children.iter().rev().map(|i| (*i, depth + 1)));
            }
        }
        self.rows = rows;
    }

    fn click_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.collection.nodes[index].kind, Kind::Folder { .. }) {
            if !self.expanded.remove(&index) {
                self.expanded.insert(index);
            }
            self.rebuild_rows();
            cx.notify();
        } else {
            self.select(index, window, cx);
        }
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
        self.refresh_scope(cx);
    }

    /// Recalcule les variables visibles, puis leur affichage partout.
    fn refresh_scope(&mut self, cx: &mut Context<Self>) {
        let live = serde_json::from_str(&self.fields[ENV_TAB].state.read(cx).value()).ok();
        *self.scope.borrow_mut() = Scope::new(&self.collection, self.selected, self.env, live);
        for i in TEMPLATED {
            self.fields[i].highlight(&self.scope.borrow(), cx);
        }
        self.mark_url(cx);
        // Une pastille inchangée peut avoir une nouvelle valeur.
        self.url.update(cx, |_, cx| cx.notify());
    }

    /// Affiche les variables de l'URL en pastilles, sauf celle où se trouve le curseur.
    fn mark_url(&mut self, cx: &mut Context<Self>) {
        self.url.update(cx, |s, cx| {
            let text = s.value();
            let selection = s.selected_range();
            let inside = |r: &std::ops::Range<usize>, at: usize| r.start < at && at < r.end;
            let mut content = InputContent::new(text.clone());
            for range in tags(&text) {
                if inside(&range, selection.start) || inside(&range, selection.end) {
                    continue;
                }
                let tag = text[range.clone()].to_owned();
                let label = tag[2..tag.len() - 2].trim().to_owned();
                let token = InlineToken::new(tag.clone(), tag).with_label(label);
                if let Ok(marked) = content.clone().with_token(range, token) {
                    content = marked;
                }
            }
            // Refusé pendant une composition au clavier : la prochaine modification réessaie.
            s.set_tokens(content, cx).ok();
        });
    }

    /// Remplace une pastille par son texte, sélectionné, pour la modifier.
    fn edit_variable(&mut self, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.url.update(cx, |s, cx| {
            s.set_tokens(InputContent::new(s.value()), cx).ok();
            let tag = s.value()[range.clone()].to_owned();
            let inner = &tag[2..tag.len() - 2];
            let start = range.start + 2 + inner.len() - inner.trim_start().len();
            s.set_selected_range(start..start + inner.trim().len(), cx);
            s.focus(window, cx);
        });
    }

    /// En quittant l'URL, sort le curseur d'une variable en cours de modification.
    fn leave_variable(&mut self, cx: &mut Context<Self>) {
        self.url.update(cx, |s, cx| {
            let at = s.selected_range();
            if let Some(tag) = tags(&s.value()).into_iter().find(|r| r.start < at.end && at.start < r.end) {
                s.set_selected_range(tag.end..tag.end, cx);
            }
        });
    }

    /// Vide les champs de la requête, quand aucune n'est affichée.
    fn clear_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        for field in &mut self.fields[..ENV_TAB] {
            field.load(String::new(), window, cx);
        }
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
        if self.sending || self.selected == Some(index) || !self.commit(cx) {
            return;
        }
        let node = &self.collection.nodes[index];
        let Kind::Request(r) = &node.kind else { return };
        let body = match &r.body {
            Body::Text(t) => t.clone(),
            Body::Form(f) => to_lines(f),
            Body::None | Body::Multipart(_) | Body::File(_) => String::new(),
        };
        let texts = [body, to_lines(&r.params), to_lines(&node.headers), node.scripts.pre.clone(), node.scripts.after.clone()];
        let (method, url) = (r.method.clone(), r.url.clone());
        self.selected = Some(index);
        if !self.opened.contains(&index) {
            self.opened.push(index);
        }
        self.show_opened_tab();
        for (field, text) in self.fields.iter_mut().zip(texts) {
            field.load(text, window, cx);
        }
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
        self.message = None;
        let Some(index) = self.selected else { return true };
        let [body, params, headers, pre, after, _] = &mut self.fields;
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
                r.body = match r.body {
                    Body::Form(_) => Body::Form(from_lines(&text)),
                    _ => Body::Text(text.to_string()),
                };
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
                let edited = this.fields[ENV_TAB].state.read(cx).value() != this.fields[ENV_TAB].loaded;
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

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(img(self.icon.clone()).flex_none().size(px(22.)))
                    .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).truncate().child(self.collection.name.clone()))
                    .child(self.preferences(cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save").small().flex_1().label(if self.dirty { "Enregistrer •" } else { "Enregistrer" })
                            .disabled(!self.dirty || self.document.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("open").small().flex_1().label("Ouvrir…").disabled(self.sending)
                            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
                    ),
            )
            // `Select` remplit la place disponible : sa hauteur est fixée pour laisser l'arbre s'afficher.
            .child(
                div().flex_none().w_full().h(px(28.)).child(
                    Select::new(&self.env_select).small().disabled(self.sending).placeholder("Environnement"),
                ),
            )
            .child(
                uniform_list(
                    "requests",
                    self.rows.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|row| this.row(row, cx).into_any_element()).collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }

    /// Bouton des préférences et son panneau.
    fn preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const LAYOUTS: [TabLayout; 2] = [TabLayout::Vertical, TabLayout::Horizontal];
        let view = cx.entity();
        let selected = LAYOUTS.iter().position(|l| *l == self.prefs.tabs);
        Popover::new("preferences")
            .open(self.prefs_open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.prefs_open = *open;
                cx.notify();
            }))
            .trigger(Button::new("edit-preferences").ghost().small().icon(IconName::Settings).tooltip("Préférences (Ctrl+,)"))
            .content(move |_, _, cx| {
                let view = view.clone();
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
            })
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let (index, depth) = self.rows[row];
        let node = &self.collection.nodes[index];
        let theme = cx.theme();
        let tag = match &node.kind {
            Kind::Request(r) => look::method_tag(&r.method),
            Kind::Folder { .. } => {
                let (chevron, folder) = match self.expanded.contains(&index) {
                    true => (IconName::ChevronDown, IconName::FolderOpen),
                    false => (IconName::ChevronRight, IconName::Folder),
                };
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(chevron).size(px(12.)))
                    .child(Icon::new(folder).size(px(15.)))
            }
            Kind::Unsupported => look::method_tag("—"),
        };
        let hover = theme.accent;
        h_flex()
            .id(row)
            .w_full()
            .h(px(28.))
            .pl(px(6.) + px(14.) * depth as f32)
            .gap_2()
            .rounded(px(4.))
            .text_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(self.selected == Some(index), |el| el.bg(theme.accent))
            .child(tag)
            .child(div().flex_1().min_w_0().truncate().child(node.name.clone()))
            .on_click(cx.listener(move |this, _, window, cx| this.click_row(index, window, cx)))
    }

    /// Requêtes ouvertes, en onglets verticaux ou horizontaux.
    fn opened_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = self.opened.iter().map(|index| self.opened_tab(*index, cx).into_any_element()).collect();
        let pane = div().id("opened").flex().track_scroll(&self.opened_scroll).children(tabs);
        match self.prefs.tabs {
            TabLayout::Vertical => pane.flex_col().size_full().overflow_y_scroll(),
            // La molette fait aussi défiler les onglets horizontaux.
            TabLayout::Horizontal => {
                pane.flex_none().w_full().h(px(35.)).border_b_1().border_color(cx.theme().border).overflow_x_scroll()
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
        let selected = self.selected == Some(index);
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
            .border_color(theme.border)
            .map(|el| match self.prefs.tabs {
                TabLayout::Vertical => el.w_full().border_l_2().border_b_1(),
                TabLayout::Horizontal => el.min_w(px(120.)).max_w(px(260.)).border_r_1(),
            })
            .map(|el| match selected {
                true => el.bg(theme.accent),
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
        let text = self.fields[tab].state.read(cx).value();
        let enabled = |text: &str| from_lines(text).iter().filter(|p| !p.disabled).count();
        let body = self.selected.and_then(|i| match &self.collection.nodes[i].kind {
            Kind::Request(r) => Some(&r.body),
            _ => None,
        });
        match (tab, body) {
            (0, Some(Body::Multipart(parts))) => Content::count(parts.iter().filter(|p| !p.disabled).count()),
            (0, Some(Body::File(_))) => Content::Some,
            (0, Some(Body::Form(_))) | (1 | 2, _) => Content::count(enabled(&text)),
            (ENV_TAB, _) => Content::present(!matches!(text.trim(), "" | "{}")),
            _ => Content::present(!text.trim().is_empty()),
        }
    }

    fn request_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.selected.and_then(|i| match &self.collection.nodes[i].kind {
            Kind::Request(r) => match &r.body {
                Body::Multipart(parts) => Some(format!("Corps multipart ({} champs) : envoyé tel quel, non modifiable ici.", parts.len())),
                Body::File(path) => Some(format!("Corps envoyé depuis le fichier {path}.")),
                _ => None,
            },
            _ => None,
        });
        let locked = match self.selected {
            None if self.tab != ENV_TAB => Some("Choisis une requête dans la liste de gauche.".into()),
            _ => locked.filter(|_| self.tab == 0),
        };
        let hint = matches!(self.tab, 1 | 2).then_some("Une ligne par entrée : « nom: valeur ». « # » en début de ligne la désactive.");
        v_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(110.)).child(Select::new(&self.method).disabled(self.selected.is_none())))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.url)
                                .disabled(self.selected.is_none())
                                .token({
                                    let scope = self.scope.clone();
                                    move |token, _, _| look::variable_pill(token, &scope)
                                })
                                .on_token_click({
                                    let view = cx.entity();
                                    move |event, window, cx| {
                                        view.update(cx, |this, cx| this.edit_variable(event.range(), window, cx));
                                    }
                                }),
                        ),
                    )
                    .child(
                        Button::new("send").primary().label("Envoyer").loading(self.sending)
                            .disabled(self.selected.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
            .child(
                TabBar::new("request-tabs").underline().small().menu(true).selected_index(self.tab)
                    .children(TABS.iter().enumerate().map(|(i, t)| {
                        Tab::new().label(*t).when_some(self.content(i, cx).badge(cx), |tab, badge| tab.suffix(badge))
                    }))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.tab = *index;
                        cx.notify();
                    })),
            )
            .when_some(hint, |el, hint| {
                el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(hint))
            })
            .child(match locked {
                Some(text) => div().flex_1().text_sm().child(text),
                None => div().flex_1().min_h_0().child(Editor::new(&self.fields[self.tab].state).h_full()),
            })
    }

    fn response_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let outcome = self.selected.and_then(|i| self.sent.get(&i)).map(|s| &s.outcome);
        let response = outcome.and_then(|o| o.response.as_ref());
        let status = match (self.sending, response) {
            (true, _) => div().child("Envoi…"),
            (_, Some(r)) => h_flex()
                .gap_3()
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
        v_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(h_flex().h(px(32.)).text_sm().child(status))
            .when_some(outcome.and_then(|o| o.error.clone()), |el, error| {
                el.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .child(
                TabBar::new("response-tabs").underline().small().selected_index(self.response_tab)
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
                    })),
            )
            .child(if self.response_tab == 0 {
                div().flex_1().min_h_0().child(Editor::new(&self.response).h_full().readonly(true)).into_any_element()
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
            })
    }
}

impl Render for LiteApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = resizable_panel().size(px(260.)).child(self.sidebar(cx));
        let request = resizable_panel().child(self.request_pane(cx));
        let response = resizable_panel().child(self.response_pane(cx));
        let opened = self.opened_pane(cx);
        // Un identifiant par disposition : les largeurs réglées dans l'une ne s'appliquent pas à l'autre.
        let panes = match self.prefs.tabs {
            TabLayout::Vertical => h_resizable("panes")
                .child(sidebar)
                .child(request)
                .child(response)
                .child(resizable_panel().size(px(190.)).child(opened)),
            TabLayout::Horizontal => h_resizable("panes-under-tabs").child(sidebar).child(
                resizable_panel().child(
                    v_flex()
                        .size_full()
                        .child(opened)
                        .child(div().flex_1().min_h_0().child(h_resizable("request-response").child(request).child(response))),
                ),
            ),
        };
        v_flex()
            .size_full()
            .key_context("InsomniaLite")
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(index) = this.selected {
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
            Theme::sync_system_appearance(Some(window), cx);
            cx.new(|cx| LiteApp::new(path, window, cx))
        })
        .detach_and_log_err(cx);
    });
}

fn size_of_window() -> Size<Pixels> {
    gpui_kit::size(px(1400.), px(850.))
}
