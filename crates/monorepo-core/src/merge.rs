//! Three-way merge of repository trees.
//!
//! `merge_trees(base, ours, theirs)` implements standard three-way merge
//! semantics at file granularity, with a line-level merge (via the `similar`
//! crate's Myers diff) attempted when both sides modified the same text
//! file differently. Binary files and unmergeable text hunks produce
//! conflicts which must be resolved explicitly (`--theirs`/`--ours`
//! strategies or manual reconciliation).

use crate::tree::{FileEntry, Tree};
use serde::{Deserialize, Serialize};
use similar::TextDiff;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeStrategy {
    /// Normal three-way merge; conflicts are reported.
    Merge,
    /// On conflict take the target ("ours") side.
    Ours,
    /// On conflict take the source ("theirs") side.
    Theirs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    pub path: String,
    pub base_sha256: Option<String>,
    pub ours_sha256: Option<String>,
    pub theirs_sha256: Option<String>,
}

/// One side's replacement of a base line range.
#[derive(Debug)]
struct Edit {
    /// Inclusive start index into base lines.
    start: usize,
    /// Exclusive end index into base lines.
    end: usize,
    /// Replacement lines (without trailing newline handling — we keep the
    /// `\n` terminators from `str::lines`-style splitting via `split_inclusive`).
    replacement: Vec<String>,
}

fn to_lines(s: &str) -> Vec<String> {
    // Keep line terminators so reassembly is byte-exact.
    s.split_inclusive('\n').map(|l| l.to_string()).collect()
}

/// Build edits from `diff.ops()`, which carry explicit old/new ranges.
fn edits_from_ops(diff: &TextDiff<'_, '_, '_, str>, new_lines: &[String]) -> Vec<Edit> {
    diff.ops()
        .iter()
        .filter_map(|op| match *op {
            similar::DiffOp::Equal { .. } => None,
            similar::DiffOp::Delete {
                old_index, old_len, ..
            } => Some(Edit {
                start: old_index,
                end: old_index + old_len,
                replacement: Vec::new(),
            }),
            similar::DiffOp::Insert {
                old_index,
                new_index,
                new_len,
                ..
            } => Some(Edit {
                // Insert at base position old_index (zero-length range).
                start: old_index,
                end: old_index,
                replacement: new_lines[new_index..new_index + new_len].to_vec(),
            }),
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => Some(Edit {
                start: old_index,
                end: old_index + old_len,
                replacement: new_lines[new_index..new_index + new_len].to_vec(),
            }),
        })
        .collect()
}

/// Apply a set of non-overlapping edits (sorted by start) to base lines.
fn apply_edits(base_lines: &[String], edits: &[Edit]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for e in edits {
        if e.start < pos {
            // Overlapping edits shouldn't reach here (grouped beforehand).
            continue;
        }
        out.extend_from_slice(&base_lines[pos..e.start]);
        out.extend(e.replacement.iter().cloned());
        pos = e.end;
    }
    out.extend_from_slice(&base_lines[pos..]);
    out
}

/// Three-way line merge of `base`, `ours`, `theirs`.
/// Returns `Ok(merged)` or `Err(())` if hunks conflict.
fn merge_lines(base: &str, ours: &str, theirs: &str) -> std::result::Result<String, ()> {
    if ours == theirs {
        return Ok(ours.to_string());
    }
    if ours == base {
        return Ok(theirs.to_string());
    }
    if theirs == base {
        return Ok(ours.to_string());
    }
    let base_lines = to_lines(base);
    let ours_lines = to_lines(ours);
    let theirs_lines = to_lines(theirs);
    let ours_diff = TextDiff::from_lines(base, ours);
    let theirs_diff = TextDiff::from_lines(base, theirs);
    let ours_edits = edits_from_ops(&ours_diff, &ours_lines);
    let theirs_edits = edits_from_ops(&theirs_diff, &theirs_lines);

    // Group edits from both sides into clusters of overlapping/touching
    // base ranges.
    let mut clusters: Vec<(usize, usize, Vec<Edit>, Vec<Edit>)> = Vec::new();
    let mut oi = 0;
    let mut ti = 0;
    while oi < ours_edits.len() || ti < theirs_edits.len() {
        // Next cluster start = min next edit start.
        let start = match (ours_edits.get(oi), theirs_edits.get(ti)) {
            (Some(a), Some(b)) => a.start.min(b.start),
            (Some(a), None) => a.start,
            (None, Some(b)) => b.start,
            (None, None) => break,
        };
        let mut end = start;
        let mut oe = Vec::new();
        let mut te = Vec::new();
        // Collect all edits overlapping [start, ∞) that chain together.
        loop {
            let mut grew = false;
            while oi < ours_edits.len() && ours_edits[oi].start <= end {
                end = end.max(ours_edits[oi].end);
                oe.push(ours_edits[oi].clone_shallow());
                oi += 1;
                grew = true;
            }
            while ti < theirs_edits.len() && theirs_edits[ti].start <= end {
                end = end.max(theirs_edits[ti].end);
                te.push(theirs_edits[ti].clone_shallow());
                ti += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
        clusters.push((start, end, oe, te));
    }

    let mut out: Vec<String> = Vec::new();
    let mut pos = 0usize;
    for (start, end, oe, te) in clusters {
        out.extend_from_slice(&base_lines[pos..start]);
        let base_seg: Vec<String> = base_lines[start..end].to_vec();
        let ours_seg = apply_edits(&base_seg, &rebase_edits(&oe, start));
        let theirs_seg = apply_edits(&base_seg, &rebase_edits(&te, start));

        if ours_seg == theirs_seg {
            out.extend(ours_seg);
        } else if ours_seg == base_seg {
            out.extend(theirs_seg);
        } else if theirs_seg == base_seg {
            out.extend(ours_seg);
        } else {
            return Err(());
        }
        pos = end;
    }
    out.extend_from_slice(&base_lines[pos..]);
    Ok(out.concat())
}

impl Edit {
    fn clone_shallow(&self) -> Self {
        Self {
            start: self.start,
            end: self.end,
            replacement: self.replacement.clone(),
        }
    }
}

/// Edits were computed against the whole base; rebase them onto a segment
/// by shifting indices.
fn rebase_edits(edits: &[Edit], base_offset: usize) -> Vec<Edit> {
    edits
        .iter()
        .map(|e| Edit {
            start: e.start - base_offset,
            end: e.end - base_offset,
            replacement: e.replacement.clone(),
        })
        .collect()
}

fn entry_eq(a: Option<&FileEntry>, b: Option<&FileEntry>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.sha256 == y.sha256,
        _ => false,
    }
}

/// Three-way merge `ours` and `theirs` against `base`.
///
/// On success returns the merged tree. On conflict returns the list of
/// conflicted paths (the partial tree is discarded — callers must not commit
/// it).
pub fn merge_trees(
    base: &Tree,
    ours: &Tree,
    theirs: &Tree,
    strategy: MergeStrategy,
) -> std::result::Result<Tree, Vec<MergeConflict>> {
    let mut paths = BTreeSet::new();
    paths.extend(base.files.keys().cloned());
    paths.extend(ours.files.keys().cloned());
    paths.extend(theirs.files.keys().cloned());

    let mut merged = Tree::new();
    let mut conflicts = Vec::new();

    for path in paths {
        let b = base.files.get(&path);
        let o = ours.files.get(&path);
        let t = theirs.files.get(&path);

        let chosen: Option<FileEntry> = if entry_eq(o, t) {
            o.cloned()
        } else if entry_eq(b, o) {
            t.cloned()
        } else if entry_eq(b, t) {
            o.cloned()
        } else {
            // Both sides changed differently — conflict territory.
            match strategy {
                MergeStrategy::Ours => o.cloned(),
                MergeStrategy::Theirs => t.cloned(),
                MergeStrategy::Merge => {
                    // Try a line-level merge when both sides have UTF-8 text.
                    let line_merged = match (b, o, t) {
                        (Some(bb), Some(oo), Some(tt)) => {
                            match (
                                std::str::from_utf8(&bb.content),
                                std::str::from_utf8(&oo.content),
                                std::str::from_utf8(&tt.content),
                            ) {
                                (Ok(bs), Ok(os), Ok(ts)) => merge_lines(bs, os, ts)
                                    .ok()
                                    .map(|m| FileEntry::new(m.into_bytes())),
                                _ => None,
                            }
                        }
                        // One side deleted, other modified -> real conflict.
                        _ => None,
                    };
                    match line_merged {
                        Some(e) => Some(e),
                        None => {
                            conflicts.push(MergeConflict {
                                path: path.clone(),
                                base_sha256: b.map(|e| e.sha256_hex()),
                                ours_sha256: o.map(|e| e.sha256_hex()),
                                theirs_sha256: t.map(|e| e.sha256_hex()),
                            });
                            continue;
                        }
                    }
                }
            }
        };

        if let Some(e) = chosen {
            merged.files.insert(path.clone(), e);
        }
    }

    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

/// Compute the changes needed to turn `target_tree` into `merged_tree`,
/// for storage as a merge commit's diff (which is always relative to the
/// first parent = target head).
pub fn changes_for_merge(target: &Tree, merged: &Tree) -> Vec<crate::diff::FileChange> {
    crate::tree::diff_trees(target, merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Tree;

    fn t(files: &[(&str, &str)]) -> Tree {
        let mut tree = Tree::new();
        for (p, c) in files {
            tree.insert(p, c.as_bytes().to_vec()).unwrap();
        }
        tree
    }

    #[test]
    fn clean_merge_disjoint_files() {
        let base = t(&[("a.txt", "a"), ("b.txt", "b")]);
        let ours = t(&[("a.txt", "a-ours"), ("b.txt", "b")]);
        let theirs = t(&[("a.txt", "a"), ("b.txt", "b-theirs")]);
        let m = merge_trees(&base, &ours, &theirs, MergeStrategy::Merge).unwrap();
        assert_eq!(m.get("a.txt").unwrap().content, b"a-ours");
        assert_eq!(m.get("b.txt").unwrap().content, b"b-theirs");
    }

    #[test]
    fn line_level_merge() {
        let base = t(&[("f.txt", "l1\nl2\nl3\nl4\nl5\n")]);
        let ours = t(&[("f.txt", "l1\nOURS\nl3\nl4\nl5\n")]);
        let theirs = t(&[("f.txt", "l1\nl2\nl3\nTHEIRS\nl5\n")]);
        let m = merge_trees(&base, &ours, &theirs, MergeStrategy::Merge).unwrap();
        assert_eq!(
            m.get("f.txt").unwrap().content,
            b"l1\nOURS\nl3\nTHEIRS\nl5\n"
        );
    }

    #[test]
    fn conflicting_lines_reported() {
        let base = t(&[("f.txt", "same\n")]);
        let ours = t(&[("f.txt", "ours\n")]);
        let theirs = t(&[("f.txt", "theirs\n")]);
        let err = merge_trees(&base, &ours, &theirs, MergeStrategy::Merge).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].path, "f.txt");
        // Strategies resolve.
        let o = merge_trees(&base, &ours, &theirs, MergeStrategy::Ours).unwrap();
        assert_eq!(o.get("f.txt").unwrap().content, b"ours\n");
        let th = merge_trees(&base, &ours, &theirs, MergeStrategy::Theirs).unwrap();
        assert_eq!(th.get("f.txt").unwrap().content, b"theirs\n");
    }

    #[test]
    fn delete_vs_modify_conflicts() {
        let base = t(&[("f.txt", "x")]);
        let ours = Tree::new(); // deleted
        let theirs = t(&[("f.txt", "y")]);
        let err = merge_trees(&base, &ours, &theirs, MergeStrategy::Merge).unwrap_err();
        assert_eq!(err.len(), 1);
    }
}
