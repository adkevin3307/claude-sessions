//! Rendering with ratatui, in the frame track, monitor and git-graph share.

use std::path::Path;

use chrono::{DateTime, Local, TimeZone};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Focus, Mode, Row, SearchIn, plural, size_text, tilde};
use crate::clean::{Item, Kind};
use crate::matcher::Matcher;
use crate::selection::{self, Pane, PaneLayout};
use crate::sessions::{Conversation, Footprint, Turn};

// Fixed RGB colors (not terminal theme colors, which vary) chosen to stay legible on dark
// backgrounds, including the selected-row highlight: the same as git-graph's.
const ACCENT: Color = Color::Cyan;
const DIM: Color = Color::DarkGray;
const YELLOW: Color = Color::Rgb(204, 178, 85);
const RED: Color = Color::Rgb(217, 106, 106);
const GREEN: Color = Color::Rgb(102, 187, 102);
/// Folders, like git-graph's primary branch.
const BLUE: Color = Color::Rgb(94, 149, 217);
/// What is secondary: first prompts beside titles, Claude's replies.
const GRAYED: Color = Color::Rgb(153, 153, 153);
/// Active filters, as in track's, monitor's and git-graph's panel titles.
const MAGENTA: Color = Color::Rgb(200, 115, 200);
/// The selected row, in the focused pane and in another.
const SELECTED: Color = Color::Rgb(45, 55, 75);
const SELECTED_AWAY: Color = Color::Rgb(35, 38, 45);
/// Width of the labels in the preview's details.
const LABEL: usize = 9;

pub fn draw(f: &mut Frame, app: &mut App) {
    let [header, main, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(f.area());
    app.panes.clear();
    draw_header(f, app, header);
    let (list, preview) = if main.width >= 100 {
        let [a, b] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
            .areas(main);
        (a, b)
    } else {
        let [a, b] =
            Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(main);
        (a, b)
    };
    draw_list(f, app, list);
    draw_preview(f, app, preview);
    draw_footer(f, app, footer);
    draw_selection(f.buffer_mut(), app);

    match &app.mode {
        Mode::Search => draw_search(f, app),
        Mode::Filter => draw_filter(f, app),
        Mode::Title => draw_title(f, app),
        Mode::NewFolder => draw_new_folder(f, app),
        Mode::NewName { dir } => draw_new_name(f, app, dir),
        Mode::Delete { .. } => draw_delete(f, app),
        Mode::Clean { .. } => draw_clean(f, app),
        Mode::Normal => {}
    }
    // Over everything, clean mode included
    if let Some(scroll) = app.help {
        draw_help(f, app, scroll);
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let running = app
        .sessions
        .iter()
        .filter(|s| app.live.contains_key(&s.id))
        .count();
    let mut status = vec![
        Span::raw(format!("  {}", plural(app.sessions.len(), "session"))),
        Span::styled(
            format!(" in {}", plural(app.groups.len(), "folder")),
            Style::new().fg(DIM),
        ),
    ];
    if running > 0 {
        status.push(Span::styled(
            format!(" · {running} running"),
            Style::new().fg(GREEN),
        ));
    }
    let (read, all) = app.read_progress();
    if read < all {
        status.push(Span::styled(
            format!(" · reading {}%", read * 100 / all),
            Style::new().fg(DIM),
        ));
    }
    // Like git-graph's place in the history: the selected session among those shown
    let (at, shown) = app.position();
    let right = format!("{at}/{shown} ");
    let line = header(
        "claude-sessions",
        &tilde(&app.paths.config.to_string_lossy()),
        status,
        right,
        area.width,
    );
    f.render_widget(line, area);
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::List;
    let mut title = vec![panel_name("Sessions", focused)];
    title.extend(filter_title(app));
    title.push(Span::raw(" "));
    let mut block = panel_line(title, focused);
    if let Some(title) = search_title(app) {
        block = block.title(title);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.page = inner.height.max(1) as usize;
    app.keep_visible();
    if app.rows.is_empty() {
        let msg = if app.sessions.is_empty() {
            format!(
                "no sessions in {}",
                tilde(&app.paths.projects().to_string_lossy())
            )
        } else {
            "no session passes the filters (esc removes the newest)".to_string()
        };
        f.render_widget(
            Paragraph::new(Line::styled(msg, Style::new().fg(DIM)).centered()),
            inner,
        );
    }
    let now = chrono::Utc::now().timestamp();
    let width = inner.width as usize;
    let end = (app.offset + app.page).min(app.rows.len());
    let lines: Vec<Line> = (app.offset..end)
        .map(|r| {
            let line = match app.rows[r] {
                Row::Folder(g) => folder_line(app, g, width),
                Row::Session(i) => session_line(app, i, width, now),
                Row::Gap => Line::default(),
            };
            if r == app.selected {
                line.style(Style::new().bg(if focused { SELECTED } else { SELECTED_AWAY }))
            } else {
                line
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
    draw_scroll(f, area, focused, app.offset, app.page, app.rows.len());
    app.panes.push(PaneLayout {
        pane: Pane::List,
        area: inner,
        row_offset: app.offset,
        col_offset: 0,
    });
}

/// A folder's heading, which only labels the sessions below it: its path, gray, with
/// the folder's own name in blue (gray too once the folder is gone).
fn folder_line(app: &App, g: usize, width: usize) -> Line<'static> {
    let group = &app.groups[g];
    let (path, gone) = match &group.dir {
        Some(dir) => (tilde(dir), !Path::new(dir).exists()),
        None => (group.folder.clone(), false),
    };
    let note = if gone { " (gone)" } else { "" };
    let path = fit(&path, width.saturating_sub(2 + note.len()));
    let (parent, name) = path.split_at(path.rfind('/').map_or(0, |i| i + 1));
    Line::from(vec![
        Span::raw(" "),
        Span::styled(parent.to_string(), Style::new().fg(GRAYED)),
        Span::styled(
            name.to_string(),
            Style::new().fg(if gone { GRAYED } else { BLUE }),
        ),
        Span::styled(note, Style::new().fg(DIM)),
    ])
}

/// A session: a dot while it runs (yellow busy, green idle), its title, and how long ago
/// it last changed. The preview has the rest.
fn session_line(app: &App, i: usize, width: usize, now: i64) -> Line<'static> {
    let s = &app.sessions[i];
    let mark = match app.live.get(&s.id) {
        Some(l) if l.status.as_deref() == Some("busy") => {
            Span::styled("●", Style::new().fg(YELLOW))
        }
        Some(_) => Span::styled("●", Style::new().fg(GREEN)),
        None => Span::raw(" "),
    };
    let age = format!(" {:>4} ", ago(now - s.modified));
    let room = width.saturating_sub(5 + age.width());
    let (title, style) = match s.title() {
        Some(title) => (title, Style::new()),
        None if s.info.is_none() => ("…", Style::new().fg(DIM)),
        None => ("(no prompt)", Style::new().fg(GRAYED)),
    };
    let title = fit(title, room);
    let pad = room.saturating_sub(text_width(&title));
    let is_match = !app.search_hidden && app.matches.contains(&i);
    let search = app.search.as_ref().filter(|_| is_match);
    let mut spans = vec![Span::raw("   "), mark, Span::raw(" ")];
    spans.extend(highlight(&title, search, style));
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(age, Style::new().fg(DIM)));
    Line::from(spans)
}

fn draw_preview(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Preview;
    let row = app.selected_row();
    let block = panel("Session", focused);
    let inner = block.inner(area);
    app.preview.width = inner.width;
    let width = inner.width as usize;
    let details = match row {
        Some(Row::Session(i)) => session_details(app, i, width),
        _ => Vec::new(),
    };
    // The conversation's rows, wrapped once for this session and width
    if let Some(Row::Session(i)) = row {
        let id = &app.sessions[i].id;
        let loaded = app.preview.conversation.is_some();
        let fresh = matches!(&app.preview.wrapped,
            Some((w_id, w, l, _)) if w_id == id && *w == inner.width && *l == loaded);
        if !fresh {
            let rows = conversation_rows(
                app.preview.conversation.as_deref(),
                app.preview.loading(),
                width,
            );
            app.preview.wrapped = Some((id.clone(), inner.width, loaded, rows));
        }
    }
    let conversation: &[Line] = match (row, &app.preview.wrapped) {
        (Some(Row::Session(_)), Some((_, _, _, rows))) => rows,
        _ => &[],
    };
    // Details, a blank row, then the conversation
    let gap = usize::from(!conversation.is_empty());
    let total = details.len() + gap + conversation.len();
    let page = inner.height as usize;
    let scroll = app.preview.scroll.min(total.saturating_sub(page));
    let lines: Vec<Line> = (scroll..(scroll + page).min(total))
        .map(|r| match r.checked_sub(details.len() + gap) {
            Some(c) => conversation[c].clone(),
            None => details.get(r).cloned().unwrap_or_default(),
        })
        .collect();
    app.preview.scroll = scroll;
    app.preview.rows = total;
    app.preview.page = page;
    // The search in the preview (/ while it has focus): its matches on screen, and the
    // current one's row, painted first so the text goes on top
    app.sync_pane_search(SearchIn::Preview);
    let (search, current) = pane_marks(app, SearchIn::Preview);
    let lines: Vec<Line> = match &search {
        Some(m) => lines.into_iter().map(|l| highlight_line(l, m)).collect(),
        None => lines,
    };
    let mut block = block;
    if let Some(title) = pane_search_title(app, SearchIn::Preview) {
        block = block.title(title);
    }
    f.render_widget(block, area);
    if let Some(row) = current.filter(|&r| r >= scroll && r < scroll + page) {
        let y = inner.y + (row - scroll) as u16;
        f.buffer_mut().set_style(
            Rect::new(inner.x, y, inner.width, 1),
            Style::new().bg(SELECTED),
        );
    }
    f.render_widget(Paragraph::new(lines), inner);
    draw_scroll(f, area, focused, scroll, page, total);
    app.panes.push(PaneLayout {
        pane: Pane::Preview,
        area: inner,
        row_offset: scroll,
        col_offset: 0,
    });
}

/// The details of a session, a label then a value on each row.
pub fn session_details(app: &App, i: usize, width: usize) -> Vec<Line<'static>> {
    let s = &app.sessions[i];
    let info = s.info.clone().unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let plain = Style::new();
    let mut rows: Vec<(&str, String, Style)> = Vec::new();
    match info.custom_title.as_ref().or(info.ai_title.as_ref()) {
        Some(title) => rows.push(("title", title.clone(), plain)),
        None if s.info.is_none() => rows.push(("title", "…".into(), Style::new().fg(DIM))),
        None => rows.push(("title", "(none)".into(), Style::new().fg(DIM))),
    }
    if let Some(prompt) = &info.prompt {
        rows.push(("prompt", prompt.clone(), Style::new().fg(GRAYED)));
    }
    rows.push(("id", s.id.clone(), Style::new().fg(YELLOW)));
    let dir = app.dir_of(i).map_or_else(|| s.folder.clone(), tilde);
    rows.push(("folder", dir, Style::new().fg(BLUE)));
    if let Some(branch) = &info.branch {
        rows.push(("branch", branch.clone(), plain));
    }
    if let Some(started) = info.started {
        rows.push(("started", fmt_time(started, now), plain));
    }
    rows.push(("updated", fmt_time(s.modified, now), plain));
    let prompts = app
        .preview
        .conversation
        .as_ref()
        .filter(|_| app.preview.id.as_deref() == Some(&s.id))
        .map(|c| format!(" · {}", plural(c.prompts, "prompt")))
        .unwrap_or_default();
    rows.push(("size", format!("{}{prompts}", size_text(s.size)), plain));
    if let Some(live) = app.live.get(&s.id) {
        let status = live.status.as_deref().unwrap_or("running");
        let tmux = live
            .tmux
            .as_ref()
            .map(|t| format!(" · tmux {t}"))
            .unwrap_or_default();
        let color = if status == "busy" { YELLOW } else { GREEN };
        let text = if live.elsewhere {
            format!(
                "{status} · on another machine or in a container (pid {} there)",
                live.pid
            )
        } else {
            format!("{status} · pid {}{tmux}", live.pid)
        };
        rows.push(("running", text, Style::new().fg(color)));
    }
    labeled(&rows, width)
}

/// Rows of a label and a value, the value wrapped beside the labels.
fn labeled(rows: &[(&str, String, Style)], width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (label, value, style) in rows {
        for (k, part) in wrap(value, width.saturating_sub(LABEL))
            .into_iter()
            .enumerate()
        {
            let label = if k == 0 { *label } else { "" };
            out.push(Line::from(vec![
                Span::styled(format!("{label:<LABEL$}"), Style::new().fg(DIM)),
                Span::styled(part, *style),
            ]));
        }
    }
    out
}

/// The conversation as rows: each prompt after a `❯`, Claude's replies in gray.
fn conversation_rows(
    conv: Option<&Conversation>,
    loading: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let note = |text: &str| vec![Line::styled(text.to_string(), Style::new().fg(DIM))];
    let Some(conv) = conv else {
        return note(if loading {
            "reading the conversation…"
        } else {
            "the conversation can't be read"
        });
    };
    if conv.turns.is_empty() {
        return note("no prompts yet");
    }
    let mut out = Vec::new();
    for (n, turn) in conv.turns.iter().enumerate() {
        if n > 0 {
            out.push(Line::default());
        }
        let (text, mark, style) = match turn {
            Turn::Prompt(text) => (text, "❯ ", Style::new()),
            Turn::Reply(text) => (text, "  ", Style::new().fg(GRAYED)),
        };
        for (k, row) in wrap(text, width.saturating_sub(2)).into_iter().enumerate() {
            out.push(Line::from(vec![
                Span::styled(if k == 0 { mark } else { "  " }, Style::new().fg(ACCENT)),
                Span::styled(row, style),
            ]));
        }
    }
    out
}

/// `text` broken into rows of at most `width` display columns, at spaces where it can be;
/// tabs become 4 spaces and other control characters spaces.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for para in text.split('\n') {
        let para: String = para
            .chars()
            .flat_map(|c| match c {
                '\t' => vec![' '; 4],
                c if c.is_control() => vec![' '],
                c => vec![c],
            })
            .collect();
        let para = para.trim_end();
        let mut row = String::new();
        let mut used = 0;
        // Where the row's last space is: its byte offset and the width before it
        let mut space: Option<(usize, usize)> = None;
        for g in para.graphemes(true) {
            let w = g.width();
            if used + w > width && !row.is_empty() {
                // A space that doesn't fit ends the row itself
                if g == " " {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                    space = None;
                    continue;
                }
                match space {
                    // Break at the last space, carrying the word after it over
                    Some((at, before)) if at > 0 => {
                        let rest = row[at + 1..].to_string();
                        row.truncate(at);
                        rows.push(std::mem::replace(&mut row, rest));
                        used -= before + 1;
                    }
                    _ => {
                        rows.push(std::mem::take(&mut row));
                        used = 0;
                    }
                }
                space = None;
                // The carried word may still not fit with this character
                if used + w > width && !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
            }
            if g == " " {
                space = Some((row.len(), used));
            }
            row.push_str(g);
            used += w;
        }
        rows.push(row);
    }
    rows
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let ask = |text: &str| {
        Line::styled(
            format!(" {text}"),
            Style::new().fg(Color::Black).bg(Color::Yellow),
        )
    };
    let line = match &app.mode {
        Mode::Delete { .. } => ask("Delete for good? y deletes, any other key cancels"),
        Mode::Clean { confirm: true, .. } => {
            ask("Remove what is selected for good? y removes, any other key cancels")
        }
        _ if !app.status.is_empty() => {
            Line::styled(format!(" {}", app.status), Style::new().fg(YELLOW))
        }
        Mode::Clean { .. } => footer_hints(
            &[
                ("j/k", "down/up"),
                ("/", "search"),
                ("n/N", "next/prev"),
                ("space", "select"),
                ("a", "all"),
                ("enter", "remove"),
                ("esc", "back"),
                ("?", "help"),
                ("q", "quit"),
            ],
            area.width,
        ),
        _ => {
            // The same order as track's, monitor's and git-graph's: movement, search,
            // filter, the tool's own keys, back, then help and quit
            let keys: &[(&str, &str)] = match (app.focus, app.selected_row()) {
                (Focus::Preview, _) => &[
                    ("j/k", "down/up"),
                    ("g/G", "top/bottom"),
                    ("/", "search"),
                    ("n/N", "next/prev"),
                    ("←/→", "panes"),
                    ("esc", "back"),
                    ("?", "help"),
                    ("q", "quit"),
                ],
                _ => &[
                    ("j/k", "down/up"),
                    ("g/G", "top/bottom"),
                    ("/", "search"),
                    ("n/N", "next/prev"),
                    ("&", "filter"),
                    ("enter", "resume"),
                    ("f", "fork"),
                    ("c", "new"),
                    ("t", "title"),
                    ("D", "delete"),
                    ("C", "clean"),
                    ("?", "help"),
                    ("q", "quit"),
                ],
            };
            footer_hints(keys, area.width)
        }
    };
    f.render_widget(line, area);
}

fn draw_help(f: &mut Frame, app: &mut App, scroll: u16) {
    // The same sections and wording as track's, monitor's and git-graph's help
    let rows: &[(&str, &str)] = &[
        ("Navigation", ""),
        ("j/k ↓/↑", "down / up"),
        ("ctrl-d/u", "half page down / up"),
        ("PgDn/PgUp, ctrl-f/b", "page down / up"),
        ("g/G", "top / bottom"),
        ("← / →", "the sessions / the preview"),
        ("Search & filter", ""),
        (
            "/",
            "search what the focused pane shows (regex, smart case)",
        ),
        ("", "sessions: their titles, prompts, folders and ids"),
        ("n/N", "next / previous match in the pane with focus"),
        ("&", "filter: only the sessions that match"),
        ("& !pattern", "filter: hide the sessions that match"),
        ("& enter (empty)", "remove all filters"),
        (
            "esc",
            "hide highlights, back to sessions, remove the last filter",
        ),
        ("Sessions", ""),
        (
            "enter",
            "resume it in its folder (running: switch to its tmux pane)",
        ),
        ("f", "fork: resume it as a new session"),
        ("c", "start a new session: a folder (tab completes), a name"),
        ("t", "give it a title, like /rename"),
        ("D", "delete it for good, with all of its data (asks first)"),
        ("y", "copy its id"),
        ("C", "clean mode: what moved and deleted folders left"),
        ("Clean mode", ""),
        ("j/k, g/G", "down / up, top / bottom"),
        ("ctrl-d/u, PgDn/PgUp", "half page / page down / up"),
        ("space / a", "select / select all"),
        ("/, n/N", "search its list, next / previous match"),
        ("enter, then y", "remove what is selected"),
        ("esc", "hide the highlights, then back to the sessions"),
        ("Input box", ""),
        ("←/→ home/end ctrl-a/e", "move the cursor"),
        ("ctrl-u / ctrl-w", "delete to start / previous word"),
        ("↑/↓", "history"),
        ("tab", "complete a folder (new session)"),
        ("enter", "submit"),
        ("esc, ctrl-c", "cancel"),
        ("Mouse", ""),
        ("wheel", "scroll (ctrl: faster)"),
        ("click", "select a session, or the preview"),
        ("drag", "select text; copied on release"),
        ("shift-drag", "the terminal's own selection"),
        ("General", ""),
        ("r", "refresh (read the sessions again)"),
        ("?", "help"),
        ("q, ctrl-c", "quit"),
    ];
    let lines: Vec<Line> = rows
        .iter()
        .map(|(k, v)| {
            if v.is_empty() {
                Line::styled(format!(" {k}"), Style::new().fg(ACCENT))
            } else {
                Line::from(vec![
                    Span::styled(format!("   {k:<24}"), Style::new().fg(YELLOW)),
                    Span::raw(*v),
                ])
            }
        })
        .collect();
    // The same help window as track, monitor and git-graph
    let area = centered(f.area(), 88, lines.len() as u16 + 2);
    let max = (lines.len() as u16).saturating_sub(area.height.saturating_sub(2));
    app.help_max = max;
    let title = if max > 0 {
        "Help — j/k scroll, any other key closes"
    } else {
        "Help — any key to close"
    };
    clear_popup(f, area);
    f.render_widget(
        Paragraph::new(lines)
            .scroll((scroll.min(max), 0))
            .block(panel(title, true)),
        area,
    );
}

/// What deleting removes, sorted out from the files it found.
fn draw_delete(f: &mut Frame, app: &App) {
    let Mode::Delete {
        sessions,
        footprint,
        running,
    } = &app.mode
    else {
        return;
    };
    let mut lines = Vec::new();
    for id in sessions.iter().take(6) {
        let title = app
            .sessions
            .iter()
            .find(|s| &s.id == id)
            .and_then(|s| s.title())
            .unwrap_or(id);
        lines.push(Line::from(vec![
            Span::styled(" • ", Style::new().fg(DIM)),
            Span::raw(fit(title, 56)),
        ]));
    }
    if sessions.len() > 6 {
        lines.push(Line::styled(
            format!("   and {} more", sessions.len() - 6),
            Style::new().fg(DIM),
        ));
    }
    lines.push(Line::default());
    for (what, bytes) in footprint_parts(app, footprint) {
        lines.push(Line::from(vec![
            Span::raw(format!(" {what:<38}")),
            Span::styled(format!("{:>12}", size_text(bytes)), Style::new().fg(DIM)),
        ]));
    }
    lines.push(Line::raw(format!(
        " {:<38}{:>12}",
        "their prompts in history.jsonl", footprint.prompts
    )));
    lines.push(Line::styled(
        format!(" {:<38}{:>12}", "together", size_text(footprint.bytes())),
        Style::new().fg(RED),
    ));
    if *running > 0 {
        lines.push(Line::default());
        lines.push(Line::styled(
            format!(" {} left alone: running", plural(*running, "session")),
            Style::new().fg(YELLOW),
        ));
    }
    let area = centered(f.area(), 60, lines.len() as u16 + 2);
    clear_popup(f, area);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(RED))
        .title(
            Line::styled(
                format!(" Delete {} for good ", plural(sessions.len(), "session")),
                Style::new().fg(RED),
            )
            .centered(),
        )
        .title_bottom(hint_line(&[("y", "delete"), ("any other key", "cancel")]));
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// The files of a footprint by kind, with their sizes.
fn footprint_parts(app: &App, footprint: &Footprint) -> Vec<(&'static str, u64)> {
    let projects = app.paths.projects();
    let history = app.paths.config.join("file-history");
    let mut parts: Vec<(&'static str, u64)> = Vec::new();
    for (path, bytes) in &footprint.files {
        let transcript = path.extension().is_some_and(|e| e == "jsonl")
            && path.parent().and_then(Path::parent) == Some(&projects);
        let what = if transcript {
            "transcripts"
        } else if path.starts_with(&projects) {
            "subagents and tool results"
        } else if path.starts_with(&history) {
            "file history (what /rewind restores)"
        } else {
            "environment, tasks, logs"
        };
        match parts.iter_mut().find(|(w, _)| *w == what) {
            Some((_, n)) => *n += bytes,
            None => parts.push((what, *bytes)),
        }
    }
    parts
}

fn draw_clean(f: &mut Frame, app: &mut App) {
    // The search in its list (/ in clean mode): its matches, and what its title shows
    app.sync_pane_search(SearchIn::Clean);
    let (search, _) = pane_marks(app, SearchIn::Clean);
    let search_title = pane_search_title(app, SearchIn::Clean);
    let Mode::Clean {
        items,
        cursor,
        confirm,
    } = &app.mode
    else {
        return;
    };
    let legend = [
        (
            "folder gone",
            "the entry, and its history folder (sessions, memory) unless a folder uses it",
        ),
        (
            "no sessions",
            "the entry only: Claude Code forgets the folder's settings",
        ),
        (
            "no project",
            "the history folder, with its sessions and memory",
        ),
    ];
    let area = centered(f.area(), 100, items.len() as u16 + legend.len() as u16 + 4);
    clear_popup(f, area);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(vec![
            Span::styled(" Clean ", Style::new().fg(ACCENT)),
            Span::styled(
                "Claude Code's records of folders, left behind ",
                Style::new().fg(DIM),
            ),
        ]))
        .title_bottom(hint_line(&[
            ("space", "select"),
            ("a", "all"),
            ("enter", "remove"),
            ("esc", "back"),
        ]));
    let block = match search_title {
        Some(title) => block.title(title),
        None => block,
    };
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [list, gap, notes] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(legend.len() as u16),
    ])
    .areas(inner);
    let _ = gap;
    let page = list.height.max(1) as usize;
    // No empty rows below the last item while earlier ones are scrolled away (the
    // terminal got bigger)
    let mut offset = app.clean_offset.min(items.len().saturating_sub(page));
    if *cursor < offset {
        offset = *cursor;
    } else if *cursor >= offset + page {
        offset = *cursor + 1 - page;
    }
    let width = list.width as usize;
    let rows: Vec<Line> = items
        .iter()
        .enumerate()
        .skip(offset)
        .take(page)
        .map(|(n, item)| {
            let line = clean_line(item, width);
            let line = match &search {
                Some(m) => highlight_line(line, m),
                None => line,
            };
            if n == *cursor {
                line.style(Style::new().bg(SELECTED))
            } else {
                line
            }
        })
        .collect();
    f.render_widget(Paragraph::new(rows), list);
    let notes_text: Vec<Line> = legend
        .iter()
        .map(|(kind, what)| {
            Line::from(vec![
                Span::styled(format!(" {kind:<12}"), Style::new().fg(DIM)),
                Span::styled(format!("removes {what}"), Style::new().fg(DIM)),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(notes_text), notes);
    let (selected, confirm) = (items.iter().filter(|i| i.selected).count(), *confirm);
    let summary = clean_summary(items);
    app.clean_area = list;
    app.clean_offset = offset;
    if app.clean_searching {
        draw_search(f, app);
    }
    if confirm {
        let lines = vec![Line::raw(format!(" {summary}"))];
        let area = centered(f.area(), summary.width() as u16 + 4, 3);
        clear_popup(f, area);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(RED))
            .title(
                Line::styled(
                    format!(" Remove {} for good ", plural(selected, "item")),
                    Style::new().fg(RED),
                )
                .centered(),
            )
            .title_bottom(hint_line(&[("y", "remove"), ("any other key", "cancel")]));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }
}

/// An item of clean mode: whether it is selected, what it is, where, and what it holds.
pub fn clean_line(item: &Item, width: usize) -> Line<'static> {
    let check = if item.running > 0 {
        "[-]"
    } else if item.selected {
        "[x]"
    } else {
        "[ ]"
    };
    let kind = match item.kind {
        Kind::Gone => "folder gone",
        Kind::Unused => "no sessions",
        Kind::Orphan => "no project",
    };
    let name = item
        .project
        .clone()
        .or_else(|| {
            item.history
                .as_ref()
                .map(|h| h.to_string_lossy().into_owned())
        })
        .map(|p| tilde(&p))
        .unwrap_or_default();
    let mut held = Vec::new();
    if item.running > 0 {
        held.push(format!("{} running", plural(item.running, "session")));
    } else if !item.sessions.is_empty() {
        held.push(plural(item.sessions.len(), "session"));
    }
    if item.memory > 0 {
        let files = plural(item.memory, "file");
        held.push(if item.kind == Kind::Unused {
            format!("memory stays: {files}")
        } else {
            format!("memory: {files}")
        });
    }
    if let Some(kept) = &item.kept {
        held.push(kept.clone());
    } else if item.history.is_none() {
        held.push("no history".into());
    } else if held.is_empty() {
        held.push("empty history".into());
    }
    if item.bytes > 0 && item.kind != Kind::Unused {
        held.push(size_text(item.bytes));
    }
    let held = format!(" {} ", held.join(", "));
    let fixed = 1 + 3 + 1 + 12 + held.width();
    let name = fit(&name, width.saturating_sub(fixed));
    let pad = width.saturating_sub(fixed + text_width(&name));
    let style = if item.running > 0 {
        Style::new().fg(YELLOW)
    } else if item.harmless() {
        Style::new()
    } else {
        Style::new().fg(GRAYED)
    };
    Line::from(vec![
        Span::styled(format!(" {check} "), Style::new().fg(ACCENT)),
        Span::styled(format!("{kind:<12}"), Style::new().fg(DIM)),
        Span::styled(name, style),
        Span::raw(" ".repeat(pad)),
        Span::styled(held, Style::new().fg(DIM)),
    ])
}

/// What removing the selected items does, in one line.
fn clean_summary(items: &[Item]) -> String {
    let chosen: Vec<&Item> = items.iter().filter(|i| i.selected).collect();
    let entries = chosen.iter().filter(|i| i.project.is_some()).count();
    // What goes with the history folders that go
    let going: Vec<&&Item> = chosen
        .iter()
        .filter(|i| i.history.is_some() && i.kind != Kind::Unused)
        .collect();
    let sessions: usize = going.iter().map(|i| i.sessions.len()).sum();
    let prompts: usize = going.iter().map(|i| i.prompts).sum();
    let bytes: u64 = going.iter().map(|i| i.bytes).sum();
    let mut parts = Vec::new();
    if entries > 0 {
        parts.push(format!("{} from the settings", plural(entries, "entry")));
    }
    if !going.is_empty() {
        let mut held = vec![plural(sessions, "session")];
        if prompts > 0 {
            held.push(plural(prompts, "prompt"));
        }
        held.push(size_text(bytes));
        parts.push(format!(
            "{} ({})",
            plural(going.len(), "history folder"),
            held.join(", ")
        ));
    }
    parts.join(" and ")
}

/// The search box, the same as track's, monitor's and git-graph's.
fn draw_search(f: &mut Frame, app: &App) {
    // The matches in what it searches
    let found = match app.search_in {
        SearchIn::List => app.matches.len(),
        pane => app.pane_search(pane).map_or(0, |s| s.rows.len()),
    };
    let info = (!app.editor.text().is_empty()).then(|| match found {
        0 => Span::styled("no match", Style::new().fg(RED)),
        1 => Span::styled("1 match", Style::new().fg(DIM)),
        n => Span::styled(format!("{n} matches"), Style::new().fg(DIM)),
    });
    draw_input(
        f,
        "Search",
        "\u{f002}",
        app.editor.text(),
        app.editor.cursor(),
        info,
        &[("enter", "search"), ("↑/↓", "history"), ("esc", "cancel")],
    );
}

/// The filter box, the same as track's, monitor's and git-graph's.
fn draw_filter(f: &mut Frame, app: &App) {
    draw_input(
        f,
        "Filter",
        "\u{f0b0}",
        app.editor.text(),
        app.editor.cursor(),
        None,
        &[
            ("enter", "add"),
            ("!pat", "exclude"),
            ("empty", "clear all"),
            ("esc", "cancel"),
        ],
    );
}

fn draw_title(f: &mut Frame, app: &App) {
    draw_input(
        f,
        "Session title",
        "\u{f040}",
        app.editor.text(),
        app.editor.cursor(),
        None,
        &[("enter", "save"), ("esc", "cancel")],
    );
}

/// The first new-session box: the folder to start in, said so when it isn't one.
fn draw_new_folder(f: &mut Frame, app: &App) {
    let text = app.editor.text();
    let info = (!text.trim().is_empty() && !app.new_folder(text).is_dir())
        .then(|| Span::styled("not a folder", Style::new().fg(RED)));
    draw_input(
        f,
        "New session in",
        "\u{f07c}",
        text,
        app.editor.cursor(),
        info,
        &[("enter", "next"), ("tab", "complete"), ("esc", "cancel")],
    );
}

/// The second new-session box: its name, if any.
fn draw_new_name(f: &mut Frame, app: &App, dir: &Path) {
    let dir = tilde(&dir.to_string_lossy());
    let info = Span::styled(fit(&format!("in {dir}"), 28), Style::new().fg(DIM));
    draw_input(
        f,
        "New session",
        "\u{f067}",
        app.editor.text(),
        app.editor.cursor(),
        Some(info),
        &[("enter", "start"), ("empty", "no name"), ("esc", "cancel")],
    );
}

/// The filters and how many sessions they leave, for the Sessions title (like track's
/// filters in its Log title).
fn filter_title(app: &App) -> Vec<Span<'static>> {
    if app.filters.is_empty() {
        return Vec::new();
    }
    let labels: Vec<String> = app.filters.iter().map(Matcher::label).collect();
    vec![
        Span::styled(
            format!("  filter: {}", labels.join(" & ")),
            Style::new().fg(MAGENTA),
        ),
        Span::styled(
            format!(
                "  {} of {}",
                app.shown(),
                plural(app.sessions.len(), "session")
            ),
            Style::new().fg(DIM),
        ),
    ]
}

/// Highlights every match of `matcher` in `line`, keeping its colors, like track's
/// search highlights. Matching runs on the line's whole text, so a match may cross colors.
fn highlight_line(line: Line<'static>, matcher: &Matcher) -> Line<'static> {
    let plain: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let ranges = matcher.find_ranges(&plain);
    if ranges.is_empty() {
        return line;
    }
    let found = Style::new().fg(Color::Black).bg(Color::Yellow);
    let mut spans = Vec::with_capacity(line.spans.len() + ranges.len() * 2);
    let mut range = 0;
    let mut span_start = 0;
    for span in &line.spans {
        let text = span.content.as_ref();
        let span_end = span_start + text.len();
        let mut pos = span_start;
        while pos < span_end {
            while range < ranges.len() && ranges[range].end <= pos {
                range += 1;
            }
            let (end, lit) = match ranges.get(range) {
                Some(r) if r.start <= pos => (r.end.min(span_end), true),
                Some(r) => (r.start.min(span_end), false),
                None => (span_end, false),
            };
            let style = if lit {
                span.style.patch(found)
            } else {
                span.style
            };
            spans.push(Span::styled(
                text[pos - span_start..end - span_start].to_string(),
                style,
            ));
            pos = end;
        }
        span_start = span_end;
    }
    Line::from(spans).style(line.style)
}

/// The search of the preview or of clean mode's list, for the right of its title: like
/// the session list's (see [`search_title`]), while its search box isn't open.
fn pane_search_title(app: &App, pane: SearchIn) -> Option<Line<'static>> {
    let typing = match pane {
        SearchIn::Clean => app.clean_searching,
        _ => matches!(app.mode, Mode::Search) && app.search_in == pane,
    };
    if typing {
        return None;
    }
    let search = app.pane_search(pane)?;
    let count = match (app.pane_cursor(pane), search.rows.len()) {
        _ if search.hidden => "hidden".to_string(),
        (_, 0) => "no match".to_string(),
        (Some(i), n) => format!("{}/{n}", i + 1),
        (None, 1) => "1 match".to_string(),
        (None, n) => format!("{n} matches"),
    };
    let style = if search.hidden { DIM } else { YELLOW };
    Some(
        Line::from(vec![
            Span::styled(
                format!(" /{}", search.matcher.label()),
                Style::new().fg(style),
            ),
            Span::styled(format!("  {count} "), Style::new().fg(DIM)),
        ])
        .right_aligned(),
    )
}

/// What the search in `pane` highlights (nothing once esc hid it), and the current
/// match's row.
fn pane_marks(app: &App, pane: SearchIn) -> (Option<Matcher>, Option<usize>) {
    match app.pane_search(pane).filter(|s| !s.hidden) {
        Some(s) => (
            Some(s.matcher.clone()),
            app.pane_cursor(pane).and_then(|i| s.rows.get(i).copied()),
        ),
        None => (None, None),
    }
}

/// The search and the current match for the Sessions title; dimmed while the
/// highlights are hidden.
fn search_title(app: &App) -> Option<Line<'static>> {
    let search = app
        .search
        .as_ref()
        .filter(|_| !matches!(app.mode, Mode::Search))?;
    let count = match (app.match_position(), app.matches.len()) {
        _ if app.search_hidden => "hidden".to_string(),
        (_, 0) => "no match".to_string(),
        (Some(i), n) => format!("{}/{n}", i + 1),
        (None, 1) => "1 match".to_string(),
        (None, n) => format!("{n} matches"),
    };
    let style = if app.search_hidden { DIM } else { YELLOW };
    Some(
        Line::from(vec![
            Span::styled(format!(" /{}", search.label()), Style::new().fg(style)),
            Span::styled(format!("  {count} "), Style::new().fg(DIM)),
        ])
        .right_aligned(),
    )
}

/// Records the selected pane's rows and highlights the selection.
fn draw_selection(buf: &mut Buffer, app: &mut App) {
    app.resolve_drag();
    let Some(mut sel) = app.selection.take() else {
        return;
    };
    if let Some(layout) = app.panes.iter().find(|p| p.pane == sel.pane).copied() {
        let a = layout.area;
        for y in a.y..a.bottom() {
            let row = layout.row_offset + (y - a.y) as usize;
            sel.rows.insert(row, selection::screen_row(buf, a, y));
        }
        selection::highlight(buf, &layout, &sel, |row| sel.rows.get(&row).cloned());
    }
    app.selection = Some(sel);
}

fn panel(title: &str, focused: bool) -> Block<'_> {
    panel_line(vec![panel_name(title, focused), Span::raw(" ")], focused)
}

/// A panel's name at the start of its title, cyan when it has focus.
fn panel_name(name: &str, focused: bool) -> Span<'static> {
    let style = if focused {
        Style::new().fg(ACCENT)
    } else {
        Style::new()
    };
    Span::styled(format!(" {name}"), style)
}

/// A panel whose title is made of `spans`.
fn panel_line<'a>(spans: Vec<Span<'a>>, focused: bool) -> Block<'a> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { ACCENT } else { DIM }))
        .title(Line::from(spans))
}

/// Key hints for a popup's bottom border: `key what · key what`.
fn hint_line(hints: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, (k, v)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::new().fg(DIM)));
        }
        spans.push(Span::styled(k.to_string(), Style::new().fg(ACCENT)));
        spans.push(Span::styled(format!(" {v}"), Style::new().fg(DIM)));
    }
    spans.push(Span::raw(" "));
    Line::from(spans).centered()
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Footer key hints, the same in track, monitor, git-graph and claude-sessions: movement,
/// search, the tool's own keys, then `esc back`, `? help` and `q quit` last. When the line
/// is too narrow, the hints before those last ones are dropped from the end backwards (the
/// tool's own keys first), so back, help and quit stay visible as long as they fit.
fn footer_hints(keys: &[(&str, &str)], width: u16) -> Line<'static> {
    let hint_width = |(k, v): &(&str, &str)| Line::raw(*k).width() + Line::raw(*v).width() + 3;
    // A leading space and two between hints: no trailing spaces needed
    let needed =
        |keys: &[(&str, &str)]| keys.iter().map(hint_width).sum::<usize>().saturating_sub(1);
    let mut keys = keys.to_vec();
    let last = keys
        .iter()
        .rev()
        .take_while(|(k, _)| matches!(*k, "esc" | "?" | "q"))
        .count();
    while keys.len() > last && needed(&keys) > width as usize {
        keys.remove(keys.len() - last - 1);
    }
    // Too narrow even for those: back, then help, then quit go (never half a hint)
    while !keys.is_empty() && needed(&keys) > width as usize {
        keys.remove(0);
    }
    let mut spans = vec![Span::raw(" ")];
    for (k, v) in keys {
        spans.push(Span::styled(k.to_string(), Style::new().fg(ACCENT)));
        spans.push(Span::styled(format!(" {v}  "), Style::new().fg(DIM)));
    }
    Line::from(spans)
}

/// A scrollbar on the right border of a panel, the same in track, monitor, git-graph and
/// claude-sessions. It takes the border's color (cyan when the panel is focused) and is
/// drawn only when the content doesn't fit.
fn draw_scroll(
    f: &mut Frame,
    panel: Rect,
    focused: bool,
    offset: usize,
    visible: usize,
    total: usize,
) {
    if total <= visible || panel.height < 3 {
        return;
    }
    let style = Style::new().fg(if focused { ACCENT } else { DIM });
    let mut state = ScrollbarState::new(total - visible)
        .position(offset)
        .viewport_content_length(visible);
    f.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .thumb_style(style)
            .track_style(style),
        panel.inner(Margin {
            vertical: 1,
            horizontal: 0,
        }),
        &mut state,
    );
}

/// A one-line input box: rounded border, centered title, icon, block cursor,
/// optional info on the right and key hints in the bottom border.
fn draw_input(
    f: &mut Frame,
    title: &str,
    icon: &str,
    text: &str,
    cursor: usize,
    info: Option<Span<'static>>,
    hints: &[(&str, &str)],
) -> Option<Rect> {
    let full = f.area();
    let width = full.width.saturating_sub(4).min(60);
    if width < 10 || full.height < 3 {
        return None;
    }
    let area = Rect {
        x: full.x + (full.width - width) / 2,
        y: full.y + 2.min(full.height - 3),
        width,
        height: 3,
    };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::styled(format!(" {title} "), Style::new().fg(ACCENT)).centered())
        .title_bottom(hint_line(hints));
    let inner = block.inner(area);
    clear_popup(f, area);
    f.render_widget(block, area);

    let info_width = info.as_ref().map_or(0, |s| s.width() as u16 + 1);
    let [input, info_area] =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(info_width)]).areas(inner);
    // Keep the cursor in view: drop characters from the start of long input
    let room = (input.width as usize).saturating_sub(4);
    let (mut before, after) = text.split_at(cursor);
    while Line::raw(before).width() > room {
        let mut chars = before.chars();
        chars.next();
        before = chars.as_str();
    }
    let mut after_chars = after.chars();
    let spans = vec![
        Span::styled(format!(" {icon} "), Style::new().fg(ACCENT)),
        Span::raw(before.to_string()),
        match after_chars.next() {
            Some(c) => Span::styled(c.to_string(), Style::new().reversed()),
            None => Span::styled("█", Style::new().fg(ACCENT)),
        },
        Span::raw(after_chars.as_str().to_string()),
    ];
    f.render_widget(Line::from(spans), input);
    if let Some(info) = info {
        f.render_widget(Line::from(info).right_aligned(), info_area);
    }
    Some(area)
}

/// Split `text` into spans, emphasizing the matches of `search`.
fn highlight(text: &str, search: Option<&Matcher>, base: Style) -> Vec<Span<'static>> {
    let Some(search) = search else {
        return vec![Span::styled(text.to_string(), base)];
    };
    let mut spans = Vec::new();
    let mut pos = 0;
    for r in search.find_ranges(text) {
        spans.push(Span::styled(text[pos..r.start].to_string(), base));
        spans.push(Span::styled(
            text[r.clone()].to_string(),
            Style::new().fg(Color::Black).bg(Color::Yellow),
        ));
        pos = r.end;
    }
    spans.push(Span::styled(text[pos..].to_string(), base));
    spans
}

/// Display width of `s`, per grapheme cluster as ratatui draws it.
fn text_width(s: &str) -> usize {
    s.graphemes(true).map(UnicodeWidthStr::width).sum()
}

/// The header line, the same in track, monitor, git-graph and claude-sessions: the tool's
/// name, then `source` (cut short with "…" when space runs out), then `status`, and
/// `right` at the right edge when everything fits.
fn header(
    name: &str,
    source: &str,
    status: Vec<Span<'static>>,
    right: String,
    width: u16,
) -> Line<'static> {
    let width = width as usize;
    let badge = format!(" {name} ");
    let fixed = badge.width() + 1 + status.iter().map(Span::width).sum::<usize>();
    let mut spans = vec![
        Span::styled(badge, Style::new().bg(ACCENT).fg(Color::Black)),
        Span::raw(" "),
        Span::raw(fit(source, width.saturating_sub(fixed))),
    ];
    spans.extend(status);
    let used: usize = spans.iter().map(Span::width).sum();
    let right_width = right.width();
    if used + 1 + right_width <= width {
        spans.push(Span::raw(" ".repeat(width - used - right_width)));
        spans.push(Span::styled(right, Style::new().fg(DIM)));
    }
    Line::from(spans)
}

/// `text` cut to at most `width` display columns, ending in "…" when it was cut. Widths
/// are measured per grapheme cluster, the way ratatui draws them. The same in track,
/// monitor, git-graph and claude-sessions.
fn fit(text: &str, width: usize) -> String {
    let total: usize = text.graphemes(true).map(UnicodeWidthStr::width).sum();
    if total <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        let w = g.width();
        if used + w + 1 > width {
            break;
        }
        out.push_str(g);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// Clears `area` for a popup (search box, help, picker). A double-width character (CJK)
/// half under the popup's left edge is replaced by a space: a terminal can't show half
/// of it, and ratatui would print it whole, over the popup's left border. The same in
/// track, monitor, git-graph and claude-sessions.
fn clear_popup(f: &mut Frame, area: Rect) {
    f.render_widget(Clear, area);
    let buf = f.buffer_mut();
    if area.x > buf.area.x {
        for y in area.top()..area.bottom() {
            let cell = &mut buf[(area.x - 1, y)];
            if cell.symbol().width() > 1 {
                cell.set_symbol(" ");
            }
        }
    }
}

/// How long ago, in a few characters: `now`, `5m`, `3h`, `2d`, `4mo`, `1y`.
fn ago(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        86400..2_592_000 => format!("{}d", s / 86400),
        2_592_000..31_536_000 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

fn relative(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        86400..2_592_000 => format!("{}d ago", s / 86400),
        2_592_000..31_536_000 => format!("{}mo ago", s / 2_592_000),
        _ => format!("{}y ago", s / 31_536_000),
    }
}

/// A time in the local time zone, and how long ago it was.
fn fmt_time(secs: i64, now: i64) -> String {
    match Local.timestamp_opt(secs, 0).single() {
        Some(t) => {
            let t: DateTime<Local> = t;
            format!("{} ({})", t.format("%Y-%m-%d %H:%M"), relative(now - secs))
        }
        None => secs.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{fake, settle};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn a_narrow_footer_drops_the_tools_own_keys_before_back_help_and_quit() {
        // The keys a footer shows at a width
        let shown = |keys: &[(&str, &str)], width: u16| -> Vec<String> {
            let line = footer_hints(keys, width);
            line.spans
                .iter()
                .skip(1)
                .step_by(2)
                .map(|s| s.content.to_string())
                .collect()
        };
        // git-graph's whole file, 145 columns wide
        let whole = [
            ("j/k", "down/up"),
            ("g/G", "top/bottom"),
            ("/", "search"),
            ("n/N", "next/prev"),
            (":", "go to line"),
            ("d", "changes"),
            ("f", "diff"),
            ("z", "zen"),
            ("#", "numbers"),
            ("tab", "next file"),
            ("esc", "back"),
            ("?", "help"),
            ("q", "quit"),
        ];
        assert_eq!(shown(&whole, 145).len(), whole.len());
        // Half a 252-column window: the tool's own keys go first, from the end
        for width in [124, 127] {
            let keys = [
                "j/k", "g/G", "/", "n/N", ":", "d", "f", "z", "esc", "?", "q",
            ];
            assert_eq!(shown(&whole, width), keys);
        }
        // Then search and movement; back, help and quit last, in that order
        assert_eq!(shown(&whole, 60), ["j/k", "g/G", "esc", "?", "q"]);
        assert_eq!(shown(&whole, 25), ["esc", "?", "q"]);
        assert_eq!(shown(&whole, 24), ["?", "q"]);
        assert_eq!(shown(&whole, 14), ["q"]);
        assert!(shown(&whole, 6).is_empty());
        // Without esc back, help and quit stay the longest
        let plain = [
            ("j/k", "down/up"),
            ("g/G", "top/bottom"),
            ("/", "search"),
            ("n/N", "next/prev"),
            ("&", "filter"),
            ("w", "wrap"),
            ("?", "help"),
            ("q", "quit"),
        ];
        assert_eq!(shown(&plain, 60), ["j/k", "g/G", "/", "?", "q"]);
        // Without help, back and quit do
        let clean = [
            ("j/k", "down/up"),
            ("/", "search"),
            ("n/N", "next/prev"),
            ("space", "select"),
            ("a", "all"),
            ("enter", "remove"),
            ("esc", "back"),
            ("q", "quit"),
        ];
        assert_eq!(shown(&clean, 60), ["j/k", "/", "n/N", "esc", "q"]);
        // A footer of quit alone, as long as it fits
        assert_eq!(shown(&[("q", "quit")], 7), ["q"]);
        assert!(shown(&[("q", "quit")], 6).is_empty());
    }

    #[test]
    fn the_clean_question_names_only_what_goes() {
        let item = |kind, project: Option<&str>, history: bool, sessions: usize| Item {
            kind,
            project: project.map(str::to_string),
            folder: String::new(),
            history: history.then(|| "/h".into()),
            kept: None,
            sessions: vec![],
            running: 0,
            memory: 0,
            prompts: 0,
            bytes: 1024 * sessions as u64,
            selected: true,
        };
        let orphan = item(Kind::Orphan, None, true, 1);
        let gone = item(Kind::Gone, Some("/p"), false, 0);
        assert_eq!(
            clean_summary(std::slice::from_ref(&orphan)),
            "1 history folder (0 sessions, 1.0 KiB)"
        );
        assert_eq!(
            clean_summary(std::slice::from_ref(&gone)),
            "1 entry from the settings"
        );
        assert_eq!(
            clean_summary(&[gone, orphan]),
            "1 entry from the settings and 1 history folder (0 sessions, 1.0 KiB)"
        );
    }

    #[test]
    fn wrap_breaks_at_spaces_and_keeps_wide_characters_whole() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("ab 中文中文", 5), ["ab", "中文", "中文"]);
        assert_eq!(wrap("a\n\n\tb", 9), ["a", "", "    b"]);
        // A word carried over that still doesn't fit with the next character
        assert_eq!(wrap("a bcdefg", 4), ["a", "bcde", "fg"]);
        assert_eq!(wrap("", 4), [""]);
    }

    fn screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn draws_the_list_the_preview_and_the_popups() {
        let (fake, mut app) = fake("ui-draw");
        // Folders are shown from the scratch folder, wherever that is
        let root = tilde(&fake.root.to_string_lossy());
        let root = format!("│ {}", &root[..root.len().min(20)]);
        app.preview.page = 0;
        // It starts on the newest session, whose conversation is read
        settle(&mut app);
        let rows = screen(&mut app, 120, 24);
        let all = rows.join("\n");
        assert!(rows[0].starts_with(" claude-sessions "), "{all}");
        assert!(rows[0].contains("3 sessions in 2 folders"), "{all}");
        // A folder's heading is its path; a session's row its title and age, without
        // the first prompt or the size (the preview has them)
        let list: Vec<String> = rows.iter().map(|r| r.chars().take(60).collect()).collect();
        let at = |text: &str| list.iter().position(|r| r.contains(text)).unwrap();
        assert!(list[at("Parser")].trim_end().ends_with("56y │"), "{list:?}");
        assert!(
            !list
                .iter()
                .any(|r| r.contains("fix the parser") || r.contains("bytes"))
        );
        assert!(list[at("Parser") - 1].starts_with(&root), "{list:?}");
        // A blank row between folders
        assert_eq!(
            list[at("old work") + 1].trim(),
            "│                                                          │".trim()
        );
        assert!(list[at("old work") + 2].starts_with(&root), "{list:?}");
        assert!(all.contains("title    Parser"), "{all}");
        assert!(all.contains("❯ fix the parser"), "{all}");
        assert!(all.contains("  fixed"), "{all}");
        assert!(all.contains("size     "), "{all}");
        assert!(all.contains("1 prompt"), "{all}");
        assert!(rows[23].contains("enter resume"), "{all}");

        // The question before deleting
        app.on_key(key('D'));
        let all = screen(&mut app, 120, 24).join("\n");
        assert!(all.contains("Delete 1 session for good"), "{all}");
        assert!(all.contains("transcripts"), "{all}");
        assert!(all.contains("Delete for good? y deletes"), "{all}");
        app.on_key(key('n'));
        let rows = screen(&mut app, 120, 24);
        assert_eq!(rows[23].trim_end(), " Cancelled");

        // Narrow: the list above the preview, and the footer keeps help and quit; k
        // stays on the first session rather than going to its folder's heading
        app.on_key(key('k'));
        let rows = screen(&mut app, 60, 30);
        assert!(
            rows[29].trim_end().ends_with("? help  q quit"),
            "{}",
            rows[29]
        );
        assert!(
            rows[1].starts_with("╭ Sessions") && rows[15].starts_with("╭ Session "),
            "{rows:?}"
        );
    }

    #[test]
    fn every_screen_draws_at_any_size() {
        use crate::app::Mode;
        use crate::sessions::Live;
        let (fake, mut app) = fake("ui-sizes");
        // One session running here, one on another machine
        let ids: Vec<String> = app.sessions.iter().map(|s| s.id.clone()).collect();
        let live = |elsewhere| Live {
            pid: 42,
            status: Some("busy".into()),
            tmux: Some("main:@1.%2".into()),
            cwd: None,
            elsewhere,
        };
        app.live.insert(ids[0].clone(), live(false));
        app.live.insert(ids[1].clone(), live(true));
        let item = |kind, project: Option<&str>, kept: Option<&str>, running| Item {
            kind,
            project: project.map(str::to_string),
            folder: "-gone".into(),
            history: kept.is_none().then(|| fake.root.join("h")),
            kept: kept.map(str::to_string),
            sessions: vec![],
            running,
            memory: 2,
            prompts: 3,
            bytes: 4096,
            selected: running == 0,
        };
        let items = vec![
            item(
                Kind::Gone,
                Some("/gone/my_app"),
                Some("history kept: /gone/my-app uses it"),
                0,
            ),
            item(Kind::Gone, Some("/gone/busy"), None, 1),
            item(Kind::Orphan, None, None, 0),
            item(Kind::Unused, Some("/here"), None, 0),
        ];
        let sizes = [
            (1, 1),
            (2, 2),
            (5, 3),
            (12, 4),
            (20, 6),
            (40, 10),
            (59, 12),
            (80, 24),
            (100, 30),
            (200, 5),
            (3, 60),
        ];
        // A screen: its name, and how to open it
        type Open = Box<dyn Fn(&mut App)>;
        let mut screens: Vec<(&str, Open)> = vec![
            ("list", Box::new(|_| {})),
            (
                "preview of a session running elsewhere",
                Box::new(|a: &mut App| {
                    a.on_key(key('j'));
                }),
            ),
            ("help", Box::new(|a: &mut App| a.on_key(key('?')))),
            (
                "search",
                Box::new(|a: &mut App| {
                    a.on_key(key('/'));
                    a.on_key(key('x'));
                }),
            ),
            (
                "a search in the preview",
                Box::new(|a: &mut App| {
                    a.on_key(ratatui::crossterm::event::KeyEvent::from(
                        ratatui::crossterm::event::KeyCode::Right,
                    ));
                    a.on_key(key('/'));
                    a.on_key(key('e'));
                    a.on_key(ratatui::crossterm::event::KeyEvent::from(
                        ratatui::crossterm::event::KeyCode::Enter,
                    ));
                }),
            ),
            ("filter", Box::new(|a: &mut App| a.on_key(key('&')))),
            ("new folder", Box::new(|a: &mut App| a.on_key(key('c')))),
            (
                "new name",
                Box::new(|a: &mut App| {
                    a.on_key(key('c'));
                    a.on_key(ratatui::crossterm::event::KeyEvent::from(
                        ratatui::crossterm::event::KeyCode::Enter,
                    ));
                    assert!(matches!(a.mode, Mode::NewName { .. }));
                }),
            ),
            // The session that isn't running
            (
                "title",
                Box::new(|a: &mut App| {
                    a.on_key(key('j'));
                    a.on_key(key('t'));
                    assert!(matches!(a.mode, Mode::Title));
                }),
            ),
            (
                "delete question",
                Box::new(|a: &mut App| {
                    a.on_key(key('j'));
                    a.on_key(key('D'));
                    assert!(matches!(a.mode, Mode::Delete { .. }));
                }),
            ),
        ];
        let searched = items.clone();
        screens.push((
            "clean",
            Box::new(move |a: &mut App| {
                a.mode = Mode::Clean {
                    items: items.clone(),
                    cursor: 1,
                    confirm: false,
                };
            }),
        ));
        screens.push((
            "clean mode's search",
            Box::new(move |a: &mut App| {
                a.mode = Mode::Clean {
                    items: searched.clone(),
                    cursor: 1,
                    confirm: false,
                };
                a.on_key(key('/'));
                a.on_key(key('g'));
            }),
        ));
        for (name, open) in &screens {
            for &(w, h) in &sizes {
                app.mode = Mode::Normal;
                app.clean_searching = false;
                app.focus = Focus::List;
                app.on_key(key('g'));
                open(&mut app);
                let rows = screen(&mut app, w, h);
                assert_eq!(rows.len(), h as usize, "{name} at {w}x{h}");
            }
        }
        // What the new rows say, where there is room
        app.mode = Mode::Normal;
        app.on_key(key('G'));
        let all = screen(&mut app, 160, 30).join("\n");
        assert!(
            all.contains("on another machine or in a container (pid 42 there)"),
            "{all}"
        );
        screens.last().unwrap().1(&mut app);
        let all = screen(&mut app, 160, 30).join("\n");
        assert!(all.contains("history kept: /gone/my-app uses it"), "{all}");
        assert!(all.contains("[-] folder gone /gone/busy"), "{all}");
        // The question, at every size too
        if let Mode::Clean { confirm, .. } = &mut app.mode {
            *confirm = true;
        }
        for &(w, h) in &sizes {
            screen(&mut app, w, h);
        }
        let all = screen(&mut app, 160, 30).join("\n");
        assert!(all.contains("Remove 3 items for good"), "{all}");
        assert!(
            all.contains(
                "2 entries from the settings and 1 history folder (0 sessions, 3 prompts, 4.0 KiB)"
            ),
            "{all}"
        );
    }

    fn key(c: char) -> ratatui::crossterm::event::KeyEvent {
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c))
    }
}
