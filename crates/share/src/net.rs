//! Being there for others: the connection to the world, who is nearby, and how people become friends.

use crate::book::{Book, Friend, now};
use crate::files::Link;
use crate::invite::Invite;
use crate::names::{self, Name};
use crate::random;
use crate::wire::{self, Ask, Hello, No, Offer, Reply, SMALL, lost, read, write};
use futures_lite::StreamExt;
use iroh::address_lookup::{AddressLookup, EndpointData, UserData};
use iroh::dns::DnsResolver;
use iroh::endpoint::{Connection, Incoming, IncomingAddr, QuicTransportConfig, RecvStream, SendStream, presets};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, TransportAddr, Watcher};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use noq_proto::congestion::Bbr3Config;
use rustls_pki_types::{CertificateDer, pem::PemObject};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// How others on the same network find this one
const SERVICE: &str = "yonder-share";
/// For answers that nobody has to think about
const SOON: Duration = Duration::from_secs(12);
/// For answers of people
const PATIENCE: Duration = Duration::from_secs(180);
const INVITE_LASTS: u64 = 24 * 3600;
/// Questions of strangers that can be open together
const MOST_QUESTIONS: usize = 3;
/// Someone who was turned away can't ask again for this long.
const COOL_DOWN: Duration = Duration::from_secs(600);

/// What the settings say instead of an address for the relay server that Yonder's author runs for everybody
pub const FOR_ALL: &str = "yonder";
/// Its address, and what it wants to hear. That is no secret: it only keeps programs away that aren't Yonder. What each
/// person can send over it is limited there.
const SHARED: (&str, &str) = ("https://relay.shesha.fyi", "yonder-for-all-1");

pub struct Options {
    /// Where the key and the friends are kept
    pub book: PathBuf,
    /// The person's own relay server, or [`FOR_ALL`]. Without one, nobody but friends is ever contacted.
    pub relay: Option<String>,
    /// A file with the certificate that vouches for that server, if it isn't one of those that everybody knows
    pub certificate: Option<PathBuf>,
    /// Whether to look for others on the same network at all
    pub nearby: bool,
    /// Whether strangers there see the name
    pub visible: bool,
    /// Called for every file that arrived, to say that it came from somewhere else
    pub mark: fn(&Path),
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Who is there, or something about friends, is different now.
    People,
    /// The relay server is reached, or not any more.
    Server,
    Question(Question),
    Offer(Offered),
    /// A question or an offer that needs no answer any more
    Over(u64),
    /// The other one said yes as well, or didn't.
    Met {
        name: Name,
        friends: bool,
    },
}

/// Whether to become friends
#[derive(Clone, Debug)]
pub struct Question {
    pub number: u64,
    pub id: EndpointId,
    pub name: Name,
    /// Both people have to see the same ones. None if they come with an invitation.
    pub stars: Option<[&'static str; 3]>,
    /// This side asked first.
    pub mine: bool,
}

/// What a friend wants to send
#[derive(Clone, Debug)]
pub struct Offered {
    pub number: u64,
    pub from: Friend,
    pub tops: Vec<crate::Top>,
    pub top_count: u64,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub id: EndpointId,
    pub name: Name,
    /// None for strangers
    pub friend: Option<Friend>,
    /// On the same network
    pub nearby: bool,
    /// Answered a moment ago
    pub there: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Server {
    /// None is set.
    Without,
    Trying,
    Reached,
    Failed(String),
}

pub(crate) struct Seen {
    /// Only told by those who want to be seen
    pub name: Option<Name>,
    pub at: Vec<SocketAddr>,
}

/// What is waiting for the person
pub(crate) enum Waiting {
    Question(oneshot::Sender<bool>),
    Offer { link: Box<Link>, from: EndpointId },
}

/// Whose it is, and the sum of its list
type Transfer = (EndpointId, [u8; 16]);

pub(crate) struct Inner {
    pub endpoint: Endpoint,
    pub book: Mutex<Book>,
    pub mark: fn(&Path),
    relay: Option<RelayUrl>,
    tell: Box<dyn Fn(Event) + Send + Sync>,
    visible: Mutex<bool>,
    pub seen: Mutex<HashMap<EndpointId, Seen>>,
    there: Mutex<HashMap<EndpointId, Instant>>,
    server: Mutex<Server>,
    pub waiting: Mutex<HashMap<u64, Waiting>>,
    /// Transfers whose connection broke, and that go on when the friend is back
    pub broken: Mutex<HashMap<Transfer, oneshot::Sender<Link>>>,
    /// Hidden folders that transfers are using
    pub claimed: Mutex<HashSet<PathBuf>>,
    turned_away: Mutex<HashMap<EndpointId, Instant>>,
    next: AtomicU64,
    strangers: Semaphore,
    announcer: Mutex<Option<Announcer>>,
    /// Wakes the part that announces this computer
    announce: mpsc::UnboundedSender<()>,
}

struct Announcer {
    lookup: MdnsAddressLookup,
    speaks: bool,
    listener: JoinHandle<()>,
}

impl Drop for Announcer {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

/// Ends when it is dropped.
pub struct Share {
    pub(crate) inner: Arc<Inner>,
    /// None only while it ends
    runtime: Option<Runtime>,
}

pub(crate) fn hold<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether only someone on the same network can have it
pub(crate) fn is_near(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unicast_link_local() || ip.is_unique_local() || ip.is_loopback(),
    }
}

/// Whether an address is in the same network as one of these
fn is_beside(ip: IpAddr, own: &[SocketAddr]) -> bool {
    // Every computer in a network can have an address for the whole world, which begins like the others there.
    let start = |ip: IpAddr| match ip {
        IpAddr::V6(ip) => Some(ip.octets()[..8].to_vec()),
        IpAddr::V4(_) => None,
    };
    is_near(ip) || start(ip).is_some_and(|s| own.iter().any(|a| start(a.ip()).as_ref() == Some(&s)))
}

/// `relay.example.org` is as good as the whole address.
pub(crate) fn relay_address(text: &str) -> io::Result<RelayUrl> {
    let text = match text.trim() {
        FOR_ALL => SHARED.0,
        text => text,
    };
    let whole = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let wrong = || io::Error::new(io::ErrorKind::InvalidInput, format!("“{text}” is not the address of a server"));
    let url: RelayUrl = whole.parse().map_err(|_| wrong())?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none_or(str::is_empty) {
        return Err(wrong());
    }
    Ok(url)
}

/// Whether this is the server that is there for everybody, however it is written
pub(crate) fn is_for_all(relay: &RelayUrl) -> bool {
    relay.host_str() == relay_address(FOR_ALL).ok().as_ref().and_then(|r| r.host_str())
}

/// What a server wants to hear
fn pass_for(relay: &RelayUrl, book: &Book) -> String {
    if is_for_all(relay) { SHARED.1.into() } else { book.pass().into() }
}

impl Share {
    pub fn start(options: Options, tell: impl Fn(Event) + Send + Sync + 'static) -> io::Result<Self> {
        let book = Book::open(options.book)?;
        let relay = options.relay.as_deref().filter(|r| !r.trim().is_empty()).map(relay_address).transpose()?;
        let roots = options.certificate.as_deref().map(certificates).transpose()?.unwrap_or_default();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4)))
            .thread_name("yonder-share")
            .enable_all()
            .build()?;
        let (announce, wake) = mpsc::unbounded_channel();
        let inner = runtime.block_on(async {
            let endpoint = bind(&book, relay.as_ref(), roots).await?;
            let server = if relay.is_some() { Server::Trying } else { Server::Without };
            io::Result::Ok(Arc::new(Inner {
                endpoint,
                book: Mutex::new(book),
                mark: options.mark,
                relay,
                tell: Box::new(tell),
                visible: Mutex::new(options.visible),
                seen: Mutex::default(),
                there: Mutex::default(),
                server: Mutex::new(server),
                waiting: Mutex::default(),
                broken: Mutex::default(),
                claimed: Mutex::default(),
                turned_away: Mutex::default(),
                next: AtomicU64::new(1),
                strangers: Semaphore::new(8),
                announcer: Mutex::default(),
                announce,
            }))
        })?;
        runtime.spawn(answer_all(inner.clone()));
        runtime.spawn(tell_friends(inner.clone()));
        if options.nearby {
            runtime.spawn(announce_all(inner.clone(), wake));
        }
        if inner.relay.is_some() {
            runtime.spawn(watch_server(inner.clone()));
        }
        Ok(Self { inner, runtime: Some(runtime) })
    }

    pub(crate) fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("it is there until the end")
    }

    fn go(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.runtime().spawn(work);
    }

    pub fn id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    pub fn name(&self) -> Name {
        hold(&self.inner.book).name()
    }

    /// Takes another name. Friends hear of it the next time they are reached.
    pub fn rename(&self) -> io::Result<Name> {
        let name = Name::random();
        hold(&self.inner.book).set_name(name)?;
        let _ = self.inner.announce.send(());
        self.look();
        Ok(name)
    }

    pub fn is_visible(&self) -> bool {
        *hold(&self.inner.visible)
    }

    pub fn set_visible(&self, visible: bool) {
        *hold(&self.inner.visible) = visible;
        let _ = self.inner.announce.send(());
    }

    pub fn server(&self) -> Server {
        hold(&self.inner.server).clone()
    }

    /// Friends first, then strangers who want to be seen
    pub fn people(&self) -> Vec<Person> {
        let (book, seen, there) = (hold(&self.inner.book), hold(&self.inner.seen), hold(&self.inner.there));
        let is_there = |id: &EndpointId| there.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(90));
        let mut all: Vec<Person> = book
            .friends()
            .iter()
            .map(|f| Person {
                id: f.id,
                name: f.name,
                friend: Some(f.clone()),
                nearby: seen.contains_key(&f.id),
                there: is_there(&f.id),
            })
            .collect();
        all.sort_by_key(|p| p.friend.as_ref().map(Friend::shown));
        let mut others: Vec<Person> = seen
            .iter()
            .filter(|(id, _)| book.friend(id).is_none())
            .filter_map(|(id, s)| {
                Some(Person { id: *id, name: s.name?, friend: None, nearby: true, there: is_there(id) })
            })
            .collect();
        others.sort_by_key(|p| p.name.to_string());
        all.extend(others);
        all
    }

    /// Asks each friend whether they are there.
    pub fn look(&self) {
        self.go(greet_friends(self.inner.clone()));
    }

    pub fn rename_friend(&self, id: EndpointId, name: &str) -> io::Result<()> {
        hold(&self.inner.book).update(&id, |f| f.own_name = name.trim().into())?;
        self.inner.say(Event::People);
        Ok(())
    }

    /// Whether what they send is taken without asking
    pub fn trust(&self, id: EndpointId, yes: bool) -> io::Result<()> {
        hold(&self.inner.book).update(&id, |f| f.trusted = yes)?;
        self.inner.say(Event::People);
        Ok(())
    }

    /// They can't send anything any more, and are told so when they try.
    pub fn unfriend(&self, id: EndpointId) -> io::Result<()> {
        hold(&self.inner.book).remove(&id)?;
        let theirs = |w: &Waiting| matches!(w, Waiting::Offer { from, .. } if *from == id);
        let offers: Vec<u64> = hold(&self.inner.waiting).iter().filter(|w| theirs(w.1)).map(|w| *w.0).collect();
        offers.into_iter().for_each(|number| self.decline(number));
        let _ = self.inner.announce.send(());
        self.inner.say(Event::People);
        Ok(())
    }

    /// Asks a stranger nearby to become friends. Both get a question then.
    pub fn meet(&self, id: EndpointId, failed: impl FnOnce(io::Error) + Send + 'static) {
        let inner = self.inner.clone();
        self.go(async move {
            if let Err(e) = inner.meet(id).await {
                failed(e);
            }
        });
    }

    pub fn answer(&self, number: u64, yes: bool) {
        let mut waiting = hold(&self.inner.waiting);
        if let Some(Waiting::Question(_)) = waiting.get(&number)
            && let Some(Waiting::Question(to)) = waiting.remove(&number)
        {
            let _ = to.send(yes);
        }
    }

    /// What the relay server wants to hear from those who use it. Used from the next start on.
    pub fn pass(&self) -> String {
        hold(&self.inner.book).pass().to_string()
    }

    pub fn set_pass(&self, pass: &str) -> io::Result<()> {
        hold(&self.inner.book).set_pass(pass.trim().into())
    }

    /// Makes a line of text that lets one person ask to become a friend, for a day.
    pub fn invite(&self) -> io::Result<Invite> {
        let mut book = hold(&self.inner.book);
        let (token, until) = (random(), now() + INVITE_LASTS);
        let relay = self.inner.relay.as_ref().map(|r| (r.to_string(), pass_for(r, &book)));
        book.invite(token, until)?;
        let at = self.inner.own_addresses();
        Ok(Invite { id: self.id(), token, until, at, relay })
    }

    pub fn open_invitations(&self) -> usize {
        hold(&self.inner.book).open_invitations()
    }

    /// The invitations that are still open are worth nothing any more.
    pub fn withdraw_invitations(&self) -> io::Result<()> {
        hold(&self.inner.book).withdraw()
    }

    /// Whether the relay server of an invitation is the one in use here
    pub fn has_server_of(&self, invite: &Invite) -> bool {
        match invite.relay() {
            None => true,
            Some(url) => relay_address(url).ok() == self.inner.relay,
        }
    }

    /// Remembers what the server of an invitation wants to hear, and gives its address for the settings. It is used from
    /// the next start on.
    pub fn adopt_server(&self, invite: &Invite) -> io::Result<String> {
        let (url, pass) = invite.relay.clone().ok_or(io::ErrorKind::InvalidInput)?;
        let url = relay_address(&url)?;
        if is_for_all(&url) {
            return Ok(FOR_ALL.into());
        }
        self.set_pass(&pass)?;
        Ok(url.to_string())
    }

    /// Uses an invitation, and waits until the friend has agreed. The person must have agreed to the server in it.
    pub fn join(&self, invite: Invite) -> io::Result<Name> {
        if !self.has_server_of(&invite) {
            return Err(io::Error::other("This invitation needs another server than the one in the settings"));
        }
        self.runtime().block_on(self.inner.join(invite))
    }
}

impl Share {
    /// Ends everything. What is on its way can go on another time.
    pub fn close(&self) {
        // The others hear that it is over, but nobody waits long for that.
        *hold(&self.inner.announcer) = None;
        let end = async { timeout(Duration::from_millis(700), self.inner.endpoint.close()).await };
        let _ = self.runtime().block_on(end);
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.close();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn certificates(path: &Path) -> io::Result<Vec<CertificateDer<'static>>> {
    let wrong = |e| io::Error::other(format!("{} can't be read: {e}", path.display()));
    let all: Result<Vec<_>, _> = CertificateDer::pem_file_iter(path).map_err(wrong)?.collect();
    all.map_err(wrong)
}

async fn bind(book: &Book, relay: Option<&RelayUrl>, roots: Vec<CertificateDer<'static>>) -> io::Result<Endpoint> {
    const MB: u32 = 1 << 20;
    // Room for a fast line across an ocean: a gigabit for a quarter of a second is 32 MB. And with a way to find the
    // right speed that measures it: on such a line with one lost packet in a thousand, it is nine times as fast.
    let transport = QuicTransportConfig::builder()
        .congestion_controller_factory(Arc::new(Bbr3Config::default()))
        .stream_receive_window((32 * MB).into())
        .receive_window((96 * MB).into())
        .send_window(64 * MB as u64)
        .max_concurrent_bidi_streams(64_u32.into())
        .keep_alive_interval(Duration::from_secs(5))
        .build();
    let mode = match relay {
        None => RelayMode::Disabled,
        Some(url) => {
            let mut config = RelayConfig::new(url.clone(), Some(Default::default()));
            let pass = pass_for(url, book);
            if !pass.is_empty() {
                config = config.with_auth_token(pass);
            }
            RelayMode::Custom(RelayMap::from(config))
        }
    };
    // The usual one asks name servers of big companies when the network's own don't know something.
    let names = DnsResolver::builder().with_system_defaults().disable_fallback().build();
    let start = |port: u16| {
        Endpoint::builder(presets::Minimal)
            .clear_address_lookup()
            .relay_mode(mode.clone())
            .dns_resolver(names.clone())
            // The system's own list would do as well, but some systems ask the companies in it.
            .ca_tls_config(CaTlsConfig::embedded().with_extra_roots(roots.clone()))
            .transport_config(transport.clone())
            .alpns(vec![wire::PROTOCOL.to_vec()])
            .bind_addr(SocketAddr::from(([0, 0, 0, 0], port)))
    };
    let key = book.key()?;
    for port in [book.port(), 0] {
        let builder = start(port).map_err(io::Error::other)?.secret_key(key.clone());
        match builder.bind().await {
            Ok(endpoint) => {
                // An invitation needs to say where this computer is.
                let mut addresses = endpoint.watch_addr();
                let known = async { while addresses.get().is_empty() && addresses.updated().await.is_ok() {} };
                let _ = timeout(Duration::from_secs(2), known).await;
                return Ok(endpoint);
            }
            // Another program may have that port, or another window of Yonder.
            Err(_) if port != 0 => {}
            Err(e) => return Err(io::Error::other(format!("Sharing can't start: {e}"))),
        }
    }
    Err(io::ErrorKind::AddrInUse.into())
}

async fn greet_friends(inner: Arc<Inner>) {
    let ids: Vec<EndpointId> = hold(&inner.book).friends().iter().map(|f| f.id).collect();
    let mut all = tokio::task::JoinSet::new();
    for id in ids {
        let inner = inner.clone();
        all.spawn(async move { _ = timeout(SOON, inner.say_hello(id)).await });
    }
    all.join_all().await;
}

/// Friends hear where this computer is now, at the start and whenever it gets into another network. So they also know
/// that a transfer which broke off can go on.
async fn tell_friends(inner: Arc<Inner>) {
    let mut addresses = inner.endpoint.watch_addr();
    loop {
        // Networks come up one after the other.
        tokio::time::sleep(Duration::from_secs(1)).await;
        while !matches!(futures_lite::future::poll_once(addresses.updated()).await, None | Some(Err(_))) {}
        greet_friends(inner.clone()).await;
        if addresses.updated().await.is_err() {
            return;
        }
    }
}

async fn watch_server(inner: Arc<Inner>) {
    let mut states = inner.endpoint.home_relay_status().stream();
    while let Some(all) = states.next().await {
        let now = match all.first() {
            Some(one) if one.is_connected() => Server::Reached,
            Some(one) => match (one.auth_denied_reason(), one.last_error()) {
                (Some(_), _) => Server::Failed("It wants another password".into()),
                (_, Some(e)) => Server::Failed(e.to_string()),
                _ => Server::Trying,
            },
            None => Server::Trying,
        };
        if std::mem::replace(&mut *hold(&inner.server), now.clone()) != now {
            inner.say(Event::Server);
        }
    }
}

/// Tells the network that this computer is there: by name if the person wants that, only by its key if there are
/// friends who may look for it, and not at all otherwise. Listens in every case.
async fn announce_all(inner: Arc<Inner>, mut wake: mpsc::UnboundedReceiver<()>) {
    let mut addresses = inner.endpoint.watch_addr().stream();
    loop {
        let (visible, name, friends) = {
            let book = hold(&inner.book);
            (*hold(&inner.visible), book.name(), !book.friends().is_empty())
        };
        let speaks = visible || friends;
        let new = hold(&inner.announcer).as_ref().is_none_or(|a| a.speaks != speaks);
        if new {
            *hold(&inner.announcer) = None;
            let lookup = MdnsAddressLookup::builder()
                .service_name(SERVICE)
                .advertise(speaks)
                .discovery_cadence(Duration::from_millis(1500))
                .build(inner.endpoint.id());
            // Without a network there is nobody to find. It is tried again when there is one.
            if let Ok(lookup) = lookup {
                let listener = tokio::spawn(listen(inner.clone(), lookup.clone()));
                *hold(&inner.announcer) = Some(Announcer { lookup, speaks, listener });
            }
        }
        if let Some(announcer) = hold(&inner.announcer).as_ref().filter(|a| a.speaks) {
            // The address that the rest of the world sees is nobody's business here.
            let own = inner.own_addresses().into_iter().filter(|a| is_near(a.ip()) || a.is_ipv6());
            let at = own.map(TransportAddr::Ip).collect();
            // Taking a text away again isn't possible, so there is always one.
            let (star, constellation) = name.into();
            let text = if visible { format!("1 {star} {constellation}") } else { "1".into() };
            let data = EndpointData::new(at).with_user_data(UserData::try_from(text).expect("it is short"));
            announcer.lookup.publish(&data);
        }
        tokio::select! {
            woken = wake.recv() => if woken.is_none() { return },
            changed = addresses.next() => if changed.is_none() { return },
        }
    }
}

async fn listen(inner: Arc<Inner>, lookup: MdnsAddressLookup) {
    let mut events = lookup.subscribe().await;
    drop(lookup);
    while let Some(event) = events.next().await {
        match event {
            DiscoveryEvent::Discovered { endpoint_info: info, .. } => {
                // Only addresses in this network. A stranger could name any server, and it would be contacted.
                let own = inner.own_addresses();
                let beside = |a: &&SocketAddr| is_beside(a.ip(), &own);
                let at: Vec<SocketAddr> = info.data.ip_addrs().filter(beside).copied().take(16).collect();
                let name = info.data.user_data().and_then(|text| {
                    let mut parts = text.as_ref().strip_prefix("1 ")?.split(' ').map(str::parse::<u8>);
                    Name::try_from((parts.next()?.ok()?, parts.next()?.ok()?)).ok()
                });
                let mut seen = hold(&inner.seen);
                // Nobody has a use for hundreds, and someone may pretend to be that many.
                if seen.len() < 200 || seen.contains_key(&info.endpoint_id) {
                    seen.insert(info.endpoint_id, Seen { name, at });
                }
            }
            DiscoveryEvent::Expired { endpoint_id } => _ = hold(&inner.seen).remove(&endpoint_id),
            _ => continue,
        }
        inner.say(Event::People);
    }
}

async fn answer_all(inner: Arc<Inner>) {
    while let Some(incoming) = inner.endpoint.accept().await {
        let inner = inner.clone();
        tokio::spawn(async move {
            let _ = inner.greet(incoming).await;
        });
    }
}

/// What to say if the other side doesn't want to
pub(crate) fn refusal(no: No, name: &str) -> io::Error {
    io::Error::other(match no {
        No::Stranger => format!("{name} doesn't have you as a friend, or not any more"),
        No::Busy => format!("{name} can't be asked right now. Try again a little later"),
        No::Declined => format!("{name} said no"),
        No::Room => format!("{name} has too little room for it"),
        No::Invitation => "This invitation was used already, or is too old".to_string(),
    })
}

pub(crate) async fn soon<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(SOON, work).await.unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut)))
}

/// Says that nothing more comes, and waits a moment until that has arrived.
pub(crate) async fn finish(mut to: SendStream) {
    if to.finish().is_ok() {
        let _ = timeout(Duration::from_secs(3), to.stopped()).await;
    }
}

impl Inner {
    pub fn say(&self, event: Event) {
        (self.tell)(event)
    }

    pub fn number(&self) -> u64 {
        self.next.fetch_add(1, Relaxed)
    }

    fn own_addresses(&self) -> Vec<SocketAddr> {
        self.endpoint.addr().ip_addrs().copied().take(12).collect()
    }

    pub fn my_name(&self) -> Name {
        hold(&self.book).name()
    }

    pub async fn connect(&self, id: EndpointId) -> io::Result<Connection> {
        let friend = hold(&self.book).friend(&id).cloned();
        let mut at: HashSet<SocketAddr> = friend.iter().flat_map(|f| f.at.clone()).collect();
        at.extend(hold(&self.seen).get(&id).into_iter().flat_map(|s| s.at.clone()));
        let name = friend.map_or("This person".to_string(), |f| f.shown());
        self.connect_to(id, at, true, &name).await
    }

    async fn connect_to(
        &self,
        id: EndpointId,
        at: impl IntoIterator<Item = SocketAddr>,
        far: bool,
        name: &str,
    ) -> io::Result<Connection> {
        let relay = self.relay.clone().filter(|_| far).map(TransportAddr::Relay);
        let address = EndpointAddr::from_parts(id, at.into_iter().map(TransportAddr::Ip).chain(relay));
        let unreachable = || {
            let more = match self.relay {
                Some(_) => "",
                None => " Without a relay server, only people on the same network can be reached.",
            };
            let text = format!("{name} can't be reached. Yonder has to be open there, with sharing on.{more}");
            io::Error::new(io::ErrorKind::HostUnreachable, text)
        };
        if address.is_empty() {
            return Err(unreachable());
        }
        match timeout(SOON, self.endpoint.connect(address, wire::PROTOCOL)).await {
            Ok(Ok(connection)) => Ok(connection),
            _ => Err(unreachable()),
        }
    }

    /// Remembers where a friend was reached.
    fn note(&self, id: EndpointId, name: Name, told: Vec<SocketAddr>, connection: &Connection) {
        let mut at: Vec<SocketAddr> = connection
            .paths()
            .iter()
            .filter_map(|p| match p.remote_addr() {
                TransportAddr::Ip(at) => Some(*at),
                _ => None,
            })
            .collect();
        at.extend(told.into_iter().take(12));
        let mut known = HashSet::new();
        at.retain(|a| known.insert(*a));
        at.truncate(12);
        let _ = hold(&self.book).update(&id, |f| (f.name, f.at) = (name, at));
        hold(&self.there).insert(id, Instant::now());
        self.say(Event::People);
    }

    async fn say_hello(&self, id: EndpointId) -> io::Result<()> {
        let connection = self.connect(id).await?;
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        let hello = Hello { name: self.my_name(), at: self.own_addresses() };
        write(&mut to, &Ask::Hello(hello)).await?;
        match read::<Reply<Hello>>(&mut from, SMALL).await? {
            Ok(hello) => self.note(id, hello.name, hello.at, &connection),
            Err(no) => return Err(refusal(no, "This person")),
        }
        connection.close(wire::DONE.into(), b"");
        Ok(())
    }

    /// Asks the person, and waits for as long as the other side does.
    async fn ask(&self, id: EndpointId, name: Name, stars: Option<[&'static str; 3]>, mine: bool) -> bool {
        let (number, (to, from)) = (self.number(), oneshot::channel());
        hold(&self.waiting).insert(number, Waiting::Question(to));
        // Takes the question away as well if nobody waits for the answer any more.
        struct Open<'a>(&'a Inner, u64);
        impl Drop for Open<'_> {
            fn drop(&mut self) {
                if hold(&self.0.waiting).remove(&self.1).is_some() {
                    self.0.say(Event::Over(self.1));
                }
            }
        }
        let _open = Open(self, number);
        self.say(Event::Question(Question { number, id, name, stars, mine }));
        matches!(timeout(PATIENCE, from).await, Ok(Ok(true)))
    }

    fn make_friends(&self, id: EndpointId, name: Name, connection: &Connection) -> io::Result<()> {
        hold(&self.book).add(id, name, Vec::new())?;
        self.note(id, name, Vec::new(), connection);
        let _ = self.announce.send(());
        Ok(())
    }

    async fn meet(&self, id: EndpointId) -> io::Result<()> {
        let (name, at) = match hold(&self.seen).get(&id) {
            Some(seen) => (seen.name.map_or("This person".into(), |n| n.to_string()), seen.at.clone()),
            None => ("This person".to_string(), Vec::new()),
        };
        let connection = self.connect_to(id, at, false, &name).await?;
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        let mine: [u8; 32] = random();
        let sealed = *blake3::hash(&mine).as_bytes();
        write(&mut to, &Ask::Meet { name: self.my_name(), sealed }).await?;
        let (their_name, theirs) =
            soon(read::<Reply<(Name, [u8; 32])>>(&mut from, SMALL)).await?.map_err(|no| refusal(no, &name))?;
        write(&mut to, &mine).await?;
        let stars = stars(&self.endpoint.id(), &id, &mine, &theirs);
        self.agree(&connection, to, from, their_name, stars, true).await
    }

    /// Both people look at the stars and say yes, or one of them says no.
    async fn agree(
        &self,
        connection: &Connection,
        mut to: SendStream,
        mut from: RecvStream,
        name: Name,
        stars: [&'static str; 3],
        first: bool,
    ) -> io::Result<()> {
        let id = connection.remote_id();
        let (mut mine, mut theirs) = (None, None);
        {
            let mut asked = pin!(self.ask(id, name, Some(stars), first));
            let mut heard = pin!(read::<bool>(&mut from, SMALL));
            while (mine.is_none() || theirs.is_none()) && mine != Some(false) && theirs != Some(false) {
                tokio::select! {
                    yes = &mut asked, if mine.is_none() => {
                        write(&mut to, &yes).await?;
                        mine = Some(yes);
                    }
                    yes = &mut heard, if theirs.is_none() => theirs = Some(yes.unwrap_or(false)),
                    _ = tokio::time::sleep(PATIENCE + SOON) => theirs = Some(false),
                }
            }
        }
        let friends = mine == Some(true) && theirs == Some(true);
        if friends {
            self.make_friends(id, name, connection)?;
        } else if mine != Some(true) && !first {
            hold(&self.turned_away).insert(id, Instant::now());
        }
        finish(to).await;
        // Whoever said no doesn't have to be told.
        if mine != Some(false) {
            self.say(Event::Met { name, friends });
        }
        Ok(())
    }

    async fn join(&self, invite: Invite) -> io::Result<Name> {
        let connection = self.connect_to(invite.id, invite.at.clone(), true, "The person who invited you").await?;
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        write(&mut to, &Ask::Invited { name: self.my_name(), token: invite.token }).await?;
        let reply = timeout(PATIENCE + SOON, read::<Reply<Name>>(&mut from, SMALL));
        let reply = reply.await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        let name = reply.map_err(|no| refusal(no, "The person who invited you"))?;
        self.make_friends(invite.id, name, &connection)?;
        write(&mut to, &true).await?;
        finish(to).await;
        Ok(name)
    }

    /// Someone connects. Until it is clear who they are, they get little time and no room.
    async fn greet(self: Arc<Self>, incoming: Incoming) -> io::Result<()> {
        let own = self.own_addresses();
        let near = matches!(incoming.remote_addr(), IncomingAddr::Ip(at) if is_beside(at.ip(), &own));
        let connection = soon(async { incoming.accept().map_err(lost)?.await.map_err(lost) }).await?;
        let id = connection.remote_id();
        let friend = hold(&self.book).friend(&id).cloned();
        let _place = match friend {
            None => Some(self.strangers.try_acquire().map_err(|_| io::Error::from(io::ErrorKind::ResourceBusy))?),
            Some(_) => None,
        };
        let (mut to, mut from) = soon(async { connection.accept_bi().await.map_err(lost) }).await?;
        let most = if friend.is_some() { 1 << 20 } else { SMALL };
        match soon(read::<Ask>(&mut from, most)).await? {
            Ask::Meet { name, sealed } => {
                // Someone who is a friend already may have lost this one, and wants to begin again.
                let visible = near && *hold(&self.visible);
                if !visible || !self.may_ask(&id) {
                    write(&mut to, &Reply::<()>::Err(No::Busy)).await?;
                    finish(to).await;
                    return Ok(());
                }
                let mine: [u8; 32] = random();
                write(&mut to, &Reply::Ok((self.my_name(), mine))).await?;
                let theirs = soon(read::<[u8; 32]>(&mut from, SMALL)).await?;
                if *blake3::hash(&theirs).as_bytes() != sealed {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let stars = stars(&id, &self.endpoint.id(), &theirs, &mine);
                self.agree(&connection, to, from, name, stars, false).await
            }
            Ask::Invited { name, token } => {
                if !hold(&self.book).is_invited(&token) {
                    write(&mut to, &Reply::<Name>::Err(No::Invitation)).await?;
                    finish(to).await;
                    return Ok(());
                }
                // They may go away while the person thinks about it.
                let yes = tokio::select! {
                    yes = self.ask(id, name, None, false) => yes,
                    _ = connection.closed() => return Ok(()),
                };
                if !yes {
                    write(&mut to, &Reply::<Name>::Err(No::Declined)).await?;
                    finish(to).await;
                    return Ok(());
                }
                hold(&self.book).use_up(&token)?;
                write(&mut to, &Reply::Ok(self.my_name())).await?;
                if soon(read::<bool>(&mut from, SMALL)).await? {
                    self.make_friends(id, name, &connection)?;
                    self.say(Event::Met { name, friends: true });
                }
                Ok(())
            }
            Ask::Hello(hello) if friend.is_some() => {
                self.note(id, hello.name, hello.at, &connection);
                write(&mut to, &Reply::Ok(Hello { name: self.my_name(), at: self.own_addresses() })).await?;
                finish(to).await;
                Ok(())
            }
            Ask::Offer(offer) if let Some(friend) = friend => self.offered(friend, offer, connection, to, from).await,
            Ask::Hello(_) | Ask::Offer(_) => {
                write(&mut to, &Reply::<()>::Err(No::Stranger)).await?;
                finish(to).await;
                Ok(())
            }
        }
    }

    /// Whether a stranger can put a question to the person now
    fn may_ask(&self, id: &EndpointId) -> bool {
        let mut away = hold(&self.turned_away);
        away.retain(|_, at| at.elapsed() < COOL_DOWN);
        // After several strangers were turned away, it is quiet for a while.
        let open = hold(&self.waiting).values().filter(|w| matches!(w, Waiting::Question(_))).count();
        !away.contains_key(id) && away.len() < 5 && open < MOST_QUESTIONS
    }

    async fn offered(
        &self,
        friend: Friend,
        offer: Offer,
        connection: Connection,
        to: SendStream,
        from: RecvStream,
    ) -> io::Result<()> {
        self.note(friend.id, offer.name, Vec::new(), &connection);
        let link = Link { connection: connection.clone(), to, from, offer: offer.clone() };
        // It broke off a moment ago, and was already agreed to.
        let back = hold(&self.broken).remove(&(friend.id, offer.token));
        let link = match back {
            None => link,
            Some(back) => match back.send(link) {
                Ok(()) => return Ok(()),
                Err(link) => link,
            },
        };
        let number = self.number();
        let offers = {
            let mut waiting = hold(&self.waiting);
            let mine = |w: &&Waiting| matches!(w, Waiting::Offer { from, .. } if *from == friend.id);
            let offers = waiting.values().filter(mine).count();
            if offers < 5 {
                waiting.insert(number, Waiting::Offer { link: Box::new(link), from: friend.id });
                None
            } else {
                Some(link)
            }
        };
        if let Some(mut link) = offers {
            write(&mut link.to, &Reply::<()>::Err(No::Busy)).await?;
            finish(link.to).await;
            return Ok(());
        }
        let Offer { tops, top_count, files, bytes, .. } = offer;
        self.say(Event::Offer(Offered { number, from: friend, tops, top_count, files, bytes }));
        // The friend may think better of it.
        connection.closed().await;
        if hold(&self.waiting).remove(&number).is_some() {
            self.say(Event::Over(number));
        }
        Ok(())
    }
}

/// The same three on both sides, whoever asked first
fn stars(first: &EndpointId, second: &EndpointId, a: &[u8; 32], b: &[u8; 32]) -> [&'static str; 3] {
    let mut sum = blake3::Hasher::new_derive_key("yonder 2026 the stars both people see");
    for part in [first.as_bytes(), second.as_bytes(), a, b] {
        sum.update(part);
    }
    names::check(sum.finalize().as_bytes())
}
