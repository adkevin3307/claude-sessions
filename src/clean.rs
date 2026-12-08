//! Clean mode: what Claude Code's records of project folders have left behind.
//!
//! Claude Code adds an entry to its settings file (`~/.claude.json`, `projects`) for every
//! folder it is started in, and keeps the folder's sessions under `projects/`. Moving or
//! deleting folders leaves both behind. Removing an entry only makes Claude Code forget
//! the folder's settings (the trust question, allowed tools, MCP choices); removing a
//! history folder deletes its sessions for good, with everything of theirs, and its
//! `memory/`.
//!
//! A history folder is only ever removed when no folder that exists can be its owner
//! ([`owner`]): history folders are named after folders in a way that loses
//! information (`my_app` and `my-app` share one), and one whose entry is gone may still
//! be an existing folder's. Whatever can't be decided is left out.
//!
//! The settings file holds much more, and Claude Code formats numbers its own way, so
//! entries are cut out of its text ([`remove_projects`]) rather than the whole file being
//! written anew, and the result is checked before it replaces the file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::app::tilde;
use crate::rewrite;
use crate::sessions::{self, Deleted, Live, Paths, Session};

/// A folder name this long may have been shortened by Claude Code (some versions
/// shorten long ones and add a hash), so it may not be found from its folder's path.
const SHORTENED: usize = 200;

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A project entry whose folder no longer exists.
    Gone,
    /// A project entry for a folder that exists but has no sessions. Only the entry goes:
    /// Claude Code still reads the history folder's memory when started there again.
    Unused,
    /// A history folder that no project entry points to, whose folder no longer exists.
    Orphan,
}

/// Something clean mode can remove.
#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    /// The project folder: its key in the settings' `projects` (none for an orphan).
    pub project: Option<String>,
    /// The name of its history folder under `projects/`.
    pub folder: String,
    /// Its history folder, if there is one and it goes with the item (an unused entry's
    /// stays, unless empty).
    pub history: Option<PathBuf>,
    /// Why a gone folder's history folder stays: an existing folder can be its owner, or
    /// whose it is can't be told.
    pub kept: Option<String>,
    /// The sessions that go with the history folder.
    pub sessions: Vec<Session>,
    /// How many sessions run in it (then the item can't be removed): those in its history
    /// folder, and any started in its folder that has no transcript yet.
    pub running: usize,
    /// Files in the history folder's `memory/` (Claude's notes about the project).
    pub memory: usize,
    /// Its sessions' prompts in `history.jsonl`, which go with them.
    pub prompts: usize,
    /// Bytes that go: the history folder, and its sessions' files elsewhere (file
    /// history, tasks, logs).
    pub bytes: u64,
    pub selected: bool,
}

impl Item {
    /// Removing it loses nothing but settings: it has no sessions and no memory.
    pub fn harmless(&self) -> bool {
        self.sessions.is_empty() && self.memory == 0
    }
}

/// Whether a folder exists, as far as can be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Exists,
    /// It doesn't, nor does the folder it would be in.
    Gone,
    /// It can't be told: a relative path, something else stands there, or it can't be
    /// looked at (permissions, a network folder that doesn't answer).
    Unknown,
}

fn state(path: &Path) -> State {
    if !path.is_absolute() {
        return State::Unknown;
    }
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => State::Exists,
        Ok(_) => State::Unknown,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            State::Gone
        }
        Err(_) => State::Unknown,
    }
}

/// Whose a history folder is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner {
    /// This folder's, which exists.
    Exists(String),
    /// No folder that exists can own it.
    Gone,
    /// It can't be told.
    Unknown,
}

/// Whose the history folder `name` with `sessions` is: the folder one of its sessions
/// started in, if that exists, or else any existing folder whose history folder would
/// be named `name`.
fn owner(name: &str, sessions: &[Session]) -> Owner {
    let mut started_in = false;
    for s in sessions {
        let Some(cwd) = sessions::read_cwd(&s.path) else {
            continue;
        };
        started_in = true;
        match state(Path::new(&cwd)) {
            State::Exists => return Owner::Exists(cwd),
            State::Unknown => return Owner::Unknown,
            State::Gone => {}
        }
    }
    match existing_folders(name) {
        Ok(found) => {
            if let Some(dir) = found.into_iter().next() {
                return Owner::Exists(dir.to_string_lossy().into_owned());
            }
        }
        // Not the name of an absolute path: only its sessions tell
        Err(e) if e.kind() == io::ErrorKind::InvalidInput && started_in => {}
        Err(_) => return Owner::Unknown,
    }
    // A shortened name matches no path: only its sessions tell
    if name.len() >= SHORTENED && !started_in {
        return Owner::Unknown;
    }
    Owner::Gone
}

/// The existing folders whose history folder would be named `name`, found by walking
/// down from `/` through the folders whose names make up `name` ([`sessions::folder_name`]
/// maps every character but a letter or digit to `-`, so `-` may stand for `/`, `.`, `_`,
/// a space and more). An error other than not found means it can't be told, and so does
/// a name that isn't one of an absolute path (it starts with `-`, for `/`).
fn existing_folders(name: &str) -> io::Result<Vec<PathBuf>> {
    let Some(rest) = name.strip_prefix('-') else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not the name of an absolute path",
        ));
    };
    let mut found = Vec::new();
    walk(Path::new("/"), rest, &mut found)?;
    Ok(found)
}

fn walk(dir: &Path, rest: &str, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if rest.is_empty() {
        found.push(dir.to_path_buf());
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let part = sessions::folder_name(&entry.file_name().to_string_lossy());
        let next = if rest == part {
            ""
        } else if let Some(next) = rest.strip_prefix(&part).and_then(|r| r.strip_prefix('-')) {
            next
        } else {
            continue;
        };
        let path = entry.path();
        match fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => walk(&path, next, found)?,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Whether the history folder `history` may be the one of a folder whose name would be
/// `folder`: the same, or the start of a long one that Claude Code may have shortened.
fn may_be_history_of(history: &str, folder: &str) -> bool {
    history == folder
        || (folder.len() > SHORTENED
            && history.len() > SHORTENED
            && history.starts_with(&folder[..SHORTENED]))
}

/// Finds what can go. Selected at first: what loses nothing, so neither a session, a
/// memory, nor the settings of a folder that still exists.
pub fn scan(paths: &Paths) -> io::Result<Vec<Item>> {
    let projects = match fs::read_to_string(&paths.settings) {
        Ok(text) => project_keys(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let live = sessions::running(paths);
    let all = sessions::list(paths);
    let in_folder = |folder: &str| -> Vec<Session> {
        all.iter().filter(|s| s.folder == folder).cloned().collect()
    };
    let mut histories: Vec<String> = fs::read_dir(paths.projects())
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    histories.sort();
    // An item, with the history folder `folder` going with it unless `kept` says why not
    let item = |kind, project: Option<String>, folder: &str, kept: Option<String>| {
        let history = paths.projects().join(folder);
        let goes = kept.is_none() && history.is_dir();
        let sessions = if goes { in_folder(folder) } else { Vec::new() };
        // What else of its sessions goes with them
        let refs: Vec<&Session> = sessions.iter().collect();
        let theirs = sessions::footprint(paths, &refs);
        let elsewhere: u64 = theirs
            .files
            .iter()
            .filter(|(path, _)| !path.starts_with(&history))
            .map(|(_, bytes)| bytes)
            .sum();
        let mut item = Item {
            kind,
            running: running_in(&live, project.as_deref(), folder, &in_folder(folder)),
            project,
            folder: folder.to_string(),
            memory: if goes {
                count_files(&history.join("memory"))
            } else {
                0
            },
            prompts: theirs.prompts,
            bytes: if goes {
                sessions::disk_size(&history) + elsewhere
            } else {
                0
            },
            history: goes.then_some(history),
            kept,
            sessions,
            selected: false,
        };
        item.selected = item.harmless() && item.kind != Kind::Unused && item.running == 0;
        item
    };

    let mut out = Vec::new();
    let mut named = HashSet::new();
    for p in &projects {
        let folder = sessions::folder_name(p);
        let mine: Vec<&String> = histories
            .iter()
            .filter(|h| may_be_history_of(h, &folder))
            .collect();
        named.extend(mine.iter().map(|h| h.as_str()));
        match state(Path::new(p)) {
            // Whether it exists can't be told: it is left out
            State::Unknown => {}
            State::Exists => {
                if mine.iter().all(|h| in_folder(h).is_empty()) {
                    out.push(item(Kind::Unused, Some(p.clone()), &folder, None));
                }
            }
            State::Gone => {
                let exact = paths.projects().join(&folder);
                let kept = if !exact.is_dir() {
                    None
                } else {
                    match owner(&folder, &in_folder(&folder)) {
                        Owner::Gone => None,
                        Owner::Exists(dir) => {
                            Some(format!("history kept: {} uses it", tilde(&dir)))
                        }
                        Owner::Unknown => Some("history kept: whose it is can't be told".into()),
                    }
                };
                out.push(item(Kind::Gone, Some(p.clone()), &folder, kept));
            }
        }
    }
    let known: HashSet<&str> = projects.iter().map(String::as_str).collect();
    for folder in histories.iter().filter(|h| !named.contains(h.as_str())) {
        let sessions = in_folder(folder);
        // One of its sessions started in a folder that has an entry: it is that one's
        let entry = sessions
            .iter()
            .any(|s| sessions::read_cwd(&s.path).is_some_and(|cwd| known.contains(cwd.as_str())));
        if !entry && owner(folder, &sessions) == Owner::Gone {
            out.push(item(Kind::Orphan, None, folder, None));
        }
    }
    Ok(out)
}

/// Why an item can't be removed now, though it could when the list was made: what is
/// checked when the list is made, again.
fn changed(paths: &Paths, item: &Item) -> Option<&'static str> {
    let history = paths.projects().join(&item.folder);
    let now: Vec<Session> = sessions::list(paths)
        .into_iter()
        .filter(|s| s.folder == item.folder)
        .collect();
    match item.kind {
        Kind::Gone | Kind::Unused => {
            let want = if item.kind == Kind::Gone {
                State::Gone
            } else {
                State::Exists
            };
            let p = item.project.as_deref().unwrap_or_default();
            if state(Path::new(p)) != want {
                return Some(if want == State::Gone {
                    "its folder is there again"
                } else {
                    "its folder is gone now"
                });
            }
            if item.kind == Kind::Unused && !now.is_empty() {
                return Some("it has sessions now");
            }
        }
        Kind::Orphan => {}
    }
    if item.history.is_some() && item.kind != Kind::Unused {
        let then: HashSet<&str> = item.sessions.iter().map(|s| s.id.as_str()).collect();
        if now.iter().any(|s| !then.contains(s.id.as_str())) {
            return Some("a session was added to its history");
        }
        if history.is_dir() && owner(&item.folder, &now) != Owner::Gone {
            return Some("a folder that uses its history exists now");
        }
    }
    None
}

/// How many running sessions belong to an item: those in its history folder, and those
/// started in its folder, which have no transcript until their first prompt.
fn running_in(
    live: &HashMap<String, Live>,
    project: Option<&str>,
    folder: &str,
    sessions: &[Session],
) -> usize {
    live.iter()
        .filter(|(id, l)| {
            sessions.iter().any(|s| &s.id == *id)
                || l.cwd
                    .as_deref()
                    .is_some_and(|cwd| Some(cwd) == project || sessions::folder_name(cwd) == folder)
        })
        .count()
}

/// The keys of the settings' `projects`, in order.
fn project_keys(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    v["projects"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

fn count_files(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |entries| {
        entries
            .flatten()
            .map(|e| {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    count_files(&e.path())
                } else {
                    1
                }
            })
            .sum()
    })
}

/// What removing items did.
#[derive(Debug, Default)]
pub struct Cleaned {
    /// Entries removed from the settings.
    pub entries: usize,
    /// History folders removed.
    pub folders: usize,
    /// The sessions deleted with them.
    pub deleted: Deleted,
    pub errors: Vec<String>,
}

/// Removes items: their entries in the settings, their sessions with everything of
/// theirs, and their history folders. What changed since the list was made is checked
/// again, and an item with a running session, or one that can't be removed as listed
/// now, is left alone.
///
/// The entries go first, in one rewrite: when the settings can't be rewritten (Claude
/// Code holds them), nothing is removed.
pub fn apply(paths: &Paths, items: &[&Item]) -> Cleaned {
    let mut out = Cleaned::default();
    let live = sessions::running(paths);
    let mut ready = Vec::new();
    for &item in items {
        let name = item
            .project
            .clone()
            .unwrap_or_else(|| paths.projects().join(&item.folder).display().to_string());
        let in_history: Vec<Session> = sessions::list(paths)
            .into_iter()
            .filter(|s| s.folder == item.folder)
            .collect();
        // Again, for sessions started since the list was made
        if running_in(&live, item.project.as_deref(), &item.folder, &in_history) > 0 {
            out.errors
                .push(format!("{name}: a session in it is running, so it stays"));
        } else if let Some(why) = changed(paths, item) {
            out.errors.push(format!("{name}: {why}, so it stays"));
        } else {
            ready.push(item);
        }
    }
    let keys: HashSet<&str> = ready.iter().filter_map(|i| i.project.as_deref()).collect();
    match remove_entries(&paths.settings, &keys) {
        Ok(n) => out.entries = n,
        Err(e) => {
            out.errors
                .push(format!("{}: {e}", paths.settings.display()));
            return out;
        }
    }
    for item in ready {
        let sessions: Vec<&Session> = item.sessions.iter().collect();
        let deleted = sessions::delete(paths, &sessions);
        out.deleted.sessions += deleted.sessions;
        out.deleted.bytes += deleted.bytes;
        out.deleted.prompts += deleted.prompts;
        // Each of its sessions deleted as it should be: none running meanwhile (left
        // alone without an error) and none failing
        let whole = deleted.errors.is_empty() && deleted.sessions == item.sessions.len();
        out.errors.extend(deleted.errors);
        let Some(history) = &item.history else {
            continue;
        };
        if item.kind == Kind::Unused {
            sessions::remove_if_empty(history);
        } else if !whole {
            // Its sessions weren't all deleted as they should be (their prompts stayed):
            // the folder stays with them, to be removed again
        } else if history.exists() {
            let bytes = sessions::disk_size(history);
            match remove_folder(history) {
                Ok(()) => out.deleted.bytes += bytes,
                Err(e) => out.errors.push(format!("{}: {e}", history.display())),
            }
        }
        // Gone now, perhaps already with its last session
        if !history.exists() {
            out.folders += 1;
        }
    }
    out
}

/// Removes a folder with everything in it. On a network folder (NFS) a file deleted
/// while another program still has it open stays a little while as a `.nfs…` file, and
/// the folder can't be removed until it goes: it is tried again for a few seconds.
fn remove_folder(path: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::remove_dir_all(path) {
            Err(e)
                if tries < 10
                    && matches!(
                        e.kind(),
                        io::ErrorKind::ResourceBusy | io::ErrorKind::DirectoryNotEmpty
                    ) =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => return other,
        }
    }
}

/// Removes project entries from the settings file, under Claude Code's lock
/// ([`rewrite::rewrite`]). Running sessions write the file too, so when it changes
/// meanwhile, it is read again.
fn remove_entries(settings: &Path, keys: &HashSet<&str>) -> io::Result<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    let removed = rewrite::rewrite(settings, |bytes| {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| io::Error::other("it isn't UTF-8 text, so it is left as it is"))?;
        let present = project_keys(text)
            .iter()
            .filter(|k| keys.contains(k.as_str()))
            .count();
        if present == 0 {
            return Ok(None);
        }
        let new = remove_projects(text, keys)
            .ok_or_else(|| io::Error::other("its projects aren't where they were expected"))?;
        check_cut(text, &new, keys)?;
        Ok(Some((new.into_bytes(), present)))
    })?;
    Ok(removed.unwrap_or(0))
}

/// Checks that `new`, the settings `old` with entries cut out, says what `old` says
/// without exactly the entries `keys`, before it replaces them.
fn check_cut(old: &str, new: &str, keys: &HashSet<&str>) -> io::Result<()> {
    let mut want: Value = serde_json::from_str(old)?;
    if let Some(projects) = want["projects"].as_object_mut() {
        projects.retain(|k, _| !keys.contains(k.as_str()));
    }
    let left_as_it_is =
        || io::Error::other("cutting the entries out went wrong, so it is left as it is");
    let got: Value = serde_json::from_str(new).map_err(|_| left_as_it_is())?;
    if got != want {
        return Err(left_as_it_is());
    }
    Ok(())
}

/// `text`, a JSON object, without the entries `keys` of its `projects` object, and all
/// else byte for byte as it was. `None` when the text isn't such an object.
pub fn remove_projects(text: &str, keys: &HashSet<&str>) -> Option<String> {
    let b = text.as_bytes();
    let open = skip_ws(b, 0);
    if b.get(open) != Some(&b'{') {
        return None;
    }
    let (_, member) = members(b, open)?
        .into_iter()
        .find(|(key, _)| key == "projects")?;
    let start = skip_ws(b, skip_ws(b, skip_string(b, member.start)?) + 1);
    let end = member.end;
    if b.get(start) != Some(&b'{') {
        return None;
    }
    let entries = members(b, start)?;
    let kept: Vec<&Range<usize>> = entries
        .iter()
        .filter(|(key, _)| !keys.contains(key.as_str()))
        .map(|(_, range)| range)
        .collect();
    if kept.len() == entries.len() {
        return Some(text.to_string());
    }
    // The entries kept, with the layout of the original between and around them
    let object = match (kept.first(), entries.first(), entries.last()) {
        (None, ..) => "{}".to_string(),
        (Some(_), Some((_, first)), Some((_, last))) => {
            let between = entries
                .get(1)
                .map_or(",", |(_, second)| &text[first.end..second.start]);
            let inner: Vec<&str> = kept.iter().map(|r| &text[(*r).clone()]).collect();
            format!(
                "{}{}{}",
                &text[start..first.start],
                inner.join(between),
                &text[last.end..end]
            )
        }
        _ => return None,
    };
    Some(format!("{}{object}{}", &text[..start], &text[end..]))
}

/// The members of the JSON object whose `{` is at `open`: each key, and the range from
/// the key to the end of its value.
fn members(b: &[u8], open: usize) -> Option<Vec<(String, Range<usize>)>> {
    let mut out = Vec::new();
    let mut i = skip_ws(b, open + 1);
    if b.get(i) == Some(&b'}') {
        return Some(out);
    }
    loop {
        if b.get(i) != Some(&b'"') {
            return None;
        }
        let key_end = skip_string(b, i)?;
        let key: String = serde_json::from_slice(&b[i..key_end]).ok()?;
        let colon = skip_ws(b, key_end);
        if b.get(colon) != Some(&b':') {
            return None;
        }
        let value_end = skip_value(b, skip_ws(b, colon + 1))?;
        out.push((key, i..value_end));
        let next = skip_ws(b, value_end);
        match b.get(next)? {
            b',' => i = skip_ws(b, next + 1),
            b'}' => return Some(out),
            _ => return None,
        }
    }
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    i
}

/// The index after the string whose opening quote is at `i`.
fn skip_string(b: &[u8], mut i: usize) -> Option<usize> {
    i += 1;
    loop {
        match b.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
}

/// The index after the JSON value that starts at `i`.
fn skip_value(b: &[u8], i: usize) -> Option<usize> {
    match b.get(i)? {
        b'"' => skip_string(b, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            loop {
                match b.get(j)? {
                    b'"' => {
                        j = skip_string(b, j)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        // A number, true, false or null
        _ => {
            let end = b[i..]
                .iter()
                .position(|c| matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
                .map_or(b.len(), |n| i + n);
            (end > i).then_some(end)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::testing::{A, B, Fake, user};
    use serde_json::json;

    /// Settings as Claude Code writes them (JSON.stringify with 2 spaces), numbers too.
    const SETTINGS: &str = r#"{
  "numStartups": 12,
  "projects": {
    "/gone": {
      "allowedTools": [],
      "lastCost": 0.00007769999999999999
    },
    "/kept": {
      "hasTrustDialogAccepted": true,
      "nested": {"a": "}{\"]"}
    },
    "/also gone": {}
  },
  "after": [1, {"projects": {}}]
}"#;

    fn keys<'a>(k: &[&'a str]) -> HashSet<&'a str> {
        k.iter().copied().collect()
    }

    #[test]
    fn entries_are_cut_out_and_the_rest_is_left_as_it_was() {
        let out = remove_projects(SETTINGS, &keys(&["/gone", "/also gone"])).unwrap();
        assert_eq!(
            out,
            r#"{
  "numStartups": 12,
  "projects": {
    "/kept": {
      "hasTrustDialogAccepted": true,
      "nested": {"a": "}{\"]"}
    }
  },
  "after": [1, {"projects": {}}]
}"#
        );
        // The last one, the first one, all of them, none of them
        let out = remove_projects(SETTINGS, &keys(&["/also gone"])).unwrap();
        assert!(
            out.contains("\"nested\": {\"a\": \"}{\\\"]\"}\n    }\n  },"),
            "{out}"
        );
        let out = remove_projects(SETTINGS, &keys(&["/gone"])).unwrap();
        assert!(out.contains("\"projects\": {\n    \"/kept\": {"), "{out}");
        let out = remove_projects(SETTINGS, &keys(&["/gone", "/kept", "/also gone"])).unwrap();
        assert!(out.contains("\"projects\": {},\n  \"after\""), "{out}");
        assert_eq!(remove_projects(SETTINGS, &keys(&["/x"])).unwrap(), SETTINGS);
        // Still JSON, with only those entries gone
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["projects"], json!({}));
        assert_eq!(v["after"], json!([1, {"projects": {}}]));
        assert_eq!(remove_projects("[]", &keys(&["/x"])), None);
        assert_eq!(remove_projects(r#"{"projects": 1}"#, &keys(&["/x"])), None);
    }

    #[test]
    fn cutting_matches_rewriting_without_the_entries() {
        // serde_json's pretty output has the layout of JSON.stringify with 2 spaces
        let mut v: Value = serde_json::from_str(SETTINGS).unwrap();
        let text = serde_json::to_string_pretty(&v).unwrap();
        v["projects"].as_object_mut().unwrap().remove("/kept");
        let out = remove_projects(&text, &keys(&["/kept"])).unwrap();
        assert_eq!(out, serde_json::to_string_pretty(&v).unwrap());
    }

    #[test]
    fn a_running_session_without_a_transcript_keeps_its_folder() {
        let fake = Fake::new("clean-live");
        let p = &fake.paths;
        let here = fake.root.join("here");
        fs::create_dir_all(&here).unwrap();
        let here = here.to_string_lossy().into_owned();
        let settings = json!({"projects": {&here: {"hasTrustDialogAccepted": true}}});
        fs::write(&p.settings, settings.to_string()).unwrap();
        let scanned = |p: &Paths| {
            let items = scan(p).unwrap();
            assert_eq!(items.len(), 1);
            items.into_iter().next().unwrap()
        };
        // No sessions yet: only the entry would go
        let item = scanned(p);
        assert_eq!((item.kind, item.running), (Kind::Unused, 0));
        // Claude Code started there, with nothing typed yet: no transcript
        let me = std::process::id();
        fake.write(
            &format!("sessions/{me}.json"),
            &json!({"pid": me, "sessionId": A, "cwd": here}).to_string(),
        );
        let item = scanned(p);
        assert_eq!((item.running, item.selected), (1, false));
        // Selected anyway, it stays
        let done = apply(p, &[&item]);
        assert_eq!(done.entries, 0);
        assert!(done.errors[0].ends_with("a session in it is running, so it stays"));
        let text = fs::read_to_string(&p.settings).unwrap();
        assert!(text.contains("hasTrustDialogAccepted"));
    }

    #[test]
    fn scan_finds_what_is_left_behind_and_apply_removes_it() {
        let fake = Fake::new("clean");
        let p = &fake.paths;
        let here = fake.root.join("here");
        fs::create_dir_all(&here).unwrap();
        let here = here.to_string_lossy().into_owned();
        let settings = json!({"projects": {
            "/gone/empty": {}, "/gone/notes": {}, &here: {"hasTrustDialogAccepted": true},
        }, "other": 1});
        fs::write(
            &p.settings,
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p.settings, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // A gone folder with memory, and history no entry points to
        fake.write("projects/-gone-notes/memory/MEMORY.md", "notes");
        fake.session("/old", A, &[user("/old", "hi")]);
        fake.write(&format!("file-history/{A}/f@v1"), "x");
        fake.write(
            "history.jsonl",
            &format!("{}\n", json!({"display": "hi", "sessionId": A})),
        );
        // History of a project whose name was shortened still belongs to it
        fake.session("/x", B, &[user(&here, "mine")]);

        let mut items = scan(p).unwrap();
        let summary: Vec<(Kind, Option<&str>, usize, usize, bool)> = items
            .iter()
            .map(|i| {
                (
                    i.kind,
                    i.project.as_deref(),
                    i.sessions.len(),
                    i.memory,
                    i.selected,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (Kind::Gone, Some("/gone/empty"), 0, 0, true),
                (Kind::Gone, Some("/gone/notes"), 0, 1, false),
                (Kind::Unused, Some(here.as_str()), 0, 0, false),
                (Kind::Orphan, None, 1, 0, false),
            ]
        );

        for i in &mut items {
            i.selected = i.kind != Kind::Unused;
        }
        let chosen: Vec<&Item> = items.iter().filter(|i| i.selected).collect();
        // What the question says goes is what goes
        let bytes: u64 = chosen.iter().map(|i| i.bytes).sum();
        let prompts: usize = chosen.iter().map(|i| i.prompts).sum();
        let done = apply(p, &chosen);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!((done.deleted.bytes, done.deleted.prompts), (bytes, prompts));
        assert_eq!(
            (done.entries, done.folders, done.deleted.sessions),
            (2, 2, 1)
        );
        assert_eq!(done.deleted.prompts, 1);
        let v: Value = serde_json::from_str(&fs::read_to_string(&p.settings).unwrap()).unwrap();
        assert_eq!(v["projects"].as_object().unwrap().len(), 1);
        assert_eq!(v["other"], 1);
        assert!(!p.projects().join("-gone-notes").exists());
        assert!(!p.projects().join("-old").exists());
        assert!(!p.config.join(format!("file-history/{A}")).exists());
        assert!(p.projects().join("-x").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&p.settings).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// A folder under the fake's root, made to exist.
    fn folder(fake: &Fake, rel: &str) -> String {
        let dir = fake.root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    fn settings(p: &Paths, keys: &[&str]) {
        let projects: serde_json::Map<String, Value> = keys
            .iter()
            .map(|k| (k.to_string(), json!({"allowedTools": []})))
            .collect();
        let text = serde_json::to_string_pretty(&json!({"projects": projects})).unwrap();
        fs::write(&p.settings, text).unwrap();
    }

    fn summary(items: &[Item]) -> Vec<(Kind, String, usize, usize, bool, Option<String>)> {
        items
            .iter()
            .map(|i| {
                let name = i.project.clone().unwrap_or_else(|| i.folder.clone());
                let name = name.rsplit('/').next().unwrap().to_string();
                (
                    i.kind,
                    name,
                    i.sessions.len(),
                    i.memory,
                    i.selected,
                    i.kept.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn history_of_a_folder_that_exists_is_never_offered() {
        // As on a real machine after clean mode removed unused entries: the folder exists,
        // its entry is gone, and its history folder holds only memory
        let fake = Fake::new("clean-owned");
        let p = &fake.paths;
        let here = folder(&fake, "work/tool_box");
        let named = sessions::folder_name(&here);
        fake.write(&format!("projects/{named}/memory/MEMORY.md"), "notes");
        // One with sessions too, whose entry is gone
        let other = folder(&fake, "work/other");
        fake.session(&other, A, &[user(&other, "hi")]);
        settings(p, &[]);
        assert_eq!(summary(&scan(p).unwrap()), []);
        // Found from the folder's path: `-` stands for `/`, `_` and `.` alike
        let found = existing_folders(&named).unwrap();
        assert_eq!(found, [PathBuf::from(&here)]);
        let dotted = folder(&fake, "work/.config/my app");
        assert_eq!(
            existing_folders(&sessions::folder_name(&dotted)).unwrap(),
            [PathBuf::from(&dotted)]
        );
        // Once the folder is gone, its history is offered (not selected: it has memory)
        fs::remove_dir(&here).unwrap();
        let items = scan(p).unwrap();
        assert_eq!(
            summary(&items),
            [(Kind::Orphan, named.clone(), 0, 1, false, None)]
        );
    }

    #[test]
    fn folders_that_share_a_history_folder_keep_it() {
        // `my_app` was renamed `my-app`: both map to one history folder
        let fake = Fake::new("clean-shared");
        let p = &fake.paths;
        let new = folder(&fake, "my-app");
        let old = fake.root.join("my_app").to_string_lossy().into_owned();
        assert_eq!(sessions::folder_name(&old), sessions::folder_name(&new));
        fake.session(&new, A, &[user(&old, "old name")]);
        fake.session(&new, B, &[user(&new, "new name")]);
        let shared = sessions::folder_name(&new);
        fake.write(&format!("projects/{shared}/memory/MEMORY.md"), "notes");
        settings(p, &[&old, &new]);
        let items = scan(p).unwrap();
        let kept = format!("history kept: {} uses it", tilde(&new));
        assert_eq!(
            summary(&items),
            [(Kind::Gone, "my_app".into(), 0, 0, true, Some(kept))]
        );
        // Removing it removes the entry only
        let done = apply(p, &[&items[0]]);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(
            (done.entries, done.folders, done.deleted.sessions),
            (1, 0, 0)
        );
        assert_eq!(sessions::list(p).len(), 2);
        assert!(p.projects().join(&shared).join("memory/MEMORY.md").exists());
        assert_eq!(
            project_keys(&fs::read_to_string(&p.settings).unwrap()),
            [new]
        );
    }

    #[test]
    fn what_cant_be_looked_at_is_left_out() {
        use std::os::unix::fs::PermissionsExt;
        let fake = Fake::new("clean-unknown");
        let p = &fake.paths;
        let locked = fake.root.join("locked");
        let inside = folder(&fake, "locked/proj");
        let memory_only = sessions::folder_name(&fake.root.join("locked/notes").to_string_lossy());
        fake.write(&format!("projects/{memory_only}/memory/MEMORY.md"), "notes");
        let gone = fake.root.join("locked/old").to_string_lossy().into_owned();
        fake.session(&gone, A, &[user(&gone, "hi")]);
        settings(p, &[&inside, "relative/path"]);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let items = scan(p);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // Whether the folder, the history folder's folder or the session's folder exists
        // can't be told, and a relative entry has no place: nothing is offered
        assert_eq!(summary(&items.unwrap()), []);
        let _ = inside;
    }

    #[test]
    fn what_changed_since_the_list_was_made_stays() {
        let fake = Fake::new("clean-changed");
        let p = &fake.paths;
        let gone = fake.root.join("gone").to_string_lossy().into_owned();
        let old = fake.root.join("old").to_string_lossy().into_owned();
        fake.session(&old, A, &[user(&old, "hi")]);
        settings(p, &[&gone]);
        let items = scan(p).unwrap();
        assert_eq!(items.len(), 2);
        // A session added to the history folder, and the gone folder made again
        fake.session(&old, B, &[user(&old, "new")]);
        fs::create_dir(&gone).unwrap();
        let done = apply(p, &items.iter().collect::<Vec<_>>());
        let errors = &done.errors;
        assert_eq!(errors.len(), 2, "{errors:?}");
        for why in [
            "its folder is there again",
            "a session was added to its history",
        ] {
            let said = format!("{why}, so it stays");
            assert!(errors.iter().any(|e| e.ends_with(&said)), "{errors:?}");
        }
        assert_eq!((done.entries, done.deleted.sessions), (0, 0));
        assert_eq!(sessions::list(p).len(), 2);
    }

    #[test]
    fn a_held_settings_lock_removes_nothing() {
        let fake = Fake::new("clean-lock");
        let p = &fake.paths;
        let gone = fake.root.join("gone").to_string_lossy().into_owned();
        let old = fake.root.join("old").to_string_lossy().into_owned();
        fake.session(&old, A, &[user(&old, "hi")]);
        settings(p, &[&gone]);
        let before = fs::read_to_string(&p.settings).unwrap();
        let items = scan(p).unwrap();
        let lock = fake.root.join(".claude.json.lock");
        fs::create_dir(&lock).unwrap();
        let done = apply(p, &items.iter().collect::<Vec<_>>());
        assert_eq!(done.errors.len(), 1, "{:?}", done.errors);
        assert!(
            done.errors[0].contains("Claude Code is writing it"),
            "{:?}",
            done.errors
        );
        // Nothing removed, nothing left beside the settings but the lock that was there
        assert_eq!(fs::read_to_string(&p.settings).unwrap(), before);
        assert_eq!(sessions::list(p).len(), 1);
        let mut beside: Vec<String> = fs::read_dir(&fake.root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        beside.sort();
        assert_eq!(beside, [".claude", ".claude.json", ".claude.json.lock"]);
    }

    #[test]
    fn a_cut_that_says_more_than_the_original_is_refused() {
        let k = keys(&["/gone"]);
        let cut = remove_projects(SETTINGS, &k).unwrap();
        assert!(check_cut(SETTINGS, &cut, &k).is_ok());
        // Something else changed, or not valid JSON: refused
        let other = cut.replace("\"numStartups\": 12", "\"numStartups\": 13");
        assert!(check_cut(SETTINGS, &other, &k).is_err());
        assert!(check_cut(SETTINGS, &cut[..cut.len() - 1], &k).is_err());
        assert!(check_cut(SETTINGS, SETTINGS, &k).is_err());
    }
}
