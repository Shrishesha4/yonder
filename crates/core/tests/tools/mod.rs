//! What has to work the same way in every kind of place: searching, packing, comparing, finding copies, following logs.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yonder_core::archive::Format;
use yonder_core::compare::{self, State};
use yonder_core::fs::Fs;
use yonder_core::grep::{Query, Search};
use yonder_core::ops::{Action, Progress, Task, run};
use yonder_core::ssh::{Hub, Lane};
use yonder_core::tail::Tail;
use yonder_core::{Location, Source, dupes, usage};

fn write(fs: &dyn Fs, path: &Path, data: &[u8]) {
    let mut file = fs.writer(path, 0o644).unwrap();
    file.write(data).unwrap();
    file.finish().unwrap();
}

pub fn tools(hub: &Arc<Hub>, source: &Source, work: &Path) {
    let fs = hub.fs(source, Lane::Browse).unwrap();
    let at = |n: &str| work.join(n);
    let place = |n: &str| Location::new(source.clone(), at(n));
    for dir in ["", "it's a dir", "it's a dir/deep"] {
        fs.make_dir(&at(dir)).unwrap();
    }
    let text = "one\nthe Lamp $HOME `id` is lit\nlamp: 3\n";
    write(&*fs, &at("it's a dir/deep/a.rs"), text.as_bytes());
    write(&*fs, &at("it's a dir/b.txt"), b"a lamp in a text");
    write(&*fs, &at(".hidden"), b"lamp");
    write(&*fs, &at("bytes"), b"lamp\0\x01\x02lamp");
    write(&*fs, &at("-odd:3:name.rs"), b"x\ny\nlamp");

    // Searching
    let search = |query: Query| {
        let search = Search::start(hub, Location::new(source.clone(), work), query, Arc::new(|| {})).unwrap();
        let start = Instant::now();
        while !search.counts().done {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(search.problem(), None);
        let line = |f: &yonder_core::grep::InFile| -> Vec<_> {
            f.hits.iter().map(|h| format!("{}:{}:{}:{}", f.path, h.line, h.text, h.spans.len())).collect()
        };
        let mut found: Vec<String> = search.with(|files| files.iter().flat_map(line).collect());
        found.sort();
        found
    };
    let lamp = Query { text: "lamp".into(), ..Default::default() };
    let start = Instant::now();
    let all = search(lamp.clone());
    println!("  searched after {:?}", start.elapsed());
    assert_eq!(
        all,
        [
            "-odd:3:name.rs:3:lamp:1",
            "it's a dir/b.txt:1:a lamp in a text:1",
            "it's a dir/deep/a.rs:2:the Lamp $HOME `id` is lit:1",
            "it's a dir/deep/a.rs:3:lamp: 3:1",
        ]
    );
    let odd = Query { text: "$HOME `id`".into(), case: true, ..Default::default() };
    assert_eq!(search(odd).len(), 1);
    let regex = Query { text: "^lamp(: [0-9])?$".into(), regex: true, files: "rs".into(), ..lamp.clone() };
    assert_eq!(search(regex), ["-odd:3:name.rs:3:lamp:1", "it's a dir/deep/a.rs:3:lamp: 3:1"]);
    assert_eq!(search(Query { hidden: true, files: "-*.rs -b*".into(), ..lamp }), [".hidden:1:lamp:1"]);
    assert_eq!(search(Query { text: "nothing like this".into(), ..Default::default() }), Vec::<String>::new());

    // Packing and unpacking right there
    let go = |task: Task| {
        let out = run(hub, &task, &Progress::default(), &|c| panic!("asked about {c:?}"));
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        out.done
    };
    let here = Location::new(source.clone(), work);
    for format in Format::ALL {
        let mut task =
            Task::new(Action::Compress(format), vec![place("it's a dir"), place("-odd:3:name.rs")], Some(here.clone()));
        task.name = "the pack".into();
        let start = Instant::now();
        let archive = go(task)[0].1.clone().unwrap();
        assert_eq!(archive.name(), format!("the pack{}", format.ending()));
        let made = go(Task::new(Action::Extract, vec![archive.clone()], Some(here.clone())))[0].1.clone().unwrap();
        println!("  {} and back after {:?}", format.ending(), start.elapsed());
        assert_eq!(made, place("the pack"));
        assert_eq!(fs.read_range(&made.path.join("it's a dir/deep/a.rs"), 0, 999).unwrap(), text.as_bytes());
        assert_eq!(fs.read_range(&made.path.join("-odd:3:name.rs"), 0, 99).unwrap(), b"x\ny\nlamp");
        go(Task::new(Action::Delete, vec![made, archive], None));
    }
    let listing = fs.list(work).unwrap();
    assert_eq!(listing.len(), 4, "nothing is left over");

    // Many new names
    let targets = vec![(place("bytes"), place("-odd:3:name.rs")), (place("-odd:3:name.rs"), place("bytes"))];
    let items = targets.iter().map(|t| t.0.clone()).collect();
    go(Task { targets, ..Task::new(Action::Rename, items, None) });
    assert_eq!(fs.read_range(&at("bytes"), 0, 99).unwrap(), b"x\ny\nlamp");

    // Comparing with a folder here
    let room = tempfile::tempdir().unwrap();
    let mine = Location::local(room.path().canonicalize().unwrap());
    go(Task::new(Action::Copy, vec![place("it's a dir")], Some(mine.clone())));
    std::fs::write(mine.path.join("it's a dir/b.txt"), "a lamp in a tent").unwrap();
    std::fs::write(mine.path.join("mine"), "x").unwrap();
    let look = |contents| {
        let options = compare::Options { contents, ..Default::default() };
        compare::compare(hub, &mine, &here, &options, &compare::Looking::default()).unwrap()
    };
    for contents in [false, true] {
        let rows = look(contents);
        let state = |p: &str| rows.iter().find(|r| r.path == p).map(|r| r.state);
        assert_eq!((state("mine"), state(".hidden")), (Some(State::OnlyLeft), Some(State::OnlyRight)));
        assert_eq!(state("it's a dir/deep/a.rs"), Some(State::Same));
        // Changed within the same second and just as long: only its contents tell.
        assert!(!contents || state("it's a dir/b.txt").is_some_and(|s| s != State::Same));
    }
    let rows = look(true);
    let ways: Vec<_> = rows.iter().map(|r| (r, compare::Way::ToRight)).collect();
    for task in compare::tasks(&mine, &here, &ways) {
        let out = run(hub, &task, &Progress::default(), &|_| Some((yonder_core::ops::Choice::Replace, true)));
        assert!(out.problems.is_empty(), "{:?}", out.problems);
    }
    assert_eq!(fs.read_range(&at("it's a dir/b.txt"), 0, 99).unwrap(), b"a lamp in a tent");

    // Copies, and what fills the folder
    write(&*fs, &at("again"), b"a lamp in a tent");
    let groups = dupes::find(hub, &here, 1, true, &dupes::Looking::default()).unwrap();
    let names: Vec<_> = groups.iter().map(|g| g.files.len()).collect();
    assert_eq!(names, [2]);
    let tree = usage::measure(&*fs, work, &Default::default(), &Default::default());
    assert_eq!(tree.files, 7);

    // A log that grows
    let log = at("log");
    write(&*fs, &log, b"first\n");
    let open = {
        let (hub, source) = (hub.clone(), source.clone());
        move || hub.fs(&source, Lane::Browse)
    };
    let tail = Tail::file(Arc::new(open), log.clone(), Arc::new(|| {}));
    let wait = |what: &str| {
        let start = Instant::now();
        while !tail.since(0).1.last().is_some_and(|l| &*l.text == what) {
            assert!(start.elapsed() < Duration::from_secs(8), "{:?}", tail.since(0));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("first");
    let mut more = fs.overwrite(&log).unwrap();
    more.write(b"first\nsecond\n").unwrap();
    more.finish().unwrap();
    wait("second");
    drop(tail);
    go(Task::new(Action::Delete, vec![here], None));
}
