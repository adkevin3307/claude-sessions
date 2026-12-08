//! Claude Code's sessions on disk: finding them, reading what the list and the preview
//! show, telling which are running, and renaming and deleting them.
//!
//! A session is a transcript, `<config>/projects/<folder>/<id>.jsonl`, one JSON object per
//! line, where `<folder>` is the working directory the session started in with every
//! character but ASCII letters and digits replaced by `-` ([`folder_name`]). Transcripts
//! grow to tens of megabytes, so the list reads only their first and last lines
//! ([`read_info`]), and the preview reads a whole one in the background
//! ([`read_conversation`]).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use anyhow::{Context, Result};
use memchr::memmem;
use serde_json::Value;

use crate::rewrite;

/// Where Claude Code keeps its data.
#[derive(Clone, Debug)]
pub struct Paths {
    /// `~/.claude`, or `$CLAUDE_CONFIG_DIR` as Claude Code reads it.
    pub config: PathBuf,
    /// The settings file with an entry per project folder: `~/.claude.json` for the
    /// default config folder, `.claude.json` inside any other.
    pub settings: PathBuf,
}

impl Paths {
    pub fn detect() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .context("HOME isn't set")?;
        let default = home.join(".claude");
        let config = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .map_or_else(|| default.clone(), PathBuf::from);
        let settings = if config == default {
            home.join(".claude.json")
        } else {
            config.join(".claude.json")
        };
        Ok(Self { config, settings })
    }

    /// The folders of transcripts, one per working directory.
    pub fn projects(&self) -> PathBuf {
        self.config.join("projects")
    }

    /// The prompt box's ↑ history, across sessions.
    pub fn history(&self) -> PathBuf {
        self.config.join("history.jsonl")
    }
}

/// A session's transcript.
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    /// The folder under `projects/` it is in.
    pub folder: String,
    pub path: PathBuf,
    pub size: u64,
    /// Its last change, in seconds since the epoch.
    pub modified: i64,
    /// What its first and last lines say, once read ([`read_info`]).
    pub info: Option<Info>,
}

impl Session {
    /// Its title: the one it was given, or else Claude Code's, or else its first prompt.
    pub fn title(&self) -> Option<&str> {
        let info = self.info.as_ref()?;
        info.custom_title
            .as_deref()
            .or(info.ai_title.as_deref())
            .or(info.prompt.as_deref())
    }

    /// The folder beside the transcript: subagents' transcripts, large tool results and
    /// `custom-title.json`.
    pub fn side_folder(&self) -> PathBuf {
        self.path.with_extension("")
    }
}

/// What the list shows of a session, from the start and the end of its transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// The working directory it started in.
    pub cwd: Option<String>,
    pub branch: Option<String>,
    /// When it started, in seconds since the epoch.
    pub started: Option<i64>,
    /// Its first prompt, on one line.
    pub prompt: Option<String>,
    /// The title it was given (`/rename`, or `t` here).
    pub custom_title: Option<String>,
    /// The title Claude Code made up for it.
    pub ai_title: Option<String>,
}

/// Every session under `projects/`, newest first.
pub fn list(paths: &Paths) -> Vec<Session> {
    let mut out = Vec::new();
    let Ok(folders) = fs::read_dir(paths.projects()) else {
        return out;
    };
    for folder in folders.flatten() {
        if !folder.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = folder.file_name().to_string_lossy().into_owned();
        let Ok(files) = fs::read_dir(folder.path()) else {
            continue;
        };
        for file in files.flatten() {
            let file_name = file.file_name();
            let Some(id) = file_name.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
                continue;
            };
            let Ok(meta) = file.metadata() else { continue };
            if !is_session_id(id) || !meta.is_file() {
                continue;
            }
            out.push(Session {
                id: id.to_string(),
                folder: name.clone(),
                path: file.path(),
                size: meta.len(),
                modified: seconds(meta.modified()),
                info: None,
            });
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Whether `name` is a session id: a UUID, as Claude Code names transcripts. Other
/// `.jsonl` files in the folders (older versions' subagent transcripts) aren't sessions.
pub fn is_session_id(name: &str) -> bool {
    let groups: Vec<&str> = name.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The folder under `projects/` for sessions started in `dir`, named as Claude Code does:
/// every character but an ASCII letter or digit becomes `-`, twice for one outside the
/// Basic Multilingual Plane (JavaScript counts it as two).
pub fn folder_name(dir: &str) -> String {
    let mut out = String::with_capacity(dir.len());
    for c in dir.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

fn seconds(time: io::Result<SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// How far into a transcript the list looks for its working directory and first prompt
/// (nearly always on the first lines).
const HEAD_MAX: u64 = 4 << 20;
/// How far back from its end the list looks for its titles, first, and at most. Titles
/// are written again and again through a session, so the latest are near the end.
const TAIL: u64 = 256 << 10;
const TAIL_MAX: u64 = 4 << 20;
/// Longest first prompt and title kept for the list, in characters.
const LINE_MAX: usize = 300;

/// Reads what the list shows from the start and the end of a transcript.
pub fn read_info(path: &Path) -> Info {
    let mut info = Info::default();
    let Ok(file) = File::open(path) else {
        return info;
    };
    read_head(&file, &mut info);
    read_tail(&file, &mut info);
    // Claude Code also keeps the title it was given beside the transcript
    if let Some(title) = title_file(&path.with_extension("")) {
        info.custom_title = Some(title);
    }
    info
}

fn read_head(file: &File, info: &mut Info) {
    let user_line = TypeFinder::new("user");
    let mut reader = BufReader::with_capacity(64 << 10, file);
    let mut line = Vec::new();
    let mut read = 0;
    while read < HEAD_MAX && (info.cwd.is_none() || info.prompt.is_none()) {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n as u64,
        }
        let cwd = info.cwd.is_none() && memmem::find(&line, br#""cwd""#).is_some();
        let user = info.prompt.is_none() && user_line.in_line(&line);
        if !cwd && !user {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if cwd && let Some(dir) = v["cwd"].as_str() {
            info.cwd = Some(dir.to_string());
            info.branch = v["gitBranch"]
                .as_str()
                .filter(|b| !b.is_empty())
                .map(str::to_string);
            info.started = v["timestamp"].as_str().and_then(parse_time);
        }
        if user && let Some(p) = prompt(&v) {
            info.prompt = Some(one_line(&p, LINE_MAX));
        }
    }
}

/// The folder a session started in, from the start of its transcript.
pub fn read_cwd(path: &Path) -> Option<String> {
    let mut reader = BufReader::with_capacity(64 << 10, File::open(path).ok()?);
    let mut line = Vec::new();
    let mut read = 0;
    while read < HEAD_MAX {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return None,
            Ok(n) => read += n as u64,
        }
        if memmem::find(&line, br#""cwd""#).is_none() {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&line)
            && let Some(dir) = v["cwd"].as_str()
        {
            return Some(dir.to_string());
        }
    }
    None
}

fn read_tail(mut file: &File, info: &mut Info) {
    let Ok(size) = file.metadata().map(|m| m.len()) else {
        return;
    };
    let (custom, ai) = (TypeFinder::new("custom-title"), TypeFinder::new("ai-title"));
    let mut span = TAIL;
    loop {
        let start = size.saturating_sub(span);
        let mut buf = Vec::new();
        if file.seek(SeekFrom::Start(start)).is_err()
            || file.take(size - start).read_to_end(&mut buf).is_err()
        {
            return;
        }
        // The first line is cut unless it starts the file
        let mut text = buf.as_slice();
        if start > 0 {
            text = memchr::memchr(b'\n', text).map_or(&[][..], |i| &text[i + 1..]);
        }
        for line in text.split(|&b| b == b'\n').rev() {
            if custom.in_line(line)
                && let Some(t) = string_field(line, "customTitle")
            {
                // The title it was given wins over Claude Code's: no need to look further
                info.custom_title = Some(t);
                return;
            }
            if info.ai_title.is_none() && ai.in_line(line) {
                info.ai_title = string_field(line, "aiTitle");
            }
        }
        if start == 0 || span >= TAIL_MAX {
            return;
        }
        span *= 4;
    }
}

/// The string `key` of the JSON object on `line`, on one line, if not blank.
fn string_field(line: &[u8], key: &str) -> Option<String> {
    let v: Value = serde_json::from_slice(line).ok()?;
    let s = v[key].as_str()?.trim();
    (!s.is_empty()).then(|| one_line(s, LINE_MAX))
}

/// The title in a session's `custom-title.json`, which Claude Code writes beside the
/// transcript when a session is renamed.
fn title_file(side: &Path) -> Option<String> {
    string_field(
        &fs::read(side.join("custom-title.json")).ok()?,
        "customTitle",
    )
}

/// A quick look for lines of a type before parsing them: `"type":"<kind>"`, also with a
/// space after the colon (Claude Code writes none).
struct TypeFinder([memmem::Finder<'static>; 2]);

impl TypeFinder {
    fn new(kind: &str) -> Self {
        let finder = |s: String| memmem::Finder::new(s.as_bytes()).into_owned();
        Self([
            finder(format!(r#""type":"{kind}""#)),
            finder(format!(r#""type": "{kind}""#)),
        ])
    }

    fn in_line(&self, line: &[u8]) -> bool {
        self.0.iter().any(|f| f.find(line).is_some())
    }
}

fn parse_time(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.timestamp())
}

/// The text of a prompt typed in the session, if the transcript line `v` holds one: a
/// user message that isn't a tool result, a slash command or its output (`<command-name>`
/// and the like), a note Claude Code added, or a subagent's.
fn prompt(v: &Value) -> Option<String> {
    let flagged = [
        "isMeta",
        "isSidechain",
        "isCompactSummary",
        "isVisibleInTranscriptOnly",
    ];
    if v["type"] != "user" || flagged.iter().any(|k| v[*k] == true) {
        return None;
    }
    let text = match &v["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text.trim();
    let shown = !text.is_empty() && !text.starts_with('<') && !text.starts_with("[Request ");
    shown.then(|| text.to_string())
}

/// `text` on one line, with every run of white space (newlines too) as one space, cut to
/// `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > max * 4 {
            break;
        }
    }
    match out.char_indices().nth(max) {
        Some((i, _)) => out[..i].to_string(),
        None => out,
    }
}

/// A running session, as Claude Code registers it in `sessions/<pid>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Live {
    pub pid: u32,
    /// `busy` or `idle`, as Claude Code reports it.
    pub status: Option<String>,
    /// Its tmux pane, as `session:@window.%pane`.
    pub tmux: Option<String>,
    /// The folder it was started in. Its transcript only exists once a prompt is sent.
    pub cwd: Option<String>,
    /// Registered on another machine sharing this home folder, or in a container: its
    /// pid and tmux pane are that machine's, and whether it still runs can't be told from
    /// here, so it counts as running.
    pub elsewhere: bool,
}

/// The sessions running now, by id.
pub fn running(paths: &Paths) -> HashMap<String, Live> {
    registrations(paths)
        .into_iter()
        .filter(|r| r.alive)
        .map(|r| (r.session, r.live))
        .collect()
}

struct Registration {
    file: PathBuf,
    session: String,
    live: Live,
    alive: bool,
}

fn registrations(paths: &Paths) -> Vec<Registration> {
    let Ok(dir) = fs::read_dir(paths.config.join("sessions")) else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|entry| {
            let file = entry.path();
            if file.extension()? != "json" {
                return None;
            }
            let v: Value = serde_json::from_slice(&fs::read(&file).ok()?).ok()?;
            let pid = u32::try_from(v["pid"].as_u64()?).ok()?;
            let start = match &v["procStart"] {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            let text = |key: &str| {
                v[key]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let elsewhere = text("pidDomain")
                .zip(our_domain())
                .is_some_and(|(theirs, ours)| theirs != ours);
            Some(Registration {
                session: v["sessionId"].as_str()?.to_string(),
                alive: elsewhere || alive(pid, start.as_deref()),
                live: Live {
                    pid,
                    status: text("status"),
                    tmux: text("tmux"),
                    cwd: text("cwd"),
                    elsewhere,
                },
                file,
            })
        })
        .collect()
}

/// Where this program's pids are, as Claude Code writes it in a registration's
/// `pidDomain`: `linux:<machine id>:pid:[<pid namespace>]`. A registration from another
/// machine (a home folder shared over the network) or container has another one.
fn our_domain() -> Option<&'static str> {
    static DOMAIN: OnceLock<Option<String>> = OnceLock::new();
    DOMAIN
        .get_or_init(|| {
            let machine = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
                .iter()
                .find_map(|p| fs::read_to_string(p).ok())?;
            let namespace = fs::read_link("/proc/self/ns/pid").ok()?;
            Some(format!(
                "linux:{}:{}",
                machine.trim(),
                namespace.to_string_lossy()
            ))
        })
        .as_deref()
}

/// Whether process `pid` exists and, where the system tells when it started (Linux), is
/// still the one that registered: pids get reused.
fn alive(pid: u32, start: Option<&str>) -> bool {
    let Ok(pid_t) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid_t <= 0 {
        return false;
    }
    // Signal 0 only checks; EPERM means it exists but isn't ours to signal
    let exists = unsafe { libc::kill(pid_t, 0) } == 0
        || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !exists {
        return false;
    }
    match (start, fs::read_to_string(format!("/proc/{pid}/stat"))) {
        (Some(start), Ok(stat)) => proc_start(&stat) == Some(start),
        _ => true,
    }
}

/// The start time in `/proc/<pid>/stat`: field 22, counting from the pid, after the
/// command in parentheses (which may hold spaces).
fn proc_start(stat: &str) -> Option<&str> {
    stat.get(stat.rfind(')')? + 2..)?.split(' ').nth(19)
}

/// One turn of a conversation, as the preview shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Turn {
    /// A prompt typed in the session.
    Prompt(String),
    /// What Claude wrote back, up to the next prompt (without its tool calls).
    Reply(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    pub turns: Vec<Turn>,
    /// How many prompts were typed.
    pub prompts: usize,
}

/// The prompts and Claude's replies in a transcript: what was said, without tool calls
/// and their results. Gives up (`None`) when `cancelled` says the preview moved on.
pub fn read_conversation(path: &Path, cancelled: impl Fn() -> bool) -> Option<Conversation> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(path).ok()?);
    let [user_line, tool_result, assistant, text_block] =
        ["user", "tool_result", "assistant", "text"].map(TypeFinder::new);
    let mut conv = Conversation::default();
    let mut line = Vec::new();
    for n in 0u32.. {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return None,
        }
        if n % 256 == 0 && cancelled() {
            return None;
        }
        // Most lines are tool calls and results, often large: skip them unparsed
        let user = user_line.in_line(&line) && !tool_result.in_line(&line);
        let reply = assistant.in_line(&line) && text_block.in_line(&line);
        if !user && !reply {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(p) = prompt(&v) {
            conv.prompts += 1;
            conv.turns.push(Turn::Prompt(p));
        } else if v["type"] == "assistant" && v["isSidechain"] != true {
            let text = v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if text.is_empty() {
                continue;
            }
            match conv.turns.last_mut() {
                Some(Turn::Reply(r)) => {
                    r.push_str("\n\n");
                    r.push_str(&text);
                }
                _ => conv.turns.push(Turn::Reply(text)),
            }
        }
    }
    Some(conv)
}

/// Everything of the sessions' that deleting them removes for good.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    /// Files and folders, with their sizes: each transcript and its side folder, file
    /// history (`/rewind`), saved environment, tasks, to-do lists and debug logs, and
    /// registrations left by a process that is gone.
    pub files: Vec<(PathBuf, u64)>,
    /// Their prompts in `history.jsonl`, the prompt box's ↑ history.
    pub prompts: usize,
}

impl Footprint {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|(_, n)| n).sum()
    }
}

pub fn footprint(paths: &Paths, sessions: &[&Session]) -> Footprint {
    let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    let mut files: Vec<PathBuf> = sessions.iter().flat_map(|s| related(paths, s)).collect();
    files.extend(stale_registrations(paths, &ids));
    let prompts = fs::read(paths.history())
        .map(|text| split_history(&text, &ids).1)
        .unwrap_or(0);
    Footprint {
        files: files
            .into_iter()
            .map(|p| {
                let n = disk_size(&p);
                (p, n)
            })
            .collect(),
        prompts,
    }
}

/// A session's own files and folders that exist, besides its lines in `history.jsonl`.
fn related(paths: &Paths, s: &Session) -> Vec<PathBuf> {
    let c = &paths.config;
    let mut out = vec![
        s.path.clone(),
        s.side_folder(),
        c.join("file-history").join(&s.id),
        c.join("session-env").join(&s.id),
        c.join("tasks").join(&s.id),
    ];
    // To-do lists (`<id>-agent-<id>.json`) and debug logs are named after it
    for dir in ["todos", "debug"] {
        if let Ok(entries) = fs::read_dir(c.join(dir)) {
            out.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&s.id))
                    .map(|e| e.path()),
            );
        }
    }
    out.retain(|p| p.symlink_metadata().is_ok());
    out
}

/// Registrations of the sessions `ids` by processes that are gone: `<pid>.json` and the
/// `<pid>.*.key` files beside it.
fn stale_registrations(paths: &Paths, ids: &HashSet<&str>) -> Vec<PathBuf> {
    let dir = paths.config.join("sessions");
    let mut out = Vec::new();
    for r in registrations(paths) {
        if r.alive || !ids.contains(r.session.as_str()) {
            continue;
        }
        let prefix = format!("{}.", r.live.pid);
        if let Ok(entries) = fs::read_dir(&dir) {
            out.extend(
                entries
                    .flatten()
                    .filter(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        name.starts_with(&prefix) && name.ends_with(".key")
                    })
                    .map(|e| e.path()),
            );
        }
        out.push(r.file);
    }
    out
}

/// Bytes a file or folder takes, folders counted whole (symbolic links not followed).
pub fn disk_size(path: &Path) -> u64 {
    let Ok(meta) = path.symlink_metadata() else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map_or(0, |entries| {
        entries.flatten().map(|e| disk_size(&e.path())).sum()
    })
}

/// What deleting sessions removed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Deleted {
    pub sessions: usize,
    pub bytes: u64,
    pub prompts: usize,
    pub errors: Vec<String>,
}

/// Deletes sessions for good, with everything of theirs ([`Footprint`]). Running
/// sessions are left alone: their process would only write them again.
///
/// Their prompts go first: when `history.jsonl` can't be rewritten (Claude Code holds
/// it), nothing is deleted. Their transcripts go last, so a failure on the way leaves
/// a session listed, to be deleted again.
pub fn delete(paths: &Paths, sessions: &[&Session]) -> Deleted {
    let live = running(paths);
    let doomed: Vec<&Session> = sessions
        .iter()
        .copied()
        .filter(|s| !live.contains_key(&s.id))
        .collect();
    let ids: HashSet<&str> = doomed.iter().map(|s| s.id.as_str()).collect();
    let transcripts: HashSet<&Path> = doomed.iter().map(|s| s.path.as_path()).collect();
    let mut out = Deleted::default();
    let failed = |path: &Path, e: io::Error| format!("{}: {e}", path.display());
    match drop_history(&paths.history(), &ids) {
        Ok(n) => out.prompts = n,
        Err(e) => {
            out.errors.push(failed(&paths.history(), e));
            return out;
        }
    }
    for (path, size) in footprint(paths, &doomed).files {
        if transcripts.contains(path.as_path()) {
            continue;
        }
        match remove(&path) {
            Ok(()) => out.bytes += size,
            Err(e) => out.errors.push(failed(&path, e)),
        }
    }
    for s in &doomed {
        let size = disk_size(&s.path);
        match remove(&s.path) {
            Ok(()) => {
                out.sessions += 1;
                out.bytes += size;
            }
            Err(e) => out.errors.push(failed(&s.path, e)),
        }
        // A project folder left empty goes too (one with memory stays)
        remove_if_empty(&paths.projects().join(&s.folder));
    }
    out
}

/// Removes a folder if it is empty. On a network folder (NFS) a file deleted while
/// still open, even just closed, stays a moment as a `.nfs…` file that goes by itself:
/// while nothing else is left, it is waited for, a few seconds at most.
pub fn remove_if_empty(path: &Path) {
    for _ in 0..10 {
        if fs::remove_dir(path).is_ok() {
            return;
        }
        let only_nfs = fs::read_dir(path).is_ok_and(|entries| {
            entries
                .flatten()
                .all(|e| e.file_name().to_string_lossy().starts_with(".nfs"))
        });
        if !only_nfs {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// Removes a file, or a folder with everything in it (a link, not what it points to).
/// Something already gone, removed by another program meanwhile, is as good as removed.
fn remove(path: &Path) -> io::Result<()> {
    let removed = match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The lines of `history.jsonl` to keep, and how many are prompts of the sessions `ids`.
fn split_history<'a>(text: &'a [u8], ids: &HashSet<&str>) -> (Vec<&'a [u8]>, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0;
    for line in text.split_inclusive(|&b| b == b'\n') {
        let theirs = ids
            .iter()
            .any(|id| memmem::find(line, id.as_bytes()).is_some())
            && serde_json::from_slice::<Value>(line)
                .ok()
                .and_then(|v| v["sessionId"].as_str().map(|s| ids.contains(s)))
                .unwrap_or(false);
        if theirs {
            dropped += 1;
        } else {
            kept.push(line);
        }
    }
    (kept, dropped)
}

/// Removes the sessions' prompts from `history.jsonl`, under Claude Code's lock
/// ([`rewrite::rewrite`]). Running sessions append to it, so when it changes meanwhile,
/// it is read again.
fn drop_history(path: &Path, ids: &HashSet<&str>) -> io::Result<usize> {
    let none = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    // Nothing of theirs in it: it isn't touched, nor its lock taken
    match fs::read(path) {
        Ok(text) if split_history(&text, ids).1 > 0 => {}
        Err(e) if !none(&e) => return Err(e),
        _ => return Ok(0),
    }
    let dropped = rewrite::rewrite(path, |text| {
        let (kept, dropped) = split_history(text, ids);
        Ok((dropped > 0).then(|| (kept.concat(), dropped)))
    });
    match dropped {
        Ok(n) => Ok(n.unwrap_or(0)),
        Err(e) if none(&e) => Ok(0),
        Err(e) => Err(e),
    }
}

/// Gives a session a title the way `/rename` does: in `custom-title.json` beside the
/// transcript, and as `custom-title` and `agent-name` lines at its end. The transcript
/// keeps its modification time, so the session keeps its place in the list.
///
/// A running session is left alone (checked again here): it is renamed with `/rename`
/// in it, and it writes its transcript itself.
pub fn set_title(paths: &Paths, s: &Session, title: &str) -> io::Result<()> {
    if running(paths).contains_key(&s.id) {
        return Err(io::Error::other(
            "it is running: rename it with /rename in it",
        ));
    }
    let quoted = serde_json::to_string(title)?;
    let id = serde_json::to_string(&s.id)?;
    let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    // The transcript first: one deleted meanwhile gets nothing written beside it
    let mut file = OpenOptions::new().read(true).append(true).open(&s.path)?;
    let modified = file.metadata()?.modified()?;
    let side = s.side_folder();
    fs::create_dir_all(&side)?;
    fs::write(
        side.join("custom-title.json"),
        format!(r#"{{"customTitle":{quoted},"by":"user","at":"{at}"}}"#),
    )?;
    let mut lines = String::new();
    // Start on a line of its own, whatever the transcript ends with
    if file.metadata()?.len() > 0 {
        let mut last = [0];
        (&file).seek(SeekFrom::End(-1))?;
        (&file).read_exact(&mut last)?;
        if last[0] != b'\n' {
            lines.push('\n');
        }
    }
    lines.push_str(&format!(
        "{{\"type\":\"custom-title\",\"customTitle\":{quoted},\"sessionId\":{id}}}\n"
    ));
    lines.push_str(&format!(
        "{{\"type\":\"agent-name\",\"agentName\":{quoted},\"sessionId\":{id}}}\n"
    ));
    file.write_all(lines.as_bytes())?;
    file.set_modified(modified)
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// A Claude Code config folder for tests, in a fresh scratch folder.
    pub struct Fake {
        pub root: PathBuf,
        pub paths: Paths,
    }

    impl Fake {
        pub fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "claude-sessions-test-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            let config = root.join(".claude");
            fs::create_dir_all(config.join("projects")).unwrap();
            let paths = Paths {
                settings: root.join(".claude.json"),
                config,
            };
            Self { root, paths }
        }

        /// Writes a transcript of `lines` for a session started in `dir`.
        pub fn session(&self, dir: &str, id: &str, lines: &[Value]) -> PathBuf {
            let folder = self.paths.projects().join(folder_name(dir));
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join(format!("{id}.jsonl"));
            let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
            fs::write(&path, text).unwrap();
            path
        }

        pub fn write(&self, rel: &str, text: &str) -> PathBuf {
            let path = self.paths.config.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A prompt typed in a session started in `cwd`.
    pub fn user(cwd: &str, text: &str) -> Value {
        serde_json::json!({
            "type": "user", "cwd": cwd, "gitBranch": "main", "sessionId": "x",
            "timestamp": "2026-12-01T10:00:00.000Z",
            "message": {"role": "user", "content": text},
        })
    }

    pub fn reply(text: &str) -> Value {
        serde_json::json!({
            "type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
        })
    }

    pub const A: &str = "0f1766b5-9ebf-4f40-8f6d-211d37d90243";
    pub const B: &str = "8e31a259-1111-4222-8333-444455556666";
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_sessions_newest_first_and_reads_their_start_and_end() {
        let fake = Fake::new("list");
        let old = fake.session(
            "/work/old",
            B,
            &[
                json!({"type": "session-owner", "sessionId": B}),
                // Not prompts: a slash command, a note Claude Code added, a tool result
                user("/work/old", "<command-name>/clear</command-name>"),
                json!({"type": "user", "isMeta": true, "message": {"content": "Caveat"}}),
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}}),
                user("/work/old", "  fix the\n  build  "),
                json!({"type": "ai-title", "aiTitle": "Build fix", "sessionId": B}),
            ],
        );
        fake.session(
            "/work/new",
            A,
            &[
                user("/work/new", "hello"),
                reply("hi"),
                json!({"type": "custom-title", "customTitle": "first", "sessionId": A}),
                json!({"type": "ai-title", "aiTitle": "Greeting", "sessionId": A}),
                json!({"type": "custom-title", "customTitle": "second", "sessionId": A}),
            ],
        );
        // Not sessions: a subagent transcript of an older version, a side folder
        fake.write("projects/-work-new/agent-1234.jsonl", "{}\n");
        fs::create_dir_all(fake.paths.projects().join("-work-new").join(A)).unwrap();
        let t = SystemTime::now() - std::time::Duration::from_secs(3600);
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(t)
            .unwrap();

        let list = list(&fake.paths);
        let ids: Vec<&str> = list.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, [A, B]);
        assert_eq!(list[0].folder, "-work-new");

        let info = read_info(&list[0].path);
        assert_eq!(info.cwd.as_deref(), Some("/work/new"));
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.prompt.as_deref(), Some("hello"));
        // The latest title it was given
        assert_eq!(info.custom_title.as_deref(), Some("second"));
        let info = read_info(&list[1].path);
        assert_eq!(info.prompt.as_deref(), Some("fix the build"));
        assert_eq!(info.ai_title.as_deref(), Some("Build fix"));
        assert_eq!(info.started, parse_time("2026-12-01T10:00:00Z"));

        // custom-title.json beside the transcript wins
        fake.write(
            "projects/-work-old/8e31a259-1111-4222-8333-444455556666/custom-title.json",
            r#"{"customTitle":"named","by":"user","at":"2026-12-01T10:00:00.000Z"}"#,
        );
        let mut s = list[1].clone();
        s.info = Some(read_info(&s.path));
        assert_eq!(s.title(), Some("named"));
    }

    #[test]
    fn json_with_spaces_after_colons_reads_the_same() {
        let fake = Fake::new("spaces");
        let folder = fake.paths.projects().join("-w");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{A}.jsonl"));
        let lines = [
            r#"{"type": "user", "cwd": "/w", "message": {"content": "spaced"}}"#,
            r#"{"type": "assistant", "message": {"content": [{"type": "text", "text": "ok"}]}}"#,
            r#"{"type": "ai-title", "aiTitle": "Spaced", "sessionId": "x"}"#,
        ];
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        let info = read_info(&path);
        assert_eq!(
            (info.prompt.as_deref(), info.ai_title.as_deref()),
            (Some("spaced"), Some("Spaced"))
        );
        let conv = read_conversation(&path, || false).unwrap();
        assert_eq!(
            conv.turns,
            [Turn::Prompt("spaced".into()), Turn::Reply("ok".into())]
        );
    }

    #[test]
    fn titles_far_from_the_end_are_found() {
        let fake = Fake::new("tail");
        let mut lines = vec![
            user("/w", "start"),
            json!({"type": "ai-title", "aiTitle": "Early", "sessionId": A}),
        ];
        // More than the first tail read after the title
        let filler = "x".repeat(1000);
        lines.extend((0..400).map(|_| reply(&filler)));
        let path = fake.session("/w", A, &lines);
        assert_eq!(read_info(&path).ai_title.as_deref(), Some("Early"));
    }

    #[test]
    fn folder_names_and_ids() {
        assert_eq!(
            folder_name("/home/me/Projects/shello_script"),
            "-home-me-Projects-shello-script"
        );
        // One dash per UTF-16 unit, as Claude Code (JavaScript) counts
        assert_eq!(folder_name("/a/é/😀"), "-a-----");
        assert!(is_session_id(A));
        assert!(!is_session_id("agent-1234") && !is_session_id(&A[1..]));
        assert_eq!(one_line(" a\n\tb  c ", 3), "a b");
    }

    #[test]
    fn running_sessions_are_registered_by_live_processes() {
        let fake = Fake::new("live");
        let me = std::process::id();
        let start = fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| proc_start(&s).map(str::to_string));
        fake.write(
            &format!("sessions/{me}.json"),
            &json!({"pid": me, "sessionId": A, "status": "busy", "tmux": "main:@1.%2",
                "procStart": start})
            .to_string(),
        );
        // A process that is gone, and (where /proc tells) one with a reused pid
        fake.write(
            "sessions/2147483647.json",
            &json!({"pid": 2147483647u32, "sessionId": B}).to_string(),
        );
        if start.is_some() {
            fake.write(
                "sessions/1.json",
                &json!({"pid": me, "sessionId": "c", "procStart": "1"}).to_string(),
            );
        }
        let live = running(&fake.paths);
        assert_eq!(live.keys().collect::<Vec<_>>(), [A]);
        assert_eq!(live[A].status.as_deref(), Some("busy"));
        assert_eq!(live[A].tmux.as_deref(), Some("main:@1.%2"));
        let stat = "12 (a b) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 99 x";
        assert_eq!(proc_start(stat), Some("99"));
    }

    #[test]
    fn conversation_keeps_prompts_and_replies() {
        let fake = Fake::new("conv");
        let path = fake.session(
            "/w",
            A,
            &[
                user("/w", "first"),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "thinking", "thinking": "hmm"},
                    {"type": "text", "text": "one"}]}}),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "name": "Bash", "input": {}}]}}),
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "t", "content": "out"}]}}),
                reply("two"),
                json!({"type": "assistant", "isSidechain": true, "message": {"content": [
                    {"type": "text", "text": "subagent"}]}}),
                user("/w", "second"),
            ],
        );
        let conv = read_conversation(&path, || false).unwrap();
        assert_eq!(
            conv.turns,
            [
                Turn::Prompt("first".into()),
                Turn::Reply("one\n\ntwo".into()),
                Turn::Prompt("second".into()),
            ]
        );
        assert_eq!(conv.prompts, 2);
        assert_eq!(read_conversation(&path, || true), None);
    }

    #[test]
    fn delete_removes_everything_of_the_session_but_not_others() {
        let fake = Fake::new("delete");
        let p = &fake.paths;
        let path = fake.session("/w", A, &[user("/w", "bye")]);
        fake.session("/w", B, &[user("/w", "stay")]);
        fake.write(&format!("projects/-w/{A}/subagents/agent-1.jsonl"), "{}");
        fake.write(&format!("file-history/{A}/abc@v1"), "old");
        fake.write(&format!("session-env/{A}/env"), "");
        fake.write(&format!("todos/{A}-agent-{A}.json"), "[]");
        fake.write(&format!("todos/{B}-agent-{B}.json"), "[]");
        fake.write(&format!("debug/{A}.txt"), "log");
        fake.write(
            "sessions/2147483647.json",
            &json!({"pid": 2147483647u32, "sessionId": A}).to_string(),
        );
        fake.write("sessions/2147483647.abc.key", "k");
        let history = format!(
            "{}\n{}\n{}\n",
            json!({"display": "bye", "sessionId": A}),
            json!({"display": "stay", "sessionId": B}),
            json!({"display": "bye again", "sessionId": A}),
        );
        let hist = fake.write("history.jsonl", &history);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hist, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let sessions = list(p);
        let a = sessions.iter().find(|s| s.id == A).unwrap();
        let fp = footprint(p, &[a]);
        assert_eq!(fp.prompts, 2);
        // Transcript, side folder, file history, environment, to-do list, debug log, and
        // the registration with its key
        assert_eq!(fp.files.len(), 8, "{:?}", fp.files);
        assert!(fp.bytes() > 0);

        let done = delete(p, &[a]);
        assert_eq!((done.sessions, done.prompts), (1, 2));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.bytes, fp.bytes());
        for (f, _) in &fp.files {
            assert!(f.symlink_metadata().is_err(), "{} is left", f.display());
        }
        assert!(!path.exists());
        // The other session and its things stay
        let left: Vec<String> = list(p).into_iter().map(|s| s.id).collect();
        assert_eq!(left, [B]);
        assert!(p.config.join(format!("todos/{B}-agent-{B}.json")).exists());
        let history = fs::read_to_string(&hist).unwrap();
        assert_eq!(
            history,
            format!("{}\n", json!({"display": "stay", "sessionId": B}))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&hist).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn delete_leaves_running_sessions_and_empty_folders_go() {
        let fake = Fake::new("delete-running");
        let p = &fake.paths;
        fake.session("/run", A, &[user("/run", "busy")]);
        fake.session("/gone", B, &[user("/gone", "bye")]);
        let me = std::process::id();
        fake.write(
            &format!("sessions/{me}.json"),
            &json!({"pid": me, "sessionId": A}).to_string(),
        );
        let sessions = list(p);
        let all: Vec<&Session> = sessions.iter().collect();
        let done = delete(p, &all);
        assert_eq!(done.sessions, 1);
        let left: Vec<String> = list(p).into_iter().map(|s| s.id).collect();
        assert_eq!(left, [A]);
        assert!(!p.projects().join("-gone").exists());
        assert!(p.config.join(format!("sessions/{me}.json")).exists());
    }

    #[test]
    fn set_title_writes_what_rename_writes_and_keeps_the_time() {
        let fake = Fake::new("title");
        let path = fake.session("/w", A, &[user("/w", "hi")]);
        // A transcript cut without its last newline
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(br#"{"type":"mode"}"#).unwrap();
        drop(f);
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(t)
            .unwrap();
        let mut s = list(&fake.paths).remove(0);

        set_title(&fake.paths, &s, "Named \"one\"").unwrap();
        s.info = Some(read_info(&s.path));
        assert_eq!(s.title(), Some("Named \"one\""));
        let text = fs::read_to_string(&path).unwrap();
        let last: Vec<&str> = text.lines().rev().take(2).collect();
        assert_eq!(
            last[1],
            format!(r#"{{"type":"custom-title","customTitle":"Named \"one\"","sessionId":"{A}"}}"#)
        );
        assert!(last[0].starts_with(r#"{"type":"agent-name","agentName":"Named \"one\"""#));
        assert!(text.contains("{\"type\":\"mode\"}\n{\"type\":\"custom-title\""));
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), t);
        let json = fs::read_to_string(s.side_folder().join("custom-title.json")).unwrap();
        assert!(json.starts_with(r#"{"customTitle":"Named \"one\"","by":"user","at":"20"#));
        // Deleted meanwhile: nothing is written beside it
        fs::remove_dir_all(s.side_folder()).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(set_title(&fake.paths, &s, "late").is_err());
        assert!(!s.side_folder().exists() && !path.exists());
    }

    #[test]
    fn a_held_history_lock_deletes_nothing() {
        let fake = Fake::new("delete-lock");
        let p = &fake.paths;
        let path = fake.session("/w", A, &[user("/w", "bye")]);
        fake.write(&format!("file-history/{A}/abc@v1"), "old");
        let history = format!("{}\n", json!({"display": "bye", "sessionId": A}));
        fake.write("history.jsonl", &history);
        fs::create_dir(p.config.join("history.jsonl.lock")).unwrap();
        let sessions = list(p);
        let done = delete(p, &[&sessions[0]]);
        assert_eq!((done.sessions, done.bytes, done.prompts), (0, 0, 0));
        assert!(
            done.errors[0].contains("Claude Code is writing it"),
            "{:?}",
            done.errors
        );
        assert!(path.exists() && p.config.join(format!("file-history/{A}")).exists());
        assert_eq!(fs::read_to_string(p.history()).unwrap(), history);
        // With nothing of theirs in it, history.jsonl isn't touched, nor its lock needed
        fake.write("history.jsonl", "");
        let done = delete(p, &[&sessions[0]]);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.sessions, 1);
    }

    #[test]
    fn sessions_registered_elsewhere_count_as_running() {
        let Some(ours) = our_domain() else {
            return;
        };
        let fake = Fake::new("elsewhere");
        let p = &fake.paths;
        fake.session("/w", A, &[user("/w", "here")]);
        fake.session("/w", B, &[user("/w", "there")]);
        // Our own pid, from another machine: not ours to judge
        let me = std::process::id();
        fake.write(
            &format!("sessions/{me}.json"),
            &json!({"pid": me, "sessionId": A, "pidDomain": ours}).to_string(),
        );
        fake.write(
            "sessions/2147483647.json",
            &json!({"pid": 2147483647u32, "sessionId": B, "tmux": "main:@1.%2",
                "pidDomain": "linux:0123456789abcdef0123456789abcdef:pid:[4026531836]"})
            .to_string(),
        );
        let live = running(p);
        assert!(!live[A].elsewhere);
        assert!(live[B].elsewhere, "a process that would be gone here");
        // Neither deleted, and the other machine's registration isn't taken for stale
        let sessions = list(p);
        let all: Vec<&Session> = sessions.iter().collect();
        assert_eq!(delete(p, &all).sessions, 0);
        assert!(p.config.join("sessions/2147483647.json").exists());
        assert!(set_title(p, &sessions[0], "x").is_err());
    }
}
