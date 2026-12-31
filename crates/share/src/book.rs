//! What sharing remembers: the own key and name, the friends, and invitations that are still open. The file is only
//! for this user, because whoever has the key can pass for them.

use crate::names::Name;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Friend {
    pub id: EndpointId,
    /// What they call themselves
    pub name: Name,
    /// What the person calls them
    #[serde(default)]
    pub own_name: String,
    /// Takes what they send without asking.
    #[serde(default)]
    pub trusted: bool,
    /// Where they were reached last
    #[serde(default)]
    pub at: Vec<SocketAddr>,
}

impl Friend {
    pub fn shown(&self) -> String {
        if self.own_name.is_empty() { self.name.to_string() } else { self.own_name.clone() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Invited {
    pub token: [u8; 16],
    /// Seconds since 1970
    pub until: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    key: String,
    name: Name,
    /// So that friends find this computer again
    port: u16,
    #[serde(default)]
    friends: Vec<Friend>,
    #[serde(default)]
    invited: Vec<Invited>,
    /// What the relay server wants to hear
    #[serde(default)]
    pass: String,
}

pub(crate) struct Book {
    path: PathBuf,
    kept: Kept,
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Book {
    /// Reads it, or starts a new one. One that can't be read is never replaced.
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let kept = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("{} can't be read: {e}", path.display()))
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let [a, b] = crate::random::<2>();
                Kept {
                    key: hex(&SecretKey::generate().to_bytes()),
                    name: Name::random(),
                    // Those that no program has for its own, and that no system gives to others by chance
                    port: 20_000 + u16::from_le_bytes([a, b]) % 12_000,
                    friends: Vec::new(),
                    invited: Vec::new(),
                    pass: String::new(),
                }
            }
            Err(e) => return Err(e),
        };
        let this = Self { path, kept };
        this.key()?;
        this.save()?;
        Ok(this)
    }

    fn save(&self) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(&self.kept)?;
        let dir = self.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let part = self.path.with_extension(format!("{}.part", std::process::id()));
        let _ = std::fs::remove_file(&part);
        let mut how = std::fs::OpenOptions::new();
        how.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
        let written = how.open(&part).and_then(|mut file| {
            io::Write::write_all(&mut file, &data)?;
            file.sync_all()
        });
        written.and_then(|_| std::fs::rename(&part, &self.path)).inspect_err(|_| _ = std::fs::remove_file(&part))
    }

    pub fn key(&self) -> io::Result<SecretKey> {
        let bytes = unhex(&self.kept.key).ok_or(io::Error::other("The key for sharing is damaged"))?;
        Ok(SecretKey::from_bytes(&bytes))
    }

    pub fn name(&self) -> Name {
        self.kept.name
    }

    pub fn port(&self) -> u16 {
        self.kept.port
    }

    pub fn pass(&self) -> &str {
        &self.kept.pass
    }

    pub fn friends(&self) -> &[Friend] {
        &self.kept.friends
    }

    pub fn friend(&self, id: &EndpointId) -> Option<&Friend> {
        self.kept.friends.iter().find(|f| f.id == *id)
    }

    /// Changes it, or leaves everything as it is if that can't be written down.
    fn change<T>(&mut self, act: impl FnOnce(&mut Kept) -> T) -> io::Result<T> {
        let before = self.kept.clone();
        let result = act(&mut self.kept);
        if let Err(e) = self.save() {
            self.kept = before;
            return Err(e);
        }
        Ok(result)
    }

    pub fn set_name(&mut self, name: Name) -> io::Result<()> {
        self.change(|k| k.name = name)
    }

    pub fn set_pass(&mut self, pass: String) -> io::Result<()> {
        self.change(|k| k.pass = pass)
    }

    pub fn add(&mut self, id: EndpointId, name: Name, at: Vec<SocketAddr>) -> io::Result<()> {
        self.change(|k| match k.friends.iter_mut().find(|f| f.id == id) {
            Some(friend) => (friend.name, friend.at) = (name, at),
            None => k.friends.push(Friend { id, name, own_name: String::new(), trusted: false, at }),
        })
    }

    pub fn remove(&mut self, id: &EndpointId) -> io::Result<()> {
        self.change(|k| k.friends.retain(|f| f.id != *id))
    }

    pub fn update(&mut self, id: &EndpointId, act: impl FnOnce(&mut Friend)) -> io::Result<()> {
        let Some(mut friend) = self.friend(id).cloned() else { return Ok(()) };
        act(&mut friend);
        if self.friend(id) == Some(&friend) {
            return Ok(());
        }
        self.change(|k| {
            if let Some(old) = k.friends.iter_mut().find(|f| f.id == *id) {
                *old = friend;
            }
        })
    }

    pub fn invite(&mut self, token: [u8; 16], until: u64) -> io::Result<()> {
        self.change(|k| {
            k.invited.retain(|i| i.until > now());
            k.invited.push(Invited { token, until });
        })
    }

    pub fn is_invited(&self, token: &[u8; 16]) -> bool {
        // Compared without telling by the time it takes how much of it was right
        let same = |i: &&Invited| blake3::hash(&i.token) == blake3::hash(token) && i.until > now();
        self.kept.invited.iter().any(|i| same(&i))
    }

    /// An invitation is good for one person.
    pub fn use_up(&mut self, token: &[u8; 16]) -> io::Result<()> {
        self.change(|k| k.invited.retain(|i| i.token != *token))
    }

    pub fn withdraw(&mut self) -> io::Result<()> {
        self.change(|k| k.invited.clear())
    }

    pub fn open_invitations(&self) -> usize {
        self.kept.invited.iter().filter(|i| i.until > now()).count()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sharing.json");
        let mut book = Book::open(path.clone()).unwrap();
        let friend = SecretKey::generate().public();
        book.add(friend, Name::random(), vec!["10.0.0.3:20001".parse().unwrap()]).unwrap();
        book.update(&friend, |f| f.trusted = true).unwrap();
        let again = Book::open(path.clone()).unwrap();
        assert_eq!(again.friends(), book.friends());
        assert_eq!(again.key().unwrap().to_bytes(), book.key().unwrap().to_bytes());
        assert_eq!((again.name(), again.port()), (book.name(), book.port()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Someone who is there already doesn't come twice, and keeps what the person decided.
        book.add(friend, Name::random(), Vec::new()).unwrap();
        assert!(book.friends().len() == 1 && book.friends()[0].trusted);
    }

    #[test]
    fn a_damaged_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sharing.json");
        std::fs::write(&path, "{ \"key\": ").unwrap();
        assert!(Book::open(path.clone()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{ \"key\": ");
    }

    #[test]
    fn invitations_end() {
        let dir = tempfile::tempdir().unwrap();
        let mut book = Book::open(dir.path().join("sharing.json")).unwrap();
        book.invite([1; 16], now() + 60).unwrap();
        book.invite([2; 16], now() - 1).unwrap();
        assert!(book.is_invited(&[1; 16]) && !book.is_invited(&[2; 16]) && !book.is_invited(&[3; 16]));
        book.use_up(&[1; 16]).unwrap();
        assert!(!book.is_invited(&[1; 16]));
    }
}
