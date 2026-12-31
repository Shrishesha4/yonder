//! What two Yonders say to each other. Everything has its length in front, and none of it may be longer than expected.

use crate::names::Name;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;
use std::net::SocketAddr;

pub const PROTOCOL: &[u8] = b"yonder/share/1";

/// Strangers can't make this computer keep more than this.
pub const SMALL: usize = 4 << 10;
/// One part of a list of files
pub const PART: usize = 4 << 20;

/// Why a connection ends. Zero is what the library says when the program ends.
pub const DONE: u32 = 1;
pub const STOPPED: u32 = 2;

/// The first thing that is said
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// Someone nearby wants to be friends. Their number is only shown after the other one, so that nobody between the
    /// two can choose numbers that make both see the same stars.
    Meet { name: Name, sealed: [u8; 32] },
    /// Someone was given an invitation.
    Invited { name: Name, token: [u8; 16] },
    /// A friend says that they are there.
    Hello(Hello),
    /// A friend has something to send.
    Offer(Offer),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    pub name: Name,
    pub at: Vec<SocketAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum No {
    /// They aren't friends, or not any more.
    Stranger,
    /// Nobody can ask right now.
    Busy,
    /// The person said so.
    Declined,
    /// The invitation was used already, or is too old.
    Invitation,
    /// The disk is too full for it.
    Room,
}

pub type Reply<T> = Result<T, No>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Offer {
    pub name: Name,
    /// The same for the same files, so that a broken transfer can go on
    pub token: [u8; 16],
    pub files: u64,
    pub bytes: u64,
    /// Some of what is at the top
    pub tops: Vec<Top>,
    pub top_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Top {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// With a slash between folders
    pub path: String,
    pub what: What,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum What {
    Dir,
    File { size: u64, modified: i64, runs: bool },
}

/// Asks for files.
#[derive(Debug, Serialize, Deserialize)]
pub enum Get {
    /// One file, from a place in it on
    One { item: u32, at: u64 },
    /// Many little ones. They come one after the other, each with one of the three words below in front.
    Little(Vec<u32>),
}

/// All of the file follows.
pub const HERE: u8 = 0;
/// It isn't as long any more as the list says.
pub const CHANGED: u8 = 1;
pub const UNREADABLE: u8 = 2;

pub fn lost(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionReset, format!("The connection broke off: {e}"))
}

fn nonsense() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The other Yonder said something that can't be understood")
}

pub async fn write<T: Serialize>(to: &mut SendStream, what: &T) -> io::Result<()> {
    let data = postcard::to_stdvec(what).map_err(io::Error::other)?;
    to.write_all(&(data.len() as u32).to_le_bytes()).await.map_err(lost)?;
    to.write_all(&data).await.map_err(lost)
}

pub async fn read<T: DeserializeOwned>(from: &mut RecvStream, most: usize) -> io::Result<T> {
    let mut size = [0; 4];
    from.read_exact(&mut size).await.map_err(lost)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > most {
        return Err(nonsense());
    }
    let mut data = vec![0; size];
    from.read_exact(&mut data).await.map_err(lost)?;
    postcard::from_bytes(&data).map_err(|_| nonsense())
}
