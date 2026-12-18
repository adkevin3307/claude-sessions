//! Application state and key/mouse handling.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::text::Line;
use serde_json::Value;

use crate::clean::{self, Item};
use crate::input::{LineEditor, push_history};
use crate::matcher::Matcher;
use crate::selection::{Pane, PaneLayout, Selection};
use crate::sessions::{self, Conversation, Footprint, Info, Live, Paths, Session};

/// How often the running sessions are checked again.
const LIVE_EVERY: Duration = Duration::from_secs(2);
/// Conversations kept, so the preview shows them again at once.
const KEEP: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    List,
    Preview,
}

pub enum Mode {
    Normal,
    /// The search box is open; what is typed is in `App::editor`.
    Search,
    /// The filter box (`&`) is open; what is typed is in `App::editor`.
    Filter,
    /// The title box (`t`): the selected session's new title, in `App::editor`.
    Title,
    /// The first new-session box (`c`): the folder to start it in, in `App::editor`.
    NewFolder,
    /// The second new-session box: its name, if any, in `App::editor`; it starts in `dir`.
    NewName {
        dir: PathBuf,
    },
    /// Deleting waits for `y`.
    Delete {
        sessions: Vec<String>,
        footprint: Footprint,
        /// Running sessions left out.
        running: usize,
    },
    /// Clean mode (`C`): what can go, the item under the cursor, and whether removing
    /// the selected items waits for `y`.
    Clean {
        items: Vec<Item>,
        cursor: usize,
        confirm: bool,
    },
}

/// A row of the session list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    /// A folder's heading (an index in `App::groups`): it only labels the sessions below
    /// it, and can't be selected.
    Folder(usize),
    /// A session (an index in `App::sessions`).
    Session(usize),
    /// The blank row between two folders.
    Gap,
}

/// The sessions of one working directory.
pub struct Group {
    /// The folder under `projects/` they are in.
    pub folder: String,
    /// The working directory, from the settings or a session, once known.
    pub dir: Option<String>,
    /// Its sessions, newest first.
    pub sessions: Vec<usize>,
}

/// `claude` to run once the UI has closed.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub dir: PathBuf,
    pub args: Vec<String>,
}

/// The preview's conversation, read in the background.
#[derive(Default)]
pub struct Preview {
    /// The session it shows.
    pub id: Option<String>,
    pub conversation: Option<Arc<Conversation>>,
    loading: Option<Receiver<Option<Conversation>>>,
    /// The latest read asked for; an older one gives up.
    generation: Arc<AtomicU64>,
    /// Conversations read lately: session id, its modification time, the conversation.
    kept: VecDeque<(String, i64, Arc<Conversation>)>,
    pub scroll: usize,
    /// Rows the preview had, how many showed, and how wide they were, when it was last
    /// drawn.
    pub rows: usize,
    pub page: usize,
    pub width: u16,
    /// The conversation's rows as last drawn: for a session id, a width, and whether it
    /// had been read.
    pub wrapped: Option<(String, u16, bool, Vec<Line<'static>>)>,
}

impl Preview {
    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }
}

/// What the search box restores on cancel.
struct SearchOrigin {
    selected: usize,
    offset: usize,
    focus: Focus,
    search: Option<Matcher>,
    matches: Vec<usize>,
    hidden: bool,
    /// For the preview or clean mode's list: its search, and where it was (the preview's
    /// scroll, or the item under the cursor).
    pane_search: Option<PaneSearch>,
    pane_at: usize,
}

/// What a search searches: the session list, the preview, or clean mode's items.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchIn {
    List,
    Preview,
    Clean,
}

/// A search in the preview or in clean mode's list (`/` while it has focus): the
/// pattern, the rows that match it, and the current one.
#[derive(Clone)]
pub struct PaneSearch {
    pub matcher: Matcher,
    /// The rows that match, in order.
    pub rows: Vec<usize>,
    /// The current match: an index in `rows`.
    pub current: Option<usize>,
    /// `esc` hid the highlights; `n`/`N` show them again.
    pub hidden: bool,
    /// What `rows` were found in: once it shows something else, they are found again.
    key: String,
    /// The preview's: the matches in its conversation (rows of it), found again only when
    /// the conversation changes (not its details: a running session's change often), and
    /// the row the conversation starts at.
    conversation: Option<(String, Vec<usize>)>,
    offset: usize,
}

/// Where `n`/`N` go in the preview or in clean mode's list.
#[derive(Clone, Copy)]
enum PaneJump {
    /// The first match from where it was when the search box opened (a new search).
    First,
    Next,
    Prev,
}

/// The rows of `text` that `matcher` matches.
fn matching_rows(matcher: &Matcher, text: &[String]) -> Vec<usize> {
    text.iter()
        .enumerate()
        .filter(|(_, t)| matcher.is_match(t))
        .map(|(i, _)| i)
        .collect()
}

/// The text of a line, without its styles.
fn plain(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

pub struct App {
    pub paths: Paths,
    pub sessions: Vec<Session>,
    index: HashMap<String, usize>,
    pub groups: Vec<Group>,
    /// The rows shown: each folder's heading, then its sessions that pass the filters,
    /// with a blank row between folders.
    pub rows: Vec<Row>,
    /// The selected row, always a session's.
    pub selected: usize,
    pub offset: usize,
    /// Rows of the list that fit.
    pub page: usize,
    /// Project folders by their folder under `projects/`, from the settings: more than
    /// one where their names differ only in characters other than letters and digits.
    projects: HashMap<String, Vec<String>>,
    pub live: HashMap<String, Live>,
    live_read: Instant,
    /// Session infos being read in the background.
    reading: Option<Reading>,
    pub focus: Focus,
    pub preview: Preview,
    pub search: Option<Matcher>,
    /// Sessions that match the search, in list order.
    pub matches: Vec<usize>,
    /// `esc` hid the highlights; `n`/`N` show them again.
    pub search_hidden: bool,
    /// The searches in the preview and in clean mode's list (`/` searches the pane that
    /// has focus; the list's is `search`).
    pub preview_search: Option<PaneSearch>,
    pub clean_search: Option<PaneSearch>,
    /// What the search box searches: what had focus when it opened.
    pub search_in: SearchIn,
    /// Clean mode's search box is open (clean mode is a mode of its own).
    pub clean_searching: bool,
    search_origin: Option<SearchOrigin>,
    search_history: Vec<String>,
    pub filters: Vec<Matcher>,
    filter_history: Vec<String>,
    pub editor: LineEditor,
    pub mode: Mode,
    pub status: String,
    pub quit: bool,
    /// Redraw the whole screen (r).
    pub redraw: bool,
    pub launch: Option<Launch>,
    /// `claude` on the PATH, which resuming and starting sessions need.
    pub claude: Option<PathBuf>,
    /// The folder claude-sessions was started in: a new session starts there when none is
    /// selected, and a relative folder typed is relative to it.
    pub cwd: PathBuf,
    pub panes: Vec<PaneLayout>,
    pub selection: Option<Selection>,
    pub help_max: u16,
    /// The help window, scrolled down by this many lines; over the sessions or clean mode,
    /// which it leaves as they are.
    pub help: Option<u16>,
    /// Where the clean list was drawn, and its first row shown.
    pub clean_area: Rect,
    pub clean_offset: usize,
}

impl App {
    /// The sessions in `paths`; `clean` starts in clean mode.
    pub fn new(paths: Paths, clean: bool) -> Self {
        let mut app = Self {
            paths,
            sessions: Vec::new(),
            index: HashMap::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            offset: 0,
            page: 20,
            projects: HashMap::new(),
            live: HashMap::new(),
            live_read: Instant::now(),
            reading: None,
            focus: Focus::List,
            preview: Preview::default(),
            search: None,
            matches: Vec::new(),
            search_hidden: false,
            preview_search: None,
            clean_search: None,
            search_in: SearchIn::List,
            clean_searching: false,
            search_origin: None,
            search_history: Vec::new(),
            filters: Vec::new(),
            filter_history: Vec::new(),
            editor: LineEditor::default(),
            mode: Mode::Normal,
            status: String::new(),
            quit: false,
            redraw: false,
            launch: None,
            claude: find_program("claude"),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            panes: Vec::new(),
            selection: None,
            help_max: 0,
            help: None,
            clean_area: Rect::default(),
            clean_offset: 0,
        };
        app.load();
        // The newest session, ready for enter
        app.select(0);
        if clean {
            app.open_clean();
        }
        app
    }

    /// Reads the sessions again, keeping what is known of those that haven't changed.
    pub fn load(&mut self) {
        let keep = self.selected_key();
        let mut sessions = sessions::list(&self.paths);
        for s in &mut sessions {
            if let Some(&i) = self.index.get(&s.id) {
                let old = &self.sessions[i];
                if old.modified == s.modified && old.size == s.size {
                    s.info = old.info.clone();
                }
            }
        }
        self.index = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.clone(), i))
            .collect();
        self.sessions = sessions;
        self.projects = std::fs::read_to_string(&self.paths.settings)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| {
                v["projects"].as_object().map(|o| {
                    let mut by_folder: HashMap<String, Vec<String>> = HashMap::new();
                    for k in o.keys() {
                        by_folder
                            .entry(sessions::folder_name(k))
                            .or_default()
                            .push(k.clone());
                    }
                    by_folder
                })
            })
            .unwrap_or_default();
        self.live = sessions::running(&self.paths);
        self.live_read = Instant::now();
        let todo: Vec<(String, PathBuf)> = self
            .sessions
            .iter()
            .filter(|s| s.info.is_none())
            .map(|s| (s.id.clone(), s.path.clone()))
            .collect();
        self.reading = (!todo.is_empty()).then(|| Reading::start(todo));
        self.preview.id = None;
        self.preview.wrapped = None;
        self.regroup(keep);
    }

    /// How far reading the sessions has got: (read, all).
    pub fn read_progress(&self) -> (usize, usize) {
        let read = self.sessions.iter().filter(|s| s.info.is_some()).count();
        (read, self.sessions.len())
    }

    /// Takes in what the background work has done. Returns whether it is still busy.
    pub fn work(&mut self) -> bool {
        let mut busy = false;
        if let Some(reading) = &self.reading {
            let mut changed = false;
            loop {
                match reading.rx.try_recv() {
                    Ok((id, info)) => {
                        if let Some(&i) = self.index.get(&id) {
                            self.sessions[i].info = Some(info);
                            changed = true;
                        }
                    }
                    Err(TryRecvError::Empty) => {
                        busy = true;
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.reading = None;
                        break;
                    }
                }
            }
            // Titles and folders arrived: what the filters and the search match changes
            if changed {
                self.view_changed();
            }
        }
        if self.live_read.elapsed() >= LIVE_EVERY {
            self.live = sessions::running(&self.paths);
            self.live_read = Instant::now();
        }
        busy | self.sync_preview()
    }

    /// Groups, rows and matches again, after filters or what is known changed.
    fn view_changed(&mut self) {
        let keep = self.selected_key();
        self.regroup(keep);
    }

    /// Groups the sessions by folder again, then the rows and matches, selecting the row
    /// `keep` again where it can.
    fn regroup(&mut self, keep: Option<String>) {
        let mut groups: Vec<Group> = Vec::new();
        let mut by_folder: HashMap<&str, usize> = HashMap::new();
        for (i, s) in self.sessions.iter().enumerate() {
            let g = *by_folder.entry(&s.folder).or_insert_with(|| {
                groups.push(Group {
                    folder: s.folder.clone(),
                    dir: None,
                    sessions: Vec::new(),
                });
                groups.len() - 1
            });
            groups[g].sessions.push(i);
        }
        for g in &mut groups {
            // The folder it is for, from the settings or its sessions; when that can be
            // more than one, one that exists
            let mut dirs: Vec<&str> = self
                .projects
                .get(&g.folder)
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect();
            for &i in &g.sessions {
                if let Some(cwd) = self.sessions[i]
                    .info
                    .as_ref()
                    .and_then(|i| i.cwd.as_deref())
                    && !dirs.contains(&cwd)
                {
                    dirs.push(cwd);
                }
            }
            g.dir = match dirs.as_slice() {
                [] => None,
                [one] => Some(one.to_string()),
                [first, ..] => Some(
                    dirs.iter()
                        .find(|d| Path::new(d).is_dir())
                        .unwrap_or(first)
                        .to_string(),
                ),
            };
        }
        self.groups = groups;
        self.rebuild_rows_keeping(keep);
        self.recompute_matches();
    }

    fn rebuild_rows_keeping(&mut self, keep: Option<String>) {
        let mut rows = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            let shown: Vec<usize> = group
                .sessions
                .iter()
                .copied()
                .filter(|&i| self.passes(i))
                .collect();
            if shown.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(Row::Gap);
            }
            rows.push(Row::Folder(g));
            rows.extend(shown.into_iter().map(Row::Session));
        }
        self.rows = rows;
        let found = keep.and_then(|k| self.rows.iter().position(|&r| self.row_key(r) == k));
        let row = found.unwrap_or(self.selected);
        self.selected = self.session_row(row, true).unwrap_or(0);
        self.keep_visible();
    }

    /// The selected row, independent of indexes (which a reload changes).
    fn selected_key(&self) -> Option<String> {
        self.rows.get(self.selected).map(|&r| self.row_key(r))
    }

    /// What a row shows, independent of indexes: a folder or a session id.
    fn row_key(&self, row: Row) -> String {
        match row {
            Row::Folder(g) => format!("/{}", self.groups[g].folder),
            Row::Session(i) => self.sessions[i].id.clone(),
            Row::Gap => String::new(),
        }
    }

    /// The working directory shown for a session's folder.
    pub fn dir_of(&self, session: usize) -> Option<&str> {
        let s = &self.sessions[session];
        s.info.as_ref().and_then(|i| i.cwd.as_deref()).or_else(|| {
            let dirs = self.projects.get(&s.folder)?;
            dirs.iter()
                .find(|d| Path::new(d).is_dir())
                .or(dirs.first())
                .map(String::as_str)
        })
    }

    /// The text a search or filter looks at: titles, first prompt, folder, branch, id.
    fn haystack(&self, i: usize) -> Vec<&str> {
        let s = &self.sessions[i];
        let mut fields = vec![s.id.as_str(), s.folder.as_str()];
        if let Some(dir) = self.dir_of(i) {
            fields.push(dir);
        }
        if let Some(info) = &s.info {
            fields.extend(
                [
                    &info.custom_title,
                    &info.ai_title,
                    &info.prompt,
                    &info.branch,
                ]
                .into_iter()
                .flatten()
                .map(String::as_str),
            );
        }
        fields
    }

    fn session_matches(&self, i: usize, m: &Matcher) -> bool {
        let fields = self.haystack(i);
        // A `!pattern` filter keeps what matches nowhere
        if m.invert {
            fields.iter().all(|f| m.is_match(f))
        } else {
            fields.iter().any(|f| m.is_match(f))
        }
    }

    /// Whether a session passes every filter.
    pub fn passes(&self, i: usize) -> bool {
        self.filters.iter().all(|m| self.session_matches(i, m))
    }

    /// Sessions in list order, folded or not, that pass the filters.
    fn order(&self) -> Vec<usize> {
        self.groups
            .iter()
            .flat_map(|g| g.sessions.iter().copied())
            .filter(|&i| self.passes(i))
            .collect()
    }

    /// How many sessions pass the filters.
    pub fn shown(&self) -> usize {
        self.order().len()
    }

    fn recompute_matches(&mut self) {
        self.matches = match &self.search {
            Some(m) => self
                .order()
                .into_iter()
                .filter(|&i| self.session_matches(i, m))
                .collect(),
            None => Vec::new(),
        };
    }

    /// The selected session's place among the sessions shown, and how many are shown.
    pub fn position(&self) -> (usize, usize) {
        let order = self.order();
        if order.is_empty() {
            return (0, 0);
        }
        (self.order_position(&order) + 1, order.len())
    }

    pub fn selected_row(&self) -> Option<Row> {
        self.rows.get(self.selected).copied()
    }

    pub fn selected_session(&self) -> Option<&Session> {
        match self.selected_row()? {
            Row::Session(i) => Some(&self.sessions[i]),
            Row::Folder(_) | Row::Gap => None,
        }
    }

    /// The selected session's group.
    fn selected_group(&self) -> Option<usize> {
        let folder = &self.selected_session()?.folder;
        self.groups.iter().position(|g| &g.folder == folder)
    }

    /// The position of the selected session among the matches, if it is one.
    pub fn match_position(&self) -> Option<usize> {
        let Row::Session(i) = self.selected_row()? else {
            return None;
        };
        self.matches.iter().position(|&m| m == i)
    }

    /// Selects the session on `row`, or the nearest one after it (before it at the end),
    /// scrolling the list to keep a small margin around it, as git-graph does.
    fn select(&mut self, row: usize) {
        self.select_toward(row, true);
    }

    /// Selects the session on `row`, or the nearest one in the direction given (else the
    /// other way): folder headings are passed over.
    fn select_toward(&mut self, row: usize, forward: bool) {
        let Some(row) = self.session_row(row, forward) else {
            return;
        };
        self.selected = row;
        let page = self.page.max(1);
        let margin = 3.min(page / 4);
        if row < self.offset + margin {
            self.offset = row.saturating_sub(margin);
        } else if row + margin >= self.offset + page {
            self.offset = (row + margin + 1).saturating_sub(page);
        }
        self.keep_visible();
    }

    /// Keeps the list's scroll within bounds, and the selected row above its bottom when
    /// the list got shorter (a smaller terminal, a filter).
    pub fn keep_visible(&mut self) {
        let page = self.page.max(1);
        if self.selected >= self.offset + page {
            self.offset = self.selected + 1 - page;
        }
        self.offset = self.offset.min(self.rows.len().saturating_sub(page));
    }

    /// The row of the session on `row` or nearest it in the direction given, else the
    /// other way.
    fn session_row(&self, row: usize, forward: bool) -> Option<usize> {
        let row = row.min(self.rows.len().checked_sub(1)?);
        let session = |r: &usize| matches!(self.rows[*r], Row::Session(_));
        let after = || (row..self.rows.len()).find(session);
        let before = || (0..=row).rev().find(session);
        if forward {
            after().or_else(before)
        } else {
            before().or_else(after)
        }
    }

    fn move_by(&mut self, delta: isize) {
        self.select_toward(self.selected.saturating_add_signed(delta), delta >= 0);
    }

    fn scroll_preview(&mut self, delta: isize) {
        let p = &mut self.preview;
        let max = p.rows.saturating_sub(p.page);
        p.scroll = p.scroll.saturating_add_signed(delta).min(max);
    }

    /// Selects a session's row.
    fn select_session(&mut self, i: usize) {
        if let Some(row) = self.rows.iter().position(|&r| r == Row::Session(i)) {
            self.select(row);
        }
    }

    /// Keeps the preview on the selected session: its conversation from those kept, or
    /// read in the background. Returns whether it is still being read.
    fn sync_preview(&mut self) -> bool {
        let want = self
            .selected_session()
            .map(|s| (s.id.clone(), s.path.clone(), s.modified));
        let p = &mut self.preview;
        let Some((id, path, modified)) = want else {
            if p.id.take().is_some() {
                p.conversation = None;
                p.loading = None;
                p.scroll = 0;
            }
            return false;
        };
        if p.id.as_deref() != Some(&id) {
            p.id = Some(id.clone());
            p.scroll = 0;
            p.conversation = None;
            p.loading = None;
            if let Some(at) = p
                .kept
                .iter()
                .position(|(k, m, _)| *k == id && *m == modified)
            {
                let kept = p.kept.remove(at).unwrap();
                p.conversation = Some(Arc::clone(&kept.2));
                p.kept.push_back(kept);
            } else {
                let generation = p.generation.fetch_add(1, Ordering::SeqCst) + 1;
                let current = Arc::clone(&p.generation);
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let conv = sessions::read_conversation(&path, || {
                        current.load(Ordering::SeqCst) != generation
                    });
                    let _ = tx.send(conv);
                });
                p.loading = Some(rx);
            }
        }
        let Some(rx) = &p.loading else {
            return false;
        };
        match rx.try_recv() {
            Ok(Some(conv)) => {
                let conv = Arc::new(conv);
                p.kept.push_back((id, modified, Arc::clone(&conv)));
                if p.kept.len() > KEEP {
                    p.kept.pop_front();
                }
                p.conversation = Some(conv);
                p.loading = None;
                false
            }
            // Unreadable: the preview shows what the list knows
            Ok(None) | Err(TryRecvError::Disconnected) => {
                p.loading = None;
                false
            }
            Err(TryRecvError::Empty) => true,
        }
    }

    pub fn on_mouse(&mut self, ev: MouseEvent) {
        if let Some(scroll) = &mut self.help {
            match ev.kind {
                MouseEventKind::ScrollDown => *scroll = (*scroll + 3).min(self.help_max),
                MouseEventKind::ScrollUp => *scroll = scroll.saturating_sub(3),
                _ => {}
            }
            return;
        }
        match &mut self.mode {
            Mode::Clean {
                items,
                cursor,
                confirm: false,
            } => {
                let last = items.len().saturating_sub(1);
                match ev.kind {
                    MouseEventKind::ScrollDown => *cursor = (*cursor + 3).min(last),
                    MouseEventKind::ScrollUp => *cursor = cursor.saturating_sub(3),
                    MouseEventKind::Down(MouseButton::Left)
                        if inside(self.clean_area, ev.column, ev.row) =>
                    {
                        let i = self.clean_offset + (ev.row - self.clean_area.y) as usize;
                        if i <= last {
                            *cursor = i;
                        }
                    }
                    _ => {}
                }
                return;
            }
            Mode::Normal => {}
            _ => return,
        }
        // ctrl + wheel scrolls faster, as in track, monitor and git-graph
        let lines = if ev.modifiers.contains(KeyModifiers::CONTROL) {
            15
        } else {
            3
        };
        let (x, y) = (ev.column, ev.row);
        match ev.kind {
            // Pressing starts a selection; the click below still does its usual thing
            MouseEventKind::Down(MouseButton::Left) => {
                self.status.clear();
                self.selection = self
                    .panes
                    .iter()
                    .find(|p| p.contains(x, y))
                    .map(|p| Selection::new(p.pane, p.content_pos(x, y)));
            }
            MouseEventKind::Drag(MouseButton::Left) if self.selection.is_some() => {
                self.drag_selection(x, y);
                return;
            }
            MouseEventKind::Up(MouseButton::Left) if self.selection.is_some() => {
                self.finish_selection();
                return;
            }
            _ => {}
        }
        let over = self.panes.iter().find(|p| p.contains(x, y)).map(|p| p.pane);
        match ev.kind {
            MouseEventKind::ScrollDown if over == Some(Pane::Preview) => self.scroll_preview(lines),
            MouseEventKind::ScrollUp if over == Some(Pane::Preview) => self.scroll_preview(-lines),
            MouseEventKind::ScrollDown => self.move_by(lines),
            MouseEventKind::ScrollUp => self.move_by(-lines),
            MouseEventKind::Down(_) => match self.pane_layout(Pane::List) {
                Some(list) if list.contains(x, y) => {
                    // A folder's heading only labels its sessions
                    let row = list.row_offset + (y - list.area.y) as usize;
                    if let Some(Row::Session(_)) = self.rows.get(row) {
                        self.focus = Focus::List;
                        self.select(row);
                    }
                }
                _ if over == Some(Pane::Preview) => self.focus = Focus::Preview,
                _ => {}
            },
            _ => {}
        }
    }

    fn pane_layout(&self, pane: Pane) -> Option<PaneLayout> {
        self.panes.iter().find(|p| p.pane == pane).copied()
    }

    fn drag_selection(&mut self, x: u16, y: u16) {
        let Some(sel) = &self.selection else { return };
        let pane = sel.pane;
        // Dragging past the top or bottom edge scrolls the pane
        if let Some(layout) = self.pane_layout(pane) {
            let delta = if y < layout.area.y {
                -1
            } else if y >= layout.area.bottom() {
                1
            } else {
                0
            };
            match pane {
                _ if delta == 0 => {}
                Pane::Preview => self.scroll_preview(delta),
                Pane::List => {
                    let max = self.rows.len().saturating_sub(self.page);
                    self.offset = self.offset.saturating_add_signed(delta).min(max);
                }
            }
        }
        if let Some(sel) = &mut self.selection {
            sel.dragged = true;
            // Resolved after the next layout, which reflects the scrolling above
            sel.pending = Some((x, y));
        }
    }

    /// Moves the selection cursor to the latest drag position, using the last layout.
    pub fn resolve_drag(&mut self) {
        let Some(sel) = &self.selection else { return };
        let (Some((x, y)), Some(layout)) = (sel.pending, self.pane_layout(sel.pane)) else {
            return;
        };
        if let Some(sel) = &mut self.selection {
            sel.cursor = layout.content_pos(x, y);
            sel.pending = None;
        }
    }

    /// Copies the selected text to the clipboard.
    fn finish_selection(&mut self) {
        self.resolve_drag();
        let Some(sel) = self.selection.take() else {
            return;
        };
        if !sel.dragged {
            return;
        }
        let text = sel.text(|row| sel.rows.get(&row).cloned());
        if text.is_empty() {
            return;
        }
        self.status = crate::terminal::copy(&mut std::io::stdout(), &text);
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        self.selection = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(scroll) = &mut self.help {
            // Scroll when the help doesn't fit; any other key closes it, and only that
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll = (*scroll + 1).min(self.help_max),
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll = (*scroll + 10).min(self.help_max),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Char('g') => *scroll = 0,
                KeyCode::Char('G') => *scroll = self.help_max,
                KeyCode::Char('c') if ctrl => self.quit = true,
                _ => self.help = None,
            }
            return;
        }
        match &mut self.mode {
            Mode::Normal => self.key_normal(key),
            Mode::Search => self.key_search(key),
            Mode::Filter => self.key_filter(key),
            Mode::Title | Mode::NewName { .. } => self.key_box(key),
            Mode::NewFolder => self.key_folder(key),
            Mode::Delete { .. } => {
                let Mode::Delete { sessions, .. } = std::mem::replace(&mut self.mode, Mode::Normal)
                else {
                    unreachable!()
                };
                // Plain y only: ctrl-y or alt-y cancels, as any other key does
                if matches!(key.code, KeyCode::Char('y' | 'Y')) && !chord(&key) {
                    self.delete(&sessions);
                } else {
                    self.status = "Cancelled".into();
                }
            }
            Mode::Clean { .. } => self.key_clean(key),
        }
    }

    fn key_normal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        self.status.clear();
        // Of ctrl or alt with a character, only ctrl-c (quit) and ctrl-d/u (half a page)
        let own = ctrl && matches!(key.code, KeyCode::Char('c' | 'd' | 'u'));
        if chord(&key) && !own {
            return;
        }
        match key.code {
            KeyCode::Char('q') => return self.quit = true,
            KeyCode::Char('c') if ctrl => return self.quit = true,
            KeyCode::Char('?') => return self.help = Some(0),
            KeyCode::Char('r') => {
                self.load();
                self.redraw = true;
                return;
            }
            KeyCode::Esc => return self.back(),
            KeyCode::Left => return self.focus = Focus::List,
            KeyCode::Right => return self.focus = Focus::Preview,
            KeyCode::Char('/') => return self.open_search(),
            KeyCode::Char('n') => return self.search_next(true),
            KeyCode::Char('N') => return self.search_next(false),
            KeyCode::Char('&') => {
                self.editor.clear();
                return self.mode = Mode::Filter;
            }
            KeyCode::Enter => return self.resume(false),
            KeyCode::Char('f') => return self.resume(true),
            KeyCode::Char('c') => return self.open_new(),
            KeyCode::Char('t') => return self.open_title(),
            KeyCode::Char('D') => return self.ask_delete(),
            KeyCode::Char('y') => return self.yank(),
            KeyCode::Char('C') => return self.open_clean(),
            _ => {}
        }
        let page = match self.focus {
            Focus::List => self.page,
            Focus::Preview => self.preview.page,
        }
        .max(1) as isize;
        let half = (page / 2).max(1);
        let delta = match key.code {
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::Char('d') if ctrl => half,
            KeyCode::Char('u') if ctrl => -half,
            KeyCode::PageDown => page,
            KeyCode::PageUp => -page,
            KeyCode::Char('g') => isize::MIN / 2,
            KeyCode::Char('G') => isize::MAX / 2,
            _ => return,
        };
        match self.focus {
            Focus::List => self.move_by(delta),
            Focus::Preview => self.scroll_preview(delta),
        }
    }

    /// esc: hides the search highlights, then in the list removes the newest filter, like
    /// track, monitor and git-graph. It leaves the focus where it is, as git-graph does.
    fn back(&mut self) {
        // The search highlights of the pane that has focus first
        if self.focus == Focus::Preview
            && self
                .pane_search(SearchIn::Preview)
                .is_some_and(|s| !s.hidden)
        {
            self.hide_pane_search(SearchIn::Preview);
        } else if self.focus == Focus::List && self.search.is_some() && !self.search_hidden {
            self.search_hidden = true;
        } else if self.focus == Focus::List
            && let Some(f) = self.filters.pop()
        {
            self.status = format!("Filter removed: {}", f.label());
            self.view_changed();
        }
    }

    /// enter, f: resumes the selected session, or forks it, in its folder: `claude
    /// --resume` takes this program's place. A running session is switched to instead,
    /// in tmux.
    fn resume(&mut self, fork: bool) {
        let Some(Row::Session(i)) = self.selected_row() else {
            return;
        };
        let id = self.sessions[i].id.clone();
        if !fork && let Some(live) = self.live.get(&id).cloned() {
            return self.switch_to(&live);
        }
        let mut args = vec!["--resume".to_string(), id];
        if fork {
            args.push("--fork-session".into());
        }
        let dir = self.dir_of(i).map(str::to_string);
        self.launch_in(dir, args);
    }

    /// Runs `claude args` in `dir` once the UI has closed, if both are there.
    fn launch_in(&mut self, dir: Option<String>, args: Vec<String>) {
        let Some(dir) = dir else {
            self.status = "Its folder isn't known yet".into();
            return;
        };
        if !Path::new(&dir).is_dir() {
            self.status = format!("{dir} no longer exists");
            return;
        }
        let Some(program) = self.claude.clone() else {
            self.status = "claude isn't on the PATH".into();
            return;
        };
        self.launch = Some(Launch {
            program,
            dir: PathBuf::from(dir),
            args,
        });
        self.quit = true;
    }

    /// Switches to the tmux pane of a running session.
    fn switch_to(&mut self, live: &Live) {
        if live.elsewhere {
            self.status = format!(
                "It is running on another machine or in a container (pid {} there)",
                live.pid
            );
            return;
        }
        let Some(pane) = &live.tmux else {
            self.status = format!("It is running (pid {}), but not in tmux", live.pid);
            return;
        };
        // `session:@window.%pane`: the pane id alone is enough for tmux
        let target = pane
            .rsplit('.')
            .next()
            .filter(|p| p.starts_with('%'))
            .unwrap_or(pane);
        if std::env::var_os("TMUX").is_none() {
            self.status = format!("It is running in tmux pane {pane} (pid {})", live.pid);
            return;
        }
        self.status = match Command::new("tmux")
            .args(["switch-client", "-t", target])
            .output()
        {
            Ok(out) if out.status.success() => format!("Switched to it in tmux ({pane})"),
            Ok(out) => format!("tmux: {}", String::from_utf8_lossy(&out.stderr).trim()),
            Err(e) => format!("Can't run tmux: {e}"),
        };
    }

    /// c: asks which folder to start a new session in: the selected session's at first,
    /// or with none (or its folder gone), the one claude-sessions was started in.
    fn open_new(&mut self) {
        let dir = self
            .selected_group()
            .and_then(|g| self.groups[g].dir.clone())
            .filter(|d| Path::new(d).is_dir())
            .unwrap_or_else(|| self.cwd.to_string_lossy().into_owned());
        self.editor.set_text(&tilde(&dir));
        self.mode = Mode::NewFolder;
    }

    /// The folder `text` names: `~` is the home folder, and a relative path is relative
    /// to the folder claude-sessions was started in. `.` and `..` are taken out the way
    /// `cd` takes them out, from the path as written.
    pub fn new_folder(&self, text: &str) -> PathBuf {
        let home = || {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
        };
        let path = match text.trim() {
            "~" => home(),
            t => match t.strip_prefix("~/") {
                Some(rest) => home().join(rest),
                None => PathBuf::from(t),
            },
        };
        let mut out = PathBuf::new();
        for part in self.cwd.join(path).components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other),
            }
        }
        out
    }

    /// Keys in the folder box: edited like the other boxes, tab completes a folder's
    /// name, and enter goes on to the name box once it is a folder.
    fn key_folder(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        self.status.clear();
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Char('c') if ctrl => self.mode = Mode::Normal,
            KeyCode::Backspace if self.editor.text().is_empty() => self.mode = Mode::Normal,
            KeyCode::Tab => self.complete_folder(),
            KeyCode::Enter => {
                let dir = self.new_folder(self.editor.text());
                if dir.is_dir() {
                    self.editor.clear();
                    self.mode = Mode::NewName { dir };
                } else {
                    self.status = format!("{} isn't a folder", tilde(&dir.to_string_lossy()));
                }
            }
            _ => {
                edit_input(&mut self.editor, key);
            }
        }
    }

    /// tab in the folder box: completes the last part of the path as far as the folders
    /// there agree, and with `/` when only one fits; the ones that fit show below.
    fn complete_folder(&mut self) {
        let text = self.editor.text().to_string();
        if text == "~" {
            return self.editor.set_text("~/");
        }
        let (base, part) = text.split_at(text.rfind('/').map_or(0, |i| i + 1));
        let dir = self.new_folder(if base.is_empty() { "." } else { base });
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    // Hidden folders only when asked for
                    .filter(|n| {
                        n.starts_with(part) && (part.starts_with('.') || !n.starts_with('.'))
                    })
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        match names.as_slice() {
            [] => {
                self.status = format!(
                    "No folder in {} starts with {part}",
                    tilde(&dir.to_string_lossy())
                )
            }
            [only] => self.editor.set_text(&format!("{base}{only}/")),
            [first, rest @ ..] => {
                let common = rest.iter().fold(first.as_str(), |common, n| {
                    let len = common
                        .char_indices()
                        .zip(n.chars())
                        .take_while(|((_, a), b)| a == b)
                        .last()
                        .map_or(0, |((i, a), _)| i + a.len_utf8());
                    &common[..len]
                });
                self.editor.set_text(&format!("{base}{common}"));
                self.status = names.join("  ");
            }
        }
    }

    fn open_title(&mut self) {
        let Some(s) = self.selected_session() else {
            self.status = "Pick a session to give a title".into();
            return;
        };
        if self.live.contains_key(&s.id) {
            self.status = "It is running: rename it with /rename in it".into();
            return;
        }
        let title = s
            .info
            .as_ref()
            .and_then(|i| i.custom_title.clone())
            .unwrap_or_default();
        self.editor.set_text(&title);
        self.mode = Mode::Title;
    }

    /// Keys in the title and new-session boxes.
    fn key_box(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Char('c') if ctrl => self.mode = Mode::Normal,
            KeyCode::Backspace if self.editor.text().is_empty() => self.mode = Mode::Normal,
            KeyCode::Enter => {
                let text = sessions::one_line(self.editor.text(), 200);
                let mode = std::mem::replace(&mut self.mode, Mode::Normal);
                match mode {
                    Mode::Title => self.set_title(&text),
                    Mode::NewName { dir } => {
                        let args = if text.is_empty() {
                            Vec::new()
                        } else {
                            vec!["--name".to_string(), text]
                        };
                        self.launch_in(Some(dir.to_string_lossy().into_owned()), args);
                    }
                    _ => {}
                }
            }
            _ => {
                edit_input(&mut self.editor, key);
            }
        }
    }

    fn set_title(&mut self, title: &str) {
        let Some(Row::Session(i)) = self.selected_row() else {
            return;
        };
        if title.is_empty() {
            self.status = "A title can't be empty; it stays as it was".into();
            return;
        }
        let s = &self.sessions[i];
        match sessions::set_title(&self.paths, s, title) {
            Ok(()) => {
                let info = sessions::read_info(&s.path);
                self.sessions[i].info = Some(info);
                self.status = format!("Renamed to {title}");
                self.view_changed();
            }
            Err(e) => self.status = format!("Can't rename it: {e}"),
        }
    }

    /// D: asks whether to delete the selected session.
    fn ask_delete(&mut self) {
        let chosen: Vec<usize> = match self.selected_row() {
            Some(Row::Session(i)) => vec![i],
            _ => return,
        };
        let (running, idle): (Vec<usize>, Vec<usize>) = chosen
            .into_iter()
            .partition(|&i| self.live.contains_key(&self.sessions[i].id));
        if idle.is_empty() {
            self.status = if running.len() == 1 {
                "It is running: quit it first".into()
            } else {
                "They are all running: quit them first".into()
            };
            return;
        }
        let doomed: Vec<&Session> = idle.iter().map(|&i| &self.sessions[i]).collect();
        let footprint = sessions::footprint(&self.paths, &doomed);
        self.mode = Mode::Delete {
            sessions: idle.iter().map(|&i| self.sessions[i].id.clone()).collect(),
            footprint,
            running: running.len(),
        };
    }

    /// Stops reading transcripts in the background, and waits until no transcript is open:
    /// on a network folder (NFS), a file deleted while open stays as a `.nfs…` file, and
    /// its folder can't be removed.
    fn stop_reading(&mut self) {
        let p = &mut self.preview;
        if let Some(rx) = p.loading.take() {
            p.generation.fetch_add(1, Ordering::SeqCst);
            // It sends once, after closing the transcript
            let _ = rx.recv_timeout(Duration::from_secs(10));
            p.id = None;
        }
        if let Some(reading) = self.reading.take() {
            reading.stop.store(true, Ordering::SeqCst);
            drop(reading.rx);
            let _ = reading.thread.join();
        }
    }

    fn delete(&mut self, ids: &[String]) {
        self.stop_reading();
        let doomed: Vec<&Session> = ids
            .iter()
            .filter_map(|id| self.index.get(id).map(|&i| &self.sessions[i]))
            .collect();
        let done = sessions::delete(&self.paths, &doomed);
        self.load();
        self.status = match done.errors.first() {
            Some(e) => format!("Deleted {} of {}; {e}", done.sessions, ids.len()),
            None => format!(
                "Deleted {}: {}, {}",
                plural(done.sessions, "session"),
                size_text(done.bytes),
                plural(done.prompts, "prompt"),
            ),
        };
    }

    /// y: copies the selected session's id.
    fn yank(&mut self) {
        let Some(text) = self.selected_session().map(|s| s.id.clone()) else {
            return;
        };
        crate::terminal::copy(&mut std::io::stdout(), &text);
        self.status = format!("Copied {text}");
    }

    fn open_clean(&mut self) {
        match clean::scan(&self.paths) {
            Ok(items) if items.is_empty() => self.status = "Nothing to clean".into(),
            Ok(items) => {
                self.clean_offset = 0;
                // A search from an earlier time in clean mode was in other items
                self.clean_search = None;
                self.mode = Mode::Clean {
                    items,
                    cursor: 0,
                    confirm: false,
                };
            }
            Err(e) => self.status = format!("Can't read {}: {e}", self.paths.settings.display()),
        }
    }

    fn key_clean(&mut self, key: KeyEvent) {
        if self.clean_searching {
            return self.key_clean_search(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Searching its list, as / does elsewhere; esc hides the highlights first
        if !matches!(self.mode, Mode::Clean { confirm: true, .. }) {
            self.status.clear();
            // Of ctrl or alt with a character, only ctrl-c (quit) and ctrl-d/u (half a
            // page): ctrl-a doesn't select everything
            let own = ctrl && matches!(key.code, KeyCode::Char('c' | 'd' | 'u'));
            if chord(&key) && !own {
                return;
            }
            match key.code {
                KeyCode::Char('?') => return self.help = Some(0),
                KeyCode::Char('/') => return self.open_clean_search(),
                KeyCode::Char('n') => return self.pane_jump(SearchIn::Clean, PaneJump::Next),
                KeyCode::Char('N') => return self.pane_jump(SearchIn::Clean, PaneJump::Prev),
                KeyCode::Esc if self.pane_search(SearchIn::Clean).is_some_and(|s| !s.hidden) => {
                    return self.hide_pane_search(SearchIn::Clean);
                }
                _ => {}
            }
        }
        let Mode::Clean {
            items,
            cursor,
            confirm,
        } = &mut self.mode
        else {
            return;
        };
        if *confirm {
            // Plain y only: ctrl-y or alt-y cancels, as any other key does
            if !matches!(key.code, KeyCode::Char('y' | 'Y')) || chord(&key) {
                *confirm = false;
                self.status = "Cancelled".into();
                return;
            }
            let items = std::mem::take(items);
            self.mode = Mode::Normal;
            self.stop_reading();
            let chosen: Vec<&Item> = items.iter().filter(|i| i.selected).collect();
            let done = clean::apply(&self.paths, &chosen);
            self.load();
            self.status = match done.errors.first() {
                Some(e) => e.clone(),
                None => format!(
                    "Removed {} from the settings and {}, deleting {} and {} ({})",
                    plural(done.entries, "entry"),
                    plural(done.folders, "history folder"),
                    plural(done.deleted.sessions, "session"),
                    plural(done.deleted.prompts, "prompt"),
                    size_text(done.deleted.bytes),
                ),
            };
            return;
        }
        self.status.clear();
        let last = items.len().saturating_sub(1);
        let page = (self.clean_area.height as usize).max(1);
        let half = (page / 2).max(1);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('d') if ctrl => *cursor = (*cursor + half).min(last),
            KeyCode::Char('u') if ctrl => *cursor = cursor.saturating_sub(half),
            KeyCode::PageDown => *cursor = (*cursor + page).min(last),
            KeyCode::PageUp => *cursor = cursor.saturating_sub(page),
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Down | KeyCode::Char('j') => *cursor = (*cursor + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => *cursor = cursor.saturating_sub(1),
            KeyCode::Char('g') => *cursor = 0,
            KeyCode::Char('G') => *cursor = last,
            KeyCode::Char(' ') => {
                let item = &mut items[*cursor];
                if item.running > 0 {
                    self.status = "A session in it is running: quit it first".into();
                } else {
                    item.selected = !item.selected;
                    *cursor = (*cursor + 1).min(last);
                }
            }
            KeyCode::Char('a') => {
                let all = items.iter().filter(|i| i.running == 0).all(|i| i.selected);
                for i in items.iter_mut().filter(|i| i.running == 0) {
                    i.selected = !all;
                }
            }
            KeyCode::Enter if items.iter().any(|i| i.selected) => *confirm = true,
            KeyCode::Enter => self.status = "Nothing selected (space selects)".into(),
            _ => {}
        }
    }

    fn open_search(&mut self) {
        self.search_in = match self.focus {
            Focus::List => SearchIn::List,
            Focus::Preview => SearchIn::Preview,
        };
        self.search_origin = Some(SearchOrigin {
            selected: self.selected,
            offset: self.offset,
            focus: self.focus,
            search: self.search.clone(),
            matches: self.matches.clone(),
            hidden: self.search_hidden,
            pane_search: self.preview_search.clone(),
            pane_at: self.preview.scroll,
        });
        self.editor.clear();
        self.mode = Mode::Search;
    }

    /// Keys while the search box is open: edit, search while typing, submit or cancel.
    fn key_search(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let before = self.editor.text().to_string();
        match key.code {
            KeyCode::Esc => return self.cancel_search(),
            KeyCode::Char('c') if ctrl => return self.cancel_search(),
            KeyCode::Backspace if self.editor.text().is_empty() => return self.cancel_search(),
            KeyCode::Enter => {
                let text = self.editor.text().to_string();
                push_history(&mut self.search_history, text.trim());
                self.mode = Mode::Normal;
                if self.search_in != SearchIn::List {
                    return self.submit_pane_search(&text);
                }
                if text.trim().is_empty() {
                    // An empty search clears it
                    self.restore_origin();
                    self.search = None;
                    self.matches.clear();
                } else if self.matches.is_empty() {
                    let label = self.search.as_ref().map(Matcher::label).unwrap_or_default();
                    self.status = format!("Pattern not found: {label}");
                }
                self.search_origin = None;
                return;
            }
            KeyCode::Up => self.editor.history_prev(&self.search_history),
            KeyCode::Down => self.editor.history_next(&self.search_history),
            _ => {
                edit_input(&mut self.editor, key);
            }
        }
        if self.editor.text() != before {
            self.preview_search();
        }
    }

    /// Search while typing: highlight the matches and select the first one at or after
    /// the row selected when the search started (wrapping around).
    fn preview_search(&mut self) {
        if self.search_in != SearchIn::List {
            return self.preview_pane_search();
        }
        self.restore_origin();
        self.search = Matcher::new(self.editor.text(), false);
        self.search_hidden = false;
        self.recompute_matches();
        let order = self.order();
        let from = self.order_position(&order);
        let target = self
            .matches
            .iter()
            .copied()
            .find(|&m| order.iter().position(|&o| o == m) >= Some(from))
            .or(self.matches.first().copied());
        if let Some(i) = target {
            self.focus = Focus::List;
            self.select_session(i);
        }
    }

    /// Where the selected session is among the sessions in list order.
    fn order_position(&self, order: &[usize]) -> usize {
        match self.selected_row() {
            Some(Row::Session(i)) => order.iter().position(|&o| o == i).unwrap_or(0),
            _ => 0,
        }
    }

    /// Back to the selection (and search) from before the search box opened.
    fn restore_origin(&mut self) {
        let Some(o) = &self.search_origin else { return };
        let (selected, offset, focus) = (o.selected, o.offset, o.focus);
        self.select(selected);
        self.offset = offset;
        self.focus = focus;
    }

    fn cancel_search(&mut self) {
        if self.search_in != SearchIn::List {
            self.cancel_pane_search();
            self.mode = Mode::Normal;
            return;
        }
        self.restore_origin();
        if let Some(o) = self.search_origin.take() {
            self.search = o.search;
            self.matches = o.matches;
            self.search_hidden = o.hidden;
        }
        self.mode = Mode::Normal;
    }

    fn next_match(&mut self, forward: bool) {
        if self.matches.is_empty() {
            self.status = match &self.search {
                None => "No active search (press / to search)".into(),
                Some(m) => format!("Pattern not found: {}", m.label()),
            };
            return;
        }
        let order = self.order();
        let at = |i: usize| order.iter().position(|&o| o == i).unwrap_or(0);
        let cur = self.order_position(&order);
        // From a folder's heading, its first session is next, not passed
        let on_session = matches!(self.selected_row(), Some(Row::Session(_)));
        let found = if forward {
            self.matches
                .iter()
                .copied()
                .find(|&m| at(m) > cur || (!on_session && at(m) == cur))
        } else {
            self.matches.iter().rev().copied().find(|&m| at(m) < cur)
        };
        let target = found.unwrap_or_else(|| {
            if forward {
                self.status = "Search hit BOTTOM, continuing at TOP".into();
                self.matches[0]
            } else {
                self.status = "Search hit TOP, continuing at BOTTOM".into();
                *self.matches.last().unwrap()
            }
        });
        self.focus = Focus::List;
        self.search_hidden = false;
        self.select_session(target);
    }

    /// `n`/`N`: the next or previous match in the pane that has focus.
    fn search_next(&mut self, forward: bool) {
        let jump = if forward {
            PaneJump::Next
        } else {
            PaneJump::Prev
        };
        match self.focus {
            Focus::List => self.next_match(forward),
            Focus::Preview => self.pane_jump(SearchIn::Preview, jump),
        }
    }

    /// The search in the preview or in clean mode's list.
    pub fn pane_search(&self, pane: SearchIn) -> Option<&PaneSearch> {
        match pane {
            SearchIn::Preview => self.preview_search.as_ref(),
            SearchIn::Clean => self.clean_search.as_ref(),
            SearchIn::List => None,
        }
    }

    fn pane_search_mut(&mut self, pane: SearchIn) -> Option<&mut Option<PaneSearch>> {
        match pane {
            SearchIn::Preview => Some(&mut self.preview_search),
            SearchIn::Clean => Some(&mut self.clean_search),
            SearchIn::List => None,
        }
    }

    /// What the preview shows, a row each: the selected session's details, then a blank
    /// row and its conversation, wrapped as last drawn.
    pub fn preview_text(&self) -> Vec<String> {
        let Some(Row::Session(i)) = self.selected_row() else {
            return Vec::new();
        };
        let width = self.preview.width as usize;
        let mut rows: Vec<String> = crate::ui::session_details(self, i, width)
            .iter()
            .map(plain)
            .collect();
        if let Some((id, _, _, conversation)) = &self.preview.wrapped
            && *id == self.sessions[i].id
            && !conversation.is_empty()
        {
            rows.push(String::new());
            rows.extend(conversation.iter().map(plain));
        }
        rows
    }

    /// What `pane` shows, a row each: the preview, or clean mode's items as last drawn.
    pub fn pane_text(&self, pane: SearchIn) -> Vec<String> {
        match (pane, &self.mode) {
            (SearchIn::Preview, _) => self.preview_text(),
            (SearchIn::Clean, Mode::Clean { items, .. }) => {
                let width = self.clean_area.width as usize;
                items
                    .iter()
                    .map(|item| plain(&crate::ui::clean_line(item, width)))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// What `pane` shows, cheap to tell apart: while it is the same, so are the rows.
    fn pane_key(&self, pane: SearchIn) -> String {
        match (pane, &self.preview.wrapped) {
            // A conversation doesn't change once read: which one, how wide, how long, and
            // the details above it
            (SearchIn::Preview, Some((id, width, loaded, rows))) => {
                let details = match self.selected_row() {
                    Some(Row::Session(i)) => {
                        crate::ui::session_details(self, i, self.preview.width as usize)
                            .iter()
                            .map(plain)
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                    _ => String::new(),
                };
                format!("{id}\n{width}\n{loaded}\n{}\n{details}", rows.len())
            }
            _ => self.pane_text(pane).join("\n"),
        }
    }

    /// Finds the matches in `pane` again once it shows something else than they were
    /// found in (another session, its conversation read, another width).
    pub fn sync_pane_search(&mut self, pane: SearchIn) {
        if pane == SearchIn::Preview {
            return self.sync_preview_search();
        }
        if self.pane_search(pane).is_none() {
            return;
        }
        let key = self.pane_key(pane);
        if self.pane_search(pane).is_some_and(|s| s.key == key) {
            return;
        }
        let text = self.pane_text(pane);
        if let Some(Some(s)) = self.pane_search_mut(pane) {
            s.rows = matching_rows(&s.matcher, &text);
            s.current = None;
            s.key = key;
        }
    }

    /// The preview's matches, again where it shows something else: its details each time
    /// (a few rows), its conversation once it changes. The current match stays where it
    /// was, in the details or in the conversation, while it still matches.
    fn sync_preview_search(&mut self) {
        let Some(s) = &self.preview_search else {
            return;
        };
        let (details, conversation) = match self.selected_row() {
            Some(Row::Session(i)) => {
                let width = self.preview.width as usize;
                let details: Vec<String> = crate::ui::session_details(self, i, width)
                    .iter()
                    .map(plain)
                    .collect();
                let conversation = self
                    .preview
                    .wrapped
                    .as_ref()
                    .filter(|(id, _, _, rows)| *id == self.sessions[i].id && !rows.is_empty());
                (details, conversation)
            }
            _ => (Vec::new(), None),
        };
        let key = conversation.map_or(String::new(), |(id, width, loaded, rows)| {
            format!("{id}\n{width}\n{loaded}\n{}", rows.len())
        });
        let found = match (&s.conversation, conversation) {
            (Some((k, found)), _) if *k == key => found.clone(),
            (_, Some((.., rows))) => {
                let text: Vec<String> = rows.iter().map(plain).collect();
                matching_rows(&s.matcher, &text)
            }
            _ => Vec::new(),
        };
        let offset = if conversation.is_some() {
            details.len() + 1
        } else {
            details.len()
        };
        let mut rows = matching_rows(&s.matcher, &details);
        rows.extend(found.iter().map(|r| r + offset));
        // The current match, as a row of the details or of the conversation
        let current = s.current.and_then(|i| s.rows.get(i)).map(|&row| {
            if row >= s.offset && s.conversation.is_some() {
                row - s.offset + offset
            } else {
                row
            }
        });
        let current = current.and_then(|row| rows.binary_search(&row).ok());
        let s = self.preview_search.as_mut().unwrap();
        s.rows = rows;
        s.current = current;
        s.conversation = Some((key, found));
        s.offset = offset;
    }

    /// Where `pane` is: the preview's scroll, or the clean item under the cursor.
    fn pane_at(&self, pane: SearchIn) -> usize {
        match (pane, &self.mode) {
            (SearchIn::Preview, _) => self.preview.scroll,
            (SearchIn::Clean, Mode::Clean { cursor, .. }) => *cursor,
            _ => 0,
        }
    }

    fn set_pane_at(&mut self, pane: SearchIn, at: usize) {
        match (pane, &mut self.mode) {
            (SearchIn::Preview, _) => self.preview.scroll = at,
            (SearchIn::Clean, Mode::Clean { cursor, .. }) => *cursor = at,
            _ => {}
        }
    }

    /// The current match of the search in `pane`: in the preview while it is on screen
    /// (`n`/`N` go on from it; scrolled away, they start from the screen instead), in
    /// clean mode's list the item under the cursor, when that matches.
    pub fn pane_cursor(&self, pane: SearchIn) -> Option<usize> {
        let s = self.pane_search(pane)?;
        match pane {
            SearchIn::Clean => s.rows.binary_search(&self.pane_at(pane)).ok(),
            SearchIn::Preview => {
                let i = s.current?;
                let row = *s.rows.get(i)?;
                let (top, page) = (self.preview.scroll, self.preview.page.max(1));
                (row >= top && row < top + page).then_some(i)
            }
            SearchIn::List => None,
        }
    }

    /// Moves to a match of the search in `pane` and shows it: the first one from where it
    /// was when the search box opened, or the next / previous one.
    fn pane_jump(&mut self, pane: SearchIn, jump: PaneJump) {
        self.sync_pane_search(pane);
        let Some(s) = self.pane_search(pane) else {
            self.status = "No active search (press / to search)".into();
            return;
        };
        if s.rows.is_empty() {
            if !matches!(jump, PaneJump::First) {
                self.status = format!("Pattern not found: {}", s.matcher.label());
            }
            return;
        }
        let rows = s.rows.clone();
        let n = rows.len();
        let at = self.pane_at(pane);
        // Rows on screen: where n / N start when the current match isn't
        let (top, bottom) = match pane {
            SearchIn::Clean => (at, at + 1),
            _ => (at, at + self.preview.page.max(1)),
        };
        let cursor = self.pane_cursor(pane);
        let target = match jump {
            PaneJump::First => {
                let from = self.search_origin.as_ref().map_or(top, |o| o.pane_at);
                rows.iter().position(|&r| r >= from).unwrap_or(0)
            }
            PaneJump::Next => {
                let next = match (pane, cursor) {
                    (SearchIn::Clean, _) => rows.iter().position(|&r| r > at),
                    (_, Some(i)) => Some(i + 1).filter(|&i| i < n),
                    (_, None) => rows.iter().position(|&r| r >= top),
                };
                next.unwrap_or_else(|| {
                    self.status = "Search hit BOTTOM, continuing at TOP".into();
                    0
                })
            }
            PaneJump::Prev => {
                let prev = match (pane, cursor) {
                    (SearchIn::Clean, _) => rows.iter().rposition(|&r| r < at),
                    (_, Some(i)) => i.checked_sub(1),
                    (_, None) => rows.iter().rposition(|&r| r < bottom),
                };
                prev.unwrap_or_else(|| {
                    self.status = "Search hit TOP, continuing at BOTTOM".into();
                    n - 1
                })
            }
        };
        if let Some(Some(s)) = self.pane_search_mut(pane) {
            s.current = Some(target);
            s.hidden = false;
        }
        self.reveal_pane_row(pane, rows[target]);
    }

    /// Scrolls the preview only as far as needed to show `row` with a few rows around it,
    /// as track shows its search matches; in clean mode's list, moves the cursor to it.
    fn reveal_pane_row(&mut self, pane: SearchIn, row: usize) {
        if pane != SearchIn::Preview {
            return self.set_pane_at(pane, row);
        }
        let (top, page) = (self.preview.scroll, self.preview.page.max(1));
        let margin = 3.min(page / 4);
        if row >= top + margin && row + 1 + margin <= top + page {
            return;
        }
        let at = if row < top + margin {
            row.saturating_sub(margin)
        } else {
            (row + 1 + margin).saturating_sub(page)
        };
        let max = self.preview.rows.saturating_sub(page);
        self.preview.scroll = at.min(max);
    }

    /// `esc`: hides the highlights of the search in `pane` (`n`/`N` show them again).
    fn hide_pane_search(&mut self, pane: SearchIn) {
        if let Some(Some(s)) = self.pane_search_mut(pane) {
            s.hidden = true;
        }
    }

    /// Search while typing in the preview or clean mode's list: highlight the matches and
    /// show the first one from where it was when the search box opened.
    fn preview_pane_search(&mut self) {
        let pane = self.search_in;
        if let Some(at) = self.search_origin.as_ref().map(|o| o.pane_at) {
            self.set_pane_at(pane, at);
        }
        let search = Matcher::new(self.editor.text(), false).map(|matcher| PaneSearch {
            matcher,
            rows: Vec::new(),
            current: None,
            hidden: false,
            key: String::new(),
            conversation: None,
            offset: 0,
        });
        if let Some(slot) = self.pane_search_mut(pane) {
            *slot = search;
        }
        self.sync_pane_search(pane);
        self.pane_jump(pane, PaneJump::First);
    }

    /// Back to the pane and its search as they were before the search box opened.
    fn cancel_pane_search(&mut self) {
        let pane = self.search_in;
        if let Some(o) = self.search_origin.take() {
            self.set_pane_at(pane, o.pane_at);
            if let Some(slot) = self.pane_search_mut(pane) {
                *slot = o.pane_search;
            }
        }
    }

    /// `enter` in the search box of the preview or clean mode's list: keep the search,
    /// or clear it when empty.
    fn submit_pane_search(&mut self, text: &str) {
        let pane = self.search_in;
        if text.trim().is_empty() {
            if let Some(at) = self.search_origin.as_ref().map(|o| o.pane_at) {
                self.set_pane_at(pane, at);
            }
            if let Some(slot) = self.pane_search_mut(pane) {
                *slot = None;
            }
        } else if let Some(s) = self.pane_search(pane).filter(|s| s.rows.is_empty()) {
            self.status = format!("Pattern not found: {}", s.matcher.label());
        }
        self.search_origin = None;
    }

    /// `/` in clean mode: its search box, over its list.
    fn open_clean_search(&mut self) {
        self.search_in = SearchIn::Clean;
        self.search_origin = Some(SearchOrigin {
            selected: self.selected,
            offset: self.offset,
            focus: self.focus,
            search: self.search.clone(),
            matches: self.matches.clone(),
            hidden: self.search_hidden,
            pane_search: self.clean_search.clone(),
            pane_at: self.pane_at(SearchIn::Clean),
        });
        self.editor.clear();
        self.clean_searching = true;
    }

    /// Keys while clean mode's search box is open: edited like the other one.
    fn key_clean_search(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let before = self.editor.text().to_string();
        match key.code {
            KeyCode::Esc => {
                self.clean_searching = false;
                return self.cancel_pane_search();
            }
            KeyCode::Char('c') if ctrl => {
                self.clean_searching = false;
                return self.cancel_pane_search();
            }
            KeyCode::Backspace if self.editor.text().is_empty() => {
                self.clean_searching = false;
                return self.cancel_pane_search();
            }
            KeyCode::Enter => {
                let text = self.editor.text().to_string();
                push_history(&mut self.search_history, text.trim());
                self.clean_searching = false;
                return self.submit_pane_search(&text);
            }
            KeyCode::Up => self.editor.history_prev(&self.search_history),
            KeyCode::Down => self.editor.history_next(&self.search_history),
            _ => {
                edit_input(&mut self.editor, key);
            }
        }
        if self.editor.text() != before {
            self.preview_pane_search();
        }
    }

    /// Keys in the filter box: edited like the search box, enter adds the filter, and an
    /// empty enter removes them all.
    fn key_filter(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Char('c') if ctrl => self.mode = Mode::Normal,
            KeyCode::Backspace if self.editor.text().is_empty() => self.mode = Mode::Normal,
            KeyCode::Up => self.editor.history_prev(&self.filter_history),
            KeyCode::Down => self.editor.history_next(&self.filter_history),
            KeyCode::Enter => {
                // Spaces are significant in patterns; an all-blank pattern counts as empty
                let text = self.editor.text();
                let query = if text.trim().is_empty() {
                    String::new()
                } else {
                    text.to_string()
                };
                self.mode = Mode::Normal;
                match Matcher::new(&query, true) {
                    Some(filter) => {
                        push_history(&mut self.filter_history, &query);
                        self.filters.push(filter);
                        self.view_changed();
                    }
                    None if query.is_empty() => {
                        if !self.filters.is_empty() {
                            self.filters.clear();
                            self.view_changed();
                            self.status = "All filters cleared".into();
                        }
                    }
                    // A lone `!` has nothing to hide
                    None => self.status = "Empty pattern".into(),
                }
            }
            _ => {
                edit_input(&mut self.editor, key);
            }
        }
    }
}

/// Sessions' infos being read in the background, in list order (newest first).
struct Reading {
    rx: Receiver<(String, Info)>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Reading {
    fn start(todo: Vec<(String, PathBuf)>) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            for (id, path) in todo {
                // Asked to stop, or the list was read again meanwhile
                if stopped.load(Ordering::SeqCst)
                    || tx.send((id, sessions::read_info(&path))).is_err()
                {
                    return;
                }
            }
        });
        Self { rx, stop, thread }
    }
}

/// Editing keys shared by the input boxes, the same as in track's, monitor's and
/// git-graph's. Returns false for keys it doesn't handle.
fn edit_input(editor: &mut LineEditor, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left => editor.left(),
        KeyCode::Right => editor.right(),
        KeyCode::Home => editor.home(),
        KeyCode::End => editor.end(),
        KeyCode::Char('a') if ctrl => editor.home(),
        KeyCode::Char('e') if ctrl => editor.end(),
        KeyCode::Char('u') if ctrl => editor.kill_to_start(),
        KeyCode::Char('w') if ctrl => editor.delete_word(),
        KeyCode::Char(c) if !ctrl => editor.insert(c),
        _ => return false,
    }
    true
}

/// `path` with the home folder as `~`.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_string(),
    }
}

/// `name` on the PATH, if it is there.
fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// Ctrl or alt with a character. Such a key does only its own binding, never the plain
/// key's action, as in track: ctrl-q doesn't quit. (Ctrl and alt together are AltGr on
/// some keyboards, which types ordinary characters.)
fn chord(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_))
        && key.modifiers.contains(KeyModifiers::CONTROL)
            != key.modifiers.contains(KeyModifiers::ALT)
}

fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

pub fn plural(n: usize, what: &str) -> String {
    match (n, what) {
        (1, _) => format!("1 {what}"),
        (_, "entry") => format!("{n} entries"),
        _ => format!("{n} {what}s"),
    }
}

/// Bytes as people read them, like git-graph's sizes.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MiB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KiB", b as f64 / 1024.0),
        b => format!("{b} bytes"),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::sessions::testing::{A, B, Fake, reply, user};
    use ratatui::crossterm::event::KeyEventState;
    use serde_json::json;

    const C: &str = "c0c0c0c0-1111-4222-8333-444455556666";

    fn press(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: ratatui::crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
    }

    fn type_text(app: &mut App, text: &str) {
        text.chars().for_each(|c| press(app, KeyCode::Char(c)));
    }

    /// Waits for the background reading to finish.
    pub fn settle(app: &mut App) {
        let start = Instant::now();
        while app.work() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Two folders: /a/proj with an old and a new session, /b with one between them.
    pub fn fake(name: &str) -> (Fake, App) {
        let fake = Fake::new(name);
        let a = fake.root.join("a/proj");
        let b = fake.root.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
        let at = |path: &Path, secs: u64| {
            let t = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
        let old = fake.session(&a, A, &[user(&a, "old work"), reply("done")]);
        let new = fake.session(
            &a,
            C,
            &[
                user(&a, "fix the parser"),
                reply("fixed"),
                json!({"type": "custom-title", "customTitle": "Parser", "sessionId": C}),
            ],
        );
        let mid = fake.session(&b, B, &[user(&b, "write docs")]);
        at(&old, 1_000);
        at(&mid, 2_000);
        at(&new, 3_000);
        let mut app = App::new(fake.paths.clone(), false);
        settle(&mut app);
        (fake, app)
    }

    fn rows(app: &App) -> Vec<String> {
        app.rows
            .iter()
            .map(|&r| match r {
                Row::Folder(g) => {
                    let dir = app.groups[g].dir.clone().unwrap_or_default();
                    format!("[{}]", dir.rsplit('/').next().unwrap())
                }
                Row::Session(i) => app.sessions[i].title().unwrap_or("?").to_string(),
                Row::Gap => String::new(),
            })
            .collect()
    }

    #[test]
    fn sessions_are_grouped_by_folder_newest_first_and_headings_are_passed_over() {
        let (_fake, mut app) = fake("app-list");
        assert_eq!(
            rows(&app),
            ["[proj]", "Parser", "old work", "", "[b]", "write docs"]
        );
        // It starts on the newest session, and moving passes over the folders' headings
        // and the blank rows between them
        let titles = |app: &App| app.selected_session().unwrap().title().unwrap().to_string();
        assert_eq!(app.selected, 1);
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(titles(&app), "Parser");
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!((app.selected, titles(&app)), (5, "write docs".into()));
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(titles(&app), "old work");
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(titles(&app), "write docs");
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.selected, 1);
        // enter on a session resumes it; without claude it only says so
        app.claude = None;
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status, "claude isn't on the PATH");
        assert_eq!(rows(&app).len(), 6);
        // The preview reads the selected session's conversation
        assert_eq!(app.selected, 1);
        settle(&mut app);
        let conv = app.preview.conversation.clone().unwrap();
        assert_eq!(conv.prompts, 1);
        assert_eq!(app.preview.id.as_deref(), Some(C));
    }

    #[test]
    fn search_selects_matches_and_filters_hide_sessions() {
        let (_fake, mut app) = fake("app-search");
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "docs");
        assert_eq!(app.matches.len(), 1);
        assert_eq!(app.selected_session().unwrap().id, B);
        press(&mut app, KeyCode::Enter);
        // n wraps around to the only match
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.status, "Search hit BOTTOM, continuing at TOP");
        // esc hides the highlights, then removes the newest filter
        press(&mut app, KeyCode::Char('&'));
        type_text(&mut app, "!work");
        press(&mut app, KeyCode::Enter);
        assert_eq!(rows(&app), ["[proj]", "Parser", "", "[b]", "write docs"]);
        press(&mut app, KeyCode::Char('&'));
        type_text(&mut app, "a/proj");
        press(&mut app, KeyCode::Enter);
        assert_eq!(rows(&app), ["[proj]", "Parser"]);
        assert_eq!(app.shown(), 1);
        // Not from the preview, where esc leaves the focus and the filters as they are
        app.focus = Focus::Preview;
        press(&mut app, KeyCode::Esc);
        assert!(app.focus == Focus::Preview && !app.search_hidden && app.filters.len() == 2);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Esc);
        assert!(app.search_hidden && app.filters.len() == 2);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.filters.len(), 1);
        assert_eq!(app.status, "Filter removed: a/proj");
    }

    #[test]
    fn ctrl_or_alt_with_a_letter_does_only_its_own_binding() {
        let (fake, mut app) = fake("app-chords");
        let (ctrl, alt) = (KeyModifiers::CONTROL, KeyModifiers::ALT);
        let key = |app: &mut App, c: char, m: KeyModifiers| {
            app.on_key(KeyEvent::new(KeyCode::Char(c), m))
        };
        let before = rows(&app);
        // The list: not the plain key's action (ctrl-q doesn't quit, alt-t opens no title
        // box, ctrl-D asks nothing, ...)
        app.select(2);
        for (c, m) in [
            ('q', ctrl),
            ('q', alt),
            ('t', ctrl),
            ('C', alt),
            ('/', alt),
            ('D', ctrl),
            ('&', ctrl),
        ] {
            key(&mut app, c, m);
            assert!(matches!(app.mode, Mode::Normal), "{c} {m:?}");
        }
        // ctrl-f neither forks nor pages (PgDn does), and ctrl-b doesn't page up
        let at = app.selected;
        key(&mut app, 'f', ctrl);
        key(&mut app, 'b', ctrl);
        assert!(!app.quit && app.launch.is_none() && app.selected == at);
        // Deleting: ctrl-y and alt-y cancel, as any other key does
        app.select(2);
        for m in [ctrl, alt] {
            press(&mut app, KeyCode::Char('D'));
            assert!(matches!(app.mode, Mode::Delete { .. }));
            key(&mut app, 'y', m);
            assert!(matches!(app.mode, Mode::Normal));
            assert_eq!(app.status, "Cancelled");
        }
        settle(&mut app);
        assert_eq!(rows(&app), before);
        // Clean mode: ctrl-a selects neither all nor none, and ctrl-y or alt-y removes
        // nothing
        let projects = json!({"projects": {"/nowhere": {}}}).to_string();
        std::fs::write(&fake.paths.settings, &projects).unwrap();
        press(&mut app, KeyCode::Char('C'));
        key(&mut app, 'a', ctrl);
        key(&mut app, ' ', alt);
        let Mode::Clean { items, .. } = &app.mode else {
            panic!("not in clean mode")
        };
        assert!(items.iter().all(|i| i.selected));
        for m in [ctrl, alt] {
            press(&mut app, KeyCode::Enter);
            assert!(matches!(app.mode, Mode::Clean { confirm: true, .. }));
            key(&mut app, 'y', m);
            assert!(matches!(app.mode, Mode::Clean { confirm: false, .. }));
            assert_eq!(app.status, "Cancelled");
        }
        assert_eq!(
            std::fs::read_to_string(&fake.paths.settings).unwrap(),
            projects
        );
        key(&mut app, 'c', ctrl);
        assert!(app.quit && app.launch.is_none());
    }

    #[test]
    fn delete_asks_then_removes_and_title_renames() {
        let (fake, mut app) = fake("app-delete");
        // The old session in /a/proj
        app.select(2);
        press(&mut app, KeyCode::Char('D'));
        let Mode::Delete { sessions, .. } = &app.mode else {
            panic!("no question")
        };
        assert_eq!(sessions, &[A.to_string()]);
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.status, "Cancelled");
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('y'));
        assert!(
            app.status.starts_with("Deleted 1 session:"),
            "{}",
            app.status
        );
        settle(&mut app);
        assert_eq!(rows(&app), ["[proj]", "Parser", "", "[b]", "write docs"]);
        assert!(
            !fake
                .paths
                .config
                .join("projects")
                .join(&app.sessions[0].folder)
                .join(format!("{A}.jsonl"))
                .exists()
        );

        // t gives the selected session a title
        app.select(4);
        press(&mut app, KeyCode::Char('t'));
        assert!(matches!(app.mode, Mode::Title));
        type_text(&mut app, "Docs");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status, "Renamed to Docs");
        assert_eq!(rows(&app)[4], "Docs");
    }

    #[test]
    fn resume_fork_and_new_run_claude_in_the_folder() {
        let (fake, mut app) = fake("app-launch");
        let dir = fake.root.join("a/proj");
        let program = PathBuf::from("/usr/local/bin/claude");
        app.claude = None;
        app.select(1);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status, "claude isn't on the PATH");
        app.claude = Some(program.clone());
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.launch.take(),
            Some(Launch {
                program: program.clone(),
                dir: dir.clone(),
                args: vec!["--resume".into(), C.into()],
            })
        );
        app.quit = false;
        press(&mut app, KeyCode::Char('f'));
        let launch = app.launch.take().unwrap();
        assert_eq!(launch.args, ["--resume", C, "--fork-session"]);
        // A new session in the selected session's folder, with a name
        app.quit = false;
        app.select(0);
        press(&mut app, KeyCode::Char('c'));
        assert!(matches!(app.mode, Mode::NewFolder));
        assert_eq!(app.editor.text(), tilde(&dir.to_string_lossy()));
        press(&mut app, KeyCode::Enter);
        type_text(&mut app, "next step");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.launch.take(),
            Some(Launch {
                program: program.clone(),
                dir: dir.clone(),
                args: vec!["--name".into(), "next step".into()],
            })
        );
        // Or in any folder, typed relative to where claude-sessions started
        app.quit = false;
        app.cwd = fake.root.clone();
        press(&mut app, KeyCode::Char('c'));
        app.editor.set_text("nowhere");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::NewFolder));
        assert!(
            app.status.ends_with("nowhere isn't a folder"),
            "{}",
            app.status
        );
        app.editor.set_text("a/./../b/");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let launch = app.launch.take().unwrap();
        assert_eq!((launch.dir, launch.args), (fake.root.join("b"), vec![]));
        // A running session isn't resumed a second time
        app.quit = false;
        app.live.insert(
            C.to_string(),
            Live {
                pid: 1,
                status: None,
                tmux: Some("main:@1.%2".into()),
                cwd: None,
                elsewhere: true,
            },
        );
        app.select(1);
        press(&mut app, KeyCode::Enter);
        assert!(app.launch.is_none() && !app.quit);
        // Its tmux pane is another machine's: never switched to here
        assert_eq!(
            app.status,
            "It is running on another machine or in a container (pid 1 there)"
        );
        app.live.get_mut(C).unwrap().tmux = None;
        app.live.get_mut(C).unwrap().elsewhere = false;
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status, "It is running (pid 1), but not in tmux");
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.status, "It is running: rename it with /rename in it");
        press(&mut app, KeyCode::Char('D'));
        assert_eq!(app.status, "It is running: quit it first");
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn deleting_right_after_start_leaves_nothing_open() {
        // A large transcript, still being read for the preview when it is deleted: on a
        // network folder a file deleted while open would stay as a `.nfs…` file
        let fake = Fake::new("app-busy");
        let dir = fake.root.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.to_string_lossy().into_owned();
        let mut lines = vec![user(&dir, "big")];
        lines.extend((0..20_000).map(|_| reply(&"x".repeat(500))));
        fake.session(&dir, A, &lines);
        let mut app = App::new(fake.paths.clone(), false);
        // The preview starts reading it
        app.work();
        assert!(app.preview.loading());
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('y'));
        assert!(
            app.status.starts_with("Deleted 1 session"),
            "{}",
            app.status
        );
        let history = fake.paths.projects().join(sessions::folder_name(&dir));
        let left: Vec<_> = std::fs::read_dir(&history)
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty() && !history.exists(), "{left:?}");
    }

    #[test]
    fn tab_completes_folders_in_the_new_session_box() {
        let (fake, mut app) = fake("app-complete");
        for d in ["alpha", "alpine", "beta", ".hidden"] {
            std::fs::create_dir_all(fake.root.join("w").join(d)).unwrap();
        }
        std::fs::write(fake.root.join("w/alfile"), "").unwrap();
        app.cwd = fake.root.clone();
        press(&mut app, KeyCode::Char('c'));
        // As far as the folders agree, listing them; then the one left, with a slash
        app.editor.set_text("w/al");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.editor.text(), "w/alp");
        assert_eq!(app.status, "alpha  alpine");
        type_text(&mut app, "h");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.editor.text(), "w/alpha/");
        // Hidden folders only when asked for; nothing fits: it says so
        app.editor.set_text("w/");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.status, "alpha  alpine  beta");
        app.editor.set_text("w/.h");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.editor.text(), "w/.hidden/");
        app.editor.set_text("w/x");
        press(&mut app, KeyCode::Tab);
        assert!(app.status.starts_with("No folder in "), "{}", app.status);
        // enter goes on to the name, in that folder
        app.editor.set_text("w/beta");
        press(&mut app, KeyCode::Enter);
        let Mode::NewName { dir } = &app.mode else {
            panic!("no name box")
        };
        assert_eq!(dir, &fake.root.join("w/beta"));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn clean_mode_selects_and_removes() {
        let (fake, mut app) = fake("app-clean");
        std::fs::write(
            &fake.paths.settings,
            json!({"projects": {"/nowhere": {}, "/nowhere/else": {}}}).to_string(),
        )
        .unwrap();
        press(&mut app, KeyCode::Char('C'));
        let Mode::Clean { items, .. } = &app.mode else {
            panic!("not in clean mode: {}", app.status)
        };
        // Both gone folders; the history folders with no entry aren't offered: the
        // folders their sessions started in exist
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .all(|i| i.kind == clean::Kind::Gone && i.selected)
        );
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(
            app.status.starts_with("Removed 2 entries"),
            "{}",
            app.status
        );
        let text = std::fs::read_to_string(&fake.paths.settings).unwrap();
        assert_eq!(text, r#"{"projects":{}}"#);
        // The sessions stay: their folders weren't selected
        assert_eq!(app.sessions.len(), 3);
    }

    /// Draws a frame (so the panes have sizes) and returns the screen's rows.
    fn draw(
        app: &mut App,
        term: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
    ) -> Vec<String> {
        term.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn slash_in_the_preview_searches_what_it_shows() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (_fake, mut app) = fake("app-search-preview");
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        settle(&mut app);
        draw(&mut app, &mut term);
        assert_eq!(app.selected_session().unwrap().id, C);
        // The preview's conversation, not the session list
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "fixed");
        press(&mut app, KeyCode::Enter);
        assert!(app.search.is_none());
        assert_eq!(app.selected_session().unwrap().id, C);
        let s = app.preview_search.as_ref().unwrap();
        assert_eq!(s.rows.len(), 1);
        assert!(app.preview_text()[s.rows[0]].contains("fixed"));
        let screen = draw(&mut app, &mut term);
        assert!(
            screen.iter().any(|r| r.contains("/fixed  1/1")),
            "{screen:?}"
        );
        // The details are searched too (smart case: only the title matches)
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "Parser");
        press(&mut app, KeyCode::Enter);
        let s = app.preview_search.as_ref().unwrap();
        assert_eq!(s.rows.len(), 1);
        assert!(app.preview_text()[s.rows[0]].starts_with("title"));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.status, "Search hit BOTTOM, continuing at TOP");
        // esc hides the highlights, and leaves the focus where it is: ← goes back to the list
        press(&mut app, KeyCode::Esc);
        assert!(app.focus == Focus::Preview && app.preview_search.as_ref().unwrap().hidden);
        press(&mut app, KeyCode::Esc);
        assert!(app.focus == Focus::Preview);
        press(&mut app, KeyCode::Left);
        assert!(app.focus == Focus::List);
        // Another session: the search is found again in what the preview shows then
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('j'));
        settle(&mut app);
        let screen = draw(&mut app, &mut term);
        assert_eq!(app.selected_session().unwrap().id, A);
        assert!(
            screen.iter().any(|r| r.contains("/Parser  hidden")),
            "{screen:?}"
        );
        app.focus = Focus::Preview;
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.status, "Pattern not found: Parser");
    }

    #[test]
    fn a_preview_search_keeps_its_match_while_the_session_runs() {
        use crate::sessions::Live;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (_fake, mut app) = fake("app-search-running");
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        settle(&mut app);
        draw(&mut app, &mut term);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "fixed");
        press(&mut app, KeyCode::Enter);
        let row = app.preview_search.as_ref().unwrap().rows[0];
        assert_eq!(app.preview_search.as_ref().unwrap().current, Some(0));
        // It starts running: a row more in its details, above the conversation
        app.live.insert(
            C.into(),
            Live {
                pid: 42,
                status: Some("busy".into()),
                tmux: None,
                cwd: None,
                elsewhere: false,
            },
        );
        draw(&mut app, &mut term);
        let s = app.preview_search.as_ref().unwrap();
        assert_eq!((s.rows.clone(), s.current), (vec![row + 1], Some(0)));
        assert!(app.preview_text()[row + 1].contains("fixed"));
        // busy, then idle: the same match
        app.live.get_mut(C).unwrap().status = Some("idle".into());
        draw(&mut app, &mut term);
        let s = app.preview_search.as_ref().unwrap();
        assert_eq!((s.rows.clone(), s.current), (vec![row + 1], Some(0)));
    }

    #[test]
    fn help_over_clean_mode_leaves_it_as_it_was() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (fake, mut app) = fake("app-clean-help");
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let projects =
            json!({"projects": {"/nowhere": {}, "/nowhere/else": {}, "/nowhere/more": {}}});
        std::fs::write(&fake.paths.settings, projects.to_string()).unwrap();
        let settings = std::fs::read_to_string(&fake.paths.settings).unwrap();
        press(&mut app, KeyCode::Char('C'));
        draw(&mut app, &mut term);
        // One item unselected, and a search
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "more");
        press(&mut app, KeyCode::Enter);
        let state = |app: &App| match &app.mode {
            Mode::Clean {
                items,
                cursor,
                confirm,
            } => (
                items.iter().map(|i| i.selected).collect::<Vec<_>>(),
                *cursor,
                *confirm,
                app.clean_search
                    .as_ref()
                    .map(|s| (s.rows.clone(), s.hidden)),
            ),
            _ => panic!("not in clean mode"),
        };
        let before = state(&app);
        assert_eq!(before.0, [false, true, true]);
        assert!(before.3.is_some());
        // ? shows the help over clean mode, and any other key only closes it
        for key in [
            KeyCode::Enter,
            KeyCode::Char('y'),
            KeyCode::Char(' '),
            KeyCode::Char('a'),
            KeyCode::Esc,
        ] {
            press(&mut app, KeyCode::Char('?'));
            assert_eq!(app.help, Some(0));
            let screen = draw(&mut app, &mut term);
            assert!(screen.iter().any(|r| r.contains("Help")));
            assert!(screen.iter().any(|r| r.contains(" Clean ")));
            press(&mut app, key);
            assert!(app.help.is_none());
            assert_eq!(state(&app), before);
        }
        // Not while it asks to remove: ? cancels, as any other key does
        press(&mut app, KeyCode::Enter);
        assert!(state(&app).2);
        press(&mut app, KeyCode::Char('?'));
        assert!(app.help.is_none() && !state(&app).2);
        assert_eq!(app.status, "Cancelled");
        // Nor in its search box, where it is text
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Char('?'));
        assert!(app.help.is_none() && app.clean_searching);
        assert_eq!(app.editor.text(), "?");
        press(&mut app, KeyCode::Esc);
        // Nothing removed
        assert_eq!(
            std::fs::read_to_string(&fake.paths.settings).unwrap(),
            settings
        );
    }

    #[test]
    fn clean_mode_pages_like_the_lists() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (fake, mut app) = fake("app-clean-paging");
        let projects: serde_json::Map<String, serde_json::Value> = (0..40)
            .map(|i| (format!("/nowhere/{i:02}"), json!({})))
            .collect();
        let settings = json!({ "projects": projects }).to_string();
        std::fs::write(&fake.paths.settings, &settings).unwrap();
        press(&mut app, KeyCode::Char('C'));
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        draw(&mut app, &mut term);
        // The list as drawn is the page
        let page = app.clean_area.height as usize;
        let cursor = |app: &App| match &app.mode {
            Mode::Clean { cursor, .. } => *cursor,
            _ => panic!("not in clean mode"),
        };
        let last = match &app.mode {
            Mode::Clean { items, .. } => items.len() - 1,
            _ => panic!("not in clean mode"),
        };
        assert!(page > 2 && 2 * page < last);
        let ctrl = |app: &mut App, c: char| {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
        };
        ctrl(&mut app, 'd');
        assert_eq!(cursor(&app), page / 2);
        ctrl(&mut app, 'u');
        assert_eq!(cursor(&app), 0);
        press(&mut app, KeyCode::PageDown);
        assert_eq!(cursor(&app), page);
        // ctrl-f and ctrl-b don't page: PgDn and PgUp do
        ctrl(&mut app, 'f');
        assert_eq!(cursor(&app), page);
        press(&mut app, KeyCode::PageDown);
        assert_eq!(cursor(&app), 2 * page);
        ctrl(&mut app, 'b');
        press(&mut app, KeyCode::PageUp);
        press(&mut app, KeyCode::PageUp);
        assert_eq!(cursor(&app), 0);
        // Not past the last item
        press(&mut app, KeyCode::Char('G'));
        ctrl(&mut app, 'f');
        assert_eq!(cursor(&app), last);
        // Only the cursor moved: all still selected, nothing asked or removed
        let Mode::Clean { items, confirm, .. } = &app.mode else {
            panic!("not in clean mode")
        };
        assert!(!confirm && items.iter().all(|i| i.selected));
        assert_eq!(
            std::fs::read_to_string(&fake.paths.settings).unwrap(),
            settings
        );
    }

    #[test]
    fn slash_in_clean_mode_searches_its_items() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (fake, mut app) = fake("app-search-clean");
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        std::fs::write(
            &fake.paths.settings,
            json!({"projects": {"/nowhere": {}, "/nowhere/else": {}}}).to_string(),
        )
        .unwrap();
        press(&mut app, KeyCode::Char('C'));
        draw(&mut app, &mut term);
        let cursor = |app: &App| match &app.mode {
            Mode::Clean { cursor, .. } => *cursor,
            _ => panic!("not in clean mode"),
        };
        assert_eq!(cursor(&app), 0);
        // Clean mode's keys typed into its search box are only text: nothing is selected,
        // removed or asked
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "y a");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status, "Pattern not found: y a");
        let Mode::Clean { items, confirm, .. } = &app.mode else {
            panic!("not in clean mode")
        };
        assert!(!confirm && items.iter().all(|i| i.selected));
        let before = std::fs::read_to_string(&fake.paths.settings).unwrap();
        assert!(before.contains("/nowhere/else"));
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Backspace);
        assert!(!app.clean_searching);
        // The box opens over clean mode; typing moves to the matching item
        press(&mut app, KeyCode::Char('/'));
        assert!(app.clean_searching);
        type_text(&mut app, "else");
        assert_eq!(cursor(&app), 1);
        // esc in the box puts the cursor back, and clean mode stays
        press(&mut app, KeyCode::Esc);
        assert!(!app.clean_searching && cursor(&app) == 0);
        assert!(matches!(app.mode, Mode::Clean { .. }));
        press(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "nowhere");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.clean_search.as_ref().unwrap().rows, [0, 1]);
        let screen = draw(&mut app, &mut term);
        assert!(
            screen.iter().any(|r| r.contains("/nowhere  1/2")),
            "{screen:?}"
        );
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(cursor(&app), 1);
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.status, "Search hit BOTTOM, continuing at TOP");
        assert_eq!(cursor(&app), 0);
        // esc hides the highlights, then leaves clean mode, nothing removed
        press(&mut app, KeyCode::Esc);
        assert!(app.clean_search.as_ref().unwrap().hidden);
        assert!(matches!(app.mode, Mode::Clean { .. }));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
        let text = std::fs::read_to_string(&fake.paths.settings).unwrap();
        assert!(text.contains("/nowhere/else"));
    }
}
