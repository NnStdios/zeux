//! Commands typed in the message box: `/me waves`, `/topic …`. A `/` at the start of a message
//! lists them (the popup `:name` and `@name` use). What isn't one of them is a message like
//! any other: "/home/luka" is sent as it is.

use crate::backend::{self, toast};
use crate::features;
use crate::{App, AppWindow, st};
use slint::Model;
use zeux_core::manifest::TypedCommand;
use zeux_core::{AccountCommand, ProfileChange, RoomChange, split_thread};

/// Where a command works.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Everywhere,
    Matrix,
    /// Where a chat can go to a day.
    Days,
    /// Where polls can be made.
    Polls,
    /// Where text can be hidden.
    Spoilers,
    /// Where people can be removed.
    Moderation,
}

struct Command {
    name: &'static str,
    /// Something is typed after it.
    more: bool,
    about: &'static str,
    at: At,
}

const fn c(name: &'static str, more: bool, about: &'static str, at: At) -> Command {
    Command { name, more, about, at }
}

/// In the order they're listed.
const ALL: &[Command] = &[
    c("/me", true, "Says what you're doing", At::Everywhere),
    c("/poll", true, "Question | answer | answer", At::Polls),
    c("/date", true, "Goes to a day in the chat", At::Days),
    c("/spoiler", true, "Hidden until it's clicked", At::Spoilers),
    c("/topic", true, "Changes what the room is about", At::Matrix),
    c("/join", true, "Joins a room: #room:server", At::Matrix),
    c("/invite", true, "Asks someone in: their name on your server, or @name:server", At::Matrix),
    c("/nick", true, "Changes your name, everywhere on this account", At::Matrix),
    c("/kick", true, "Name, and why if you like", At::Moderation),
    c("/ban", true, "Name, and why if you like", At::Moderation),
    c("/unban", true, "Lets someone come back: a name on your server, or @name:server", At::Matrix),
    c("/leave", false, "Leaves the room", At::Matrix),
    c("/shrug", false, SHRUG, At::Everywhere),
    c("/tableflip", false, FLIP, At::Everywhere),
    c("/unflip", false, UNFLIP, At::Everywhere),
];

pub const SHRUG: &str = r"¯\_(ツ)_/¯";
const FLIP: &str = "(╯°□°)╯︵ ┻━┻";
const UNFLIP: &str = "┬─┬ ノ( ゜-゜ノ)";

/// How many the popup lists.
const LISTED: usize = 14;

/// What came of a message that may be a command.
pub enum Ran {
    /// It isn't one: it's sent.
    No,
    /// Done, nothing to send.
    Done,
    /// It needs something more: what was typed stays.
    Kept,
    /// This is sent in its place.
    Say(String),
}

fn works(app: &App, at: At) -> bool {
    match at {
        At::Everywhere => true,
        At::Matrix => backend::chat_protocol(app) == "matrix",
        At::Days => backend::has_days(app),
        At::Polls => backend::takes_polls(app),
        At::Spoilers => backend::caps(backend::chat_protocol(app)).spoilers,
        At::Moderation => backend::caps(backend::chat_protocol(app)).moderation,
    }
}

/// The command being typed at the start of `text`, before the caret (a byte offset).
pub fn completing(text: &str, cursor: usize) -> Option<&str> {
    let typed = text.get(..cursor)?;
    let name = typed.strip_prefix('/')?;
    (name.chars().all(|c| c.is_ascii_alphabetic()) && !text[cursor..].starts_with(|c: char| c.is_alphanumeric() || c == '/')).then_some(typed)
}

/// The commands the open chat's platform does itself (a plugin's, from its manifest).
fn own(app: &App) -> &'static [TypedCommand] {
    backend::plugin(backend::chat_protocol(app)).map_or(&[], |m| &m.command)
}

/// The commands `typed` starts, with what each does: the platform's `own`, then Zeux's that
/// work there.
fn starting(typed: &str, own: &[TypedCommand], works: impl Fn(At) -> bool) -> Vec<(String, String)> {
    let typed = typed.to_ascii_lowercase();
    let mut all: Vec<(String, String)> = own.iter().map(|c| (format!("/{}", c.name), c.about.clone())).collect();
    for c in ALL.iter().filter(|c| works(c.at)) {
        if !all.iter().any(|(name, _)| name == c.name) {
            all.push((c.name.into(), c.about.into()));
        }
    }
    all.retain(|(name, _)| name.starts_with(&typed));
    // (typed whole, it stays, the first: Enter sends it then)
    all.sort_by_key(|(name, _)| *name != typed);
    all.truncate(LISTED);
    all
}

/// What the popup lists for it: the commands that work in the open chat, with what each does.
pub fn completions(app: &App, typed: &str) -> Vec<(String, String)> {
    starting(typed, own(app), |at| works(app, at))
}

/// The message with `name` picked from the popup, and where the caret goes.
pub fn complete(app: &App, text: &str, cursor: usize, name: &str) -> (String, usize) {
    let more = match own(app).iter().find(|c| name.strip_prefix('/') == Some(&c.name)) {
        Some(c) => c.more,
        None => ALL.iter().any(|c| c.name == name && c.more),
    };
    put(text, cursor, name, more)
}

fn put(text: &str, cursor: usize, name: &str, more: bool) -> (String, usize) {
    let space = if more { " " } else { "" };
    let rest = &text[cursor..];
    let rest = if space.is_empty() { rest } else { rest.strip_prefix(' ').unwrap_or(rest) };
    (format!("{name}{space}{rest}"), name.len() + space.len())
}

/// Who the start of `rest` names, by their id or the name they go by in the room (`members`:
/// name and id), and what follows.
fn person<'a>(rest: &'a str, members: &[(String, String)]) -> Option<(String, &'a str)> {
    let word = rest.split_whitespace().next()?;
    if word.starts_with('@') && word.contains(':') {
        return Some((word.to_string(), rest[word.len()..].trim()));
    }
    let named = rest.strip_prefix('@').unwrap_or(rest);
    // the longest name it starts with ("Ana Marija" before "Ana")
    members
        .iter()
        .filter_map(|(name, id)| {
            let head = named.get(..name.len())?;
            let after = &named[name.len()..];
            (!name.is_empty() && head.to_lowercase() == name.to_lowercase() && (after.is_empty() || after.starts_with(char::is_whitespace))).then_some((name.len(), id, after))
        })
        .max_by_key(|x| x.0)
        .map(|(_, id, after)| (id.clone(), after.trim()))
}

/// Does what a message says, if it's a command that works in the open chat.
pub fn run(app: &mut App, ui: &AppWindow, text: &str) -> Ran {
    let name = text.split_whitespace().next().unwrap_or_default();
    // the platform's own go to it as they are
    if own(app).iter().any(|c| name.strip_prefix('/') == Some(&c.name)) {
        return Ran::No;
    }
    let Some(cmd) = ALL.iter().find(|c| c.name == name).filter(|c| works(app, c.at)) else { return Ran::No };
    let rest = text[name.len()..].trim();
    let need = |what: &str| {
        toast(ui, &format!("{} needs {what} after it", cmd.name));
        Ran::Kept
    };
    let matrix = backend::chat_protocol(app) == "matrix";
    let with = |art: &str| if rest.is_empty() { art.to_string() } else { format!("{rest} {art}") };
    match name {
        "/me" if rest.is_empty() => return need("what you're doing"),
        // (the Matrix side knows it: such messages have a kind of their own there)
        "/me" if matrix => return Ran::Say(format!("/me {rest}")),
        "/me" if !backend::is_real(app) => return Ran::Say(format!("✱ {} {rest}", crate::mock::ME)),
        "/me" => return Ran::Say(format!("*{rest}*")),
        "/spoiler" if rest.is_empty() => return need("what to hide"),
        "/spoiler" => return Ran::Say(format!("||{rest}||")),
        // its own backslash and underscores aren't formatting
        "/shrug" if matrix => return Ran::Say(format!("/plain {}", with(SHRUG))),
        "/shrug" if backend::caps(backend::chat_protocol(app)).markdown => return Ran::Say(with(&escaped_shrug())),
        "/shrug" => return Ran::Say(with(SHRUG)),
        "/tableflip" => return Ran::Say(with(FLIP)),
        "/unflip" => return Ran::Say(with(UNFLIP)),
        // (the message box has these two itself)
        "/poll" | "/date" => return Ran::No,
        _ => {}
    }
    let Some((account, room)) = backend::open_key(app) else { return Ran::No };
    let room = split_thread(&room).0.to_string();
    let change = |c: RoomChange| {
        backend::account_cmd(&account, AccountCommand::ChangeRoom { room: room.clone(), change: c });
        Ran::Done
    };
    let members = || st(ui).get_members().iter().map(|m| (m.name.to_string(), m.id.to_string())).filter(|m| !m.1.is_empty()).collect::<Vec<_>>();
    match name {
        "/topic" if rest.is_empty() => need("the new topic"),
        "/topic" => {
            toast(ui, "Changing the topic…");
            change(RoomChange::Topic(rest.to_string()))
        }
        "/join" if !room_address(rest) => need("a room's address (#room, or #room:server)"),
        "/join" => {
            toast(ui, &format!("Joining {rest}…"));
            backend::account_cmd(&account, AccountCommand::StartChat { target: rest.to_string() });
            Ran::Done
        }
        "/invite" | "/unban" if rest.is_empty() || rest.contains(char::is_whitespace) => need("a name on your server, or @name:server"),
        "/invite" => change(RoomChange::Invite(rest.to_string())),
        "/unban" => change(RoomChange::Unban(rest.to_string())),
        "/nick" if rest.is_empty() => need("your new name"),
        "/nick" => {
            toast(ui, &format!("You're {rest} now"));
            backend::account_cmd(&account, AccountCommand::Profile(ProfileChange::Name(rest.to_string())));
            Ran::Done
        }
        "/kick" | "/ban" => match person(rest, &members()) {
            Some((who, reason)) => change(RoomChange::Remove { who, ban: name == "/ban", reason: reason.to_string() }),
            None if rest.is_empty() => need("a name"),
            None => {
                toast(ui, "Nobody by that name is in this room");
                Ran::Kept
            }
        },
        "/leave" => {
            let ask = features::Ask { title: "Leave this room?", body: "To come back you may need an invite.", action: "Leave", confirm: true, danger: true, ..Default::default() };
            features::ask(ui, ask, move |_, _, _| backend::account_cmd(&account, AccountCommand::ChangeRoom { room, change: RoomChange::Leave }));
            Ran::Done
        }
        _ => Ran::No,
    }
}

/// A Matrix room's address: `#alias:server` or `!id:server`, in one piece.
fn room_address(s: &str) -> bool {
    s.len() > 1 && s.starts_with(['#', '!']) && !s.starts_with("#:") && !s.contains(char::is_whitespace)
}

/// A message of yours as you'd type it: one shown as "✱ Ana waves" was "/me waves".
pub fn typed(author: &str, text: &str) -> String {
    match text.strip_prefix("✱ ").and_then(|t| t.strip_prefix(author)).and_then(|t| t.strip_prefix(' ')) {
        Some(what) => format!("/me {what}"),
        None => text.to_string(),
    }
}

/// "s/old/new", "s/old/new/" or "s/old/new/g" (every one): what to change in your last
/// message. One line, with an "old".
pub fn substitution(text: &str) -> Option<(&str, &str, bool)> {
    let rest = text.strip_prefix("s/").filter(|r| !r.contains('\n'))?;
    let mut parts = rest.split('/');
    let (old, new) = (parts.next()?, parts.next()?);
    let flags = parts.next().unwrap_or("");
    (!old.is_empty() && parts.next().is_none() && matches!(flags, "" | "g")).then_some((old, new, flags == "g"))
}

/// "+👍" or "+:thumbsup:": a reaction to the chat's last message, as Discord and Slack take it.
pub fn reaction(text: &str) -> Option<String> {
    crate::emoji::one(text.strip_prefix('+')?)
}

/// The shrug as Markdown: shown as it is.
pub fn escaped_shrug() -> String {
    SHRUG.replace('\\', r"\\").replace('_', r"\_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_commands_at_the_start_only() {
        let at = |t: &str| completing(t, t.len()).map(str::to_string);
        assert_eq!(at("/"), Some("/".into()));
        assert_eq!(at("/sh"), Some("/sh".into()));
        assert_eq!(at("a /sh"), None);
        assert_eq!(at("/home/luka"), None);
        assert_eq!(at("/me waves"), None);
        assert_eq!(completing("/home/luka", 5), None);
        let names = |t: &str| starting(t, &[], |_| true).into_iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(names("/un"), ["/unban", "/unflip"]);
        // typed whole, it's still there
        assert_eq!(names("/me"), ["/me"]);
        assert!(starting("/to", &[], |a| a != At::Matrix).is_empty());
    }

    #[test]
    fn a_platforms_own_come_first() {
        let own = [TypedCommand { name: "me".into(), about: "Its own".into(), more: true }, TypedCommand { name: "join".into(), ..Default::default() }];
        let list = |t: &str| starting(t, &own, |a| a == At::Everywhere);
        assert_eq!(list("/")[..2], [("/me".to_string(), "Its own".to_string()), ("/join".into(), "".into())]);
        assert_eq!(list("/").iter().filter(|c| c.0 == "/me").count(), 1);
        assert_eq!(list("/j").len(), 1);
        assert_eq!(list("/join").len(), 1);
    }

    #[test]
    fn knows_a_room_address() {
        assert!(room_address("#rust:matrix.org"));
        assert!(room_address("!abc:example.org"));
        assert!(!room_address("rust:matrix.org"));
        assert!(room_address("#rust"));
        assert!(!room_address("#"));
        assert!(!room_address("#:x"));
        assert!(!room_address("#a b:x"));
        assert!(!room_address("@ana:x"));
    }

    #[test]
    fn reads_a_substitution() {
        assert_eq!(substitution("s/teh/the"), Some(("teh", "the", false)));
        assert_eq!(substitution("s/teh/the/"), Some(("teh", "the", false)));
        assert_eq!(substitution("s/a/b/g"), Some(("a", "b", true)));
        assert_eq!(substitution("s/ very//"), Some((" very", "", false)));
        assert_eq!(substitution("s//b"), None);
        assert_eq!(substitution("s/a"), None);
        assert_eq!(substitution("s/a/b/c"), None);
        assert_eq!(substitution("s/a/b/g/d"), None);
        assert_eq!(substitution("/s/a/b"), None);
        assert_eq!(substitution("s/a/b\nmore"), None);
        assert_eq!(substitution("so/a/b"), None);
    }

    #[test]
    fn reads_a_reaction() {
        assert_eq!(reaction("+:thumbsup:").as_deref(), Some("👍"));
        assert_eq!(reaction("+😂").as_deref(), Some("😂"));
        assert_eq!(reaction("+1"), None);
        assert_eq!(reaction("+ 👍"), None);
        assert_eq!(reaction("👍"), None);
        assert_eq!(reaction("+:thumbsup: nice"), None);
    }

    #[test]
    fn a_pick_leaves_the_caret_after_it() {
        assert_eq!(put("/to", 3, "/topic", true), ("/topic ".into(), 7));
        assert_eq!(put("/to new", 3, "/topic", true), ("/topic new".into(), 7));
        assert_eq!(put("/sh", 3, "/shrug", false), ("/shrug".into(), 6));
    }

    #[test]
    fn finds_who_is_meant() {
        let m = [("Ana".to_string(), "@ana:x".to_string()), ("Ana Marija".into(), "@am:x".into()), ("Đorđe".into(), "@dj:x".into())];
        let p = |t: &'static str| person(t, &m).map(|(a, b)| (a, b.to_string()));
        assert_eq!(p("ana spam"), Some(("@ana:x".into(), "spam".into())));
        assert_eq!(p("@Ana Marija"), Some(("@am:x".into(), "".into())));
        assert_eq!(p("đorđe too loud"), Some(("@dj:x".into(), "too loud".into())));
        assert_eq!(p("@luka:y why"), Some(("@luka:y".into(), "why".into())));
        assert_eq!(p("anab"), None);
        assert_eq!(p(""), None);
    }

    #[test]
    fn an_edit_shows_what_was_typed() {
        assert_eq!(typed("Ana", "✱ Ana waves"), "/me waves");
        assert_eq!(typed("Ana", "hello"), "hello");
    }

    #[test]
    fn the_shrug_keeps_its_arm() {
        assert_eq!(escaped_shrug(), r"¯\\\_(ツ)\_/¯");
    }
}
