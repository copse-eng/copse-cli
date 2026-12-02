//! `copse::index::patch` against indexes written by real git.

use copse::index::{patch, HashKind, Stat};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// `git ls-files --debug`, parsed: path -> (ctime, mtime, ino, uid, size).
fn debug_entries(dir: &Path) -> HashMap<String, Entry> {
    let mut out = HashMap::new();
    let mut cur: Option<(String, Entry)> = None;
    for line in git(dir, &["ls-files", "--debug"]).lines() {
        let field = |name: &str| -> Option<String> {
            let rest = line.split(&format!("{name}: ")).nth(1)?;
            Some(rest.split_whitespace().next()?.to_string())
        };
        if !line.starts_with(' ') {
            if let Some((p, e)) = cur.take() {
                out.insert(p, e);
            }
            cur = Some((line.to_string(), Entry::default()));
            continue;
        }
        let e = &mut cur.as_mut().unwrap().1;
        let pair = |s: String| -> (u32, u32) {
            let (a, b) = s.split_once(':').unwrap();
            (a.parse().unwrap(), b.parse().unwrap())
        };
        if let Some(v) = field("ctime") {
            e.ctime = pair(v);
        }
        if let Some(v) = field("mtime") {
            e.mtime = pair(v);
        }
        if let Some(v) = field("ino") {
            e.ino = v.parse().unwrap();
        }
        if let Some(v) = field("uid") {
            e.uid = v.parse().unwrap();
        }
        if let Some(v) = field("size") {
            e.size = v.parse().unwrap();
        }
    }
    if let Some((p, e)) = cur {
        out.insert(p, e);
    }
    out
}

#[derive(Default, Debug, Clone, Copy)]
struct Entry {
    ctime: (u32, u32),
    mtime: (u32, u32),
    ino: u32,
    uid: u32,
    size: u32,
}

const PATHS: &[&str] = &["a.txt", "dir/b.txt", "dir/bb.txt", "dir/sub/c.txt", "zz-a-rather-long-file-name-to-vary-padding.rs"];

fn repo(root: &Path, object_format: &str) -> std::path::PathBuf {
    let r = root.join(format!("r-{object_format}"));
    fs::create_dir_all(&r).unwrap();
    git(&r, &["init", "--quiet", &format!("--object-format={object_format}")]);
    for (i, p) in PATHS.iter().enumerate() {
        let f = r.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, "x".repeat(i + 1)).unwrap();
    }
    git(&r, &["add", "."]);
    r
}

/// Patch with a fake stat per path that keeps the index's mtime and size, so
/// every entry qualifies, except `skip` whose mtime is off by one second.
fn patch_repo(r: &Path, hash: HashKind, skip: &str) -> copse::index::Patched {
    let before = debug_entries(r);
    let stats: HashMap<Vec<u8>, Stat> = before
        .iter()
        .enumerate()
        .map(|(i, (p, e))| {
            let off = if p == skip { 1 } else { 0 };
            let st = Stat {
                ctime: (1_234_567, 89),
                mtime: (e.mtime.0 + off, e.mtime.1),
                dev: 7,
                ino: 4_000 + i as u32,
                uid: 4242,
                gid: 4343,
                size: e.size,
                executable: false,
            };
            (p.as_bytes().to_vec(), st)
        })
        .collect();
    let index = r.join(".git/index");
    let mut data = fs::read(&index).unwrap();
    let res = patch(&mut data, hash, &stats).unwrap();
    fs::write(&index, &data).unwrap();
    res
}

fn check(r: &Path, hash: HashKind) {
    let skip = "dir/bb.txt";
    let before = debug_entries(r);
    let res = patch_repo(r, hash, skip);
    assert_eq!((res.entries, res.patched), (PATHS.len(), PATHS.len() - 1));

    // git re-reads it (a bad checksum or offset would fail here) and sees the new values.
    let after = debug_entries(r);
    assert_eq!(after.len(), PATHS.len());
    for p in PATHS {
        let (b, a) = (before[*p], after[*p]);
        assert_eq!(a.mtime, b.mtime, "{p}: mtime must not change");
        assert_eq!(a.size, b.size, "{p}: size must not change");
        if *p == skip {
            assert_eq!((a.ctime, a.ino, a.uid), (b.ctime, b.ino, b.uid), "{p}: mismatched entry must be left alone");
        } else {
            assert_eq!(a.ctime.0, 1_234_567, "{p}");
            assert_eq!(a.uid, 4242, "{p}");
            assert!((4_000..4_100).contains(&a.ino), "{p}: ino {}", a.ino);
        }
    }
    // And the index still works for real commands.
    git(r, &["status", "--porcelain"]);
    git(r, &["write-tree"]);
}

#[test]
fn patches_v2() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha1");
    git(&r, &["update-index", "--index-version", "2"]);
    check(&r, HashKind::Sha1);
}

#[test]
fn patches_v3_with_extended_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha1");
    // skip-worktree is an extended flag: those entries are 2 bytes longer.
    git(&r, &["update-index", "--skip-worktree", "dir/b.txt"]);
    git(&r, &["update-index", "--index-version", "3"]);
    check(&r, HashKind::Sha1);
    assert!(git(&r, &["ls-files", "-v"]).contains("S dir/b.txt"), "skip-worktree flag kept");
}

#[test]
fn patches_v4_prefix_compressed() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha1");
    git(&r, &["update-index", "--index-version", "4"]);
    check(&r, HashKind::Sha1);
}

#[test]
fn patches_with_tree_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha1");
    git(&r, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "x"]);
    git(&r, &["read-tree", "HEAD"]); // writes the TREE (cache-tree) extension
    check(&r, HashKind::Sha1);
}

#[test]
fn patches_sha256() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha256");
    check(&r, HashKind::Sha256);
}

#[test]
fn refuses_split_index() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path(), "sha1");
    git(&r, &["update-index", "--split-index"]);
    let mut data = fs::read(r.join(".git/index")).unwrap();
    let err = patch(&mut data, HashKind::Sha1, &HashMap::new()).unwrap_err();
    assert!(err.to_string().contains("split index"), "{err}");
}
