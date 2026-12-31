//! Zeux's interface, ui/*.slint, is about 98 MB of Rust once Slint has turned it into some. In one
//! crate the compiler needs 12 GB for that, and does it on one core. So build.rs shares it out: what
//! everything needs is here, the big pages and the chat are in zeux-ui-part1 to 4, which build beside
//! each other, and the windows are in zeux-ui-window, which the app uses.

include!(concat!(env!("ZEUX_UI_PARTS"), "/base.rs"));
