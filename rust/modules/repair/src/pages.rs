//! Parcours et reconstruction de l'arbre des pages.
use crate::object::{Dict, Object};
use crate::repair::Doc;
use crate::scan::Indirect;
use std::collections::HashSet;

const INHERITED: [&str; 4] = ["Resources", "MediaBox", "CropBox", "Rotate"];

#[derive(Debug, Clone)]
pub struct Leaf {
    pub num: u32,
    pub parent: u32,
    /// Attributs hérités à inscrire dans la page.
    pub inherited: Dict,
}

#[derive(Default)]
pub struct Tree {
    pub leaves: Vec<Leaf>,
    pub reasons: Vec<String>,
    /// Des pages ont pu être perdues : il faut chercher les orphelines.
    pub lossy: bool,
    pub expected: Option<usize>,
    /// (objet absent, nœud qui le citait, position dans la liste)
    holes: Vec<(u32, u32, usize)>,
    seen: HashSet<u32>,
}

fn is_node(d: &Dict) -> bool {
    d.is_type("Pages") || (d.has("Kids") && !d.is_type("Page"))
}
fn is_page(d: &Dict) -> bool {
    d.is_type("Page") || (!d.has("Type") && d.has("MediaBox") && (d.has("Contents") || d.has("Parent")))
}

impl Tree {
    pub fn read(doc: &Doc, root: Option<u32>) -> Tree {
        let mut t = Tree::default();
        match root.and_then(|r| doc.dict(r).map(|d| (r, d))) {
            Some((r, d)) if is_node(d) => {
                t.expected = d.get("Count").map(|c| doc.resolve(c)).and_then(|c| c.as_int()).filter(|c| *c > 0).map(|c| c as usize);
                t.node(doc, r, &Dict::default(), 0);
            }
            _ => {
                t.lossy = true;
                t.reasons.push("la racine de l'arbre des pages est perdue".into());
            }
        }
        t
    }

    fn node(&mut self, doc: &Doc, num: u32, inherited: &Dict, depth: usize) {
        self.seen.insert(num);
        let Some(d) = doc.dict(num) else { return };
        let mut inh = inherited.clone();
        for k in INHERITED {
            if let Some(v) = d.get(k) {
                inh.set(k, v.clone());
            }
        }
        if doc.objects[&num].broken {
            self.lossy = true;
        }
        let before = self.leaves.len();
        let kids = d.get("Kids").map(|k| doc.resolve(k));
        match kids.as_ref().and_then(|k| k.as_array()) {
            Some(kids) => {
                for k in kids {
                    let Some(r) = k.as_ref() else {
                        self.holes.push((0, num, self.leaves.len()));
                        self.reasons.push("une entrée de la liste des pages est invalide".into());
                        self.lossy = true;
                        continue;
                    };
                    self.kid(doc, r, num, &inh, depth);
                }
            }
            None => {
                self.lossy = true;
                self.reasons.push("un nœud de l'arbre a perdu sa liste de pages".into());
            }
        }
        let found = self.leaves.len() - before;
        let count = d.get("Count").map(|c| doc.resolve(c)).and_then(|c| c.as_int());
        if count != Some(found as i64) {
            self.reasons.push(format!("un nœud annonce {} page(s) mais en contient {found}", count.map_or("?".into(), |c| c.to_string())));
            if count.is_none_or(|c| c > found as i64) {
                self.lossy = true;
            }
        }
    }

    fn kid(&mut self, doc: &Doc, r: u32, parent: u32, inh: &Dict, depth: usize) {
        match doc.dict(r) {
            Some(k) if is_node(k) => {
                if self.seen.contains(&r) || depth > 60 {
                    self.holes.push((0, parent, self.leaves.len()));
                    self.reasons.push("l'arbre des pages boucle sur lui-même".into());
                    self.lossy = true;
                } else {
                    self.node(doc, r, inh, depth + 1);
                }
            }
            Some(k) if is_page(k) => {
                self.seen.insert(r);
                let mut inherited = Dict::default();
                for key in INHERITED {
                    if let (false, Some(v)) = (k.has(key), inh.get(key)) {
                        inherited.set(key, v.clone());
                    }
                }
                self.leaves.push(Leaf { num: r, parent, inherited });
            }
            _ => {
                self.holes.push((r, parent, self.leaves.len()));
                self.lossy = true;
                self.reasons.push(format!("l'objet {r}, page ou groupe de pages, est introuvable"));
            }
        }
    }

    /// Rattache les pages présentes dans le fichier mais absentes de l'arbre. Rend leur nombre.
    pub fn adopt_orphans(&mut self, doc: &Doc) -> usize {
        let mut roots: Vec<((usize, usize), u32, bool)> = vec![];
        for (n, o) in &doc.objects {
            let Some(d) = o.dict().filter(|_| !self.seen.contains(n)) else { continue };
            let parent = d.get("Parent").and_then(|p| p.as_ref());
            if is_node(d) {
                let has_lost_parent = parent
                    .is_some_and(|p| p != *n && !self.seen.contains(&p) && doc.dict(p).is_some_and(is_node));
                if !has_lost_parent {
                    roots.push((o.at, *n, true));
                }
            } else if d.is_type("Page") {
                roots.push((o.at, *n, false));
            }
        }
        // Les nœuds d'abord : leur liste donne un ordre sûr.
        roots.sort_by_key(|r| (!r.2, r.0));
        let mut groups: Vec<((usize, usize), Option<u32>, Vec<Leaf>)> = vec![];
        let mut total = 0;
        for (at, n, node) in roots {
            if self.seen.contains(&n) {
                continue;
            }
            let parent = doc.dict(n).and_then(|d| d.get("Parent")).and_then(|p| p.as_ref());
            let mut sub = Tree { seen: std::mem::take(&mut self.seen), ..Tree::default() };
            if node {
                sub.node(doc, n, &Dict::default(), 0);
            } else {
                sub.kid(doc, n, parent.unwrap_or(0), &Dict::default(), 0);
            }
            self.seen = sub.seen;
            total += sub.leaves.len();
            groups.push((at, parent, sub.leaves));
        }
        groups.sort_by_key(|g| g.0);
        // Position d'insertion : le trou laissé par le parent, sinon après la dernière page sœur, sinon la fin.
        let end = self.leaves.len();
        let mut holes = std::mem::take(&mut self.holes);
        let mut placed: Vec<(usize, Vec<Leaf>)> = groups
            .into_iter()
            .map(|(_, parent, l)| {
                let i = parent
                    .and_then(|p| {
                        let k = holes.iter().position(|h| h.0 == p).or_else(|| holes.iter().position(|h| h.1 == p));
                        k.map(|k| if holes[k].0 == p { holes[k].2 } else { holes.remove(k).2 })
                            .or_else(|| self.leaves.iter().rposition(|l| l.parent == p).map(|i| i + 1))
                    })
                    .unwrap_or(end);
                (i, l)
            })
            .collect();
        placed.sort_by_key(|p| p.0);
        for (i, l) in placed.into_iter().rev() {
            self.leaves.splice(i..i, l);
        }
        total
    }

    /// Remplace l'arbre par une liste plate. Rend le numéro de la nouvelle racine.
    pub fn rebuild(&mut self, doc: &mut Doc) -> u32 {
        let root = doc.new_num();
        let mut kids = vec![];
        let mut used = HashSet::new();
        for leaf in &mut self.leaves {
            // Une page listée deux fois devient deux objets distincts.
            if !used.insert(leaf.num) {
                let copy = doc.objects[&leaf.num].clone();
                leaf.num = doc.new_num();
                doc.objects.insert(leaf.num, Indirect { num: leaf.num, gen: 0, ..copy });
            }
            let Some(Object::Dict(d)) = doc.objects.get_mut(&leaf.num).map(|o| &mut o.obj) else { continue };
            for (k, v) in &leaf.inherited.0 {
                if !d.0.iter().any(|(x, _)| x == k) {
                    d.0.push((k.clone(), v.clone()));
                }
            }
            d.set("Type", Object::name_of("Page"));
            d.set("Parent", Object::Ref(root));
            kids.push(Object::Ref(leaf.num));
        }
        let mut n = Dict::default();
        n.set("Type", Object::name_of("Pages"));
        n.set("Count", Object::Int(kids.len() as i64));
        n.set("Kids", Object::Array(kids));
        doc.objects.insert(root, Indirect::new(root, Object::Dict(n), None));
        root
    }
}
