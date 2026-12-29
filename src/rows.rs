//! Lists the window shows again and again, as what's in them changes: only the rows that say something
//! new are drawn again, not all of them. A busy account says something new several times a second, and a
//! list set anew makes every one of its rows from nothing.
use crate::{model, Channel, DmItem, Friend, InboxItem, LiveItem, NoticeLine, Server, VoiceUser};
use slint::{Model, ModelRc, VecModel};

/// A row of such a list.
pub trait Row: Clone + PartialEq + 'static {
    /// Of the same thing: it may say something else of it now.
    fn same(&self, was: &Self) -> bool;

    /// With the lists `was` has in it, brought to what they are now: two rows are equal only with the
    /// very same ones in them.
    fn onto(self, _was: &Self) -> Self {
        self
    }
}

/// `rows` as they are now. In place, if they're of the same things in the same order; else it's
/// another list.
pub fn put<T: Row>(rows: &VecModel<T>, now: Vec<T>) {
    if rows.row_count() != now.len() || !rows.iter().zip(&now).all(|(a, b)| b.same(&a)) {
        return rows.set_vec(now);
    }
    for (i, x) in now.into_iter().enumerate() {
        put_row(rows, i, x);
    }
}

pub fn put_row<T: Row>(rows: &VecModel<T>, i: usize, now: T) {
    let Some(was) = rows.row_data(i) else { return };
    let now = now.onto(&was);
    if now != was {
        rows.set_row_data(i, now);
    }
}

/// The same for a list nobody holds but what shows it: the one to set there (`was` itself, if it can
/// take the rows).
pub fn onto<T: Row>(was: ModelRc<T>, now: Vec<T>) -> ModelRc<T> {
    match was.as_any().downcast_ref::<VecModel<T>>() {
        Some(rows) if rows.row_count() == now.len() => put(rows, now),
        _ => return model(now),
    }
    was
}

fn all<T: Clone + 'static>(rows: &ModelRc<T>) -> Vec<T> {
    rows.iter().collect()
}

impl Row for VoiceUser {
    fn same(&self, was: &Self) -> bool {
        self.id == was.id && self.name == was.name
    }
}

impl Row for Channel {
    fn same(&self, was: &Self) -> bool {
        self.id == was.id && self.kind == was.kind && self.name == was.name
    }

    fn onto(self, was: &Self) -> Self {
        Channel { users: onto(was.users.clone(), all(&self.users)), ..self }
    }
}

impl Row for Server {
    fn same(&self, was: &Self) -> bool {
        self.id == was.id && self.folder == was.folder && self.in_folder == was.in_folder
    }

    fn onto(self, was: &Self) -> Self {
        Server { voice: onto(was.voice.clone(), all(&self.voice)), minis: crate::kept(was.minis.clone(), all(&self.minis)), ..self }
    }
}

impl Row for DmItem {
    fn same(&self, was: &Self) -> bool {
        self.name == was.name && self.account == was.account && self.avatar == was.avatar
    }
}

impl Row for Friend {
    fn same(&self, was: &Self) -> bool {
        self.handle == was.handle && self.account == was.account && self.section.is_empty() == was.section.is_empty()
    }
}

impl Row for NoticeLine {
    fn same(&self, was: &Self) -> bool {
        self.event == was.event
    }

    fn onto(self, was: &Self) -> Self {
        NoticeLine { reactions: crate::kept(was.reactions.clone(), all(&self.reactions)), ..self }
    }
}

impl Row for InboxItem {
    fn same(&self, was: &Self) -> bool {
        self.title == was.title && self.context == was.context && self.account == was.account && self.kind == was.kind
    }

    fn onto(self, was: &Self) -> Self {
        InboxItem { lines: onto(was.lines.clone(), all(&self.lines)), ..self }
    }
}

impl Row for LiveItem {
    fn same(&self, was: &Self) -> bool {
        self.server == was.server && self.channel == was.channel && self.streaming == was.streaming
    }

    fn onto(self, was: &Self) -> Self {
        LiveItem { users: onto(was.users.clone(), all(&self.users)), ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn room(name: &str, unread: bool, people: &[(&str, bool)]) -> Channel {
        let users = people.iter().map(|&(n, talking)| VoiceUser { name: n.into(), talking, ..Default::default() }).collect();
        Channel { id: name.into(), name: name.into(), unread, users: model(users), ..Default::default() }
    }

    #[test]
    fn a_row_stays_until_it_says_something_new() {
        let rows = Rc::new(VecModel::from(vec![room("a", false, &[("Ana", false)]), room("b", false, &[])]));
        let lists = |i: usize| rows.row_data(i).unwrap().users;
        let (a, b) = (lists(0), lists(1));
        // somebody talks: their row in the room's own list, and the room is the one it was
        put(&rows, vec![room("a", false, &[("Ana", true)]), room("b", true, &[])]);
        assert!(lists(0) == a && lists(1) == b && a.row_data(0).unwrap().talking);
        assert!(rows.row_data(1).unwrap().unread);
        // nothing new
        let before = rows.row_data(0).unwrap();
        put(&rows, vec![room("a", false, &[("Ana", true)]), room("b", true, &[])]);
        assert!(rows.row_data(0).unwrap() == before);
        // somebody joins
        put(&rows, vec![room("a", false, &[("Ana", true), ("Rob", false)]), room("b", true, &[])]);
        assert_eq!(lists(0).row_count(), 2);
        // another server
        put(&rows, vec![room("c", false, &[])]);
        assert_eq!((rows.row_count(), rows.row_data(0).unwrap().name.as_str()), (1, "c"));
        let list: ModelRc<Channel> = model(vec![room("a", false, &[])]);
        assert!(onto(list.clone(), vec![room("a", true, &[])]) == list && list.row_data(0).unwrap().unread);
        assert!(onto(list.clone(), vec![room("b", true, &[])]) == list);
    }
}
