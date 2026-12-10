//! Startup probe: how long a trivial Slint window takes to show its first frame.
//! It separates what the graphics driver costs from what Zeux's own UI costs:
//!     $env:SLINT_BACKEND="winit-femtovg"; cargo run --profile fastrel --example startup_probe
//! Try winit-software and (built with --features skia) winit-skia too. Set OPAQUE=1 for a
//! non-transparent window.
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;
use std::time::{Duration, Instant};

slint::slint! {
    #[edition = "1.19"]
    export component Tiny inherits Window {
        no-frame: true;
        preferred-width: 1440px; preferred-height: 900px;
        background: #101522;
        Text { text: "hello"; color: white; }
    }
}

fn main() {
    let t0 = Instant::now();
    let ms = move || t0.elapsed().as_secs_f64() * 1000.0;
    if std::env::var("OPAQUE").is_ok() {
        slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|a| a.with_transparent(false))
            .select()
            .unwrap();
    }
    let ui = Tiny::new().unwrap();
    let t_new = ms();
    let done = std::cell::Cell::new(false);
    let mut log = Vec::new();
    log.push(format!("new {t_new:.1}"));
    let log = std::rc::Rc::new(std::cell::RefCell::new(log));
    let l2 = log.clone();
    ui.window().on_winit_window_event(move |_, ev| {
        if !done.get() {
            l2.borrow_mut().push(format!("{:.1} {}", ms(), format!("{ev:?}").split(['(', ' ', '{']).next().unwrap()));
        }
        if !done.get() && matches!(ev, WindowEvent::RedrawRequested) {
            done.set(true);
            let l3 = l2.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                l3.borrow_mut().push(format!("{:.1} after first frame", ms()));
                eprintln!("{}", l3.borrow().join(" | "));
                let _ = slint::quit_event_loop();
            });
        }
        EventResult::Propagate
    });
    ui.run().unwrap();
}
