//! Rewrite the stat data in a copied Git index so the new worktree's files match it.
//!
//! A cloned file keeps the template's contents, size, mode and mtime, but on Unix
//! it always gets a new inode and ctime, both of which git compares. Rather than
//! relax git's checks (`core.checkStat=minimal`), [`patch`] writes each new file's
//! inode, ctime, uid and gid into its index entry.
//!
//! Only fixed-size fields change, so every other byte (paths, flags, extensions)
//! is left as git wrote it; then the trailing checksum is recomputed. Format:
//! gitformat-index(5). Versions 2, 3 and 4 are supported; split indexes are not.

use anyhow::{bail, Context, Result};
use sha1::Digest;
use std::collections::HashMap;

/// A file's stat data as git stores it in the index (each field truncated to 32 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stat {
    pub ctime: (u32, u32),
    pub mtime: (u32, u32),
    pub dev: u32,
    pub ino: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    /// Owner-executable bit, which git maps to mode 100755.
    pub executable: bool,
}

#[cfg(unix)]
impl Stat {
    pub fn from_metadata(m: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Stat {
            ctime: (m.ctime() as u32, m.ctime_nsec() as u32),
            mtime: (m.mtime() as u32, m.mtime_nsec() as u32),
            dev: m.dev() as u32,
            ino: m.ino() as u32,
            uid: m.uid(),
            gid: m.gid(),
            size: m.size() as u32,
            executable: m.mode() & 0o100 != 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashKind {
    Sha1,
    Sha256,
}

impl HashKind {
    /// From `git rev-parse --show-object-format`.
    pub fn from_object_format(s: &str) -> Result<Self> {
        match s.trim() {
            "sha1" => Ok(HashKind::Sha1),
            "sha256" => Ok(HashKind::Sha256),
            other => bail!("unknown object format {other:?}"),
        }
    }
    fn len(self) -> usize {
        match self {
            HashKind::Sha1 => 20,
            HashKind::Sha256 => 32,
        }
    }
    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            HashKind::Sha1 => sha1::Sha1::digest(data).to_vec(),
            HashKind::Sha256 => sha2::Sha256::digest(data).to_vec(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Patched {
    pub entries: usize,
    /// Entries whose stat data was rewritten. The rest are left for git to check.
    pub patched: usize,
}

/// Rewrite `index` in place: every regular-file entry found in `stats` (keyed by
/// its index path, `/`-separated) gets that file's ctime, dev, ino, uid and gid.
///
/// An entry is only touched if the file's mtime, size and executable bit already
/// match it, i.e. the template's git would have considered that file unchanged.
/// Anything else (a dirty template file, a rewritten one) keeps its old stat data,
/// so git notices the mismatch and checks the contents as usual.
pub fn patch(index: &mut [u8], hash: HashKind, stats: &HashMap<Vec<u8>, Stat>) -> Result<Patched> {
    let hl = hash.len();
    if index.len() < 12 + hl || &index[..4] != b"DIRC" {
        bail!("not a git index");
    }
    let version = be32(index, 4);
    if !(2..=4).contains(&version) {
        bail!("unsupported index version {version}");
    }
    let count = be32(index, 8) as usize;
    let body_end = index.len() - hl;
    let fixed = 40 + hl + 2; // stat fields, object id, flags

    let mut out = Patched { entries: count, patched: 0 };
    let mut pos = 12;
    let mut path: Vec<u8> = Vec::new();
    for i in 0..count {
        let truncated = || format!("index truncated in entry {i}");
        if pos + fixed > body_end {
            bail!(truncated());
        }
        let flags = be16(index, pos + 40 + hl);
        let mut path_at = pos + fixed;
        if flags & 0x4000 != 0 {
            if version < 3 {
                bail!("extended flags in a version 2 index");
            }
            path_at += 2;
        }
        let next = if version == 4 {
            // Path = previous path minus `strip` trailing bytes, plus a NUL-terminated suffix.
            let (strip, n) = varint(index.get(path_at..body_end).with_context(truncated)?).with_context(truncated)?;
            if strip > path.len() {
                bail!("bad path prefix in entry {i}");
            }
            path.truncate(path.len() - strip);
            let s = path_at + n;
            let nul = nul_at(&index[s.min(body_end)..body_end]).with_context(truncated)?;
            path.extend_from_slice(&index[s..s + nul]);
            s + nul + 1
        } else {
            // NUL-terminated, padded with NULs to a multiple of 8 bytes.
            let nul = nul_at(&index[path_at..body_end]).with_context(truncated)?;
            path.clear();
            path.extend_from_slice(&index[path_at..path_at + nul]);
            pos + ((path_at - pos + nul + 8) & !7)
        };
        if next > body_end {
            bail!(truncated());
        }
        if let Some(st) = stats.get(&path) {
            if patch_entry(&mut index[pos..pos + 40], st) {
                out.patched += 1;
            }
        }
        pos = next;
    }

    // Extensions: 4-byte signature, 4-byte size, data. With a split index the
    // entries above are only a delta on top of a shared index we didn't patch.
    while pos + 8 <= body_end {
        let sig = &index[pos..pos + 4];
        if sig == b"link" {
            bail!("split index (core.splitIndex) is not supported");
        }
        pos += 8 + be32(index, pos + 4) as usize;
    }
    if pos != body_end {
        bail!("index extensions don't end at the checksum");
    }

    // An all-zero trailer means index.skipHash: git doesn't checksum the file.
    if index[body_end..].iter().any(|&b| b != 0) {
        let sum = hash.digest(&index[..body_end]);
        index[body_end..].copy_from_slice(&sum);
    }
    Ok(out)
}

/// Rewrite one entry's ctime/dev/ino/uid/gid if the rest of its stat data matches.
fn patch_entry(e: &mut [u8], st: &Stat) -> bool {
    let mode = be32(e, 24);
    if mode & 0o170000 != 0o100000 {
        return false; // symlink or submodule: we only record regular files
    }
    let (mtime_s, mtime_ns, size) = (be32(e, 8), be32(e, 12), be32(e, 36));
    // Git built without USE_NSEC stores 0 nanoseconds.
    let mtime_ok = mtime_s == st.mtime.0 && (mtime_ns == 0 || mtime_ns == st.mtime.1);
    if !mtime_ok || size != st.size || (mode & 0o111 != 0) != st.executable {
        return false;
    }
    put32(e, 0, st.ctime.0);
    put32(e, 4, st.ctime.1);
    put32(e, 16, st.dev);
    put32(e, 20, st.ino);
    put32(e, 28, st.uid);
    put32(e, 32, st.gid);
    true
}

/// Git's offset varint (gitformat-index(5), version 4 path compression).
fn varint(b: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    let mut c = *b.get(i)?;
    i += 1;
    let mut val = (c & 127) as usize;
    while c & 128 != 0 {
        c = *b.get(i)?;
        i += 1;
        val = ((val + 1) << 7) | (c & 127) as usize;
    }
    Some((val, i))
}

fn nul_at(b: &[u8]) -> Option<usize> {
    b.iter().position(|&c| c == 0)
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(b[at..at + 2].try_into().unwrap())
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_matches_git() {
        // Values from git's varint.c encoding: 127 -> [0x7f], 128 -> [0x80, 0x00].
        assert_eq!(varint(&[0x00]), Some((0, 1)));
        assert_eq!(varint(&[0x7f]), Some((127, 1)));
        assert_eq!(varint(&[0x80, 0x00]), Some((128, 2)));
        assert_eq!(varint(&[0x80, 0x7f]), Some((255, 2)));
        assert_eq!(varint(&[0x81, 0x00]), Some((256, 2)));
        assert_eq!(varint(&[0x80]), None);
    }

    #[test]
    fn rejects_garbage() {
        let stats = HashMap::new();
        assert!(patch(&mut b"not an index at all, really".to_vec(), HashKind::Sha1, &stats).is_err());
    }
}
