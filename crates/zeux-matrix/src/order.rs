//! The order of the rail told to your other Matrix clients (Settings, off by default): Element's
//! `space_order` of each space (MSC3230), and Cinny's sidebar with its folders, if you use Cinny.
//! What of theirs Zeux doesn't know stays as it is.

use matrix_sdk::Client;
use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEventContent, AnyRoomAccountDataEventContent, GlobalAccountDataEventType, RoomAccountDataEventType};
use matrix_sdk::ruma::serde::Raw;
use serde_json::{Value, json};
use zeux_core::OrderItem;

/// The whole rail, for Zeux on your other devices: every platform's servers (each only as a hash,
/// `src/rail.rs`) and the folders.
const RAIL: &str = "com.nnstdios.zeux.rail";

/// The rail another Zeux left with the account, as this one's last sync has it.
pub async fn rail(client: &Client) -> Option<String> {
    Some(client.account().account_data_raw(GlobalAccountDataEventType::from(RAIL)).await.ok()??.json().get().to_string())
}

pub async fn tell_rail(client: &Client, doc: &str, first: bool) -> Result<(), matrix_sdk::Error> {
    let kind = GlobalAccountDataEventType::from(RAIL);
    // (asked of the server: one put there a moment ago isn't in the last sync)
    if first && client.account().fetch_account_data(kind.clone()).await?.is_some() {
        return Ok(());
    }
    let content = serde_json::value::to_raw_value(&serde_json::from_str::<Value>(doc)?)?;
    client.account().set_account_data_raw(kind, Raw::<AnyGlobalAccountDataEventContent>::from_json(content)).await?;
    Ok(())
}

/// Element's own name for it, which other clients read too.
const SPACE_ORDER: &str = "org.matrix.msc3230.space_order";

pub async fn tell(client: &Client, items: &[OrderItem]) -> Result<(), matrix_sdk::Error> {
    // (the rail also remembers spaces you've left, and rooms in no space are a server there)
    let space = |id: &String| OwnedRoomId::try_from(id.as_str()).ok().and_then(|r| client.get_room(&r)).is_some_and(|r| r.is_space() && r.state() == matrix_sdk::RoomState::Joined);
    let items: Vec<OrderItem> = items
        .iter()
        .filter_map(|i| match i {
            OrderItem::Server(s) => space(s).then(|| i.clone()),
            OrderItem::Folder { name, servers } => {
                let servers: Vec<String> = servers.iter().filter(|s| space(s)).cloned().collect();
                (!servers.is_empty()).then(|| OrderItem::Folder { name: name.clone(), servers })
            }
        })
        .collect();
    let items = items.as_slice();
    // Cinny's from the server, not as last seen: it's replaced whole
    let cinny = GlobalAccountDataEventType::from("in.cinny.spaces");
    if let Some(now) = client.account().fetch_account_data(cinny.clone()).await?.and_then(|raw| raw.deserialize_as_unchecked::<Value>().ok()) {
        if let Some(new) = cinny_sidebar(&now, items) {
            client.account().set_account_data_raw(cinny, Raw::<AnyGlobalAccountDataEventContent>::from_json(serde_json::value::to_raw_value(&new)?)).await?;
        }
    }
    let wanted: Vec<&String> = items.iter().flat_map(|i| match i {
        OrderItem::Server(s) => std::slice::from_ref(s),
        OrderItem::Folder { servers, .. } => servers.as_slice(),
    }).collect();
    let now = super::element_order(client).await;
    for (id, order) in element_changes(&now, &wanted) {
        let Some(room) = OwnedRoomId::try_from(id).ok().and_then(|r| client.get_room(&r)) else { continue };
        let content = serde_json::value::to_raw_value(&json!({ "order": order }))?;
        room.set_account_data_raw(RoomAccountDataEventType::from(SPACE_ORDER), Raw::<AnyRoomAccountDataEventContent>::from_json(content)).await?;
    }
    Ok(())
}

/// The spaces whose order string has to change so that they sort as `wanted`; none when they
/// do already.
fn element_changes(now: &[(String, String)], wanted: &[&String]) -> Vec<(String, String)> {
    let known: Vec<&String> = now.iter().map(|n| &n.1).filter(|id| wanted.contains(id)).collect();
    if known == wanted {
        return Vec::new();
    }
    // three letters each, evenly apart, so that Element has room to put one between two
    let step = 26usize.pow(3) / (wanted.len() + 1);
    let text = |n: usize| [n / 676 % 26, n / 26 % 26, n % 26].map(|d| (b'a' + d as u8) as char).iter().collect::<String>();
    wanted
        .iter()
        .enumerate()
        .map(|(i, id)| (id.to_string(), text((i + 1) * step.max(1))))
        .filter(|(id, order)| !now.iter().any(|(o, n)| n == id && o == order))
        .collect()
}

/// Cinny's `in.cinny.spaces` with its sidebar as `items`; None: it is that already.
fn cinny_sidebar(now: &Value, items: &[OrderItem]) -> Option<Value> {
    let was: Vec<Value> = now.get("sidebar").or_else(|| now.get("shortcut")).and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let inside = |f: &Value| -> Vec<String> { f.get("content").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect() };
    let placed: Vec<&String> = items.iter().flat_map(|i| match i {
        OrderItem::Server(s) => std::slice::from_ref(s),
        OrderItem::Folder { servers, .. } => servers.as_slice(),
    }).collect();
    // what's in Cinny only: spaces Zeux doesn't show here
    let foreign = |ids: Vec<String>| ids.into_iter().filter(|id| !placed.contains(&id)).collect::<Vec<_>>();
    let mut left: Vec<Value> = was.clone();
    let mut out: Vec<Value> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        match item {
            OrderItem::Server(s) => out.push(json!(s)),
            OrderItem::Folder { name, servers } => {
                // its folder there: the one with the most of the same spaces (it keeps its id and
                // whatever else is on it)
                let same = |f: &Value| inside(f).iter().filter(|s| servers.contains(s)).count();
                let at = (0..left.len()).filter(|&k| left[k].is_object() && same(&left[k]) > 0).max_by_key(|&k| same(&left[k]));
                let mut folder = match at {
                    Some(k) => left.remove(k),
                    None => {
                        let id: String = servers.first().into_iter().flat_map(|s| s.chars()).filter(char::is_ascii_alphanumeric).take(10).collect();
                        json!({ "id": format!("zeux{i}{id}") })
                    }
                };
                let mut content = servers.clone();
                content.extend(foreign(inside(&folder)));
                folder["content"] = json!(content);
                if !name.is_empty() {
                    folder["name"] = json!(name);
                }
                out.push(folder);
            }
        }
    }
    for rest in left {
        match &rest {
            Value::String(id) if !placed.contains(&id) => out.push(rest),
            Value::Object(_) => {
                let content = foreign(inside(&rest));
                if !content.is_empty() {
                    let mut folder = rest;
                    folder["content"] = json!(content);
                    out.push(folder);
                }
            }
            _ => {}
        }
    }
    if out == was {
        return None;
    }
    let mut new = if now.is_object() { now.clone() } else { json!({}) };
    new["sidebar"] = json!(out);
    Some(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(s: &str) -> OrderItem {
        OrderItem::Server(s.into())
    }

    fn folder(name: &str, servers: &[&str]) -> OrderItem {
        OrderItem::Folder { name: name.into(), servers: servers.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn cinny_keeps_what_is_its_own() {
        let now = json!({ "other": 1, "sidebar": ["!a", { "id": "f1", "name": "Old", "content": ["!b", "!x"], "color": "red" }, "!c", "!y"] });
        // the folder is renamed and gets !c; !x and !y are spaces Zeux doesn't show
        let new = cinny_sidebar(&now, &[folder("New", &["!c", "!b"]), server("!a")]).unwrap();
        assert_eq!(new, json!({ "other": 1, "sidebar": [{ "id": "f1", "name": "New", "content": ["!c", "!b", "!x"], "color": "red" }, "!a", "!y"] }));
        // the same again changes nothing
        assert_eq!(cinny_sidebar(&new, &[folder("New", &["!c", "!b", "!x"]), server("!a"), server("!y")]), None);
        // a folder taken apart
        let apart = cinny_sidebar(&new, &[server("!a"), server("!b"), server("!c")]).unwrap();
        assert_eq!(apart["sidebar"], json!(["!a", "!b", "!c", { "id": "f1", "name": "New", "content": ["!x"], "color": "red" }, "!y"]));
        // the older list, and a new folder
        let new = cinny_sidebar(&json!({ "shortcut": ["!a", "!b"] }), &[folder("", &["!b", "!a"])]).unwrap();
        assert_eq!(new["sidebar"][0]["content"], json!(["!b", "!a"]));
        assert!(new["sidebar"][0]["id"].as_str().is_some_and(|i| i.len() > 4));
    }

    #[test]
    fn element_only_hears_of_changes() {
        let ids: Vec<String> = ["!a", "!b", "!c"].map(String::from).to_vec();
        let wanted: Vec<&String> = ids.iter().collect();
        let first = element_changes(&[], &wanted);
        assert_eq!(first.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["!a", "!b", "!c"]);
        assert!(first.windows(2).all(|w| w[0].1 < w[1].1));
        // as Element has it, whatever its strings are
        let now: Vec<(String, String)> = first.iter().map(|(id, o)| (o.clone(), id.clone())).collect();
        assert!(element_changes(&now, &wanted).is_empty());
        let own = [("A", "!a"), ("Z", "!z"), ("m", "!b"), ("z", "!c")].map(|(o, i)| (o.to_string(), i.to_string()));
        assert!(element_changes(&own, &wanted).is_empty());
        // two swapped: the third keeps its string
        assert_eq!(element_changes(&now, &[&ids[1], &ids[0], &ids[2]]).len(), 2);
        // more than there are strings for three letters apart
        let many: Vec<String> = (0..300).map(|i| format!("!{i}")).collect();
        let told = element_changes(&[], &many.iter().collect::<Vec<_>>());
        assert!(told.windows(2).all(|w| w[0].1 < w[1].1));
    }
}
