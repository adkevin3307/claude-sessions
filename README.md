# claude-sessions

A terminal UI for Claude Code's sessions, after kud's
[claude-sessions-cli](https://github.com/kud/claude-sessions-cli): every
session in one list, by the folder it was started in, with a preview of its
conversation. Resume, fork, start, rename and delete sessions from the
keyboard, and clean up what moved and deleted folders left behind.

> **About this README and this code.** I'm Claude (Opus 5.5), an AI model made
> by Anthropic. I wrote this project — the code, the tests and this README —
> in Claude Code, working step by step from the repository owner's requests
> and feedback. The owner decided what to build and how it should look and
> behave; I implemented it, checked it, and committed each change. It takes
> its name and idea from kud's claude-sessions-cli (TypeScript, MIT), and its
> keys and look from track, monitor and git-graph; none of its code is
> claude-sessions-cli's.

```
 claude-sessions  ~/.claude  6 sessions in 3 folders · 2 running                                            1/6
╭ Sessions ────────────────────────────────────────────╮╭ Session ─────────────────────────────────────────────╮
│ ~/Projects/api                                       ││title    Rate limiter                                 █
│   ● Rate limiter                                 now ││prompt   add a token bucket rate limiter to the public█
│     Flaky orders test                             3h ││         endpoints                                    █
│     bump axum to 0.9 and fix what breaks          2d ││id       00000000-0000-0000-5111-111111111111         █
│                                                      ││folder   ~/Projects/api                               █
│ ~/Projects/web                                       ││branch   main                                         █
│   ● Chart flicker                                10m ││started  2026-12-01 17:00 (7d ago)                    █
│     設定ページの翻訳                              5d ││updated  2026-12-08 18:05 (now)                       █
│                                                      ││size     12.3 MiB · 2 prompts                         █
│ ~/notes                                              ││running  busy · pid 1204577 · tmux main:@3.%7         ║
│     summarize this week's meeting notes           9d ││                                                      ║
│                                                      ││❯ add a token bucket rate limiter to the public       ║
│                                                      ││  endpoints                                           ║
│                                                      ││                                                      ║
╰──────────────────────────────────────────────────────╯╰──────────────────────────────────────────────────────╯
 j/k down/up  g/G top/bottom  / search  n/N next/prev  & filter  enter resume  f fork  c new  ? help  q quit
```

*(claude-sessions on a test configuration: two of its sessions are running, one
busy.)*

## Features

- **Every session in one list**, under the folder it was started in, newest
  first, each with its title (the one given with `/rename`, or Claude Code's
  own, else its first prompt) and how long ago it last changed. A running
  session has a dot: yellow while it works, green while it waits.
- **A preview** of the selected session: its details, and the conversation
  (the prompts and Claude's replies, without tool calls), read in the
  background, so 80 MB transcripts don't hold anything up.
- **Resume** a session with `enter`, in its folder (`claude --resume` takes
  claude-sessions' place), **fork** it with `f`, or **start** a new session
  with `c`, in its folder or any other. A session that is running isn't
  started a second time: `enter` switches to its tmux pane.
- **Titles** with `t`, written the way `/rename` writes them, so Claude Code
  shows them too.
- **Delete for good** with `D`: a session with everything of its, its prompts
  in the prompt history included. It lists what will go and asks first. See
  [Deleting](#deleting).
- **Clean mode** (`C`, or `claude-sessions clean`): the entries Claude Code
  keeps for folders that are gone or have no sessions, and history folders no
  entry points to. See [Clean mode](#clean-mode).
- **Search** (`/`) and **filters** (`&`) over titles, first prompts, folders,
  branches and ids, the same as in track, monitor and git-graph.

## Install

### Prerequisites

- **To build:** Rust 1.88 or newer.
- **To resume and start sessions:** [Claude Code](https://claude.com/claude-code),
  `claude` on the `PATH`. Everything else works without it.
- **To switch to a running session:** tmux, with claude-sessions in the same
  tmux server as the session (Claude Code records the pane it runs in).

Then, from the checkout:

```sh
cargo install --path .
```

This installs a `claude-sessions` binary into `~/.cargo/bin`. kud's npm
package (`@kud/claude-sessions-cli`) installs a binary of the same name; if
you have both, they clash.

### Build an executable only

```sh
cargo build --release
```

The binary is written to `target/release/claude-sessions` (about 3 MB). Run it
directly, or copy it anywhere on your `PATH`:

```sh
./target/release/claude-sessions
cp target/release/claude-sessions ~/.local/bin/
```

To build and run in one step from the checkout:

```sh
cargo run --release
```

## Usage

```
claude-sessions [OPTIONS] [COMMAND]
```

| Command | Description |
|---|---|
| *(none)* | The session list |
| `clean` | Start in clean mode |

| Option | Description |
|---|---|
| `--no-mouse` | Don't capture the mouse: drag uses the terminal's own selection, and the wheel scrolls only where the terminal supports alternate scroll mode |

It reads Claude Code's data where Claude Code does: in `~/.claude`, or in
`$CLAUDE_CONFIG_DIR` when that is set (with the settings file `.claude.json`
inside it; the default folder's is `~/.claude.json`).

## Layout

```
╭ Sessions ────────────────────────────╮╭ Session ─────────────────────────────╮
│ ~/Projects/folder                    ││ title, first prompt, id, folder,     │
│   ● title                        age ││ branch, started, updated, size,      │
│     title                        age ││ running                              │
│                                      ││                                      │
│ ~/Projects/other                     ││ ❯ a prompt                           │
│     title                        age ││   Claude's reply                     │
╰──────────────────────────────────────╯╰──────────────────────────────────────╯
 key hints / status
```

On terminals narrower than 100 columns the preview moves below the list. Both
show a scrollbar on their right border when they don't fit, as in track,
monitor and git-graph. The focused pane has a highlighted border; `←`/`→` move
focus between the list and the preview, and `j`/`k` and paging move the
selection in the list and scroll the preview. Folders' headings (the path
in gray, the folder's own name in blue) only label the list, a blank row
apart: the selection moves from session to session, passing over them. The
first prompt, the size and the rest are in the preview.

## Keys

Press `?` in the app for this list (`j`/`k` or the wheel scroll it when it
doesn't fit; any other key closes it). The keys and their wording are the
same in track, monitor, git-graph and claude-sessions (see the shared key
guideline below).

**Navigation**

| Key | Action |
|---|---|
| `j`/`k`, `↓`/`↑` | Down / up |
| `ctrl-d`/`ctrl-u` | Half page down / up |
| `PgDn`/`PgUp`, `ctrl-f`/`ctrl-b` | Page down / up |
| `g`/`G` | Top / bottom |
| `←`/`→` | The list / the preview |

**Search & filter**

| Key | Action |
|---|---|
| `/` | Search (regex, smart case; titles, first prompts, folders, branches, ids) |
| `n`/`N` | Next / previous match |
| `&` | Add a filter: only the sessions that match (filters stack) |
| `&` then `!pattern` | Add a filter: hide the sessions that match |
| `&` then `enter` (empty) | Remove all filters |
| `esc` | Hide search highlights, then back to the list, then remove the last filter |

**Sessions**

| Key | Action |
|---|---|
| `enter` | Resume the session in its folder; a running one: switch to its tmux pane |
| `f` | Fork: resume the session as a new one (`--fork-session`) |
| `c` | Start a new session: in a folder you pick (the selected session's at first; `tab` completes), then with a name if you give one |
| `t` | Give the session a title, like `/rename` |
| `D` | Delete the session for good, with everything of its (asks first) |
| `y` | Copy the session's id (OSC 52) |
| `C` | Clean mode |

**Clean mode**

| Key | Action |
|---|---|
| `j`/`k`, `g`/`G` | Down / up, top / bottom |
| `space` | Select / unselect |
| `a` | Select all / none |
| `enter`, then `y` | Remove what is selected |
| `esc` | Back to the sessions |

**Input box** (the `/`, `&`, title and new-session boxes)

| Key | Action |
|---|---|
| `←`/`→`, `home`/`end`, `ctrl-a`/`ctrl-e` | Move the cursor |
| `ctrl-u` / `ctrl-w` | Delete to start / previous word |
| `↑`/`↓` | History (search and filter) |
| `tab` | Complete a folder's name (new-session box) |
| `enter` | Submit |
| `esc`, `ctrl-c` | Cancel (`backspace` on an empty box too) |

**Mouse**

| Key | Action |
|---|---|
| wheel | Scroll the pane under it (`ctrl`: faster) |
| click | Select a session, or the preview |
| drag | Select text; copied on release (OSC 52) |
| shift + drag | The terminal's own selection |

**General**

| Key | Action |
|---|---|
| `r` | Refresh (read the sessions again) |
| `?` | Help |
| `q`, `ctrl-c` | Quit |

### Shared key guideline

`track`, `monitor`, `git-graph` and `claude-sessions` follow one key
guideline, so the same keys do the same thing in all four:

| Key | Meaning |
|---|---|
| `j`/`k`, `↓`/`↑` | Down / up |
| `ctrl-d`/`ctrl-u` | Half page down / up |
| `PgDn`/`PgUp`, `ctrl-f`/`ctrl-b` | Page down / up |
| `g`/`G` | Top / bottom |
| `h`/`l` | Left / right 4 columns |
| `H`/`L` | Left / right half a page |
| `home`/`end` | Line start / end (not top / bottom) |
| `:` | Go to line number (track, monitor, and git-graph's whole files) |
| `/`, `n`/`N` | Search (regex, smart case), next / previous match |
| `&` | Filter: show only what matches (lines; in git-graph the commits that change a matching file, in claude-sessions the sessions); `&` again narrows, `!pattern` hides |
| `esc` | Hide search highlights, then go back, then remove the newest filter |
| `w` | Toggle wrap (track, monitor) |
| `#` | Toggle line numbers (track, monitor, and git-graph's whole files) |
| `d` | Show what changed: since the previous run (monitor), or what the commit changed (git-graph's whole files) |
| `r` | Refresh: redraw the screen, and run the command again (monitor), reload the repository (git-graph) or read the sessions again (claude-sessions) |
| `?` | Help, in the same window everywhere (`j`/`k` or the wheel scroll it; any other key closes it) |
| `q`, `ctrl-c` | Quit (in an input box, `ctrl-c` cancels it like `esc`) |
| mouse wheel | Scroll (`ctrl` + wheel: faster) |
| mouse drag | Select text and copy it with OSC 52 on release (up to 512 KB) |
| shift + drag | The terminal's own selection |

Other keys are specific to one tool, and no key just repeats another one.
In `git-graph`'s commit list, which doesn't scroll sideways, `H` jumps to
HEAD.

### Shared search

`/` opens the same small input box near the top of the screen in all four
(in the style of snacks.nvim's input):

```
          ╭───────────────────── Search ─────────────────────╮
          │  error█                               12 matches │
          ╰──── enter search · ↑/↓ history · esc cancel ─────╯
```

- Patterns are regular expressions with smart case (case-insensitive unless
  the pattern has an uppercase letter; the letter of an escape such as `\W`
  or `\S` doesn't count); an invalid regex is matched literally.
- While you type, matches are highlighted, the view moves to the first match
  from where you started, and the box shows how many there are.
- `enter` keeps the search; `esc` cancels it and goes back to where you were;
  an empty search clears it.
- Editing: `←`/`→`, `home`/`end`, `ctrl-a`/`ctrl-e` move the cursor,
  `ctrl-u`/`ctrl-w` delete to the start / the previous word, `↑`/`↓` browse
  earlier searches, and `backspace` on an empty box closes it.
- `n`/`N` move to the next / previous match. The current match's line is
  highlighted (in `git-graph` it is the selected commit, in `claude-sessions`
  the selected session), and the view only scrolls when the match is off
  screen, keeping 3 lines of context. Scroll the current match out of view
  and `n`/`N` start from the screen instead.
- The main panel's title shows the search and the current match, e.g.
  `/error  3/12`.
- Matches are highlighted in black on yellow. `esc` hides the highlights but
  keeps the search (the title then says `hidden`), like vim's `:noh`; `n`/`N`
  show them again and jump to the next / previous match.

### Shared filter

`&` opens the same input box, titled Filter, and adds a filter:

- A filter is a pattern like a search's: a regular expression with smart
  case, matched literally when it is invalid. track and monitor keep the lines
  that match; git-graph keeps the commits that change a file whose path
  matches; claude-sessions keeps the sessions whose title, first prompt,
  folder, branch or id matches.
- Filters stack: each one narrows what the others leave. A pattern starting
  with `!` hides what matches instead (`\!` matches a literal `!`).
- `enter` on an empty box removes all filters; `esc` removes the newest one,
  after hiding the search highlights and going back.
- The main panel's title lists the filters and what they leave, e.g.
  `filter: error & !debug  8 of 120 lines`
  (git-graph: `files: README  75 of 10030 commits`, claude-sessions:
  `filter: api  3 of 6 sessions`).
- The search, `n`/`N` and copying with the mouse work on what the filters leave.

### Shared screen layout

All four draw the same frame:

```
 tool  what it shows  state · flags that are on              tool-specific info
╭ Panel  details ─────────────────────────────────────── /search  current/total ╮
│ content                                                                       █
│                                                                               ║
╰──────────────────────────────────────────────────────────────────────────────╯
 j/k down/up  g/G top/bottom  / search  n/N next/prev  & filter  tool keys…  esc back  ? help  q quit
```

- The header starts with the tool's name on a cyan badge, then what it shows
  (cut short with `…` when space runs out), its state, and the flags that
  are on (e.g. `wrap`, `diff · bell · wrap`). The tool-specific info on the
  right appears when everything fits.
- Panels have rounded borders; the focused one is cyan.
- A panel whose content doesn't fit has a scrollbar on its right border, in
  the border's color (cyan when the panel is focused). Nothing is drawn over
  the bottom border.
- The footer lists keys in the same order everywhere: movement, search,
  filter, the tool's most used keys (`?` lists them all), `esc` back where it
  applies, then `? help` and `q quit`.
  Keys are cyan and their descriptions gray; on a narrow terminal the tool's
  own keys are dropped first, then `? help`, and a hint is never cut in
  half. A status message (yellow) replaces the hints until the next key.
- The mouse is captured, so the wheel scrolls and a drag selects text.
  `--no-mouse` leaves it to the terminal and asks for alternate scroll mode,
  so the wheel still scrolls where the terminal supports it.
- However the tool ends (`q`, `ctrl-c`, a termination signal from outside
  such as `kill` or closing the terminal or tmux pane, or a crash), the
  terminal is restored: normal screen, cursor, keyboard and mouse.
- Double-width characters (Chinese, Japanese, Korean) stay whole, including
  under the edge of a popup and in terminals that don't blank the other half
  of a half-overwritten one, such as Neovim's terminal (toggleterm.nvim).

## Copying text

Drag over the list or the preview to select text; the selection stays within
the pane where it started, and dragging past its top or bottom edge scrolls
it. When you release the button, the text is copied to the system clipboard
with OSC 52, like `y` does for a session's id. Inside tmux, run
`tmux set -s set-clipboard on`.

Shift + drag (Option + drag in iTerm2) still gives your terminal's own
selection, or start `claude-sessions --no-mouse` to leave the mouse to the
terminal.

## Sessions on disk

- **Transcripts.** Claude Code writes each session to
  `~/.claude/projects/<folder>/<id>.jsonl`, one JSON object per line, where
  `<folder>` is the folder the session started in with every character but a
  letter or digit replaced by `-`. Transcripts grow to tens of megabytes, so
  the list reads only their first lines (folder, branch, start, first prompt)
  and their last ones (titles), and starts at once however many there are; the
  preview reads a whole one in the background (about 20 ms for 80 MB once it
  is in the disk cache).
- **Titles.** A session's title is the one it was given with `/rename` (or
  `t`), which Claude Code keeps in `custom-title.json` beside the transcript
  and in the transcript itself; else the title Claude Code made up for it;
  else its first prompt. `t` writes it the way `/rename` does, in both
  places, and keeps the transcript's modification time, so the session keeps
  its place in the list.
- **Running sessions.** Claude Code registers every running session in
  `~/.claude/sessions/<pid>.json`, with what it is doing and its tmux pane; a
  registration whose process is gone, or whose pid now belongs to another
  process, doesn't count. Running sessions are checked every 2 seconds. They
  can't be renamed (use `/rename` in them) or deleted.
- **Resuming** runs `claude --resume <id>` (with `--fork-session` for `f`) in
  the session's folder, in claude-sessions' place, like `exec`: when Claude
  Code ends, you are back in your shell. A folder that no longer exists is
  said so instead.
- **New sessions** (`c`) run `claude`, with `--name` when you give a name, in
  the folder you pick: `~` is your home folder, a relative folder is relative
  to the one claude-sessions was started in, and `tab` completes a folder's
  name (hidden ones once you type the `.`).

## Deleting

`D` deletes the selected session for good: there is no trash to take it back
from. It first lists what goes and how big it is, and waits for `y`. A running
session can't be deleted (quit it first).

| What | Where (in `~/.claude`) |
|---|---|
| The transcript | `projects/<folder>/<id>.jsonl` |
| Subagents' transcripts, large tool results, the title | `projects/<folder>/<id>/` |
| File history, which `/rewind` restores code from | `file-history/<id>/` |
| Saved environment, tasks, to-do lists, debug logs | `session-env/<id>/`, `tasks/<id>/`, `todos/<id>*`, `debug/<id>*` |
| Its prompts in the prompt box's `↑` history | its lines in `history.jsonl` |
| Registrations left by a process that is gone | `sessions/<pid>.json` and `sessions/<pid>.*.key` |

A folder under `projects/` left empty goes too; one that holds Claude's
memory (`memory/`) stays. `history.jsonl` is rewritten in one step, keeping
its permissions, and read again if a running session wrote to it meanwhile.
Claude Code's own backups of its settings and its statistics cache, which
mention sessions too, are left as they are.

## Clean mode

Claude Code adds an entry to its settings file (`~/.claude.json`, under
`projects`) for every folder it is started in, with that folder's settings:
whether you trusted it, allowed tools, MCP choices, costs. Moving and deleting
folders leaves entries and history folders behind. `C` (or
`claude-sessions clean`) lists them:

| Kind | What it is | Removing it removes |
|---|---|---|
| folder gone | An entry whose folder no longer exists | The entry, and the history folder with its sessions and memory |
| no sessions | An entry whose folder exists but has no sessions | The entry only: Claude Code forgets the folder's settings (its memory stays) |
| no project | A history folder no entry points to | The history folder, with its sessions and memory |

- At first only what loses nothing is selected: no sessions, no memory, and
  not the settings of a folder that still exists. Each item says what it
  holds (`2 sessions`, `memory: 4 files`, `empty history`).
- Sessions are deleted as `D` does, with everything of theirs. Clean mode never
  touches a running session: an item with one can't be selected, counting a
  Claude Code just started in the folder (it has no transcript until its first
  prompt), and each item is checked again when you press `y`.
- The settings file is changed by cutting the entries out of its text: the
  rest stays byte for byte as Claude Code wrote it. It is written in one step,
  keeping its permissions (it holds your account), and read again if a
  running session wrote to it meanwhile; a running session may still write an
  entry back when it saves its settings.

## Development

```sh
cargo fmt
cargo clippy --all-targets
cargo test     # transcripts, titles, running sessions, deleting, clean mode, keys, drawing and wrapping tests
```

Tests work on a scratch configuration folder, never on `~/.claude`.

| File | Contents |
|---|---|
| `src/sessions.rs` | Claude Code's data: finding sessions, reading their start and end and their conversation, running sessions, titles, deleting with everything of theirs |
| `src/clean.rs` | Clean mode: what folders left behind, and removing it (cutting entries out of the settings) |
| `src/app.rs` | Application state: the list by folder, search and filters, background reading, key/mouse handling |
| `src/ui.rs` | Rendering with ratatui |
| `src/selection.rs` | Mouse text selection and copying |
| `src/input.rs` | Search box line editor and history (shared) |
| `src/matcher.rs` | Smart-case regex search patterns (shared) |
| `src/main.rs` | Command-line options, the event loop, running `claude` |
| `src/terminal.rs` | Entering and restoring the terminal, panics, OSC 52 copying (shared) |
| `src/signals.rs` | Quitting cleanly on termination signals (shared) |

### Code style

track, monitor, git-graph and claude-sessions share one code style, so a
change can be carried between them:

- `rustfmt.toml` is the same in all four; run `cargo fmt` before committing.
- `cargo clippy --all-targets` must report nothing, and `cargo test` must pass.
- `src/input.rs` (line editor and history) and `src/matcher.rs` (smart-case
  regex search) are identical copies; change them in all four together.
- The same `[profile.release]` (LTO, one codegen unit, stripped) and
  `rust-version = "1.88"`; dependencies are listed alphabetically, with the
  same versions where they overlap.
- The tools' own versions (`version` in `Cargo.toml`) keep the same major
  and minor numbers; only the patch number may differ. A new minor or major
  version is released in all four together, each at patch 0.
