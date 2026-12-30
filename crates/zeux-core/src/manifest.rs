//! A protocol plugin's manifest (PLAN §9.1): `plugin.toml`, in the plugin's own folder in
//! `plugins/` in Zeux's folder. It says what the platform is called and looks like, which
//! program to start, how you sign in, and what it can do; Zeux knows all of that without
//! starting it.
//!
//! ```toml
//! protocol = "irc"            # its id: lowercase letters, digits, - and _
//! name = "IRC"
//! version = "0.1.0"
//! wire = 1                    # the wire version it speaks (zeux_core::wire::VERSION)
//! program = "zeux-irc"        # in this folder (on Windows also with .exe), else on the PATH
//! args = []                   # it runs in this folder
//! color = "#7fb2ff"
//! icon = "icon.svg"           # one shape, drawn in the colour
//! chat_hint = "#channel or a nickname"  # what starting a chat takes, if it can
//! needs = ["web"]             # the parts it can't do without, by their protocol
//! part = true                 # it's no platform, but one of those (crate::parts)
//!
//! [capabilities]              # zeux_core::Capabilities; what's left out it can't do
//! replies = true
//!
//! [[command]]                 # one for each the platform does itself when it's sent: `/join #zeux`
//! name = "join"               # typing / lists it, with what it does
//! about = "Opens a channel"
//! more = true                 # something is typed after it
//!
//! [[login]]                   # one for each way to sign in
//! id = "password"
//! name = "Password"
//! note = "A line under the fields."
//! fields = [
//!     { id = "server", label = "Server", value = "irc.libera.chat" },
//!     { id = "password", label = "Password", secret = true, optional = true },
//! ]
//! ```

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::process::{self, Plugin};
use crate::{Capabilities, LoginRequest, Secret, wire};

/// The ids the protocols in Zeux have, and the other names its rail uses.
const TAKEN: [&str; 4] = ["matrix", "mumble", "discord", "home"];

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub protocol: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub wire: u32,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// `#rrggbb`; "": Zeux picks one.
    #[serde(default)]
    pub color: String,
    /// A picture in the plugin's folder; "": none.
    #[serde(default)]
    pub icon: String,
    /// What `AccountCommand::StartChat` takes, as the new-chat box says it while it's empty.
    #[serde(default)]
    pub chat_hint: String,
    /// The parts it needs, by their protocol ([`crate::parts`]).
    #[serde(default)]
    pub needs: Vec<String>,
    /// It's a part: something platforms need, with no accounts of its own.
    #[serde(default)]
    pub part: bool,
    #[serde(default)]
    pub capabilities: Capabilities,
    /// What the message box lists when a message starts with `/`. They're sent as any message
    /// is (`AccountCommand::Send`), for the plugin to do.
    #[serde(default)]
    pub command: Vec<TypedCommand>,
    /// The ways to sign in. None: there is nothing to fill in.
    #[serde(default)]
    pub login: Vec<LoginMethod>,
    /// The folder it was found in; Zeux's own program's, for one that comes with Zeux.
    #[serde(skip)]
    pub dir: PathBuf,
    /// The icon itself, for one that comes with Zeux.
    #[serde(skip)]
    pub icon_svg: &'static str,
}

/// A command that is typed as a message, `/name`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct TypedCommand {
    /// Lowercase letters, without the `/`.
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// Something is typed after it.
    #[serde(default)]
    pub more: bool,
}

/// A way to sign in, as the add-account dialog shows it. What was filled in comes back as
/// [`LoginRequest::Plugin`].
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct LoginMethod {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub fields: Vec<LoginField>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct LoginField {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub placeholder: String,
    /// What it holds before you type.
    #[serde(default)]
    pub value: String,
    /// Shown as dots.
    #[serde(default)]
    pub secret: bool,
    /// It can be left empty.
    #[serde(default)]
    pub optional: bool,
}

impl Manifest {
    pub fn parse(text: &str, dir: &Path) -> Result<Manifest, String> {
        // the wire version first: another one's manifest may not read as this one's
        #[derive(Deserialize)]
        struct Wire {
            wire: Option<u32>,
        }
        let w: Wire = toml::from_str(text).map_err(|e| e.message().to_string())?;
        if let Some(v) = w.wire.filter(|v| *v != wire::VERSION) {
            return Err(format!("it speaks wire version {v}, this Zeux {}", wire::VERSION));
        }
        let mut m: Manifest = toml::from_str(text).map_err(|e| e.message().to_string())?;
        m.dir = dir.to_path_buf();
        let id_ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        // (it names a folder, and is the first part of the account ids)
        if !id_ok(&m.protocol) {
            return Err(format!("protocol {:?}: only lowercase letters, digits, - and _", m.protocol));
        }
        if TAKEN.contains(&m.protocol.as_str()) {
            return Err(format!("protocol {:?} is Zeux's own", m.protocol));
        }
        if m.name.trim().is_empty() {
            return Err("name is empty".into());
        }
        if !m.color.is_empty() && m.rgb().is_none() {
            return Err(format!("color {:?} isn't #rrggbb", m.color));
        }
        if m.program.is_empty() || !inside(&m.program) {
            return Err(format!("program {:?} isn't a file in its folder, or a program's name", m.program));
        }
        if !m.icon.is_empty() && !inside(&m.icon) {
            return Err(format!("icon {:?} isn't in its folder", m.icon));
        }
        if let Some(n) = m.needs.iter().find(|n| !id_ok(n) || **n == m.protocol) {
            return Err(format!("it can't need {n:?}"));
        }
        if m.part && !m.needs.is_empty() {
            return Err("a part can't need another".into());
        }
        for (i, c) in m.command.iter().enumerate() {
            if c.name.is_empty() || !c.name.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(format!("command {:?}: only lowercase letters", c.name));
            }
            if m.command[..i].iter().any(|o| o.name == c.name) {
                return Err(format!("two commands are called {:?}", c.name));
            }
        }
        for (i, l) in m.login.iter().enumerate() {
            if m.login[..i].iter().any(|o| o.id == l.id) {
                return Err(format!("two logins have the id {:?}", l.id));
            }
            for (k, f) in l.fields.iter().enumerate() {
                if l.fields[..k].iter().any(|o| o.id == f.id) {
                    return Err(format!("login {:?}: two fields have the id {:?}", l.id, f.id));
                }
            }
        }
        m.capabilities.name = m.name.clone();
        Ok(m)
    }

    /// Its colour as 0xrrggbb.
    pub fn rgb(&self) -> Option<u32> {
        let hex = self.color.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        u32::from_str_radix(hex, 16).ok()
    }

    pub fn icon_path(&self) -> Option<PathBuf> {
        (!self.icon.is_empty()).then(|| self.dir.join(&self.icon))
    }

    /// The program's file in the plugin's folder, or its name as it is, for the PATH.
    fn program_path(&self) -> PathBuf {
        let here = self.dir.join(&self.program);
        let exe = self.dir.join(format!("{}{}", self.program, std::env::consts::EXE_SUFFIX));
        if here.is_file() {
            here
        } else if exe.is_file() || Path::new(&self.program).components().count() > 1 {
            exe
        } else {
            PathBuf::from(&self.program)
        }
    }

    /// Its program is in its folder (while a plugin is being copied there, not yet).
    pub fn is_whole(&self) -> bool {
        self.program_path().is_file()
    }

    /// How to start it (`data_dir`: Zeux's folder, for its log).
    pub fn plugin(&self, data_dir: &Path) -> Plugin {
        Plugin {
            protocol: self.protocol.clone(),
            program: self.program_path(),
            args: self.args.clone(),
            dir: Some(self.dir.clone()),
            needs: self.needs.clone(),
            keeps: self.part.then(|| crate::parts::folder(data_dir, &self.protocol)),
            capabilities: self.capabilities.clone(),
            log: Some(process::log_path(data_dir, &self.protocol)),
            patience: process::PATIENCE,
            ping: process::PING,
        }
    }

    /// A sign-in the `method`th way with these values (in its fields' order), or what is
    /// still missing.
    pub fn login(&self, method: usize, values: &[String]) -> Result<LoginRequest, String> {
        let nothing = LoginMethod::default();
        let l = match self.login.get(method) {
            Some(l) => l,
            None if self.login.is_empty() => &nothing,
            None => return Err("no such way to sign in".into()),
        };
        let mut fields = BTreeMap::new();
        for (i, f) in l.fields.iter().enumerate() {
            let v = values.get(i).map_or("", |v| v.as_str());
            // a password is what was typed, spaces and all
            let v = if f.secret { v } else { v.trim() };
            if v.is_empty() && !f.optional {
                return Err(format!("{} is empty.", f.label));
            }
            fields.insert(f.id.clone(), Secret(v.to_string()));
        }
        Ok(LoginRequest::Plugin { protocol: wire::intern(&self.protocol), method: l.id.clone(), fields })
    }
}

/// A relative path that stays in its folder.
fn inside(p: &str) -> bool {
    Path::new(p).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

pub fn plugins_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

/// A plugin that comes with Zeux: its manifest and icon are in Zeux itself, its program is
/// built with Zeux's own and lies beside it.
pub struct Bundled {
    pub manifest: &'static str,
    pub icon: &'static str,
}

/// Those of them whose program is there (`beside`: the folder Zeux's own is in). `found`: the
/// ones in Zeux's folder, which come first.
pub fn bundled(all: &[Bundled], beside: &Path, found: &[Manifest]) -> Vec<Manifest> {
    all.iter()
        .filter_map(|b| {
            let mut m = Manifest::parse(b.manifest, beside).map_err(|e| eprintln!("zeux: a plugin of Zeux's own: {e}")).ok()?;
            m.icon_svg = b.icon;
            (m.is_whole() && !found.iter().any(|f| f.protocol == m.protocol)).then_some(m)
        })
        .collect()
}

/// All of them, where they're part of Zeux's own program (Android).
pub fn built_in(all: &[Bundled]) -> Vec<Manifest> {
    all.iter()
        .filter_map(|b| {
            let mut m = Manifest::parse(b.manifest, Path::new("")).map_err(|e| eprintln!("zeux: a plugin of Zeux's own: {e}")).ok()?;
            m.icon_svg = b.icon;
            Some(m)
        })
        .collect()
}

/// The plugins in Zeux's folder, by folder name, and those that can't be used, with why. Of
/// two with one protocol the first is taken.
pub fn find(data_dir: &Path) -> (Vec<Manifest>, Vec<(PathBuf, String)>) {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(plugins_dir(data_dir)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("plugin.toml").is_file()).collect();
    dirs.sort();
    let mut found: Vec<Manifest> = Vec::new();
    let mut bad = Vec::new();
    for dir in dirs {
        let read = std::fs::read_to_string(dir.join("plugin.toml")).map_err(|e| e.to_string()).and_then(|t| Manifest::parse(&t, &dir));
        match read {
            Ok(m) => match found.iter().find(|o| o.protocol == m.protocol) {
                Some(o) => bad.push((dir, format!("{} already has the protocol {:?}", o.dir.display(), m.protocol))),
                None => found.push(m),
            },
            Err(e) => bad.push((dir, e)),
        }
    }
    (found, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRC: &str = r##"
protocol = "irc"
name = "IRC"
wire = 1
program = "zeux-irc"
color = "#7fb2ff"
[capabilities]
replies = true
[[login]]
id = "password"
name = "Password"
fields = [
    { id = "server", label = "Server", value = "irc.libera.chat" },
    { id = "password", label = "Password", secret = true, optional = true },
]
"##;

    fn parse(t: &str) -> Result<Manifest, String> {
        Manifest::parse(t, Path::new("/p/irc"))
    }

    #[test]
    fn reads_a_manifest_and_makes_its_login() {
        let m = parse(IRC).unwrap();
        assert_eq!((m.rgb(), m.capabilities.name.as_str(), m.capabilities.replies, m.capabilities.edits), (Some(0x7fb2ff), "IRC", true, false));
        // not in its folder: a program on the PATH
        assert_eq!(m.plugin(Path::new("/z")).program, PathBuf::from("zeux-irc"));
        let r = m.login(0, &[" irc.example.org ".into(), " pass".into()]).unwrap();
        assert!(!format!("{r:?}").contains("pass\""), "{r:?}");
        assert_eq!(r.protocol(), "irc");
        // as it goes to the plugin and is read there
        let line = wire::encode(&r).unwrap();
        match wire::decode::<LoginRequest>(&line).unwrap() {
            LoginRequest::Plugin { protocol, method, fields } => {
                assert_eq!((protocol, method.as_str()), ("irc", "password"));
                assert_eq!((fields["server"].0.as_str(), fields["password"].0.as_str()), ("irc.example.org", " pass"));
            }
            r => panic!("{r:?}"),
        }
        assert_eq!(m.login(0, &[String::new()]).unwrap_err(), "Server is empty.");
        assert!(m.login(0, &["a".into()]).is_ok(), "the password is optional");
        assert!(m.login(1, &[]).is_err());
    }

    #[test]
    fn refuses_what_it_cant_use() {
        for (from, to, why) in [
            ("wire = 1", "wire = 9", "wire version 9"),
            ("\"irc\"", "\"../x\"", "lowercase"),
            ("\"irc\"", "\"matrix\"", "Zeux's own"),
            ("\"zeux-irc\"", "\"../zeux-irc\"", "program"),
            ("\"zeux-irc\"", "\"/bin/sh\"", "program"),
            ("#7fb2ff", "blue", "color"),
            ("id = \"password\", label", "id = \"server\", label", "two fields"),
            ("name = \"IRC\"", "", "name"),
            ("wire = 1", "wire = 1\nneeds = [\"../web\"]", "can't need"),
            ("wire = 1", "wire = 1\nneeds = [\"irc\"]", "can't need"),
            ("wire = 1", "wire = 1\npart = true\nneeds = [\"web\"]", "a part"),
        ] {
            let e = parse(&IRC.replacen(from, to, 1)).unwrap_err();
            assert!(e.contains(why), "{to}: {e}");
        }
    }

    #[test]
    fn finds_plugins_and_says_whats_wrong() {
        let data = std::env::temp_dir().join(format!("zeux-manifests-{}", std::process::id()));
        for (dir, text) in [("a", IRC), ("b", IRC), ("c", "name = 1"), ("d", "")] {
            let d = plugins_dir(&data).join(dir);
            std::fs::create_dir_all(&d).unwrap();
            // "d" has no manifest: not a plugin
            if dir != "d" {
                std::fs::write(d.join("plugin.toml"), text).unwrap();
            }
        }
        // the program in its folder is the one that starts
        let exe = plugins_dir(&data).join("a").join(format!("zeux-irc{}", std::env::consts::EXE_SUFFIX));
        assert!(!find(&data).0[0].is_whole());
        std::fs::write(&exe, "").unwrap();
        let (found, bad) = find(&data);
        assert!(found[0].is_whole());
        // one that comes with Zeux: there when its program is, unless there's one like it
        let ours = [Bundled { manifest: IRC, icon: "<svg/>" }];
        let beside = plugins_dir(&data).join("a");
        assert!(bundled(&ours, &data, &[]).is_empty());
        assert!(bundled(&ours, &beside, &found).is_empty());
        let b = bundled(&ours, &beside, &[]);
        assert_eq!((b.len(), b[0].icon_svg, b[0].plugin(&data).program), (1, "<svg/>", exe.clone()));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].plugin(&data).program, exe);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(bad[0].1.contains("already"), "{bad:?}");
        let _ = std::fs::remove_dir_all(&data);
        assert!(find(&data).0.is_empty());
    }
}
