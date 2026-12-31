//! An invitation is a line of text for a friend who is far away. Whoever has it can ask once to become a friend.

use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;

const START: &str = "yonder-";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Invite {
    pub(crate) id: EndpointId,
    pub(crate) token: [u8; 16],
    /// Seconds since 1970
    pub(crate) until: u64,
    pub(crate) at: Vec<SocketAddr>,
    /// The server that both have to use, with what it wants to hear
    pub(crate) relay: Option<(String, String)>,
}

impl Invite {
    /// The server through which the friend is reached, for asking before it is contacted.
    pub fn relay(&self) -> Option<&str> {
        self.relay.as_ref().map(|r| &r.0[..])
    }

    pub fn is_over(&self) -> bool {
        self.until <= crate::book::now()
    }
}

fn sum(data: &[u8]) -> [u8; 4] {
    *blake3::hash(data).as_bytes().first_chunk().expect("32 bytes")
}

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut data = postcard::to_stdvec(self).map_err(|_| fmt::Error)?;
        data.extend(sum(&data));
        write!(f, "{START}{}", data_encoding::BASE32_NOPAD.encode(&data).to_lowercase())
    }
}

impl FromStr for Invite {
    type Err = &'static str;

    /// Also finds it inside of a longer message.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const NO: &str = "This is not an invitation from Yonder";
        const BROKEN: &str = "Something is missing in this invitation";
        let start = text.find(START).ok_or(NO)? + START.len();
        // Programs for messages break long lines, so it goes on for as many words as it takes.
        let mut code = String::new();
        for word in text[start..].split_whitespace().take(40) {
            code += &word.to_uppercase();
            let Ok(data) = data_encoding::BASE32_NOPAD.decode(code.as_bytes()) else { continue };
            let Some((data, end)) = data.split_last_chunk::<4>() else { continue };
            if sum(data) == *end {
                return postcard::from_bytes(data).map_err(|_| "This invitation is from another version of Yonder");
            }
        }
        Err(BROKEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_survives_a_message() {
        let invite = Invite {
            id: iroh::SecretKey::generate().public(),
            token: [7; 16],
            until: 2_000_000_000,
            at: vec!["192.168.1.7:20000".parse().unwrap()],
            relay: Some(("https://relay.example.org".into(), "word".into())),
        };
        let text = invite.to_string();
        assert_eq!(text.parse(), Ok(invite.clone()));
        let (a, b) = text.split_at(70);
        assert_eq!(format!("Here it is:\n{a}\n{b} see you").parse(), Ok(invite));
        assert!(text[..text.len() - 1].parse::<Invite>().is_err());
        assert!("hello".parse::<Invite>().is_err());
    }
}
