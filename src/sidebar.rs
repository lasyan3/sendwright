//! Menu de gauche : arborescence, ses modifications et les réglages d'un dossier ou de la racine.
use crate::{LiteApp, Target, look, theme};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    select::Select,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    model::{Kind, Node},
    pipeline::is_active,
    tree::Sort,
};
use std::time::{SystemTime, UNIX_EPOCH};

/// Nom en cours de modification dans l'arbre.
pub struct Rename {
    node: usize,
    state: Entity<InputState>,
    _subscription: Subscription,
}

type Action = fn(&mut LiteApp, Target, &mut Window, &mut Context<LiteApp>);

impl LiteApp {
    /// Désigne la collection ouverte dans les préférences.
    fn collection_key(&self) -> Option<String> {
        self.document.as_ref().map(|d| d.path.display().to_string())
    }

    fn sort(&self) -> Sort {
        self.collection_key().map_or(Sort::Manual, |key| self.prefs.sort(&key))
    }

    fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        let Some(key) = self.collection_key() else { return };
        self.prefs.set_sort(&key, sort);
        self.save_prefs(cx);
        self.rebuild_rows();
        cx.notify();
    }

    /// Retient la date d'envoi, pour le tri des requêtes utilisées récemment.
    pub fn mark_used(&mut self, node: usize, cx: &mut Context<Self>) {
        let Some(key) = self.collection_key() else { return };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.prefs.set_used(&key, &self.collection.nodes[node].id, now);
        if self.prefs_readable {
            self.save_prefs(cx);
        }
        self.rebuild_rows();
    }

    pub fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(key) = self.collection_key() else { return };
        let (sort, used) = (self.prefs.sort(&key), self.prefs.used(&key));
        self.rows.push((None, 0));
        let children = |parent| self.collection.sorted(parent, sort, &used).into_iter().rev();
        let mut stack: Vec<_> = children(None).map(|i| (i, 1)).collect();
        while let Some((index, depth)) = stack.pop() {
            self.rows.push((Some(index), depth));
            if self.expanded.contains(&index) {
                stack.extend(children(Some(index)).map(|i| (i, depth + 1)));
            }
        }
    }

    fn show_row(&self, node: usize) {
        if let Some(row) = self.rows.iter().position(|(n, _)| *n == Some(node)) {
            self.rows_scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn click_row(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Root => self.show_config(Some(target), window, cx),
            Target::Node(index) if self.is_folder(index) => {
                if !self.expanded.remove(&index) {
                    self.expanded.insert(index);
                }
                self.rebuild_rows();
                cx.notify();
            }
            Target::Node(index) => self.select(index, window, cx),
        }
    }

    fn is_folder(&self, index: usize) -> bool {
        matches!(self.collection.nodes[index].kind, Kind::Folder { .. })
    }

    fn add_request(&mut self, parent: Target, window: &mut Window, cx: &mut Context<Self>) {
        // La saisie en cours doit pouvoir être quittée pour afficher la nouvelle requête.
        if !self.sending && self.commit(cx) {
            let node = self.add(Node::new_request("Nouvelle requête"), parent);
            self.select(node, window, cx);
            self.start_rename(node, window, cx);
        }
    }

    fn add_folder(&mut self, parent: Target, window: &mut Window, cx: &mut Context<Self>) {
        let node = self.add(Node::new_folder("Nouveau dossier"), parent);
        self.expanded.insert(node);
        self.start_rename(node, window, cx);
    }

    fn add(&mut self, node: Node, parent: Target) -> usize {
        let parent = match parent {
            Target::Root => None,
            Target::Node(index) => Some(index),
        };
        self.expanded.extend(parent);
        self.dirty = true;
        self.collection.append(node, parent)
    }

    fn duplicate(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Node(index) = target else { return };
        if !self.sending && self.commit(cx) {
            let copy = self.collection.duplicate(index);
            self.dirty = true;
            self.select(copy, window, cx);
            self.start_rename(copy, window, cx);
        }
    }

    fn rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Target::Node(index) = target {
            self.start_rename(index, window, cx);
        }
    }

    fn start_rename(&mut self, node: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.rebuild_rows();
        self.show_row(node);
        cx.notify();
        // Le menu rend d'abord le focus à l'élément précédent.
        cx.on_next_frame(window, move |this, window, cx| {
            let name = this.collection.nodes[node].name.clone();
            let end = name.len();
            let state = cx.new(|cx| InputState::new(window, cx).default_value(name));
            let subscription = cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.finish_rename(true, cx);
                }
            });
            state.update(cx, |s, cx| {
                s.set_selected_range(0..end, cx);
                s.focus(window, cx);
            });
            this.rename = Some(Rename { node, state, _subscription: subscription });
            cx.notify();
        });
    }

    /// Un nom vide laisse l'ancien.
    fn finish_rename(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else { return };
        let name = rename.state.read(cx).value().trim().to_owned();
        let node = &mut self.collection.nodes[rename.node];
        if keep && !name.is_empty() && node.name != name {
            node.name = name;
            self.dirty = true;
            self.rebuild_rows();
            self.show_row(rename.node);
        }
        cx.notify();
    }

    fn delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Node(index) = target else { return };
        if self.sending {
            return;
        }
        let requests = self.collection.subtree(index).into_iter().filter(|i| !self.is_folder(*i)).count();
        let detail = match (self.is_folder(index), requests) {
            (false, _) => "La requête sera retirée du fichier au prochain enregistrement.".to_owned(),
            (true, 0) => "Le dossier sera retiré du fichier au prochain enregistrement.".to_owned(),
            (true, n) => format!("Le dossier et son contenu ({n} requête(s)) seront retirés du fichier au prochain enregistrement."),
        };
        let node = &self.collection.nodes[index];
        let question = format!("Supprimer « {} » ?", node.name);
        // Un dossier plein peut disparaître sans son contenu.
        let full = !node.children.is_empty();
        let answers = if full { &["Tout supprimer", "Garder le contenu", "Annuler"][..] } else { &["Supprimer", "Annuler"] };
        let detail = match full {
            true => format!("{detail}\n\n« Garder le contenu » le déplace au niveau du dossier, qui est seul supprimé.{}", lost_settings(node)),
            false => detail,
        };
        self.ask(&question, &detail, answers, window, cx, move |this, answer, window, cx| {
            if answer == answers.len() - 1 || this.sending || !this.commit(cx) {
                return;
            }
            if answer == 1 {
                this.collection.dissolve(index);
                this.dirty = true;
                if this.config == Some(target) {
                    this.show_config(None, window, cx);
                }
                this.rebuild_rows();
                // Les variables du dossier ne sont plus visibles depuis la requête affichée.
                this.refresh_scope(cx);
                cx.notify();
                return;
            }
            let removed = this.collection.remove(index);
            this.dirty = true;
            this.rename = None;
            this.opened.retain(|i| !removed.contains(i));
            this.sent.retain(|i, _| !removed.contains(i));
            if this.selected.is_some_and(|i| removed.contains(&i)) {
                this.clear_request(window, cx);
                if this.config.is_none()
                    && let Some(next) = this.opened.last().copied()
                {
                    this.select(next, window, cx);
                }
            }
            if matches!(this.config, Some(Target::Node(i)) if removed.contains(&i)) {
                this.show_config(None, window, cx);
            }
            this.rebuild_rows();
            cx.notify();
        });
    }

    fn configure(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.show_config(Some(target), window, cx);
    }

    /// Actions proposées sur une ligne de l'arbre.
    fn row_menu(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + use<> {
        let view = cx.entity();
        let sort = self.sort();
        let container = match target {
            Target::Root => true,
            Target::Node(index) => self.is_folder(index),
        };
        let request = matches!(target, Target::Node(i) if matches!(self.collection.nodes[i].kind, Kind::Request(_)));
        move |mut menu, _, _| {
            let item = |label: &'static str, action: Action| {
                let view = view.clone();
                PopupMenuItem::new(label)
                    .on_click(move |_, window, cx| view.update(cx, |this, cx| action(this, target, window, cx)))
            };
            if container {
                menu = menu
                    .item(item("Nouvelle requête", Self::add_request))
                    .item(item("Nouveau dossier", Self::add_folder))
                    .separator()
                    .item(item("Authentification…", Self::configure));
            }
            if request {
                menu = menu.item(item("Dupliquer", Self::duplicate));
            }
            if target == Target::Root {
                return sort_items(menu.separator().label("Trier par"), sort, &view);
            }
            menu.item(item("Renommer", Self::rename)).separator().item(item("Supprimer…", Self::delete).danger())
        }
    }

    pub fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .size_full()
            .gap_2()
            .p(theme::GAP)
            .child(
                h_flex()
                    .gap_2()
                    .px_1()
                    .child(img(self.icon.clone()).flex_none().size(px(22.)))
                    .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).truncate().child("Insomnia Lite"))
                    .child(self.preferences(cx)),
            )
            // `Select` remplit la place disponible : sa hauteur est fixée pour laisser l'arbre s'afficher.
            .child(
                div().flex_none().w_full().h(px(28.)).child(
                    Select::new(&self.env_select).small().disabled(self.sending).placeholder("Environnement"),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list(
                            "requests",
                            self.rows.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range.map(|row| this.row(row, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.rows_scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.rows_scroll),
            )
            .child(
                h_flex()
                    .flex_none()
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
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let (index, depth) = self.rows[row];
        let target = index.map_or(Target::Root, Target::Node);
        let menu = self.row_menu(target, cx);
        let theme = cx.theme();
        let icons = |icons: &[IconName]| {
            let icons = icons.iter().map(|icon| Icon::new(icon.clone()).size(px(14.)));
            h_flex().flex_none().gap_1().text_color(theme.muted_foreground).children(icons.collect::<Vec<_>>())
        };
        let (tag, name) = match index.map(|i| (i, &self.collection.nodes[i])) {
            None if self.collection.name.is_empty() => (icons(&[IconName::BookOpen]), "Collection".to_owned()),
            None => (icons(&[IconName::BookOpen]), self.collection.name.clone()),
            Some((i, node)) => {
                let tag = match &node.kind {
                    Kind::Request(r) => look::method_tag(&r.method),
                    Kind::Folder { .. } => {
                        let chevron = if self.expanded.contains(&i) { IconName::ChevronDown } else { IconName::ChevronRight };
                        icons(&[chevron]).child(look::folder_icon(cx))
                    }
                    Kind::Unsupported => look::method_tag("—"),
                };
                (tag, node.name.clone())
            }
        };
        // Un dossier se distingue par son bandeau, son nom en gras et son nombre de requêtes.
        let folder = index.filter(|i| self.is_folder(*i));
        let count = folder.map(|i| self.collection.subtree(i).into_iter().filter(|n| !self.is_folder(*n)).count());
        let current = self.config.map_or(self.selected == index && index.is_some(), |config| config == target);
        let hover = theme.accent;
        let id = index.map_or(0, |i| i + 1);
        let group = SharedString::from(format!("row-{id}"));
        let line = h_flex()
            .id(("row", id))
            .group(group.clone())
            .w_full()
            .h(px(28.))
            .pl(px(6.) + px(14.) * depth.saturating_sub(1) as f32)
            .pr_1()
            .gap_2()
            .rounded(px(6.))
            .text_sm()
            .when(folder.is_some(), |el| el.bg(theme::band(cx)))
            .map(|el| match current {
                true => el.bg(theme::selected(cx)).font_weight(FontWeight::SEMIBOLD),
                false => el.hover(move |s| s.bg(hover)),
            })
            .child(tag);
        if let Some(rename) = self.rename.as_ref().filter(|r| Some(r.node) == index) {
            let input = div().flex_1().min_w_0().child(Input::new(&rename.state).xsmall());
            let line = line
                .child(input.capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_rename(false, cx);
                    }
                })));
            return spaced(line);
        }
        let line = line.cursor_pointer()
            .child(div().flex_1().min_w_0().truncate().when(index.is_none() || folder.is_some(), |el| el.font_weight(FontWeight::BOLD)).child(name))
            .child(
                // Le bouton du menu prend la place du nombre de requêtes sous la souris.
                h_flex()
                    .relative()
                    .flex_none()
                    .justify_end()
                    .min_w(px(22.))
                    .h_full()
                    .children(count.map(|n| {
                        div().pr_1().text_xs().text_color(theme.muted_foreground)
                            .group_hover(group.clone(), |s| s.invisible())
                            .child(n.to_string())
                    }))
                    .child(
                        h_flex().absolute().right_0().h_full().invisible().group_hover(group, |s| s.visible()).child(
                            Button::new(("row-menu", id)).ghost().xsmall().icon(IconName::Ellipsis).dropdown_menu(menu.clone()),
                        ),
                    ),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| match target {
                Target::Node(index) if event.click_count() == 2 && !this.is_folder(index) => this.start_rename(index, window, cx),
                // Le premier clic a déjà fait le nécessaire.
                Target::Node(index) if event.click_count() > 2 && !this.is_folder(index) => {}
                _ => this.click_row(target, window, cx),
            }))
            .context_menu(menu);
        spaced(line)
    }

    /// Réglages d'un dossier ou de la racine.
    pub fn config_pane(&self, target: Target, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, scope) = match target {
            Target::Root => (format!("Collection « {} »", self.collection.name), "de la collection"),
            Target::Node(i) => (format!("Dossier « {} »", self.collection.nodes[i].name), "du dossier"),
        };
        let muted = cx.theme().muted_foreground;
        let (view, sort) = (cx.entity(), self.sort());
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
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        Button::new("close-config").ghost().small().icon(IconName::Close).tooltip("Revenir à la requête")
                            .on_click(cx.listener(|this, _, window, cx| this.show_config(None, window, cx))),
                    ),
            )
            .when(target == Target::Root, |el| {
                el.child(
                    h_flex().flex_none().gap_2().child(div().text_sm().text_color(muted).child("Trier par")).child(
                        Button::new("sort").small().label(sort.label()).dropdown_caret(true)
                            .dropdown_menu(move |menu, _, _| sort_items(menu, sort, &view)),
                    ),
                )
            })
            .child(div().text_sm().text_color(muted).child(format!(
                "Authentification {scope}, utilisée par les requêtes qui n'ont pas la leur :"
            )))
            .child(self.auth_editor(target, cx));
        div().size_full().p(theme::GAP).child(pane)
    }
}

/// Ligne de l'arbre détachée de ses voisines et de l'ascenseur ; toutes ont la même hauteur pour `uniform_list`.
fn spaced(line: impl IntoElement) -> AnyElement {
    div().w_full().h(px(30.)).py(px(1.)).pr(px(12.)).child(line).into_any_element()
}

/// Avertit des réglages du dossier dont son contenu ne profitera plus.
fn lost_settings(folder: &Node) -> String {
    let has_vars = matches!(&folder.kind, Kind::Folder { vars } if !vars.is_empty());
    let settings = [
        (is_active(&folder.auth), "authentification"),
        (has_vars, "variables"),
        (!folder.headers.is_empty(), "en-têtes"),
        (!folder.scripts.pre.trim().is_empty() || !folder.scripts.after.trim().is_empty(), "scripts"),
    ];
    let lost: Vec<&str> = settings.into_iter().filter(|(set, _)| *set).map(|(_, name)| name).collect();
    if lost.is_empty() { String::new() } else { format!(" Ses réglages seront perdus : {}.", lost.join(", ")) }
}

fn sort_items(mut menu: PopupMenu, current: Sort, view: &Entity<LiteApp>) -> PopupMenu {
    for (sort, _, label) in Sort::ALL {
        let view = view.clone();
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(sort == current)
                .on_click(move |_, _, cx| view.update(cx, |this, cx| this.set_sort(sort, cx))),
        );
    }
    menu
}
