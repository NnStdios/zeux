//! Push-to-talk keys: whether one is held (anywhere, not only in Zeux's window), which one
//! was just pressed (to bind it), and its name. Keys are Windows virtual-key codes.

#[cfg(windows)]
mod os {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};

    pub fn down(vk: u32) -> bool {
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    pub fn key_name(vk: u32) -> Option<String> {
        let sc = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) };
        if sc == 0 {
            return None;
        }
        // the extended bit for keys that share a scan code with the keypad
        let ext = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x6F | 0x90 | 0xA3 | 0xA5);
        let lparam = ((sc as i32) << 16) | if ext { 1 << 24 } else { 0 };
        let mut buf = [0u16; 64];
        let n = unsafe { GetKeyNameTextW(lparam, buf.as_mut_ptr(), buf.len() as i32) };
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

#[cfg(not(windows))]
mod os {
    pub fn down(_: u32) -> bool {
        false
    }
    pub fn key_name(_: u32) -> Option<String> {
        None
    }
}

pub fn down(vk: u32) -> bool {
    os::down(vk)
}

pub fn name(vk: u32) -> String {
    match vk {
        0x01 => "Left click".into(),
        0x02 => "Right click".into(),
        0x04 => "Middle click".into(),
        0x05 => "Mouse 4".into(),
        0x06 => "Mouse 5".into(),
        _ => os::key_name(vk).unwrap_or_else(|| format!("Key {vk}")),
    }
}

/// Binding a key: what was held when it started doesn't count until it's let go.
#[derive(Default)]
pub struct Binder {
    held: Vec<u32>,
    started: bool,
}

pub enum Bound {
    Waiting,
    Key(u32),
    Cancelled,
}

impl Binder {
    pub fn poll(&mut self) -> Bound {
        // 0x01 (left click) started the binding; the generic Shift/Ctrl/Alt codes
        // (0x10–0x12) double the left/right ones
        let keys = (0x02u32..=0xFE).filter(|k| !matches!(k, 0x10..=0x12));
        if !self.started {
            self.started = true;
            self.held = keys.filter(|&k| down(k)).collect();
            return Bound::Waiting;
        }
        self.held.retain(|&k| down(k));
        for k in keys {
            if !self.held.contains(&k) && down(k) {
                return if k == 0x1B { Bound::Cancelled } else { Bound::Key(k) };
            }
        }
        Bound::Waiting
    }
}
