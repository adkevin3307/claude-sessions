//! Rewriting the files Claude Code shares between its sessions, `history.jsonl` and the
//! settings file, the way Claude Code does: under its lock, through a temporary file
//! beside the file that then replaces it in one step, with the file's permissions.
//!
//! Claude Code locks such a file by creating a folder beside it, `<file>.lock`, as the
//! proper-lockfile package does, and leaves the file alone while that folder exists
//! (checked with Claude Code 2.1.339). A lock that is taken is waited for and never
//! removed: one left by a crashed process is Claude Code's to clear.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long to wait for Claude Code to finish writing a file it holds.
const LOCK_WAIT: Duration = Duration::from_secs(3);
/// How often to rewrite a file that changes meanwhile, before giving up.
const TRIES: usize = 5;

/// A file's lock, held until dropped.
#[derive(Debug)]
pub struct Lock(PathBuf);

impl Lock {
    /// Takes `file`'s lock, waiting a little while Claude Code holds it.
    pub fn take(file: &Path) -> io::Result<Self> {
        let dir = with_suffix(file, ".lock");
        let start = Instant::now();
        loop {
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if start.elapsed() >= LOCK_WAIT {
                        return Err(io::Error::other(format!(
                            "Claude Code is writing it ({} exists); try again",
                            dir.display()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// `path` with `suffix` added to its name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Rewrites the file at `path` with what `change` makes of its contents, under its lock.
/// `change` returns the new contents and an answer, or `None` to leave the file as it is.
/// When the file changes while it is being rewritten (a process that writes it without
/// the lock), it is read and changed again.
///
/// A file that isn't a regular file, a symbolic link for one, is left alone, as Claude
/// Code leaves it.
pub fn rewrite<T>(
    path: &Path,
    mut change: impl FnMut(&[u8]) -> io::Result<Option<(Vec<u8>, T)>>,
) -> io::Result<Option<T>> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(io::Error::other(
            "it is a symbolic link or not a regular file, so it is left as it is",
        ));
    }
    let _lock = Lock::take(path)?;
    let tmp = with_suffix(path, &format!(".claude-sessions-{}", std::process::id()));
    for _ in 0..TRIES {
        let before = fs::symlink_metadata(path)?;
        let text = fs::read(path)?;
        let Some((new, answer)) = change(&text)? else {
            return Ok(None);
        };
        if let Err(e) = write_new(&tmp, &new, before.mode()) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        let now = fs::symlink_metadata(path)?;
        let same = now.ino() == before.ino()
            && now.len() == before.len()
            && now.modified().ok() == before.modified().ok();
        if !same {
            fs::remove_file(&tmp)?;
            continue;
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        return Ok(Some(answer));
    }
    Err(io::Error::other(
        "it kept changing while being rewritten; try again",
    ))
}

/// Writes a new file with `bytes` and the permissions in `mode`, to disk before returning.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    // Ours from an earlier run that stopped halfway (the name has this program's pid)
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode & 0o600)
        .open(path)?;
    // The umask may have taken some away
    file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::testing::Fake;

    fn upper(text: &[u8]) -> io::Result<Option<(Vec<u8>, usize)>> {
        Ok(Some((text.to_ascii_uppercase(), text.len())))
    }

    #[test]
    fn rewrites_in_one_step_under_the_lock_with_its_permissions() {
        let fake = Fake::new("rewrite");
        let path = fake.write("history.jsonl", "abc\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let ino = fs::metadata(&path).unwrap().ino();
        assert_eq!(rewrite(&path, upper).unwrap(), Some(4));
        assert_eq!(fs::read_to_string(&path).unwrap(), "ABC\n");
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_ne!(meta.ino(), ino, "replaced, not written over");
        // Nothing left beside it: no lock, no temporary file
        let left: Vec<String> = fs::read_dir(&fake.paths.config)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left.contains(&"history.jsonl".to_string()));
        // Nothing to change: the file stays as it was
        let ino = fs::metadata(&path).unwrap().ino();
        assert_eq!(rewrite(&path, |_| Ok(None::<(Vec<u8>, ())>)).unwrap(), None);
        assert_eq!(fs::metadata(&path).unwrap().ino(), ino);
    }

    #[test]
    fn a_held_lock_is_waited_for_then_left_alone() {
        let fake = Fake::new("rewrite-lock");
        let path = fake.write("history.jsonl", "abc\n");
        let lock = fake.paths.config.join("history.jsonl.lock");
        fs::create_dir(&lock).unwrap();
        let start = Instant::now();
        let err = rewrite(&path, upper).unwrap_err();
        assert!(start.elapsed() >= LOCK_WAIT);
        assert!(
            err.to_string().starts_with("Claude Code is writing it"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "abc\n");
        assert!(lock.is_dir(), "someone else's lock stays");
        // Released meanwhile: it goes ahead
        let release = {
            let lock = lock.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                fs::remove_dir(lock).unwrap();
            })
        };
        assert_eq!(rewrite(&path, upper).unwrap(), Some(4));
        release.join().unwrap();
        assert!(!lock.exists());
    }

    #[test]
    fn links_and_failures_leave_the_file_and_nothing_beside_it() {
        let fake = Fake::new("rewrite-link");
        let real = fake.write("real.jsonl", "abc\n");
        let link = fake.paths.config.join("history.jsonl");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = rewrite(&link, upper).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert_eq!(fs::read_to_string(&real).unwrap(), "abc\n");
        // `change` failing: no temporary file, no lock left
        let path = fake.write("other.json", "{}");
        let err = rewrite(&path, |_| {
            Err::<Option<(Vec<u8>, ())>, _>(io::Error::other("no"))
        });
        assert_eq!(err.unwrap_err().to_string(), "no");
        let mut left: Vec<String> = fs::read_dir(&fake.paths.config)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["history.jsonl", "other.json", "projects", "real.jsonl"]
        );
        // A missing file is an error the caller sees as not found
        let err = rewrite(&fake.paths.config.join("none"), upper).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
