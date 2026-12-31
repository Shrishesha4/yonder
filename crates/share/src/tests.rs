//! Two people on one computer. Whether they find each other on a network is tested in containers.

use crate::files::Received;
use crate::net::{Seen, hold, is_near};
use crate::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use yonder_core::Location;
use yonder_core::ops::Progress;
use yonder_core::ssh::{self, Hub};

struct Someone {
    share: Share,
    hears: Mutex<Receiver<Event>>,
    dir: tempfile::TempDir,
}

impl Someone {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (tell, hears) = channel();
        let options = Options {
            book: dir.path().join("sharing.json"),
            relay: None,
            certificate: None,
            nearby: false,
            visible: true,
            mark: |_| {},
        };
        let share = Share::start(options, move |event| _ = tell.send(event)).unwrap();
        Self { share, hears: Mutex::new(hears), dir }
    }

    fn hear<T>(&self, what: impl Fn(Event) -> Option<T>) -> T {
        loop {
            let event = hold(&self.hears).recv_timeout(Duration::from_secs(20)).expect("something should have come");
            if let Some(found) = what(event) {
                return found;
            }
        }
    }

    fn question(&self) -> Question {
        self.hear(|e| if let Event::Question(q) = e { Some(q) } else { None })
    }

    fn offer(&self) -> Offered {
        self.hear(|e| if let Event::Offer(o) = e { Some(o) } else { None })
    }

    fn file(&self, path: &str, data: &[u8]) -> Location {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        Location::local(path)
    }

    fn send(&self, to: &Someone, items: &[Location]) -> std::io::Result<Sent> {
        self.share.send(to.share.id(), &hub(self.dir.path()), items, &Arc::new(Progress::default()))
    }

    fn take(&self, number: u64) -> std::io::Result<Received> {
        let progress = Arc::new(Progress::default());
        self.share.receive(number, &hub(self.dir.path()), &self.dir.path().join("in"), &progress)
    }

    fn has(&self) -> BTreeMap<String, Vec<u8>> {
        let (mut out, start) = (BTreeMap::new(), self.dir.path().join("in"));
        let mut open = vec![start.clone()];
        while let Some(dir) = open.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = entry.path().strip_prefix(&start).unwrap().to_string_lossy().into_owned();
                if entry.path().is_dir() {
                    out.insert(name + "/", Vec::new());
                    open.push(entry.path());
                } else {
                    out.insert(name, std::fs::read(entry.path()).unwrap());
                }
            }
        }
        out
    }
}

fn hub(dir: &Path) -> Hub {
    // Never the real settings of whoever is testing
    let options = ssh::Options { config: Some(dir.join("no-config")), ..Default::default() };
    Hub::new(options, Arc::new(|_| None))
}

/// Where others on the same network would see someone. There may be a private network over the internet as well.
fn nearby(who: &Someone) -> Vec<std::net::SocketAddr> {
    let mut at = who.share.invite().unwrap().at;
    at.retain(|a| is_near(a.ip()));
    at
}

fn friends() -> (Someone, Someone) {
    let (a, b) = (Someone::new(), Someone::new());
    let invite: Invite = a.share.invite().unwrap().to_string().parse().unwrap();
    std::thread::scope(|s| {
        let joined = s.spawn(|| b.share.join(invite));
        let question = a.question();
        assert_eq!((question.name, question.stars), (b.share.name(), None));
        a.share.answer(question.number, true);
        assert_eq!(joined.join().unwrap().unwrap(), a.share.name());
    });
    assert!(a.hear(|e| if let Event::Met { friends, .. } = e { Some(friends) } else { None }));
    (a, b)
}

#[test]
fn an_invitation_works_once() {
    let (a, b) = friends();
    let names = |s: &Someone| s.share.people().iter().map(|p| (p.name, p.there)).collect::<Vec<_>>();
    assert_eq!((names(&a), names(&b)), (vec![(b.share.name(), true)], vec![(a.share.name(), true)]));
    assert_eq!(a.share.open_invitations(), 0);

    let invite = a.share.invite().unwrap();
    let c = Someone::new();
    std::thread::scope(|s| {
        let joined = s.spawn(|| c.share.join(invite.clone()));
        a.share.answer(a.question().number, false);
        assert!(joined.join().unwrap().unwrap_err().to_string().contains("said no"));
    });
    a.share.withdraw_invitations().unwrap();
    assert!(c.share.join(invite).unwrap_err().to_string().contains("used already"));
    assert!(c.share.people().is_empty() && a.share.people().len() == 1);
}

#[test]
fn both_see_the_same_stars() {
    let (a, b) = (Someone::new(), Someone::new());
    let at = nearby(&b);
    let meet = |yes: [bool; 2]| {
        hold(&a.share.inner.seen).insert(b.share.id(), Seen { name: Some(b.share.name()), at: at.clone() });
        let (failed, errors) = channel();
        a.share.meet(b.share.id(), move |e| {
            println!("{e}");
            let _ = failed.send(e);
        });
        let (mine, theirs) = (a.question(), b.question());
        assert_eq!((mine.name, theirs.name), (b.share.name(), a.share.name()));
        assert!(mine.mine && !theirs.mine);
        assert_eq!(mine.stars.unwrap(), theirs.stars.unwrap());
        b.share.answer(theirs.number, yes[1]);
        a.share.answer(mine.number, yes[0]);
        let met = a.hear(|e| if let Event::Met { friends, .. } = e { Some(friends) } else { None });
        assert!(errors.try_recv().is_err());
        met
    };
    assert!(meet([true, true]));
    b.hear(|e| if let Event::Met { friends, .. } = e { Some(friends) } else { None });
    let count = |s: &Someone| s.share.people().iter().filter(|p| p.friend.is_some()).count();
    assert_eq!((count(&a), count(&b)), (1, 1));

    // Someone who doesn't want to be asked isn't.
    b.share.set_visible(false);
    let (failed, errors) = channel();
    a.share.meet(b.share.id(), move |e| _ = failed.send(e));
    assert!(errors.recv_timeout(Duration::from_secs(20)).unwrap().to_string().contains("can't be asked"));
}

#[test]
fn whoever_was_turned_away_has_to_wait() {
    let (a, b) = (Someone::new(), Someone::new());
    let at = nearby(&b);
    hold(&a.share.inner.seen).insert(b.share.id(), Seen { name: None, at });
    a.share.meet(b.share.id(), |_| {});
    b.share.answer(b.question().number, false);
    std::thread::sleep(Duration::from_millis(500));
    let (failed, errors) = channel();
    a.share.meet(b.share.id(), move |e| _ = failed.send(e));
    assert!(errors.recv_timeout(Duration::from_secs(20)).unwrap().to_string().contains("can't be asked"));
    assert!(a.share.people().iter().chain(&b.share.people()).all(|p| p.friend.is_none()));
}

#[test]
fn files_arrive_whole() {
    let (a, b) = friends();
    let big: Vec<u8> = (0..9_000_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    a.file("trip/day one/notes.txt", b"hello");
    a.file("trip/empty.txt", b"");
    a.file("trip/film.bin", &big);
    let script = a.file("trip/run.sh", b"#!/bin/sh\n");
    std::fs::create_dir(a.dir.path().join("trip/nothing")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script.path, PermissionsExt::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("/etc", a.dir.path().join("trip/link")).unwrap();
    }
    let single = a.file("one/plan.txt", b"mine");
    let other = a.file("two/plan.txt", b"another");
    // The friend has one of that name already.
    b.file("in/plan.txt", b"was here");
    std::thread::scope(|s| {
        let sent = s.spawn(|| a.send(&b, &[Location::local(a.dir.path().join("trip")), single, other]));
        let offer = b.offer();
        assert_eq!((offer.files, offer.top_count, offer.bytes), (6, 3, 9_000_000 + 5 + 10 + 4 + 7));
        assert_eq!(offer.tops[0], Top { name: "trip".into(), is_dir: true, size: 9_000_015 });
        let got = b.take(offer.number).unwrap();
        assert_eq!((got.files, got.places.len(), got.problems.len()), (6, 3, 0));
        let sent = sent.join().unwrap().unwrap();
        assert_eq!((sent.files, sent.problems.len(), sent.links), (6, 0, cfg!(unix) as u64));
    });
    let has = b.has();
    assert_eq!(has["plan.txt"], b"was here");
    let mut plans: Vec<_> = has.iter().filter(|f| f.0.starts_with("plan")).map(|f| &f.1[..]).collect();
    plans.sort();
    assert_eq!(plans, [&b"another"[..], b"mine", b"was here"]);
    assert_eq!(has["trip/film.bin"], big);
    assert_eq!((&has["trip/day one/notes.txt"][..], &has["trip/empty.txt"][..]), (&b"hello"[..], &b""[..]));
    assert!(has.contains_key("trip/nothing/") && !has.contains_key("trip/link"));
    assert!(!has.keys().any(|k| k.starts_with(".yonder")), "nothing else is left: {:?}", has.keys());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &str| std::fs::metadata(b.dir.path().join("in").join(p)).unwrap().permissions().mode();
        assert!(mode("trip/run.sh") & 0o100 != 0 && mode("trip/film.bin") & 0o111 == 0);
    }
    let changed = |s: &Someone, p: &str| std::fs::metadata(s.dir.path().join(p)).unwrap().modified().unwrap();
    let age = |s, p| changed(s, p).duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(age(&a, "trip/film.bin"), age(&b, "in/trip/film.bin"));
}

#[test]
fn only_friends_can_send() {
    let (a, b) = friends();
    let file = [a.file("note.txt", b"hello")];
    std::thread::scope(|s| {
        let sent = s.spawn(|| a.send(&b, &file));
        b.share.decline(b.offer().number);
        assert!(sent.join().unwrap().unwrap_err().to_string().contains("said no"));
    });
    b.share.unfriend(a.share.id()).unwrap();
    let error = a.send(&b, &file).unwrap_err().to_string();
    assert!(error.contains("doesn't have you as a friend"), "{error}");
    assert!(b.has().is_empty());
}

#[test]
fn a_file_that_cannot_be_read_is_told() {
    let (a, b) = friends();
    let (bad, good) = (a.file("bad.txt", b"soon gone"), a.file("good.txt", b"fine"));
    std::thread::scope(|s| {
        let sent = s.spawn(|| a.send(&b, &[bad.clone(), good]));
        let offer = b.offer();
        std::fs::remove_file(&bad.path).unwrap();
        let got = b.take(offer.number).unwrap();
        assert_eq!((got.files, &got.problems[0].0[..]), (1, "bad.txt"));
        let sent = sent.join().unwrap().unwrap();
        assert_eq!((sent.files, sent.problems.len()), (1, 1));
    });
    assert_eq!(b.has().into_keys().collect::<Vec<_>>(), ["good.txt"]);
}

/// The last word and the end of the connection can arrive together. That isn't a transfer that broke off.
#[test]
fn the_last_word_is_heard() {
    let (a, b) = friends();
    let file = [a.file("note.txt", b"hello")];
    std::thread::scope(|s| {
        for i in 0..400 {
            let sent = s.spawn(|| a.send(&b, &file));
            assert_eq!(b.take(b.offer().number).unwrap().files, 1);
            assert_eq!(sent.join().unwrap().map(|s| s.files).map_err(|e| format!("{i}: {e}")), Ok(1));
        }
    });
}

/// Little files come in bundles, and none of them may get another one's content.
#[test]
fn many_little_ones_arrive() {
    let (a, b) = friends();
    let content = |i: usize| format!("{i} ").repeat(i * 7 % 900).into_bytes();
    for i in 0..1500 {
        a.file(&format!("many/{}/{i}.txt", i % 9), &content(i));
    }
    // One that fits just so, one that doesn't any more, and two that change after they were offered
    a.file("many/just.bin", &vec![1; 256 << 10]);
    a.file("many/large.bin", &vec![2; (256 << 10) + 1]);
    let (shorter, gone) = (a.file("many/shorter.txt", b"this is cut off"), a.file("many/gone.txt", b"gone"));
    std::thread::scope(|s| {
        let sent = s.spawn(|| a.send(&b, &[Location::local(a.dir.path().join("many"))]));
        let offer = b.offer();
        std::fs::write(&shorter.path, b"this").unwrap();
        std::fs::remove_file(&gone.path).unwrap();
        let got = b.take(offer.number).unwrap();
        let mut bad = got.problems.clone();
        bad.sort();
        assert_eq!(got.files, 1502);
        assert_eq!(bad[0], ("many/gone.txt".into(), "It can't be read there".into()));
        assert_eq!(bad[1], ("many/shorter.txt".into(), "It changed while it was sent".into()));
        let sent = sent.join().unwrap().unwrap();
        assert_eq!((sent.files, sent.problems.len()), (1502, 2));
    });
    let has = b.has();
    (0..1500).for_each(|i| assert_eq!(has[&format!("many/{}/{i}.txt", i % 9)], content(i), "file {i}"));
    assert_eq!((has["many/just.bin"].len(), has["many/large.bin"].len()), (256 << 10, (256 << 10) + 1));
}

/// The same thing twice at the same time, even from the same friend, must not get mixed up.
#[test]
fn the_same_file_twice() {
    let (a, b) = friends();
    let data: Vec<u8> = (0..30_000_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let file = [a.file("big.bin", &data)];
    std::thread::scope(|s| {
        let sent = [0, 1].map(|_| s.spawn(|| a.send(&b, &file)));
        let numbers = [b.offer().number, b.offer().number];
        let b = &b;
        let got = numbers.map(|n| s.spawn(move || b.take(n)));
        got.into_iter().for_each(|g| assert_eq!(g.join().unwrap().unwrap().files, 1));
        sent.into_iter().for_each(|g| assert_eq!(g.join().unwrap().unwrap().files, 1));
    });
    let has = b.has();
    assert_eq!(has.len(), 2);
    assert!(has.values().all(|d| *d == data));
}

#[test]
fn either_side_can_stop() {
    let (a, b) = friends();
    let big = a.file("big.bin", &vec![7; 300_000_000]);
    for sender_stops in [true, false] {
        let (sending, taking) = (Arc::new(Progress::default()), Arc::new(Progress::default()));
        std::thread::scope(|s| {
            let sent = s.spawn(|| a.share.send(b.share.id(), &hub(a.dir.path()), std::slice::from_ref(&big), &sending));
            let number = b.offer().number;
            let (progress, share, dir) = (taking.clone(), &b.share, b.dir.path());
            let taken = s.spawn(move || share.receive(number, &hub(dir), &dir.join("in"), &progress));
            while taking.ticker.bytes.load(Relaxed) < 1_000_000 && !taken.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
            }
            if sender_stops { &sending } else { &taking }.ticker.stop.store(true, Relaxed);
            let (sent, taken) = (sent.join().unwrap().unwrap_err(), taken.join().unwrap().unwrap_err());
            let (own, other) = if sender_stops { (sent, taken) } else { (taken, sent) };
            assert!(yonder_core::fs::is_stopped(&own), "{own}");
            assert!(other.to_string().contains("stopped it"), "{other}");
        });
        assert!(b.has().is_empty(), "nothing is left: {:?}", b.has().keys());
    }
}

/// Yonder is closed there in the middle of it, and opened again.
#[test]
fn it_goes_on_where_it_was() {
    let (a, b) = friends();
    let data: Vec<u8> = (0..200_000_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let big = a.file("big.bin", &data);
    let sending = Arc::new(Progress::default());
    let (into, book) = (b.dir.path().join("in"), b.dir.path().join("sharing.json"));
    std::thread::scope(|s| {
        let sent = s.spawn(|| a.share.send(b.share.id(), &hub(a.dir.path()), std::slice::from_ref(&big), &sending));
        let number = b.offer().number;
        let taking = Arc::new(Progress::default());
        let (progress, share, dir, to) = (taking.clone(), &b.share, b.dir.path(), &into);
        let taken = s.spawn(move || share.receive(number, &hub(dir), to, &progress));
        while taking.ticker.bytes.load(Relaxed) < 60_000_000 {
            std::thread::sleep(Duration::from_millis(1));
        }
        b.share.close();
        let error = taken.join().unwrap().unwrap_err().to_string();
        assert!(error.contains("turned off"), "{error}");
        let here = std::fs::read_dir(&into).unwrap().next().unwrap().unwrap().path();
        let part = std::fs::metadata(here.join("parts/0")).unwrap().len();
        assert!(part >= 1_000_000, "{part}");
        let (tell, hears) = channel();
        let options = Options { book, relay: None, certificate: None, nearby: false, visible: false, mark: |_| {} };
        let again = Share::start(options, move |event| _ = tell.send(event)).unwrap();
        let number = loop {
            if let Event::Offer(offer) = hears.recv_timeout(Duration::from_secs(20)).unwrap() {
                break offer.number;
            }
        };
        let progress = Arc::new(Progress::default());
        let got = again.receive(number, &hub(b.dir.path()), &into, &progress).unwrap();
        // Only the rest was sent.
        assert!(sending.ticker.bytes.load(Relaxed) <= 200_000_000);
        assert_eq!(got.files, 1);
        assert_eq!(sent.join().unwrap().unwrap().files, 1);
    });
    assert!(b.has()["big.bin"] == data);
}
