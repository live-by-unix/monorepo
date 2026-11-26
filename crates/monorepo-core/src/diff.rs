//! Versioned binary diff format ("MNRD" — Monorepo Diff Record, version 1).
//!
//! Layout (all integers little-endian):
//!
//! ```text
//!   magic        4 bytes   "MNRD"
//!   version      u8        currently 1
//!   commit_id    16 bytes  UUID of the commit this diff belongs to
//!   parent_count u8
//!   parents      16 bytes each
//!   branch       u32 len + utf8 bytes
//!   author       u32 len + utf8 bytes
//!   client       u32 len + utf8 bytes
//!   timestamp    i64 (unix seconds)
//!   message      u32 len + utf8 bytes
//!   file_count   u64
//!   for each file:
//!     op           u8       1=add 2=modify 3=delete 4=rename
//!     path_len     u32 + utf8   (new path; for rename, the destination)
//!     old_path_len u32 + utf8   (only meaningful for rename; empty otherwise)
//!     old_present  u8       1 if old content follows
//!     old_len      u64 + bytes  (only if old_present)
//!     new_present  u8       1 if new content follows
//!     new_len      u64 + bytes  (only if new_present)
//!   checksum     32 bytes SHA-256 over all preceding bytes
//! ```
//!
//! Both the pre-image (`old`) and post-image (`new`) contents are stored in
//! full, so a diff record is self-contained: it can reconstruct the file
//! state before and after the commit without consulting any other record.
//! Deleting the record therefore permanently removes the ability to restore
//! that commit's contribution to history.

use crate::error::{CoreError, Result};
use crate::hash;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAGIC: &[u8; 4] = b"MNRD";
pub const VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Add = 1,
    Modify = 2,
    Delete = 3,
    Rename = 4,
}

impl Op {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Op::Add),
            2 => Ok(Op::Modify),
            3 => Ok(Op::Delete),
            4 => Ok(Op::Rename),
            _ => Err(CoreError::DiffFormat(format!("unknown op code {v}"))),
        }
    }
    fn to_u8(self) -> u8 {
        self as u8
    }
}

/// One file-level change inside a commit diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Repository-relative path after the change (destination for renames).
    pub path: String,
    /// Source path for renames; `None` otherwise.
    pub old_path: Option<String>,
    pub op: Op,
    /// Full pre-image contents (`None` for adds).
    pub old: Option<Vec<u8>>,
    /// Full post-image contents (`None` for deletes).
    pub new: Option<Vec<u8>>,
}

/// Metadata identifying a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitMeta {
    pub id: Uuid,
    /// Parent commit ids. 0 = root commit, 1 = normal, 2 = merge commit.
    /// For merge commits `parents[0]` is the target-branch head whose tree
    /// the diff applies to.
    pub parents: Vec<Uuid>,
    /// Branch the commit was created on.
    pub branch: String,
    pub author: String,
    /// Client identity string (e.g. "monorepo-cli/0.1.0").
    pub client: String,
    /// Unix seconds.
    pub timestamp: i64,
    pub message: String,
}

/// A full commit record: metadata plus its diff entries.
#[derive(Debug, Clone)]
pub struct Commit {
    pub meta: CommitMeta,
    pub changes: Vec<FileChange>,
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    fn len_prefixed(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.bytes(b);
    }
    fn str(&mut self, s: &str) {
        self.len_prefixed(s.as_bytes());
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.buf.len() {
            return Err(CoreError::DiffFormat("unexpected end of data".into()));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn len_prefixed(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> Result<String> {
        let b = self.len_prefixed()?;
        String::from_utf8(b.to_vec())
            .map_err(|_| CoreError::DiffFormat("invalid utf-8 string".into()))
    }
    fn remaining_is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }
}

/// Encode a commit into the MNRD v1 binary format.
pub fn encode_commit(commit: &Commit) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    w.bytes(MAGIC);
    w.u8(VERSION);
    w.bytes(commit.meta.id.as_bytes());
    w.u8(commit.meta.parents.len() as u8);
    for p in &commit.meta.parents {
        w.bytes(p.as_bytes());
    }
    w.str(&commit.meta.branch);
    w.str(&commit.meta.author);
    w.str(&commit.meta.client);
    w.i64(commit.meta.timestamp);
    w.str(&commit.meta.message);
    w.u64(commit.changes.len() as u64);
    for c in &commit.changes {
        w.u8(c.op.to_u8());
        w.str(&c.path);
        match &c.old_path {
            Some(p) => w.str(p),
            None => w.u32(0),
        }
        w.u8(if c.old.is_some() { 1 } else { 0 });
        if let Some(b) = &c.old {
            w.u64(b.len() as u64);
            w.bytes(b);
        }
        w.u8(if c.new.is_some() { 1 } else { 0 });
        if let Some(b) = &c.new {
            w.u64(b.len() as u64);
            w.bytes(b);
        }
    }
    let checksum = hash::sha256(&w.buf);
    w.bytes(&checksum);
    Ok(w.buf)
}

/// Decode an MNRD record, verifying the trailer checksum and all embedded
/// content hashes implied by op semantics.
pub fn decode_commit(data: &[u8]) -> Result<Commit> {
    if data.len() < 4 + 1 + 32 {
        return Err(CoreError::DiffFormat("record too short".into()));
    }
    let (body, checksum) = data.split_at(data.len() - 32);
    let expected = hash::sha256(body);
    if expected[..] != *checksum {
        return Err(CoreError::DiffFormat(
            "record checksum mismatch — diff is corrupted".into(),
        ));
    }
    let mut r = Reader::new(body);
    if r.take(4)? != MAGIC {
        return Err(CoreError::DiffFormat("bad magic".into()));
    }
    let version = r.u8()?;
    if version != VERSION {
        return Err(CoreError::DiffFormat(format!(
            "unsupported diff format version {version}"
        )));
    }
    let id_bytes: [u8; 16] = r.take(16)?.try_into().unwrap();
    let id = Uuid::from_bytes(id_bytes);
    let parent_count = r.u8()? as usize;
    if parent_count > 2 {
        return Err(CoreError::DiffFormat(format!(
            "implausible parent count {parent_count}"
        )));
    }
    let mut parents = Vec::with_capacity(parent_count);
    for _ in 0..parent_count {
        parents.push(Uuid::from_bytes(r.take(16)?.try_into().unwrap()));
    }
    let meta = CommitMeta {
        id,
        parents,
        branch: r.string()?,
        author: r.string()?,
        client: r.string()?,
        timestamp: r.i64()?,
        message: r.string()?,
    };
    let file_count = r.u64()?;
    if file_count > 1_000_000 {
        return Err(CoreError::DiffFormat("implausible file count".into()));
    }
    let mut changes = Vec::with_capacity(file_count as usize);
    for _ in 0..file_count {
        let op = Op::from_u8(r.u8()?)?;
        let path = r.string()?;
        let old_path_raw = r.string()?;
        let old_path = if old_path_raw.is_empty() {
            None
        } else {
            Some(old_path_raw)
        };
        let old = if r.u8()? == 1 {
            let n = r.u64()? as usize;
            Some(r.take(n)?.to_vec())
        } else {
            None
        };
        let new = if r.u8()? == 1 {
            let n = r.u64()? as usize;
            Some(r.take(n)?.to_vec())
        } else {
            None
        };
        // Sanity-check op/content consistency.
        match op {
            Op::Add if old.is_some() => {
                return Err(CoreError::DiffFormat(
                    "add entry carries old content".into(),
                ))
            }
            Op::Delete if new.is_some() => {
                return Err(CoreError::DiffFormat(
                    "delete entry carries new content".into(),
                ))
            }
            Op::Modify if old.is_none() || new.is_none() => {
                return Err(CoreError::DiffFormat("modify entry missing content".into()))
            }
            _ => {}
        }
        changes.push(FileChange {
            path,
            old_path,
            op,
            old,
            new,
        });
    }
    if !r.remaining_is_empty() {
        return Err(CoreError::DiffFormat("trailing bytes in record".into()));
    }
    Ok(Commit { meta, changes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Commit {
        Commit {
            meta: CommitMeta {
                id: Uuid::new_v4(),
                parents: vec![Uuid::new_v4()],
                branch: "main".into(),
                author: "alice".into(),
                client: "monorepo-cli/0.1.0".into(),
                timestamp: 1_700_000_000,
                message: "test commit".into(),
            },
            changes: vec![
                FileChange {
                    path: "a.txt".into(),
                    old_path: None,
                    op: Op::Add,
                    old: None,
                    new: Some(b"hello".to_vec()),
                },
                FileChange {
                    path: "b.bin".into(),
                    old_path: None,
                    op: Op::Modify,
                    old: Some(vec![0, 1, 2, 255]),
                    new: Some(vec![9, 9, 9]),
                },
                FileChange {
                    path: "old.txt".into(),
                    old_path: Some("older.txt".into()),
                    op: Op::Rename,
                    old: Some(b"data".to_vec()),
                    new: Some(b"data".to_vec()),
                },
            ],
        }
    }

    #[test]
    fn roundtrip() {
        let c = sample();
        let enc = encode_commit(&c).unwrap();
        let dec = decode_commit(&enc).unwrap();
        assert_eq!(dec.meta, c.meta);
        assert_eq!(dec.changes, c.changes);
    }

    #[test]
    fn detects_corruption() {
        let mut enc = encode_commit(&sample()).unwrap();
        let n = enc.len();
        enc[n - 40] ^= 0xff; // flip a byte well inside the body
        assert!(decode_commit(&enc).is_err());
    }

    #[test]
    fn rejects_bad_version() {
        let mut enc = encode_commit(&sample()).unwrap();
        enc[4] = 99;
        // fix checksum so only version check fires
        let body = enc[..enc.len() - 32].to_vec();
        let sum = hash::sha256(&body);
        enc.truncate(enc.len() - 32);
        enc.extend_from_slice(&sum);
        assert!(decode_commit(&enc).is_err());
    }
}
