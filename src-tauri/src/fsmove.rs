//! Moving a file or folder to another name: a rename where it can be one. Where the two names' folders are on different
//! mounts (another disk, a bind mount of the same one, or a folder that Docker's overlay storage keeps in an image's
//! read-only layer) a rename fails with "Invalid cross-device link" (EXDEV), and the move becomes a copy, then the
//! original's removal. A copy that fails leaves the original as it was and nothing under the new name.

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

/// Whether a rename failed only because the two names are on different devices.
pub fn crosses_devices(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::CrossesDevices || (cfg!(unix) && e.raw_os_error() == Some(18))
}

type Rename = dyn Fn(&Path, &Path) -> io::Result<()>;

/// `move_path` with the first rename given, so that a test can make it cross devices.
fn move_with(from: &Path, to: &Path, rename: &Rename) -> io::Result<()> {
    match rename(from, to) {
        Err(e) if crosses_devices(&e) => copy_then_remove(from, to),
        r => r,
    }
}

fn move_all_with(pairs: &[(PathBuf, PathBuf)], rename: &Rename) -> io::Result<()> {
    for (i, (from, to)) in pairs.iter().enumerate() {
        if let Err(e) = move_with(from, to, rename) {
            for (f, t) in pairs[..i].iter().rev() {
                if let Err(back) = move_with(t, f, rename) {
                    crate::activity::note(&format!("move: {} stayed at {}: {back}", f.display(), t.display()));
                }
            }
            return Err(io::Error::new(e.kind(), format!("{}: {e}", from.display())));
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
}
