#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Interface GPUI. Usage : `insomnia-lite [export.yaml]`.
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    resizable::{h_resizable, resizable_panel},
    select::{Select, SelectEvent, SelectState},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    http::Client,
    model::{Body, Collection, Kind, Pair},
    pipeline::{self, Outcome},
    save::Document,
};
use std::{collections::HashSet, path::PathBuf};

actions!(insomnia_lite, [Send, Open, Save]);

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const TABS: [&str; 6] = ["Corps", "Paramètres", "En-têtes", "Script avant", "Script après", "Environnement"];
const ENV_TAB: usize = 5;
/// Au-delà, seul le début de la réponse est affiché (la réponse complète reste accessible aux scripts).
const MAX_SHOWN: usize = 5 * 1024 * 1024;

/// Éditeur et texte chargé : seul un texte modifié est réécrit dans la collection.
struct Field {
    state: Entity<EditorState>,
    loaded: SharedString,
}

impl Field {
    fn new(language: &'static str, window: &mut Window, cx: &mut Context<LiteApp>) -> Self {
        let state = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true));
        Self { state, loaded: SharedString::default() }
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

struct LiteApp {
    client: Client,
    collection: Collection,
    document: Option<Document>,
    /// Modifications pas encore enregistrées.
    dirty: bool,
    /// Une question est affichée : évite d'en empiler une seconde.
    asking: bool,
    selected: Option<usize>,
    env: usize,
    tab: usize,
    response_tab: usize,
    sending: bool,
    outcome: Option<Outcome>,
    message: Option<SharedString>,
    expanded: HashSet<usize>,
    /// Lignes visibles de l'arbre : nœud et profondeur.
    rows: Vec<(usize, usize)>,
    method: Entity<SelectState<Vec<SharedString>>>,
    env_select: Entity<SelectState<Vec<SharedString>>>,
    url: Entity<InputState>,
    /// Même ordre que `TABS`.
    fields: [Field; 6],
    response: Entity<EditorState>,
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
        let methods: Vec<SharedString> = METHODS.iter().map(|m| (*m).into()).collect();
        let method = cx.new(|cx| SelectState::new(methods, Some(IndexPath::new(0)), window, cx));
        let env_select = cx.new(|cx| SelectState::new(Vec::<SharedString>::new(), None, window, cx));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
        let fields = ["json", "text", "text", "javascript", "javascript", "json"].map(|l| Field::new(l, window, cx));
        let response = cx.new(|cx| EditorState::new(window, cx).language("json").line_number(true));
        let mut subscriptions = vec![
            cx.subscribe_in(&url, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.send(window, cx),
                InputEvent::Change => this.set_dirty(true, cx),
                _ => {}
            }),
            cx.subscribe(&method, |this, _, _: &SelectEvent<Vec<SharedString>>, cx| this.set_dirty(true, cx)),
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
        subscriptions.extend(fields.iter().map(|field| {
            cx.subscribe(&field.state, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.set_dirty(true, cx);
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
        let mut this = Self {
            client: Client::default(),
            collection: Collection::default(),
            document: None,
            dirty: false,
            asking: false,
            selected: None,
            env: 0,
            tab: 0,
            response_tab: 0,
            sending: false,
            outcome: None,
            message: None,
            expanded: HashSet::new(),
            rows: vec![],
            method,
            env_select,
            url,
            fields,
            response,
            _subscriptions: subscriptions,
        };
        match path {
            Some(path) => this.load(path, window, cx),
            None => this.message = Some("Ouvre un export Insomnia v5 (.yaml) pour commencer.".into()),
        }
        this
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
                self.selected = None;
                self.outcome = None;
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
        self.outcome = None;
        for (field, text) in self.fields.iter_mut().zip(texts) {
            field.load(text, window, cx);
        }
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.method.update(cx, |s, cx| {
            let mut methods: Vec<SharedString> = METHODS.iter().map(|m| (*m).into()).collect();
            if !METHODS.contains(&method.as_str()) {
                methods.push(method.clone().into());
            }
            let row = methods.iter().position(|m| m.as_ref() == method).unwrap_or(0);
            s.set_items(methods, window, cx);
            s.set_selected_index(Some(IndexPath::new(row)), window, cx);
        });
        self.response.update(cx, |s, cx| s.set_value("", window, cx));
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
            (outcome, shown)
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
                this.response.update(cx, |s, cx| s.set_value(shown, window, cx));
                this.outcome = Some(outcome);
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
                    .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).truncate().child(self.collection.name.clone()))
                    .child(
                        Button::new("save").small().label(if self.dirty { "Enregistrer •" } else { "Enregistrer" })
                            .disabled(!self.dirty || self.document.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("open").small().label("Ouvrir…").disabled(self.sending)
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

    fn row(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let (index, depth) = self.rows[row];
        let node = &self.collection.nodes[index];
        let tag = match &node.kind {
            Kind::Request(r) => r.method.clone(),
            Kind::Folder { .. } => if self.expanded.contains(&index) { "▾" } else { "▸" }.into(),
            Kind::Unsupported => "—".into(),
        };
        let theme = cx.theme();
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
            .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(tag))
            .child(div().flex_1().min_w_0().truncate().child(node.name.clone()))
            .on_click(cx.listener(move |this, _, window, cx| this.click_row(index, window, cx)))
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
        let hint = matches!(self.tab, 1 | 2).then_some("Une ligne par entrée : « nom: valeur ». « # » en début de ligne la désactive.");
        v_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(110.)).child(Select::new(&self.method)))
                    .child(div().flex_1().child(Input::new(&self.url)))
                    .child(
                        Button::new("send").primary().label("Envoyer").loading(self.sending)
                            .disabled(self.selected.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
            .child(
                TabBar::new("request-tabs").underline().selected_index(self.tab)
                    .children(TABS.map(|t| Tab::new().label(t)))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.tab = *index;
                        cx.notify();
                    })),
            )
            .when_some(hint, |el, hint| {
                el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(hint))
            })
            .child(match locked.filter(|_| self.tab == 0) {
                Some(text) => div().flex_1().text_sm().child(text),
                None => div().flex_1().min_h_0().child(Editor::new(&self.fields[self.tab].state).h_full()),
            })
    }

    fn response_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let outcome = self.outcome.as_ref();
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
                TabBar::new("response-tabs").underline().selected_index(self.response_tab)
                    .child(Tab::new().label("Réponse"))
                    .child(Tab::new().label("En-têtes"))
                    .child(Tab::new().label(if total > 0 { format!("Console et tests ({passed}/{total})") } else { "Console et tests".into() }))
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
        v_flex()
            .size_full()
            .key_context("InsomniaLite")
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open(window, cx)))
            .when_some(self.message.clone(), |el, message| {
                el.child(div().p_2().text_sm().text_color(cx.theme().warning).child(message))
            })
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("panes")
                        .child(resizable_panel().size(px(280.)).child(self.sidebar(cx)))
                        .child(resizable_panel().child(self.request_pane(cx)))
                        .child(resizable_panel().child(self.response_pane(cx))),
                ),
            )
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
