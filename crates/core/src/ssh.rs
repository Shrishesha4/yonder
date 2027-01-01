//! Reaching servers through the `ssh` program that is already on this computer.
//!
//! That way everything in `~/.ssh/config` works as it does in a terminal: jump hosts, agents, hardware keys,
//! known hosts. Yonder itself never sees a private key, and never stores a password.

use crate::config::Storage;
use crate::fs::Fs;
use crate::guard::{Guarded, Locks};
use crate::local::Local;
use crate::place::{Source, valid_host};
use crate::s3::Key;
use crate::script::{LONGEST, Script, on_a_leash};
use crate::sftp::Sftp;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use zeroize::Zeroizing;

/// A server named in the SSH configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub address: Option<String>,
    pub user: Option<String>,
}

/// Lists the servers in an SSH configuration and the files it includes. Patterns like `*.example.com` are left out,
/// and so are the usual code hosts, which have no files to show.
pub fn hosts(config: &Path) -> Vec<Host> {
    let mut found = Vec::new();
    let mut open = Vec::new();
    read_config(config, 0, &mut found, &mut open);
    found.retain(|h: &Host| {
        let address = h.address.as_deref().unwrap_or(&h.name);
        h.user.as_deref() != Some("git")
            && ![
                "github.com",
                "ssh.github.com",
                "gitlab.com",
                "altssh.gitlab.com",
                "bitbucket.org",
                "ssh.dev.azure.com",
            ]
            .contains(&address)
    });
    found
}

/// `open` holds the servers whose section we are in. An included file starts inside the section that includes it.
fn read_config(path: &Path, depth: usize, found: &mut Vec<Host>, open: &mut Vec<usize>) {
    if depth > 8 {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for line in text.lines() {
        let line = line.trim();
        let Some(split) = line.find(|c: char| c.is_whitespace() || c == '=') else { continue };
        if line.starts_with('#') {
            continue;
        }
        let value = line[split..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        let words = words(value);
        let Some(first) = words.first() else { continue };
        match line[..split].to_ascii_lowercase().as_str() {
            "host" => {
                open.clear();
                for name in words.iter().filter(|w| !w.contains(['*', '?', '!']) && valid_host(w)) {
                    let at = found.iter().position(|h| h.name == *name).unwrap_or_else(|| {
                        found.push(Host { name: name.clone(), address: None, user: None });
                        found.len() - 1
                    });
                    open.push(at);
                }
            }
            "match" => open.clear(),
            // As in ssh, the first value counts.
            "hostname" => open.iter().for_each(|&i| _ = found[i].address.get_or_insert(first.clone())),
            "user" => open.iter().for_each(|&i| _ = found[i].user.get_or_insert(first.clone())),
            "include" => {
                for pattern in &words {
                    for file in included(pattern, path) {
                        read_config(&file, depth + 1, found, open);
                    }
                }
            }
            _ => {}
        }
    }
}

fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted && word.is_empty() => break,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The files an `Include` line means. Only the last part of the path may hold `*` and `?`, which covers what people use.
fn included(pattern: &str, from: &Path) -> Vec<PathBuf> {
    let path = match pattern.strip_prefix("~/") {
        Some(rest) => crate::config::home().join(rest),
        None => from.parent().unwrap_or(Path::new("/")).join(pattern),
    };
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return Vec::new() };
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let filter = crate::filter::Filter::parse(&format!("name:\"{name}\""), 0);
    let Some(dir) = path.parent() else { return Vec::new() };
    let Ok(listing) = Local.list(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = (0..listing.len())
        .filter(|&i| !listing.entries[i].is_hidden() && filter.matches(&listing, i, &()))
        .map(|i| dir.join(listing.name(i)))
        .collect();
    files.sort();
    files
}

/// Something ssh or sudo wants to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub place: String,
    pub text: String,
    pub kind: QuestionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestionKind {
    /// A password, a passphrase or a code
    Secret,
    /// The administrator password, for sudo
    Sudo,
    /// Yes or no, such as whether to trust a new server
    Confirm,
}

/// Puts a question to the person. Waits for the answer. None means they gave up.
pub type Ask = Arc<dyn Fn(Question) -> Option<Zeroizing<String>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct Options {
    /// Another configuration file than `~/.ssh/config`.
    pub config: Option<PathBuf>,
    /// Run copies over the connection that is already open, so they start at once and ask for nothing.
    pub reuse: bool,
    /// The storage accounts there are
    pub storages: Vec<Storage>,
}

/// Finds the key for a storage account, wherever it is kept.
pub type Keys = Arc<dyn Fn(&Storage) -> io::Result<Key> + Send + Sync>;

/// What a connection is for. Large copies get their own, so that browsing stays quick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Browse,
    Transfer,
}

type Slot = Arc<Mutex<Option<Arc<dyn Fs>>>>;

/// All open connections.
pub struct Hub {
    /// Tells this hub's sockets from those of other running Yonders.
    id: String,
    options: Mutex<Options>,
    ask: Ask,
    slots: Mutex<HashMap<(Source, Lane), Slot>>,
    askpass: Option<askpass::Server>,
    local: Arc<dyn Fs>,
    keys: Mutex<Keys>,
    /// The places that are read-only
    pub locks: Locks,
    /// The places that are turned off, which Yonder doesn't connect to
    pub off: Locks,
}

impl Hub {
    pub fn new(options: Options, ask: Ask) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
        let askpass = askpass::Server::start(ask.clone(), &id).ok();
        let keys: Keys = Arc::new(|storage| crate::s3::key_of_profile(storage.profile.as_deref().unwrap_or("default")));
        Self {
            id,
            options: Mutex::new(options),
            ask,
            slots: Mutex::default(),
            askpass,
            local: Arc::new(Local),
            keys: Mutex::new(keys),
            locks: Locks::default(),
            off: Locks::default(),
        }
    }

    pub fn set_keys(&self, keys: Keys) {
        *self.keys.lock() = keys;
    }

    pub fn set_options(&self, options: Options) {
        *self.options.lock() = options;
    }

    /// The files of `source`. Connects first if needed, which can take a while and ask questions.
    pub fn fs(&self, source: &Source, lane: Lane) -> io::Result<Arc<dyn Fs>> {
        if *source == Source::LOCAL {
            return Ok(self.local.clone());
        }
        self.allowed(source)?;
        // Administrator mode asks for a password, so it keeps to one connection. The others don't get in their own way.
        let lane = if source.is_root() || source.host().is_none() { Lane::Browse } else { lane };
        let slot = self.slots.lock().entry((source.clone(), lane)).or_default().clone();
        // Whoever comes second waits here, instead of connecting twice.
        let mut slot = slot.lock();
        if let Some(fs) = slot.as_ref().filter(|fs| fs.lost().is_none()) {
            return Ok(fs.clone());
        }
        let inner: Arc<dyn Fs> = match source {
            Source::Docker { .. } => Arc::new(crate::docker::Docker::connect(source.clone())?),
            Source::S3 { account } => {
                let storage = self.options.lock().storages.iter().find(|s| *s.name == **account).cloned();
                let storage = storage.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("There is no storage named {account} in the settings"),
                    )
                })?;
                let key = (self.keys.lock().clone())(&storage)?;
                Arc::new(crate::s3::S3::connect(&storage, key)?)
            }
            _ => Arc::new(self.connect(source)?),
        };
        let fs: Arc<dyn Fs> = Arc::new(Guarded { inner, locks: self.locks.clone() });
        *slot = Some(fs.clone());
        Ok(fs)
    }

    /// Fails for places that are turned off.
    fn allowed(&self, source: &Source) -> io::Result<()> {
        if !self.off.has(source) {
            return Ok(());
        }
        let text = format!("{} is turned off in Yonder. Turn it on again in the sidebar to go there.", source.label());
        Err(io::Error::new(io::ErrorKind::ConnectionRefused, text))
    }

    /// The connection, if it is open.
    pub fn open(&self, source: &Source) -> Option<Arc<dyn Fs>> {
        if *source == Source::LOCAL {
            return Some(self.local.clone());
        }
        let slot = self.slots.lock().get(&(source.clone(), Lane::Browse))?.clone();
        let fs = slot.try_lock()?.clone()?;
        fs.lost().is_none().then_some(fs)
    }

    pub fn is_open(&self, source: &Source) -> bool {
        self.open(source).is_some()
    }

    /// Lets go of a server's connections. Work that still uses them finishes first.
    pub fn close(&self, place: &Source) {
        self.slots.lock().retain(|(source, _), _| !source.same_machine(place));
    }

    /// Whether scripts can run where these files are.
    pub fn has_shell(&self, source: &Source) -> bool {
        match source {
            Source::Local { root } => cfg!(unix) && !root,
            Source::Ssh { root, .. } => !root,
            Source::Docker { .. } => true,
            Source::S3 { .. } => false,
        }
    }

    /// Whether a script starts without signing in once more
    pub fn runs_at_once(&self, source: &Source) -> bool {
        self.has_shell(source) && (source.host().is_none() || (cfg!(unix) && self.options.lock().reuse))
    }

    /// Runs a script where the files are. Names and other things from outside must have gone through [`quote`].
    pub fn script(&self, source: &Source, script: &str) -> io::Result<Script> {
        let unable = || io::Error::new(io::ErrorKind::Unsupported, "Commands can't run there");
        if !self.has_shell(source) {
            return Err(unable());
        }
        self.allowed(source)?;
        let script = on_a_leash(script);
        if script.len() > LONGEST {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "That is too much for one command"));
        }
        let command = match source {
            Source::Local { .. } => {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", &script]);
                command
            }
            Source::Ssh { host, .. } => {
                if !valid_host(host) {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "That isn't a server's name"));
                }
                let mut command = self.ssh(host);
                if let Some(askpass) = &self.askpass {
                    askpass.attach(&mut command, host);
                }
                // The login shell there can be any. Letters and digits mean the same to all of them.
                use base64::Engine;
                let script = base64::engine::general_purpose::STANDARD.encode(script);
                command.args(["--", host]).arg(format!("exec /bin/sh -c 'eval \"$(echo {script} | base64 -d)\"'"));
                command
            }
            Source::Docker { .. } => {
                let mut command = crate::docker::exec(source, &["-i"])?;
                command.args(["/bin/sh", "-c", &script]);
                command
            }
            Source::S3 { .. } => return Err(unable()),
        };
        Script::start(command, source)
    }

    /// Runs a script as the administrator, and tells every line that it writes. Asks for the password if sudo wants one.
    /// Names and other things from outside must have gone through [`quote`].
    pub fn script_as_root(&self, source: &Source, script: &str, tell: &dyn Fn(&str)) -> io::Result<()> {
        use base64::Engine;
        let code = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        // Letters and digits mean the same to every shell on the way.
        let script = format!("script=$(echo {} | base64 -d); {SUDO_SCRIPT}", code(script));
        let mut command = match source {
            Source::Local { .. } if cfg!(unix) => {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", &script]);
                command
            }
            Source::Ssh { host, .. } if valid_host(host) => {
                let mut command = self.ssh(host);
                if let Some(askpass) = &self.askpass {
                    askpass.attach(&mut command, host);
                }
                command
                    .args(["--", host])
                    .arg(format!("exec /bin/sh -c 'eval \"$(echo {} | base64 -d)\"'", code(&script)));
                command
            }
            _ => return Err(io::Error::new(io::ErrorKind::Unsupported, "There is no administrator there")),
        };
        self.allowed(source)?;
        self.locks.check(source)?;
        let root = source.with_root(true);
        let (running, input, output, said) = self.begin(&mut command, &root)?;
        BufReader::new(output).lines().map_while(Result::ok).for_each(|line| tell(&line));
        drop(input);
        let child = running.0.lock().take();
        if child.is_some_and(|mut c| c.wait().is_ok_and(|status| status.success())) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        Err(io::Error::other(explain(&said.lock(), &root)))
    }

    /// Ends administrator mode everywhere, or for one place.
    pub fn end_root(&self, source: &Source) {
        self.slots.lock().remove(&(source.with_root(true), Lane::Browse));
    }

    fn connect(&self, source: &Source) -> io::Result<Sftp> {
        let mut command = match source {
            Source::Local { .. } => {
                if cfg!(windows) {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Windows has no sudo for files. Start Yonder as administrator instead.",
                    ));
                }
                let mut command = Command::new("/bin/sh");
                command.args(["-c", SUDO]);
                command
            }
            Source::Ssh { host, root } => {
                if !valid_host(host) {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "That isn't a server's name"));
                }
                let mut command = self.ssh(host);
                if let Some(askpass) = &self.askpass {
                    askpass.attach(&mut command, host);
                }
                if *root {
                    command.args(["--", host]).arg(format!("exec /bin/sh -c '{SUDO}'"));
                } else {
                    command.args(["-s", "--", host, "sftp"]);
                }
                command
            }
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        let (running, input, output, said) = self.begin(&mut command, source)?;
        let place = source.clone();
        let why = move || {
            // The program's last words can arrive a moment after its output ends.
            std::thread::sleep(std::time::Duration::from_millis(50));
            explain(&said.lock(), &place)
        };
        Sftp::connect(source.clone(), output, input, why, Box::new(running))
    }

    /// Starts a program, and lets it through sudo if it is to be the administrator's.
    fn begin(&self, command: &mut Command, source: &Source) -> io::Result<(Running, ChildStdin, ChildStdout, Said)> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000); // No console window
        let mut child = command.spawn().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::new(e.kind(), "The ssh program isn't installed on this computer"),
            _ => e,
        })?;
        let (mut input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let errors = child.stderr.take().unwrap();
        let running = Running(Mutex::new(Some(child)));
        let said = Arc::new(Mutex::new(Vec::<String>::new()));

        if source.is_root() {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let (ask, place, log) = (self.ask.clone(), source.label(), said.clone());
            // sudo asks on the error channel, so one thread listens there from the start.
            let (answers_tx, answers) = crossbeam_channel::unbounded::<Zeroizing<String>>();
            std::thread::spawn(move || sudo_talk(errors, &ask, &place, &log, &answers_tx, &tx));
            loop {
                crossbeam_channel::select! {
                    recv(answers) -> answer => if let Ok(answer) = answer { write_line(&mut input, &answer)? },
                    recv(rx) -> ready => match ready {
                        Ok(true) => break,
                        _ => {
                            running.stop();
                            return Err(io::Error::new(io::ErrorKind::PermissionDenied, explain(&said.lock(), source)));
                        }
                    }
                }
            }
        } else {
            let log = said.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(errors).lines().map_while(Result::ok) {
                    note(&log, line);
                }
            });
        }
        Ok((running, input, output, said))
    }

    /// The ssh command with everything but the server and what to run there.
    fn ssh(&self, host: &str) -> Command {
        let options = self.options.lock().clone();
        let mut command = Command::new("ssh");
        if let Some(config) = &options.config {
            command.arg("-F").arg(config);
        }
        for option in [
            "ConnectTimeout=15",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            // These belong to a terminal session, and would get in the way here.
            "RequestTTY=no",
            "RemoteCommand=none",
            "PermitLocalCommand=no",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
        ] {
            command.args(["-o", option]);
        }
        match runtime_dir() {
            Ok(dir) if options.reuse && cfg!(unix) => {
                command.args(["-o", "ControlMaster=auto", "-o", "ControlPersist=no", "-o"]);
                // By the server's name in the configuration, not its address: two names for one server can have different
                // keys and rules, and one must not ride on the login of the other.
                let name = &crate::cache::Shelf::key(&[&host])[..16];
                command.arg(format!("ControlPath={}/{}-{name}", dir.display(), self.id));
            }
            _ => {
                command.args(["-o", "ControlMaster=no", "-o", "ControlPath=none"]);
            }
        }
        command
    }

    /// What the ssh program makes of the configuration for a server. Connects to nothing.
    pub fn explain_host(&self, host: &str) -> io::Result<String> {
        if !valid_host(host) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "That isn't a server's name"));
        }
        let out = self.ssh(host).args(["-G", "--", host]).stdin(Stdio::null()).output()?;
        if !out.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// A terminal command that opens a shell in a folder of a container.
    pub fn container_command(&self, source: &Source, dir: &Path) -> Option<String> {
        let Source::Docker { name, root } = source else { return None };
        let program = crate::programs::docker().filter(|_| valid_host(name))?;
        let user = if *root { "-u 0 " } else { "" };
        // The folder may be gone by then, which is no reason to have no shell.
        let inside = format!(
            "cd {} 2>/dev/null; [ -x /bin/bash ] && exec /bin/bash; exec /bin/sh",
            quote(&dir.to_string_lossy())
        );
        Some(format!(
            "{} exec -it {user}{} /bin/sh -c {}",
            quote(&program.to_string_lossy()),
            quote(name),
            quote(&inside)
        ))
    }

    /// A terminal command that opens a shell in a folder on a server.
    pub fn shell_command(&self, host: &str, dir: &Path) -> Option<String> {
        if !valid_host(host) {
            return None;
        }
        let config = self.options.lock().config.clone();
        let config = config.map(|c| format!("-F {} ", quote(&c.to_string_lossy()))).unwrap_or_default();
        let inside = format!("cd {} && exec \"${{SHELL:-/bin/sh}}\" -l", quote(&dir.to_string_lossy()));
        Some(format!("ssh {config}-t -- {} {}", quote(host), quote(&inside)))
    }
}

/// Safe to put in a shell command, whatever it holds.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn write_line(input: &mut ChildStdin, text: &str) -> io::Result<()> {
    let mut line = Zeroizing::new(Vec::with_capacity(text.len() + 1));
    line.extend_from_slice(text.as_bytes());
    line.push(b'\n');
    input.write_all(&line)?;
    input.flush()
}

/// Runs `$script` as root, unless this is root already. First without a password, for servers set up that way.
const SUDO_SCRIPT: &str = "if [ \"$(id -u)\" = 0 ]; then echo yonder-ready >&2; exec /bin/sh -c \"$script\"; fi; \
command -v sudo >/dev/null || { echo \"sudo is not installed\" >&2; exit 127; }; \
if sudo -n -- /bin/sh -c true </dev/null >/dev/null 2>&1; then echo yonder-ready >&2; exec sudo -n -- /bin/sh -c \"$script\"; fi; \
exec sudo -S -p yonder-sudo-password: -- /bin/sh -c \"echo yonder-ready >&2; exec /bin/sh -c \\\"\\$0\\\"\" \"$script\"";

const PROMPT: &str = "yonder-sudo-password:";
const READY: &str = "yonder-ready";

/// Finds the server's own SFTP program and runs it as root. First without a password, for servers set up that way.
/// It goes between single quotes, so it can't hold any.
const SUDO: &str = "for p in /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server /usr/lib/ssh/sftp-server \
/usr/libexec/sftp-server /usr/lib/sftp-server /usr/lib/misc/sftp-server /usr/local/libexec/sftp-server \
/run/current-system/sw/libexec/sftp-server; do [ -x \"$p\" ] && break; p=; done; \
[ -n \"$p\" ] || { echo \"No sftp-server program found\" >&2; exit 127; }; \
command -v sudo >/dev/null || { echo \"sudo is not installed\" >&2; exit 127; }; \
if sudo -n -- \"$p\" </dev/null >/dev/null 2>&1; then echo yonder-ready >&2; exec sudo -n -- \"$p\"; fi; \
exec sudo -S -p yonder-sudo-password: -- /bin/sh -c \"echo yonder-ready >&2; exec \\\"\\$0\\\"\" \"$p\"";

/// Listens to sudo, passes its questions on, and says when it let us in.
fn sudo_talk(
    errors: impl Read,
    ask: &Ask,
    place: &str,
    log: &Mutex<Vec<String>>,
    answers: &crossbeam_channel::Sender<Zeroizing<String>>,
    ready: &crossbeam_channel::Sender<bool>,
) {
    let mut errors = BufReader::new(errors);
    let mut line = Vec::new();
    let mut tries = 0;
    let mut waiting = true;
    let mut byte = [0];
    // The question doesn't end its line, so go byte by byte.
    while let Ok(1) = errors.read(&mut byte) {
        if byte[0] == b'\n' {
            let text = String::from_utf8_lossy(&line).trim().to_string();
            line.clear();
            if waiting && text.ends_with(READY) {
                waiting = false;
                let _ = ready.send(true);
            } else {
                note(log, text);
            }
            continue;
        }
        line.push(byte[0]);
        if waiting && line.ends_with(PROMPT.as_bytes()) {
            line.clear();
            let text = if tries == 0 { "Administrator password" } else { "That wasn't right. Try again" };
            tries += 1;
            match ask(Question { place: place.into(), text: text.into(), kind: QuestionKind::Sudo }) {
                Some(password) => _ = answers.send(password),
                None => {
                    log.lock().clear();
                    note(log, "Administrator mode was cancelled".into());
                    let _ = ready.send(false);
                    return;
                }
            }
        }
    }
    if waiting {
        note(log, String::from_utf8_lossy(&line).trim().to_string());
        let _ = ready.send(false);
    }
}

fn note(log: &Mutex<Vec<String>>, line: String) {
    let line = line.trim().to_string();
    if line.is_empty() {
        return;
    }
    let mut log = log.lock();
    if log.len() >= 20 {
        log.remove(0);
    }
    log.push(line);
}

/// Turns what ssh or sudo said last into one line for a person.
/// The same for a single line
pub fn explain_words(said: &str, source: &Source) -> String {
    explain(&[said.to_string()], source)
}

fn explain(said: &[String], source: &Source) -> String {
    let place = source.label();
    let all = said.join("\n").to_lowercase();
    let has = |text: &str| all.contains(text);
    if has("was cancelled") {
        "Administrator mode was cancelled".into()
    } else if has("host key verification failed") || has("remote host identification has changed") {
        if has("has changed") {
            format!("{place} isn't the server it was before: its key changed. Check why before you connect again.")
        } else {
            format!("{place} wasn't trusted, so Yonder didn't connect")
        }
    } else if has("permission denied (") || has("too many authentication failures") {
        format!("{place} refused the login. Check the user and the key in your SSH configuration.")
    } else if has("could not resolve hostname") {
        format!("The address of {place} wasn't found")
    } else if has("connection refused") {
        format!("{place} is reachable, but has no SSH there")
    } else if has("timed out") || has("not responding") {
        format!("{place} didn't answer")
    } else if has("no route to host") || has("network is unreachable") {
        format!("No way to {place}. Is the network or VPN on?")
    } else if has("incorrect password") {
        "The administrator password was wrong".into()
    } else if has("not in the sudoers file") || has("not allowed to") || has("may not run sudo") {
        format!("This user may not use sudo on {place}")
    } else if has("subsystem request failed") {
        format!("{place} doesn't offer file access (SFTP)")
    } else {
        match said.iter().rev().find(|l| !l.is_empty()) {
            Some(last) => format!("{place}: {last}"),
            None => format!("The connection to {place} was closed"),
        }
    }
}

/// What a program complained about last
type Said = Arc<Mutex<Vec<String>>>;

/// The program behind a connection.
struct Running(Mutex<Option<Child>>);

impl Running {
    fn stop(&self) {
        if let Some(mut child) = self.0.lock().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Its input is closed by now, which tells it to end. If copies still run over the same connection, it waits for
        // them. Don't hold anyone up meanwhile.
        if let Some(mut child) = self.0.get_mut().take() {
            std::thread::spawn(move || child.wait());
        }
    }
}

/// A private folder for sockets. Its path has to be short, because sockets allow only about 100 characters.
pub fn runtime_dir() -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let uid = unsafe { libc::getuid() };
        let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(dir) if cfg!(target_os = "linux") => PathBuf::from(dir).join("yonder"),
            _ => PathBuf::from(format!("/tmp/yonder-{uid}")),
        };
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        // Anyone can make a folder in /tmp, so make sure this one is ours and closed to others.
        let meta = std::fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} isn't safe to use", dir.display()),
            ));
        }
        Ok(dir)
    }
    #[cfg(not(unix))]
    {
        let dir = crate::config::cache_dir().join("run");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }
}

/// ssh asks for passwords by running a program. That program is Yonder itself, which passes the question on to the
/// window that is already open.
pub mod askpass {
    use super::*;

    const SOCKET: &str = "YONDER_ASKPASS_SOCKET";
    const TOKEN: &str = "YONDER_ASKPASS_TOKEN";
    const PLACE: &str = "YONDER_ASKPASS_PLACE";

    #[cfg(unix)]
    type Stream = std::os::unix::net::UnixStream;
    #[cfg(unix)]
    type Listener = std::os::unix::net::UnixListener;
    #[cfg(not(unix))]
    type Stream = std::net::TcpStream;
    #[cfg(not(unix))]
    type Listener = std::net::TcpListener;

    #[derive(Serialize, Deserialize)]
    struct Request {
        token: String,
        place: String,
        text: String,
        confirm: bool,
    }

    pub struct Server {
        address: String,
        token: String,
        program: PathBuf,
    }

    impl Server {
        pub fn start(ask: Ask, id: &str) -> io::Result<Self> {
            let program = std::env::current_exe()?;
            let token = random_token()?;
            #[cfg(unix)]
            let (listener, address) = {
                let path = runtime_dir()?.join(format!("ask-{id}"));
                let _ = std::fs::remove_file(&path); // Left by an earlier program with the same number
                (Listener::bind(&path)?, path.to_string_lossy().into_owned())
            };
            #[cfg(not(unix))]
            let _ = id;
            #[cfg(not(unix))]
            let (listener, address) = {
                let listener = Listener::bind("127.0.0.1:0")?;
                let address = listener.local_addr()?.to_string();
                (listener, address)
            };
            let expected = token.clone();
            std::thread::Builder::new().name("askpass".into()).spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (ask, expected) = (ask.clone(), expected.clone());
                    std::thread::spawn(move || answer(stream, &expected, &ask));
                }
            })?;
            Ok(Self { address, token, program })
        }

        pub fn attach(&self, command: &mut Command, place: &str) {
            command
                .env("SSH_ASKPASS", &self.program)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env(SOCKET, &self.address)
                .env(TOKEN, &self.token)
                .env(PLACE, place);
            // Older versions only ask this way if there is a display.
            if std::env::var_os("DISPLAY").is_none() {
                command.env("DISPLAY", ":0");
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            #[cfg(unix)]
            let _ = std::fs::remove_file(&self.address);
        }
    }

    fn random_token() -> io::Result<String> {
        let mut bytes = [0u8; 32];
        #[cfg(unix)]
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        #[cfg(not(unix))]
        for chunk in bytes.chunks_mut(8) {
            use std::hash::{BuildHasher, Hasher};
            // Each of these is seeded by the system's random numbers.
            let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
            chunk.copy_from_slice(&n.to_ne_bytes()[..chunk.len()]);
        }
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    fn answer(stream: Stream, token: &str, ask: &Ask) -> Option<()> {
        let mut line = String::new();
        BufReader::new(stream.try_clone().ok()?.take(64 * 1024)).read_line(&mut line).ok()?;
        let request: Request = serde_json::from_str(&line).ok()?;
        let same = request.token.len() == token.len()
            && request.token.bytes().zip(token.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0;
        if !same {
            return None;
        }
        let kind = if request.confirm { QuestionKind::Confirm } else { QuestionKind::Secret };
        let reply = ask(Question { place: request.place, text: request.text, kind })?;
        let mut stream = stream;
        stream.write_all(reply.as_bytes()).ok()?;
        stream.write_all(b"\n").ok()
    }

    /// Run by ssh in place of the app. Returns none if this is a normal start, and otherwise the exit code.
    pub fn run() -> Option<i32> {
        let address = std::env::var(SOCKET).ok()?;
        let token = std::env::var(TOKEN).ok()?;
        let text = std::env::args().nth(1)?;
        let asked = || -> io::Result<bool> {
            let confirm = std::env::var("SSH_ASKPASS_PROMPT").is_ok_and(|p| p == "confirm") || text.contains("(yes/no");
            let request =
                Request { token, place: std::env::var(PLACE).unwrap_or_default(), text: text.clone(), confirm };
            let mut stream = Stream::connect(&address)?;
            stream.write_all((serde_json::to_string(&request)? + "\n").as_bytes())?;
            let mut reply = Zeroizing::new(String::new());
            BufReader::new(stream).read_line(&mut reply)?;
            if !reply.ends_with('\n') {
                return Ok(false);
            }
            io::stdout().write_all(reply.as_bytes())?;
            Ok(true)
        };
        Some(if asked().unwrap_or(false) { 0 } else { 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_from_a_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        std::fs::create_dir(at("more")).unwrap();
        std::fs::write(
            at("config"),
            "Include more/*.conf\n# Host commented\nHost harbor lighthouse\n  HostName 10.0.0.5\n  User ada\n  User late\n\
             Host *.internal !x\n  User nobody\nHost=\"tower\"\n\tHostName=tower.example\nHost github.com\n  User git\n\
             Host work-git\n HostName github.com\nMatch host y\n  User z\nHost -oBad\nHost harbor\n  Port 22\n",
        )
        .unwrap();
        std::fs::write(at("more/a.conf"), "Host first\n  User eve\n").unwrap();
        std::fs::write(at("more/b.txt"), "Host never\n").unwrap();
        std::fs::write(at("more/loop.conf"), "Include loop.conf\n").unwrap();
        let found = hosts(&at("config"));
        let host = |name: &str, address: Option<&str>, user: Option<&str>| Host {
            name: name.into(),
            address: address.map(Into::into),
            user: user.map(Into::into),
        };
        assert_eq!(
            found,
            [
                host("first", None, Some("eve")),
                host("harbor", Some("10.0.0.5"), Some("ada")),
                host("lighthouse", Some("10.0.0.5"), Some("ada")),
                host("tower", Some("tower.example"), None),
            ]
        );
    }

    #[test]
    fn quoting_holds() {
        assert_eq!(quote("a'b; rm -rf /"), "'a'\\''b; rm -rf /'");
        assert!(!SUDO.contains('\''));
        let hub = Hub::new(Options::default(), Arc::new(|_| None));
        let command = hub.shell_command("harbor", Path::new("/a 'b'")).unwrap();
        // Let a real shell take it apart, with `ssh` replaced by a printer of its arguments.
        #[cfg(unix)]
        {
            let script = format!("ssh() {{ for a; do printf '%s\\n' \"$a\"; done; }}; {command}");
            let out = Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
            let args: Vec<String> = String::from_utf8(out.stdout).unwrap().lines().map(Into::into).collect();
            assert_eq!(args[..3], ["-t", "--", "harbor"]);
            assert_eq!(args[3], r#"cd '/a '\''b'\''' && exec "${SHELL:-/bin/sh}" -l"#);
        }
        assert!(hub.shell_command("-oProxyCommand=x", Path::new("/")).is_none());
    }

    #[test]
    fn errors_are_for_people() {
        let say = |t: &str| explain(&[t.into()], &Source::ssh("harbor"));
        assert!(say("ada@harbor: Permission denied (publickey).").contains("refused the login"));
        assert!(say("ssh: connect to host h port 22: Operation timed out").contains("didn't answer"));
        assert!(say("ada is not in the sudoers file.").contains("may not use sudo"));
        assert_eq!(say("Something new"), "harbor: Something new");
    }

    #[cfg(unix)]
    #[test]
    fn askpass_needs_the_token() {
        use std::os::unix::net::UnixStream;
        let ask: Ask = Arc::new(|q| Some(Zeroizing::new(format!("answer to {}", q.text))));
        let server = askpass::Server::start(ask, "test").unwrap();
        let mut command = Command::new("x");
        server.attach(&mut command, "harbor");
        let env = |name: &str| -> String {
            let (_, v) = command.get_envs().find(|(k, _)| *k == name).unwrap();
            v.unwrap().to_string_lossy().into_owned()
        };
        let talk = |token: &str| {
            let mut stream = UnixStream::connect(env("YONDER_ASKPASS_SOCKET")).unwrap();
            writeln!(stream, r#"{{"token":"{token}","place":"harbor","text":"why","confirm":false}}"#).unwrap();
            let mut reply = String::new();
            let _ = stream.read_to_string(&mut reply);
            reply
        };
        assert_eq!(talk(&env("YONDER_ASKPASS_TOKEN")), "answer to why\n");
        assert_eq!(talk("wrong"), "");
        assert_eq!(env("SSH_ASKPASS_REQUIRE"), "force");
    }
}
