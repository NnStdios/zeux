//! A room's (or space's) settings: what they are, and changing them. What each action needs is
//! a power level; the UI shows them by the names in `LEVELS` / `SPACE_LEVELS`.

use crate::short_err;
use matrix_sdk::ruma::events::room::history_visibility::HistoryVisibility;
use matrix_sdk::ruma::events::room::join_rules::{AllowRule, JoinRule, Restricted};
use matrix_sdk::ruma::events::room::power_levels::{RoomPowerLevels, RoomPowerLevelsEventContent, UserPowerLevel};
use matrix_sdk::ruma::events::{MessageLikeEventType, StateEventType, TimelineEventType};
use matrix_sdk::ruma::{Int, OwnedUserId, UserId};
use matrix_sdk::{Room, RoomMemberships};
use zeux_core::*;

/// What a room's permissions are about, in the order they're listed.
const LEVELS: [&str; 10] = ["say", "invite", "notify", "pin", "redact", "kick", "ban", "name", "state", "roles"];
const SPACE_LEVELS: [&str; 7] = ["rooms", "invite", "kick", "ban", "name", "state", "roles"];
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
    ];
    let mut can: Vec<String> = can.into_iter().filter(|(_, t)| pl.user_can_send_state(me, t.clone())).map(|x| x.0.to_string()).collect();
    if pl.user_can_invite(me) {
        can.push("invite".into());
    }
    let usual = i64::from(pl.users_default);
    let mut people: Vec<RoomPerson> = room
        .members_no_sync(RoomMemberships::ACTIVE)
        .await
        .unwrap_or_default()
        .iter()
        .map(|m| RoomPerson {
            id: m.user_id().to_string(),
            name: m.name().to_string(),
            avatar: m.avatar_url().map(|u| u.to_string()).unwrap_or_default(),
            level: number(m.power_level()),
            me: m.user_id() == me,
        })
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
            let id = OwnedUserId::try_from(who.trim()).map_err(|_| "an address looks like @name:server".to_string())?;
            room.invite_user_by_id(&id).await.map_err(err)?;
        }
        RoomChange::Leave => room.leave().await.map_err(err)?,
    }
    Ok(None)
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
    fn pictures() {
        assert_eq!(picture_type(b"\x89PNG\r\n"), Some(mime::IMAGE_PNG));
        assert_eq!(picture_type(b"RIFF\0\0\0\0WEBPVP8 ").unwrap(), "image/webp");
        assert_eq!(picture_type(b"<svg"), None);
    }
}
