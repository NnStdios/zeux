//! The member lists beside a server's channels, as Discord's client gets them: not everybody, but
//! the stretches of the list the page has on screen (`GUILD_MEMBER_LIST_UPDATE`), and from then on
//! what changes in them. Channels that not everyone may see have a list of their own, and the page
//! goes on hearing of the ones it showed before, so each list is kept by itself: what changes in
//! one never touches another.

use crate::model::{Chan, Guild, VIEW_CHANNEL};
use std::collections::HashMap;
use zeux_core::{MemberCount, MemberInfo};

/// A server, and which of its lists: "everyone", or a number made of who may see the channel.
pub type Key = (String, String);

/// This many lists are kept, those that came last.
const LISTS: usize = 40;
/// No list is this long; a place past it is a mistake.
const LONGEST: usize = 1_000_000;

/// A line of a list: a group's heading, or somebody.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Group,
    Member(MemberInfo),
}

#[derive(Default)]
struct List {
    /// None: a line that hasn't been on the page.
    lines: Vec<Option<Line>>,
    /// When a stretch of it last came.
    came: u64,
    /// How many are in all of it.
    many: MemberCount,
}

#[derive(Default)]
pub struct Lists {
    all: HashMap<Key, List>,
    count: u64,
}

/// What an event does to a list.
pub enum Op {
    /// These lines from `from` on, up to `to`. Fewer than that: the list ends there.
    Sync { from: usize, to: usize, lines: Vec<Line> },
    Insert(usize, Line),
    Update(usize, Line),
    Delete(usize),
    /// The page doesn't have these any longer.
    Forget { from: usize, to: usize },
}

impl Lists {
    pub fn apply(&mut self, key: &Key, op: Op) {
        self.count += 1;
        let came = self.count;
        if !self.all.contains_key(key) && self.all.len() >= LISTS {
            if let Some(old) = self.all.iter().min_by_key(|(_, l)| l.came).map(|(k, _)| k.clone()) {
                self.all.remove(&old);
            }
        }
        let list = self.all.entry(key.clone()).or_default();
        let lines = &mut list.lines;
        match op {
            Op::Sync { from, to, lines: new } if from < LONGEST => {
                list.came = came;
                let end = from + new.len();
                if lines.len() < end {
                    lines.resize(end, None);
                }
                let ends = to >= from && new.len() < to - from + 1;
                for (at, line) in lines[from..end].iter_mut().zip(new) {
                    *at = Some(line);
                }
                if ends {
                    lines.truncate(end);
                }
            }
            Op::Insert(at, line) if at < LONGEST => {
                if lines.len() < at {
                    lines.resize(at, None);
                }
                lines.insert(at, Some(line));
            }
            Op::Update(at, line) => {
                if let Some(x) = lines.get_mut(at) {
                    *x = Some(line);
                }
            }
            Op::Delete(at) if at < lines.len() => drop(lines.remove(at)),
            Op::Forget { from, to } => {
                let end = lines.len().min(to.saturating_add(1));
                if from < end {
                    lines[from..end].fill(None);
                }
            }
            _ => {}
        }
    }

    /// How many are in a list, as its event says: its groups with how many each has (the roles
    /// shown apart, then who's online and, on a small server, offline), and what the server has.
    pub fn counted(&mut self, key: &Key, groups: &[(String, u32)], online: u32, server: u32) {
        let Some(list) = self.all.get_mut(key) else { return };
        let sum: u32 = groups.iter().map(|g| g.1).sum();
        let offline = groups.iter().find(|g| g.0 == "offline").map(|g| g.1);
        list.many = match offline {
            // all of them are in the list
            Some(n) => MemberCount { all: sum, online: sum - n },
            // a large server: the ones offline aren't listed, and only of the list everyone is in
            // it is known how many those are
            None => {
                let online = if groups.is_empty() { online } else { sum };
                MemberCount { all: if key.1 == "everyone" { server.max(online) } else { online }, online }
            }
        };
    }

    pub fn count(&self, key: &Key) -> MemberCount {
        self.all.get(key).map(|l| l.many).unwrap_or_default()
    }

    /// Which list is beside a channel: its own, or, should Discord name it another way, the one of its
    /// server that came last.
    pub fn of(&self, g: &Guild, ch: &Chan) -> Option<Key> {
        let key = (g.id.clone(), id_of(g, ch));
        if self.all.contains_key(&key) {
            return Some(key);
        }
        self.all.iter().filter(|(k, _)| k.0 == g.id).max_by_key(|(_, l)| l.came).map(|(k, _)| k.clone())
    }

    /// Those of it that came.
    pub fn members(&self, key: &Key) -> impl Iterator<Item = &MemberInfo> {
        self.all.get(key).into_iter().flat_map(|l| &l.lines).filter_map(|l| if let Some(Line::Member(m)) = l { Some(m) } else { None })
    }

    /// Everybody of a server's lists.
    pub fn in_server(&self, guild: &str) -> impl Iterator<Item = &MemberInfo> {
        self.all.iter().filter(move |(k, _)| k.0 == guild).flat_map(|(k, _)| self.members(k))
    }

    /// The line on which the first `known` people of a list end, which is where the page has to be for
    /// more of them to come.
    pub fn line_after(&self, key: &Key, known: usize) -> usize {
        let Some(l) = self.all.get(key) else { return 0 };
        let mut seen = 0;
        l.lines.iter().position(|x| {
            seen += usize::from(matches!(x, Some(Line::Member(_))));
            seen >= known
        }).map_or(l.lines.len(), |i| i + 1)
    }
}

/// The name of a channel's list: "everyone" where everyone may see the channel, else a hash of the
/// roles and people that are let in or kept out.
fn id_of(g: &Guild, ch: &Chan) -> String {
    let everyone = g.roles.get(&g.id).map_or(0, |r| r.perms);
    let own = ch.overwrites.iter().find(|o| o.id == g.id);
    if own.map_or(everyone, |o| everyone & !o.deny | o.allow) & VIEW_CHANNEL != 0 {
        return "everyone".into();
    }
    let mut who: Vec<String> = ch
        .overwrites
        .iter()
        .filter_map(|o| match (o.allow & VIEW_CHANNEL != 0, o.deny & VIEW_CHANNEL != 0) {
            (true, _) => Some(format!("allow:{}", o.id)),
            (false, true) => Some(format!("deny:{}", o.id)),
            _ => None,
        })
        .collect();
    who.sort();
    murmur3(who.join(",").as_bytes()).to_string()
}

/// MurmurHash3 (x86, 32 bits, seed 0).
fn murmur3(data: &[u8]) -> u32 {
    let mix = |k: u32| k.wrapping_mul(0xcc9e_2d51).rotate_left(15).wrapping_mul(0x1b87_3593);
    let mut h = 0u32;
    let (whole, rest) = data.as_chunks::<4>();
    for c in whole {
        h = (h ^ mix(u32::from_le_bytes(*c))).rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
    }
    if !rest.is_empty() {
        h ^= mix(rest.iter().rev().fold(0, |k, b| k << 8 | u32::from(*b)));
    }
    h ^= data.len() as u32;
    h = (h ^ h >> 16).wrapping_mul(0x85eb_ca6b);
    h = (h ^ h >> 13).wrapping_mul(0xc2b2_ae35);
    h ^ h >> 16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Overwrite, Role};

    fn who(n: usize) -> Line {
        Line::Member(MemberInfo { id: n.to_string(), ..Default::default() })
    }

    fn key(g: &str, l: &str) -> Key {
        (g.into(), l.into())
    }

    fn ids(l: &Lists, k: &Key) -> Vec<usize> {
        l.members(k).map(|m| m.id.parse().unwrap()).collect()
    }

    #[test]
    fn a_long_list_comes_in_stretches() {
        let (mut l, k) = (Lists::default(), key("1", "everyone"));
        l.apply(&k, Op::Sync { from: 0, to: 99, lines: std::iter::once(Line::Group).chain((1..100).map(who)).collect() });
        // further down, with a gap before it
        l.apply(&k, Op::Sync { from: 300, to: 399, lines: (300..400).map(who).collect() });
        assert_eq!(ids(&l, &k).len(), 199);
        l.apply(&k, Op::Sync { from: 100, to: 199, lines: (100..200).map(who).collect() });
        // the first stretch again: what's after it stays
        l.apply(&k, Op::Sync { from: 0, to: 99, lines: std::iter::once(Line::Group).chain((1..100).map(who)).collect() });
        assert_eq!(ids(&l, &k), (1..200).chain(300..400).collect::<Vec<_>>());
        assert_eq!((l.line_after(&k, 199), l.line_after(&k, 299), l.line_after(&k, 1000)), (200, 400, 400));
        // somebody comes, and goes: the ones after move
        l.apply(&k, Op::Insert(1, who(9000)));
        assert_eq!((ids(&l, &k)[0], ids(&l, &k).len()), (9000, 300));
        l.apply(&k, Op::Delete(1));
        l.apply(&k, Op::Update(1, who(9001)));
        assert_eq!(ids(&l, &k)[..2], [9001, 2]);
        l.apply(&k, Op::Forget { from: 100, to: 199 });
        assert_eq!(ids(&l, &k).len(), 199);
        // the list became shorter
        l.apply(&k, Op::Sync { from: 0, to: 99, lines: vec![Line::Group, who(1)] });
        assert_eq!(ids(&l, &k), [1]);
        // nonsense
        l.apply(&k, Op::Insert(usize::MAX, who(1)));
        l.apply(&k, Op::Sync { from: usize::MAX, to: 0, lines: vec![who(1)] });
        l.apply(&k, Op::Delete(77));
        assert_eq!(ids(&l, &k), [1]);
    }

    #[test]
    fn how_many_there_are() {
        let (mut l, k, own) = (Lists::default(), key("1", "everyone"), key("1", "77"));
        let groups = |g: &[(&str, u32)]| g.iter().map(|g| (g.0.to_string(), g.1)).collect::<Vec<_>>();
        for k in [&k, &own] {
            l.apply(k, Op::Sync { from: 0, to: 99, lines: vec![Line::Group, who(1)] });
        }
        let count = |l: &Lists, k: &Key| (l.count(k).all, l.count(k).online);
        // a small server's has everybody, role by role
        l.counted(&k, &groups(&[("500", 2), ("online", 30), ("offline", 68)]), 32, 100);
        assert_eq!(count(&l, &k), (100, 32));
        // a large one's doesn't have those offline
        l.counted(&k, &groups(&[("500", 20), ("online", 980)]), 1000, 30000);
        assert_eq!(count(&l, &k), (30000, 1000));
        // of a channel few may see, only those online are known
        l.counted(&own, &groups(&[("online", 7)]), 1000, 30000);
        assert_eq!((count(&l, &own), count(&l, &key("2", "everyone"))), ((7, 7), (0, 0)));
    }

    #[test]
    fn lists_are_apart() {
        let mut l = Lists::default();
        let (a, b, other) = (key("1", "everyone"), key("1", "77"), key("2", "everyone"));
        for (k, n) in [(&a, 1), (&b, 2), (&other, 3)] {
            l.apply(k, Op::Sync { from: 0, to: 99, lines: vec![Line::Group, who(n)] });
        }
        l.apply(&other, Op::Insert(1, who(4)));
        assert_eq!((ids(&l, &a), ids(&l, &b), ids(&l, &other)), (vec![1], vec![2], vec![4, 3]));
        let mut both: Vec<_> = l.in_server("1").map(|m| m.id.clone()).collect();
        both.sort();
        assert_eq!(both, ["1", "2"]);
        // the ones that came long ago go
        (0..LISTS).for_each(|n| l.apply(&key("9", &n.to_string()), Op::Sync { from: 0, to: 0, lines: vec![who(n)] }));
        assert_eq!((l.all.len(), ids(&l, &a).len()), (LISTS, 0));
    }

    #[test]
    fn which_list_is_beside_a_channel() {
        // (the reference's own values)
        assert_eq!((murmur3(b""), murmur3(b"hello"), murmur3(b"hello, world")), (0, 0x248b_fa47, 0x149b_bb7f));
        let mut g = Guild { id: "1".into(), ..Default::default() };
        g.roles.insert("1".into(), Role { perms: VIEW_CHANNEL, ..Default::default() });
        let with = |o: &[(&str, u64, u64)]| Chan { overwrites: o.iter().map(|(id, allow, deny)| Overwrite { id: id.to_string(), kind: 0, allow: *allow, deny: *deny }).collect(), ..Default::default() };
        assert_eq!(id_of(&g, &with(&[])), "everyone");
        assert_eq!(id_of(&g, &with(&[("5", 0, VIEW_CHANNEL)])), "everyone");
        let hidden = with(&[("5", VIEW_CHANNEL, 0), ("1", 0, VIEW_CHANNEL), ("6", 1, 0)]);
        assert_eq!(id_of(&g, &hidden), murmur3(b"allow:5,deny:1").to_string());
        // one that isn't known by that name: the server's latest
        let mut l = Lists::default();
        assert_eq!(l.of(&g, &hidden), None);
        l.apply(&key("1", "everyone"), Op::Sync { from: 0, to: 0, lines: vec![who(1)] });
        assert_eq!(l.of(&g, &hidden), Some(key("1", "everyone")));
        l.apply(&key("1", &id_of(&g, &hidden)), Op::Sync { from: 0, to: 0, lines: vec![who(2)] });
        assert_eq!((l.of(&g, &hidden), l.of(&g, &with(&[]))), (Some(key("1", &id_of(&g, &hidden))), Some(key("1", "everyone"))));
    }
}
