//! Which sound a new message and a call make, by platform (Settings → Notifications). The sounds
//! themselves are `zeux_voice::sounds`.
//!
//! What was picked is one line in the settings, `discord=knock matrix.ring=winter`: only what
//! isn't as it comes.

use std::time::Duration;
use zeux_voice::sounds;

/// What the platform's are until another is picked: like its own app's, where there's such a one.
fn first(platform: &str, ring: bool) -> &'static str {
    match (platform, ring) {
        ("discord", _) => "discord",
        ("matrix", false) => "matrix",
        _ => "zeux",
    }
}

pub fn choices(ring: bool) -> &'static [sounds::Named] {
    if ring { &sounds::RINGS } else { &sounds::MESSAGES }
}

fn key(platform: &str, ring: bool) -> String {
    format!("{platform}{}", if ring { ".ring" } else { "" })
}

/// The platform's place in `choices`, by what was picked.
pub fn index(picks: &str, platform: &str, ring: bool) -> usize {
    let key = key(platform, ring);
    let at = |id: &str| choices(ring).iter().position(|c| c.0 == id);
    let mine = picks.split_whitespace().filter_map(|p| p.split_once('=')).find(|p| p.0 == key);
    mine.and_then(|p| at(p.1)).or_else(|| at(first(platform, ring))).unwrap_or(0)
}

pub fn of(picks: &str, platform: &str, ring: bool) -> &'static str {
    choices(ring)[index(picks, platform, ring)].0
}

/// `picks` with this one picked for the platform ("": as it comes).
pub fn pick(picks: &str, platform: &str, ring: bool, id: &str) -> String {
    let key = key(platform, ring);
    let mut all: Vec<String> = picks.split_whitespace().filter(|p| p.split_once('=').is_some_and(|p| p.0 != key)).map(Into::into).collect();
    if !id.is_empty() && id != first(platform, ring) {
        all.push(format!("{key}={id}"));
    }
    all.sort();
    all.join(" ")
}

/// How long after a ring the next one starts: its tune, and a moment of quiet.
pub fn every(ring: &str) -> Duration {
    (sounds::length(ring, true) + Duration::from_millis(900)).max(Duration::from_millis(2600))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_has_its_own() {
        assert_eq!((of("", "discord", false), of("", "matrix", false), of("", "irc", false)), ("discord", "matrix", "zeux"));
        assert_eq!((of("", "discord", true), of("", "matrix", true)), ("discord", "zeux"));
        let p = pick("", "discord", true, "christmas");
        let p = pick(&p, "matrix", false, "none");
        assert_eq!(p, "discord.ring=christmas matrix=none");
        assert_eq!((of(&p, "discord", true), of(&p, "discord", false), of(&p, "matrix", false)), ("christmas", "discord", "none"));
        // back to as it comes, and what isn't there is as if nothing was picked
        assert_eq!(pick(&p, "discord", true, "discord"), "matrix=none");
        assert_eq!(pick(&p, "matrix", false, ""), "discord.ring=christmas");
        assert_eq!(of("matrix=gone x", "matrix", false), "matrix");
        assert!(every("none") > Duration::from_secs(2) && every("christmas") > Duration::from_secs(4));
    }
}
