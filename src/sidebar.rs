//! Left menu: tree, its changes and the settings of a folder or collection.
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
use sendwright::{
    model::{Kind, Node},
    pipeline::is_active,
    tree::{Place, Sort},
};
use crate::workspace::Book;
use std::{cmp::Reverse, time::{SystemTime, UNIX_EPOCH}};

/// Name being edited.
pub struct Rename {
    target: Target,
    /// The field is in the request tab rather than in the tree.
    in_tab: bool,
    state: Entity<InputState>,
    _subscription: Subscription,
}

/// Height of a tree row, spacing included.
const ROW: f32 = 30.;

/// Name that follows the mouse while a request or a tab is dragged. It stays below the pointer, so as not to hide the new place.
pub struct DragLabel {
    pub name: SharedString,
    /// Position of the pointer in the dragged row.
    pub grip: Point<Pixels>,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = theme::panel(cx).px_2().py_1().text_sm().text_color(cx.theme().foreground).child(self.name.clone());
        div().pl(self.grip.x + px(14.)).pt(self.grip.y + px(18.)).child(label)
    }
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

    /// Collections in display order: sorting applies to them too.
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

    /// Keeps the shown request visible when the tree order changes.
    fn follow_request(&self) {
        if let Some(key) = self.key() {
            self.show_row(Target::Node(key));
        }
    }

    /// Expands the tree down to the shown request and scrolls it into view.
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

    /// Records the time of sending, to sort recently used requests.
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
        // It must be possible to leave the current input to show the new request.
        if self.commit(cx)
            && let Some(key) = self.add(Node::new_request("New request"), parent, cx)
        {
            self.select(key, window, cx);
            self.start_rename(Target::Node(key), window, cx);
        }
    }

    fn add_folder(&mut self, parent: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.add(Node::new_folder("New folder"), parent, cx) {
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

    /// Edits a name directly in the tree.
    pub fn start_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.rebuild_rows();
        self.show_row(target);
        self.edit_name(target, false, window, cx);
    }

    /// Edits the name of a request directly in its tab.
    pub fn rename_tab(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_name(Target::Node(key), true, window, cx);
    }

    fn edit_name(&mut self, target: Target, in_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        // The menu first gives the focus back to the previous element.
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

    /// An empty name keeps the old one.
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

    /// Drops the renaming in progress in the tab of a request that is closing.
    pub fn drop_rename(&mut self, key: Key) {
        self.rename.take_if(|r| r.in_tab && r.target == Target::Node(key));
    }

    /// Field for the name being edited, in place of the one in the tree or tab.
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

    /// Where a request dragged to this height of the tree would go. `None` if nothing would change.
    fn place_at(&self, dragged: Key, y: Pixels) -> Option<(usize, Place)> {
        let y = y / px(ROW);
        if y < 0. {
            return None;
        }
        // When sorted, only the folder or collection is chosen: the sorting gives the position.
        let (sorted, part) = (self.prefs.sort() != Sort::Manual, y.fract());
        let (book, place) = match self.rows.get(y as usize)?.0 {
            Target::Workspace => return None,
            Target::Root(book) => (book, Place::Inside(None)),
            Target::Node(key) if key == dragged => return None,
            Target::Node(key) => {
                let place = match self.is_folder(key) {
                    true if !sorted && part < 0.25 => Place::Before(key.node),
                    true => Place::Inside(Some(key.node)),
                    false if sorted => Place::Inside(self.node(key).parent),
                    false if part < 0.5 => Place::Before(key.node),
                    false => Place::After(key.node),
                };
                (key.book, place)
            }
        };
        let same = sorted && book == dragged.book && place == Place::Inside(self.node(dragged).parent);
        (!same && self.books[book].document.is_some()).then_some((book, place))
    }

    fn drag_to(&mut self, event: &DragMoveEvent<Key>, cx: &mut Context<Self>) {
        let (dragged, mouse) = (*event.drag(cx), event.event.position);
        let scrolled = self.rows_scroll.0.borrow().base_handle.offset().y;
        let inside = event.bounds.contains(&mouse);
        let place = inside.then(|| self.place_at(dragged, mouse.y - event.bounds.top() - scrolled)).flatten();
        if self.drop != place {
            self.drop = place;
            cx.notify();
        }
    }

    /// Highlight of the place where the dragged request would go: the folder that would receive it
    /// with its content, or a gap between two rows.
    fn drop_mark(&self, cx: &App) -> Option<Div> {
        let (book, place) = self.drop.filter(|_| cx.has_active_drag())?;
        let (target, after) = match place {
            Place::Inside(None) => (Target::Root(book), false),
            Place::Inside(Some(node)) | Place::Before(node) => (Target::Node(Key { book, node }), false),
            Place::After(node) => (Target::Node(Key { book, node }), true),
        };
        let row = self.rows.iter().position(|(t, _)| *t == target)?;
        let depth = self.rows[row].1;
        let top = px(ROW) * (row + after as usize) as f32 + self.rows_scroll.0.borrow().base_handle.offset().y;
        let (left, top, height, tint) = match place {
            Place::Inside(_) => {
                let content = self.rows[row + 1..].iter().take_while(|(_, d)| *d > depth).count();
                (px(0.), top + px(1.), px(ROW) * (content + 1) as f32 - px(2.), 0.12)
            }
            _ => (indent(depth), top - px(7.), px(14.), 0.3),
        };
        let color = cx.theme().primary;
        let mark = div().absolute().left(left).right(px(12.)).top(top).h(height).rounded(px(6.));
        Some(mark.border_2().border_color(color).bg(color.opacity(tint)))
    }

    /// Moves the dragged request to the place shown in the tree.
    fn finish_drag(&mut self, dragged: Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some((book, place)) = self.drop.take() else { return };
        cx.notify();
        let key = if book == dragged.book {
            if !self.books[book].collection.move_to(dragged.node, place) {
                return;
            }
            self.touch_book(book, cx);
            dragged
        } else {
            let Some(key) = self.change_book(dragged, book, place, cx) else { return };
            key
        };
        match self.node(key).parent {
            Some(node) => _ = self.expanded.insert(Key { book, node }),
            None => self.set_collapsed(book, false, cx),
        }
        self.rebuild_rows();
        if key != dragged && self.key() == Some(dragged) {
            self.select(key, window, cx);
        }
        if let Some(row) = self.rows.iter().position(|(t, _)| *t == Target::Node(key)) {
            self.rows_scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        // The variables of the folders above are no longer the same.
        self.refresh_scope(cx);
    }

    /// Moves a request to another collection, with its tab, last response and history. `None`, with a message, if it stays.
    fn change_book(&mut self, old: Key, book: usize, place: Place, cx: &mut Context<Self>) -> Option<Key> {
        if self.sending.contains(&old) {
            self.message = Some(runs::BUSY.into());
            return None;
        }
        // Both files are written from the current input.
        if !self.commit(cx) {
            return None;
        }
        let item = self.books[old.book].document.as_ref()?.item(self.node(old));
        let changed = self.books[book].document.as_ref()?.changed_on_disk();
        let item = match item {
            Ok(item) if !changed => item,
            other => {
                let reason = other.err().map_or("the file of the other collection was changed by another program".into(), |e| format!("{e:#}"));
                self.message = Some(format!("Request not moved: {reason}.").into());
                return None;
            }
        };
        let node = self.node(old).clone();
        let new = Key { book, node: self.books[book].collection.import(&node, item, place) };
        // It leaves its file only once written in the other one: a failure cannot lose it.
        self.write(book, cx);
        if let Some(error) = self.books[book].error.clone() {
            self.books[book].collection.remove(new.node);
            self.message = Some(format!("Request not moved: {error}").into());
            return None;
        }
        if let Some((from, to)) = self.history(old).zip(self.history(new))
            && let Err(e) = from.move_to(&to)
        {
            self.message = Some(format!("{e:#}").into());
        }
        let used = self.prefs.used(&self.books[old.book].path).get(&node.id).copied();
        if let Some(at) = used {
            let id = self.node(new).id.clone();
            self.prefs.set_used(&self.books[book].path, &id, at);
            if self.prefs_readable {
                self.save_prefs(cx);
            }
        }
        self.books[old.book].collection.remove(old.node);
        self.touch_book(old.book, cx);
        for opened in self.opened.iter_mut().chain(&mut self.back).filter(|k| **k == old) {
            *opened = new;
        }
        self.group_opened();
        if let Some(sent) = self.sent.remove(&old) {
            self.sent.insert(new, sent);
        }
        Some(new)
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
            (false, _) => "The request and its history will be deleted.".to_owned(),
            (true, 0) => "The folder will be deleted.".to_owned(),
            (true, n) => format!("The folder, its content ({n} request(s)) and their history will be deleted."),
        };
        let node = self.node(key);
        let question = format!("Delete “{}”?", node.name);
        // A non-empty folder can go away without its content.
        let full = !node.children.is_empty();
        let answers = if full { &["Delete everything", "Keep the content", "Cancel"][..] } else { &["Delete", "Cancel"] };
        let detail = match full {
            true => format!("{detail}\n\n“Keep the content” moves it up to the folder's level; only the folder is deleted.{}", lost_settings(node)),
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
                // The folder's variables are no longer visible from the shown request.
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

    /// A request of this node is being sent: its history would be created again after the deletion.
    fn is_sending_in(&self, key: Key) -> bool {
        let nodes = self.books[key.book].collection.subtree(key.node);
        nodes.into_iter().any(|node| self.sending.contains(&Key { node, ..key }))
    }

    /// Number of requests among these nodes and their content.
    fn count(&self, book: usize, nodes: &[usize]) -> usize {
        let all = nodes.iter().flat_map(|node| self.books[book].collection.subtree(*node));
        all.filter(|node| !self.is_folder(Key { book, node: *node })).count()
    }

    fn open_menu(&mut self, _: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_files(window, cx);
    }

    fn scripts_menu(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Target::Root(book) = target {
            self.show_scripts(book, window, cx);
        }
    }

    /// Actions offered on a tree row.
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
                menu = menu.item(item("New collection", Self::new_collection)).item(item("Open a file…", Self::open_menu));
                return sort_items(menu.separator().label("Sort by"), sort, &view);
            }
            if root == Some(false) {
                return menu.item(item("Try again", Self::reload)).item(item("Remove from the list…", Self::remove_book));
            }
            if container {
                menu = menu
                    .item(item("New request", Self::add_request))
                    .item(item("New folder", Self::add_folder))
                    .separator()
                    .item(item("Authentication…", Self::configure));
            }
            if request {
                menu = menu.item(item("Duplicate", Self::duplicate));
            }
            if root.is_some() {
                menu = menu
                    .item(item("Environments…", Self::manage_envs))
                    .item(item("Scripts…", Self::scripts_menu))
                    .item(item("Rename", Self::start_rename))
                    .item(item("Show the file", Self::reveal));
                return menu.separator().item(item("Remove…", Self::remove_book).danger());
            }
            menu.item(item("Rename", Self::start_rename)).separator().item(item("Delete…", Self::delete).danger())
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
            // `Select` fills the available space: its height is fixed so that the tree can show.
            .child(
                h_flex()
                    .flex_none()
                    .w_full()
                    .h(theme::FIELD)
                    .gap_1()
                    .child(div().flex_1().min_w_0().h_full().child(
                        theme::field(Select::new(&self.env_select).small(), cx).disabled(none).placeholder("Environment"),
                    ))
                    .child(
                        Button::new("environments").ghost().small().icon(IconName::Settings2).disabled(none)
                            .tooltip("Manage environments")
                            .on_click(cx.listener(|this, _, window, cx| this.show_config(Config::Environments, window, cx))),
                    )
                    .child(self.preferences(cx)),
            )
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Key>, _, cx| this.drag_to(event, cx)))
                    .on_drop(cx.listener(|this, dragged: &Key, window, cx| this.finish_drag(*dragged, window, cx)))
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
                    .children(self.drop_mark(cx))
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
                        Button::new("new-collection").small().h(theme::FIELD).primary().flex_auto().label("New collection").font_weight(FontWeight::SEMIBOLD)
                            .on_click(cx.listener(|this, _, window, cx| this.new_collection(Target::Workspace, window, cx))),
                    )
                    .child(
                        Button::new("open").small().h(theme::FIELD).flex_auto().label("Open…")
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
        // A collection or folder shows its number of requests.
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
        // A folder stands out by its band and its bold name.
        let folder = matches!(target, Target::Node(key) if self.is_folder(key));
        let bold = folder || !matches!(target, Target::Node(_));
        let current = match self.config {
            Some(Config::Auth(config)) => config == target,
            Some(Config::Environments) => target == Target::Root(self.current),
            Some(Config::Scripts(book)) => target == Target::Root(book),
            Some(Config::Privacy) => false,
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
            .pl(indent(depth))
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
        let dragged = match target {
            Target::Node(key) if !folder => Some((key, SharedString::from(name.clone()))),
            _ => None,
        };
        let line = line.cursor_pointer()
            .when_some(dragged, |el, (key, name)| {
                el.on_drag(key, move |_, grip, _, cx| cx.new(|_| DragLabel { name: name.clone(), grip }))
            })
            .child(div().flex_1().min_w_0().truncate().when(bold, |el| el.font_weight(FontWeight::BOLD))
                .when(failure.is_some(), |el| el.text_color(theme.danger)).child(name))
            .child(
                // The menu button takes the place of the request count under the mouse.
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
                // The first click has already done what is needed.
                Target::Node(key) if event.click_count() > 2 && !this.is_folder(key) => {}
                _ => this.click_row(target, window, cx),
            }))
            .when_some(failure, |el, error| el.tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)))
            .context_menu(menu);
        spaced(line)
    }

    /// Settings of a folder or collection.
    pub fn config_pane(&self, target: Target, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, scope) = match target {
            Target::Node(key) => (format!("Folder “{}”", self.node(key).name), "Folder"),
            _ => (format!("Collection “{}”", self.books[self.current].name()), "Collection"),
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
                        Button::new("close-config").ghost().small().icon(IconName::Close).tooltip("Back to the request")
                            .on_click(cx.listener(|this, _, window, cx| this.close_config(window, cx))),
                    ),
            )
            .child(div().text_sm().text_color(muted).child(format!(
                "{scope} authentication, used by requests that do not have their own:"
            )))
            .child(self.auth_editor(target, cx));
        div().size_full().p(theme::GAP).child(pane)
    }
}

/// Left margin of the content of a tree row.
fn indent(depth: usize) -> Pixels {
    px(6.) + px(14.) * depth.saturating_sub(1) as f32
}

/// Tree row set apart from its neighbors and the scrollbar; all have the same height for `uniform_list`.
fn spaced(line: impl IntoElement) -> AnyElement {
    div().w_full().h(px(ROW)).py(px(1.)).pr(px(12.)).child(line).into_any_element()
}

/// Warns about the folder settings that its content will no longer get.
fn lost_settings(folder: &Node) -> String {
    let has_vars = matches!(&folder.kind, Kind::Folder { vars } if !vars.is_empty());
    let settings = [
        (is_active(&folder.auth), "authentication"),
        (has_vars, "variables"),
        (!folder.headers.is_empty(), "headers"),
        (!folder.scripts.pre.trim().is_empty() || !folder.scripts.after.trim().is_empty(), "scripts"),
    ];
    let lost: Vec<&str> = settings.into_iter().filter(|(set, _)| *set).map(|(_, name)| name).collect();
    if lost.is_empty() { String::new() } else { format!(" Its settings will be lost: {}.", lost.join(", ")) }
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
