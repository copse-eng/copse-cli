use super::{probe_clone, CloneProvider, Support};
use crate::volume;
use std::fs::File;
use std::io;
use std::path::Path;

/// Linux reflink (`ioctl(FICLONE)`) on Btrfs, XFS with `reflink=1`, bcachefs, etc.
///
/// Support depends on mkfs options as well as the filesystem type (XFS can be made
/// without reflink), so [`supported`](CloneProvider::supported) clones a real file
/// instead of trusting the filesystem name.
pub struct Ficlone;

impl CloneProvider for Ficlone {
    fn name(&self) -> &'static str {
        "linux-ficlone"
    }
    fn is_cow(&self) -> bool {
        true
    }
    fn supported(&self, src: &Path, dst: &Path) -> Support {
        let (s, d) = match (volume::info(src), volume::info(dst)) {
            (Ok(s), Ok(d)) => (s, d),
            (Err(e), _) | (_, Err(e)) => return Support::No(format!("can't read volume info: {e}")),
        };
        // FICLONE needs one filesystem. Btrfs subvolumes report different device
        // ids yet can reflink between each other; treated as different for now.
        if s.id != d.id {
            return Support::No(format!(
                "source ({}) and destination ({}) are on different filesystems",
                s.root.display(),
                d.root.display()
            ));
        }
        let dir = match volume::existing_ancestor(dst) {
            Ok(d) => d,
            Err(e) => return Support::No(e.to_string()),
        };
        match probe_clone(self, &dir) {
            Ok(()) => Support::Yes,
            Err(e) => Support::No(format!("{} on {} can't reflink: {e}", d.fs, d.root.display())),
        }
    }
    fn clone_file(&self, src: &File, dst: &File) -> io::Result<()> {
        reflink_copy::reflink_file(src, dst)
    }
}
