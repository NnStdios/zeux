//! The part of Mumble.proto (proto2) Zeux uses, written out by hand so the build needs no
//! `protoc`. Tags and types follow mumble-voip/mumble src/Mumble.proto.

#![allow(clippy::derive_partial_eq_without_eq)]

use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub struct Version {
    #[prost(uint32, optional, tag = "1")]
    pub version_v1: Option<u32>,
    #[prost(uint64, optional, tag = "5")]
    pub version_v2: Option<u64>,
    #[prost(string, optional, tag = "2")]
    pub release: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub os: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub os_version: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Authenticate {
    #[prost(string, optional, tag = "1")]
    pub username: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub password: Option<String>,
    #[prost(string, repeated, tag = "3")]
    pub tokens: Vec<String>,
    #[prost(int32, repeated, packed = "false", tag = "4")]
    pub celt_versions: Vec<i32>,
    #[prost(bool, optional, tag = "5")]
    pub opus: Option<bool>,
    #[prost(int32, optional, tag = "6")]
    pub client_type: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ping {
    #[prost(uint64, optional, tag = "1")]
    pub timestamp: Option<u64>,
    #[prost(uint32, optional, tag = "2")]
    pub good: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    pub late: Option<u32>,
    #[prost(uint32, optional, tag = "4")]
    pub lost: Option<u32>,
    #[prost(uint32, optional, tag = "5")]
    pub resync: Option<u32>,
    #[prost(uint32, optional, tag = "6")]
    pub udp_packets: Option<u32>,
    #[prost(uint32, optional, tag = "7")]
    pub tcp_packets: Option<u32>,
    #[prost(float, optional, tag = "8")]
    pub udp_ping_avg: Option<f32>,
    #[prost(float, optional, tag = "9")]
    pub udp_ping_var: Option<f32>,
    #[prost(float, optional, tag = "10")]
    pub tcp_ping_avg: Option<f32>,
    #[prost(float, optional, tag = "11")]
    pub tcp_ping_var: Option<f32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Reject {
    #[prost(int32, optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(string, optional, tag = "2")]
    pub reason: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ServerSync {
    #[prost(uint32, optional, tag = "1")]
    pub session: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub max_bandwidth: Option<u32>,
    #[prost(string, optional, tag = "3")]
    pub welcome_text: Option<String>,
    #[prost(uint64, optional, tag = "4")]
    pub permissions: Option<u64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChannelRemove {
    #[prost(uint32, optional, tag = "1")]
    pub channel_id: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChannelState {
    #[prost(uint32, optional, tag = "1")]
    pub channel_id: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub parent: Option<u32>,
    #[prost(string, optional, tag = "3")]
    pub name: Option<String>,
    #[prost(uint32, repeated, packed = "false", tag = "4")]
    pub links: Vec<u32>,
    #[prost(string, optional, tag = "5")]
    pub description: Option<String>,
    #[prost(uint32, repeated, packed = "false", tag = "6")]
    pub links_add: Vec<u32>,
    #[prost(uint32, repeated, packed = "false", tag = "7")]
    pub links_remove: Vec<u32>,
    #[prost(bool, optional, tag = "8")]
    pub temporary: Option<bool>,
    #[prost(int32, optional, tag = "9")]
    pub position: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "10")]
    pub description_hash: Option<Vec<u8>>,
    #[prost(uint32, optional, tag = "11")]
    pub max_users: Option<u32>,
    #[prost(bool, optional, tag = "12")]
    pub is_enter_restricted: Option<bool>,
    #[prost(bool, optional, tag = "13")]
    pub can_enter: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UserRemove {
    #[prost(uint32, optional, tag = "1")]
    pub session: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub actor: Option<u32>,
    #[prost(string, optional, tag = "3")]
    pub reason: Option<String>,
    #[prost(bool, optional, tag = "4")]
    pub ban: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UserState {
    #[prost(uint32, optional, tag = "1")]
    pub session: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub actor: Option<u32>,
    #[prost(string, optional, tag = "3")]
    pub name: Option<String>,
    #[prost(uint32, optional, tag = "4")]
    pub user_id: Option<u32>,
    #[prost(uint32, optional, tag = "5")]
    pub channel_id: Option<u32>,
    #[prost(bool, optional, tag = "6")]
    pub mute: Option<bool>,
    #[prost(bool, optional, tag = "7")]
    pub deaf: Option<bool>,
    #[prost(bool, optional, tag = "8")]
    pub suppress: Option<bool>,
    #[prost(bool, optional, tag = "9")]
    pub self_mute: Option<bool>,
    #[prost(bool, optional, tag = "10")]
    pub self_deaf: Option<bool>,
    /// The user's picture, or (a larger one) only its SHA-1: ask for it with [`RequestBlob`].
    #[prost(bytes = "vec", optional, tag = "11")]
    pub texture: Option<Vec<u8>>,
    #[prost(string, optional, tag = "14")]
    pub comment: Option<String>,
    #[prost(string, optional, tag = "15")]
    pub hash: Option<String>,
    #[prost(bytes = "vec", optional, tag = "17")]
    pub texture_hash: Option<Vec<u8>>,
    #[prost(bool, optional, tag = "18")]
    pub priority_speaker: Option<bool>,
    #[prost(bool, optional, tag = "19")]
    pub recording: Option<bool>,
}

/// Asks for what the server left out of its messages for its size.
#[derive(Clone, PartialEq, Message)]
pub struct RequestBlob {
    /// The users whose picture to send.
    #[prost(uint32, repeated, packed = "false", tag = "1")]
    pub session_texture: Vec<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TextMessage {
    #[prost(uint32, optional, tag = "1")]
    pub actor: Option<u32>,
    #[prost(uint32, repeated, packed = "false", tag = "2")]
    pub session: Vec<u32>,
    #[prost(uint32, repeated, packed = "false", tag = "3")]
    pub channel_id: Vec<u32>,
    #[prost(uint32, repeated, packed = "false", tag = "4")]
    pub tree_id: Vec<u32>,
    #[prost(string, optional, tag = "5")]
    pub message: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PermissionDenied {
    #[prost(uint32, optional, tag = "1")]
    pub permission: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub channel_id: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    pub session: Option<u32>,
    #[prost(string, optional, tag = "4")]
    pub reason: Option<String>,
    #[prost(int32, optional, tag = "5")]
    pub r#type: Option<i32>,
    #[prost(string, optional, tag = "6")]
    pub name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ServerConfig {
    #[prost(uint32, optional, tag = "1")]
    pub max_bandwidth: Option<u32>,
    #[prost(string, optional, tag = "2")]
    pub welcome_text: Option<String>,
    #[prost(bool, optional, tag = "3")]
    pub allow_html: Option<bool>,
    #[prost(uint32, optional, tag = "4")]
    pub message_length: Option<u32>,
    #[prost(uint32, optional, tag = "5")]
    pub image_message_length: Option<u32>,
    #[prost(uint32, optional, tag = "6")]
    pub max_users: Option<u32>,
    #[prost(bool, optional, tag = "7")]
    pub recording_allowed: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CryptSetup {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub key: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub client_nonce: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub server_nonce: Option<Vec<u8>>,
}

/// The voice packets of Mumble 1.5+ (MumbleUDP.proto, proto3), after a one-byte type.
pub mod udp {
    use prost::Message;

    pub const AUDIO: u8 = 0;
    pub const PING: u8 = 1;

    #[derive(Clone, PartialEq, Message)]
    pub struct Audio {
        /// Client to server: who hears it (0: the channel).
        #[prost(uint32, optional, tag = "1")]
        pub target: Option<u32>,
        /// Server to client: how it was sent (0: normal talking).
        #[prost(uint32, optional, tag = "2")]
        pub context: Option<u32>,
        #[prost(uint32, tag = "3")]
        pub sender_session: u32,
        #[prost(uint64, tag = "4")]
        pub frame_number: u64,
        #[prost(bytes = "vec", tag = "5")]
        pub opus_data: Vec<u8>,
        #[prost(float, repeated, tag = "6")]
        pub positional_data: Vec<f32>,
        #[prost(float, tag = "7")]
        pub volume_adjustment: f32,
        #[prost(bool, tag = "16")]
        pub is_terminator: bool,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ping {
        #[prost(uint64, tag = "1")]
        pub timestamp: u64,
        #[prost(bool, tag = "2")]
        pub request_extended_information: bool,
        #[prost(uint64, tag = "3")]
        pub server_version_v2: u64,
        #[prost(uint32, tag = "4")]
        pub user_count: u32,
        #[prost(uint32, tag = "5")]
        pub max_user_count: u32,
        #[prost(uint32, tag = "6")]
        pub max_bandwidth_per_user: u32,
    }
}

/// Message type numbers on the control channel.
pub mod kind {
    pub const VERSION: u16 = 0;
    pub const UDP_TUNNEL: u16 = 1;
    pub const AUTHENTICATE: u16 = 2;
    pub const PING: u16 = 3;
    pub const REJECT: u16 = 4;
    pub const SERVER_SYNC: u16 = 5;
    pub const CHANNEL_REMOVE: u16 = 6;
    pub const CHANNEL_STATE: u16 = 7;
    pub const USER_REMOVE: u16 = 8;
    pub const USER_STATE: u16 = 9;
    pub const TEXT_MESSAGE: u16 = 11;
    pub const PERMISSION_DENIED: u16 = 12;
    pub const CRYPT_SETUP: u16 = 15;
    pub const REQUEST_BLOB: u16 = 23;
    pub const SERVER_CONFIG: u16 = 24;
}

/// One frame: 2 bytes type, 4 bytes length (big endian), then the protobuf.
pub fn frame(kind: u16, msg: &impl Message) -> Vec<u8> {
    let body = msg.encode_to_vec();
    let mut v = Vec::with_capacity(6 + body.len());
    v.extend_from_slice(&kind.to_be_bytes());
    v.extend_from_slice(&(body.len() as u32).to_be_bytes());
    v.extend_from_slice(&body);
    v
}

/// A frame whose body isn't a protobuf (the voice packets in `UDPTunnel`).
pub fn raw_frame(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(6 + body.len());
    v.extend_from_slice(&kind.to_be_bytes());
    v.extend_from_slice(&(body.len() as u32).to_be_bytes());
    v.extend_from_slice(body);
    v
}

/// Trying again by itself is no use: the server wants something else from the user first (a
/// password, another name, a certificate). A name still in use (your own last connection, not
/// timed out yet) or a full server pass.
pub fn reject_stays(r: &Reject) -> bool {
    matches!(r.r#type.unwrap_or(0), 1..=4 | 7)
}

/// What the server wouldn't let you do; `channel` is the name of the one it names.
pub fn denied(p: &PermissionDenied, channel: &str) -> String {
    let there = |what: &str, joint: &str| if channel.is_empty() { format!("you may not {what} here") } else { format!("you may not {what} {joint} {channel}") };
    let why = match p.r#type.unwrap_or(if p.permission.is_some() { 1 } else { 0 }) {
        1 => match p.permission.unwrap_or(0) {
            0x2 | 0x4 if channel.is_empty() => "you may not go into that channel".to_string(),
            0x2 | 0x4 => format!("you may not go into {channel}"),
            0x8 => there("speak", "in"),
            0x10 => there("mute or deafen others", "in"),
            0x20 => there("move people", "in"),
            0x40 | 0x400 => there("make channels", "in"),
            0x200 => there("write", "in"),
            0x800 => there("listen", "to"),
            0x1_0000 => "you may not remove anyone from the server".into(),
            0x2_0000 => "you may not ban anyone".into(),
            _ => String::new(),
        },
        2 => "SuperUser can't be changed".into(),
        3 => "the server doesn't take that channel name".into(),
        4 => "the text is too long for this server".into(),
        6 => "not in a temporary channel".into(),
        7 => "it needs a certificate".into(),
        8 => "the server doesn't take that user name".into(),
        9 if channel.is_empty() => "the channel is full".into(),
        9 => format!("{channel} is full"),
        10 => "channels can't be nested any deeper".into(),
        11 => "the server has as many channels as it takes".into(),
        _ => String::new(),
    };
    // the server's own words, when it has some
    match p.reason.as_deref().filter(|r| !r.is_empty()) {
        Some(r) => r.to_string(),
        None if why.is_empty() => "permission denied".into(),
        None => why,
    }
}

pub fn reject_reason(r: &Reject) -> String {
    let what = match r.r#type.unwrap_or(0) {
        1 => "wrong client version",
        2 => "invalid user name",
        3 => "wrong password for this user",
        4 => "wrong server password",
        5 => "that user name is in use",
        6 => "the server is full",
        7 => "the server wants a certificate",
        8 => "the authenticator refused",
        9 => "the server takes no new connections",
        _ => "rejected",
    };
    match r.reason.as_deref().filter(|s| !s.is_empty()) {
        Some(reason) => format!("{what}: {reason}"),
        None => what.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_layout() {
        let f = frame(kind::PING, &Ping { timestamp: Some(5), ..Default::default() });
        assert_eq!(&f[..2], &[0, 3]);
        assert_eq!(u32::from_be_bytes([f[2], f[3], f[4], f[5]]) as usize, f.len() - 6);
        assert_eq!(Ping::decode(&f[6..]).unwrap().timestamp, Some(5));
    }

    #[test]
    fn repeated_fields_are_unpacked() {
        // proto2 default: each value with its own tag (0x10 = field 2, varint)
        let b = TextMessage { session: vec![1, 2], message: Some("hi".into()), ..Default::default() }.encode_to_vec();
        assert_eq!(&b[..4], &[0x10, 1, 0x10, 2]);
    }
}
