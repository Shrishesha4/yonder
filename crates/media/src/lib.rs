//! What is inside pictures, films, PDFs, tables and Office documents: how to show it, change it and turn it into something
//! else. Knows nothing about the window.

pub mod ffmpeg;
pub mod film;
pub mod numbers;
pub mod office;
pub mod page;
pub mod pdf;
pub mod photo;
pub mod player;
pub mod table;

#[cfg(target_os = "macos")]
pub mod apple;

/// An error with a sentence for the person
fn bad(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
}
