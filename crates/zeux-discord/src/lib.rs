//! Zeux: Discord, as far as it doesn't matter how one is connected to it: what its events mean, and
//! what may be written there. `crates/zeux-discord-web` has the connection, Discord's own web
//! client (docs/PLAN.md §9.2). Nothing in here talks to Discord.
//!
//! - [`gateway`]: what comes over the gateway, unpacked.
//! - [`model`]: READY and the events after it → servers, channels, DMs, messages.
//! - [`people`]: the member lists beside a server's channels.
//! - [`kept`]: the last messages of chats, for the next time they're opened.
//! - [`cdn`]: the addresses of pictures and files.
//! - [`write`]: what may be written, checked before it's sent.
//! - [`notify`]: how chats notify, as set in Zeux.
//! - [`store`]: the account's names in its folder.

pub mod cdn;
pub mod gateway;
pub mod kept;
pub mod marked;
pub mod model;
pub mod notify;
pub mod people;
pub mod store;
pub mod write;
