//! The rail's order: servers and folders as you arranged them, in `rail.toml` next to
//! `prefs.toml`. A server is named by its id in the UI ("{account}\u{1f}{server}"), so the same
//! space on two accounts is two places. Servers not in the file go after the rest in the order
//! the accounts give them; an account's first list can come with an order of its own (Cinny's
//! folders, Element's space order), which is taken while none of its servers are placed yet.
//!
//! Zeux on your other devices has the same rail: a copy of it is kept with each Matrix account
//! (`Doc`), and the newest one counts. An account's id is another one on every device, and a
//! homeserver has no business knowing your servers elsewhere, so a server is a hash there
//! (`key`). One that isn't here (yet) keeps its place as `key:…`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// When the rail your devices share was last arranged, here or there (ms; 0: never told).
    #[serde(default, skip_serializing_if = "never")]
    pub told: u64,
    #[serde(default, rename = "item")]
    pub items: Vec<Item>,
    /// How a server's rooms are ordered, by the server: "space" (as the space has them),
    /// "activity", "name" or "own". One not here: its own way (a bridge's by activity).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rooms: BTreeMap<String, String>,
    /// The order you dragged a server's rooms into (their ids), by the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub own: BTreeMap<String, Vec<String>>,
    /// The profiles (by name) whose rail has an order of its own. The open one's is in
    /// `items` meanwhile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, Vec<Item>>,
    /// The profile whose own order is in `items`, and the others' order while it is.
    #[serde(skip)]
    live: Option<String>,
    #[serde(skip)]
    shared: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Item {
    Folder(Folder),
    Server { server: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub folder: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub servers: Vec<String>,
}

fn never(t: &u64) -> bool {
    *t == 0
}

/// The rail as your devices tell each other.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    #[serde(default)]
    pub time: u64,
    #[serde(default)]
    pub items: Vec<DocItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DocItem {
    Server(String),
    Folder { name: String, servers: Vec<String> },
}

const KEY: &str = "key:";

/// A server for every device: a hash of its platform and its id there, and one with your name
/// there too, which tells two of your accounts in the same server apart.
pub fn key(protocol: &str, handle: &str, server: &str) -> String {
    use sha2::Digest;
    let hash = |s: String| sha2::Sha256::digest(s.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect::<String>();
    let own = if handle.is_empty() { String::new() } else { hash(format!("{protocol}\n{server}\n{handle}")) };
    format!("{}.{own}", hash(format!("{protocol}\n{server}")))
}

/// Which of the servers here (id, key) each key is: the same account's first, then the same
/// server on whatever account is left.
fn servers_of(keys: &[String], here: &[(String, String)]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = vec![None; keys.len()];
    let whole = |k: &str| !k.ends_with('.');
    let server = |k: &str| k.split('.').next().unwrap_or("").to_string();
    for exact in [true, false] {
        for (i, k) in keys.iter().enumerate().filter(|(_, k)| !k.is_empty()) {
            if out[i].is_none() {
                let same = |h: &str| if exact { h == k && whole(h) } else { server(h) == server(k) };
                out[i] = here.iter().find(|(id, h)| same(h) && !out.iter().flatten().any(|o| o == id)).map(|(id, _)| id.clone());
            }
        }
    }
    out
}

/// A row of the rail.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Server { id: String, folder: Option<u32>, last: bool },
    Folder { id: u32, open: bool, members: Vec<String> },
}

/// An order an account suggests (from its own client's settings).
#[derive(Clone, Debug, PartialEq)]
pub enum Suggested {
    Server(String),
    Folder { name: String, servers: Vec<String> },
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("rail.toml"))
}

pub fn load() -> Order {
    let Some(p) = path() else { return Order::default() };
    let Ok(text) = std::fs::read_to_string(&p) else { return Order::default() };
    match toml::from_str(&text) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("zeux: rail.toml is not valid ({}); kept as rail.toml.broken", e.message());
            let _ = std::fs::rename(&p, p.with_extension("toml.broken"));
            Order::default()
        }
    }
}

pub fn save(o: &Order) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut o = o.clone();
    o.put_back();
    match toml::to_string(&o) {
        Ok(text) => {
            let tmp = p.with_extension("toml.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
        Err(e) => eprintln!("zeux: can't write rail.toml: {e}"),
    }
}

/// The rail as it was before another device's first took its place, kept beside it.
pub fn keep_before() {
    let Some(p) = path() else { return };
    let kept = p.with_file_name("rail.before-sync.toml");
    if p.exists() && !kept.exists() {
        let _ = std::fs::copy(&p, &kept);
    }
}

impl Order {
    /// The order the profiles share is in `items` again.
    fn put_back(&mut self) {
        if let Some(p) = self.live.take() {
            let own = std::mem::replace(&mut self.items, std::mem::take(&mut self.shared));
            self.profiles.insert(p, own);
        }
    }

    /// The rail shown is this profile's.
    pub fn open(&mut self, profile: &str) {
        if self.live.as_deref() == Some(profile) || self.live.is_none() && !self.profiles.contains_key(profile) {
            return;
        }
        self.put_back();
        if let Some(own) = self.profiles.get(profile).cloned() {
            self.shared = std::mem::replace(&mut self.items, own);
            self.live = Some(profile.to_string());
        }
    }

    /// The open profile's rail gets an order of its own (as it is now), or goes back to the
    /// one the others share.
    pub fn set_own(&mut self, profile: &str, on: bool) {
        self.open(profile);
        if on == self.live.is_some() {
            return;
        }
        if on {
            self.profiles.insert(profile.to_string(), self.items.clone());
            self.open(profile);
        } else {
            self.put_back();
            self.profiles.remove(profile);
        }
    }

    pub fn has_own(&self, profile: &str) -> bool {
        self.profiles.contains_key(profile)
    }

    /// A profile has another name now, or is gone (`None`); `open` the open one again after.
    pub fn profile_named(&mut self, old: &str, new: Option<&str>) {
        self.put_back();
        if let (Some(own), Some(new)) = (self.profiles.remove(old), new) {
            self.profiles.insert(new.to_string(), own);
        }
    }

    fn placed(&self, id: &str) -> bool {
        self.items.iter().any(|i| match i {
            Item::Server { server } => server == id,
            Item::Folder(f) => f.servers.iter().any(|s| s == id),
        })
    }

    pub fn folder(&self, id: u32) -> Option<&Folder> {
        self.items.iter().find_map(|i| match i {
            Item::Folder(f) if f.folder == id => Some(f),
            _ => None,
        })
    }

    fn folder_mut(&mut self, id: u32) -> Option<&mut Folder> {
        self.items.iter_mut().find_map(|i| match i {
            Item::Folder(f) if f.folder == id => Some(f),
            _ => None,
        })
    }

    /// The folder a server is in.
    pub fn folder_of(&self, id: &str) -> Option<u32> {
        self.items.iter().find_map(|i| match i {
            Item::Folder(f) if f.servers.iter().any(|s| s == id) => Some(f.folder),
            _ => None,
        })
    }

    pub fn folders(&self) -> Vec<(u32, String)> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Folder(f) => Some((f.folder, f.name.clone())),
                _ => None,
            })
            .collect()
    }

    fn next_folder(&self) -> u32 {
        self.items.iter().filter_map(|i| if let Item::Folder(f) = i { Some(f.folder) } else { None }).max().map_or(1, |m| m + 1)
    }

    /// The rail for the servers shown (`shown`, in the accounts' order): what the file places
    /// first, then the rest. A folder with nothing shown in it isn't a row.
    pub fn arrange(&self, shown: &[String]) -> Vec<Row> {
        let is_shown = |id: &str| shown.iter().any(|s| s == id);
        let mut rows = Vec::new();
        for it in &self.items {
            match it {
                // in a folder too (a file from before moves kept both): only the folder has it
                Item::Server { server } if is_shown(server) && self.folder_of(server).is_none() => rows.push(Row::Server { id: server.clone(), folder: None, last: false }),
                Item::Server { .. } => {}
                Item::Folder(f) => {
                    let members: Vec<String> = f.servers.iter().filter(|s| is_shown(s)).cloned().collect();
                    if members.is_empty() {
                        continue;
                    }
                    rows.push(Row::Folder { id: f.folder, open: f.open, members: members.clone() });
                    if f.open {
                        let n = members.len();
                        for (k, id) in members.into_iter().enumerate() {
                            rows.push(Row::Server { id, folder: Some(f.folder), last: k + 1 == n });
                        }
                    }
                }
            }
        }
        for id in shown.iter().filter(|id| !self.placed(id)) {
            rows.push(Row::Server { id: id.clone(), folder: None, last: false });
        }
        rows
    }

    /// Writes down the order as shown, so a move has places to go between (servers not in the
    /// file yet get their place at the end, as they are shown).
    fn settle(&mut self, shown: &[String]) {
        for id in shown {
            if !self.placed(id) {
                self.items.push(Item::Server { server: id.clone() });
            }
        }
    }

    /// Takes out a server from wherever it is (a folder left empty goes too).
    fn take(&mut self, id: &str) {
        self.items.retain(|i| !matches!(i, Item::Server { server } if server == id));
        for i in self.items.iter_mut() {
            if let Item::Folder(f) = i {
                f.servers.retain(|s| s != id);
            }
        }
        self.items.retain(|i| !matches!(i, Item::Folder(f) if f.servers.is_empty()));
    }

    /// The top-level position of a server or a folder.
    fn top_pos(&self, what: &Target) -> Option<usize> {
        self.items.iter().position(|i| match (i, what) {
            (Item::Server { server }, Target::Server(id)) => server == id,
            (Item::Folder(f), Target::Folder(id)) => f.folder == *id,
            (Item::Folder(f), Target::Server(id)) => f.servers.iter().any(|s| s == id),
            _ => false,
        })
    }

    /// Moves a server (or a folder) one place up or down among what's shown: inside its
    /// folder while it's in one.
    pub fn step(&mut self, shown: &[String], what: &Target, down: bool) -> bool {
        self.settle(shown);
        let is_shown = |id: &String| shown.contains(id);
        if let Target::Server(id) = what {
            if let Some(fid) = self.folder_of(id) {
                let f = self.folder_mut(fid).unwrap();
                let vis: Vec<usize> = (0..f.servers.len()).filter(|&k| is_shown(&f.servers[k])).collect();
                let Some(at) = vis.iter().position(|&k| f.servers[k] == *id) else { return false };
                let to = if down { vis.get(at + 1) } else { at.checked_sub(1).and_then(|a| vis.get(a)) };
                let Some(&to) = to else { return false };
                let from = vis[at];
                f.servers.swap(from, to);
                return true;
            }
        }
        let item_shown = |i: &Item| match i {
            Item::Server { server } => is_shown(server),
            Item::Folder(f) => f.servers.iter().any(is_shown),
        };
        let vis: Vec<usize> = (0..self.items.len()).filter(|&k| item_shown(&self.items[k])).collect();
        let Some(pos) = self.top_pos(what) else { return false };
        let Some(at) = vis.iter().position(|&k| k == pos) else { return false };
        let to = if down { vis.get(at + 1) } else { at.checked_sub(1).and_then(|a| vis.get(a)) };
        let Some(&to) = to else { return false };
        self.items.swap(pos, to);
        true
    }

    /// Moves a server to the top of the rail (out of its folder).
    pub fn to_top(&mut self, shown: &[String], id: &str) {
        self.settle(shown);
        self.take(id);
        self.items.insert(0, Item::Server { server: id.to_string() });
    }

    /// Drops what's being dragged before rail row `before` (`rows.len()`: at the end), or into
    /// the folder or onto the server at row `onto` (which makes a folder of the two).
    pub fn drop(&mut self, shown: &[String], rows: &[Row], what: &Target, before: Option<usize>, onto: Option<usize>) {
        self.settle(shown);
        if let Some(o) = onto {
            match (rows.get(o), what) {
                (Some(Row::Folder { id, .. }), Target::Server(s)) => return self.into_folder(shown, s, *id),
                (Some(Row::Server { id: other, folder: Some(f), .. }), Target::Server(s)) if other != s => return self.into_folder(shown, s, *f),
                (Some(Row::Server { id: other, folder: None, .. }), Target::Server(s)) if other != s => {
                    let other = other.clone();
                    self.new_folder(shown, &other, "");
                    if let Some(f) = self.folder_of(&other) {
                        self.into_folder(shown, s, f);
                    }
                    return;
                }
                _ => return,
            }
        }
        let Some(before) = before else { return };
        // the row it lands before: in a folder (an open one's members) or at the top level
        let anchor = rows.get(before).cloned();
        if let (Target::Folder(f), Some(Row::Server { folder: Some(g), .. })) = (what, &anchor) {
            if f == g {
                return;
            }
        }
        match (what, &anchor) {
            (Target::Server(s), Some(Row::Server { id: a, folder: Some(f), .. })) => {
                if a == s {
                    return;
                }
                let (s, a, f) = (s.clone(), a.clone(), *f);
                self.take(&s);
                if let Some(fd) = self.folder_mut(f) {
                    let at = fd.servers.iter().position(|x| *x == a).unwrap_or(fd.servers.len());
                    fd.servers.insert(at, s);
                } else {
                    self.items.push(Item::Server { server: s });
                }
            }
            _ => {
                // a server dropped right after the last member of an open folder stays in it
                let prev = before.checked_sub(1).and_then(|p| rows.get(p));
                if let (Target::Server(s), Some(Row::Server { id: p, folder: Some(f), last: true }), Some(Row::Server { folder: None, .. }) | Some(Row::Folder { .. }) | None) = (what, prev, &anchor) {
                    if p != s && self.folder_of(s) == Some(*f) {
                        // dragged within its folder to the end of it
                        let (s, f) = (s.clone(), *f);
                        let fd = self.folder_mut(f).unwrap();
                        fd.servers.retain(|x| *x != s);
                        fd.servers.push(s);
                        return;
                    }
                }
                let item = match what {
                    Target::Server(s) => {
                        let s = s.clone();
                        self.take(&s);
                        Item::Server { server: s }
                    }
                    Target::Folder(f) => {
                        let Some(pos) = self.top_pos(what) else { return };
                        let _ = f;
                        self.items.remove(pos)
                    }
                };
                let at = match &anchor {
                    Some(Row::Server { id, .. }) => self.top_pos(&Target::Server(id.clone())),
                    Some(Row::Folder { id, .. }) => self.top_pos(&Target::Folder(*id)),
                    None => None,
                };
                match at {
                    Some(at) => self.items.insert(at, item),
                    None => self.items.push(item),
                }
            }
        }
    }

    /// A new folder in the server's place, with the server in it. Gives the folder's id.
    pub fn new_folder(&mut self, shown: &[String], id: &str, name: &str) -> u32 {
        self.settle(shown);
        let fid = self.next_folder();
        let at = self.top_pos(&Target::Server(id.to_string())).unwrap_or(self.items.len());
        self.take(id);
        let folder = Item::Folder(Folder { folder: fid, name: name.to_string(), open: false, servers: vec![id.to_string()] });
        self.items.insert(at.min(self.items.len()), folder);
        fid
    }

    pub fn into_folder(&mut self, shown: &[String], id: &str, folder: u32) {
        self.settle(shown);
        if self.folder_of(id) == Some(folder) || self.folder(folder).is_none() {
            return;
        }
        self.take(id);
        if let Some(f) = self.folder_mut(folder) {
            f.servers.push(id.to_string());
        }
    }

    /// Out of its folder, right after it.
    pub fn out_of_folder(&mut self, id: &str) {
        let Some(fid) = self.folder_of(id) else { return };
        let at = self.top_pos(&Target::Folder(fid)).map_or(self.items.len(), |p| p + 1);
        self.take(id);
        let at = at.min(self.items.len());
        // the folder may have gone (it was its last server): then it takes the folder's place
        let at = if self.folder(fid).is_none() { at.saturating_sub(1) } else { at };
        self.items.insert(at, Item::Server { server: id.to_string() });
    }

    /// The folder's servers back in the rail, in its place.
    pub fn ungroup(&mut self, folder: u32) {
        let Some(pos) = self.top_pos(&Target::Folder(folder)) else { return };
        let Item::Folder(f) = self.items.remove(pos) else { return };
        for (k, s) in f.servers.into_iter().enumerate() {
            self.items.insert(pos + k, Item::Server { server: s });
        }
    }

    pub fn toggle(&mut self, folder: u32) {
        if let Some(f) = self.folder_mut(folder) {
            f.open = !f.open;
        }
    }

    pub fn rename(&mut self, folder: u32, name: &str) {
        if let Some(f) = self.folder_mut(folder) {
            f.name = name.trim().to_string();
        }
    }

    /// An account's servers (`prefix`ed ids) as the profiles' shared order has them, for its
    /// other clients: what `suggest` takes, the other way.
    pub fn of_account(&self, prefix: &str) -> Vec<Suggested> {
        let items = if self.live.is_some() { &self.shared } else { &self.items };
        let own = |s: &String| s.strip_prefix(prefix).map(str::to_string);
        items
            .iter()
            .filter_map(|i| match i {
                Item::Server { server } => own(server).map(Suggested::Server),
                Item::Folder(f) => Some(f.servers.iter().filter_map(own).collect::<Vec<_>>()).filter(|v| !v.is_empty()).map(|servers| Suggested::Folder { name: f.name.clone(), servers }),
            })
            .collect()
    }

    /// The order the profiles share.
    fn common(&mut self) -> &mut Vec<Item> {
        if self.live.is_some() { &mut self.shared } else { &mut self.items }
    }

    /// The servers the shared order places that this device has (or had).
    pub fn placed_here(&self) -> Vec<String> {
        let items = if self.live.is_some() { &self.shared } else { &self.items };
        let all = items.iter().flat_map(|i| match i {
            Item::Server { server } => std::slice::from_ref(server),
            Item::Folder(f) => f.servers.as_slice(),
        });
        all.filter(|s| !s.starts_with(KEY)).cloned().collect()
    }

    /// The shared order for your other devices.
    pub fn doc(&self, key: &dyn Fn(&str) -> String) -> Vec<DocItem> {
        let items = if self.live.is_some() { &self.shared } else { &self.items };
        let key = |s: &String| s.strip_prefix(KEY).map_or_else(|| key(s), str::to_string);
        items
            .iter()
            .map(|i| match i {
                Item::Server { server } => DocItem::Server(key(server)),
                Item::Folder(f) => DocItem::Folder { name: f.name.clone(), servers: f.servers.iter().map(key).collect() },
            })
            .collect()
    }

    /// Another device's order is the shared one now. `here`: the servers this device has or has
    /// placed, with their keys; those the other doesn't know go at the end, as they were.
    pub fn adopt(&mut self, doc: &Doc, here: &[(String, String)]) {
        let keys: Vec<String> = doc.items.iter().flat_map(|i| match i {
            DocItem::Server(k) => std::slice::from_ref(k),
            DocItem::Folder { servers, .. } => servers.as_slice(),
        }).cloned().collect();
        let found = servers_of(&keys, here);
        let mut ids = keys.iter().zip(&found).map(|(k, f)| f.clone().unwrap_or_else(|| format!("{KEY}{k}")));
        let was = std::mem::take(self.common());
        let mut next = was.iter().filter_map(|i| if let Item::Folder(f) = i { Some(f.folder) } else { None }).max().unwrap_or(0);
        let mut used: Vec<u32> = Vec::new();
        let mut items: Vec<Item> = Vec::new();
        for it in &doc.items {
            match it {
                DocItem::Server(_) => items.extend(ids.next().map(|server| Item::Server { server })),
                DocItem::Folder { name, servers } => {
                    let servers: Vec<String> = ids.by_ref().take(servers.len()).collect();
                    // the folder it is here: open as you left it
                    let same = was.iter().find_map(|i| match i {
                        Item::Folder(f) if !used.contains(&f.folder) && f.servers.iter().any(|s| servers.contains(s)) => Some((f.folder, f.open)),
                        _ => None,
                    });
                    let (folder, open) = same.unwrap_or_else(|| {
                        next += 1;
                        (next, false)
                    });
                    used.push(folder);
                    items.push(Item::Folder(Folder { folder, name: name.clone(), open, servers }));
                }
            }
        }
        let missing = |s: &String| !s.starts_with(KEY) && !found.iter().flatten().any(|f| f == s);
        for it in was {
            match it {
                Item::Server { server } if missing(&server) => items.push(Item::Server { server }),
                Item::Folder(mut f) => {
                    f.servers.retain(missing);
                    if used.contains(&f.folder) {
                        next += 1;
                        f.folder = next;
                    }
                    if !f.servers.is_empty() {
                        items.push(Item::Folder(f));
                    }
                }
                Item::Server { .. } => {}
            }
        }
        *self.common() = items;
        self.told = doc.time;
    }

    /// Whether another device placed servers that aren't here.
    pub fn waits(&self) -> bool {
        let key = |s: &String| s.starts_with(KEY);
        self.items.iter().chain(&self.shared).any(|i| match i {
            Item::Server { server } => key(server),
            Item::Folder(f) => f.servers.iter().any(key),
        })
    }

    /// Servers that came take the places another device gave them.
    pub fn arrived(&mut self, here: &[(String, String)]) -> bool {
        let mut any = false;
        for items in [&mut self.items, &mut self.shared] {
            let mut all: Vec<&mut String> = items
                .iter_mut()
                .flat_map(|i| match i {
                    Item::Server { server } => std::slice::from_mut(server).iter_mut(),
                    Item::Folder(f) => f.servers.iter_mut(),
                })
                .collect();
            let free: Vec<(String, String)> = here.iter().filter(|(id, _)| !all.iter().any(|s| *s == id)).cloned().collect();
            let keys: Vec<String> = all.iter().map(|s| s.strip_prefix(KEY).unwrap_or("").to_string()).collect();
            for (s, id) in all.iter_mut().zip(servers_of(&keys, &free)) {
                if let Some(id) = id {
                    **s = id;
                    any = true;
                }
            }
        }
        any
    }

    /// An account's own order, while none of its servers (`prefix`ed ids) are placed: they
    /// go at the end in that order, its folders as folders. Gives whether anything changed.
    pub fn suggest(&mut self, prefix: &str, order: &[Suggested]) -> bool {
        let mine = |id: &str| id.starts_with(prefix);
        let any_placed = self.items.iter().any(|i| match i {
            Item::Server { server } => mine(server),
            Item::Folder(f) => f.servers.iter().any(|s| mine(s)),
        });
        if any_placed || order.is_empty() {
            return false;
        }
        for s in order {
            match s {
                Suggested::Server(id) => {
                    let id = format!("{prefix}{id}");
                    if !self.placed(&id) {
                        self.items.push(Item::Server { server: id });
                    }
                }
                Suggested::Folder { name, servers } => {
                    let servers: Vec<String> = servers.iter().map(|s| format!("{prefix}{s}")).filter(|s| !self.placed(s)).collect();
                    if servers.is_empty() {
                        continue;
                    }
                    let folder = self.next_folder();
                    self.items.push(Item::Folder(Folder { folder, name: name.clone(), open: false, servers }));
                }
            }
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Server(String),
    Folder(u32),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_accounts_own_part() {
        let server = |s: &str| Item::Server { server: s.into() };
        let folder = |n: u32, name: &str, s: &[&str]| Item::Folder(Folder { folder: n, name: name.into(), open: true, servers: ids(s) });
        let mut o = Order { items: vec![server("a/1"), folder(1, "Mix", &["b/7", "a/2"]), folder(2, "Theirs", &["b/8"]), server("b/9"), server("a/3")], ..Default::default() };
        let told = vec![Suggested::Server("1".into()), Suggested::Folder { name: "Mix".into(), servers: ids(&["2"]) }, Suggested::Server("3".into())];
        assert_eq!(o.of_account("a/"), told);
        // a profile's own order stays here
        o.set_own("Work", true);
        o.items.reverse();
        assert_eq!(o.of_account("a/"), told);
    }

    fn flat(rows: &[Row]) -> String {
        rows.iter()
            .map(|r| match r {
                Row::Server { id, folder: Some(_), .. } => format!("  {id}"),
                Row::Server { id, .. } => id.clone(),
                Row::Folder { id, open, members } => format!("[{id}{} {}]", if *open { " open" } else { "" }, members.join(" ")),
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn unplaced_servers_follow_in_the_accounts_order() {
        let o = Order::default();
        assert_eq!(flat(&o.arrange(&ids(&["a", "b", "c"]))), "a,b,c");
        let o = Order { items: vec![Item::Server { server: "c".into() }, Item::Server { server: "gone".into() }], ..Default::default() };
        assert_eq!(flat(&o.arrange(&ids(&["a", "b", "c"]))), "c,a,b");
    }

    #[test]
    fn folders_show_their_members_when_open() {
        let shown = ids(&["a", "b", "c", "d"]);
        let mut o = Order::default();
        let f = o.new_folder(&shown, "b", "Games");
        o.into_folder(&shown, "d", f);
        assert_eq!(flat(&o.arrange(&shown)), "a,[1 b d],c");
        o.toggle(f);
        let rows = o.arrange(&shown);
        assert_eq!(flat(&rows), "a,[1 open b d],  b,  d,c");
        assert!(matches!(&rows[3], Row::Server { last: true, .. }));
        // a folder with nothing shown isn't a row
        assert_eq!(flat(&o.arrange(&ids(&["a", "c"]))), "a,c");
    }

    #[test]
    fn steps_and_drops() {
        let shown = ids(&["a", "b", "c"]);
        let mut o = Order::default();
        assert!(o.step(&shown, &Target::Server("c".into()), false));
        assert_eq!(flat(&o.arrange(&shown)), "a,c,b");
        assert!(!o.step(&shown, &Target::Server("a".into()), false));
        // dropping a onto b makes a folder of the two, in b's place
        let rows = o.arrange(&shown);
        o.drop(&shown, &rows, &Target::Server("a".into()), None, Some(2));
        assert_eq!(flat(&o.arrange(&shown)), "c,[1 b a]");
        // a folder moves as one
        assert!(o.step(&shown, &Target::Folder(1), false));
        assert_eq!(flat(&o.arrange(&shown)), "[1 b a],c");
        // c dropped before the folder
        let rows = o.arrange(&shown);
        o.drop(&shown, &rows, &Target::Server("c".into()), Some(0), None);
        assert_eq!(flat(&o.arrange(&shown)), "c,[1 b a]");
        // out of the folder, then the last one leaves: the folder goes
        o.out_of_folder("b");
        assert_eq!(flat(&o.arrange(&shown)), "c,[1 a],b");
        o.out_of_folder("a");
        assert_eq!(flat(&o.arrange(&shown)), "c,a,b");
        assert!(o.folders().is_empty());
    }

    #[test]
    fn drops_inside_an_open_folder() {
        let shown = ids(&["a", "b", "c", "d"]);
        let mut o = Order::default();
        let f = o.new_folder(&shown, "a", "");
        o.into_folder(&shown, "b", f);
        o.toggle(f);
        // rows: [1 open a b],  a,  b, c, d
        let rows = o.arrange(&shown);
        o.drop(&shown, &rows, &Target::Server("d".into()), Some(1), None);
        assert_eq!(flat(&o.arrange(&shown)), "[1 open d a b],  d,  a,  b,c");
        // d to the end of its own folder (before c, right after b): stays in it
        let rows = o.arrange(&shown);
        o.drop(&shown, &rows, &Target::Server("d".into()), Some(4), None);
        assert_eq!(flat(&o.arrange(&shown)), "[1 open a b d],  a,  b,  d,c");
        o.ungroup(f);
        assert_eq!(flat(&o.arrange(&shown)), "a,b,d,c");
    }

    #[test]
    fn devices_share_the_rail() {
        // an id is "account/server" here, the account "a" is "me", "b" is "you"
        let k = |id: &str| {
            let (a, s) = id.split_once('/').unwrap();
            key("m", if a.starts_with('a') { "me" } else { "you" }, s)
        };
        let here = |v: &[&str]| v.iter().map(|s| (s.to_string(), k(s))).collect::<Vec<_>>();
        let server = |s: &str| Item::Server { server: s.into() };
        let folder = |n: u32, name: &str, open: bool, s: &[&str]| Item::Folder(Folder { folder: n, name: name.into(), open, servers: ids(s) });
        let pc = Order { items: vec![server("b/1"), folder(4, "Work", true, &["a/2", "a/3"]), server("a/1"), server("a/gone")], ..Default::default() };
        let doc = Doc { time: 9, items: pc.doc(&k) };
        // as JSON and back
        let doc: Doc = serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        // the phone's accounts have other ids; one server is only there, one not there yet
        let mut phone = Order { items: vec![server("a9/5"), folder(1, "W", false, &["a9/3"]), server("a9/1")], ..Default::default() };
        phone.adopt(&doc, &here(&["a9/1", "a9/3", "a9/5", "b9/1"]));
        assert_eq!(phone.told, 9);
        let key2 = format!("key:{}", k("a/2"));
        let gone = format!("key:{}", k("a/gone"));
        assert_eq!(phone.items, vec![server("b9/1"), folder(1, "Work", false, &[&key2, "a9/3"]), server("a9/1"), server(&gone), server("a9/5")]);
        assert!(phone.waits());
        assert!(phone.arrived(&here(&["a9/1", "a9/2", "a9/3"])));
        assert_eq!(phone.items[1], folder(1, "Work", false, &["a9/2", "a9/3"]));
        assert!(!phone.arrived(&here(&["a9/1", "a9/2", "a9/3"])));
        // what it tells back is what it was told, and its own
        let back = phone.doc(&k);
        assert_eq!(back[..4], doc.items[..]);
        // a nickname that changed: still the same server
        let renamed = vec![("a9/1".to_string(), key("m", "other", "1"))];
        let mut o = Order::default();
        o.adopt(&Doc { time: 1, items: vec![DocItem::Server(k("a/1"))] }, &renamed);
        assert_eq!(o.items, vec![server("a9/1")]);
        // a profile's own order stays as it is
        phone.set_own("Mine", true);
        let own = phone.items.clone();
        phone.adopt(&Doc { time: 10, items: vec![] }, &[]);
        assert_eq!(phone.items, own);
        // and the file keeps all of it
        assert_eq!(toml::from_str::<Order>(&toml::to_string(&pc).unwrap()).unwrap().items, pc.items);
    }

    #[test]
    fn an_accounts_order_is_taken_once() {
        let mut o = Order::default();
        let p = "matrix/x\u{1f}";
        let order = vec![Suggested::Server("!b".into()), Suggested::Folder { name: "Work".into(), servers: vec!["!c".into(), "!a".into()] }];
        assert!(o.suggest(p, &order));
        let shown: Vec<String> = ["!a", "!b", "!c", "other"].iter().map(|s| format!("{p}{s}")).collect();
        let rows = o.arrange(&shown);
        assert_eq!(rows.len(), 3);
        assert!(matches!(&rows[1], Row::Folder { members, .. } if members.len() == 2 && members[0].ends_with("!c")));
        assert_eq!(o.folder(1).unwrap().name, "Work");
        // placed now: a later order from the account changes nothing
        assert!(!o.suggest(p, &[Suggested::Server("!a".into())]));
    }

    #[test]
    fn a_server_in_a_folder_and_outside_shows_once() {
        let mut o = Order::default();
        o.items.push(Item::Server { server: "a".into() });
        o.items.push(Item::Folder(Folder { folder: 1, name: String::new(), open: true, servers: ids(&["a", "b"]) }));
        assert_eq!(flat(&o.arrange(&ids(&["a", "b"]))), flat(&[
            Row::Folder { id: 1, open: true, members: ids(&["a", "b"]) },
            Row::Server { id: "a".into(), folder: Some(1), last: false },
            Row::Server { id: "b".into(), folder: Some(1), last: true },
        ]));
    }

    #[test]
    fn file_round_trip() {
        let mut o = Order::default();
        let shown = ids(&["a", "b"]);
        o.new_folder(&shown, "b", "Fun \"stuff\"");
        let text = toml::to_string(&o).unwrap();
        assert_eq!(toml::from_str::<Order>(&text).unwrap(), o);
    }

    #[test]
    fn a_profile_can_have_an_order_of_its_own() {
        let shown = ids(&["a", "b", "c"]);
        let mut o = Order::default();
        o.open("Main");
        o.to_top(&shown, "c");
        o.set_own("Work", true);
        assert_eq!(flat(&o.arrange(&shown)), "c,a,b");
        o.to_top(&shown, "b");
        o.new_folder(&shown, "a", "Games");
        assert_eq!(flat(&o.arrange(&shown)), "b,c,[1 a]");
        // the others' stays as it was, in the file too, whichever is open when it's written
        let mut file = o.clone();
        file.put_back();
        let mut read = toml::from_str::<Order>(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(flat(&read.arrange(&shown)), "c,a,b");
        read.open("Work");
        assert_eq!(flat(&read.arrange(&shown)), "b,c,[1 a]");
        o.open("Main");
        assert_eq!(flat(&o.arrange(&shown)), "c,a,b");
        // renamed, it keeps it; back to the shared one, it's gone
        o.profile_named("Work", Some("Job"));
        o.open("Job");
        assert!(o.has_own("Job") && !o.has_own("Work"));
        assert_eq!(flat(&o.arrange(&shown)), "b,c,[1 a]");
        o.set_own("Job", false);
        assert!(!o.has_own("Job"));
        assert_eq!(flat(&o.arrange(&shown)), "c,a,b");
    }
}
