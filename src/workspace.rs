//! Workspace: open collections and autosave.
use crate::{Config, Key, LiteApp, Target, runs};
use gpui_kit::*;
use sendwright::{
    history::History,
    model::{Collection, Env, Kind},
    prefs::{self, OpenedRequest},
    save::Document,
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Delay after the last change, to avoid writing at every keystroke.
const DELAY: Duration = Duration::from_millis(500);

/// Collection of the workspace.
pub struct Book {
    pub collection: Collection,
    /// `None` if the file could not be read.
    pub document: Option<Document>,
    /// Path of the file, which also identifies the collection in the preferences and history.
    pub path: String,
    /// Active environment: 0 for the base one.
    pub env: usize,
    /// Changes not saved yet.
    pub dirty: bool,
    /// The file changed elsewhere and the user put off the decision.
    paused: bool,
    /// Why reading or the last save failed.
    pub error: Option<String>,
}

impl Book {
    /// Stands in for a collection when none is open.
    pub fn empty() -> Self {
        Self {
            collection: Collection { envs: vec![Env::default()], ..Default::default() },
            document: None,
            path: String::new(),
            env: 0,
            dirty: false,
            paused: false,
            error: None,
        }
    }

    fn new(document: Document, collection: Collection) -> Self {
        let path = document.path.display().to_string();
        Self { collection, document: Some(document), path, ..Self::empty() }
    }

    fn open(path: &Path) -> Self {
        match Document::open(path) {
            Ok((document, collection)) => Self::new(document, collection),
            Err(e) => Self { path: path.display().to_string(), error: Some(format!("{e:#}")), ..Self::empty() },
        }
    }

    pub fn name(&self) -> String {
        match self.collection.name.trim() {
            "" if self.document.is_none() => {
                Path::new(&self.path).file_name().map_or(self.path.clone(), |n| n.to_string_lossy().into_owned())
            }
            "" => "Collection".into(),
            name => name.into(),
        }
    }

    /// Readable path, without the Windows long path prefix.
    pub fn shown_path(&self) -> &str {
        self.path.strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC")).unwrap_or(&self.path)
    }
}

/// Folder holding the history of all collections.
pub fn history_root() -> Option<PathBuf> {
    Some(prefs::folder()?.join("history"))
}

impl LiteApp {
    /// Reopens the collections and requests of the last session, then the file given as an argument.
    pub fn load_workspace(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in self.prefs.workspace() {
            self.add_book(Book::open(Path::new(&path)));
        }
        self.apply_retention();
        self.rebuild_rows();
        let shown = self.restore_opened();
        if let Some(key) = shown.or_else(|| self.startup_request().filter(|_| path.is_none())) {
            self.select(key, window, cx);
        }
        if let Some(path) = path {
            self.open_files(vec![path], window, cx);
        } else if self.shown.is_empty() {
            self.message = Some("Create a collection or open an Insomnia v5 export (.yaml) to get started.".into());
        }
    }

    /// Restores the tabs of the last session and returns the request to show. Those that no longer exist are ignored.
    fn restore_opened(&mut self) -> Option<Key> {
        let mut shown = None;
        for saved in self.prefs.opened() {
            let Some(book) = self.shown.iter().copied().find(|i| self.books[*i].path == saved.collection) else { continue };
            let nodes = &self.books[book].collection.nodes;
            let found = nodes.iter().position(|n| n.id == saved.request && matches!(n.kind, Kind::Request(_)));
            let Some(key) = found.map(|node| Key { book, node }) else { continue };
            if !self.opened.contains(&key) {
                self.opened.push(key);
            }
            if saved.shown {
                shown = Some(key);
            }
        }
        self.group_opened();
        shown.or(self.opened.last().copied())
    }

    /// Records the open requests if they changed. Drafts, which are in no file, are left out.
    pub fn remember_opened(&mut self, cx: &mut Context<Self>) {
        // An unreadable preferences file is only replaced on a user choice.
        if !self.prefs_readable {
            return;
        }
        let shown = self.key().or(self.back);
        let saved = self.prefs.opened();
        let mut opened: Vec<OpenedRequest> = self
            .opened
            .iter()
            .filter(|key| !self.is_draft(**key))
            .map(|key| OpenedRequest {
                collection: self.books[key.book].path.clone(),
                request: self.node(*key).id.clone(),
                shown: Some(*key) == shown,
            })
            .collect();
        // A collection that is unreadable for now, on an unplugged drive for example, keeps its tabs for next time.
        let unread = |path: &str| self.shown.iter().any(|i| self.books[*i].document.is_none() && self.books[*i].path == path);
        opened.extend(saved.iter().filter(|o| unread(&o.collection)).map(|o| OpenedRequest { shown: false, ..o.clone() }));
        if opened != saved {
            self.prefs.set_opened(&opened);
            self.save_prefs(cx);
        }
    }

    fn first_request(&self, book: usize) -> Option<Key> {
        // From the roots: neither drafts nor deleted requests.
        let collection = &self.books[book].collection;
        let nodes = collection.roots.iter().flat_map(|root| collection.subtree(*root));
        let node = nodes.filter(|i| matches!(collection.nodes[*i].kind, Kind::Request(_))).min()?;
        Some(Key { book, node })
    }

    /// Request shown at startup: preferably in an expanded collection, since showing it expands its own.
    fn startup_request(&self) -> Option<Key> {
        let books = self.sorted_books();
        let (folded, open): (Vec<_>, Vec<_>) = books.into_iter().partition(|i| self.prefs.collapsed(&self.books[*i].path));
        open.into_iter().chain(folded).find_map(|book| self.first_request(book))
    }

    fn add_book(&mut self, book: Book) -> usize {
        self.shown.push(self.books.len());
        self.push_book(book)
    }

    fn push_book(&mut self, mut book: Book) -> usize {
        let index = self.books.len();
        let active = self.prefs.active_env(&book.path);
        if !active.is_empty() {
            book.env = book.collection.envs.iter().position(|e| e.id == active).unwrap_or(0);
        }
        self.expanded.extend(book.collection.roots.iter().map(|node| Key { book: index, node: *node }));
        self.books.push(book);
        index
    }

    /// Records the list of collections. An unreadable preferences file is only replaced on a user choice.
    fn save_workspace(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.shown.iter().map(|i| self.books[*i].path.clone()).collect();
        self.prefs.set_workspace(&paths);
        self.save_prefs(cx);
    }

    pub fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.open_files(paths, window, cx)).ok();
            }
        })
        .detach();
    }

    /// Adds files to the workspace and shows the last one.
    fn open_files(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let (mut last, mut errors, mut new) = (None, vec![], vec![]);
        for path in paths {
            let book = Book::open(&path);
            let known = self.shown.iter().copied().find(|i| self.books[*i].path == book.path);
            match (known, book.error.clone()) {
                (_, Some(error)) => errors.push(error),
                // The file was unreadable at startup.
                (Some(known), None) if self.books[known].document.is_none() => {
                    last = self.replace_book(known, book, window, cx);
                    new.extend(last);
                }
                (Some(known), None) => last = Some(known),
                (None, None) => {
                    let added = self.add_book(book);
                    new.push(added);
                    last = Some(added);
                }
            }
        }
        self.save_workspace(cx);
        self.rebuild_rows();
        if let Some(book) = last {
            self.show_book(book, window, cx);
        }
        if !errors.is_empty() {
            self.message = Some(errors.join("\n").into());
        }
        // Deferred: a file given at startup is opened before the window can show a question.
        cx.defer_in(window, move |this, window, cx| this.warn_about_scripts(&new, window, cx));
        cx.notify();
    }

    /// Shows a request of a collection, preferably one already open, if none is already shown.
    fn show_book(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.current == book && self.selected.is_some() {
            return;
        }
        let opened = self.opened.iter().copied().find(|key| key.book == book);
        match opened.or_else(|| self.first_request(book)) {
            Some(key) => self.select(key, window, cx),
            None => {
                if self.leave_config(window, cx) {
                    self.activate(book, window, cx);
                }
            }
        }
    }

    pub fn new_collection(&mut self, _: Target, window: &mut Window, cx: &mut Context<Self>) {
        let created = match prefs::folder() {
            Some(folder) => Document::create(&folder.join("collections"), "New collection"),
            None => Err(anyhow::anyhow!("user folder not found")),
        };
        match created {
            Ok((document, collection)) => {
                let book = self.add_book(Book::new(document, collection));
                self.message = None;
                self.save_workspace(cx);
                self.show_book(book, window, cx);
                self.start_rename(Target::Root(book), window, cx);
            }
            Err(e) => self.message = Some(format!("Collection not created: {e:#}").into()),
        }
        cx.notify();
    }

    /// Makes a collection the one on screen, with no request shown. `false` if the current input cannot be left.
    pub fn activate(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.current == book {
            return true;
        }
        if !self.commit(cx) {
            return false;
        }
        self.switch_to(book, window, cx);
        true
    }

    /// Like `activate`, dropping the current input.
    fn switch_to(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.current = book;
        self.clear_request(window, cx);
        self.edit_env(self.books[book].env, window, cx);
        self.list_envs(window, cx);
    }

    /// Closes everything that shows a collection.
    fn leave_book(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.opened.retain(|key| key.book != book);
        self.sent.retain(|key, _| key.book != book);
        self.drafts.retain(|key| key.book != book);
        self.rename = None;
        if self.current == book {
            self.config = None;
            self.switch_to(0, window, cx);
        }
    }

    /// Puts a reread collection in place of `old`. `None`, with a message, while one of its requests is being sent.
    fn replace_book(&mut self, old: usize, book: Book, window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        if self.is_busy(old) {
            self.message = Some(runs::BUSY.into());
            cx.notify();
            return None;
        }
        let position = self.shown.iter().position(|i| *i == old)?;
        // Drafts do not come from the file: they move to the reread collection.
        let drafts: Vec<_> = self.opened.iter().copied().filter(|key| key.book == old && self.is_draft(*key)).collect();
        let drafts: Vec<_> = drafts.into_iter().map(|key| (self.node(key).clone(), self.sent.remove(&key))).collect();
        self.leave_book(old, window, cx);
        self.books[old].dirty = false;
        let new = self.push_book(book);
        for (node, sent) in drafts {
            let key = Key { book: new, node: self.books[new].collection.add_detached(node) };
            self.drafts.insert(key);
            self.opened.push(key);
            self.sent.extend(sent.map(|sent| (key, sent)));
        }
        self.shown[position] = new;
        self.rebuild_rows();
        Some(new)
    }

    /// Rereads a collection from its file and shows the same request again.
    pub fn reload(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Root(old) = target else { return };
        let book = Book::open(Path::new(&self.books[old].path));
        if let Some(error) = &book.error {
            self.message = Some(error.clone().into());
            self.books[old].error = Some(error.clone());
            cx.notify();
            return;
        }
        let selected = self.selected.filter(|_| self.current == old).map(|i| self.collection().nodes[i].id.clone());
        // The file changed outside the application: warns again if it brings other scripts.
        let new_scripts = book.collection.all_scripts() != self.books[old].collection.all_scripts();
        let Some(new) = self.replace_book(old, book, window, cx) else { return };
        self.message = None;
        let same = selected.and_then(|id| self.books[new].collection.nodes.iter().position(|n| n.id == id));
        match same {
            Some(node) => self.select(Key { book: new, node }, window, cx),
            None if self.current == 0 => self.show_book(new, window, cx),
            None => {}
        }
        if new_scripts {
            self.warn_about_scripts(&[new], window, cx);
        }
        cx.notify();
    }

    pub fn reveal(&mut self, target: Target, _: &mut Window, cx: &mut Context<Self>) {
        if let Target::Root(book) = target {
            cx.reveal_path(Path::new(self.books[book].shown_path()));
        }
    }

    pub fn manage_envs(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Target::Root(book) = target
            && self.leave_config(window, cx)
        {
            let shown = self.key();
            if self.activate(book, window, cx) {
                self.back = shown.or(self.back);
                self.show_config(Config::Environments, window, cx);
            }
        }
    }

    pub fn remove_book(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Root(book) = target else { return };
        if self.is_busy(book) {
            self.message = Some(runs::BUSY.into());
            cx.notify();
            return;
        }
        self.save_all(window, cx);
        let file = &self.books[book];
        let question = format!("Remove “{}”?", file.name());
        let lost = if file.dirty { "\n\nIts last changes could not be saved: they will be lost." } else { "" };
        let drafts = self.drafts.iter().any(|key| key.book == book && !self.is_blank(*key));
        let drafts = if drafts { "\n\nIts new unsaved requests will be lost." } else { "" };
        let detail = format!(
            "“Remove from the list” keeps the file, which can be opened again, and the history of its requests. “Delete the file” erases it permanently, along with the history of its requests.\n\n{}{lost}{drafts}",
            file.shown_path()
        );
        let answers = match file.document {
            Some(_) => &["Remove from the list", "Delete the file", "Cancel"][..],
            None => &["Remove from the list", "Cancel"],
        };
        self.ask(&question, &detail, answers, window, cx, move |this, answer, window, cx| {
            if answer == answers.len() - 1 || this.is_busy(book) {
                return;
            }
            let path = this.books[book].path.clone();
            if answer == 1 {
                if let Err(e) = std::fs::remove_file(&path) {
                    this.message = Some(format!("File not deleted: {e}").into());
                    cx.notify();
                    return;
                }
                this.prefs.forget(&path);
                if let Some(Err(e)) = history_root().map(|root| History::clear_collection(&root, &path)) {
                    this.message = Some(format!("{e:#}").into());
                }
            }
            this.leave_book(book, window, cx);
            this.books[book].dirty = false;
            this.shown.retain(|i| *i != book);
            this.save_workspace(cx);
            this.rebuild_rows();
            if this.current == 0
                && this.selected.is_none()
                && let Some(key) = this.opened.last().copied()
            {
                this.select(key, window, cx);
            }
            cx.notify();
        });
    }

    /// Reports a change to the shown collection.
    pub fn touch(&mut self, cx: &mut Context<Self>) {
        self.touch_book(self.current, cx);
    }

    /// Reports a change to the shown request.
    pub fn touch_request(&mut self, cx: &mut Context<Self>) {
        match self.key() {
            Some(key) => self.touch_target(Target::Node(key), cx),
            None => self.touch(cx),
        }
    }

    /// Reports a change to an item. A draft is not in the file: there is nothing to save.
    pub fn touch_target(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Node(key) if self.is_draft(key) => cx.notify(),
            Target::Root(book) | Target::Node(Key { book, .. }) => self.touch_book(book, cx),
            Target::Workspace => {}
        }
    }

    /// Reports a change, saved shortly after.
    pub fn touch_book(&mut self, book: usize, cx: &mut Context<Self>) {
        if self.books[book].document.is_some() {
            self.books[book].dirty = true;
            self.schedule_save(cx);
        }
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        let window = self.window;
        self.autosave = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DELAY).await;
            window
                .update(cx, |_, window, cx| this.update(cx, |this, cx| this.save_all(window, cx)).ok())
                .ok();
        });
    }

    /// Saves the changed collections.
    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An open question may be about saving: it waits for the answer.
        if self.asking {
            self.schedule_save(cx);
            return;
        }
        let invalid = self.sync(cx).err().map(|(_, error)| error);
        // The warning goes away once the input is fixed.
        if invalid.is_none() && self.message.as_deref() == self.invalid.as_deref() {
            self.message = None;
        }
        self.invalid = invalid;
        for book in self.shown.clone() {
            if self.books[book].dirty && !self.books[book].paused {
                self.save_book(book, window, cx);
            }
        }
        cx.notify();
    }

    /// Saves at once, including collections whose saving was paused.
    pub fn save_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for book in &mut self.books {
            book.paused = false;
        }
        self.commit(cx);
        self.save_all(window, cx);
    }

    fn save_book(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &self.books[book].document else { return };
        if !document.changed_on_disk() {
            self.write(book, cx);
            return;
        }
        let question = format!("The file of “{}” was changed or deleted by another program.", self.books[book].name());
        let detail = "“Replace” erases the changes made elsewhere. “Reload” drops your last changes.\n\n“Later” pauses saving this collection until Ctrl+S.";
        self.ask(&question, detail, &["Replace", "Reload", "Later"], window, cx, move |this, answer, window, cx| {
            match answer {
                0 => this.write(book, cx),
                1 if !this.is_busy(book) => this.reload(Target::Root(book), window, cx),
                _ => this.books[book].paused = true,
            }
            // Other collections may have waited for the answer.
            this.schedule_save(cx);
            cx.notify();
        });
    }

    pub fn write(&mut self, book: usize, cx: &mut Context<Self>) {
        // An invalid input in the shown collection still has to be saved.
        let invalid = self.invalid.is_some() && book == self.current;
        let Book { collection, document: Some(document), dirty, error, .. } = &mut self.books[book] else { return };
        match document.save(collection) {
            Ok(()) => (*dirty, *error) = (invalid, None),
            Err(e) => *error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    /// Saves before quitting; asks a question if something would be lost.
    pub fn can_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.save_all(window, cx);
        let dirty = self.shown.iter().any(|i| self.books[*i].dirty);
        let drafts = self.unsaved_drafts();
        let lost = dirty || drafts > 0;
        if lost {
            let mut reasons = vec![];
            if dirty {
                reasons.push(self.save_status().0);
            }
            if drafts > 0 {
                reasons.push(format!("New unsaved requests, which will be lost: {drafts}."));
            }
            let detail = reasons.join("\n\n");
            self.ask("Quit without saving everything?", &detail, &["Quit", "Cancel"], window, cx, |_, answer, window, _| {
                if answer == 0 {
                    window.remove_window();
                }
            });
        }
        !lost
    }

    /// Saving state; true if it needs the user's attention.
    pub fn save_status(&self) -> (String, bool) {
        let mut dirty = self.shown.iter().map(|i| &self.books[*i]).filter(|b| b.dirty).peekable();
        if dirty.peek().is_none() {
            return match self.unsaved_drafts() {
                0 => ("Everything is saved".into(), false),
                n => (format!("{n} unsaved request(s)"), false),
            };
        }
        for book in dirty {
            if let Some(error) = &book.error {
                return (format!("“{}” not saved: {error}", book.name()), true);
            }
            if book.paused {
                return (format!("“{}”: file changed elsewhere, saving paused (Ctrl+S)", book.name()), true);
            }
        }
        match &self.invalid {
            Some(error) => (format!("Not saved. {error}"), true),
            None => ("Saving…".into(), false),
        }
    }
}
