//! The clipboard as the rest of Zeux uses it (arboard's few calls, src/features.rs), on
//! Android's. Text goes both ways. A picture or a file is copied as a file other apps can open;
//! pasted ones aren't taken (the message box's + picks them).

use std::borrow::Cow;

#[derive(Debug)]
pub struct Error(&'static str);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

const NONE: Error = Error("there is nothing like it on the clipboard");

pub struct ImageData<'a> {
    pub width: usize,
    pub height: usize,
    pub bytes: Cow<'a, [u8]>,
}

pub struct Clipboard;

impl Clipboard {
    pub fn new() -> Result<Self, Error> {
        Ok(Clipboard)
    }

    pub fn set_text(&mut self, text: String) -> Result<(), Error> {
        super::copy(&text);
        Ok(())
    }

    pub fn get_text(&mut self) -> Result<String, Error> {
        Some(super::paste()).filter(|t| !t.is_empty()).ok_or(NONE)
    }

    pub fn set_image(&mut self, img: ImageData) -> Result<(), Error> {
        let failed = |_| Error("the picture can't be written");
        let path = std::env::temp_dir().join("copied.png");
        let f = std::fs::File::create(&path).map_err(|_| Error("the picture can't be written"))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.width as u32, img.height as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().and_then(|mut w| w.write_image_data(&img.bytes)).map_err(failed)?;
        super::copy_file(&path.to_string_lossy());
        Ok(())
    }

    pub fn get_image(&mut self) -> Result<ImageData<'static>, Error> {
        Err(NONE)
    }

    pub fn get(&mut self) -> Get {
        Get
    }

    pub fn set(&mut self) -> Set {
        Set
    }
}

pub struct Get;

impl Get {
    pub fn html(self) -> Result<String, Error> {
        Err(NONE)
    }

    pub fn file_list(self) -> Result<Vec<std::path::PathBuf>, Error> {
        Err(NONE)
    }
}

pub struct Set;

impl Set {
    /// (the first: Android's takes one)
    pub fn file_list(self, files: &[impl AsRef<str>]) -> Result<(), Error> {
        super::copy_file(files.first().ok_or(NONE)?.as_ref());
        Ok(())
    }
}
