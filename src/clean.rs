//! Clean mode: what Claude Code's records of project folders have left behind.
//!
//! Claude Code adds an entry to its settings file (`~/.claude.json`, `projects`) for every
//! folder it is started in, and keeps the folder's sessions under `projects/`. Moving or
//! deleting folders leaves both behind. Removing an entry only makes Claude Code forget
//! the folder's settings (the trust question, allowed tools, MCP choices); removing a
//! history folder deletes its sessions for good, with everything of theirs, and its
//! `memory/`.
//!
//! The settings file holds much more, and Claude Code formats numbers its own way, so
//! entries are cut out of its text ([`remove_projects`]) rather than the whole file being
//! written anew.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::sessions::{self, Deleted, Live, Paths, Session};

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A project entry whose folder no longer exists.
    Gone,
    /// A project entry for a folder that exists but has no sessions. Only the entry goes:
    /// Claude Code still reads the history folder's memory when started there again.
    Unused,
    /// A history folder that no project entry points to.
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
    /// Its history folder, if there is one.
    pub history: Option<PathBuf>,
    /// The sessions in the history folder.
    pub sessions: Vec<Session>,
    /// How many sessions run in it (then the item can't be removed): those in its history
    /// folder, and any started in its folder that has no transcript yet.
    pub running: usize,
    /// Files in the history folder's `memory/` (Claude's notes about the project).
    pub memory: usize,
    /// Bytes the history folder takes.
    pub bytes: u64,
    pub selected: bool,
}

impl Item {
    /// Removing it loses nothing but settings: it has no sessions and no memory.
    pub fn harmless(&self) -> bool {
        self.sessions.is_empty() && self.memory == 0
    }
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
    let item = |kind, project: Option<String>, folder: &str| {
        let history = paths.projects().join(folder);
        let sessions = in_folder(folder);
        let exists = history.is_dir();
        let mut item = Item {
            kind,
            running: running_in(&live, project.as_deref(), folder, &sessions),
            project,
            folder: folder.to_string(),
            memory: count_files(&history.join("memory")),
            bytes: sessions::disk_size(&history),
            history: exists.then_some(history),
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
        let gone = !Path::new(p).exists();
        if gone {
            out.push(item(Kind::Gone, Some(p.clone()), &folder));
        } else if in_folder(&folder).is_empty() {
            out.push(item(Kind::Unused, Some(p.clone()), &folder));
        }
        named.insert(folder);
    }
    let known: HashSet<&str> = projects.iter().map(String::as_str).collect();
    let mut orphans: Vec<String> = fs::read_dir(paths.projects())
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| !named.contains(name))
                .collect()
        })
        .unwrap_or_default();
    orphans.sort();
    for folder in orphans {
        // Claude Code may shorten a long folder's name: one of its sessions started in a
        // project folder says whose it is
        let owned = in_folder(&folder).iter().any(|s| {
            sessions::read_info(&s.path)
                .cwd
                .is_some_and(|cwd| known.contains(cwd.as_str()))
        });
        if !owned {
            out.push(item(Kind::Orphan, None, &folder));
        }
    }
    Ok(out)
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

/// Removes items: their sessions with everything of theirs, their history folders, and
/// their entries in the settings. Items with a running session are left alone.
pub fn apply(paths: &Paths, items: &[&Item]) -> Cleaned {
    let mut out = Cleaned::default();
    let live = sessions::running(paths);
    let mut keys = HashSet::new();
    for item in items {
        let name = item
            .project
            .clone()
            .or_else(|| item.history.as_ref().map(|h| h.display().to_string()))
            .unwrap_or_default();
        // Again, for sessions started since the list was made
        if running_in(&live, item.project.as_deref(), &item.folder, &item.sessions) > 0 {
            out.errors
                .push(format!("{name}: a session in it is running, so it stays"));
            continue;
        }
        let sessions: Vec<&Session> = item.sessions.iter().collect();
        let deleted = sessions::delete(paths, &sessions);
        out.deleted.sessions += deleted.sessions;
        out.deleted.bytes += deleted.bytes;
        out.deleted.prompts += deleted.prompts;
        out.errors.extend(deleted.errors);
        if let Some(history) = &item.history {
            if item.kind == Kind::Unused {
                // Only if empty
                let _ = fs::remove_dir(history);
            } else if history.exists() {
                let bytes = sessions::disk_size(history);
                match fs::remove_dir_all(history) {
                    Ok(()) => out.deleted.bytes += bytes,
                    Err(e) => out.errors.push(format!("{}: {e}", history.display())),
                }
            }
            // Gone now, perhaps already with its last session
            if !history.exists() {
                out.folders += 1;
            }
        }
        if let Some(p) = &item.project {
            keys.insert(p.as_str());
        }
    }
    match remove_entries(&paths.settings, &keys) {
        Ok(n) => out.entries = n,
        Err(e) => out
            .errors
            .push(format!("{}: {e}", paths.settings.display())),
    }
    out
}

/// Removes project entries from the settings file in one step, keeping its permissions.
/// Running sessions write the file too, so when it changes meanwhile, it is read again.
fn remove_entries(settings: &Path, keys: &HashSet<&str>) -> io::Result<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    for _ in 0..5 {
        let before = fs::metadata(settings)?;
        let text = fs::read_to_string(settings)?;
        let present = project_keys(&text)
            .iter()
            .filter(|k| keys.contains(k.as_str()))
            .count();
        if present == 0 {
            return Ok(0);
        }
        let new = remove_projects(&text, keys)
            .ok_or_else(|| io::Error::other("its projects aren't where they were expected"))?;
        let tmp = settings.with_extension("json.claude-sessions");
        let mut out = File::create(&tmp)?;
        out.set_permissions(before.permissions())?;
        out.write_all(new.as_bytes())?;
        out.sync_all()?;
        drop(out);
        let now = fs::metadata(settings)?;
        if now.len() != before.len() || now.modified().ok() != before.modified().ok() {
            let _ = fs::remove_file(&tmp);
            continue;
        }
        fs::rename(&tmp, settings)?;
        return Ok(present);
    }
    Err(io::Error::other(
        "it kept changing while being rewritten; try again",
    ))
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
        let done = apply(p, &chosen);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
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
}
