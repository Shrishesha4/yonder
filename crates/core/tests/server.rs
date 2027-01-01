//! Against a real server. `mise run test-ssh` starts one in a container. Without it, this does nothing.

mod tools;

use parking_lot::Mutex;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use yonder_core::ops::{Action, Choice, Clash, Outcome, Progress, SavedBack, Task, run, save_back};
use yonder_core::ssh::{Hub, Lane, Options, Question, QuestionKind, askpass};
use yonder_core::{Kind, Location, Source};
use zeroize::Zeroizing;

type Asked = Arc<Mutex<Vec<Question>>>;

/// A hub whose questions get these answers, in turn, and what was asked.
fn hub(answers: &[Option<&str>]) -> (Hub, Asked) {
    let asked = Asked::default();
    let answers = Mutex::new(answers.iter().rev().map(|a| a.map(str::to_string)).collect::<Vec<_>>());
    let log = asked.clone();
    let config = std::env::var_os("YONDER_TEST_SSH").map(PathBuf::from);
    let hub = Hub::new(
        Options { config, reuse: true, ..Default::default() },
        Arc::new(move |q| {
            log.lock().push(q);
            answers.lock().pop().expect("an unexpected question").map(Zeroizing::new)
        }),
    );
    (hub, asked)
}

fn docker(script: &str) -> String {
    let name = std::env::var("YONDER_TEST_CONTAINER").unwrap();
    let out = Command::new("docker").args(["exec", &name, "/bin/sh", "-c", script]).output().unwrap();
    assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn task(hub: &Hub, action: Action, items: &[Location], into: &Location) -> Outcome {
    let task = Task::new(action, items.to_vec(), Some(into.clone()));
    let out = run(hub, &task, &Progress::default(), &|c: &Clash| panic!("asked about {c:?}"));
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    out
}

fn far(host: &str, path: &str) -> Location {
    Location::new(Source::ssh(host), path)
}

fn files_and_folders() {
    let (hub, asked) = hub(&[]);
    let fs = hub.fs(&Source::ssh("box"), Lane::Browse).unwrap();
    assert!(asked.lock().is_empty());
    assert_eq!(fs.home(), Path::new("/home/ada"));
    let at = |n: &str| Path::new("/home/ada/work").join(n);
    fs.make_dir(&at("")).unwrap();
    assert_eq!(fs.make_dir(&at("")).unwrap_err().kind(), ErrorKind::AlreadyExists);

    // Names that would break anything that goes through a shell
    let names = ["plain", "with space", "it's $HOME `id` \"q\"", "new\nline", "日本 é", "-rf", "*"];
    for name in names {
        let mut file = fs.writer(&at(name), 0o640).unwrap();
        file.write(name.as_bytes()).unwrap();
        file.finish().unwrap();
    }
    assert_eq!(fs.writer(&at("plain"), 0o600).err().unwrap().kind(), ErrorKind::AlreadyExists);
    fs.make_link(Path::new("/etc"), &at("to-dir")).unwrap();
    fs.make_link(Path::new("missing"), &at("broken")).unwrap();
    let listing = fs.list(&at("")).unwrap();
    assert_eq!(listing.len(), names.len() + 2);
    for name in names {
        let e = listing.entries[listing.find(OsStr::new(name)).unwrap()];
        assert_eq!((e.kind, e.size, e.mode), (Kind::File, name.len() as u64, 0o640));
        assert_eq!(fs.read_range(&at(name), 0, 1000).unwrap(), name.as_bytes());
        assert_eq!(fs.owner(e.uid, e.gid), ("ada".into(), "ada".into()));
    }
    let link = |n: &str| listing.entries[listing.find(OsStr::new(n)).unwrap()];
    assert!(link("to-dir").is_dir() && link("to-dir").is_link() && !link("broken").is_dir());

    fs.set_mode(&at("plain"), 0o600).unwrap();
    fs.set_modified(&at("plain"), 1_000_000_000).unwrap();
    let meta = fs.stat(&at("plain"), true).unwrap();
    assert_eq!((meta.mode, meta.modified), (0o600, 1_000_000_000));

    assert_eq!(fs.rename(&at("plain"), &at("*"), false).unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs.read_range(&at("*"), 0, 10).unwrap(), b"*");
    fs.rename(&at("plain"), &at("*"), true).unwrap();
    assert_eq!(fs.read_range(&at("*"), 0, 10).unwrap(), b"plain");

    assert_eq!(fs.stat(&at("nope"), true).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(fs.list(Path::new("/root")).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(fs.read_range(&at("with space"), 5, 3).unwrap(), b"spa");
    assert_eq!(fs.read_range(&at("with space"), 500, 3).unwrap(), b"");
    assert!(!fs.read_range(Path::new("/proc/version"), 0, 100).unwrap().is_empty());
    let space = fs.space(&at("")).unwrap();
    assert!(space.total > space.free && space.free > 0);
    assert!(fs.latency().unwrap() > Duration::ZERO);
}

fn copies_both_ways() {
    let (hub, _) = hub(&[]);
    let room = tempfile::tempdir().unwrap();
    let here = Location::local(room.path().canonicalize().unwrap());
    let data = noise(40_000_000);
    std::fs::create_dir_all(here.path.join("up/sub/empty")).unwrap();
    std::fs::write(here.path.join("up/big"), &data).unwrap();
    std::fs::write(here.path.join("up/none"), "").unwrap();
    for i in 0..300 {
        std::fs::write(here.path.join(format!("up/sub/{i}")), format!("file {i}")).unwrap();
    }
    std::os::unix::fs::symlink("big", here.path.join("up/link")).unwrap();
    let up = here.join(OsStr::new("up"));
    let start = Instant::now();
    task(&hub, Action::Copy, std::slice::from_ref(&up), &far("box", "~"));
    println!("  40 MB and 300 small files up: {:?}", start.elapsed());

    // On the server itself, to another folder and next to itself
    docker("mkdir /home/ada/other && chown ada: /home/ada/other");
    task(&hub, Action::Copy, &[far("box", "/home/ada/up")], &far("box", "~/other"));
    task(&hub, Action::Copy, &[far("box", "/home/ada/up/big")], &far("box", "/home/ada/up"));
    let sums = docker("cd /home/ada && sha256sum up/big 'up/big copy' other/up/big | cut -d' ' -f1 | sort -u | wc -l");
    assert_eq!(sums.trim(), "1");
    assert_eq!(docker("ls /home/ada/other/up/sub | wc -l").trim(), "301");
    assert_eq!(docker("readlink /home/ada/other/up/link").trim(), "big");

    std::fs::create_dir(here.path.join("down")).unwrap();
    let start = Instant::now();
    task(&hub, Action::Move, &[far("box", "/home/ada/other/up")], &here.join(OsStr::new("down")));
    println!("  and down again, as a move: {:?}", start.elapsed());
    assert!(std::fs::read(here.path.join("down/up/big")).unwrap() == data);
    assert_eq!(std::fs::read_to_string(here.path.join("down/up/sub/123")).unwrap(), "file 123");
    assert_eq!(docker("ls -A /home/ada/other").trim(), "");
    let time = |p: &str| std::fs::metadata(here.path.join(p)).unwrap().modified().unwrap();
    let apart = time("up/big").duration_since(time("down/up/big")).unwrap_or_default();
    assert!(apart < Duration::from_secs(1));

    // From one server to another
    task(&hub, Action::Copy, &[far("box", "/home/ada/up/sub")], &far("bob", "/home/bob"));
    assert_eq!(docker("cat /home/bob/sub/7; stat -c %U /home/bob/sub/7"), "file 7bob\n");
    assert_eq!(docker("find / -xdev -name '.yonder-*' 2>/dev/null | wc -l").trim(), "0");
}

fn deleting_on_a_server() {
    let (hub, _) = hub(&[]);
    docker(
        "cd /home/ada && mkdir -p keep gone/a/b/c && echo p > keep/precious && ln -s /home/ada/keep gone/a/link \
         && for i in $(seq 200); do echo $i > gone/a/b/$i; done && chown -R ada: keep gone",
    );
    let out = task(&hub, Action::Delete, &[far("box", "/home/ada/gone")], &far("box", "~"));
    assert_eq!(out.done.len(), 1);
    assert_eq!(docker("ls -d /home/ada/gone 2>/dev/null; cat /home/ada/keep/precious"), "p\n");
}

fn as_administrator() {
    let root = |host: &str| Source::ssh(host).with_root(true);
    // Wrong first, then right
    let (one, asked) = hub(&[Some("wrong"), Some("right password")]);
    let fs = one.fs(&root("box"), Lane::Browse).unwrap();
    assert!(!fs.read_range(Path::new("/etc/shadow"), 0, 100).unwrap().is_empty());
    let kinds: Vec<_> = asked.lock().iter().map(|q| (q.kind, q.text.contains("again"))).collect();
    assert_eq!(kinds, [(QuestionKind::Sudo, false), (QuestionKind::Sudo, true)]);
    assert!(one.fs(&Source::ssh("box"), Lane::Browse).unwrap().read_range(Path::new("/etc/shadow"), 0, 9).is_err());
    // It asks once, not for every use.
    one.fs(&root("box"), Lane::Transfer).unwrap();
    assert_eq!(asked.lock().len(), 2);

    // Bytes must pass through sudo unchanged, both ways.
    let room = tempfile::tempdir().unwrap();
    let here = Location::local(room.path().canonicalize().unwrap());
    let data = noise(5_000_000);
    std::fs::write(here.path.join("blob"), &data).unwrap();
    let there = Location::new(root("box"), "/opt");
    task(&one, Action::Copy, &[here.join(OsStr::new("blob"))], &there);
    assert_eq!(docker("stat -c '%U %s' /opt/blob").trim(), "root 5000000");
    assert!(fs.read_range(Path::new("/opt/blob"), 0, 6_000_000).unwrap() == data);

    // Editing someone else's file leaves it theirs.
    docker("echo a longer text that was there > /opt/theirs && chown bob:ada /opt/theirs && chmod 640 /opt/theirs");
    let (copy, theirs) = (here.path.join("edited"), Path::new("/opt/theirs"));
    std::fs::write(&copy, "short").unwrap();
    let seen = fs.stat(theirs, true).unwrap();
    assert!(matches!(save_back(&copy, &*fs, theirs, Some(&seen)).unwrap(), SavedBack::Saved(m) if m.size == 5));
    assert_eq!(docker("stat -c '%U %G %a' /opt/theirs; cat /opt/theirs"), "bob ada 640\nshort");
    assert!(matches!(save_back(&copy, &*fs, theirs, Some(&seen)).unwrap(), SavedBack::Changed(_)));

    // What the usual user may not do is finished as administrator, and only that.
    let (two, asked) = hub(&[Some("right password")]);
    docker(
        "mkdir -p /home/ada/mix/shut && echo old > /home/ada/mix/shut/old && chown -R ada: /home/ada/mix && chown -R root: /home/ada/mix/shut",
    );
    std::fs::create_dir_all(here.path.join("mix/shut")).unwrap();
    std::fs::write(here.path.join("mix/open"), "open").unwrap();
    std::fs::write(here.path.join("mix/shut/new"), "new").unwrap();
    let copy = Task::new(Action::Copy, vec![here.join(OsStr::new("mix"))], Some(far("box", "/home/ada")));
    let progress = Progress::default();
    let out = run(&two, &copy, &progress, &|_| Some((Choice::Replace, false)));
    assert_eq!(out.refused.iter().collect::<Vec<_>>(), [&Source::ssh("box")], "{:?}", out.problems);
    let more = copy.as_admin(&out, &progress).unwrap();
    assert!(more.items[0].source == Source::LOCAL && more.into.as_ref().unwrap().source == root("box"));
    let out = run(&two, &more, &Progress::default(), &|_| panic!("asked again"));
    assert!(out.problems.is_empty() && out.done.len() == 1 && asked.lock().len() == 1, "{:?}", out.problems);
    let owners = docker("cd /home/ada/mix && stat -c '%n %U' open shut/new shut/old");
    assert_eq!(owners, "open ada\nshut/new root\nshut/old root\n", "what had arrived isn't copied again");
    // Moved away from there: the copy is complete, but the original can't be removed.
    let away = Task::new(Action::Move, vec![far("box", "/home/ada/mix/shut/old")], Some(here.clone()));
    let progress = Progress::default();
    let out = run(&two, &away, &progress, &|_| panic!("asked"));
    assert!(out.done.is_empty() && here.path.join("old").exists());
    let out = run(&two, &away.as_admin(&out, &progress).unwrap(), &Progress::default(), &|_| panic!("asked"));
    assert!(out.problems.is_empty() && out.done.len() == 1, "{:?}", out.problems);
    assert_eq!(docker("ls /home/ada/mix/shut"), "new\n");
    // Who can't sign in for it gets a plain answer, and no copy that waits to go on.
    let (no, _) = hub(&[None]);
    let shadow = Task::new(Action::Copy, vec![far("box", "/etc/shadow")], Some(here.clone()));
    let progress = Progress::default();
    let out = run(&no, &shadow, &progress, &|_| panic!("asked"));
    let out = run(&no, &shadow.as_admin(&out, &progress).unwrap(), &Progress::default(), &|_| panic!("asked"));
    assert!(out.unfinished.is_none() && out.problems[0].1.contains("cancelled"), "{:?}", out.problems);

    let (without, asked) = hub(&[]);
    assert!(without.fs(&root("bob"), Lane::Browse).unwrap().list(Path::new("/root")).is_ok());
    assert!(asked.lock().is_empty(), "no password is needed there, so none is asked for");

    let (cancelled, _) = hub(&[None]);
    let error = cancelled.fs(&root("box"), Lane::Browse).err().unwrap();
    assert!(error.to_string().contains("cancelled"), "{error}");
    let (refused, _) = hub(&[Some("x"), Some("x"), Some("x")]);
    let error = refused.fs(&root("eve"), Lane::Browse).err().unwrap();
    assert!(error.to_string().contains("may not use sudo"), "{error}");
}

fn logging_in() {
    let (password, asked) = hub(&[Some("right password")]);
    password.fs(&Source::ssh("by-password"), Lane::Browse).unwrap();
    {
        let asked = asked.lock();
        assert_eq!((asked[0].kind, asked[0].place.as_str()), (QuestionKind::Secret, "by-password"));
        assert!(asked[0].text.contains("password"), "{:?}", asked[0].text);
    }
    // Copies share the open connection, so the password isn't asked for again.
    password.fs(&Source::ssh("by-password"), Lane::Transfer).unwrap();
    assert_eq!(asked.lock().len(), 1);

    let (no, _) = hub(&[Some("no")]);
    let error = no.fs(&Source::ssh("stranger"), Lane::Browse).err().unwrap();
    assert!(error.to_string().contains("wasn't trusted"), "{error}");
    let (yes, asked) = hub(&[Some("yes")]);
    yes.fs(&Source::ssh("stranger"), Lane::Browse).unwrap();
    assert_eq!(asked.lock()[0].kind, QuestionKind::Confirm);
    assert!(asked.lock()[0].text.contains("fingerprint"));

    let (none, _) = hub(&[]);
    let error = none.fs(&Source::ssh("nowhere"), Lane::Browse).err().unwrap();
    assert!(error.to_string().contains("no SSH there"), "{error}");
}

/// The case that decides whether this is pleasant to use: a server 50 ms away.
fn far_away() {
    docker(
        "mkdir -p /home/ada/many && cd /home/ada/many && seq -f 'file-%g.txt' 10000 | xargs touch && chown -R ada: .",
    );
    docker("mkdir -p /home/ada/few && cd /home/ada/few && for i in $(seq 200); do echo $i > $i; done; chown -R ada: .");
    docker("tc qdisc add dev eth0 root netem delay 50ms");
    let (hub, _) = hub(&[]);
    let fs = hub.fs(&Source::ssh("box"), Lane::Browse).unwrap();
    let time = |what: &str, most: u64, work: &mut dyn FnMut()| {
        let start = Instant::now();
        work();
        println!("  50 ms away, {what}: {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_millis(most), "{what} took {:?}", start.elapsed());
    };
    time("listing 10,000 files", 1500, &mut || assert_eq!(fs.list(Path::new("/home/ada/many")).unwrap().len(), 10_000));
    let room = tempfile::tempdir().unwrap();
    let here = Location::local(room.path().canonicalize().unwrap());
    time("copying 200 small files", 8000, &mut || {
        task(&hub, Action::Copy, &[far("box", "/home/ada/few")], &here);
    });
    let mut read = 0;
    time("reading 40 MB", 6000, &mut || {
        let mut reader = fs.reader(Path::new("/home/ada/up/big")).unwrap();
        let mut buffer = vec![0; 1 << 20];
        loop {
            match reader.read(&mut buffer).unwrap() {
                0 => break,
                n => read += n,
            }
        }
    });
    assert_eq!(read, 40_000_000);
    time("deleting 10,000 files", 5_000, &mut || {
        task(&hub, Action::Delete, &[far("box", "/home/ada/many")], &here);
    });
    docker("tc qdisc del dev eth0 root");
}

fn losing_the_connection() {
    let (hub, _) = hub(&[]);
    let source = Source::ssh("box");
    let fs = hub.fs(&source, Lane::Browse).unwrap();
    // The brackets keep it from finding itself.
    docker("pkill -f '[s]shd-session: ada' || pkill -f '[s]shd: ada'");
    let error = (0..50).find_map(|_| {
        std::thread::sleep(Duration::from_millis(50));
        fs.stat(Path::new("/"), true).err()
    });
    assert_eq!(error.unwrap().kind(), ErrorKind::ConnectionAborted);
    assert!(fs.lost().is_some() && !hub.is_open(&source));
    // The next use connects again.
    assert!(hub.fs(&source, Lane::Browse).unwrap().stat(Path::new("/"), true).is_ok());
}

fn replacing_on_a_server() {
    let (hub, _) = hub(&[]);
    docker("cd /home/ada && mkdir r && echo old > r/a && chown -R ada: r");
    let room = tempfile::tempdir().unwrap();
    std::fs::write(room.path().join("a"), "new").unwrap();
    let from = Location::local(room.path().canonicalize().unwrap().join("a"));
    let go = |choice| {
        let task = Task::new(Action::Copy, vec![from.clone()], Some(far("box", "~/r")));
        run(&hub, &task, &Progress::default(), &|_| Some((choice, false)))
    };
    assert_eq!(go(Choice::Skip).skipped, 1);
    assert_eq!(docker("cat /home/ada/r/a"), "old\n");
    assert_eq!(go(Choice::KeepBoth).done.len(), 1);
    assert_eq!(docker("cat '/home/ada/r/a copy' /home/ada/r/a"), "newold\n");
    assert_eq!(go(Choice::Replace).done.len(), 1);
    assert_eq!(docker("cat /home/ada/r/a; ls -A /home/ada/r | wc -l"), "new2\n");
}

fn cut() {
    docker("pkill -f '[s]shd-session: ada' || pkill -f '[s]shd: ada'");
}

/// Bytes that went through the server's network, both ways
fn traffic() -> u64 {
    docker("cat /sys/class/net/eth0/statistics/rx_bytes /sys/class/net/eth0/statistics/tx_bytes")
        .lines()
        .map(|l| l.parse::<u64>().unwrap())
        .sum()
}

fn going_on_after_a_break() {
    const SIZE: usize = 60_000_000;
    let (hub, _) = hub(&[]);
    let hub = &hub;
    let room = tempfile::tempdir().unwrap();
    let room = room.path().canonicalize().unwrap();
    std::fs::create_dir(room.join("tree")).unwrap();
    std::fs::write(room.join("tree/large"), noise(SIZE)).unwrap();
    for i in 0..300 {
        std::fs::write(room.join(format!("tree/{i}")), format!("{i}")).unwrap();
    }
    docker(
        "rm -rf /home/ada/back; mkdir /home/ada/back; chown ada: /home/ada/back; tc qdisc add dev eth0 root netem delay 5ms",
    );
    let never = |c: &Clash| -> Option<(Choice, bool)> { panic!("asked about {c:?}") };
    let up = Task::new(Action::Copy, vec![Location::local(room.join("tree"))], Some(far("box", "/home/ada/back")));
    let down =
        Task::new(Action::Copy, vec![far("box", "/home/ada/back/tree")], Some(Location::local(room.join("down"))));
    std::fs::create_dir(room.join("down")).unwrap();
    for (what, task) in [("up", up), ("down", down)] {
        let progress = Progress::default();
        let (before, start) = (traffic(), Instant::now());
        let out = std::thread::scope(|s| {
            let work = s.spawn(|| run(hub, &task, &progress, &never));
            while progress.ticker.bytes.load(Relaxed) < SIZE as u64 / 2 {
                assert!(!work.is_finished(), "{what}: finished too early");
                std::thread::yield_now();
            }
            cut();
            work.join().unwrap()
        });
        println!("  {what}: {:?}, {} MB sent for 60 MB", start.elapsed(), (traffic() - before) / 1_000_000);
        assert!(out.problems.is_empty() && out.unfinished.is_none(), "{:?}", out.problems);
        assert_eq!((out.done.len(), out.skipped), (1, 0));
        assert!(traffic() - before < SIZE as u64 * 8 / 5, "the large file went on where it stopped");
        assert_eq!(progress.ticker.bytes.load(Relaxed), progress.total_bytes.load(Relaxed));
        assert_eq!(progress.files.load(Relaxed), 301);
        assert!(progress.parts.lock().is_empty());
    }
    assert!(std::fs::read(room.join("down/tree/large")).unwrap() == noise(SIZE), "every byte is right");
    assert_eq!(std::fs::read_dir(room.join("down/tree")).unwrap().count(), 301);
    assert_eq!(docker("ls -A /home/ada/back/tree | wc -l"), "301\n");

    // Whoever doesn't want to wait can go on later, even after a restart.
    docker("rm -rf /home/ada/back/tree");
    let task = Task::new(Action::Copy, vec![Location::local(room.join("tree"))], Some(far("box", "/home/ada/back")));
    let stop_it = || {
        let progress = Progress::default();
        std::thread::scope(|s| {
            let work = s.spawn(|| run(hub, &task, &progress, &never));
            while progress.ticker.bytes.load(Relaxed) < SIZE as u64 / 2 {
                std::thread::yield_now();
            }
            docker("tc qdisc change dev eth0 root netem delay 5ms loss 100%");
            cut();
            while !progress.note.lock().as_ref().is_some_and(|n| n.contains("Trying again")) {
                assert!(!work.is_finished());
                std::thread::yield_now();
            }
            progress.ticker.stop.store(true, Relaxed);
            let out = work.join().unwrap();
            docker("tc qdisc change dev eth0 root netem delay 5ms");
            assert!(out.done.is_empty() && out.stopped);
            out.unfinished.unwrap()
        })
    };
    let unfinished = stop_it();
    assert!(!unfinished.parts.is_empty() && unfinished.targets.len() == 1);
    assert!(docker("ls -A /home/ada/back/tree").contains(".part"));
    let text = serde_json::to_string(&unfinished).unwrap();
    let before = traffic();
    let out = run(hub, &Task::again(serde_json::from_str(&text).unwrap()), &Progress::default(), &never);
    assert!(out.problems.is_empty() && out.unfinished.is_none() && out.done.len() == 1, "{:?}", out.problems);
    assert!(traffic() - before < SIZE as u64 * 4 / 5);
    assert_eq!(docker("ls -A /home/ada/back/tree | wc -l"), "301\n");
    let sum = docker("sha256sum < /home/ada/back/tree/large");
    let here = Command::new("shasum").args(["-a", "256"]).arg(room.join("tree/large")).output().unwrap();
    assert_eq!(sum[..64], String::from_utf8_lossy(&here.stdout)[..64]);

    // Or let go of it, which leaves no incomplete files.
    docker("rm -rf /home/ada/back/tree");
    let unfinished = stop_it();
    yonder_core::ops::forget(hub, &unfinished).unwrap();
    assert!(!docker("ls -A /home/ada/back/tree").contains(".part"));
    docker("tc qdisc del dev eth0 root; rm -rf /home/ada/back");
}

fn read_only_servers() {
    let (hub, _) = hub(&[]);
    docker("cd /home/ada && mkdir -p locked && echo safe > locked/a && chown -R ada: locked");
    let source = Source::ssh("box");
    hub.locks.set([source.clone()]);
    let room = tempfile::tempdir().unwrap();
    let here = Location::local(room.path().canonicalize().unwrap());
    std::fs::write(here.path.join("b"), "b").unwrap();
    let never = |_: &Clash| panic!("asked");
    let refused = |task: Task| {
        let out = run(&hub, &task, &Progress::default(), &never);
        assert!(out.problems[0].1.contains("read-only") && out.done.is_empty(), "{:?}", out.problems);
    };
    let (a, dir) = (far("box", "/home/ada/locked/a"), far("box", "/home/ada/locked"));
    refused(Task::new(Action::Delete, vec![a.clone()], None));
    refused(Task::new(Action::Move, vec![a.clone()], Some(here.clone())));
    refused(Task::new(Action::Copy, vec![Location::local(here.path.join("b"))], Some(dir.clone())));
    // As administrator too
    let root = |l: &Location| Location::new(l.source.with_root(true), &l.path);
    refused(Task::new(Action::Delete, vec![root(&a)], None));
    let fs = hub.fs(&source, Lane::Browse).unwrap();
    assert!(fs.make_dir(Path::new("/home/ada/locked/x")).is_err() && fs.set_mode(&a.path, 0o777).is_err());
    // Copying from there is fine.
    task(&hub, Action::Copy, &[a], &here);
    assert_eq!(docker("cat /home/ada/locked/a; ls /home/ada/locked"), "safe\na\n");
}

fn scripts_on_a_server() {
    let (hub, asked) = hub(&[]);
    // Whatever the login shell is, and whatever the text holds.
    docker("chsh -s /bin/dash eve; printf 'echo noise from a profile >&2\\n' >> /home/eve/.profile");
    for host in ["box", "eve"] {
        let odd = "it's $HOME `id` \"q\" \\ %s\nnew";
        let script = format!("printf '%s|' {} \"$(pwd)\"", yonder_core::ssh::quote(odd));
        let text = hub.script(&Source::ssh(host), &script).unwrap().text().unwrap();
        assert!(text.starts_with(&format!("{odd}|/home/")), "{text}");
    }
    let e = hub.script(&Source::ssh("box"), "cat /none").unwrap().text().unwrap_err();
    assert!(e.to_string().contains("No such file"), "{e}");
    assert!(asked.lock().is_empty());
    assert!(hub.script(&Source::ssh("box").with_root(true), "id").is_err());
    // Letting go of it ends it there too.
    let mut running = hub.script(&Source::ssh("box"), "echo ready; sleep 4321 | cat").unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut running, &mut line).unwrap();
    assert_eq!(docker("pgrep -fc '^sleep 4321'"), "1\n");
    drop(running);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(docker("pgrep -fc '^sleep 4321' || true"), "0\n");
}

fn tools_on_a_server() {
    let (hub, _) = hub(&[]);
    let hub = Arc::new(hub);
    tools::tools(&hub, &Source::ssh("box"), Path::new("/home/ada/tools here"));
    // As administrator, no script can run, so everything passes through here.
    let (hub, _) = self::hub(&[]);
    tools::tools(&Arc::new(hub), &Source::ssh("bob").with_root(true), Path::new("/root/tools here"));

    // Git, asked on the server
    let (hub, _) = self::hub(&[]);
    docker(
        "mkdir -p '/home/ada/a repo/src' && cd '/home/ada/a repo' && git init -q -b main && echo 1 > src/a && echo 1 > b \
         && echo target > .gitignore && git add . && git -c user.name=A -c user.email=a@example.com commit -qm 1 \
         && echo 2 > src/a && echo 1 > new && mkdir target && echo 1 > target/x \
         && git config filter.x.clean 'touch /tmp/ran; cat' && echo '* filter=x' > .git/info/attributes \
         && git config core.fsmonitor 'touch /tmp/ran' && rm -f /tmp/ran && chown -R ada: .",
    );
    let status = yonder_core::git::status(&hub, &far("box", "/home/ada/a repo")).unwrap().unwrap();
    let mark = |n: &str| status.mark(OsStr::new(n)).map(|m| m.label());
    assert_eq!((&*status.branch, mark("src"), mark("b")), ("main", Some("changed"), None));
    assert_eq!((mark("new"), mark("target")), (Some("new"), Some("ignored")));
    assert_eq!(docker("ls /tmp/ran 2>/dev/null | wc -l"), "0\n", "nothing from the folder ran");
    assert!(yonder_core::git::status(&hub, &far("box", "/etc")).unwrap().is_none());
    docker("rm -rf '/home/ada/a repo'");
}

fn how_a_server_is_doing() {
    use yonder_core::health::{self, Containers, Knock, Running, Wanted};
    // There is no Docker in the container, so this stands in for it.
    docker(
        r#"cat > /usr/local/bin/docker <<'END'
#!/bin/sh
case "$1" in
ps) printf 'lamp-db\tpostgres:18\tUp 3 days (healthy)\t127.0.0.1:5432->5432/tcp\tlamp\n'
    printf 'tides\ttides:2\tExited (0) 2 hours ago\t\t\n' ;;
stats) printf 'lamp-db\t12.50%%\t64MiB / 2GiB\n' ;;
logs) echo "ready to light up"; sleep 30 ;;
esac
END
chmod +x /usr/local/bin/docker"#,
    );
    let (hub, asked) = hub(&[]);
    let hub = Arc::new(hub);
    let source = Source::ssh("box");
    let wanted = Wanted { containers: true, use_of_containers: true };
    let mut watching = health::watch(&hub, &source, wanted).unwrap();
    watching.report().unwrap();
    // The second report knows how much was done since the first one.
    let health = watching.report().unwrap();
    assert!(health.system.starts_with("Debian") && health.cores > 0 && health.cpu.is_some(), "{health:?}");
    assert!(health.memory.is_some_and(|m| m.used > 0 && m.used < m.total), "{health:?}");
    assert!(
        health.disks.iter().any(|d| d.at == "/") && health.processes.iter().any(|p| p.name == "sshd"),
        "{health:?}"
    );
    let Containers::All(all) = &health.containers else { panic!("{health:?}") };
    assert_eq!(
        (all[0].name.as_str(), all[0].running, all[0].project.as_deref()),
        ("lamp-db", Running::Yes, Some("lamp"))
    );
    assert_eq!((all[0].cpu, all[0].memory), (Some(0.125), Some(64 << 20)));
    assert_eq!((all[1].running, all[1].project.as_deref()), (Running::No, None));
    let goes_on = || docker("pgrep -xc sleep || true") != "0\n";
    assert!(goes_on());
    drop(watching);
    std::thread::sleep(Duration::from_millis(700));
    assert!(!goes_on(), "nothing goes on there once nobody looks");
    let mut log = hub.script(&source, &health::log_of("lamp-db").unwrap()).unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut log, &mut line).unwrap();
    assert_eq!(line, "ready to light up\n");
    // Knocking doesn't sign in.
    let (address, port) = health::way_to(&hub, "box").unwrap().unwrap();
    assert!(matches!(health::knock(&address, port, true), Knock::Answers(_)));
    assert!(matches!(health::knock("127.0.0.1", 1, true), Knock::Silent));
    assert!(asked.lock().is_empty());
    docker("rm /usr/local/bin/docker");

    // One password is enough for that and for the files.
    let (hub, asked) = self::hub(&[Some("right password")]);
    let source = Source::ssh("by-password");
    let watching = health::watch(&hub, &source, Wanted::default()).unwrap();
    let fs = hub.fs(&source, Lane::Browse).unwrap();
    drop(watching);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(fs.list(Path::new("/etc")).is_ok() && asked.lock().len() == 1);

    // A script that opened the connection leaves it to others.
    let (hub, _) = self::hub(&[]);
    let mut first = hub.script(&Source::ssh("box"), "echo ready; sleep 60").unwrap();
    std::io::BufRead::read_line(&mut first, &mut String::new()).unwrap();
    let fs = hub.fs(&Source::ssh("box"), Lane::Browse).unwrap();
    drop(first);
    std::thread::sleep(Duration::from_millis(1800));
    assert!(fs.list(Path::new("/etc")).is_ok());
}

fn turned_off() {
    let (hub, _) = hub(&[]);
    let (there, off) = (Source::ssh("box"), Source::ssh("bob"));
    hub.off.set([off.clone()]);
    for source in [off.clone(), off.with_root(true)] {
        let e = hub.fs(&source, Lane::Browse).map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::ConnectionRefused);
        assert!(hub.script(&source, "id").is_err());
    }
    assert!(hub.fs(&there, Lane::Browse).is_ok());
}

fn main() {
    if let Some(code) = askpass::run() {
        std::process::exit(code);
    }
    if std::env::var_os("YONDER_TEST_SSH").is_none() {
        println!("no test server, so nothing to do here (see packaging/test-ssh.sh)");
        return;
    }
    let tests: [(&str, fn()); 14] = [
        ("files_and_folders", files_and_folders),
        ("copies_both_ways", copies_both_ways),
        ("replacing_on_a_server", replacing_on_a_server),
        ("deleting_on_a_server", deleting_on_a_server),
        ("as_administrator", as_administrator),
        ("logging_in", logging_in),
        ("far_away", far_away),
        ("losing_the_connection", losing_the_connection),
        ("read_only_servers", read_only_servers),
        ("scripts_on_a_server", scripts_on_a_server),
        ("tools_on_a_server", tools_on_a_server),
        ("how_a_server_is_doing", how_a_server_is_doing),
        ("turned_off", turned_off),
        ("going_on_after_a_break", going_on_after_a_break),
    ];
    let only = std::env::args().nth(1).filter(|a| !a.starts_with('-'));
    for (name, test) in tests {
        if only.as_ref().is_none_or(|o| name.contains(o.as_str())) {
            println!("{name}");
            test();
        }
    }
    println!("all good");
}
