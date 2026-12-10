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
  entry points to, never one a folder that exists may own. See
  [Clean mode](#clean-mode).
- **Every change it makes on disk** is listed in
  [What it changes on disk](#what-it-changes-on-disk-key-by-key).
- **Search** (`/`) and **filters** (`&`) over titles, first prompts, folders,
  branches and ids, the same as in track, monitor and git-graph. `/` in the
  preview searches the session and its conversation, and in clean mode the
  list.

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
| `/` | Search the focused pane (regex, smart case): the sessions by title, first prompt, folder, branch, id; or what the preview shows |
| `n`/`N` | Next / previous match |
| `&` | Add a filter: only the sessions that match (filters stack) |
| `&` then `!pattern` | Add a filter: hide the sessions that match |
| `&` then `enter` (empty) | Remove all filters |
| `esc` | Hide the focused pane's search highlights, then back to the list, then remove the last filter |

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
| `ctrl-d`/`ctrl-u`, `PgDn`/`PgUp`, `ctrl-f`/`ctrl-b` | Half page / page down / up |
| `space` | Select / unselect |
| `a` | Select all / none |
| `/`, `n`/`N` | Search the list, next / previous match |
| `enter`, then `y` | Remove what is selected |
| `esc` | Hide the search highlights, then back to the sessions |
| `?` | Help, over clean mode, which stays as it was |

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
| `/`, `n`/`N` | Search what the focused pane shows (regex, smart case), next / previous match |
| `&` | Filter: show only what matches (lines; in git-graph the commits that change a matching file, in claude-sessions the sessions); `&` again narrows, `!pattern` hides |
| `esc` | Hide the focused pane's search highlights, then go back, then remove the newest filter |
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

`/` searches what the pane with focus shows, the pane `j`/`k` move: `track`'s
log, `monitor`'s output, `git-graph`'s commits, commit details, file list,
diff or whole file, and `claude-sessions`' sessions, preview or clean mode's
list. Each pane keeps its own search. It opens the same small input box near
the top of the screen in all four (in the style of snacks.nvim's input):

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
  highlighted (in a list it is the selected item: `git-graph`'s commit or
  file, `claude-sessions`' session or clean mode's item), and the view only
  scrolls when the match is off screen, keeping 3 lines of context. Scroll
  the current match out of view and `n`/`N` start from the screen instead.
- The searched pane's title shows the search and the current match, e.g.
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
  Keys are cyan and their descriptions gray; on a narrow terminal the hints
  are dropped from the end of the tool's own keys backwards, so `esc back`,
  `? help` and `q quit` stay the longest, and a hint is never cut in half. A
  status message (yellow) replaces the hints until the next key.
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
  `~/.claude/sessions/<pid>.json`, with what it is doing and its tmux pane,
  and updates it when `/clear` or `/resume` moves the process to another
  session. A registration whose process is gone, or whose pid now belongs to
  another process, doesn't count. One made on another machine that shares
  this home folder, or in a container (its `pidDomain` isn't this machine's),
  can't be checked from here, so it counts as running. Running sessions are
  checked every 2 seconds. They can't be renamed (use `/rename` in them) or
  deleted, and `enter` switches to one instead of starting it a second time.
- **Resuming** runs `claude --resume <id>` (with `--fork-session` for `f`) in
  the session's folder, in claude-sessions' place, like `exec`: when Claude
  Code ends, you are back in your shell. A folder that no longer exists is
  said so instead.
- **New sessions** (`c`) run `claude`, with `--name` when you give a name, in
  the folder you pick: `~` is your home folder, a relative folder is relative
  to the one claude-sessions was started in, `.` and `..` are taken out as
  `cd` takes them out, and `tab` completes a folder's name (hidden ones once
  you type the `.`).

## Deleting

`D` deletes the selected session for good: there is no trash to take it back
from. It first lists what goes and how big it is, and waits for `y`. A running
session can't be deleted (quit it first).

| What | Where (in `~/.claude`) |
|---|---|
| Its prompts in the prompt box's `↑` history | its lines in `history.jsonl` |
| Subagents' transcripts, large tool results, the title | `projects/<folder>/<id>/` |
| File history, which `/rewind` restores code from | `file-history/<id>/` |
| Saved environment, tasks, to-do lists, debug logs | `session-env/<id>/`, `tasks/<id>/`, `todos/<id>*`, `debug/<id>*` |
| Registrations left by a process that is gone | `sessions/<pid>.json` and `sessions/<pid>.*.key` |
| The transcript, last | `projects/<folder>/<id>.jsonl` |

A folder under `projects/` left empty goes too; one that holds Claude's
memory (`memory/`) stays. The order, the locks and the checks are in
[What it changes on disk](#what-it-changes-on-disk-key-by-key).

## Clean mode

Claude Code adds an entry to its settings file (`~/.claude.json`, under
`projects`) for every folder it is started in, with that folder's settings:
whether you trusted it, allowed tools, MCP choices, costs. Moving and deleting
folders leaves entries and history folders behind. `C` (or
`claude-sessions clean`) lists them:

| Kind | What it is | Removing it removes |
|---|---|---|
| folder gone | An entry whose folder no longer exists | The entry, and its history folder with its sessions and memory; when a folder that exists may own that history folder, the entry only (the item says `history kept`) |
| no sessions | An entry whose folder exists but has no sessions | The entry only: Claude Code forgets the folder's settings (its memory stays) |
| no project | A history folder no entry points to, which no folder that exists can own | The history folder, with its sessions and memory |

- A history folder is never offered when a folder that exists may be its
  owner: one of its sessions started there, or the folder its name stands
  for exists (`-` stands for `/`, `.`, `_`, a space and more, so
  `~/Projects/my_app` and `~/Projects/my-app` share one). Whatever can't be
  told (a folder that can't be read, a network folder that doesn't answer) is
  left out.
- At first only what loses nothing is selected: no sessions, no memory, and
  not the settings of a folder that still exists. Each item says what it
  holds (`2 sessions`, `memory: 4 files`, `empty history`).
- Sessions are deleted as `D` does, with everything of theirs. Clean mode never
  touches a running session: an item with one can't be selected, counting a
  Claude Code just started in the folder (it has no transcript until its first
  prompt), and everything is checked again when you press `y`.
- The settings file is changed by cutting the entries out of its text: the
  rest stays byte for byte as Claude Code wrote it, and the result is checked
  before it replaces the file.

## What it changes on disk, key by key

Everything claude-sessions reads, writes, deletes and runs. Paths are in
`~/.claude` (or `$CLAUDE_CONFIG_DIR`) unless they start with `~/`; the
settings file is `~/.claude.json` (`.claude.json` inside
`$CLAUDE_CONFIG_DIR`).

**Always (starting, `r`, and every 2 seconds)**

| | |
|---|---|
| Reads | `projects/*/`: the transcripts (`<id>.jsonl`) and their sizes and times; each transcript's first lines (up to 4 MiB) and last ones (256 KiB, up to 4 MiB), in the background; `projects/<folder>/<id>/custom-title.json`; which folders the settings have entries for (`projects`, nothing else); the selected session's whole transcript, in the background, for the preview |
| Checks | `sessions/*.json` every 2 seconds, and for each whether its process runs: `kill(pid, 0)` (signal 0 sends nothing; it asks whether the process exists) and `/proc/<pid>/stat` (when it started); once, `/etc/machine-id` and `/proc/self/ns/pid` (where this machine's pids are); whether folders exist (a heading says `(gone)`); `claude` on the `PATH` |
| Writes | Nothing |

Moving, searching, filtering, the help, scrolling and the mouse wheel only
read.

**`y`, and dragging over text**

| | |
|---|---|
| Writes | The text to the clipboard, as an OSC 52 escape sequence to the terminal |
| Files | Nothing |

**`enter` (resume), `f` (fork), `c` (new)**

| | |
|---|---|
| Checks | The folder exists (the session's, from its transcript, else the settings; or the one typed for `c`) and `claude` is on the `PATH`; otherwise it only says so |
| Runs | `claude --resume <id>` (`enter`), `claude --resume <id> --fork-session` (`f`), `claude` or `claude --name <name>` (`c`), in that folder with `PWD` set to it, in claude-sessions' place (`exec`): the terminal is restored first, and when Claude Code ends you are back in your shell |
| A running session | `enter` runs `tmux switch-client -t <pane>`, to the pane in its registration, instead; when it isn't in tmux, or is registered on another machine or in a container, it only says so. `f` forks it: Claude Code reads it and starts a new session |
| `c` also reads | The names of the folders in the folder being typed, for `tab` |

**`t` (title)**

| | |
|---|---|
| Refuses | A running session: when `t` is pressed, and again before writing |
| Writes | `projects/<folder>/<id>/custom-title.json`, made or replaced whole: `{"customTitle":…,"by":"user","at":…}`; two lines added at the end of the transcript, `{"type":"custom-title",…}` and `{"type":"agent-name",…}`, as `/rename` writes them |
| Then | Sets the transcript's modification time back to what it was, so the session keeps its place in the list |

A transcript deleted meanwhile gets nothing written beside it.

**`D` (delete)**

It asks first, listing what goes and its size; nothing happens without a
plain `y` (`ctrl-y` or `alt-y` cancels). Then, in this order:

1. claude-sessions stops its own background reading, so that no transcript
   is open while it is deleted (on NFS a file deleted while open stays as a
   `.nfs…` file).
2. It checks again that the session isn't running; a running one is left
   alone.
3. `history.jsonl`, if it holds the session's prompts: it takes Claude Code's
   lock on it (by creating the folder `history.jsonl.lock`; it waits up to 3
   seconds while Claude Code holds it, and never removes a lock it didn't
   make), reads it, writes the other lines to
   `history.jsonl.claude-sessions-<pid>` with the same permissions, checks
   that `history.jsonl` didn't change meanwhile (size, time, inode; if it did,
   it starts again, at most 5 times), and renames the new file over it in one
   step; then it removes the lock folder. If this fails, nothing is deleted.
4. The rest of the session: `projects/<folder>/<id>/`, `file-history/<id>/`,
   `session-env/<id>/`, `tasks/<id>/`, `todos/<id>*`, `debug/<id>*`, and its
   registrations left by processes that are gone (`sessions/<pid>.json`,
   `sessions/<pid>.*.key`; never one from another machine or container).
5. The transcript, `projects/<folder>/<id>.jsonl`, last, so that a failure on
   the way leaves the session listed, to be deleted again.
6. `projects/<folder>/`, if nothing is left in it, waiting up to 3 seconds for
   `.nfs…` files to go.

**`C` (clean mode), or `claude-sessions clean`**

Opening it only reads: the settings' `projects`, whether each of those
folders exists, the history folders under `projects/` and the first lines of
their transcripts (the folders they started in), the names of the folders on
the way from `/` to the folder a history folder's name stands for, `memory/`,
sizes, registrations, and `history.jsonl` (to count prompts). `space` and `a`
only select (`a` selects every item that isn't running, or none when they
all are); `/`, `n` and `N` search the list and, like the paging keys, only
move the cursor; and `?` only shows the help over it. `enter` asks, in one
line, what goes; nothing happens without a plain `y` (`ctrl-y` or `alt-y`
cancels). Then, in this order:

1. claude-sessions stops its own background reading, as `D` does.
2. It checks every selected item again: no session in it runs (counting a
   Claude Code just started in its folder); a gone folder is still gone, and
   a folder with no sessions still exists and still has none; no session was
   added to its history folder; no folder that exists can own it now. An item
   that fails stays, and the reason is shown.
3. The settings, for the entries of the items left: it takes Claude Code's
   lock on them (the folder `~/.claude.json.lock`, as for `history.jsonl`),
   reads `~/.claude.json`, cuts those entries out of `projects` in its text,
   checks that the result is still JSON and says exactly what the original
   said without those entries, writes it to
   `~/.claude.json.claude-sessions-<pid>` with the same permissions, checks
   that `~/.claude.json` didn't change meanwhile, and renames the new file
   over it in one step; then it removes the lock folder. If this fails,
   nothing is removed.
4. For each item whose history folder goes: its sessions are deleted as `D`
   deletes them (steps 2 to 5, their prompts first), then the history folder
   with everything left in it, `memory/` included, waiting up to 3 seconds for
   `.nfs…` files. If one of its sessions couldn't be deleted, the folder stays.
5. A "no sessions" item's history folder (memory only) goes only if it is
   empty.

**Never touched**

- A running session: its transcript, its other files and its prompts.
- The project folders themselves: only their names and whether they exist
  are read.
- In `~/.claude`: `settings.json`, `CLAUDE.md`, credentials, plugins, skills,
  `shell-snapshots/`, `stats-cache.json`, and `backups/`, Claude Code's own
  copies of `~/.claude.json` (they still hold removed entries; Claude Code
  keeps the last 5).
- In `~/.claude.json`: everything but the entries clean mode removes.
- The network: claude-sessions makes no network connection.

**Differences from `claude purge`**

Claude Code (2.1.339) has `claude purge <folder>`, which deletes a folder's
data. Clean mode's "folder gone" differs on purpose:

| | `claude purge` | claude-sessions |
|---|---|---|
| A history folder that a folder that exists shares (`my_app` renamed `my-app`) | Deleted, with that folder's sessions and memory | Kept; only the entry goes |
| Prompts in `history.jsonl` | Those typed in the folder (by its path), also ones without a session id | Those of the sessions deleted (by session id) |
| `session-env/`, `todos/`, registrations of processes that are gone | Left | Deleted with their session |
| `state/deleted-transcripts/` | A record per deleted transcript, so that a session still running doesn't save it again | Nothing: running sessions are never deleted |
| `~/.claude.json` | Written anew (numbers reformatted), a copy in `backups/` | The entries cut out of the text, the rest byte for byte, no copy |

**Limits**

- Whether a folder is gone is judged on this machine. If another machine uses
  the same home folder (a home on NFS), a project on that machine's own disk
  (outside the shared home: `/tmp`, `/mnt`, a local drive) looks gone here,
  and so does a folder on a drive that isn't mounted. Read the paths before
  removing.
- A session registered on another machine or in a container counts as
  running until its registration goes, so it can't be renamed or deleted
  here. If that machine or container is gone for good, remove its
  registration: `~/.claude/sessions/<pid>.json` and
  `~/.claude/sessions/<pid>.*.key`, with the pid the preview shows.
- Claude Code honors these locks when it rewrites the files (it waits, then
  gives up, while one is held). Whether it also takes the lock for each
  prompt it adds to `history.jsonl` couldn't be seen; the check that the file
  didn't change before it is replaced covers that, but on NFS a line another
  machine adds within its cache time (a few seconds) could be missed.
- If claude-sessions is killed (`kill -9`) while it holds a lock, the lock
  folder stays. In a test Claude Code took over a `~/.claude.json.lock` an
  hour old by itself, within half a minute of starting; what it does with an
  old `history.jsonl.lock` wasn't seen. Else remove the folder
  (`rmdir ~/.claude.json.lock` or `rmdir ~/.claude/history.jsonl.lock`) when
  no Claude Code is writing.
- Entries removed while Claude Code sessions run stay removed as far as was
  seen: with six sessions running and saving their settings, the entries
  clean mode had removed were still gone more than an hour later. A folder
  with a running session is never removed.
- What Claude Code writes where, its locks, its registrations and their
  `pidDomain` were checked with Claude Code 2.1.339; a later version may
  change them.

## Development

```sh
cargo fmt
cargo clippy --all-targets
cargo test     # transcripts, titles, running sessions, locks and rewrites, deleting, clean mode, keys, drawing at every size
```

Tests work on scratch configuration folders in `$TMPDIR`, never on
`~/.claude`. Run them on a network folder too, as files deleted while open
behave differently there: in a checkout on NFS,
`TMPDIR=$PWD/target/nfs-tmp cargo test`.

| File | Contents |
|---|---|
| `src/sessions.rs` | Claude Code's data: finding sessions, reading their start and end and their conversation, running sessions, titles, deleting with everything of theirs |
| `src/clean.rs` | Clean mode: what folders left behind, whose a history folder is, and removing it (cutting entries out of the settings) |
| `src/rewrite.rs` | Rewriting `history.jsonl` and the settings under Claude Code's locks, through a temporary file |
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
