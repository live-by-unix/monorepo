//! On-disk commit storage and tree reconstruction.
//!
//! Layout inside a repository's storage directory:
//!
//! ```text
//! commits/<commit-id>.mrd     one MNRD diff record per commit (atomic writes)
//! ```
//!
//! There are deliberately no per-branch copies of history: a commit record
//! is stored exactly once, and branches are just pointers to head commit ids
//! (kept in the server database). A commit's tree is reconstructed by
//! folding its diff over its first parent's tree, recursively down to the
//! root commit.

use crate::diff::{self, Commit, CommitMeta};
use crate::error::{CoreError, Result};
use crate::tree::{apply_changes, Tree};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct Storage {
    root: PathBuf,
}

impl Storage {
    /// Open (or create) the commit storage at `root`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(root.join("commits"))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn commit_path(&self, id: Uuid) -> PathBuf {
        self.root.join("commits").join(format!("{id}.mrd"))
    }

    /// Atomically persist a commit diff record (write tmp + rename).
    pub fn save_commit(&self, commit: &Commit) -> Result<()> {
        let data = diff::encode_commit(commit)?;
        let path = self.commit_path(commit.meta.id);
        let tmp = path.with_extension("mrd.tmp");
        std::fs::write(&tmp, &data)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn load_commit(&self, id: Uuid) -> Result<Commit> {
        let path = self.commit_path(id);
        let data = std::fs::read(&path).map_err(|_| CoreError::NotFound(format!("commit {id}")))?;
        let commit = diff::decode_commit(&data)?;
        if commit.meta.id != id {
            return Err(CoreError::DiffFormat(format!(
                "commit id mismatch: file {id} contains {}",
                commit.meta.id
            )));
        }
        Ok(commit)
    }

    pub fn commit_exists(&self, id: Uuid) -> bool {
        self.commit_path(id).exists()
    }

    /// Permanently remove a commit's diff record. Callers must have already
    /// verified the commit is not required by any live branch ancestry.
    pub fn delete_commit(&self, id: Uuid) -> Result<()> {
        let path = self.commit_path(id);
        if !path.exists() {
            return Err(CoreError::NotFound(format!("commit {id}")));
        }
        std::fs::remove_file(path)?;
        Ok(())
    }

    /// All commit ids present in storage.
    pub fn list_commit_ids(&self) -> Result<Vec<Uuid>> {
        let dir = self.root.join("commits");
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(stem) = name.strip_suffix(".mrd") {
                if let Ok(id) = Uuid::parse_str(stem) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    /// Load only the metadata of every stored commit (for ancestry scans).
    pub fn load_all_metas(&self) -> Result<Vec<CommitMeta>> {
        let mut metas = Vec::new();
        for id in self.list_commit_ids()? {
            metas.push(self.load_commit(id)?.meta);
        }
        Ok(metas)
    }

    /// Reconstruct the full file tree of a commit.
    ///
    /// A commit's tree is `apply(diff, tree(first_parent))`; the root commit
    /// (no parents) applies its diff to the empty tree. Merge commits store
    /// a diff against their first parent that already contains the merged
    /// result, so the same rule applies uniformly.
    pub fn tree_of(&self, id: Uuid) -> Result<Tree> {
        let mut memo: HashMap<Uuid, Tree> = HashMap::new();
        self.tree_of_inner(id, &mut memo)
    }

    fn tree_of_inner(&self, id: Uuid, memo: &mut HashMap<Uuid, Tree>) -> Result<Tree> {
        if let Some(t) = memo.get(&id) {
            return Ok(t.clone());
        }
        let commit = self.load_commit(id)?;
        let base = match commit.meta.parents.first() {
            Some(&p) => self.tree_of_inner(p, memo)?,
            None => Tree::new(),
        };
        let tree = apply_changes(&base, &commit.changes)?;
        memo.insert(id, tree.clone());
        Ok(tree)
    }

    /// Walk all ancestors of `head` (including `head`), returning commit
    /// metadata sorted by timestamp descending — the log order.
    pub fn history_from(&self, head: Uuid) -> Result<Vec<CommitMeta>> {
        let mut metas = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![head];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let commit = self.load_commit(id)?;
            for p in &commit.meta.parents {
                stack.push(*p);
            }
            metas.push(commit.meta);
        }
        metas.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(a.id.cmp(&b.id)));
        Ok(metas)
    }

    /// Is `ancestor` an ancestor-or-self of `descendant`?
    pub fn is_ancestor(&self, ancestor: Uuid, descendant: Uuid) -> Result<bool> {
        if ancestor == descendant {
            return Ok(true);
        }
        let mut seen = HashSet::new();
        let mut stack = vec![descendant];
        while let Some(id) = stack.pop() {
            if id == ancestor {
                return Ok(true);
            }
            if !seen.insert(id) {
                continue;
            }
            let commit = self.load_commit(id)?;
            for p in commit.meta.parents {
                stack.push(p);
            }
        }
        Ok(false)
    }

    /// Nearest common ancestor of two commits (by commit timestamp order —
    /// adequate for the merge-base computation used here).
    pub fn merge_base(&self, a: Uuid, b: Uuid) -> Result<Option<Uuid>> {
        // Collect ancestors of `a`.
        let mut anc_of_a = HashSet::new();
        let mut stack = vec![a];
        while let Some(id) = stack.pop() {
            if !anc_of_a.insert(id) {
                continue;
            }
            if let Ok(c) = self.load_commit(id) {
                for p in c.meta.parents {
                    stack.push(p);
                }
            }
        }
        // BFS from b, first hit inside anc_of_a with max timestamp wins.
        let mut best: Option<CommitMeta> = None;
        let mut seen = HashSet::new();
        let mut queue = vec![b];
        while let Some(id) = queue.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Ok(c) = self.load_commit(id) else {
                continue;
            };
            for p in &c.meta.parents {
                queue.push(*p);
            }
            if anc_of_a.contains(&id) {
                let better = match &best {
                    None => true,
                    Some(m) => c.meta.timestamp > m.timestamp,
                };
                if better {
                    best = Some(c.meta);
                }
            }
        }
        Ok(best.map(|m| m.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{CommitMeta, FileChange, Op};

    fn commit(id: Uuid, parents: Vec<Uuid>, changes: Vec<FileChange>) -> Commit {
        Commit {
            meta: CommitMeta {
                id,
                parents,
                branch: "main".into(),
                author: "t".into(),
                client: "test".into(),
                timestamp: 1,
                message: "m".into(),
            },
            changes,
        }
    }

    #[test]
    fn reconstructs_history() {
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::open(dir.path()).unwrap();
        let c1 = Uuid::new_v4();
        let c2 = Uuid::new_v4();
        s.save_commit(&commit(
            c1,
            vec![],
            vec![FileChange {
                path: "a.txt".into(),
                old_path: None,
                op: Op::Add,
                old: None,
                new: Some(b"one".to_vec()),
            }],
        ))
        .unwrap();
        s.save_commit(&commit(
            c2,
            vec![c1],
            vec![FileChange {
                path: "a.txt".into(),
                old_path: None,
                op: Op::Modify,
                old: Some(b"one".to_vec()),
                new: Some(b"two".to_vec()),
            }],
        ))
        .unwrap();

        let t = s.tree_of(c2).unwrap();
        assert_eq!(t.get("a.txt").unwrap().content, b"two");
        assert!(s.is_ancestor(c1, c2).unwrap());
        assert!(s.merge_base(c1, c2).unwrap() == Some(c1));

        s.delete_commit(c2).unwrap();
        assert!(!s.commit_exists(c2));
    }
}
