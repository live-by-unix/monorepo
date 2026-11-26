//! Materialized repository trees and tree-to-tree diffing.
//!
//! A `Tree` is the complete file state of a commit: a map from
//! repository-relative path to file contents plus the SHA-256 of those
//! contents. Trees are always reconstructed on the server by folding the
//! commit's diff record over its first parent's tree — clients never supply
//! authoritative state.

use crate::diff::{FileChange, Op};
use crate::error::{CoreError, Result};
use crate::hash;
use crate::pathutil::validate_rel_path;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub sha256: [u8; 32],
    pub content: Vec<u8>,
}

impl FileEntry {
    pub fn new(content: Vec<u8>) -> Self {
        Self {
            sha256: hash::sha256(&content),
            content,
        }
    }
    pub fn sha256_hex(&self) -> String {
        hex::encode(self.sha256)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    pub files: BTreeMap<String, FileEntry>,
}

impl Tree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, path: &str) -> Option<&FileEntry> {
        self.files.get(path)
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn insert(&mut self, path: &str, content: Vec<u8>) -> Result<()> {
        let p = validate_rel_path(path)?;
        self.files.insert(p, FileEntry::new(content));
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> Option<FileEntry> {
        self.files.remove(path)
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// List entries directly under `dir` ("" for root). Returns
    /// `(name, is_dir, size_or_child_count)` triples sorted by name.
    pub fn list_dir(&self, dir: &str) -> Vec<(String, bool, u64)> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let mut entries: BTreeMap<String, (bool, u64)> = BTreeMap::new();
        for (path, entry) in &self.files {
            let Some(rest) = path.strip_prefix(&prefix) else {
                continue;
            };
            match rest.find('/') {
                None => {
                    entries.insert(rest.to_string(), (false, entry.content.len() as u64));
                }
                Some(idx) => {
                    let name = &rest[..idx];
                    entries
                        .entry(name.to_string())
                        .and_modify(|e| {
                            if !e.0 {
                                // Already a file with this name? Can't happen in a
                                // consistent tree, but keep the dir marker anyway.
                            }
                            *e = (true, 0);
                        })
                        .or_insert((true, 0));
                }
            }
        }
        entries
            .into_iter()
            .map(|(name, (is_dir, size))| (name, is_dir, size))
            .collect()
    }

    /// All paths that have `dir` as a proper ancestor directory.
    pub fn paths_under(&self, dir: &str) -> Vec<String> {
        let prefix = format!("{dir}/");
        self.files
            .keys()
            .filter(|p| p.starts_with(&prefix))
            .cloned()
            .collect()
    }
}

/// Apply a sequence of file changes to a base tree, producing the new tree.
/// Change paths are validated; a change that contradicts the base state
/// (e.g. modify of a missing file) is an error.
pub fn apply_changes(base: &Tree, changes: &[FileChange]) -> Result<Tree> {
    let mut t = base.clone();
    for c in changes {
        let path = validate_rel_path(&c.path)?;
        match c.op {
            Op::Add => {
                if t.contains(&path) {
                    return Err(CoreError::InvalidState(format!(
                        "add of existing file `{path}`"
                    )));
                }
                let content = c.new.clone().ok_or_else(|| {
                    CoreError::DiffFormat(format!("add `{path}` missing new content"))
                })?;
                t.files.insert(path, FileEntry::new(content));
            }
            Op::Modify => {
                if !t.contains(&path) {
                    return Err(CoreError::InvalidState(format!(
                        "modify of missing file `{path}`"
                    )));
                }
                let content = c.new.clone().ok_or_else(|| {
                    CoreError::DiffFormat(format!("modify `{path}` missing new content"))
                })?;
                t.files.insert(path, FileEntry::new(content));
            }
            Op::Delete => {
                if t.remove(&path).is_none() {
                    return Err(CoreError::InvalidState(format!(
                        "delete of missing file `{path}`"
                    )));
                }
            }
            Op::Rename => {
                let old = c.old_path.clone().ok_or_else(|| {
                    CoreError::DiffFormat(format!("rename `{path}` missing old path"))
                })?;
                let old = validate_rel_path(&old)?;
                let entry = t.files.remove(&old).ok_or_else(|| {
                    CoreError::InvalidState(format!("rename of missing file `{old}`"))
                })?;
                if t.contains(&path) {
                    return Err(CoreError::InvalidState(format!(
                        "rename target `{path}` already exists"
                    )));
                }
                let content = c.new.clone().unwrap_or_else(|| entry.content.clone());
                t.files.insert(path, FileEntry::new(content));
            }
        }
    }
    Ok(t)
}

/// Compute the file-level diff that turns `base` into `new`.
///
/// Pure additions/deletions/modifications are detected by content hash.
/// A delete+add pair with identical content is reported as a rename.
pub fn diff_trees(base: &Tree, new: &Tree) -> Vec<FileChange> {
    let mut changes = Vec::new();
    let mut deleted: Vec<(String, [u8; 32])> = Vec::new();
    let mut added: Vec<(String, &FileEntry)> = Vec::new();

    for (path, entry) in &base.files {
        match new.files.get(path) {
            None => deleted.push((path.clone(), entry.sha256)),
            Some(ne) if ne.sha256 != entry.sha256 => changes.push(FileChange {
                path: path.clone(),
                old_path: None,
                op: Op::Modify,
                old: Some(entry.content.clone()),
                new: Some(ne.content.clone()),
            }),
            _ => {}
        }
    }
    for (path, entry) in &new.files {
        if !base.files.contains_key(path) {
            added.push((path.clone(), entry));
        }
    }

    // Rename detection: pair deletes with adds having identical content.
    let mut used_adds = vec![false; added.len()];
    let mut real_deletes = Vec::new();
    'outer: for (dpath, dsha) in &deleted {
        for (i, (apath, aentry)) in added.iter().enumerate() {
            if !used_adds[i] && aentry.sha256 == *dsha {
                used_adds[i] = true;
                let content = aentry.content.clone();
                changes.push(FileChange {
                    path: apath.clone(),
                    old_path: Some(dpath.clone()),
                    op: Op::Rename,
                    old: Some(base.files[dpath].content.clone()),
                    new: Some(content),
                });
                continue 'outer;
            }
        }
        real_deletes.push(dpath.clone());
    }

    for d in real_deletes {
        let content = base.files[&d].content.clone();
        changes.push(FileChange {
            path: d,
            old_path: None,
            op: Op::Delete,
            old: Some(content),
            new: None,
        });
    }
    for (i, (apath, aentry)) in added.iter().enumerate() {
        if used_adds[i] {
            continue;
        }
        changes.push(FileChange {
            path: apath.clone(),
            old_path: None,
            op: Op::Add,
            old: None,
            new: Some(aentry.content.clone()),
        });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// Reverse a set of changes: swap old/new images and invert ops.
/// Used to build revert changes. The result applied to the post-change
/// tree reproduces the pre-change tree.
pub fn reverse_changes(changes: &[FileChange]) -> Vec<FileChange> {
    changes
        .iter()
        .map(|c| {
            let (op, path, old_path) = match c.op {
                Op::Add => (Op::Delete, c.path.clone(), None),
                Op::Delete => (Op::Add, c.path.clone(), None),
                Op::Modify => (Op::Modify, c.path.clone(), None),
                Op::Rename => {
                    // Rename a->b reversed is rename b->a.
                    (
                        Op::Rename,
                        c.old_path.clone().unwrap_or_else(|| c.path.clone()),
                        Some(c.path.clone()),
                    )
                }
            };
            FileChange {
                path,
                old_path,
                op,
                old: c.new.clone(),
                new: c.old.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_and_apply_roundtrip() {
        let mut a = Tree::new();
        a.insert("one.txt", b"1".to_vec()).unwrap();
        a.insert("two.txt", b"2".to_vec()).unwrap();
        a.insert("bin", vec![0, 255, 1]).unwrap();

        let mut b = a.clone();
        b.insert("one.txt", b"1!".to_vec()).unwrap();
        b.remove("two.txt");
        b.insert("three.txt", b"3".to_vec()).unwrap();
        b.insert("renamed.bin", vec![0, 255, 1]).unwrap();
        b.remove("bin");

        let changes = diff_trees(&a, &b);
        let applied = apply_changes(&a, &changes).unwrap();
        assert_eq!(applied, b);

        // Reversal restores the original.
        let rev = reverse_changes(&changes);
        let restored = apply_changes(&b, &rev).unwrap();
        assert_eq!(restored, a);
    }

    #[test]
    fn empty_file_diff() {
        let mut a = Tree::new();
        a.insert("empty", vec![]).unwrap();
        let changes = diff_trees(&Tree::new(), &a);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].op, Op::Add);
        assert_eq!(changes[0].new, Some(vec![]));
        let applied = apply_changes(&Tree::new(), &changes).unwrap();
        assert!(applied.contains("empty"));
    }

    #[test]
    fn list_dir() {
        let mut t = Tree::new();
        t.insert("src/a.rs", b"".to_vec()).unwrap();
        t.insert("src/deep/b.rs", b"".to_vec()).unwrap();
        t.insert("top.txt", b"".to_vec()).unwrap();
        let root = t.list_dir("");
        let names: Vec<_> = root.iter().map(|(n, d, _)| (n.as_str(), *d)).collect();
        assert_eq!(names, vec![("src", true), ("top.txt", false)]);
        let src = t.list_dir("src");
        assert_eq!(src.len(), 2);
    }
}
