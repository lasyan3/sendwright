//! Modification et tri de l'arborescence. Un nœud garde son indice toute la session :
//! une suppression le détache de son parent sans déplacer les autres.
use crate::model::{Collection, Kind, Node, Request, Scripts, Vars, new_id};
use serde_json::Value;
use std::{cmp::Reverse, collections::HashMap};

/// Ordre d'affichage ; il ne change pas le fichier.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sort {
    /// Ordre du fichier.
    #[default]
    Manual,
    NameAsc,
    NameDesc,
    /// Dernières requêtes envoyées en premier.
    Recent,
}

impl Sort {
    /// Valeur dans le fichier de préférences et intitulé.
    pub const ALL: [(Sort, &str, &str); 4] = [
        (Sort::Manual, "manual", "Ordre du fichier"),
        (Sort::NameAsc, "name-asc", "Nom (A → Z)"),
        (Sort::NameDesc, "name-desc", "Nom (Z → A)"),
        (Sort::Recent, "recent", "Utilisées récemment d'abord"),
    ];
}

fn blank(name: &str, kind: Kind, prefix: &str) -> Node {
    Node {
        id: new_id(prefix),
        name: name.into(),
        parent: None,
        position: 0,
        sort_key: 0.0,
        source: None,
        template: None,
        moved: false,
        children: vec![],
        headers: vec![],
        auth: Value::Null,
        scripts: Scripts::default(),
        kind,
    }
}

impl Node {
    pub fn new_folder(name: &str) -> Self {
        blank(name, Kind::Folder { vars: Vars::new() }, "fld")
    }

    pub fn new_request(name: &str) -> Self {
        let request = Request { method: "GET".into(), render_body: true, encode_url: true, ..Default::default() };
        blank(name, Kind::Request(Box::new(request)), "req")
    }
}

impl Collection {
    /// Contenu d'un dossier, ou de la racine.
    pub fn children(&self, parent: Option<usize>) -> &[usize] {
        parent.map_or(&self.roots, |i| &self.nodes[i].children)
    }

    pub(crate) fn children_mut(&mut self, parent: Option<usize>) -> &mut Vec<usize> {
        match parent {
            Some(i) => &mut self.nodes[i].children,
            None => &mut self.roots,
        }
    }

    /// Ajoute un nœud hors de l'arborescence : il n'est ni affiché ni enregistré avec elle.
    pub fn add_detached(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// Ajoute un nœud à la fin d'un dossier, ou de la racine.
    pub fn append(&mut self, node: Node, parent: Option<usize>) -> usize {
        self.insert(node, parent, self.children(parent).len())
    }

    fn insert(&mut self, mut node: Node, parent: Option<usize>, at: usize) -> usize {
        let siblings = self.children(parent);
        let key = |i: usize| siblings.get(i).map(|n| self.nodes[*n].sort_key);
        node.sort_key = match (at.checked_sub(1).and_then(key), key(at)) {
            (Some(before), Some(after)) => before + (after - before) / 2.0,
            (Some(before), None) => before + 1.0,
            (None, Some(after)) => after - 1.0,
            (None, None) => 0.0,
        };
        node.parent = parent;
        let index = self.nodes.len();
        self.nodes.push(node);
        self.children_mut(parent).insert(at, index);
        index
    }

    /// Copie une requête juste après l'originale.
    pub fn duplicate(&mut self, index: usize) -> usize {
        let original = &self.nodes[index];
        let fresh = Node::new_request(&format!("{} (copie)", original.name));
        let copy = Node {
            id: fresh.id,
            name: fresh.name,
            // Les champs inconnus de l'application seront repris de l'originale à l'enregistrement.
            template: original.source.or(original.template),
            source: None,
            moved: false,
            ..original.clone()
        };
        let parent = original.parent;
        let at = self.children(parent).iter().position(|i| *i == index).map_or(0, |i| i + 1);
        self.insert(copy, parent, at)
    }

    /// Retire un nœud et son contenu ; renvoie tous les indices concernés.
    pub fn remove(&mut self, index: usize) -> Vec<usize> {
        let parent = self.nodes[index].parent;
        self.children_mut(parent).retain(|i| *i != index);
        self.subtree(index)
    }

    /// Retire un dossier en mettant son contenu à sa place.
    pub fn dissolve(&mut self, index: usize) {
        let parent = self.nodes[index].parent;
        let Some(at) = self.children(parent).iter().position(|i| *i == index) else { return };
        let moved = std::mem::take(&mut self.nodes[index].children);
        let key = |i: usize| self.children(parent).get(i).map(|n| self.nodes[*n].sort_key);
        let (before, after) = (at.checked_sub(1).and_then(key), key(at + 1));
        let count = moved.len() as f64;
        for (rank, child) in moved.iter().enumerate() {
            let rank = rank as f64 + 1.0;
            let node = &mut self.nodes[*child];
            node.sort_key = match (before, after) {
                (Some(before), Some(after)) => before + (after - before) * rank / (count + 1.0),
                (Some(before), None) => before + rank,
                (None, Some(after)) => after - (count + 1.0 - rank),
                (None, None) => rank,
            };
            node.parent = parent;
            node.moved = true;
        }
        self.children_mut(parent).splice(at..=at, moved);
    }

    /// Un nœud et tout ce qu'il contient.
    pub fn subtree(&self, index: usize) -> Vec<usize> {
        let mut out = vec![index];
        let mut at = 0;
        while at < out.len() {
            out.extend(&self.nodes[out[at]].children);
            at += 1;
        }
        out
    }

    /// Contenu d'un dossier dans l'ordre d'affichage. `used` : date du dernier envoi par identifiant.
    pub fn sorted(&self, parent: Option<usize>, sort: Sort, used: &HashMap<String, u64>) -> Vec<usize> {
        let mut out = self.children(parent).to_vec();
        let name = |i: &usize| self.nodes[*i].name.to_lowercase();
        // Un dossier suit sa requête la plus récente.
        let last = |i: &usize| self.subtree(*i).iter().filter_map(|n| used.get(&self.nodes[*n].id)).max().copied();
        match sort {
            Sort::Manual => {}
            Sort::NameAsc => out.sort_by_cached_key(name),
            Sort::NameDesc => out.sort_by_cached_key(|i| Reverse(name(i))),
            Sort::Recent => out.sort_by_cached_key(|i| Reverse(last(i))),
        }
        out
    }

    /// Ordre d'écriture : celui du fichier, chaque nœud nouveau ou déplacé venant après son voisin.
    pub(crate) fn file_order(&self, parent: Option<usize>) -> Vec<usize> {
        let children = self.children(parent);
        let is_new = |i: usize| self.nodes[i].source.is_none() || self.nodes[i].moved;
        let mut out: Vec<usize> = children.iter().copied().filter(|i| !is_new(*i)).collect();
        out.sort_by_key(|i| self.nodes[*i].position);
        for (rank, index) in children.iter().enumerate().filter(|(_, i)| is_new(**i)) {
            let previous = rank.checked_sub(1).map(|r| children[r]);
            let at = out.iter().position(|i| Some(*i) == previous).map_or(0, |i| i + 1);
            out.insert(at, *index);
        }
        out
    }

    /// Rattache les nœuds et les environnements au fichier qui vient d'être écrit, relu dans `saved`.
    pub(crate) fn saved_as(&mut self, saved: &Collection) {
        for (i, env) in self.envs.iter_mut().enumerate() {
            (env.source, env.template) = (Some(i), None);
        }
        let mut stack = vec![(None, None)];
        while let Some((mine, theirs)) = stack.pop() {
            for (position, index) in self.file_order(mine).into_iter().enumerate() {
                let written = saved.children(theirs).iter().copied().find(|i| saved.nodes[*i].position == position);
                let node = &mut self.nodes[index];
                (node.position, node.source, node.template, node.moved) = (position, written, None, false);
                stack.push((Some(index), written));
            }
        }
    }
}
