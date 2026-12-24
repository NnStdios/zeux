//! Signing in with a QR code (remote auth v2, docs.discord.food → Remote Authentication →
//! Desktop). Zeux makes an RSA key, the remote-auth gateway gives it a fingerprint, Zeux shows
//! `https://discord.com/ra/<fingerprint>` as a QR code, the user scans it with the Discord
//! mobile app and confirms there; the gateway then hands over a ticket that
//! `POST /users/@me/remote-auth/login` swaps for the token, encrypted to our key. The password
//! never reaches Zeux.
//!
//! One code per press of Connect: when it runs out the sign-in ends and asks for another press
//! (no reconnecting on our own).

use crate::profile::{ORIGIN, REMOTE_AUTH_URL};
use crate::rest::{Rest, RestError, jitter_ms};
use crate::safety::SafetyLog;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeySize, OAEP_SHA256_MGF1SHA256, OaepPrivateDecryptingKey, PrivateDecryptingKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::json;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};
use wreq::ws::message::Message;
use zeux_core::{AccountCommand, Ctx, Event, LoginStep, Secret};

pub enum Outcome {
    Token(Secret),
    /// Why, in words for the user.
    Failed(String),
    /// The user closed the dialog or pressed Cancel.
    Cancelled,
}

/// The key pair for one sign-in.
pub struct Keys {
    key: OaepPrivateDecryptingKey,
    spki: Vec<u8>,
}

impl Keys {
    pub fn new() -> Option<Keys> {
        let private = PrivateDecryptingKey::generate(KeySize::Rsa2048).ok()?;
        let spki = private.public_key().as_der().ok()?.as_ref().to_vec();
        Some(Keys { key: OaepPrivateDecryptingKey::new(private).ok()?, spki })
    }

    /// `encoded_public_key`: the SubjectPublicKeyInfo, DER, standard base64.
    pub fn encoded_public_key(&self) -> String {
        STANDARD.encode(&self.spki)
    }

    /// What the gateway's `fingerprint` must be: SHA-256 of the public key, base64url.
    pub fn fingerprint(&self) -> String {
        URL_SAFE_NO_PAD.encode(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &self.spki))
    }

    pub fn decrypt(&self, b64: &str) -> Option<Vec<u8>> {
        let data = STANDARD.decode(b64.trim()).ok()?;
        let mut out = vec![0u8; self.key.min_output_size()];
        let plain = self.key.decrypt(&OAEP_SHA256_MGF1SHA256, &data, &mut out, None).ok()?;
        Some(plain.to_vec())
    }
}

/// `id:discriminator:avatar:username` → (name, avatar address).
pub fn parse_user_payload(text: &str) -> Option<(String, String)> {
    let mut parts = text.splitn(4, ':');
    let id = parts.next()?;
    let _discriminator = parts.next()?;
    let avatar = parts.next()?;
    let name = parts.next()?;
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let avatar = if avatar.is_empty() || avatar == "0" { String::new() } else { format!("https://cdn.discordapp.com/avatars/{id}/{avatar}.png?size=128") };
    Some((name.to_string(), avatar))
}

fn progress(ctx: &Ctx, step: LoginStep) {
    ctx.send(Event::LoginProgress { account: ctx.id.clone(), protocol: "discord", step });
}

/// What a refused connection means, for the dialog. A 403 comes from the protection in front
/// of Discord's servers, before any account is in play: a setting or a password can't fix it.
fn refused(why: &str) -> String {
    if why.contains("403") {
        return "Discord turned Zeux away before showing a code (403): it blocks apps that aren't its own. Zeux doesn't try to get round that. If discord.com/login shows no QR code in your browser either, it's the network you're on (a VPN, for example).".into();
    }
    format!("Discord's sign-in service refused the connection ({why}).")
}

/// Runs one QR sign-in to its end.
pub async fn sign_in(ctx: &Ctx, rest: &Rest, log: &SafetyLog, rx: &mut mpsc::UnboundedReceiver<AccountCommand>) -> Outcome {
    let Some(keys) = Keys::new() else { return Outcome::Failed("couldn't make a key for the QR code".into()) };
    progress(ctx, LoginStep::Waiting("Connecting to Discord…".into()));
    let p = rest.profile();
    // what Chromium sends for a page's WebSocket (to confirm against a capture: no
    // permessage-deflate offer here, the WebSocket library doesn't do it)
    let req = rest
        .client()
        .websocket(REMOTE_AUTH_URL)
        .header("pragma", "no-cache")
        .header("cache-control", "no-cache")
        .header("user-agent", p.user_agent())
        .header("origin", ORIGIN)
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("accept-language", p.host.locale.clone());
    log.gateway("remote-auth connect");
    let mut ws = match req.send().await {
        Ok(r) => match r.into_websocket().await {
            Ok(ws) => ws,
            Err(e) => {
                let why = crate::rest::short_error(&e);
                log.gateway(&format!("remote-auth refused: {why}"));
                return Outcome::Failed(refused(&why));
            }
        },
        Err(e) => {
            log.gateway("remote-auth no answer");
            return Outcome::Failed(format!("Couldn't reach Discord's sign-in service ({}).", crate::rest::short_error(&e)));
        }
    };

    let far = Instant::now() + Duration::from_secs(24 * 3600);
    let mut beat_at = far;
    let mut interval = Duration::from_secs(40);
    let mut acked = true;
    // the server's own timeout, plus a margin: if it never closes, we do
    let mut deadline = Instant::now() + Duration::from_secs(60);
    let outcome = loop {
        tokio::select! {
            msg = ws.recv() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t.as_str().to_string(),
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.as_ref().map(|f| u16::from(f.code.clone())).unwrap_or(1005);
                        log.gateway(&format!("remote-auth closed {code}"));
                        break Outcome::Failed(match code {
                            4003 => "The QR code ran out. Press Connect for a new one.".into(),
                            _ => format!("Discord ended the sign-in (close {code}). Press Connect to try again."),
                        });
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => {
                        log.gateway("remote-auth lost");
                        break Outcome::Failed(format!("The connection to Discord dropped ({}).", crate::rest::short_error(&e)));
                    }
                    None => {
                        log.gateway("remote-auth lost");
                        break Outcome::Failed("The connection to Discord dropped. Press Connect to try again.".into());
                    }
                };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                match s("op").as_str() {
                    "hello" => {
                        interval = Duration::from_millis(v.get("heartbeat_interval").and_then(|x| x.as_u64()).unwrap_or(41_250).max(5_000));
                        let timeout = Duration::from_millis(v.get("timeout_ms").and_then(|x| x.as_u64()).unwrap_or(120_000).min(600_000));
                        deadline = Instant::now() + timeout + Duration::from_secs(10);
                        // the first beat somewhere in the first interval
                        beat_at = Instant::now() + Duration::from_millis(jitter_ms(interval.as_millis() as u64));
                        let init = json!({"op": "init", "encoded_public_key": keys.encoded_public_key()});
                        if ws.send(Message::text(init.to_string())).await.is_err() {
                            break Outcome::Failed("The connection to Discord dropped.".into());
                        }
                    }
                    "heartbeat_ack" => acked = true,
                    "nonce_proof" => {
                        let Some(nonce) = keys.decrypt(&s("encrypted_nonce")) else {
                            break Outcome::Failed("Discord's sign-in answer couldn't be read (nonce).".into());
                        };
                        let proof = json!({"op": "nonce_proof", "nonce": URL_SAFE_NO_PAD.encode(nonce)});
                        if ws.send(Message::text(proof.to_string())).await.is_err() {
                            break Outcome::Failed("The connection to Discord dropped.".into());
                        }
                    }
                    "pending_remote_init" => {
                        let fp = s("fingerprint");
                        if fp != keys.fingerprint() {
                            log.gateway("remote-auth fingerprint mismatch");
                            break Outcome::Failed("Discord's QR code didn't match this sign-in. Press Connect to try again.".into());
                        }
                        progress(ctx, LoginStep::Qr(format!("https://discord.com/ra/{fp}")));
                    }
                    "pending_ticket" => {
                        let user = keys.decrypt(&s("encrypted_user_payload")).and_then(|b| String::from_utf8(b).ok()).and_then(|t| parse_user_payload(&t));
                        let (name, avatar) = user.unwrap_or_else(|| ("your phone".into(), String::new()));
                        progress(ctx, LoginStep::Scanned { name, avatar });
                    }
                    "pending_login" => {
                        let ticket = s("ticket");
                        progress(ctx, LoginStep::Waiting("Signing in…".into()));
                        break match rest.post("/users/@me/remote-auth/login", &json!({"ticket": ticket}), &format!("{ORIGIN}/login")).await {
                            Ok(v) => match v.get("encrypted_token").and_then(|t| t.as_str()).and_then(|t| keys.decrypt(t)).and_then(|b| String::from_utf8(b).ok()) {
                                Some(token) if !token.is_empty() => Outcome::Token(Secret(token)),
                                _ => Outcome::Failed("Discord's sign-in answer couldn't be read (token).".into()),
                            },
                            Err(RestError::Stop(why)) => Outcome::Failed(why),
                            Err(e) => Outcome::Failed(format!("Discord didn't finish the sign-in: {e}")),
                        };
                    }
                    "cancel" => {
                        log.gateway("remote-auth cancelled on the phone");
                        break Outcome::Failed("The sign-in was cancelled on the phone.".into());
                    }
                    _ => {}
                }
            }
            _ = sleep_until(beat_at) => {
                if !acked {
                    log.gateway("remote-auth no heartbeat ack");
                    break Outcome::Failed("Discord stopped answering. Press Connect to try again.".into());
                }
                acked = false;
                if ws.send(Message::text(json!({"op": "heartbeat"}).to_string())).await.is_err() {
                    break Outcome::Failed("The connection to Discord dropped.".into());
                }
                beat_at = Instant::now() + interval;
            }
            _ = sleep_until(deadline) => {
                log.gateway("remote-auth timed out");
                break Outcome::Failed("The QR code ran out. Press Connect for a new one.".into());
            }
            cmd = rx.recv() => match cmd {
                Some(AccountCommand::Logout) | None => break Outcome::Cancelled,
                Some(_) => {}
            },
        }
    };
    // leaving the sign-in page, as the browser does
    let _ = tokio::time::timeout(Duration::from_secs(2), ws.close(1001u16, "")).await;
    log.gateway("remote-auth done");
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::rsa::{OaepPublicEncryptingKey, PublicEncryptingKey};

    #[test]
    fn keys_decrypt_what_the_server_encrypts() {
        let keys = Keys::new().unwrap();
        // the server's side: our public key from what `init` sends
        let der = STANDARD.decode(keys.encoded_public_key()).unwrap();
        let public = OaepPublicEncryptingKey::new(PublicEncryptingKey::from_der(&der).unwrap()).unwrap();
        let mut out = vec![0u8; public.ciphertext_size()];
        let sealed = public.encrypt(&OAEP_SHA256_MGF1SHA256, b"80351110224678912:0:a_hash:nelly", &mut out, None).unwrap();
        let back = keys.decrypt(&STANDARD.encode(sealed)).unwrap();
        assert_eq!(back, b"80351110224678912:0:a_hash:nelly");
        assert_eq!(keys.fingerprint().len(), 43);
        assert!(!keys.fingerprint().contains(['+', '/', '=']));
    }

    #[test]
    fn user_payload() {
        assert_eq!(parse_user_payload("80351110224678912:0:8342729096ea:nelly"), Some(("nelly".into(), "https://cdn.discordapp.com/avatars/80351110224678912/8342729096ea.png?size=128".into())));
        assert_eq!(parse_user_payload("1:0:0:a:b"), Some(("a:b".into(), String::new())));
        assert_eq!(parse_user_payload("garbage"), None);
    }

    #[test]
    fn a_block_is_explained() {
        assert!(refused("error upgrading connection: unexpected status code: 403 Forbidden").contains("blocks apps"));
        assert!(refused("error upgrading connection: unexpected status code: 500").contains("500"));
    }
}
