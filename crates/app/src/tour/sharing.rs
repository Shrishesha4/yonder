//! The part of the walk about friends. The friend runs in the same program, and nobody on the real network sees them.

use super::*;
use crate::prefs::Section;
use crate::sharing::Phase;
use crate::state::change_settings;
use std::sync::Arc;
use yonder_core::ops::Progress;
use yonder_core::ssh::{Hub, Options as Ways};
use yonder_share::{Event, Invite, Options, Question, Share};

fn phase(cx: &App) -> Phase {
    yonder(cx).sharing.read(cx).phase.clone()
}

fn friends_of(cx: &App) -> usize {
    yonder(cx).sharing.read(cx).friends().len()
}

fn hub() -> Hub {
    Hub::new(Ways::default(), Arc::new(|_| None))
}

/// A friend with a home of their own, and what they hear
fn someone(home: &Path) -> (Arc<Share>, std::sync::mpsc::Receiver<Event>) {
    fs::create_dir_all(home).expect("makes a folder");
    let (tell, hears) = std::sync::mpsc::channel();
    let options = Options {
        book: home.join("sharing.json"),
        relay: None,
        certificate: None,
        nearby: false,
        visible: false,
        mark: |_| {},
    };
    (Arc::new(Share::start(options, move |event| _ = tell.send(event)).expect("a friend")), hears)
}

/// For the documentation: two friends, and one of them has something.
pub fn for_docs(t: &mut Tour, home: &Path) {
    t.with(|_, _, cx| change_settings(|s| s.sharing.enabled = true, cx));
    t.see("sharing is on", &|_, cx| phase(cx) == Phase::On);
    let mine = t.with(|_, _, cx| yonder(cx).sharing.read(cx).share().cloned()).expect("it is on");
    let friends = [someone(&home.join("one")).0, someone(&home.join("two")).0];
    for (i, friend) in friends.iter().enumerate() {
        let (guest, invite) = (friend.clone(), mine.invite().expect("an invitation"));
        let joined = std::thread::spawn(move || guest.join(invite));
        t.see("they ask", &|_, cx| yonder(cx).sharing.read(cx).questions.len() == 1);
        let at = t.at("friend-yes").expect("the button").center();
        t.click(at);
        t.see("they are a friend", &|_, cx| friends_of(cx) == i + 1);
        joined.join().expect("no panic").expect("friends");
    }
    let gift = home.join("one/Trip to the lighthouse");
    fs::create_dir_all(&gift).expect("makes a folder");
    (0..24).for_each(|i| fs::write(gift.join(format!("{i}.jpg")), vec![7_u8; 3_100_000]).expect("writes"));
    let (friend, to) = (friends[0].clone(), mine.id());
    let sent = std::thread::spawn(move || friend.send(to, &hub(), &[Location::local(&gift)], &Default::default()));
    t.see("they have something", &|_, cx| yonder(cx).sharing.read(cx).offers.len() == 1);
    t.with(|_, _, cx| cx.global_mut::<crate::state::Yonder>().toasts.clear());
    t.go(home.join("Projects/lighthouse"));
    t.keys("cmd-alt-s");
    t.picture("docs-friends");
    t.keys("escape");
    t.picture("docs-sharing");
    let at = t.at("offer-no").expect("the button").center();
    t.click(at);
    let _ = sent.join();
}

pub fn sharing(t: &mut Tour, home: &Path) {
    let friend_home = home.join("friend");
    let (friend, hears) = someone(&friend_home);
    let clipboard =
        |t: &mut Tour| t.with(|_, _, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
    t.part("sharing is off at first", |t| {
        let off = t.with(|_, _, cx| phase(cx)) == Phase::Off;
        t.check("nothing listens", off);
        t.keys("cmd-alt-s");
        t.see("the sheet is open", &|s, _| s.sheet.is_some());
        t.picture("sharing-off");
        let at = t.at("turn-on").expect("the button").center();
        t.click(at);
        t.see("it starts", &|_, cx| phase(cx) == Phase::On);
        let name = |cx: &App| yonder(cx).sharing.read(cx).share().map(|s| s.name());
        let before = t.with(|_, _, cx| name(cx));
        let at = t.at("another-name").expect("the button").center();
        t.click(at);
        t.see("another name can be picked", &|_, cx| name(cx).is_some() && name(cx) != before);
        t.check("the key is only for this person", {
            use std::os::unix::fs::PermissionsExt;
            let file = home.join(".config/yonder/sharing.json");
            fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o777 == 0o600)
        });
    });
    t.part("becoming friends", |t| {
        t.keys("cmd-alt-s");
        t.see("the sheet is open again", &|s, _| s.sheet.is_some());
        t.picture("sharing-on");
        let at = t.at("code").expect("the field").center();
        t.click(at);
        t.write("hello");
        t.keys("enter");
        t.picture("sharing-wrong");
        let at = t.at("invite").expect("the button").center();
        t.click(at);
        let invite: Invite = clipboard(t).parse().expect("an invitation is copied");
        let guest = friend.clone();
        let joined = std::thread::spawn(move || guest.join(invite));
        t.see("someone asks", &|_, cx| yonder(cx).sharing.read(cx).questions.len() == 1);
        t.picture("sharing-asked");
        let at = t.at("friend-yes").expect("the button").center();
        t.click(at);
        t.see("they are a friend", &|_, cx| friends_of(cx) == 1);
        t.check("the friend knows it too", joined.join().is_ok_and(|j| j.is_ok()) && friend.people().len() == 1);
        // Two people next to each other compare stars. That takes a network, so only the question is looked at.
        let id = friend.id();
        let name = friend.name();
        t.with(|_, _, cx| {
            let question = Question { number: 1 << 40, id, name, stars: Some(["Vega", "Mira", "Alcor"]), mine: false };
            yonder(cx).sharing.clone().update(cx, |s, _| s.questions.push(question));
            cx.refresh_windows();
        });
        t.picture("sharing-stars");
        let at = t.at("friend-no").expect("the button").center();
        t.click(at);
        t.see("a no takes the question away", &|_, cx| yonder(cx).sharing.read(cx).questions.is_empty());
        t.picture("sharing");
    });
    let mine = t.with(|_, _, cx| yonder(cx).sharing.read(cx).share().map(|s| s.id())).expect("a key");
    let gift = friend_home.join("Trip");
    fs::create_dir_all(gift.join("day one")).expect("makes a folder");
    fs::write(gift.join("day one/notes.txt"), "We saw the lighthouse").expect("writes");
    fs::write(gift.join("map.bin"), vec![7_u8; 3_000_000]).expect("writes");
    let give = || {
        let (friend, gift) = (friend.clone(), Location::local(&gift));
        std::thread::spawn(move || friend.send(mine, &hub(), &[gift], &Arc::new(Progress::default())))
    };
    let inbox = home.join("Downloads");
    t.part("getting files", |t| {
        let sent = give();
        t.see("nothing comes without asking", &|_, cx| yonder(cx).sharing.read(cx).offers.len() == 1);
        t.picture("sharing-offer");
        t.check("and nothing is written before the answer", !inbox.join("Trip").exists());
        let at = t.at("offer-no").expect("the button").center();
        t.click(at);
        t.check("the friend hears of a no", {
            sent.join().is_ok_and(|s| s.is_err_and(|e| e.to_string().contains("said no")))
        });
        let sent = give();
        t.see("they can ask again", &|_, cx| yonder(cx).sharing.read(cx).offers.len() == 1);
        let at = t.at("offer-yes").expect("the button").center();
        t.click(at);
        t.see("the files arrive", &|_, _| {
            fs::read(inbox.join("Trip/day one/notes.txt")).is_ok_and(|d| d == b"We saw the lighthouse")
                && fs::metadata(inbox.join("Trip/map.bin")).is_ok_and(|m| m.len() == 3_000_000)
        });
        t.check("the friend hears that they arrived", sent.join().is_ok_and(|s| s.is_ok_and(|s| s.files == 2)));
        t.see("it is told", &|_, cx| yonder(cx).toasts.iter().any(|t| t.text.contains("Got 2 items")));
        t.picture("sharing-got");
        t.with(|_, window, cx| window.dispatch_action(Box::new(crate::sharing::ShowThere(inbox.join("Trip"))), cx));
        t.see("they can be shown", &|s, cx| chosen(s, cx) == ["Trip"]);
    });
    t.part("sending files", |t| {
        let desk = home.join("Desk");
        fs::create_dir_all(&desk).expect("makes a folder");
        fs::write(desk.join("letter.txt"), "Hello from here").expect("writes");
        t.go(desk.clone());
        t.keys("home");
        t.see("a file is selected", &|s, cx| chosen(s, cx) == ["letter.txt"]);
        t.keys("cmd-shift-s");
        t.see("the sheet asks to whom", &|s, _| s.sheet.is_some());
        t.picture("sharing-send");
        let (taker, into) = (friend.clone(), friend_home.join("in"));
        let taken = std::thread::spawn(move || {
            loop {
                match hears.recv_timeout(Duration::from_secs(10)) {
                    Ok(Event::Offer(o)) => {
                        let got = taker.receive(o.number, &hub(), &into, &Arc::new(Progress::default()));
                        return (got.is_ok_and(|g| g.files == 1), hears);
                    }
                    Ok(_) => {}
                    Err(_) => return (false, hears),
                }
            }
        });
        t.keys("enter");
        let (fine, hears) = taken.join().expect("no panic");
        t.check("it arrives", fine);
        let there = fs::read(friend_home.join("in/letter.txt"));
        t.check("as it was", there.is_ok_and(|d| d == b"Hello from here"));
        t.see("that is told", &|_, cx| yonder(cx).toasts.iter().any(|t| t.text.contains("Sent “letter.txt”")));
        t.keys("cmd-j");
        t.wait(300);
        t.picture("sharing-transfers");
        t.keys("cmd-j");
        // Files from another program, dropped on a friend at the side
        let at = t.at("friend-0").expect("the friend at the side").center();
        t.drop_from_outside(gpui::ExternalPaths(vec![desk.join("letter.txt")].into()), at);
        let asked = std::iter::from_fn(|| hears.recv_timeout(Duration::from_secs(10)).ok())
            .find_map(|e| if let Event::Offer(o) = e { Some(o) } else { None });
        t.check(
            "dropping them on a friend offers them",
            asked.as_ref().is_some_and(|o| o.tops[0].name == "letter.txt"),
        );
        asked.into_iter().for_each(|o| friend.decline(o.number));
        t.see("a no is told", &|_, cx| yonder(cx).toasts.iter().any(|t| t.text.contains("didn't work")));
        t.picture("sharing-declined");
    });
    t.part("a friend that is trusted, and one no more", |t| {
        t.keys("cmd-alt-s");
        t.see("the sheet is open", &|s, _| s.sheet.is_some());
        let at = t.at("person-0").expect("the friend").center();
        t.click(at);
        let at = t.at("trust").expect("the switch").center();
        t.click(at);
        t.see("they are trusted", &|_, cx| {
            yonder(cx).sharing.read(cx).friends().iter().any(|p| p.friend.as_ref().is_some_and(|f| f.trusted))
        });
        t.picture("sharing-friend");
        let sent = give();
        t.see("what they send comes by itself, next to what is there", &|_, _| {
            inbox.join("Trip copy/map.bin").exists() || inbox.join("Trip 2/map.bin").exists()
        });
        let unasked = t.with(|_, _, cx| yonder(cx).sharing.read(cx).offers.is_empty());
        t.check("without a question", unasked);
        let _ = sent.join();
        let at = t.at("unfriend").expect("the button").center();
        t.click(at);
        t.see("they are gone", &|_, cx| friends_of(cx) == 0);
        t.check("and can't send any more", give().join().is_ok_and(|s| s.is_err()));
        let unasked = t.with(|_, _, cx| yonder(cx).sharing.read(cx).offers.is_empty());
        t.check("nobody is asked", unasked);
        let at = t.at("turn-off").expect("the button").center();
        t.click(at);
        t.see("it can be turned off", &|_, cx| {
            phase(cx) == Phase::Off && yonder(cx).sharing.read(cx).share().is_none()
        });
        t.keys("escape");
    });
    t.part("its settings", |t| {
        t.with(|_, window, cx| window.dispatch_action(Box::new(crate::commands::SharingSettings), cx));
        t.see("the page is there", &|s, _| s.prefs.is_some());
        t.with(|_, _, cx| change_settings(|s| s.sharing.enabled = true, cx));
        t.see("it starts again", &|_, cx| phase(cx) == Phase::On);
        t.picture("sharing-settings");
        t.with(|_, _, cx| change_settings(|s| s.sharing.enabled = false, cx));
        t.keys("escape");
    });
    t.part("a relay server", |t| {
        let press = |t: &mut Tour, name: &str| match t.at(name) {
            Some(place) => t.click(place.center()),
            None => t.check(&format!("{name} is there"), false),
        };
        let relay = |cx: &App| yonder(cx).settings.sharing.relay.clone();
        t.with(|_, _, cx| change_settings(|s| s.sharing.enabled = true, cx));
        t.see("sharing is on", &|_, cx| phase(cx) == Phase::On);
        t.with(|s, window, cx| s.open_prefs(Section::Sharing, window, cx));
        t.wait(200);
        t.see("no server is used unasked", &|_, cx| relay(cx).is_none());
        t.picture("settings-sharing");
        press(t, "relay-kind-1");
        t.see("the one for everybody can be chosen", &|_, cx| relay(cx).as_deref() == Some(yonder_share::FOR_ALL));
        t.see("sharing goes on", &|_, cx| phase(cx) == Phase::On);
        t.picture("settings-sharing-shared");
        press(t, "relay-kind-2");
        t.see("one's own takes its place, and has no address yet", &|_, cx| relay(cx).is_none());
        t.see("sharing goes on again", &|_, cx| phase(cx) == Phase::On);
        t.picture("settings-sharing-own");

        press(t, "relay-set-up");
        t.see("there is a form for setting one up", &|s, _| s.sheet.is_some());
        press(t, "relay-server");
        t.write("garden");
        press(t, "relay-start");
        t.wait(100);
        t.see("without a name it doesn't start", &|s, _| s.sheet.is_some());
        t.picture("relay-without-name");
        press(t, "relay-name");
        t.write("relay.example.org");
        press(t, "relay-show");
        t.wait(100);
        t.picture("relay-set-up");
        t.keys("escape");
        t.see("escape leads back to the settings", &|s, _| s.sheet.is_none() && s.prefs.is_some());

        t.with(|_, _, cx| crate::sharing::use_own_server("relay.invalid".into(), "a-made-up-word", cx));
        t.see("a server that was set up is used", &|_, cx| relay(cx).as_deref() == Some("relay.invalid"));
        t.see("with its password", &|_, cx| {
            yonder(cx).sharing.read(cx).share().is_some_and(|s| s.pass() == "a-made-up-word")
        });
        t.wait(200);
        t.picture("settings-sharing-set-up");
        press(t, "relay-kind-0");
        t.see("none at all is a choice too", &|_, cx| relay(cx).is_none());
    });
}
