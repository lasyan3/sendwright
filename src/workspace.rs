//! Espace de travail : collections ouvertes et enregistrement automatique.
use crate::{Config, Key, LiteApp, Target, runs};
use gpui_kit::*;
use insomnia_lite::{
    history::History,
    model::{Collection, Env, Kind},
    prefs::{self, OpenedRequest},
    save::Document,
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Attente après la dernière modification, pour ne pas écrire à chaque lettre.
const DELAY: Duration = Duration::from_millis(500);

/// Collection de l'espace de travail.
pub struct Book {
    pub collection: Collection,
    /// `None` si le fichier n'a pas pu être lu.
    pub document: Option<Document>,
    /// Chemin du fichier, qui désigne aussi la collection dans les préférences et l'historique.
    pub path: String,
    /// Environnement actif : 0 pour celui de base.
    pub env: usize,
    /// Modifications pas encore enregistrées.
    pub dirty: bool,
    /// Le fichier a changé ailleurs et l'utilisateur a remis sa décision à plus tard.
    paused: bool,
    /// Raison de l'échec de la lecture ou du dernier enregistrement.
    pub error: Option<String>,
}

impl Book {
    /// Tient la place d'une collection quand aucune n'est ouverte.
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

    /// Chemin lisible, sans le préfixe des chemins longs de Windows.
    pub fn shown_path(&self) -> &str {
        self.path.strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC")).unwrap_or(&self.path)
    }
}

/// Dossier de l'historique de toutes les collections.
pub fn history_root() -> Option<PathBuf> {
    Some(prefs::folder()?.join("history"))
}

impl LiteApp {
    /// Rouvre les collections et les requêtes de la dernière session, puis le fichier passé en argument.
    pub fn load_workspace(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in self.prefs.workspace() {
            self.add_book(Book::open(Path::new(&path)));
        }
        self.rebuild_rows();
        let shown = self.restore_opened();
        if let Some(key) = shown.or_else(|| self.startup_request().filter(|_| path.is_none())) {
            self.select(key, window, cx);
        }
        if let Some(path) = path {
            self.open_files(vec![path], window, cx);
        } else if self.shown.is_empty() {
            self.message = Some("Crée une collection ou ouvre un export Insomnia v5 (.yaml) pour commencer.".into());
        }
    }

    /// Remet les onglets de la dernière session et donne la requête à afficher. Celles qui n'existent plus sont ignorées.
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

    /// Retient les requêtes ouvertes si elles ont changé. Les brouillons, absents de tout fichier, n'en font pas partie.
    pub fn remember_opened(&mut self, cx: &mut Context<Self>) {
        // Un fichier de préférences illisible n'est remplacé que sur un choix de l'utilisateur.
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
        // Une collection illisible pour l'instant, sur un disque débranché par exemple, garde ses onglets pour la prochaine fois.
        let unread = |path: &str| self.shown.iter().any(|i| self.books[*i].document.is_none() && self.books[*i].path == path);
        opened.extend(saved.iter().filter(|o| unread(&o.collection)).map(|o| OpenedRequest { shown: false, ..o.clone() }));
        if opened != saved {
            self.prefs.set_opened(&opened);
            self.save_prefs(cx);
        }
    }

    fn first_request(&self, book: usize) -> Option<Key> {
        // Depuis les racines : ni les brouillons, ni les requêtes supprimées.
        let collection = &self.books[book].collection;
        let nodes = collection.roots.iter().flat_map(|root| collection.subtree(*root));
        let node = nodes.filter(|i| matches!(collection.nodes[*i].kind, Kind::Request(_))).min()?;
        Some(Key { book, node })
    }

    /// Requête affichée au démarrage : de préférence dans une collection dépliée, car l'afficher déplie la sienne.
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

    /// Retient la liste des collections. Un fichier de préférences illisible n'est remplacé que sur un choix de l'utilisateur.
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
            prompt: Some("Ouvrir".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.open_files(paths, window, cx)).ok();
            }
        })
        .detach();
    }

    /// Ajoute des fichiers à l'espace de travail et affiche le dernier.
    fn open_files(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let (mut last, mut errors) = (None, vec![]);
        for path in paths {
            let book = Book::open(&path);
            let known = self.shown.iter().copied().find(|i| self.books[*i].path == book.path);
            match (known, book.error.clone()) {
                (_, Some(error)) => errors.push(error),
                // Le fichier était illisible au démarrage.
                (Some(known), None) if self.books[known].document.is_none() => last = self.replace_book(known, book, window, cx),
                (Some(known), None) => last = Some(known),
                (None, None) => last = Some(self.add_book(book)),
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
        cx.notify();
    }

    /// Affiche une requête d'une collection, de préférence déjà ouverte, si aucune n'y est déjà affichée.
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
            Some(folder) => Document::create(&folder.join("collections"), "Nouvelle collection"),
            None => Err(anyhow::anyhow!("dossier de l'utilisateur introuvable")),
        };
        match created {
            Ok((document, collection)) => {
                let book = self.add_book(Book::new(document, collection));
                self.message = None;
                self.save_workspace(cx);
                self.show_book(book, window, cx);
                self.start_rename(Target::Root(book), window, cx);
            }
            Err(e) => self.message = Some(format!("Collection non créée : {e:#}").into()),
        }
        cx.notify();
    }

    /// Fait d'une collection celle de l'écran, sans requête affichée. `false` si la saisie en cours ne peut pas être quittée.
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

    /// Comme `activate`, en abandonnant la saisie en cours.
    fn switch_to(&mut self, book: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.current = book;
        self.clear_request(window, cx);
        self.edit_env(self.books[book].env, window, cx);
        self.list_envs(window, cx);
    }

    /// Ferme tout ce qui montre une collection.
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

    /// Met une collection relue à la place de `old`. `None`, avec un message, pendant un de ses envois.
    fn replace_book(&mut self, old: usize, book: Book, window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        if self.is_busy(old) {
            self.message = Some(runs::BUSY.into());
            cx.notify();
            return None;
        }
        let position = self.shown.iter().position(|i| *i == old)?;
        // Les brouillons ne viennent pas du fichier : ils passent dans la collection relue.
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

    /// Relit une collection depuis son fichier et réaffiche la même requête.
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
        let Some(new) = self.replace_book(old, book, window, cx) else { return };
        self.message = None;
        let same = selected.and_then(|id| self.books[new].collection.nodes.iter().position(|n| n.id == id));
        match same {
            Some(node) => self.select(Key { book: new, node }, window, cx),
            None if self.current == 0 => self.show_book(new, window, cx),
            None => {}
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
        let question = format!("Retirer « {} » ?", file.name());
        let lost = if file.dirty { "\n\nSes dernières modifications n'ont pas pu être enregistrées : elles seront perdues." } else { "" };
        let drafts = self.drafts.iter().any(|key| key.book == book && !self.is_blank(*key));
        let drafts = if drafts { "\n\nSes nouvelles requêtes non enregistrées seront perdues." } else { "" };
        let detail = format!(
            "« Retirer de la liste » garde le fichier, qui peut être rouvert. « Supprimer le fichier » l'efface définitivement, avec l'historique de ses requêtes.\n\n{}{lost}{drafts}",
            file.shown_path()
        );
        let answers = match file.document {
            Some(_) => &["Retirer de la liste", "Supprimer le fichier", "Annuler"][..],
            None => &["Retirer de la liste", "Annuler"],
        };
        self.ask(&question, &detail, answers, window, cx, move |this, answer, window, cx| {
            if answer == answers.len() - 1 || this.is_busy(book) {
                return;
            }
            let path = this.books[book].path.clone();
            if answer == 1 {
                if let Err(e) = std::fs::remove_file(&path) {
                    this.message = Some(format!("Fichier non supprimé : {e}").into());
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

    /// Signale une modification de la collection affichée.
    pub fn touch(&mut self, cx: &mut Context<Self>) {
        self.touch_book(self.current, cx);
    }

    /// Signale une modification de la requête affichée.
    pub fn touch_request(&mut self, cx: &mut Context<Self>) {
        match self.key() {
            Some(key) => self.touch_target(Target::Node(key), cx),
            None => self.touch(cx),
        }
    }

    /// Signale une modification d'un élément. Un brouillon n'est pas dans le fichier : il n'y a rien à enregistrer.
    pub fn touch_target(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Node(key) if self.is_draft(key) => cx.notify(),
            Target::Root(book) | Target::Node(Key { book, .. }) => self.touch_book(book, cx),
            Target::Workspace => {}
        }
    }

    /// Signale une modification, enregistrée peu après.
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

    /// Enregistre les collections modifiées.
    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Une question ouverte peut porter sur l'enregistrement : il attend la réponse.
        if self.asking {
            self.schedule_save(cx);
            return;
        }
        let invalid = self.sync(cx).err().map(|(_, error)| error);
        // L'avertissement disparaît une fois la saisie corrigée.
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

    /// Enregistre aussitôt, y compris les collections dont l'enregistrement était suspendu.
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
        let question = format!("Le fichier de « {} » a été modifié ou supprimé par un autre programme.", self.books[book].name());
        let detail = "« Remplacer » efface les changements faits ailleurs. « Recharger » abandonne tes dernières modifications.\n\n« Plus tard » suspend l'enregistrement de cette collection jusqu'à Ctrl+S.";
        self.ask(&question, detail, &["Remplacer", "Recharger", "Plus tard"], window, cx, move |this, answer, window, cx| {
            match answer {
                0 => this.write(book, cx),
                1 if !this.is_busy(book) => this.reload(Target::Root(book), window, cx),
                _ => this.books[book].paused = true,
            }
            // D'autres collections ont pu attendre la réponse.
            this.schedule_save(cx);
            cx.notify();
        });
    }

    fn write(&mut self, book: usize, cx: &mut Context<Self>) {
        // Une saisie invalide de la collection affichée reste à enregistrer.
        let invalid = self.invalid.is_some() && book == self.current;
        let Book { collection, document: Some(document), dirty, error, .. } = &mut self.books[book] else { return };
        match document.save(collection) {
            Ok(()) => (*dirty, *error) = (invalid, None),
            Err(e) => *error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    /// Enregistre avant de quitter ; pose une question si quelque chose serait perdu.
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
                reasons.push(format!("Nouvelles requêtes non enregistrées, qui seront perdues : {drafts}."));
            }
            let detail = reasons.join("\n\n");
            self.ask("Quitter sans tout enregistrer ?", &detail, &["Quitter", "Annuler"], window, cx, |_, answer, window, _| {
                if answer == 0 {
                    window.remove_window();
                }
            });
        }
        !lost
    }

    /// État de l'enregistrement ; vrai s'il demande l'attention de l'utilisateur.
    pub fn save_status(&self) -> (String, bool) {
        let mut dirty = self.shown.iter().map(|i| &self.books[*i]).filter(|b| b.dirty).peekable();
        if dirty.peek().is_none() {
            return match self.unsaved_drafts() {
                0 => ("Tout est enregistré".into(), false),
                n => (format!("{n} requête(s) non enregistrée(s)"), false),
            };
        }
        for book in dirty {
            if let Some(error) = &book.error {
                return (format!("« {} » non enregistrée : {error}", book.name()), true);
            }
            if book.paused {
                return (format!("« {} » : fichier modifié ailleurs, enregistrement suspendu (Ctrl+S)", book.name()), true);
            }
        }
        match &self.invalid {
            Some(error) => (format!("Non enregistré. {error}"), true),
            None => ("Enregistrement…".into(), false),
        }
    }
}
