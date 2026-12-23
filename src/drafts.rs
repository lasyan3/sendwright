//! Drafts: open, sendable requests that do not belong to a collection file yet.
//! A draft is a node detached from the tree: it uses the variables and authentication
//! of its collection, but saving starts from the roots and so does not write it.
use crate::{Key, LiteApp, Target};
use gpui_kit::component::{
    Disableable as _,
    button::{Button, ButtonRounded, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::*;
use sendwright::model::{Kind, Node, Scripts};

const NAME: &str = "New request";

/// Where to save: collection, folder (or root) and label.
type Place = (usize, Option<usize>, String);

impl LiteApp {
    pub fn is_draft(&self, key: Key) -> bool {
        self.drafts.contains(&key)
    }

    /// Collection whose environment a new draft uses; 0 if none is open.
    fn draft_book(&self) -> usize {
        match self.current {
            0 => self.shown.iter().copied().find(|i| self.books[*i].document.is_some()).unwrap_or(0),
            current => current,
        }
    }

    pub fn new_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commit(cx) {
            return;
        }
        let book = self.draft_book();
        let key = Key { book, node: self.books[book].collection.add_detached(Node::new_request(NAME)) };
        self.drafts.insert(key);
        self.select(key, window, cx);
        if self.key() == Some(key) {
            self.url.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.drafts.remove(&key);
        }
    }

    /// A draft that is still empty can go away without a question.
    pub fn is_blank(&self, key: Key) -> bool {
        let node = self.node(key);
        node.kind == Node::new_request("").kind
            && node.headers.is_empty()
            && node.auth.is_null()
            && node.scripts == Scripts::default()
    }

    /// Number of drafts that quitting would lose.
    pub fn unsaved_drafts(&self) -> usize {
        self.drafts.iter().filter(|key| !self.is_blank(**key)).count()
    }

    /// Adds a draft to a collection, where it becomes a request like any other.
    fn save_draft(&mut self, key: Key, book: usize, parent: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.contains(&key) || !self.is_draft(key) || self.books[book].document.is_none() || !self.commit(cx) {
            return;
        }
        let node = self.node(key).clone();
        let unnamed = node.name == NAME;
        let new = Key { book, node: self.books[book].collection.append(node, parent) };
        self.drafts.remove(&key);
        for opened in self.opened.iter_mut().chain(&mut self.back).filter(|k| **k == key) {
            *opened = new;
        }
        self.group_opened();
        if let Some(sent) = self.sent.remove(&key) {
            self.sent.insert(new, sent);
        }
        self.touch_book(book, cx);
        self.rebuild_rows();
        if self.key() == Some(key) {
            self.select(new, window, cx);
            if unnamed {
                self.start_rename(Target::Node(new), window, cx);
            }
        }
    }

    /// Saves the shown draft at the root of its collection.
    pub fn save_shown_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.key().filter(|key| self.config.is_none() && self.is_draft(*key)) else { return };
        match self.draft_book() {
            0 => self.message = Some("Create or open a collection first to save this request in it.".into()),
            book => self.save_draft(key, book, None, window, cx),
        }
        cx.notify();
    }

    /// Collections and folders where a draft can be saved, in tree order.
    fn places(&self) -> Vec<Place> {
        let mut places = vec![];
        for book in self.sorted_books() {
            let file = &self.books[book];
            if file.document.is_none() {
                continue;
            }
            places.push((book, None, "Collection root".to_owned()));
            let (sort, used) = (self.prefs.sort(), self.prefs.used(&file.path));
            let children = |parent| file.collection.sorted(parent, sort, &used).into_iter().rev();
            let mut stack: Vec<_> = children(None).map(|node| (node, 1)).collect();
            while let Some((node, depth)) = stack.pop() {
                if let Kind::Folder { .. } = file.collection.nodes[node].kind {
                    let name = format!("{}{}", "    ".repeat(depth), file.collection.nodes[node].name);
                    places.push((book, Some(node), name));
                    stack.extend(children(Some(node)).map(|node| (node, depth + 1)));
                }
            }
        }
        places
    }

    /// URL bar button that chooses where to save the shown draft.
    pub fn save_draft_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let key = self.key().filter(|key| self.is_draft(*key))?;
        let view = cx.entity();
        let button = Button::new("save-draft").ghost().label("Save to").dropdown_caret(true);
        Some(button.rounded(ButtonRounded::None).h_full().disabled(self.is_sending()).dropdown_menu(move |mut menu, _, cx| {
            let this = view.read(cx);
            let places: Vec<_> = this.places().into_iter().map(|place| (this.books[place.0].name(), place)).collect();
            if places.is_empty() {
                let view = view.clone();
                return menu.label("No collection open").item(PopupMenuItem::new("New collection").on_click(
                    move |_, window, cx| view.update(cx, |this, cx| this.new_collection(Target::Workspace, window, cx)),
                ));
            }
            menu = menu.max_h(px(420.)).scrollable(true);
            for (collection, (book, parent, name)) in places {
                if parent.is_none() {
                    menu = menu.label(collection);
                }
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| this.save_draft(key, book, parent, window, cx));
                }));
            }
            menu
        }))
    }
}
