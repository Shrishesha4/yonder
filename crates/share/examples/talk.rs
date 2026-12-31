//! Sharing without a window, for the tests in containers and for measuring. It says yes to everything, so it is of no
//! use for anything else. Only with `TALK_NEAR` set does it tell the network that it is there.
//!
//! `talk FOLDER wait [RELAY]` prints four invitations, and takes whatever comes.
//! `talk FOLDER send INVITE FILE…` uses an invitation, and sends files.
//! `talk FOLDER near FILE…` looks for someone on the same network, makes friends and sends files.

use std::io::{Error, Result};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use yonder_core::ops::Progress;
use yonder_core::ssh::{self, Hub};
use yonder_core::{Location, Source};
use yonder_share::{Event, Id, Invite, Options, Share};

fn main() -> Result<()> {
    let mut words = std::env::args().skip(1);
    let dir = PathBuf::from(words.next().ok_or_else(|| Error::other("Which folder?"))?);
    let what = words.next().unwrap_or_default();
    let rest: Vec<String> = words.collect();
    let relay = match &what[..] {
        "wait" => rest.first().cloned(),
        "send" => rest[0].parse::<Invite>().map_err(Error::other)?.relay().map(String::from),
        _ => None,
    };
    let (tell, hears) = mpsc::channel();
    let near = std::env::var("TALK_NEAR").is_ok();
    let options = || Options {
        book: dir.join("sharing.json"),
        relay: relay.clone(),
        certificate: std::env::var_os("TALK_ROOT").map(PathBuf::from),
        nearby: near,
        visible: near,
        mark: |_| {},
    };
    let mut share = Share::start(options(), tell_all(tell.clone()))?;
    if let Ok(pass) = std::env::var("TALK_PASS") {
        share.set_pass(&pass)?;
        drop(share);
        share = Share::start(options(), tell_all(tell))?;
    }
    let share = Arc::new(share);
    println!("name {}", share.name());
    match &what[..] {
        "wait" => {
            for _ in 0..4 {
                println!("invite {}", share.invite()?);
            }
            let into = dir.join("in");
            loop {
                match hears.recv().map_err(Error::other)? {
                    Event::Question(question) => {
                        println!("question from {} {:?}", question.name, question.stars);
                        share.answer(question.number, true);
                    }
                    Event::Offer(offer) => {
                        let (share, into, dir) = (share.clone(), into.clone(), dir.clone());
                        std::thread::spawn(move || {
                            println!("offer {} files, {} bytes", offer.files, offer.bytes);
                            let progress = Arc::new(Progress::default());
                            let start = Instant::now();
                            let got = share.receive(offer.number, &hub(&dir), &into, &progress);
                            println!("got {got:?} in {:.2} s", start.elapsed().as_secs_f64());
                        });
                    }
                    Event::Server => println!("server {:?}", share.server()),
                    Event::People => println!("people {}", list(&share)),
                    _ => {}
                }
            }
        }
        "send" => {
            let invite: Invite = rest[0].parse().map_err(Error::other)?;
            println!("joined {}", share.join(invite)?);
            let id = share.people()[0].id;
            send(&share, &dir, id, &rest[1..])
        }
        "near" => {
            let end = Instant::now() + Duration::from_secs(30);
            let id = loop {
                if let Some(person) = share.people().iter().find(|p| p.nearby) {
                    println!("found {}", person.name);
                    break person.id;
                }
                if Instant::now() > end {
                    return Err(Error::other("Nobody is there"));
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            share.meet(id, |e| println!("failed {e}"));
            loop {
                match hears.recv_timeout(Duration::from_secs(20)).map_err(Error::other)? {
                    Event::Question(question) => {
                        println!("question {:?}", question.stars);
                        share.answer(question.number, true);
                    }
                    Event::Met { name, friends } => {
                        println!("met {name} {friends}");
                        break send(&share, &dir, id, &rest);
                    }
                    _ => {}
                }
            }
        }
        _ => Err(Error::other("wait, send or near")),
    }
}

fn tell_all(tell: mpsc::Sender<Event>) -> impl Fn(Event) + Send + Sync + 'static {
    move |event| _ = tell.send(event)
}

fn list(share: &Share) -> String {
    share
        .people()
        .iter()
        .map(|p| format!("{} {}", p.name, if p.nearby { "near" } else { "far" }))
        .collect::<Vec<_>>()
        .join(", ")
}

fn hub(dir: &std::path::Path) -> Hub {
    let options = ssh::Options { config: Some(dir.join("no-config")), ..Default::default() };
    Hub::new(options, Arc::new(|_| None))
}

fn send(share: &Share, dir: &std::path::Path, to: Id, files: &[String]) -> Result<()> {
    let files: Vec<Location> = files.iter().map(|f| Location::new(Source::LOCAL, f)).collect();
    let progress = Arc::new(Progress::default());
    let start = Instant::now();
    let done = std::thread::scope(|s| {
        let work = s.spawn(|| share.send(to, &hub(dir), &files, &progress));
        let mut before = 0;
        while !work.is_finished() {
            std::thread::sleep(Duration::from_millis(200));
            let now = progress.ticker.bytes.load(Relaxed);
            if std::env::var("TALK_LOUD").is_ok() {
                println!("{:.1} s {now} {:?}", start.elapsed().as_secs_f64(), progress.note.lock());
            }
            before = now.max(before);
        }
        work.join().map_err(|_| Error::other("It broke"))
    })??;
    let (seconds, bytes) = (start.elapsed().as_secs_f64(), progress.total_bytes.load(Relaxed));
    println!("sent {done:?}: {bytes} bytes in {seconds:.2} s, {:.0} MB/s", bytes as f64 / seconds / 1e6);
    Ok(())
}
