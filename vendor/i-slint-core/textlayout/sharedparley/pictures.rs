// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Pictures drawn in place of single characters: Zeux's addition, for the `@` of somebody a text
//! names. The text stays what it is, so selecting, copying and the caret work as ever; the
//! character is only shaped as wide as a picture (shaping.rs), its glyph left out and the picture
//! drawn in its place.

use super::draw::{GlyphRenderer, visible_band};
use super::layout::Layout;
use super::*;
use crate::graphics::Image;

/// How wide the character is made, and how large its picture is, to the font's size: the rest is
/// a gap before what follows.
pub(super) const ROOM: f32 = 1.45;
const SIZE: f32 = 1.2;

/// What says which characters are pictures, and draws them.
pub trait PictureSource {
    /// Whether the first character (an ASCII one) of a link to `url` in a styled text is one. By
    /// the address alone: it reads no property.
    fn has_picture(&self, url: &str) -> bool;
    /// The picture there (any name `picture` knows it by). Asked before the text is drawn: it may
    /// read properties.
    fn of_link(&self, url: &str) -> Option<std::string::String>;
    /// The same for a text field's text: the byte offsets of the characters, ascending. Asked as
    /// the text is shaped too, which is done again when a property read here changes.
    fn of_input(&self, text: &str) -> Vec<(usize, std::string::String)>;
    /// Reads the properties a drawn picture depends on, so it's drawn again when they change.
    fn watch(&self);
    /// It, `px` pixels wide and high. Asked while the text is laid out: it reads no property.
    fn picture(&self, name: &str, px: u32) -> Image;
}

std::thread_local! {
    static SOURCE: RefCell<Option<Rc<dyn PictureSource>>> = const { RefCell::new(None) };
}

pub fn set_picture_source(source: Rc<dyn PictureSource>) {
    SOURCE.with(|s| *s.borrow_mut() = Some(source));
}

/// The pictures of one text: (byte offset into its raw text, name), ascending.
#[derive(Default)]
pub(super) struct Pictures(Vec<(usize, std::string::String)>);

fn source() -> Option<Rc<dyn PictureSource>> {
    SOURCE.with(|s| s.borrow().clone())
}

/// Which characters of a styled text's paragraph are pictures, by its links.
pub(super) fn in_links(links: &[(Range<usize>, std::string::String)]) -> Vec<usize> {
    if links.is_empty() {
        return Vec::new();
    }
    let Some(source) = source() else { return Vec::new() };
    let mut at: Vec<usize> =
        links.iter().filter(|(_, url)| source.has_picture(url)).map(|(at, _)| at.start).collect();
    at.sort();
    at
}

impl Pictures {
    pub(super) fn of_styled(text: &crate::styled_text::StyledText) -> Self {
        if text.paragraphs.iter().all(|p| p.links.is_empty()) {
            return Self::default();
        }
        let Some(source) = source() else { return Self::default() };
        let ranges = crate::styled_text::raw_text_ranges(text);
        let mut found: Vec<_> = text
            .paragraphs
            .iter()
            .zip(ranges)
            .flat_map(|(p, range)| p.links.iter().map(move |(at, url)| (range.start + at.start, url)))
            .filter_map(|(at, url)| Some((at, source.of_link(url)?)))
            .collect();
        found.sort();
        Self(found)
    }

    pub(super) fn of_input(text: &str) -> Self {
        Self(source().map(|s| s.of_input(text)).unwrap_or_default())
    }

    /// The characters they're in place of.
    pub(super) fn places(&self) -> Vec<usize> {
        self.0.iter().map(|p| p.0).collect()
    }

    /// Those the text was shaped with room for (it may know of somebody new only now), about to
    /// be drawn.
    pub(super) fn shaped(mut self, layout: &Layout) -> Self {
        self.0.retain(|(at, _)| {
            layout.paragraph_by_byte_offset(*at).is_some_and(|p| {
                at.checked_sub(p.range.start).is_some_and(|at| p.pictures.contains(&at))
            })
        });
        self
    }

    pub(super) fn watch(self) -> Self {
        if !self.0.is_empty() {
            if let Some(source) = source() {
                source.watch();
            }
        }
        self
    }

    /// Whether the character at `offset` is a picture.
    pub(super) fn at(&self, offset: usize) -> bool {
        self.0.binary_search_by_key(&offset, |p| p.0).is_ok()
    }

    /// Whether any is in `range`.
    pub(super) fn any_in(&self, range: Range<usize>) -> bool {
        self.0.iter().any(|p| range.contains(&p.0))
    }

    /// Draws them.
    pub(super) fn draw<R: GlyphRenderer>(&self, layout: &Layout, item_renderer: &mut R) {
        if self.0.is_empty() {
            return;
        }
        let Some(source) = source() else { return };
        let band = visible_band(item_renderer);
        let to_logical = 1. / item_renderer.scale_factor().get();
        for (at, name) in &self.0 {
            let spans = layout.selection_geometry(*at..*at + 1, &band, |x| x);
            for place in spans.backgrounds() {
                let px = (place.width() * SIZE / ROOM).min(place.height()).round();
                if px < 1. {
                    continue;
                }
                let x = item_renderer.snap_selection_x(place.min_x());
                let y = item_renderer.snap_y(place.center().y - px / 2.);
                item_renderer.save_state();
                item_renderer.translate(crate::lengths::LogicalVector::new(x * to_logical, y * to_logical));
                // (drawn as large as its pixels, on a screen of any scale)
                item_renderer.scale(to_logical, to_logical);
                item_renderer.draw_image_direct(source.picture(name, px as u32));
                item_renderer.restore_state();
            }
        }
    }
}
