//! The one way Zeux talks to Discord over HTTP and WebSockets: `wreq` on BoringSSL with
//! Chrome's TLS and HTTP/2 settings (docs/PLAN.md §7.3, "Network fingerprint").
//!
//! wreq-util's Chrome 132–149 profiles share one TLS/HTTP/2 build, and Chromium hasn't changed
//! it since; the newest one stands in for the desktop client's Chromium 152. Its own browser
//! headers are off: the requests carry the Electron renderer's (`profile::rest_headers`).

use crate::profile::Profile;
use wreq_util::{Emulation, Platform, Profile as Browser};

/// The browser profile whose TLS and HTTP/2 fingerprint Zeux sends.
pub const BROWSER: Browser = Browser::Chrome149;

/// A client for one account: Chrome's handshake, no default headers, no cookies, no
/// redirects followed on its own.
pub fn client(profile: &Profile) -> wreq::Result<wreq::Client> {
    let platform = if profile.host.os == "Windows" { Platform::Windows } else { Platform::Linux };
    let emulation = Emulation::builder().profile(BROWSER).platform(platform).headers(false).build();
    wreq::Client::builder()
        .emulation(emulation)
        .redirect(wreq::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Build, Host};

    #[test]
    fn builds_a_client() {
        let p = Profile::new(Build::stable(1), Host::detect());
        assert!(client(&p).is_ok());
    }
}
