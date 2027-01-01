//! Where a domain says its Matrix server is: `example.org` may be served from
//! `matrix.example.org`, or from anywhere else. (A sign-in asks the same; here it's only the
//! name that is wanted, to find the password kept under it.)

use std::time::Duration;

/// The name in an address, without its scheme, port and page.
fn host(address: &str) -> Option<String> {
    let a = address.trim();
    let a = a.strip_prefix("https://").or_else(|| a.strip_prefix("http://"))?.split(['/', '?', '#']).next()?;
    let a = a.rsplit_once(':').filter(|x| x.1.bytes().all(|b| b.is_ascii_digit())).map_or(a, |x| x.0);
    (!a.is_empty() && a.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))).then(|| a.to_lowercase())
}

fn said(answer: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(answer).ok()?;
    host(v["m.homeserver"]["base_url"].as_str()?)
}

/// The name of the Matrix server of this domain, if the domain says one and it's another.
/// Waits for the answer (a few seconds at most), so not on the UI thread.
pub fn of_matrix(domain: &str) -> Option<String> {
    let domain = host(&format!("https://{domain}"))?;
    let (tell, told) = std::sync::mpsc::channel();
    let at = domain.clone();
    super::runtime().spawn(async move {
        let client = super::builder().timeout(Duration::from_secs(5)).build().ok()?;
        let answer = super::get(&client, &format!("https://{at}/.well-known/matrix/client")).await.ok()?;
        tell.send(said(&answer)).ok()
    });
    told.recv_timeout(Duration::from_secs(6)).ok().flatten().filter(|h| *h != domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(said(br#"{"m.homeserver":{"base_url":"https://Matrix.example.org:443/"}}"#).as_deref(), Some("matrix.example.org"));
        assert_eq!(said(br#"{"m.homeserver":{"base_url":"javascript:x"}}"#), None);
        assert_eq!(said(b"<html>"), None);
        assert_eq!(host("https://a b"), None);
        assert_eq!(host("https://"), None);
    }
}
