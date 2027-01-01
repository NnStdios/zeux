//! The phone's pictures and videos, newest first (or oldest), to send from the message box's "+"
//! (ui/overlays.slint `GallerySheet`). Android lists them and makes the small pictures
//! (ZeuxActivity `gallery`); what is picked comes as any picked file does.

use super::{ACTIVITY, ask, call, paths, tell};
use crate::{AppWindow, GalleryItem, backend, st, with_app};
use jni::objects::{JObjectArray, JString};
use jni::{EnvUnowned, jni_mangle, jni_sig, jni_str};
use slint::{Image, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How many come at a time.
const PAGE: usize = 60;

thread_local! {
    static SHOWN: Rc<VecModel<GalleryItem>> = Rc::new(VecModel::default());
    /// What is picked, in that order (`GalleryItem.id`).
    static PICKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// More were asked for, and how many that were.
    static COMING: Cell<bool> = const { Cell::new(false) };
    static ASKED: Cell<usize> = const { Cell::new(0) };
    /// Which listing this is: what still comes of one before is dropped.
    static RUN: Cell<u32> = const { Cell::new(0) };
}

/// From the start (`more` lists it).
fn anew() {
    SHOWN.with(|m| m.set_vec(vec![]));
    ASKED.set(0);
    COMING.set(false);
    RUN.set(RUN.get() + 1);
}

/// The sheet opens: empty, and filled as the pictures come.
pub fn open(ui: &AppWindow) {
    let s = st(ui);
    anew();
    SHOWN.with(|m| s.set_gallery(ModelRc::from(m.clone())));
    PICKED.take();
    s.set_gallery_picked(0);
    s.set_gallery_done(false);
    s.set_show_gallery(true);
    access(ui);
}

/// Which of them Zeux may see: asked for the first time, and looked at again after an answer.
fn access(ui: &AppWindow) {
    let s = st(ui);
    let may = call(jni_str!("galleryAccess"), jni_sig!(() -> JString), &[], |env, v| env.cast_local::<JString>(v.l()?)?.try_to_string(env)).unwrap_or_default();
    s.set_gallery_access(may.as_str().into());
    if may == "none" {
        allow();
    } else {
        more();
    }
}

/// Android asks whether Zeux may see them, or lets the user pick others it may.
pub fn allow() {
    tell(jni_str!("galleryAllow"), jni_sig!(() -> void), &[]);
}

/// The next ones, once the list is near its end.
pub fn more() {
    if COMING.replace(true) {
        return;
    }
    let from = ASKED.get();
    ASKED.set(from + PAGE);
    let order = if st(&crate::ui()).get_gallery_oldest() { "oldest" } else { "newest" };
    tell(jni_str!("gallery"), jni_sig!((JString, JString, JString, JString) -> void), &[&from.to_string(), &PAGE.to_string(), order, &RUN.get().to_string()]);
}

/// The other end first (`AppState.gallery-oldest`, kept in the preferences). What is picked stays.
pub fn turn(ui: &AppWindow) {
    let s = st(ui);
    s.set_gallery_oldest(!s.get_gallery_oldest());
    s.invoke_caret_changed();
    s.set_gallery_done(false);
    anew();
    more();
}

pub fn pick(ui: &AppWindow, i: usize) {
    SHOWN.with(|m| {
        let Some(item) = m.row_data(i) else { return };
        let picked = PICKED.with(|p| {
            let mut p = p.borrow_mut();
            match p.iter().position(|x| item.id == x.as_str()) {
                Some(at) => _ = p.remove(at),
                None => p.push(item.id.to_string()),
            }
            p.clone()
        });
        for k in 0..m.row_count() {
            let Some(mut r) = m.row_data(k) else { continue };
            let n = picked.iter().position(|x| r.id == x.as_str()).map_or(0, |at| at as i32 + 1);
            if r.pick != n {
                r.pick = n;
                m.set_row_data(k, r);
            }
        }
        st(ui).set_gallery_picked(picked.len() as i32);
    });
}

/// What is picked goes to the message box.
pub fn send(ui: &AppWindow) {
    let ids = PICKED.take();
    close(ui);
    if ids.is_empty() || ACTIVITY.get().is_none() {
        return;
    }
    super::AGAIN.set(Some(Box::new(|| {
        let files = super::PICKED.take();
        with_app(|app, ui| backend::attach_files(app, ui, files));
    })));
    tell(jni_str!("galleryPick"), jni_sig!((JString) -> void), &[&ids.join("\n")]);
}

/// (The small pictures are let go of with the sheet.)
pub fn close(ui: &AppWindow) {
    st(ui).set_show_gallery(false);
    SHOWN.with(|m| m.set_vec(vec![]));
}

/// Some of what `more` asked for: their ids, each with how long it is (a video) and the file with
/// its small picture, a tab between them. `last`: that's all of these.
#[jni_mangle("com.nnstdios.zeux.ZeuxActivity", "galleryCame")]
pub fn came<'l>(mut env: EnvUnowned<'l>, _: jni::objects::JClass<'l>, run: JString<'l>, items: JObjectArray<'l, JString<'l>>, last: jni::sys::jboolean) {
    env.with_env(|env| {
        let run = run.try_to_string(env)?;
        let items: Vec<(String, String, Option<zeux_core::media::Picture>)> = paths(env, &items)?
            .iter()
            .filter_map(|l| {
                let mut p = l.splitn(3, '\t');
                let (id, long, file) = (p.next()?, p.next()?, p.next()?);
                let pic = std::fs::read(file).ok().and_then(|b| zeux_core::media::decode(&b, 256).ok());
                Some((id.to_string(), long.to_string(), pic))
            })
            .collect();
        let _ = slint::invoke_from_event_loop(move || {
            let ui = crate::ui();
            if !st(&ui).get_show_gallery() || run != RUN.get().to_string() {
                return;
            }
            let n = SHOWN.with(|m| {
                for (id, long, pic) in items {
                    let image = pic.as_ref().map(backend::to_image).unwrap_or_else(Image::default);
                    let pick = PICKED.with(|p| p.borrow().iter().position(|x| *x == id).map_or(0, |at| at as i32 + 1));
                    m.push(GalleryItem { id: id.into(), long: long.into(), image, pick });
                }
                m.row_count()
            });
            if last {
                COMING.set(false);
                st(&ui).set_gallery_done(n < ASKED.get());
            }
        });
        Ok::<_, jni::errors::Error>(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// Android's question was answered.
#[jni_mangle("com.nnstdios.zeux.ZeuxActivity", "galleryAnswered")]
pub fn answered<'l>(_env: EnvUnowned<'l>, _: jni::objects::JClass<'l>) {
    let _ = slint::invoke_from_event_loop(|| {
        let ui = crate::ui();
        if !st(&ui).get_show_gallery() {
            return;
        }
        // (from the start: others may be seen now)
        let may = call(jni_str!("galleryAccess"), jni_sig!(() -> JString), &[], |env, v| env.cast_local::<JString>(v.l()?)?.try_to_string(env)).unwrap_or_default();
        st(&ui).set_gallery_access(may.as_str().into());
        if may != "none" {
            PICKED.take();
            st(&ui).set_gallery_picked(0);
            anew();
            more();
        }
    });
}

/// The same from a button: where Android doesn't ask any more, Zeux's page in its settings opens.
pub fn page() {
    _ = ask(jni_str!("galleryPage"));
}
