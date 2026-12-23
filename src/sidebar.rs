//! Menu de gauche : arborescence, ses modifications et les réglages d'un dossier ou d'une collection.
use crate::{Config, Key, LiteApp, Target, look, runs, theme};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    select::Select,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::{
    model::{Kind, Node},
    pipeline::is_active,
    tree::Sort,
};
use crate::workspace::Book;
use std::{cmp::Reverse, time::{SystemTime, UNIX_EPOCH}};

/// Nom en cours de modification.
pub struct Rename {
    target: Target,
    /// Le champ est dans l'onglet de la requête plutôt que dans l'arbre.
    in_tab: bool,
    state: Entity<InputState>,
    _subscription: Subscription,
}

type Action = fn(&mut LiteApp, Target, &mut Window, &mut Context<LiteApp>);

impl LiteApp {
    fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.prefs.set_sort(sort);
        self.save_prefs(cx);
        self.rebuild_rows();
        self.follow_request();
        cx.notify();
    }

    /// Collections dans l'ordre d'affichage : le tri s'applique aussi à elles.
    pub fn sorted_books(&self) -> Vec<usize> {
        let mut books = self.shown.clone();
        let name = |i: &usize| self.books[*i].name().to_lowercase();
        match self.prefs.sort() {
            Sort::Manual => {}
            Sort::NameAsc => books.sort_by_cached_key(name),
            Sort::NameDesc => books.sort_by_cached_key(|i| Reverse(name(i))),
            Sort::Recent => books.sort_by_cached_key(|i| Reverse(self.prefs.used(&self.books[*i].path).into_values().max())),
        }
        books
    }

    /// Garde la requête affichée visible quand l'arbre change d'ordre.
    fn follow_request(&self) {
        if let Some(key) = self.key() {
            self.show_row(Target::Node(key));
        }
    }

    /// Déplie l'arbre jusqu'à la requête affichée et la fait défiler dans la partie visible.
    pub fn show_in_tree(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.key().filter(|key| !self.is_draft(*key)) else { return };
        let Key { book, node } = key;
        self.expanded.extend(self.books[book].collection.ancestors(node).into_iter().map(|node| Key { book, node }));
        if self.prefs.collapsed(&self.books[book].path) {
            self.set_collapsed(book, false, cx);
        } else {
            self.rebuild_rows();
        }
        self.follow_request();
        cx.notify();
    }

    /// Retient la date d'envoi, pour le tri des requêtes utilisées récemment.
    pub fn mark_used(&mut self, node: usize, cx: &mut Context<Self>) {
        let book = &self.books[self.current];
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.prefs.set_used(&book.path, &book.collection.nodes[node].id, now);
        if self.prefs_readable {
            self.save_prefs(cx);
        }
        self.rebuild_rows();
        self.follow_request();
    }

    pub fn rebuild_rows(&mut self) {
        self.rows = vec![(Target::Workspace, 0)];
        for book in self.sorted_books() {
            self.rows.push((Target::Root(book), 1));
            let Book { collection, path, .. } = &self.books[book];
            if self.prefs.collapsed(path) {
                continue;
            }
            let (sort, used) = (self.prefs.sort(), self.prefs.used(path));
            let children = |parent| collection.sorted(parent, sort, &used).into_iter().rev();
            let mut stack: Vec<_> = children(None).map(|i| (i, 2)).collect();
            while let Some((node, depth)) = stack.pop() {
                let key = Key { book, node };
                self.rows.push((Target::Node(key), depth));
                if self.expanded.contains(&key) {
                    stack.extend(children(Some(node)).map(|i| (i, depth + 1)));
                }
            }
        }
    }

    fn show_row(&self, target: Target) {
        if let Some(row) = self.rows.iter().position(|(t, _)| *t == target) {
            self.rows_scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn click_row(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Workspace => {}
            Target::Root(book) => {
                let collapsed = self.prefs.collapsed(&self.books[book].path);
                self.set_collapsed(book, !collapsed, cx);
            }
            Target::Node(key) if self.is_folder(key) => {
                if !self.expanded.remove(&key) {
                    self.expanded.insert(key);
                }
                self.rebuild_rows();
                cx.notify();
            }
            Target::Node(key) => self.select(key, window, cx),
        }
    }

    fn set_collapsed(&mut self, book: usize, collapsed: bool, cx: &mut Context<Self>) {
        self.prefs.set_collapsed(&self.books[book].path, collapsed);
        if self.prefs_readable {
            self.save_prefs(cx);
        }
        self.rebuild_rows();
        cx.notify();
    }

    pub fn node(&self, key: Key) -> &Node {
        &self.books[key.book].collection.nodes[key.node]
    }

    fn is_folder(&self, key: Key) -> bool {
        matches!(self.node(key).kind, Kind::Folder { .. })
    }

    fn add_request(&mut self, parent: Target, window: &mut Window, cx: &mut Context<Self>) {
        // La saisie en cours doit pouvoir être quittée pour afficher la nouvelle requête.
        if self.commit(cx)
            && let Some(key) = self.add(Node::new_request("Nouvelle requête"), parent, cx)
        {
            self.select(key, window, cx);
            self.start_rename(Target::Node(key), window, cx);
        }
    }

    fn add_folder(&mut self, parent: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.add(Node::new_folder("Nouveau dossier"), parent, cx) {
            self.expanded.insert(key);
            self.start_rename(Target::Node(key), window, cx);
        }
    }

    fn add(&mut self, node: Node, parent: Target, cx: &mut Context<Self>) -> Option<Key> {
        let (book, parent) = match parent {
            Target::Workspace => return None,
            Target::Root(book) => {
                self.set_collapsed(book, false, cx);
                (book, None)
            }
            Target::Node(key) => {
                self.expanded.insert(key);
                (key.book, Some(key.node))
            }
        };
        let node = self.books[book].collection.append(node, parent);
        self.touch_book(book, cx);
        Some(Key { book, node })
    }

    fn duplicate(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Node(Key { book, node }) = target else { return };
        if self.commit(cx) {
            let copy = Key { book, node: self.books[book].collection.duplicate(node) };
            self.touch_book(book, cx);
            self.select(copy, window, cx);
            self.start_rename(Target::Node(copy), window, cx);
        }
    }

    /// Modifie un nom directement dans l'arbre.
    pub fn start_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.rebuild_rows();
        self.show_row(target);
        self.edit_name(target, false, window, cx);
    }

    /// Modifie le nom d'une requête directement dans son onglet.
    pub fn rename_tab(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_name(Target::Node(key), true, window, cx);
    }

    fn edit_name(&mut self, target: Target, in_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        // Le menu rend d'abord le focus à l'élément précédent.
        cx.on_next_frame(window, move |this, window, cx| {
            let name = match target {
                Target::Workspace => return,
                Target::Root(book) => this.books[book].collection.name.clone(),
                Target::Node(key) => this.node(key).name.clone(),
            };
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
            this.rename = Some(Rename { target, in_tab, state, _subscription: subscription });
            cx.notify();
        });
    }

    /// Un nom vide laisse l'ancien.
    fn finish_rename(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else { return };
        let name = rename.state.read(cx).value().trim().to_owned();
        let current = match rename.target {
            Target::Workspace => return,
            Target::Root(book) => &mut self.books[book].collection.name,
            Target::Node(key) => &mut self.books[key.book].collection.nodes[key.node].name,
        };
        if keep && !name.is_empty() && *current != name {
            *current = name;
            self.touch_target(rename.target, cx);
            self.rebuild_rows();
            self.show_row(rename.target);
        }
        cx.notify();
    }

    /// Abandonne le renommage en cours dans l'onglet d'une requête qui se ferme.
    pub fn drop_rename(&mut self, key: Key) {
        self.rename.take_if(|r| r.in_tab && r.target == Target::Node(key));
    }

    /// Champ du nom en cours de modification, à la place de celui de l'arbre ou de l'onglet.
    pub fn name_input(&self, target: Target, in_tab: bool, cx: &mut Context<Self>) -> Option<Div> {
        let rename = self.rename.as_ref().filter(|r| r.target == target && r.in_tab == in_tab)?;
        let input = div().flex_1().min_w_0().child(Input::new(&rename.state).xsmall());
        Some(input.capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.finish_rename(false, cx);
            }
        })))
    }

    fn delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Node(key) = target else { return };
        let Key { book, node: index } = key;
        if self.is_sending_in(key) {
            self.message = Some(runs::BUSY.into());
            cx.notify();
            return;
        }
        let requests = self.count(book, &[index]);
        let detail = match (self.is_folder(key), requests) {
            (false, _) => "La requête et son historique seront supprimés.".to_owned(),
            (true, 0) => "Le dossier sera supprimé.".to_owned(),
            (true, n) => format!("Le dossier, son contenu ({n} requête(s)) et leur historique seront supprimés."),
        };
        let node = self.node(key);
        let question = format!("Supprimer « {} » ?", node.name);
        // Un dossier plein peut disparaître sans son contenu.
        let full = !node.children.is_empty();
        let answers = if full { &["Tout supprimer", "Garder le contenu", "Annuler"][..] } else { &["Supprimer", "Annuler"] };
        let detail = match full {
            true => format!("{detail}\n\n« Garder le contenu » le déplace au niveau du dossier, qui est seul supprimé.{}", lost_settings(node)),
            false => detail,
        };
        self.ask(&question, &detail, answers, window, cx, move |this, answer, window, cx| {
            if answer == answers.len() - 1 || this.is_sending_in(key) || !this.commit(cx) {
                return;
            }
            if answer == 1 {
                this.books[book].collection.dissolve(index);
                this.touch_book(book, cx);
                if this.config == Some(Config::Auth(target)) {
                    this.close_config(window, cx);
                }
                this.rebuild_rows();
                // Les variables du dossier ne sont plus visibles depuis la requête affichée.
                this.refresh_scope(cx);
                cx.notify();
                return;
            }
            let removed: Vec<Key> =
                this.books[book].collection.remove(index).into_iter().map(|node| Key { book, node }).collect();
            this.touch_book(book, cx);
            this.rename = None;
            this.opened.retain(|key| !removed.contains(key));
            this.sent.retain(|key, _| !removed.contains(key));
            for key in &removed {
                if let Some(Err(e)) = this.history(*key).map(|h| h.clear()) {
                    this.message = Some(format!("{e:#}").into());
                }
            }
            if this.key().is_some_and(|key| removed.contains(&key)) {
                this.clear_request(window, cx);
                if this.config.is_none()
                    && let Some(next) = this.opened.last().copied()
                {
                    this.select(next, window, cx);
                }
            }
            if matches!(this.config, Some(Config::Auth(Target::Node(key))) if removed.contains(&key)) {
                this.close_config(window, cx);
            }
            this.rebuild_rows();
            cx.notify();
        });
    }

    fn configure(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.show_config(Config::Auth(target), window, cx);
    }

    /// Une requête de ce nœud est en cours d'envoi : son historique serait recréé après la suppression.
    fn is_sending_in(&self, key: Key) -> bool {
        let nodes = self.books[key.book].collection.subtree(key.node);
        nodes.into_iter().any(|node| self.sending.contains(&Key { node, ..key }))
    }

    /// Nombre de requêtes parmi ces nœuds et leur contenu.
    fn count(&self, book: usize, nodes: &[usize]) -> usize {
        let all = nodes.iter().flat_map(|node| self.books[book].collection.subtree(*node));
        all.filter(|node| !self.is_folder(Key { book, node: *node })).count()
    }

    fn open_menu(&mut self, _: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_files(window, cx);
    }

    /// Actions proposées sur une ligne de l'arbre.
    fn row_menu(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + use<> {
        let view = cx.entity();
        let root = match target {
            Target::Root(book) => Some(self.books[book].document.is_some()),
            _ => None,
        };
        let sort = self.prefs.sort();
        let container = match target {
            Target::Workspace => false,
            Target::Root(_) => true,
            Target::Node(key) => self.is_folder(key),
        };
        let request = matches!(target, Target::Node(key) if matches!(self.node(key).kind, Kind::Request(_)));
        move |mut menu, _, _| {
            let item = |label: &'static str, action: Action| {
                let view = view.clone();
                PopupMenuItem::new(label)
                    .on_click(move |_, window, cx| view.update(cx, |this, cx| action(this, target, window, cx)))
            };
            if target == Target::Workspace {
                menu = menu.item(item("Nouvelle collection", Self::new_collection)).item(item("Ouvrir un fichier…", Self::open_menu));
                return sort_items(menu.separator().label("Trier par"), sort, &view);
            }
            if root == Some(false) {
                return menu.item(item("Réessayer", Self::reload)).item(item("Retirer de la liste…", Self::remove_book));
            }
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
            if root.is_some() {
                menu = menu
                    .item(item("Environnements…", Self::manage_envs))
                    .item(item("Renommer", Self::start_rename))
                    .item(item("Afficher le fichier", Self::reveal));
                return menu.separator().item(item("Retirer…", Self::remove_book).danger());
            }
            menu.item(item("Renommer", Self::start_rename)).separator().item(item("Supprimer…", Self::delete).danger())
        }
    }

    pub fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (status, alert) = self.save_status();
        let tooltip = SharedString::from(status.clone());
        let none = self.current == 0;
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
                h_flex()
                    .flex_none()
                    .w_full()
                    .h(px(28.))
                    .gap_1()
                    .child(div().flex_1().min_w_0().h_full().child(
                        Select::new(&self.env_select).small().disabled(none).placeholder("Environnement"),
                    ))
                    .child(
                        Button::new("environments").ghost().small().icon(IconName::Settings2).disabled(none)
                            .tooltip("Gérer les environnements")
                            .on_click(cx.listener(|this, _, window, cx| this.show_config(Config::Environments, window, cx))),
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
                div()
                    .id("save-status")
                    .flex_none()
                    .w_full()
                    .px_1()
                    .text_xs()
                    .truncate()
                    .text_color(if alert { cx.theme().danger } else { cx.theme().muted_foreground })
                    .child(status)
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        Button::new("new-collection").small().flex_auto().label("Nouvelle collection")
                            .on_click(cx.listener(|this, _, window, cx| this.new_collection(Target::Workspace, window, cx))),
                    )
                    .child(
                        Button::new("open").small().flex_auto().label("Ouvrir…")
                            .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx))),
                    ),
            )
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let (target, depth) = self.rows[row];
        let menu = self.row_menu(target, cx);
        let rename = self.name_input(target, false, cx);
        let theme = cx.theme();
        let icons = |icons: &[IconName]| {
            let icons = icons.iter().map(|icon| Icon::new(icon.clone()).size(px(14.)));
            h_flex().flex_none().gap_1().text_color(theme.muted_foreground).children(icons.collect::<Vec<_>>())
        };
        let chevron = |open: bool| if open { IconName::ChevronDown } else { IconName::ChevronRight };
        let mut failure = None;
        // Une collection ou un dossier affiche son nombre de requêtes.
        let (tag, name, count) = match target {
            Target::Workspace => (icons(&[IconName::Inbox]), "Personal Workspace".to_owned(), None),
            Target::Root(index) => {
                let book = &self.books[index];
                let icon = if book.document.is_some() { IconName::BookOpen } else { IconName::TriangleAlert };
                if book.document.is_none() {
                    failure = book.error.clone();
                }
                let open = !self.prefs.collapsed(&book.path);
                let tag = icons(&[chevron(open), icon])
                    .when(book.document.is_some(), |el| el.child(look::collection_dot(self.book_color(index, cx))));
                (tag, book.name(), Some(self.count(index, &book.collection.roots)))
            }
            Target::Node(key) => {
                let node = self.node(key);
                let tag = match &node.kind {
                    Kind::Request(r) => look::method_tag(&r.method),
                    Kind::Folder { .. } => icons(&[chevron(self.expanded.contains(&key))]).child(look::folder_icon(cx)),
                    Kind::Unsupported => look::method_tag("—"),
                };
                (tag, node.name.clone(), self.is_folder(key).then(|| self.count(key.book, &[key.node])))
            }
        };
        // Un dossier se distingue par son bandeau et son nom en gras.
        let folder = matches!(target, Target::Node(key) if self.is_folder(key));
        let bold = folder || !matches!(target, Target::Node(_));
        let current = match self.config {
            Some(Config::Auth(config)) => config == target,
            Some(Config::Environments) => target == Target::Root(self.current),
            None => self.key().map(Target::Node) == Some(target),
        };
        let hover = theme.accent;
        let group = SharedString::from(match target {
            Target::Workspace => "row".to_owned(),
            Target::Root(book) => format!("row-{book}"),
            Target::Node(key) => format!("row-{}-{}", key.book, key.node),
        });
        let line = h_flex()
            .id(group.clone())
            .group(group.clone())
            .w_full()
            .h(px(28.))
            .pl(px(6.) + px(14.) * depth.saturating_sub(1) as f32)
            .pr_1()
            .gap_2()
            .rounded(px(6.))
            .text_sm()
            .when(folder, |el| el.bg(theme::band(cx)))
            .map(|el| match current {
                true => el.bg(theme::selected(cx)).font_weight(FontWeight::SEMIBOLD),
                false => el.hover(move |s| s.bg(hover)),
            })
            .child(tag);
        if let Some(input) = rename {
            return spaced(line.child(input));
        }
        let line = line.cursor_pointer()
            .child(div().flex_1().min_w_0().truncate().when(bold, |el| el.font_weight(FontWeight::BOLD))
                .when(failure.is_some(), |el| el.text_color(theme.danger)).child(name))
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
                            Button::new("row-menu").ghost().xsmall().icon(IconName::Ellipsis).dropdown_menu(menu.clone()),
                        ),
                    ),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| match target {
                Target::Node(key) if event.click_count() == 2 && !this.is_folder(key) => this.start_rename(target, window, cx),
                // Le premier clic a déjà fait le nécessaire.
                Target::Node(key) if event.click_count() > 2 && !this.is_folder(key) => {}
                _ => this.click_row(target, window, cx),
            }))
            .when_some(failure, |el, error| el.tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)))
            .context_menu(menu);
        spaced(line)
    }

    /// Réglages d'un dossier ou d'une collection.
    pub fn config_pane(&self, target: Target, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, scope) = match target {
            Target::Node(key) => (format!("Dossier « {} »", self.node(key).name), "du dossier"),
            _ => (format!("Collection « {} »", self.books[self.current].name()), "de la collection"),
        };
        let muted = cx.theme().muted_foreground;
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
                            .on_click(cx.listener(|this, _, window, cx| this.close_config(window, cx))),
                    ),
            )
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
