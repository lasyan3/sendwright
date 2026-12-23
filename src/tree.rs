//! Changes and sorting of the tree. A node keeps its index for the whole session:
//! deleting it detaches it from its parent without moving the others.
use crate::model::{Collection, Kind, Node, Request, Scripts, Vars, new_id};
use serde_json::Value;
use std::{cmp::Reverse, collections::HashMap};

/// Display order; it does not change the file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sort {
    /// File order.
    #[default]
    Manual,
    NameAsc,
    NameDesc,
    /// Most recently sent requests first.
    Recent,
}

impl Sort {
    /// Value in the preferences file and label.
    pub const ALL: [(Sort, &str, &str); 4] = [
        (Sort::Manual, "manual", "File order"),
        (Sort::NameAsc, "name-asc", "Name (A → Z)"),
        (Sort::NameDesc, "name-desc", "Name (Z → A)"),
        (Sort::Recent, "recent", "Recently used first"),
    ];
}

/// Where to move a node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Before(usize),
    After(usize),
    /// At the end of a folder, or of the root.
    Inside(Option<usize>),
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
        imported: None,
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
    /// Content of a folder, or of the root.
    pub fn children(&self, parent: Option<usize>) -> &[usize] {
        parent.map_or(&self.roots, |i| &self.nodes[i].children)
    }

    pub(crate) fn children_mut(&mut self, parent: Option<usize>) -> &mut Vec<usize> {
        match parent {
            Some(i) => &mut self.nodes[i].children,
            None => &mut self.roots,
        }
    }

    /// Adds a node outside the tree: it is neither shown nor saved with it.
    pub fn add_detached(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// Adds a node at the end of a folder, or of the root.
    pub fn append(&mut self, node: Node, parent: Option<usize>) -> usize {
        self.insert(node, parent, self.children(parent).len())
    }

    fn insert(&mut self, mut node: Node, parent: Option<usize>, at: usize) -> usize {
        node.sort_key = self.sort_key_at(self.children(parent), at);
        node.parent = parent;
        let index = self.nodes.len();
        self.nodes.push(node);
        self.children_mut(parent).insert(at, index);
        index
    }

    /// Key that puts a node at rank `at` among `siblings`.
    fn sort_key_at(&self, siblings: &[usize], at: usize) -> f64 {
        let key = |i: usize| siblings.get(i).map(|n| self.nodes[*n].sort_key);
        match (at.checked_sub(1).and_then(key), key(at)) {
            (Some(before), Some(after)) => {
                let middle = before + (after - before) / 2.0;
                // Keys too close to fit one in between: on a tie, the file order decides.
                if middle < after { middle } else { before }
            }
            (Some(before), None) => before + 1.0,
            (None, Some(after)) => after - 1.0,
            (None, None) => 0.0,
        }
    }

    /// Moves a node with its content. `false` if it is already there or if the place is inside itself.
    pub fn move_to(&mut self, index: usize, place: Place) -> bool {
        let parent = match place {
            Place::Before(i) | Place::After(i) => self.nodes[i].parent,
            Place::Inside(parent) => parent,
        };
        if parent.is_some_and(|parent| self.subtree(index).contains(&parent)) {
            return false;
        }
        let old = self.nodes[index].parent;
        let rank = self.children(old).iter().position(|i| *i == index);
        let mut siblings = self.children(parent).to_vec();
        siblings.retain(|i| *i != index);
        let rank_of = |node: usize| siblings.iter().position(|i| *i == node);
        let at = match place {
            Place::Before(i) => rank_of(i),
            Place::After(i) => rank_of(i).map(|i| i + 1),
            Place::Inside(_) => Some(siblings.len()),
        };
        let Some(at) = at.filter(|at| old != parent || rank != Some(*at)) else { return false };
        let sort_key = self.sort_key_at(&siblings, at);
        self.children_mut(old).retain(|i| *i != index);
        self.children_mut(parent).insert(at, index);
        let node = &mut self.nodes[index];
        (node.parent, node.sort_key, node.moved) = (parent, sort_key, true);
        true
    }

    /// Adds a request of another collection. `item`: its item in the file of that collection, for the fields unknown to the application.
    pub fn import(&mut self, node: &Node, item: Option<Value>, place: Place) -> usize {
        let mut node = Node { source: None, template: None, imported: item, moved: false, children: vec![], ..node.clone() };
        // The identifier is kept, unless the same request is already here.
        if self.roots.iter().flat_map(|root| self.subtree(*root)).any(|i| self.nodes[i].id == node.id) {
            node.id = new_id("req");
        }
        let index = self.append(node, None);
        self.move_to(index, place);
        index
    }

    /// Copies a request right after the original.
    pub fn duplicate(&mut self, index: usize) -> usize {
        let original = &self.nodes[index];
        let fresh = Node::new_request(&format!("{} (copy)", original.name));
        let copy = Node {
            id: fresh.id,
            name: fresh.name,
            // Fields unknown to the application will be taken from the original when saving.
            template: original.source.or(original.template),
            source: None,
            moved: false,
            ..original.clone()
        };
        let parent = original.parent;
        let at = self.children(parent).iter().position(|i| *i == index).map_or(0, |i| i + 1);
        self.insert(copy, parent, at)
    }

    /// Removes a node and its content; returns all the indices concerned.
    pub fn remove(&mut self, index: usize) -> Vec<usize> {
        let parent = self.nodes[index].parent;
        self.children_mut(parent).retain(|i| *i != index);
        self.subtree(index)
    }

    /// Removes a folder, putting its content in its place.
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

    /// A node and everything it contains.
    pub fn subtree(&self, index: usize) -> Vec<usize> {
        let mut out = vec![index];
        let mut at = 0;
        while at < out.len() {
            out.extend(&self.nodes[out[at]].children);
            at += 1;
        }
        out
    }

    /// Content of a folder in display order. `used`: time last sent, by identifier.
    pub fn sorted(&self, parent: Option<usize>, sort: Sort, used: &HashMap<String, u64>) -> Vec<usize> {
        let mut out = self.children(parent).to_vec();
        let name = |i: &usize| self.nodes[*i].name.to_lowercase();
        // A folder follows its most recent request.
        let last = |i: &usize| self.subtree(*i).iter().filter_map(|n| used.get(&self.nodes[*n].id)).max().copied();
        match sort {
            Sort::Manual => {}
            Sort::NameAsc => out.sort_by_cached_key(name),
            Sort::NameDesc => out.sort_by_cached_key(|i| Reverse(name(i))),
            Sort::Recent => out.sort_by_cached_key(|i| Reverse(last(i))),
        }
        out
    }

    /// Writing order: that of the file, each new or moved node coming after its neighbor.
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

    /// Links the nodes and environments to the file just written, read back into `saved`.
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
                node.imported = None;
                stack.push((Some(index), written));
            }
        }
    }
}
