//! Times what Yonder does most, on made-up files in a temporary folder. `mise run bench`
//!
//! Each number is the median of several runs, with the files already in the system's memory.

use std::fs::{self, File};
use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use yonder_core::filter::{Filter, pick};
use yonder_core::find::Finder;
use yonder_core::fs::Fs;
use yonder_core::local::Local;
use yonder_core::ops::{Action, Progress};
use yonder_core::sort::{Sort, SortKey, sort};
use yonder_core::{Listing, Location, Source, walk};

fn time<T>(what: &str, runs: usize, mut work: impl FnMut() -> T) -> Duration {
    let mut all: Vec<_> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            black_box(work());
            start.elapsed()
        })
        .collect();
    all.sort();
    let middle = all[runs / 2];
    println!("{:>9.2} ms  {what}", middle.as_secs_f64() * 1000.);
    middle
}

fn make(room: &Path) {
    let flat = room.join("flat");
    fs::create_dir(&flat).unwrap();
    for i in 0..100_000 {
        let ext = ["jpg", "txt", "rs", "pdf"][i % 4];
        File::create(flat.join(format!("Picture {i} from the coast.{ext}"))).unwrap();
    }
    for a in 0..100 {
        for b in 0..10 {
            let dir = room.join(format!("tree/project-{a}/part-{b}"));
            fs::create_dir_all(&dir).unwrap();
            for c in 0..50 {
                fs::write(dir.join(format!("module_{c}.rs")), [b'x'; 700]).unwrap();
            }
        }
    }
}

fn main() {
    let room = tempfile::tempdir().unwrap();
    let start = Instant::now();
    make(room.path());
    println!("Made 100,000 files in one folder and 50,000 in 1,000 folders ({:.0?})\n", start.elapsed());
    let (flat, tree) = (room.path().join("flat"), room.path().join("tree"));

    println!("One folder with 100,000 files");
    time("the plain way: read_dir, and metadata for each", 5, || {
        fs::read_dir(&flat)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name(), e.metadata().unwrap()))
            .collect::<Vec<_>>()
    });
    let listing: Listing = Local.list(&flat).unwrap();
    assert_eq!(listing.entries.len(), 100_000);
    time("listed, with sizes, dates and permissions", 5, || Local.list(&flat).unwrap());
    let all: Vec<u32> = (0..100_000).collect();
    for (name, key) in [("name", SortKey::Name), ("date", SortKey::Modified), ("kind", SortKey::Kind)] {
        time(&format!("sorted by {name}"), 9, || {
            let mut order = all.clone();
            sort(&listing, &mut order, Sort::default().by(key), &|_| None);
            order
        });
    }
    for text in ["99", "*.jpg", "coast ext:rs -7"] {
        let filter = Filter::parse(text, 0);
        time(&format!("filtered by “{text}”"), 9, || pick(&filter, &listing, &all, false));
    }

    println!("\nA tree of 50,000 files in 1,000 folders");
    time("read, and searched for “p42 mod7”", 5, || {
        let mut finder = Finder::start(Arc::new(Local), tree.clone(), false, Arc::new(|| ()));
        finder.search("p42 mod7");
        while finder.is_busy() {
            finder.update();
        }
        assert!(finder.counts().0 > 0);
    });
    time("its size measured", 5, || {
        let sum = walk::Counting::default();
        assert_eq!(walk::measure(&Local, &tree, &AtomicBool::new(false), &sum).files, 50_000);
    });

    println!("\nCopying and deleting");
    let fs = Local;
    let hub = yonder_core::ssh::Hub::new(Default::default(), Arc::new(|_| None));
    let mut n = 0;
    time("the tree copied", 3, || {
        n += 1;
        let into = room.path().join(format!("copy-{n}"));
        fs.make_dir(&into).unwrap();
        let task = yonder_core::ops::Task {
            action: Action::Copy,
            items: vec![Location::local(&tree)],
            into: Some(Location::new(Source::LOCAL, into)),
        };
        let outcome = yonder_core::ops::run(&hub, &task, &Progress::default(), &|_| unreachable!());
        assert!(outcome.problems.is_empty());
    });
    time("a copy deleted", 3, || {
        let gone = yonder_core::ops::delete(&fs, &room.path().join(format!("copy-{n}")), &Progress::default());
        n -= 1;
        assert!(gone.unwrap().is_empty());
    });
}
