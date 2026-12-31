# Working on Zeux

Notes for anyone (people and coding agents) changing this repository.

## Commits

- One commit per logical change: a fix, a feature, a refactor. Not one commit for a whole
  session's work, and not a commit per file or per tiny step either.
- A commit builds on its own: `cargo build --profile fastrel` passes at every commit.
- The message says what changed and why, in a short subject line and, when it helps, a body.
- Before starting, pull the latest `master`. Bring your work up to date by rebasing onto it
  (`git pull --rebase`, `git rebase origin/master`), not by merging: the history stays a
  straight line. Merge only when a rebase would rewrite commits others already have.

## Building and testing

- While working on it: `cargo live`. It builds in seconds with 1-2 GB of memory, and reads
  `ui/*.slint` as it runs, so a change there shows when it's saved. `cargo live --features demo` for
  made-up chats. Check what you finish with the build below too: it's the one people get.
- Day-to-day build: `cargo build --profile fastrel` (our protocol crates build at a lower
  optimisation level there, so a change to `zeux-core` rebuilds in seconds, not minutes).
- Tests: `cargo test --profile fastrel --workspace`.
- The demo data still compiles: `cargo check --features demo`.

## How surfaces look

What a surface is decides how it's drawn, on every page. Colours and radii come from `Theme`,
never as fixed values, so themes keep working.

- **Island** (the rail, the sidebar, the chat, a page): `Glass`. Islands stand beside each
  other, never one in another.
- **Block of rows** in an island (Home's inbox, a group of settings): one card round all of them,
  `Theme.glass` with a 1 px `Theme.glass-border` and `Theme.r-lg`. Its rows have no surface
  of their own: `transparent`, and `Theme.hover` under the pointer.
- **Tile**, something you click by itself (a favourite, a call to join): `Theme.hover` with a 1 px
  `Theme.glass-border` and `Theme.r-md`, `Theme.hover-strong` under the pointer. Tiles stand
  apart from each other, not in a block.
- **No surface**: a list that fills its island (rooms, members, messages), and the label
  above a block or tiles (`SectionLabel`), which stays outside it.
- **Popover** (menus, dialogs, pickers): `Glass` with `popup: true`.
- The keyboard's place is an outline in the accent colour, and `SelectFlash` when it arrives.
  The accent as a fill is for the one main button, and for what is on or picked.

## Files

- Text files use LF line endings, and `.gitattributes` keeps them that way (`* text=auto
  eol=lf`); only the PowerShell scripts (`*.ps1`) are CRLF. Write files with LF: on Windows,
  a script that writes files must not let text mode turn LF into CRLF (Python: `newline=''`).
- `docs/PLAN.md` holds the plan and the TODO list (section 11.1).

## Privacy and secrets

- Never put credentials, access tokens or recovery keys in the repository. A login session
  belongs in the app's data folder next to `prefs.toml`.
