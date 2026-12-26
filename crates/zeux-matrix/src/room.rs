//! A room's (or space's) settings: what they are, and changing them. What each action needs is
//! a power level; the UI shows them by the names in `LEVELS` / `SPACE_LEVELS`.

use crate::short_err;
use matrix_sdk::ruma::events::room::history_visibility::HistoryVisibility;
use matrix_sdk::ruma::api::client::room::create_room;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::join_rules::{AllowRule, JoinRule, Restricted, RoomJoinRulesEventContent};
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::events::room::power_levels::{RoomPowerLevels, RoomPowerLevelsEventContent, UserPowerLevel};
use matrix_sdk::ruma::events::space::{child::SpaceChildEventContent, parent::SpaceParentEventContent};
use matrix_sdk::ruma::events::{InitialStateEvent, MessageLikeEventType, StateEventType, TimelineEventType};
use matrix_sdk::ruma::room::RoomType;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::OwnedServerName;
use matrix_sdk::ruma::api::client::room::Visibility;
use matrix_sdk::ruma::{Int, OwnedRoomAliasId, OwnedRoomId, OwnedUserId, UserId};
use matrix_sdk::{Client, Room, RoomMemberships, RoomState};
use std::collections::HashSet;
use std::time::Duration;
use zeux_core::*;

/// What a room's permissions are about, in the order they're listed.
const LEVELS: [&str; 10] = ["say", "invite", "notify", "pin", "redact", "kick", "ban", "name", "state", "roles"];
const SPACE_LEVELS: [&str; 7] = ["rooms", "invite", "kick", "ban", "name", "state", "roles"];
/// How long the server has for what can be left out.
const ASK_FOR: Duration = Duration::from_secs(10);
/// A picture bigger than this isn't one for a room.
const PICTURE_MAX: usize = 10 * 1024 * 1024;

/// The state events that are a room's name, topic and picture: one permission here.
const NAMING: [StateEventType; 3] = [StateEventType::RoomName, StateEventType::RoomTopic, StateEventType::RoomAvatar];

fn level_of(pl: &RoomPowerLevels, what: &str) -> Option<i64> {
    let state = |t: StateEventType| pl.for_state(t);
    Some(i64::from(match what {
        "say" => pl.for_message(MessageLikeEventType::RoomMessage),
        "invite" => pl.invite,
        "notify" => pl.notifications.room,
        "pin" => state(StateEventType::RoomPinnedEvents),
        "redact" => pl.redact,
        "kick" => pl.kick,
        "ban" => pl.ban,
        "name" => NAMING.into_iter().map(state).max()?,
        "state" => pl.state_default,
        "roles" => state(StateEventType::RoomPowerLevels),
        "rooms" => state(StateEventType::SpaceChild),
        _ => return None,
    }))
}

fn set_level(pl: &mut RoomPowerLevels, what: &str, level: i64) -> bool {
    let Ok(level) = Int::try_from(level) else { return false };
    let mut state = |types: &[StateEventType]| {
        for t in types {
            pl.events.insert(TimelineEventType::from(t.clone()), level);
        }
    };
    match what {
        "say" => {
            pl.events_default = level;
            // a room can have messages apart from the rest: they follow
            for t in [MessageLikeEventType::RoomMessage, MessageLikeEventType::RoomEncrypted] {
                pl.events.remove(&TimelineEventType::from(t));
            }
        }
        "invite" => pl.invite = level,
        "notify" => pl.notifications.room = level,
        "pin" => state(&[StateEventType::RoomPinnedEvents]),
        "redact" => pl.redact = level,
        "kick" => pl.kick = level,
        "ban" => pl.ban = level,
        "name" => state(&NAMING),
        "state" => pl.state_default = level,
        "roles" => state(&[StateEventType::RoomPowerLevels]),
        "rooms" => state(&[StateEventType::SpaceChild]),
        _ => return false,
    }
    true
}

fn number(l: UserPowerLevel) -> i64 {
    match l {
        UserPowerLevel::Infinite => i64::MAX,
        UserPowerLevel::Int(i) => i64::from(i),
        _ => 0,
    }
}

pub async fn settings(room: &Room, me: &UserId) -> RoomSettings {
    let pl = room.power_levels_or_default().await;
    let space = room.is_space();
    let can = [
        ("name", StateEventType::RoomName),
        ("topic", StateEventType::RoomTopic),
        ("picture", StateEventType::RoomAvatar),
        ("join", StateEventType::RoomJoinRules),
        ("history", StateEventType::RoomHistoryVisibility),
        ("encrypt", StateEventType::RoomEncryption),
        ("levels", StateEventType::RoomPowerLevels),
        ("address", StateEventType::RoomCanonicalAlias),
        // (the servers want this one for the list of rooms too)
        ("list", StateEventType::RoomCanonicalAlias),
    ];
    let mut can: Vec<String> = can.into_iter().filter(|(_, t)| pl.user_can_send_state(me, t.clone())).map(|x| x.0.to_string()).collect();
    if pl.user_can_invite(me) {
        can.push("invite".into());
    }
    if pl.user_can_unban(me) {
        can.push("unban".into());
    }
    if deletable(room, me).await {
        can.push("delete".into());
    }
    let person = |m: &matrix_sdk::room::RoomMember| RoomPerson {
        id: m.user_id().to_string(),
        name: m.name().to_string(),
        avatar: m.avatar_url().map(|u| u.to_string()).unwrap_or_default(),
        level: number(m.power_level()),
        me: m.user_id() == me,
    };
    // (the banned aren't in what comes by itself: the whole list has them)
    let private = room.privacy_settings();
    let (banned, listed) = tokio::join!(
        tokio::time::timeout(ASK_FOR, room.members(RoomMemberships::BAN)),
        tokio::time::timeout(ASK_FOR, private.get_room_visibility()),
    );
    let mut banned: Vec<RoomPerson> = banned.ok().and_then(Result::ok).unwrap_or_default().iter().map(person).collect();
    banned.sort_by_key(|p| p.name.to_lowercase());
    let usual = i64::from(pl.users_default);
    let mut people: Vec<RoomPerson> = room
        .members_no_sync(RoomMemberships::ACTIVE)
        .await
        .unwrap_or_default()
        .iter()
        .map(person)
        .filter(|p| p.level != usual)
        .collect();
    people.sort_by(|a, b| b.level.cmp(&a.level).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let keys: &[&str] = if space { &SPACE_LEVELS } else { &LEVELS };
    RoomSettings {
        room: room.room_id().to_string(),
        name: room.name().unwrap_or_default(),
        shown: room.display_name().await.map(|n| n.to_string()).unwrap_or_default(),
        topic: room.topic().unwrap_or_default(),
        avatar: room.avatar_url().map(|u| u.to_string()).unwrap_or_default(),
        space,
        encrypted: room.latest_encryption_state().await.is_ok_and(|e| e.is_encrypted()),
        join: match room.join_rule() {
            Some(JoinRule::Public) => "public",
            Some(JoinRule::Knock) => "ask",
            Some(JoinRule::Restricted(_) | JoinRule::KnockRestricted(_)) => "space",
            _ => "invite",
        }
        .into(),
        history: match room.history_visibility_or_default() {
            HistoryVisibility::WorldReadable => "world",
            HistoryVisibility::Invited => "invited",
            HistoryVisibility::Joined => "joined",
            _ => "shared",
        }
        .into(),
        levels: keys.iter().filter_map(|k| Some((k.to_string(), level_of(&pl, k)?))).collect(),
        people,
        level: number(pl.for_user(me)),
        can,
        banned,
        address: room.canonical_alias().map(|a| a.to_string()).unwrap_or_default(),
        listed: listed.ok().and_then(Result::ok).map(|v| v == Visibility::Public),
        indexed: true,
    }
}

/// Makes a change; the person it gave a role, when it was one.
pub async fn change(room: &Room, change: RoomChange) -> Result<Option<RoomPerson>, String> {
    let err = |e: matrix_sdk::Error| short_err(&e.to_string());
    match change {
        RoomChange::Name(n) => room.set_name(n).await.map(drop).map_err(err)?,
        RoomChange::Topic(t) => room.set_room_topic(&t).await.map(drop).map_err(err)?,
        RoomChange::Picture(None) => room.remove_avatar().await.map(drop).map_err(err)?,
        RoomChange::Picture(Some(path)) => {
            let data = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
            if data.len() > PICTURE_MAX {
                return Err("that picture is over 10 MB".into());
            }
            let mime = picture_type(&data).ok_or("that isn't a PNG, JPEG, GIF or WebP picture")?;
            room.upload_avatar(&mime, data, None).await.map(drop).map_err(err)?;
        }
        RoomChange::Join(how) => {
            let rule = match how.as_str() {
                "public" => JoinRule::Public,
                "ask" => JoinRule::Knock,
                "space" => {
                    let mut allow = Vec::new();
                    for s in room.client().joined_space_rooms() {
                        let child = s.get_state_event(StateEventType::SpaceChild, room.room_id().as_str()).await;
                        if child.is_ok_and(|c| c.is_some()) {
                            allow.push(AllowRule::room_membership(s.room_id().to_owned()));
                        }
                    }
                    if allow.is_empty() {
                        return Err("it isn't in a space you're in".into());
                    }
                    JoinRule::Restricted(Restricted::new(allow))
                }
                _ => JoinRule::Invite,
            };
            room.privacy_settings().update_join_rule(rule).await.map_err(err)?;
        }
        RoomChange::History(who) => {
            let v = match who.as_str() {
                "world" => HistoryVisibility::WorldReadable,
                "invited" => HistoryVisibility::Invited,
                "joined" => HistoryVisibility::Joined,
                _ => HistoryVisibility::Shared,
            };
            room.privacy_settings().update_room_history_visibility(v).await.map_err(err)?;
        }
        RoomChange::Encrypt => room.enable_encryption().await.map_err(err)?,
        RoomChange::Level { what, level } => {
            let mut pl = room.power_levels().await.map_err(|e| short_err(&e.to_string()))?;
            if !set_level(&mut pl, &what, level) {
                return Err("no such permission".into());
            }
            let content = RoomPowerLevelsEventContent::try_from(pl).map_err(|e| e.to_string())?;
            room.send_state_event(content).await.map_err(err)?;
        }
        RoomChange::Role { who, level } => {
            let m = member(room, &who).await?;
            let to = Int::try_from(level).map_err(|e| e.to_string())?;
            room.update_power_levels(vec![(m.user_id(), to)]).await.map_err(err)?;
            return Ok(Some(RoomPerson {
                id: m.user_id().to_string(),
                name: m.name().to_string(),
                avatar: m.avatar_url().map(|u| u.to_string()).unwrap_or_default(),
                level,
                me: m.is_account_user(),
            }));
        }
        RoomChange::Invite(who) => {
            let id = full_user(&who, room.own_user_id().server_name().as_str())?;
            room.invite_user_by_id(&id).await.map_err(err)?;
        }
        RoomChange::Remove { who, ban, reason } => {
            let id = OwnedUserId::try_from(who.as_str()).map_err(|e| e.to_string())?;
            let reason = Some(reason.trim()).filter(|r| !r.is_empty());
            if ban { room.ban_user(&id, reason).await } else { room.kick_user(&id, reason).await }.map_err(err)?;
        }
        RoomChange::Unban(who) => {
            let id = full_user(&who, room.own_user_id().server_name().as_str())?;
            room.unban_user(&id, None).await.map_err(err)?;
        }
        RoomChange::Address(to) => {
            let server = room.own_user_id().server_name().to_string();
            let old = room.canonical_alias();
            let mut others = room.alt_aliases();
            let new = match full_address(&to, &server)? {
                Some(a) => {
                    // one of this server's is made here; it may be this room's already
                    match room.client().resolve_room_alias(&a).await {
                        Ok(r) if r.room_id == room.room_id() => {}
                        Ok(_) => return Err(format!("{a} is another room's")),
                        Err(_) if a.server_name().as_str() == server => {
                            room.client().create_room_alias(&a, room.room_id()).await.map_err(|e| short_err(&e.to_string()))?;
                        }
                        Err(_) => return Err(format!("your server makes addresses that end in :{server}")),
                    }
                    Some(a)
                }
                None => None,
            };
            // the one before still leads here
            others.extend(old.filter(|o| Some(o) != new.as_ref()));
            others.retain(|o| Some(o) != new.as_ref());
            others.sort();
            others.dedup();
            room.privacy_settings().update_canonical_alias(new, others).await.map_err(err)?;
        }
        RoomChange::Listed(on) => {
            let v = if on { Visibility::Public } else { Visibility::Private };
            room.privacy_settings().update_room_visibility(v).await.map_err(err)?;
        }
        // (not the room's own: the account sees to it)
        RoomChange::Indexed(_) => {}
        RoomChange::AddRoom(id) => add_room(room, &id).await?,
        RoomChange::DropRoom(id) => drop_room(room, &id).await?,
        RoomChange::Leave => room.leave().await.map_err(err)?,
        RoomChange::Delete => delete(room).await?,
    }
    Ok(None)
}

/// You may put rooms in this space, and take them out.
pub async fn takes_rooms(space: &Room) -> bool {
    space.power_levels_or_default().await.user_can_send_state(space.own_user_id(), StateEventType::SpaceChild)
}

/// A room of yours goes in a space.
async fn add_room(space: &Room, room: &str) -> Result<(), String> {
    let id = OwnedRoomId::try_from(room).map_err(|e| e.to_string())?;
    if !takes_rooms(space).await {
        return Err("you may not add rooms to that space".into());
    }
    // (the servers others can join it through)
    let mut via = match space.client().get_room(&id) {
        Some(r) => r.route().await.unwrap_or_default(),
        None => vec![],
    };
    if via.is_empty() {
        via.push(space.own_user_id().server_name().to_owned());
    }
    space.send_state_event_for_key(&id, SpaceChildEventContent::new(via)).await.map(drop).map_err(|e| short_err(&e.to_string()))
}

/// A room goes out of a space, and of the spaces in it. The room itself stays.
async fn drop_room(space: &Room, room: &str) -> Result<(), String> {
    let id = OwnedRoomId::try_from(room).map_err(|e| e.to_string())?;
    let client = space.client();
    let err = |e: matrix_sdk::Error| short_err(&e.to_string());
    let (mut todo, mut seen, mut holds) = (vec![space.clone()], HashSet::new(), vec![]);
    while let Some(s) = todo.pop() {
        if !seen.insert(s.room_id().to_owned()) {
            continue;
        }
        let (rooms, _) = crate::space_children(&s).await;
        todo.extend(rooms.iter().filter_map(|r| client.get_room(&r.0)).filter(|r| r.is_space() && r.state() == RoomState::Joined));
        if rooms.iter().any(|r| r.0 == id) {
            holds.push(s);
        }
    }
    for s in &holds {
        if !takes_rooms(s).await {
            return Err("you may not take rooms out of that space".into());
        }
    }
    let none = || serde_json::json!({});
    // the room's own word that it's in there goes first: a room that only says so is shown nowhere
    if let Some(r) = client.get_room(&id) {
        let may = r.power_levels_or_default().await.user_can_send_state(r.own_user_id(), StateEventType::SpaceParent);
        for (parent, _) in crate::space_parents(&r).await {
            if may && seen.contains(&parent) {
                r.send_state_event_raw("m.space.parent", parent.as_str(), none()).await.map_err(err)?;
            }
        }
    }
    for s in holds {
        s.send_state_event_raw("m.space.child", id.as_str(), none()).await.map_err(err)?;
    }
    Ok(())
}

/// You can take everyone else out of it: Matrix has no other way to delete a room.
async fn deletable(room: &Room, me: &UserId) -> bool {
    let pl = room.power_levels_or_default().await;
    let mine = number(pl.for_user(me));
    if mine < 100 || !pl.user_can_kick(me) {
        return false;
    }
    // (only those with a level of their own can be as high; some of them may be gone)
    let high: HashSet<OwnedUserId> = pl.users.keys().cloned().chain(room.creators().unwrap_or_default()).filter(|u| u != me && number(pl.for_user(u)) >= mine).collect();
    for u in high {
        if room.get_member_no_sync(&u).await.ok().flatten().is_some_and(|m| matches!(m.membership(), MembershipState::Join | MembershipState::Invite)) {
            return false;
        }
    }
    true
}

/// Nobody can come in any more, everyone is taken out, the spaces it's in let go of it, and you
/// leave. What a space held stays.
async fn delete(room: &Room) -> Result<(), String> {
    let me = room.own_user_id().to_owned();
    let client = room.client();
    let err = |e: matrix_sdk::Error| short_err(&e.to_string());
    if !deletable(room, &me).await {
        return Err("someone in it is as high as you are: you can only leave it".into());
    }
    let others: Vec<OwnedUserId> = room.members(RoomMemberships::ACTIVE).await.map_err(err)?.iter().map(|m| m.user_id().to_owned()).filter(|u| *u != me).collect();
    let private = room.privacy_settings();
    if room.join_rule() != Some(JoinRule::Invite) {
        private.update_join_rule(JoinRule::Invite).await.map_err(err)?;
    }
    let n = others.len();
    for (i, u) in others.iter().enumerate() {
        room.kick_user(u, None).await.map_err(|e| format!("{u} couldn't be taken out ({i} of {n} are out): {}", short_err(&e.to_string())))?;
    }
    // what leads to it (it's empty either way: not a reason to stop)
    let _ = private.update_room_visibility(Visibility::Private).await;
    for a in room.canonical_alias().into_iter().chain(room.alt_aliases()).filter(|a| a.server_name() == me.server_name()) {
        let _ = client.remove_room_alias(&a).await;
    }
    for s in client.joined_space_rooms() {
        let holds = crate::space_children(&s).await.0.iter().any(|c| c.0 == room.room_id());
        if holds && takes_rooms(&s).await {
            let _ = s.send_state_event_raw("m.space.child", room.room_id().as_str(), serde_json::json!({})).await;
        }
    }
    room.leave().await.map_err(err)
}

/// A person as typed: `@name:server`, or the name alone for someone on our own server.
pub fn full_user(typed: &str, server: &str) -> Result<OwnedUserId, String> {
    let t = typed.trim().trim_start_matches('@');
    let whole = if t.contains(':') { format!("@{t}") } else { format!("@{}:{server}", t.to_lowercase()) };
    if t.is_empty() || t.starts_with(':') || t.contains(char::is_whitespace) {
        return Err("a Matrix address looks like @name:server".into());
    }
    OwnedUserId::try_from(whole).map_err(|_| "a Matrix address looks like @name:server".into())
}

/// An address as typed (`#name:server`, `#name` or `name`), whole; None for an empty one.
pub fn full_address(typed: &str, server: &str) -> Result<Option<OwnedRoomAliasId>, String> {
    let t = typed.trim().trim_start_matches('#');
    if t.is_empty() {
        return Ok(None);
    }
    let whole = if t.contains(':') { format!("#{t}") } else { format!("#{t}:{server}") };
    if t.contains(char::is_whitespace) || t.starts_with(':') {
        return Err("an address has no spaces: #name:server".into());
    }
    OwnedRoomAliasId::try_from(whole).map(Some).map_err(|_| "an address looks like #name:server".into())
}

/// Makes a room or a space, and puts it in its space.
pub async fn create(client: &Client, new: NewRoom) -> Result<String, String> {
    let me = client.user_id().ok_or("not signed in")?;
    let parent = match new.parent.as_str() {
        "" => None,
        id => {
            let id = OwnedRoomId::try_from(id).map_err(|e| e.to_string())?;
            let space = client.get_room(&id).ok_or("you aren't in that space")?;
            // asked before there's a room that then has no place
            if !takes_rooms(&space).await {
                return Err("you may not add rooms to that space".into());
            }
            Some(space)
        }
    };
    let server = me.server_name().to_owned();
    let room = client.create_room(request(&new, parent.as_ref().map(|p| p.room_id().to_owned()), &server)?).await.map_err(|e| short_err(&e.to_string()))?;
    if let Some(space) = parent {
        let child = SpaceChildEventContent::new(vec![server]);
        space.send_state_event_for_key(room.room_id(), child).await.map_err(|e| format!("It's made, but isn't in the space: {}", short_err(&e.to_string())))?;
    }
    Ok(room.room_id().to_string())
}

fn request(new: &NewRoom, parent: Option<OwnedRoomId>, server: &OwnedServerName) -> Result<create_room::v3::Request, String> {
    let some = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    let mut r = create_room::v3::Request::new();
    r.name = some(&new.name);
    r.topic = some(&new.topic);
    r.preset = Some(if new.join == "public" { create_room::v3::RoomPreset::PublicChat } else { create_room::v3::RoomPreset::PrivateChat });
    if new.space {
        let mut c = create_room::v3::CreationContent::new();
        c.room_type = Some(RoomType::Space);
        r.creation_content = Some(Raw::new(&c).map_err(|e| e.to_string())?);
    } else if new.encrypted {
        r.initial_state.push(InitialStateEvent::with_empty_state_key(RoomEncryptionEventContent::with_recommended_defaults()).to_raw_any());
    }
    if let Some(p) = parent {
        if new.join == "space" {
            let rule = RoomJoinRulesEventContent::new(JoinRule::Restricted(Restricted::new(vec![AllowRule::room_membership(p.clone())])));
            r.initial_state.push(InitialStateEvent::with_empty_state_key(rule).to_raw_any());
        }
        let mut c = SpaceParentEventContent::new(vec![server.clone()]);
        c.canonical = true;
        r.initial_state.push(InitialStateEvent::new(p, c).to_raw_any());
    }
    Ok(r)
}

/// Someone in the room, by their address or the name they go by there.
async fn member(room: &Room, who: &str) -> Result<matrix_sdk::room::RoomMember, String> {
    let who = who.trim();
    let all = room.members_no_sync(RoomMemberships::ACTIVE).await.map_err(|e| short_err(&e.to_string()))?;
    let name = who.trim_start_matches('@').to_lowercase();
    let mut found: Vec<_> = all.into_iter().filter(|m| m.user_id().as_str() == who || m.name().to_lowercase() == name || m.user_id().localpart() == name).collect();
    if let Some(i) = found.iter().position(|m| m.user_id().as_str() == who) {
        return Ok(found.swap_remove(i));
    }
    match found.len() {
        0 => Err(format!("{who} isn't in it")),
        1 => Ok(found.remove(0)),
        _ => Err(format!("more than one {who} is in it: type their address (@name:server)")),
    }
}

/// A picture's type by how its file starts.
fn picture_type(data: &[u8]) -> Option<mime::Mime> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => mime::IMAGE_PNG,
        [0xff, 0xd8, 0xff, ..] => mime::IMAGE_JPEG,
        [b'G', b'I', b'F', b'8', ..] => mime::IMAGE_GIF,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp".parse().ok()?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevelsSource;
    use matrix_sdk::ruma::room_version_rules::AuthorizationRules;

    #[test]
    fn permissions() {
        let me = matrix_sdk::ruma::user_id!("@me:x.org").to_owned();
        let mut pl = RoomPowerLevels::new(RoomPowerLevelsSource::None, &AuthorizationRules::V11, [me.clone()]);
        assert_eq!((level_of(&pl, "say"), level_of(&pl, "name"), level_of(&pl, "ban"), level_of(&pl, "?")), (Some(0), Some(50), Some(50), None));
        // each one is set, and nothing else moves with it
        for k in LEVELS.iter().chain(&SPACE_LEVELS) {
            let before: Vec<_> = LEVELS.iter().chain(&SPACE_LEVELS).map(|x| level_of(&pl, x)).collect();
            assert!(set_level(&mut pl, k, 77), "{k}");
            assert_eq!(level_of(&pl, k), Some(77), "{k}");
            if *k == "state" {
                // (what has no level of its own follows this one)
                continue;
            }
            for (x, b) in LEVELS.iter().chain(&SPACE_LEVELS).zip(before) {
                assert!(x == k || level_of(&pl, x) == b, "{k} changed {x}");
            }
        }
        assert!(!set_level(&mut pl, "?", 0));
        assert_eq!(number(pl.for_user(&me)), 100);
        // it can be sent as it is
        assert!(RoomPowerLevelsEventContent::try_from(pl).is_ok());
    }

    #[test]
    fn addresses() {
        let u = |t: &str| full_user(t, "x.org").map(|u| u.to_string()).ok();
        for t in ["ana", "@ana", " Ana ", "@ana:x.org"] {
            assert_eq!(u(t).as_deref(), Some("@ana:x.org"), "{t}");
        }
        assert_eq!(u("ana:y.org:8448").as_deref(), Some("@ana:y.org:8448"));
        assert_eq!([u(""), u("@"), u(":x.org"), u("ana banana")], [None, None, None, None]);
        let a = |t: &str| full_address(t, "x.org").map(|a| a.map(|a| a.to_string()));
        assert_eq!(a(" "), Ok(None));
        for t in ["cats", "#cats", "#cats:x.org", " cats:x.org "] {
            assert_eq!(a(t), Ok(Some("#cats:x.org".into())), "{t}");
        }
        assert_eq!(a("#cats:y.org"), Ok(Some("#cats:y.org".into())));
        assert!(a("two cats").is_err() && a("#:x.org").is_err());
    }

    #[test]
    fn new_rooms() {
        let server = OwnedServerName::try_from("x.org").unwrap();
        let space = OwnedRoomId::try_from("!s:x.org").unwrap();
        let types = |r: &create_room::v3::Request| r.initial_state.iter().map(|e| e.get_field::<String>("type").unwrap().unwrap()).collect::<Vec<_>>();
        let r = request(&NewRoom { name: " cats ".into(), join: "invite".into(), encrypted: true, ..Default::default() }, None, &server).unwrap();
        assert_eq!((r.name.as_deref(), r.topic.as_deref()), (Some("cats"), None));
        assert_eq!(types(&r), ["m.room.encryption"]);
        // in a space: who's in the space can come in, and the room says whose it is
        let r = request(&NewRoom { join: "space".into(), ..Default::default() }, Some(space), &server).unwrap();
        assert_eq!(types(&r), ["m.room.join_rules", "m.space.parent"]);
        assert!(r.initial_state[0].json().get().contains("!s:x.org"));
        assert_eq!(r.initial_state[1].get_field::<String>("state_key").unwrap().as_deref(), Some("!s:x.org"));
        // a space is never encrypted
        let r = request(&NewRoom { space: true, encrypted: true, join: "public".into(), ..Default::default() }, None, &server).unwrap();
        assert!(r.initial_state.is_empty() && r.creation_content.unwrap().json().get().contains("m.space"));
    }

    #[test]
    fn pictures() {
        assert_eq!(picture_type(b"\x89PNG\r\n"), Some(mime::IMAGE_PNG));
        assert_eq!(picture_type(b"RIFF\0\0\0\0WEBPVP8 ").unwrap(), "image/webp");
        assert_eq!(picture_type(b"<svg"), None);
    }
}
