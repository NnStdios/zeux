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

- Day-to-day build: `cargo build --profile fastrel` (our protocol crates build at a lower
  optimisation level there, so a change to `zeux-core` rebuilds in seconds, not minutes).
- Tests: `cargo test --profile fastrel --workspace`.
- The demo data still compiles: `cargo check --features demo`.

## Files

- Text files use LF line endings, and `.gitattributes` keeps them that way (`* text=auto
  eol=lf`); only the PowerShell scripts (`*.ps1`) are CRLF. Write files with LF: on Windows,
  a script that writes files must not let text mode turn LF into CRLF (Python: `newline=''`).
- `docs/PLAN.md` holds the plan and the TODO list (section 11.1).

## Privacy and secrets

- Never put credentials, access tokens or recovery keys in the repository. A login session
  belongs in the app's data folder next to `prefs.toml`.
