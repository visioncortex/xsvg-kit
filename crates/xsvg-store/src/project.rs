//! Cross-document history in a project journal. A missing head means the drawing
//! had not been created at that revision; its history is retained for redo.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use xsvg_dom::{hex, NodeId};
use xsvg_history::{RefKind, Repo};

pub type ProjectHeads = BTreeMap<String, Option<String>>;
pub type Frontier = BTreeMap<String, Revision>;

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Revision {
    pub commit: Option<String>,
    pub hash: String,
}
impl Revision {
    pub fn capture(repo: &Repo) -> Self {
        Self {
            commit: repo.head_commit().map(|id| id.wire()),
            hash: hex(&repo.dom.content_hash(true)),
        }
    }
}
pub fn heads(frontier: &Frontier) -> ProjectHeads {
    frontier
        .iter()
        .map(|(id, r)| (id.clone(), r.commit.clone()))
        .collect()
}
pub fn same_content(a: &Frontier, b: &Frontier) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(id, r)| b.get(id).is_some_and(|s| s.hash == r.hash))
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Position {
    commit: Option<String>,
    branch: Option<String>,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Travel {
    before: Position,
    after: Position,
}

/// A host can lend independent document handles without transferring ownership.
pub trait ProjectMember {
    fn plan(&self, commit: Option<&str>, tip: Option<&str>) -> Result<Option<Travel>, String>;
    fn travel(&mut self, position: &Position) -> Result<(), String>;
}

fn ancestor(repo: &Repo, at: NodeId, mut tip: NodeId) -> bool {
    loop {
        if tip == at {
            return true;
        }
        let Some(parent) = repo.history.commit(tip).and_then(|c| c.parent) else {
            return false;
        };
        tip = parent;
    }
}
/// Reach the empty position through the chosen line's own first commit.
fn birth(repo: &Repo, tip: Option<NodeId>) -> Option<NodeId> {
    let mut id = tip.or_else(|| repo.history.commit_ids().min_by(|a, b| a.lamport_cmp(*b)))?;
    while let Some(parent) = repo.history.commit(id)?.parent {
        id = parent;
    }
    Some(id)
}

impl ProjectMember for Repo {
    fn plan(&self, commit: Option<&str>, tip: Option<&str>) -> Result<Option<Travel>, String> {
        let current = self.history.head();
        let tip = tip
            .and_then(NodeId::from_wire)
            .filter(|id| self.history.commit(*id).is_some());
        if commit.is_none() && current.commit.is_none() && tip.is_none() {
            return Ok(None);
        }
        let next = match commit {
            Some(s) => NodeId::from_wire(s)
                .filter(|id| self.history.commit(*id).is_some())
                .ok_or_else(|| format!("Unknown project commit {s}"))?,
            None => birth(self, tip.or(current.commit)).ok_or("Document has no first commit")?,
        };
        let tip = tip.filter(|id| ancestor(self, next, *id)).unwrap_or(next);
        let branches = || {
            self.history
                .refs()
                .filter(|(_, kind, _)| **kind == RefKind::Branch)
        };
        let branch = branches()
            .find(|(_, _, id)| *id == tip)
            .or_else(|| branches().find(|(_, _, id)| ancestor(self, tip, *id)))
            .map(|(name, _, _)| name.to_owned());
        let before = Position {
            commit: current.commit.map(|id| id.wire()),
            branch: current.branch.clone(),
        };
        let after = Position {
            commit: commit.map(str::to_owned),
            branch,
        };
        Ok((before != after).then_some(Travel { before, after }))
    }
    fn travel(&mut self, position: &Position) -> Result<(), String> {
        let tip = position
            .branch
            .as_deref()
            .map(|name| {
                self.history
                    .refs()
                    .find(|(n, kind, _)| *n == name && **kind == RefKind::Branch)
                    .map(|(_, _, id)| id)
                    .ok_or_else(|| format!("Unknown project branch {name}"))
            })
            .transpose()?;
        let id = match position.commit.as_deref() {
            Some(wire) => NodeId::from_wire(wire),
            None => birth(self, tip.or(self.head_commit())),
        }
        .ok_or("Invalid project history position")?;
        if tip.is_some_and(|tip| !ancestor(self, id, tip)) {
            return Err("Commit is outside the selected branch".into());
        }
        if !self
            .checkout(id, position.branch.as_deref())
            .map_err(|e| e.to_string())?
        {
            return Err(format!("Unknown project commit {}", id.wire()));
        }
        if position.commit.is_none() && self.undo().map_err(|e| e.to_string())?.is_none() {
            return Err("Could not restore the empty document".into());
        }
        Ok(())
    }
}

/// Validate the entire frontier before touching any member. If replay fails,
/// restore the old position and branch of every member already visited.
pub fn restore_project<M: ProjectMember>(
    docs: &mut BTreeMap<String, M>,
    heads: &ProjectHeads,
    tips: &ProjectHeads,
) -> Result<Vec<String>, String> {
    for (id, commit) in heads {
        if commit.is_some() && !docs.contains_key(id) {
            return Err(format!("Missing project document {id}"));
        }
    }
    let mut plans = Vec::new();
    for (id, doc) in docs.iter() {
        let target = heads.get(id).and_then(Option::as_deref);
        let tip = tips.get(id).and_then(Option::as_deref);
        if let Some(plan) = doc.plan(target, tip)? {
            plans.push((id.clone(), plan));
        }
    }
    for (i, (id, plan)) in plans.iter().enumerate() {
        if let Err(mut error) = docs.get_mut(id).unwrap().travel(&plan.after) {
            for (id, p) in plans[..=i].iter().rev() {
                if let Err(e) = docs.get_mut(id).unwrap().travel(&p.before) {
                    error.push_str(&format!("; restoring {id}: {e}"));
                }
            }
            return Err(error);
        }
    }
    Ok(plans.into_iter().map(|(id, _)| id).collect())
}

/// Read projection of the versioned project records in the historical
/// stylus.json entry. The complete journal may also carry host-specific fields.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "A: Deserialize<'de>"))]
pub struct ProjectRecords<A> {
    #[serde(default)]
    pub raster_assets: crate::raster::RasterArchive,
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint<A>>,
}

/// Journal record. Hosts may attach their own actor metadata to a checkpoint.
#[derive(Serialize, Deserialize)]
pub struct Checkpoint<A> {
    pub id: String,
    pub document: String,
    pub commit: Option<String>,
    pub hash: String,
    pub name: String,
    pub created: u64,
    pub order: u64,
    pub frontier: Frontier,
    pub steps: Vec<HistoryStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<A>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct HistoryStep {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::DOC_NODE;
    use xsvg_edit::{Pos, TxnMeta};

    fn document(site: u32) -> Repo {
        let mut repo = Repo::new(site);
        repo.transact(TxnMeta::user("create"), |tx| {
            let svg = tx.create_element("svg")?;
            tx.insert(svg, DOC_NODE, Pos::First)
        })
        .unwrap();
        repo
    }

    #[test]
    fn checkout_before_drawing_birth_preserves_redo_and_exact_hashes() {
        let mut docs: BTreeMap<String, Repo> =
            BTreeMap::from([("root".into(), document(1)), ("linked".into(), document(2))]);
        let initial: Frontier = docs
            .iter()
            .map(|(id, r)| (id.clone(), Revision::capture(r)))
            .collect();
        let early = ProjectHeads::from([("root".into(), initial["root"].commit.clone())]);
        let all = heads(&initial);
        assert_eq!(
            restore_project(&mut docs, &early, &all).unwrap(),
            ["linked"]
        );
        assert!(docs["linked"].head_commit().is_none());
        assert_eq!(Revision::capture(&docs["root"]), initial["root"]);
        assert!(docs.get_mut("linked").unwrap().redo().unwrap().is_some());
        assert_eq!(Revision::capture(&docs["linked"]), initial["linked"]);
        assert!(restore_project(&mut docs, &all, &all).unwrap().is_empty());
    }

    #[test]
    fn empty_position_retains_the_selected_redo_line_even_with_two_root_commits() {
        let mut repo = document(1);
        let old = repo.head_commit().unwrap().wire();
        repo.undo().unwrap();
        repo.transact(TxnMeta::user("second root"), |tx| {
            let svg = tx.create_element("svg")?;
            tx.insert(svg, DOC_NODE, Pos::First)
        })
        .unwrap();
        let new = repo.head_commit().unwrap().wire();
        let mut docs = BTreeMap::from([("root".into(), repo)]);
        let empty = ProjectHeads::new();
        for tip in [&old, &new] {
            let selected = ProjectHeads::from([("root".into(), Some(tip.clone()))]);
            restore_project(&mut docs, &empty, &selected).unwrap();
            let repo = docs.get_mut("root").unwrap();
            assert!(repo.head_commit().is_none());
            repo.redo().unwrap();
            assert_eq!(repo.head_commit().unwrap().wire(), *tip);
        }
    }

    #[test]
    fn invalid_frontier_leaves_earlier_members_untouched() {
        let mut docs = BTreeMap::from([("a".into(), document(1)), ("b".into(), document(2))]);
        let original = docs["a"].history.head().clone();
        let target = ProjectHeads::from([("b".into(), Some("no-such-commit".into()))]);
        assert!(restore_project(&mut docs, &target, &target).is_err());
        assert_eq!(docs["a"].history.head(), &original);
        let missing = ProjectHeads::from([("missing".into(), Some("n1".into()))]);
        assert!(restore_project(&mut docs, &missing, &missing).is_err());
        assert_eq!(docs["a"].history.head(), &original);
    }

    #[test]
    fn replay_failure_restores_branch_and_position_on_every_affected_member() {
        struct Failing {
            repo: Repo,
            fail: bool,
        }
        impl ProjectMember for Failing {
            fn plan(&self, at: Option<&str>, tip: Option<&str>) -> Result<Option<Travel>, String> {
                self.repo.plan(at, tip)
            }
            fn travel(&mut self, p: &Position) -> Result<(), String> {
                self.repo.travel(p)?;
                if std::mem::take(&mut self.fail) {
                    Err("failed after replay".into())
                } else {
                    Ok(())
                }
            }
        }
        let mut docs = BTreeMap::from([
            (
                "a".into(),
                Failing {
                    repo: document(1),
                    fail: false,
                },
            ),
            (
                "b".into(),
                Failing {
                    repo: document(2),
                    fail: true,
                },
            ),
        ]);
        let original: Vec<_> = docs
            .values()
            .map(|d| (d.repo.history.head().clone(), Revision::capture(&d.repo)))
            .collect();
        let empty = ProjectHeads::new();
        assert_eq!(
            restore_project(&mut docs, &empty, &empty).unwrap_err(),
            "failed after replay"
        );
        for (d, (head, revision)) in docs.values().zip(original) {
            assert_eq!(d.repo.history.head(), &head);
            assert_eq!(Revision::capture(&d.repo), revision);
        }
    }
}
