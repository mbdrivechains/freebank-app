//! Moving a file or folder to another name: a rename where it can be one. Where the two names' folders are on different
//! mounts (another disk, a bind mount of the same one, or a folder that Docker's overlay storage keeps in an image's
//! read-only layer) a rename fails with "Invalid cross-device link" (EXDEV), and the move becomes a copy, then the
//! original's removal. A copy that fails leaves the original as it was and nothing under the new name.
//!
//! A folder that is itself a mount point (a disk, or a bind mount, of its own) can't be renamed: the rename refuses it
//! with "Device or resource busy" (EBUSY), and `busy_mount` names it, so the caller can say so. A copy would leave the
//! mount behind, so none is made. A move that may become a long copy runs through `off_runtime`.

use std::io;
use std::path::{Path, PathBuf};

/// Move `from` to `to` as `std::fs::rename` does (a file takes the place of one already there), across devices too.
pub fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    move_with(from, to, &|a, b| std::fs::rename(a, b))
}

/// Move each (from, to) in turn, all or none: when one fails, the ones already moved go back, and the error is the
/// failed one's, with its name.
pub fn move_all(pairs: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    move_all_with(pairs, &|a, b| std::fs::rename(a, b))
}

/// A move of `move_all` that failed: which one, and why. Its text is "<from>: <why>".
#[derive(Debug)]
struct Failed {
    from: PathBuf,
    why: io::Error,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.from.display(), self.why)
    }
}

impl std::error::Error for Failed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.why)
    }
}

/// The folder a failed `move_all` couldn't move because it is a mount point: the rename refused it as busy.
pub fn busy_mount(e: &io::Error) -> Option<&Path> {
    let f = e.get_ref()?.downcast_ref::<Failed>()?;
    mount_refused(&f.from, &f.why).then_some(f.from.as_path())
}

/// Whether a `move_path` of the folder `from` failed because it is a mount point: the rename refused it as busy.
pub fn mount_refused(from: &Path, e: &io::Error) -> bool {
    let busy = e.kind() == io::ErrorKind::ResourceBusy || (cfg!(unix) && e.raw_os_error() == Some(16));
    busy && std::fs::symlink_metadata(from).is_ok_and(|m| m.is_dir())
}

/// Run `f`, a move that may be a long copy, on a thread kept for blocking work, so that it holds none of the async
/// runtime's workers meanwhile.
pub async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// Whether a rename failed only because the two names are on different devices.
pub fn crosses_devices(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::CrossesDevices || (cfg!(unix) && e.raw_os_error() == Some(18))
}

pub(crate) type Rename = dyn Fn(&Path, &Path) -> io::Result<()>;

/// `move_path` with the first rename given, so that a test can make it cross devices or fail.
pub(crate) fn move_with(from: &Path, to: &Path, rename: &Rename) -> io::Result<()> {
    match rename(from, to) {
        Err(e) if crosses_devices(&e) => copy_then_remove(from, to),
        r => r,
    }
}

/// `move_all` with the first renames given, so that a test can make them fail.
pub(crate) fn move_all_with(pairs: &[(PathBuf, PathBuf)], rename: &Rename) -> io::Result<()> {
    for (i, (from, to)) in pairs.iter().enumerate() {
        if let Err(e) = move_with(from, to, rename) {
            for (f, t) in pairs[..i].iter().rev() {
                if let Err(back) = move_with(t, f, rename) {
                    crate::activity::note(&format!("move: {} stayed at {}: {back}", f.display(), t.display()));
                }
            }
            return Err(io::Error::new(e.kind(), Failed { from: from.clone(), why: e }));
        }
    }
    Ok(())
}

/// The copy is made under a name of its own beside `to`, and takes `to`'s name only once whole; then the original goes.
/// If the original can't all go, what went comes back from the copy, and the copy goes.
fn copy_then_remove(from: &Path, to: &Path) -> io::Result<()> {
    let is_dir = std::fs::symlink_metadata(from)?.is_dir();
    if is_dir && std::fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let partial = partial_name(to);
    let _ = remove_copy(&partial); // left by a move cut short
    if let Err(e) = copy_any(from, &partial).and_then(|()| std::fs::rename(&partial, to)) {
        let _ = remove_copy(&partial);
        return Err(e);
    }
    if !is_dir {
        // If the original can't go, both are whole: a copy, never half a move.
        return std::fs::remove_file(from);
    }
    if let Err(e) = std::fs::remove_dir_all(from) {
        if let Err(back) = fill_from(to, from).and_then(|()| remove_copy(to)) {
            crate::activity::note(&format!("move: a whole copy of {} stayed at {}: {back}", from.display(), to.display()));
        }
        return Err(e);
    }
    Ok(())
}

fn partial_name(to: &Path) -> PathBuf {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    to.with_file_name(format!("{name}.partial-move"))
}

/// A copy of `from` at `to`: folders with their contents and modes, files with their modes, links as links.
fn copy_any(from: &Path, to: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
        #[cfg(not(unix))]
        return std::fs::copy(from, to).map(|_| ());
    }
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_any(&entry.path(), &to.join(entry.file_name()))?;
        }
        return std::fs::set_permissions(to, meta.permissions());
    }
    std::fs::copy(from, to).map(|_| ())
}

/// What is in the copy `copy` and missing from `orig` goes back into `orig`; what `orig` still has stays as it is.
fn fill_from(copy: &Path, orig: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(orig).is_err() {
        return copy_any(copy, orig);
    }
    if !std::fs::symlink_metadata(copy)?.is_dir() || !std::fs::symlink_metadata(orig)?.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(copy)? {
        let entry = entry?;
        fill_from(&entry.path(), &orig.join(entry.file_name()))?;
    }
    Ok(())
}

/// Remove a copy this made. Its folders are made writable by their owner first: a folder copied read-only would
/// refuse to give up what is in it.
fn remove_copy(p: &Path) -> io::Result<()> {
    #[cfg(unix)]
    owner_writable(p);
    match std::fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
    }
}

#[cfg(unix)]
fn owner_writable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(m) = std::fs::symlink_metadata(p) else { return };
    if !m.is_dir() {
        return;
    }
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(m.permissions().mode() | 0o700));
    if let Ok(entries) = std::fs::read_dir(p) {
        for entry in entries.flatten() {
            owner_writable(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exdev(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(18))
    }

    /// A chain folder: files, a folder inside, and (on unix) a link.
    fn tree(root: &Path) -> PathBuf {
        let d = root.join("blocks");
        std::fs::create_dir_all(d.join("index")).unwrap();
        std::fs::write(d.join("blk00000.dat"), b"block bytes").unwrap();
        std::fs::write(d.join("index/000001.ldb"), b"index bytes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("blk00000.dat", d.join("latest")).unwrap();
        d
    }

    #[test]
    fn a_rename_across_devices_becomes_a_copy_then_the_originals_removal() {
        let root = crate::node::testnode::temp("fsmove-x");
        let from = tree(&root);
        std::fs::create_dir(root.join("away")).unwrap();
        let to = root.join("away/blocks");
        move_with(&from, &to, &exdev).unwrap();
        assert!(!from.exists(), "the original is gone");
        assert_eq!(std::fs::read(to.join("blk00000.dat")).unwrap(), b"block bytes");
        assert_eq!(std::fs::read(to.join("index/000001.ldb")).unwrap(), b"index bytes");
        #[cfg(unix)]
        assert_eq!(std::fs::read_link(to.join("latest")).unwrap(), PathBuf::from("blk00000.dat"), "a link stays a link");
        assert!(!partial_name(&to).exists(), "no copy left under its own name");
        // A file across devices takes the place of one already there, as a rename does.
        std::fs::write(root.join("peers.dat"), b"new").unwrap();
        std::fs::write(root.join("away/peers.dat"), b"old").unwrap();
        move_with(&root.join("peers.dat"), &root.join("away/peers.dat"), &exdev).unwrap();
        assert_eq!(std::fs::read(root.join("away/peers.dat")).unwrap(), b"new");
        assert!(!root.join("peers.dat").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_fails_leaves_the_original_and_nothing_at_the_new_name() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::node::testnode::temp("fsmove-f");
        let from = tree(&root);
        let locked = from.join("index/000001.ldb");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&locked).is_ok() {
            // Run as root: nothing is unreadable, so this case can't be made here.
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let to = root.join("moved");
        assert!(move_with(&from, &to, &exdev).is_err());
        assert!(!to.exists() && !partial_name(&to).exists(), "nothing at the new name");
        assert_eq!(std::fs::read(from.join("blk00000.dat")).unwrap(), b"block bytes", "the original as it was");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read(&locked).unwrap(), b"index bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn an_original_that_cant_all_go_comes_back_whole_and_the_copy_goes() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::node::testnode::temp("fsmove-r");
        let from = tree(&root);
        std::fs::create_dir(from.join("kept")).unwrap();
        std::fs::write(from.join("kept/rev00000.dat"), b"undo bytes").unwrap();
        let kept = from.join("kept");
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::remove_file(kept.join("rev00000.dat")).is_ok() {
            // Run as root: everything can go, so this case can't be made here.
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let to = root.join("moved");
        assert!(move_with(&from, &to, &exdev).is_err());
        assert!(!to.exists() && !partial_name(&to).exists(), "the copy is gone");
        assert_eq!(std::fs::read(from.join("blk00000.dat")).unwrap(), b"block bytes", "what went came back");
        assert_eq!(std::fs::read(from.join("index/000001.ldb")).unwrap(), b"index bytes");
        assert_eq!(std::fs::read(kept.join("rev00000.dat")).unwrap(), b"undo bytes");
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn other_errors_are_the_answer_and_nothing_is_copied() {
        let root = crate::node::testnode::temp("fsmove-o");
        let from = tree(&root);
        let denied = |_: &Path, _: &Path| -> io::Result<()> { Err(io::Error::from(io::ErrorKind::PermissionDenied)) };
        let to = root.join("moved");
        assert_eq!(move_with(&from, &to, &denied).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(from.join("blk00000.dat").exists() && !to.exists());
        assert!(crosses_devices(&io::Error::from_raw_os_error(18)) || !cfg!(unix));
        assert!(crosses_devices(&io::Error::from(io::ErrorKind::CrossesDevices)));
        assert!(!crosses_devices(&io::Error::from(io::ErrorKind::PermissionDenied)));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Where this computer has a second device beside the temp folder (Linux's /dev/shm), a real move across it.
    #[cfg(unix)]
    #[test]
    fn a_real_move_across_devices_where_this_computer_has_two() {
        use std::os::unix::fs::MetadataExt;
        let root = crate::node::testnode::temp("fsmove-d");
        let other = Path::new("/dev/shm");
        let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
        if dev(other).is_none() || dev(other) == dev(&root) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let from = tree(&root);
        let to = other.join(format!("fsmove-{}-{}", std::process::id(), rand::random::<u32>()));
        let plain = std::fs::rename(&from, &to).unwrap_err();
        assert!(crosses_devices(&plain), "a plain rename can't: {plain}");
        move_path(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(to.join("index/000001.ldb")).unwrap(), b"index bytes");
        move_path(&to, &from).unwrap();
        assert!(!to.exists() && from.join("blk00000.dat").exists(), "and back");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn several_moves_are_all_or_none() {
        let root = crate::node::testnode::temp("fsmove-a");
        let blocks = tree(&root);
        std::fs::create_dir(root.join("chainstate")).unwrap();
        std::fs::write(root.join("chainstate/CURRENT"), b"MANIFEST").unwrap();
        std::fs::create_dir(root.join("away")).unwrap();
        let pairs = vec![
            (blocks.clone(), root.join("away/blocks")),
            (root.join("chainstate"), root.join("away/chainstate")),
        ];
        // blocks crosses devices and is copied; chainstate then fails: blocks comes back, by a copy again.
        let second_fails = |a: &Path, _: &Path| -> io::Result<()> {
            if a.ends_with("chainstate") {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Err(io::Error::from_raw_os_error(18))
            }
        };
        assert_eq!(move_all_with(&pairs, &second_fails).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(blocks.join("index/000001.ldb")).unwrap(), b"index bytes", "blocks is back");
        assert!(root.join("chainstate/CURRENT").exists());
        assert_eq!(std::fs::read_dir(root.join("away")).unwrap().count(), 0, "nothing left aside");
        // With nothing in the way, both go.
        move_all_with(&pairs, &exdev).unwrap();
        assert!(root.join("away/blocks/blk00000.dat").exists() && root.join("away/chainstate/CURRENT").exists());
        assert!(!blocks.exists() && !root.join("chainstate").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_that_is_a_mount_point_is_named_and_nothing_moves() {
        let root = crate::node::testnode::temp("fsmove-m");
        let blocks = tree(&root);
        std::fs::write(root.join("bmm.dat"), b"bmm").unwrap();
        std::fs::create_dir(root.join("away")).unwrap();
        let pairs = vec![(root.join("bmm.dat"), root.join("away/bmm.dat")), (blocks.clone(), root.join("away/blocks"))];
        // The rename's answer for a mount point (EBUSY); the file before it moves for real, then comes back.
        let mounted = |a: &Path, b: &Path| -> io::Result<()> {
            if a.ends_with("blocks") {
                Err(io::Error::from_raw_os_error(16))
            } else {
                std::fs::rename(a, b)
            }
        };
        let e = move_all_with(&pairs, &mounted).unwrap_err();
        assert_eq!(busy_mount(&e), Some(blocks.as_path()));
        assert_eq!(e.to_string(), format!("{}: {}", blocks.display(), io::Error::from_raw_os_error(16)), "its text as before");
        assert!(root.join("bmm.dat").is_file() && blocks.join("blk00000.dat").is_file(), "nothing moved");
        assert_eq!(std::fs::read_dir(root.join("away")).unwrap().count(), 0, "and nothing copied");

        // Not a mount point: another error, or a file that was busy.
        let denied = |_: &Path, _: &Path| -> io::Result<()> { Err(io::Error::from(io::ErrorKind::PermissionDenied)) };
        assert_eq!(busy_mount(&move_all_with(&pairs, &denied).unwrap_err()), None);
        let busy = |_: &Path, _: &Path| -> io::Result<()> { Err(io::Error::from_raw_os_error(16)) };
        assert_eq!(busy_mount(&move_all_with(&pairs[..1], &busy).unwrap_err()), None, "a file");
        assert_eq!(busy_mount(&io::Error::from_raw_os_error(16)), None, "not move_all's");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_long_move_leaves_the_runtime_free() {
        // One worker: a move run on it would stop the ticker until it ended.
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                t.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        let done = off_runtime(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            7
        })
        .await;
        ticker.abort();
        assert_eq!(done, Ok(7));
        let n = ticks.load(std::sync::atomic::Ordering::Relaxed);
        assert!(n >= 10, "the runtime ran on during the move ({n} ticks)");
    }
}
