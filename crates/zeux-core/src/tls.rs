//! Which certificates a connection trusts.

/// On Android, the system's (and those the user added), as DER; elsewhere `None`: rustls asks
/// the system itself. Its way of asking Android is a Kotlin library in the app, which would
/// come from a server of its own at every build; the files say the same.
pub fn roots() -> Option<&'static [Vec<u8>]> {
    #[cfg(target_os = "android")]
    {
        static ROOTS: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();
        // (from the folders in SSL_CERT_DIR: src/android/mod.rs)
        return Some(ROOTS.get_or_init(|| rustls_native_certs::load_native_certs().certs.iter().map(|c| c.to_vec()).collect()));
    }
    #[cfg(not(target_os = "android"))]
    None
}
