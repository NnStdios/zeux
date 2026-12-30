//! Whether the network in use is metered: a phone's hotspot, a mobile plan, or a Wi-Fi marked so
//! in the system's settings. Asked when something could wait for another one (the search index).
//! `ZEUX_METERED=1` (or 0) says so instead, to try it.

/// Asks the system (a moment: not on the UI's thread). Not known: no.
pub fn now() -> bool {
    match std::env::var("ZEUX_METERED") {
        Ok(v) if !v.is_empty() => v != "0",
        _ => ask().unwrap_or(false),
    }
}

/// What Windows calls the cost of a connection (NLM_CONNECTION_COST): a plan with a limit or paid
/// by what's used, over its limit, or roaming.
#[cfg(any(windows, test))]
fn costs(cost: u32) -> bool {
    const FIXED: u32 = 0x2;
    const VARIABLE: u32 = 0x4;
    const OVER_LIMIT: u32 = 0x1_0000;
    const ROAMING: u32 = 0x4_0000;
    cost & (FIXED | VARIABLE | OVER_LIMIT | ROAMING) != 0
}

#[cfg(windows)]
fn ask() -> Option<bool> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows_sys::core::{GUID, HRESULT};
    const NETWORK_LIST_MANAGER: GUID = GUID::from_u128(0xdcb00c01_570f_4a9b_8d69_199fdba5723b);
    const INETWORK_COST_MANAGER: GUID = GUID::from_u128(0xdcb00008_570f_4a9b_8d69_199fdba5723b);
    /// The start of INetworkCostManager's table: IUnknown's three, then GetCost.
    #[repr(C)]
    struct Table {
        query: *const c_void,
        add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_cost: unsafe extern "system" fn(*mut c_void, *mut u32, *const c_void) -> HRESULT,
    }
    unsafe {
        // (this thread may have COM already, in another mode: then it's used as it is)
        let ours = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) >= 0;
        let mut m: *mut c_void = std::ptr::null_mut();
        let mut cost = None;
        if CoCreateInstance(&NETWORK_LIST_MANAGER, std::ptr::null_mut(), CLSCTX_ALL, &INETWORK_COST_MANAGER, &mut m) >= 0 && !m.is_null() {
            let table = &**(m as *const *const Table);
            let mut c = 0u32;
            if (table.get_cost)(m, &mut c, std::ptr::null()) >= 0 {
                cost = Some(costs(c));
            }
            (table.release)(m);
        }
        if ours {
            CoUninitialize();
        }
        cost
    }
}

/// NetworkManager's own answer (1 yes, 2 no, 3 and 4 its guess at the same).
#[cfg(target_os = "android")]
fn ask() -> Option<bool> {
    crate::android::metered()
}

#[cfg(not(any(windows, target_os = "android")))]
fn ask() -> Option<bool> {
    let nm = "org.freedesktop.NetworkManager";
    let out = std::process::Command::new("busctl").args(["get-property", nm, "/org/freedesktop/NetworkManager", nm, "Metered"]).output().ok()?;
    metered_text(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(any(not(any(windows, target_os = "android")), test))]
fn metered_text(out: &str) -> Option<bool> {
    match out.trim().strip_prefix("u ")? {
        "1" | "3" => Some(true),
        "2" | "4" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_the_system_says() {
        // unrestricted; a plan with a limit; paid by use, over the limit; roaming; not known
        assert_eq!([0x1, 0x2, 0x1_0004, 0x4_0001, 0].map(super::costs), [false, true, true, true, false]);
        assert_eq!(["u 1\n", "u 4", "u 0", ""].map(super::metered_text), [Some(true), Some(false), None, None]);
        #[cfg(windows)]
        assert!(super::ask().is_some(), "Windows didn't answer");
    }
}
