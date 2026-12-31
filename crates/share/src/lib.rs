//! Sends files straight from one Yonder to another, with nobody in between who could read them.
//!
//! - Nothing happens before the person turns sharing on.
//! - Strangers on the same network see this computer only while the person lets them, and only as the name of a star.
//! - People become friends when both say yes. Only friends can offer files, and nothing is written before the person
//!   takes them.
//! - No server of any company is ever asked for anything. People who aren't on the same network need a relay server: one
//!   of their own, or the one that Yonder's author runs. Neither is used before the person chooses it in the settings.
//!
//! It works in threads of its own. What it says to the window comes through `Event`s.

mod book;
mod files;
mod invite;
pub mod names;
mod net;
#[cfg(test)]
mod tests;
mod wire;

pub use book::Friend;
pub use files::{Received, Sent};
pub use invite::Invite;
pub use iroh::EndpointId as Id;
pub use names::Name;
pub use net::{Event, FOR_ALL, Offered, Options, Person, Question, Server, Share};
pub use wire::Top;

/// Bytes that nobody can guess
fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    getrandom::fill(&mut out).expect("the system has random numbers");
    out
}
