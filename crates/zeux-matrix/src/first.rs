//! The first login's chats, as they come. An account's first sync brings every room at once,
//! and a server can take minutes to put it together; until then the lists were empty. Beside it
//! goes a sliding sync (MSC4186), which gives the rooms in pieces, the most recent first, and
//! ends when the first sync is there: the account works on ordinary syncs, as before.
//!
//! It asks for no encryption data and no messages to this device: those have one reader, the
//! ordinary sync. A server without sliding sync shows the rooms when the first sync comes.

use matrix_sdk::ruma::api::client::sync::sync_events::msc4186::request::{AccountData, ListFilters, Receipts};
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::room::RoomType;
use matrix_sdk::store::StateStoreDataKey;
use matrix_sdk::{Client, SlidingSyncList, SlidingSyncListLoadingState, SlidingSyncMode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;

/// Rooms asked for at a time: few enough that the first ones are there at once.
const PIECE: u32 = 30;

/// Nothing synced yet: this account's first sync is still to come.
pub async fn is_first(client: &Client) -> bool {
    matches!(client.state_store().get_kv_data(StateStoreDataKey::SyncToken).await, Ok(None))
}

pub struct First {
    /// Rooms came: the list can be shown again. Closed once there are no more.
    pub rx: mpsc::UnboundedReceiver<()>,
    stop: Arc<AtomicBool>,
}

impl First {
    pub fn start(client: &Client) -> First {
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (client, done) = (client.clone(), stop.clone());
        tokio::spawn(async move {
            if let Err(e) = fetch(&client, &tx, &done).await {
                eprintln!("zeux-matrix: the rooms wait for the first sync: {e}");
            }
        });
        First { rx, stop }
    }
}

/// Not stopped in the middle of an answer (it holds the store's lock while it takes one in):
/// the one being taken is finished, and no more are asked for.
impl Drop for First {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

async fn fetch(client: &Client, tx: &mpsc::UnboundedSender<()>, stop: &AtomicBool) -> matrix_sdk::Result<()> {
    use futures_util::StreamExt;
    let Some(version) = client.available_sliding_sync_versions().await.into_iter().next() else { return Ok(()) };
    let mut filters = ListFilters::default();
    filters.room_types = vec![Some(RoomType::Space).into()];
    // (the spaces in a list of their own, all of them first: a room without its space would
    // show among the rooms that have none, and move a moment later)
    let spaces = SlidingSyncList::builder("spaces").sync_mode(SlidingSyncMode::new_growing(100)).timeline_limit(0).required_state(state()).filters(Some(filters));
    let rooms = SlidingSyncList::builder("rooms").sync_mode(SlidingSyncMode::new_growing(PIECE)).timeline_limit(1).required_state(state());
    let mut data = AccountData::default();
    data.enabled = Some(true);
    // (what you have read already)
    let mut read = Receipts::default();
    read.enabled = Some(true);
    let sync = client.sliding_sync("zeux-first")?.version(version).with_account_data_extension(data).with_receipt_extension(read).add_list(spaces).add_list(rooms).build().await?;
    let mut answers = std::pin::pin!(sync.sync());
    while let Some(r) = answers.next().await {
        let came = r?;
        if !came.rooms.is_empty() && tx.send(()).is_err() {
            break;
        }
        let whole = async |l: &str| sync.on_list(l, |l| std::future::ready(matches!(l.state(), SlidingSyncListLoadingState::FullyLoaded))).await.unwrap_or(true);
        if stop.load(Ordering::Relaxed) || (whole("spaces").await && whole("rooms").await) {
            break;
        }
    }
    Ok(())
}

/// What a room needs to stand in the list: its name, picture and kind, and where it belongs.
fn state() -> Vec<(StateEventType, String)> {
    use StateEventType::*;
    [
        (RoomCreate, ""),
        (RoomName, ""),
        (RoomAvatar, ""),
        (RoomCanonicalAlias, ""),
        (RoomTopic, ""),
        (RoomEncryption, ""),
        (RoomPowerLevels, ""),
        (RoomJoinRules, ""),
        (RoomHistoryVisibility, ""),
        (RoomTombstone, ""),
        (RoomMember, "$LAZY"),
        (RoomMember, "$ME"),
        (SpaceParent, "*"),
        (SpaceChild, "*"),
    ]
    .map(|(t, k)| (t, k.to_string()))
    .into()
}
