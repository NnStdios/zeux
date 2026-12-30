//! In place of `slint::winit_030`: Android's window isn't winit's. What the rest of Zeux asks
//! of a computer's window (minimise, move, resize, its monitors) finds none here, and what it
//! asked for just doesn't happen.
#![allow(dead_code)]

pub trait WinitWindowAccessor {
    fn with_winit_window<T>(&self, f: impl FnOnce(&winit::window::Window) -> T) -> Option<T>;
}

impl WinitWindowAccessor for slint::Window {
    fn with_winit_window<T>(&self, _: impl FnOnce(&winit::window::Window) -> T) -> Option<T> {
        None
    }
}

pub mod winit {
    pub mod window {
        /// There is never one.
        pub enum Window {}

        pub struct WindowAttributes;

        pub enum UserAttentionType {
            Critical,
            Informational,
        }

        pub enum Cursor {
            Icon(CursorIcon),
        }

        pub enum CursorIcon {
            Default,
            Grab,
            Grabbing,
        }

        pub enum ResizeDirection {
            North,
            South,
            East,
            West,
            NorthEast,
            NorthWest,
            SouthEast,
            SouthWest,
        }

        impl Window {
            pub fn set_minimized(&self, _: bool) {}
            pub fn focus_window(&self) {}
            pub fn request_user_attention(&self, _: Option<UserAttentionType>) {}
            pub fn drag_window(&self) {}
            pub fn drag_resize_window(&self, _: ResizeDirection) {}
            pub fn set_cursor(&self, _: Cursor) {}
            pub fn set_maximized(&self, _: bool) {}
            pub fn is_maximized(&self) -> bool {
                true
            }
            pub fn scale_factor(&self) -> f64 {
                1.0
            }
        }
    }
}
