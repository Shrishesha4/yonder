//! Containers and storage. `mise run test-places` starts throwaway ones. Without them, this does nothing.

mod tools;

use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use yonder_core::config::Storage;
use yonder_core::fs::Fs;
use yonder_core::ops::{Action, Choice, Clash, Outcome, Progress, Task, run};
use yonder_core::ssh::{Hub, Lane, Options};
use yonder_core::{Kind, Location, Source};

fn hub(storages: Vec<Storage>) -> Arc<Hub> {
    Arc::new(Hub::new(Options { config: None, reuse: false, storages }, Arc::new(|q| panic!("asked {q:?}"))))
}

fn docker(name: &str, script: &str) -> String {
    let out = Command::new("docker").args(["exec", name, "/bin/sh", "-c", script]).output().unwrap();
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

fn never(c: &Clash) -> Option<(Choice, bool)> {
    panic!("asked about {c:?}")
}

fn task(hub: &Hub, action: Action, items: &[Location], into: &Location) -> Outcome {
    let out = run(hub, &Task::new(action, items.to_vec(), Some(into.clone())), &Progress::default(), &never);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    out
}

const NAMES: [&str; 8] = ["plain", "with space", "it's $HOME `id` \"q\"", "日本 é", "-rf", "*", "100%", "a+b&c=d?#"];

fn write(fs: &dyn Fs, path: &Path, data: &[u8]) {
    let mut file = fs.writer(path, 0o640).unwrap();
    file.write(data).unwrap();
    file.finish().unwrap();
}

/// What has to work the same everywhere
fn the_usual(hub: &Hub, source: &Source, work: &Path) {
    let fs = hub.fs(source, Lane::Browse).unwrap();
    let at = |n: &str| work.join(n);
    fs.make_dir(work).unwrap();
    assert_eq!(fs.make_dir(work).unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs.list(work).unwrap().len(), 0);
    for name in NAMES {
        write(&*fs, &at(name), name.as_bytes());
    }
    assert_eq!(fs.writer(&at("plain"), 0o600).err().unwrap().kind(), ErrorKind::AlreadyExists);
    let listing = fs.list(work).unwrap();
    assert_eq!(listing.len(), NAMES.len());
    for name in NAMES {
        let e = listing.entries[listing.find(OsStr::new(name)).unwrap_or_else(|| panic!("no {name}"))];
        assert_eq!((e.kind, e.size), (Kind::File, name.len() as u64), "{name}");
        assert_eq!(fs.read_range(&at(name), 0, 1000).unwrap(), name.as_bytes());
        assert_eq!(fs.stat(&at(name), true).unwrap().size, name.len() as u64);
    }
    assert_eq!(fs.read_range(&at("plain"), 2, 2).unwrap(), b"ai");
    assert_eq!(fs.read_range(&at("plain"), 99, 2).unwrap(), b"");
    assert_eq!(fs.stat(&at("none"), true).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(fs.list(&at("none")).err().unwrap().kind(), ErrorKind::NotFound);
    assert_eq!(fs.read_range(&at("none"), 0, 5).unwrap_err().kind(), ErrorKind::NotFound);
    assert!(fs.reader(&at("none")).and_then(|mut r| r.read(&mut [0; 9])).is_err());

    // New names
    fs.rename(&at("plain"), &at("new name"), false).unwrap();
    assert_eq!(fs.rename(&at("*"), &at("new name"), false).unwrap_err().kind(), ErrorKind::AlreadyExists);
    fs.rename(&at("*"), &at("new name"), true).unwrap();
    assert_eq!(fs.read_range(&at("new name"), 0, 9).unwrap(), b"*");
    let mut again = fs.overwrite(&at("new name")).unwrap();
    again.write(b"saved again").unwrap();
    again.finish().unwrap();
    assert_eq!(fs.read_range(&at("new name"), 0, 99).unwrap(), b"saved again");
    fs.make_dir(&at("dir")).unwrap();
    fs.make_dir(&at("dir/in it")).unwrap();
    write(&*fs, &at("dir/in it/deep"), b"deep");
    fs.rename(&at("dir"), &at("moved"), false).unwrap();
    assert_eq!(fs.read_range(&at("moved/in it/deep"), 0, 9).unwrap(), b"deep");
    assert_eq!(fs.stat(&at("dir"), true).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(fs.remove_dir(&at("moved")).unwrap_err().kind(), ErrorKind::DirectoryNotEmpty);

    // A tree there and back
    let room = tempfile::tempdir().unwrap();
    let room = room.path().canonicalize().unwrap();
    let tree = room.join("tree");
    std::fs::create_dir_all(tree.join("a/b")).unwrap();
    std::fs::create_dir_all(room.join("back")).unwrap();
    let big = noise(37_000_001);
    std::fs::write(tree.join("big"), &big).unwrap();
    std::fs::write(tree.join("empty"), "").unwrap();
    std::fs::write(tree.join("a/b/small ü"), "small").unwrap();
    let there = Location::new(source.clone(), work);
    let start = Instant::now();
    task(hub, Action::Copy, &[Location::local(&tree)], &there);
    println!("  37 MB there: {:?}", start.elapsed());
    let start = Instant::now();
    task(hub, Action::Copy, &[Location::new(source.clone(), at("tree"))], &Location::local(room.join("back")));
    println!("  and back: {:?}", start.elapsed());
    assert!(std::fs::read(room.join("back/tree/big")).unwrap() == big);
    assert_eq!(std::fs::read(room.join("back/tree/a/b/small ü")).unwrap(), b"small");
    assert_eq!(std::fs::metadata(room.join("back/tree/empty")).unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(room.join("back/tree")).unwrap().count(), 3, "no parts are left");
    // Within the same place
    task(hub, Action::Copy, &[Location::new(source.clone(), at("tree"))], &Location::new(source.clone(), at("moved")));
    assert_eq!(fs.stat(&at("moved/tree/big"), true).unwrap().size, big.len() as u64);
    assert_eq!(fs.read_range(&at("moved/tree/big"), 36_999_991, 100).unwrap(), &big[36_999_991..]);
    task(hub, Action::Move, &[Location::new(source.clone(), at("moved/tree/a"))], &there);
    assert_eq!(fs.read_range(&at("a/b/small ü"), 0, 9).unwrap(), b"small");
    // Replacing asks, and does it
    let small = Location::local(tree.join("a/b/small ü"));
    std::fs::write(&small.path, "newer").unwrap();
    let again = Task::new(Action::Copy, vec![small], Some(Location::new(source.clone(), at("a/b"))));
    let out = run(hub, &again, &Progress::default(), &|_| Some((Choice::Replace, false)));
    assert!(out.problems.is_empty() && out.mixed == 1, "{:?}", out.problems);
    assert_eq!(fs.read_range(&at("a/b/small ü"), 0, 9).unwrap(), b"newer");

    // Read-only
    hub.locks.set([source.clone()]);
    let out = run(hub, &Task::new(Action::Delete, vec![there.clone()], None), &Progress::default(), &never);
    assert!(out.problems[0].1.contains("read-only"));
    hub.locks.set([]);
    task(hub, Action::Delete, std::slice::from_ref(&there), &there);
    assert_eq!(fs.stat(work, true).unwrap_err().kind(), ErrorKind::NotFound);
}

fn containers(name: &str) {
    let hub = hub(vec![]);
    let source = Source::docker(name);
    let start = Instant::now();
    let fs = hub.fs(&source, Lane::Browse).unwrap();
    println!("  open after {:?}", start.elapsed());
    assert_eq!(fs.home(), Path::new("/root"));
    the_usual(&hub, &source, Path::new("/work here"));
    let start = Instant::now();
    let etc = fs.list(Path::new("/etc")).unwrap();
    println!("  /etc with {} entries: {:?}", etc.len(), start.elapsed());
    assert!(etc.find(OsStr::new("passwd")).is_some());

    let at = |n: &str| Path::new("/x").join(n);
    fs.make_dir(&at("")).unwrap();
    docker(
        name,
        "cd /x && printf two > 'two\nlines' && ln -s /etc to-dir && ln -s none broken && ln -s 'two\nlines' good && mkfifo pipe",
    );
    let l = fs.list(&at("")).unwrap();
    let e = |n: &str| l.entries[l.find(OsStr::new(n)).unwrap()];
    assert!(e("to-dir").is_dir() && e("broken").flags & yonder_core::entry::BROKEN != 0);
    assert_eq!((e("good").size, e("two\nlines").size, e("pipe").kind), (3, 3, Kind::Other));
    assert_eq!(fs.read_link(&at("good")).unwrap(), Path::new("two\nlines"));
    assert_eq!(fs.canonical(&at("to-dir")).unwrap(), Path::new("/etc"));
    fs.make_link(Path::new("/tmp"), &at("made")).unwrap();
    // A link to a folder must not take in what should get its name.
    assert_eq!(fs.make_link(Path::new("/tmp"), &at("made")).unwrap_err().kind(), ErrorKind::AlreadyExists);
    write(&*fs, &at("f"), b"f");
    fs.set_mode(&at("f"), 0o600).unwrap();
    fs.set_modified(&at("f"), 1_700_000_000).unwrap();
    let f = fs.stat(&at("f"), true).unwrap();
    assert_eq!((f.mode, f.modified), (0o600, 1_700_000_000));
    assert_eq!(fs.owner(f.uid, f.gid), ("root".into(), "root".into()));
    assert!(fs.space(Path::new("/")).unwrap().total > 1 << 20);
    let paths: Vec<PathBuf> = ["f", "none", "broken"].map(at).into();
    let mut said = Vec::new();
    fs.remove_files(&paths, &mut |_, r| said.push(r.map_err(|e| e.kind())));
    assert_eq!(said, [Ok(()), Err(ErrorKind::NotFound), Ok(())]);
    docker(name, "rm -r /x");

    // Many files, and several questions at once
    docker(name, "mkdir /many && cd /many && seq 10000 | xargs touch");
    let start = Instant::now();
    assert_eq!(fs.list(Path::new("/many")).unwrap().len(), 10_000);
    println!("  10,000 files: {:?}", start.elapsed());
    std::thread::scope(|s| {
        for i in 0..32 {
            let fs = &fs;
            s.spawn(move || assert_eq!(fs.stat(Path::new(&format!("/many/{}", i + 1)), true).unwrap().size, 0));
        }
    });
    tools::tools(&hub, &source, Path::new("/tools here"));
    // Scripts
    assert_eq!(hub.script(&source, "echo $((6*7))").unwrap().text().unwrap(), "42\n");
    assert!(yonder_core::docker::containers().unwrap().iter().any(|c| c.name == name));
}

fn alpine() {
    containers(&std::env::var("YONDER_TEST_ALPINE").unwrap())
}

fn as_root_where_it_is_needed() {
    let name = std::env::var("YONDER_TEST_USER").unwrap();
    let (hub, user) = (hub(Vec::new()), Source::docker(&name));
    let room = tempfile::tempdir().unwrap();
    std::fs::write(room.path().join("a"), "a").unwrap();
    let copy = Task::new(
        Action::Copy,
        vec![Location::local(room.path().canonicalize().unwrap().join("a"))],
        Some(Location::new(user.clone(), "/")),
    );
    let progress = Progress::default();
    let out = run(&hub, &copy, &progress, &never);
    assert_eq!(out.refused.iter().collect::<Vec<_>>(), [&user], "{:?}", out.problems);
    let out = run(&hub, &copy.as_admin(&out, &progress).unwrap(), &Progress::default(), &never);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert_eq!(docker(&name, "stat -c '%U' /a; id -u"), "root\n1000\n");
}

fn debian() {
    containers(&std::env::var("YONDER_TEST_DEBIAN").unwrap())
}

fn no_container() {
    let e = hub(vec![]).fs(&Source::docker("yonder-not-there"), Lane::Browse).err().unwrap();
    assert_eq!(e.to_string(), "This container isn't running");
    let name = std::env::var("YONDER_TEST_SHELLLESS").unwrap();
    let e = hub(vec![]).fs(&Source::docker(&name), Lane::Browse).err().unwrap();
    assert!(e.to_string().contains("no shell"), "{e}");
}

fn storage(endpoint: &str) -> Storage {
    Storage { name: "test".into(), endpoint: Some(endpoint.into()), region: "us-east-1".into(), ..Default::default() }
}

fn endpoint() -> String {
    std::env::var("YONDER_TEST_S3").unwrap()
}

fn storage_like_folders() {
    let hub = hub(vec![storage(&endpoint())]);
    let source = Source::s3("test");
    let fs = hub.fs(&source, Lane::Browse).unwrap();
    let buckets = fs.list(Path::new("/")).unwrap();
    assert_eq!(buckets.name(0), OsStr::new("lighthouse"));
    the_usual(&hub, &source, Path::new("/lighthouse/work here"));
    the_usual(&hub, &source, Path::new("/lighthouse/ü/deeper").parent().unwrap());
    tools::tools(&hub, &source, Path::new("/lighthouse/tools here"));
    assert!(fs.make_dir(Path::new("/new-bucket")).unwrap_err().to_string().contains("bucket"));
    let e = fs.list(Path::new("/nothing-here")).err().unwrap();
    assert!(e.kind() == ErrorKind::NotFound && e.to_string().contains("nothing-here"), "{e}");

    // More than one page
    std::thread::scope(|s| {
        for t in 0..16 {
            let fs = &fs;
            s.spawn(move || {
                for i in 0..80 {
                    let mut file = fs.overwrite(Path::new(&format!("/lighthouse/many/{t}-{i}"))).unwrap();
                    file.write(b"x").unwrap();
                    file.finish().unwrap();
                }
            });
        }
    });
    let start = Instant::now();
    assert_eq!(fs.list(Path::new("/lighthouse/many")).unwrap().len(), 1280);
    println!("  1,280 objects: {:?}", start.elapsed());
    task(&hub, Action::Delete, &[Location::new(source.clone(), "/lighthouse/many")], &Location::local("/"));
    assert!(fs.list(Path::new("/lighthouse/many")).is_err());
}

fn storage_that_refuses() {
    let mut wrong = storage(&endpoint());
    wrong.profile = Some("wrong".into());
    let e = hub(vec![wrong]).fs(&Source::s3("test"), Lane::Browse).err().unwrap();
    assert!(e.to_string().contains("didn't accept the key"), "{e}");
    let mut none = storage(&endpoint());
    none.profile = Some("none".into());
    assert!(hub(vec![none]).fs(&Source::s3("test"), Lane::Browse).err().unwrap().to_string().contains("has no keys"));
    assert!(hub(vec![]).fs(&Source::s3("test"), Lane::Browse).is_err());
    let nobody = hub(vec![storage("http://127.0.0.1:9")]).fs(&Source::s3("test"), Lane::Browse).err().unwrap();
    assert_eq!(nobody.kind(), ErrorKind::ConnectionAborted);
}

/// Passes everything on, until it is cut.
struct Wire {
    port: u16,
    cut: Arc<AtomicBool>,
    bytes: Arc<AtomicU64>,
}

fn wire(to: String) -> Wire {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let wire = Wire { port: listener.local_addr().unwrap().port(), cut: Arc::default(), bytes: Arc::default() };
    let (cut, bytes) = (wire.cut.clone(), wire.bytes.clone());
    std::thread::spawn(move || {
        for a in listener.incoming().flatten() {
            if cut.load(Relaxed) {
                continue;
            }
            let b = TcpStream::connect(&to).unwrap();
            for (mut from, mut to) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
                let (cut, bytes) = (cut.clone(), bytes.clone());
                std::thread::spawn(move || {
                    let mut buffer = vec![0; 32 * 1024];
                    while let Ok(n) = from.read(&mut buffer) {
                        // About 300 MB a second, so that there is time to cut it.
                        std::thread::sleep(Duration::from_micros(100));
                        if n == 0 || cut.load(Relaxed) || to.write_all(&buffer[..n]).is_err() {
                            break;
                        }
                        bytes.fetch_add(n as u64, Relaxed);
                    }
                    let _ = from.shutdown(std::net::Shutdown::Both);
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
    wire
}

fn storage_that_breaks_off() {
    const SIZE: usize = 80_000_000;
    let wire = wire(endpoint().trim_start_matches("http://").to_string());
    // The signature covers the address, and this server doesn't mind the port.
    let hub = hub(vec![storage(&format!("http://127.0.0.1:{}", wire.port))]);
    let hub = &hub;
    let room = tempfile::tempdir().unwrap();
    let room = room.path().canonicalize().unwrap();
    std::fs::write(room.join("large"), noise(SIZE)).unwrap();
    std::fs::create_dir(room.join("back")).unwrap();
    let up = Task::new(
        Action::Copy,
        vec![Location::local(room.join("large"))],
        Some(Location::new(Source::s3("test"), "/lighthouse")),
    );
    let down = Task::new(
        Action::Copy,
        vec![Location::new(Source::s3("test"), "/lighthouse/large")],
        Some(Location::local(room.join("back"))),
    );
    for (what, task) in [("up", up), ("down", down)] {
        let progress = Progress::default();
        wire.bytes.store(0, Relaxed);
        let out = std::thread::scope(|s| {
            let work = s.spawn(|| run(hub, &task, &progress, &never));
            while progress.ticker.bytes.load(Relaxed) < SIZE as u64 / 2 {
                assert!(!work.is_finished(), "too early");
                std::thread::yield_now();
            }
            wire.cut.store(true, Relaxed);
            std::thread::sleep(Duration::from_millis(1500));
            wire.cut.store(false, Relaxed);
            work.join().unwrap()
        });
        assert!(out.problems.is_empty() && out.done.len() == 1, "{what}: {:?}", out.problems);
        println!("  {what}: {} MB sent for 80 MB", wire.bytes.load(Relaxed) / 1_000_000);
        assert_eq!(progress.ticker.bytes.load(Relaxed), SIZE as u64);
    }
    assert!(wire.bytes.load(Relaxed) < SIZE as u64 * 3 / 2, "it went on where it stopped");
    assert!(std::fs::read(room.join("back/large")).unwrap() == noise(SIZE));
    assert_eq!(std::fs::read_dir(room.join("back")).unwrap().count(), 1);
}

fn main() {
    if std::env::var_os("YONDER_TEST_S3").is_none() {
        println!("nothing to test with, so nothing to do here (see packaging/test-places.sh)");
        return;
    }
    let tests: [(&str, fn()); 7] = [
        ("as_root_where_it_is_needed", as_root_where_it_is_needed),
        ("alpine", alpine),
        ("debian", debian),
        ("no_container", no_container),
        ("storage_like_folders", storage_like_folders),
        ("storage_that_refuses", storage_that_refuses),
        ("storage_that_breaks_off", storage_that_breaks_off),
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
