//! Against a real server. `mise run test-ssh` starts one in a container. Without it, this does nothing.

use parking_lot::Mutex;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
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
        Options { config, reuse: true },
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
    let task = Task { action, items: items.to_vec(), into: Some(into.clone()) };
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
        let task = Task { action: Action::Copy, items: vec![from.clone()], into: Some(far("box", "~/r")) };
        run(&hub, &task, &Progress::default(), &|_| Some((choice, false)))
    };
    assert_eq!(go(Choice::Skip).skipped, 1);
    assert_eq!(docker("cat /home/ada/r/a"), "old\n");
    assert_eq!(go(Choice::KeepBoth).done.len(), 1);
    assert_eq!(docker("cat '/home/ada/r/a copy' /home/ada/r/a"), "newold\n");
    assert_eq!(go(Choice::Replace).done.len(), 1);
    assert_eq!(docker("cat /home/ada/r/a; ls -A /home/ada/r | wc -l"), "new2\n");
}

fn main() {
    if let Some(code) = askpass::run() {
        std::process::exit(code);
    }
    if std::env::var_os("YONDER_TEST_SSH").is_none() {
        println!("no test server, so nothing to do here (see packaging/test-ssh.sh)");
        return;
    }
    let tests: [(&str, fn()); 8] = [
        ("files_and_folders", files_and_folders),
        ("copies_both_ways", copies_both_ways),
        ("replacing_on_a_server", replacing_on_a_server),
        ("deleting_on_a_server", deleting_on_a_server),
        ("as_administrator", as_administrator),
        ("logging_in", logging_in),
        ("far_away", far_away),
        ("losing_the_connection", losing_the_connection),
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
