//! Sets up a relay server for sharing on a server of the person's own: puts the program there, writes its settings, and
//! has the system run it. The program is iroh-relay and comes with Yonder's packages, see `packaging/relay`.

use crate::fs::Fs;
use crate::place::{Source, join};
use crate::ssh::{Hub, Lane, quote};
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const SETTINGS: &str = include_str!("../../../packaging/relay/relay.toml");
const SERVICE: &str = include_str!("../../../packaging/relay/yonder-relay.service");
/// The second port that it needs. Yonder expects it to be this one.
pub const SECOND_PORT: u16 = 7842;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Certificate {
    /// The relay gets one by itself, and renews it. For that, the name has to lead to it, and the port has to be 443.
    LetsEncrypt,
    /// The person has put `default.crt` and `default.key` into `/var/lib/yonder-relay`.
    Own,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The name that leads to the server, such as `relay.example.org`
    pub name: String,
    pub port: u16,
    pub certificate: Certificate,
    /// What each person can send over it at most, in bytes per second
    pub limit: Option<u32>,
    /// Whether to open the two ports in the server's own firewall
    pub firewall: bool,
    /// What Yonder has to say to be let in
    pub password: String,
}

/// What a server is like
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// `x86_64` or `aarch64`
    pub processor: String,
    /// A relay that was set up earlier
    pub there: bool,
    /// Something else that uses one of the ports
    pub busy: Option<u16>,
    /// Why it can't be set up there
    pub problem: Option<&'static str>,
}

fn wrong<T>(why: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, why))
}

impl Plan {
    /// Whether everything in it makes sense. All of it ends up in files that the administrator owns.
    pub fn check(&self) -> io::Result<()> {
        let part = |p: &str| {
            !p.is_empty()
                && p.len() < 64
                && !p.starts_with('-')
                && !p.ends_with('-')
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        let number = self.name.rsplit('.').next().is_some_and(|last| last.bytes().all(|b| b.is_ascii_digit()));
        if self.name.len() > 250 || !self.name.contains('.') || !self.name.split('.').all(part) || number {
            return wrong("It needs the name that leads to the server, such as relay.example.org");
        }
        if self.certificate == Certificate::LetsEncrypt && self.port != 443 {
            return wrong("Let's Encrypt only gives a certificate if the port is 443");
        }
        if self.port == 0 {
            return wrong("That isn't a port");
        }
        let fine = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
        if self.password.len() < 12 || self.password.len() > 200 || !self.password.bytes().all(fine) {
            return wrong("The password needs at least 12 letters, digits or -._~");
        }
        Ok(())
    }

    /// How Yonder reaches it
    pub fn address(&self) -> String {
        match self.port {
            443 => self.name.clone(),
            port => format!("{}:{port}", self.name),
        }
    }

    /// Its settings
    pub fn settings(&self) -> String {
        let mut text = SETTINGS
            .replace("you@example.org", &format!("hostmaster@{}", self.name))
            .replace("relay.example.org", &self.name)
            .replace("https_bind_addr = \"[::]:443\"", &format!("https_bind_addr = \"[::]:{}\"", self.port));
        if self.certificate == Certificate::Own {
            text = text.replace("\"LetsEncrypt\"", "\"Manual\"");
        }
        if let Some(limit) = self.limit {
            let burst = limit.saturating_mul(4);
            text += "\n# For each person who uses it\n[limits.client.rx]\n";
            text += &format!("bytes_per_second = {limit}\nmax_burst_bytes = {burst}\n");
        }
        text
    }

    /// What the administrator does, when the files are in `dir`
    pub fn script(&self, dir: &str) -> String {
        let (dir, port) = (quote(dir), self.port);
        let firewall =
            if self.firewall { format!("{OPEN}\nopen {port} tcp\nopen {SECOND_PORT} udp") } else { String::new() };
        format!(
            r#"set -eu
cd {dir}
echo "Putting the program in place"
gzip -d -f iroh-relay.gz
install -m 755 iroh-relay /usr/local/bin/iroh-relay.new
mv -f /usr/local/bin/iroh-relay.new /usr/local/bin/iroh-relay
if command -v restorecon >/dev/null; then restorecon /usr/local/bin/iroh-relay || true; fi
install -d -m 755 /etc/yonder-relay
install -m 644 relay.toml /etc/yonder-relay/relay.toml
install -m 600 password /etc/yonder-relay/password
install -m 644 yonder-relay.service /etc/systemd/system/yonder-relay.service
{firewall}
echo "Starting it"
systemctl daemon-reload
systemctl enable yonder-relay 2>/dev/null
systemctl restart yonder-relay
sleep 3
if ! systemctl is-active --quiet yonder-relay || [ "$(systemctl show -p NRestarts --value yonder-relay)" != 0 ]; then
    systemctl stop yonder-relay || true
    log=$(journalctl -u yonder-relay -n 30 -o cat --no-pager)
    why=$(echo "$log" | grep -vE '^(Started|Stopp|Starting|Scheduled|yonder-relay.service)' | tail -1 | sed 's/^ *//')
    [ -n "$why" ] || why=$(echo "$log" | grep -E 'Failed (at|to)' | tail -1)
    echo "It doesn't run: ${{why:-journalctl -u yonder-relay says why}}" >&2
    exit 1
fi
"#
        )
    }
}

/// Opens a port in whatever firewall there is, now and after a restart. Changes nothing where none closes it.
const OPEN: &str = r#"echo "Opening the ports"
open() {
    if command -v ufw >/dev/null && ufw status | grep -q "^Status: active"; then
        ufw allow "$1/$2" >/dev/null
    elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
        firewall-cmd -q --permanent --add-port="$1/$2" && firewall-cmd -q --add-port="$1/$2"
    else
        for v in 4 6; do
            tables=iptables; [ $v = 4 ] || tables=ip6tables
            command -v $tables >/dev/null || continue
            $tables -S INPUT 2>/dev/null | grep -qE "^-P INPUT DROP|-j (REJECT|DROP)" || continue
            $tables -C INPUT -p $2 --dport $1 -j ACCEPT 2>/dev/null || $tables -I INPUT -p $2 --dport $1 -j ACCEPT
            saved=/etc/iptables/rules.v$v rule="-A INPUT -p $2 -m $2 --dport $1 -j ACCEPT"
            [ -f $saved ] && ! grep -qxF -- "$rule" $saved || continue
            [ -e $saved.before-relay ] || cp -p $saved $saved.before-relay
            awk -v rule="$rule" '/^\*/ { table = ($0 == "*filter") } table && !done && (/^-A INPUT / || /^COMMIT/) { print rule; done = 1 } { print }' $saved >$saved.new
            if $tables-restore --test $saved.new 2>/dev/null; then cat $saved.new >$saved; fi
            rm -f $saved.new
        done
    fi
}"#;

/// Finds out whether the relay can run there. Changes nothing.
pub fn look(hub: &Hub, source: &Source, port: u16) -> io::Result<Found> {
    let text = hub
        .script(
            source,
            &format!(
                "uname -sm; [ -d /run/systemd/system ] && echo systemd; getconf GNU_LIBC_VERSION 2>/dev/null; \
                 [ -f /etc/yonder-relay/relay.toml ] && echo there; \
                 systemctl is-active --quiet yonder-relay 2>/dev/null && echo runs; \
                 (ss -Hltn sport = :{port}; ss -Hlun sport = :{SECOND_PORT}) 2>/dev/null | sed 's/^/busy /'; true"
            ),
        )?
        .text()?;
    Ok(read(&text, port))
}

fn read(text: &str, port: u16) -> Found {
    let has = |line: &str| text.lines().any(|l| l.trim() == line);
    let mut first = text.lines().next().unwrap_or_default().split_whitespace();
    let (system, processor) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
    let mut found =
        Found { processor: processor.replace("arm64", "aarch64"), there: has("there"), ..Default::default() };
    // Its own ports are no trouble.
    if !has("runs") {
        let busy = text.lines().find_map(|l| l.strip_prefix("busy "));
        let first = |l: &str| l.split_whitespace().any(|w| w.ends_with(&format!(":{port}")));
        found.busy = busy.map(|l| if first(l) { port } else { SECOND_PORT });
    }
    let libc = text.lines().find_map(|l| l.strip_prefix("glibc 2.")).and_then(|v| v.trim().parse::<u32>().ok());
    found.problem = if system != "Linux" {
        Some("The relay needs a server with Linux")
    } else if !["x86_64", "aarch64"].contains(&found.processor.as_str()) {
        Some("The relay needs a processor of the kind x86_64 or ARM with 64 bits")
    } else if !has("systemd") {
        Some("The relay needs a server with systemd")
    } else if libc.is_none_or(|v| v < 35) {
        Some("This Linux is too old for the relay. It needs one from 2022 or later, such as Ubuntu 22.04 or Debian 12.")
    } else {
        None
    };
    found
}

/// The program that comes with Yonder, for one kind of processor
pub fn program(processor: &str) -> Option<PathBuf> {
    let name = format!("iroh-relay-{processor}.gz");
    let own = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = own.parent()?;
    let given = std::env::var_os("YONDER_RELAY").map(PathBuf::from);
    let places = [dir.join("../Resources/relay"), dir.join("../share/yonder/relay"), dir.join("relay")];
    given.into_iter().chain(places).map(|p| p.join(&name)).find(|p| p.is_file())
}

/// Does all of it, and tells what it is doing. The person is asked for the administrator's password if the server wants
/// one.
pub fn set_up(hub: &Hub, source: &Source, plan: &Plan, program: &Path, tell: &dyn Fn(&str)) -> io::Result<()> {
    plan.check()?;
    // Where nothing may be changed, this mustn't either.
    hub.locks.check(source)?;
    let (fs, room) = (hub.fs(source, Lane::Browse)?, hub.script(source, "umask 077; mktemp -d")?.text()?);
    let room = room.trim_end().to_string();
    if !room.starts_with('/') {
        return Err(io::Error::other("The server has no place for temporary files"));
    }
    let result = put(&*fs, Path::new(&room), plan, program, tell)
        .and_then(|_| hub.script_as_root(source, &plan.script(&room), tell));
    // It holds the password.
    let tidy = hub.script(source, &format!("rm -rf -- {}", quote(&room))).and_then(|s| s.succeed());
    result.and(tidy)
}

fn put(fs: &dyn Fs, room: &Path, plan: &Plan, program: &Path, tell: &dyn Fn(&str)) -> io::Result<()> {
    let at = |name: &str| join(fs.source(), room, OsStr::new(name));
    let write = |name: &str, text: &str| {
        let mut file = fs.writer(&at(name), 0o600)?;
        file.write(text.as_bytes())?;
        file.finish()
    };
    write("password", &format!("IROH_RELAY_ACCESS_TOKEN={}\n", plan.password))?;
    write("relay.toml", &plan.settings())?;
    write("yonder-relay.service", SERVICE)?;
    let (mut from, size) = (std::fs::File::open(program)?, std::fs::metadata(program)?.len().max(1));
    let mut to = fs.writer(&at("iroh-relay.gz"), 0o600)?;
    let (mut buffer, mut done) = (vec![0; 256 * 1024], 0);
    loop {
        tell(&format!("Sending the program, {} %", done * 100 / size));
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return to.finish();
        }
        to.write(&buffer[..n])?;
        done += n as u64;
    }
}

/// A password that nobody can guess
pub fn password() -> io::Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        Plan {
            name: "relay.example.net".into(),
            port: 443,
            certificate: Certificate::LetsEncrypt,
            limit: Some(2_000_000),
            firewall: true,
            password: password().unwrap(),
        }
    }

    #[test]
    fn writes_settings_for_the_relay() {
        let text = plan().settings();
        for line in [
            "hostname = \"relay.example.net\"",
            "contact = \"hostmaster@relay.example.net\"",
            "https_bind_addr = \"[::]:443\"",
            "cert_mode = \"LetsEncrypt\"",
            "[limits.client.rx]",
            "bytes_per_second = 2000000",
            "max_burst_bytes = 8000000",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        assert!(!text.contains("example.org") && !text.contains(&plan().password));
        let own = Plan { certificate: Certificate::Own, port: 8443, limit: None, ..plan() };
        let text = own.settings();
        assert!(text.contains("\"[::]:8443\"") && text.contains("\"Manual\"") && !text.contains("limits"));
        assert_eq!((plan().address(), own.address()), ("relay.example.net".into(), "relay.example.net:8443".into()));
        let script = plan().script("/tmp/it's here");
        assert!(script.contains("cd '/tmp/it'\\''s here'") && script.contains("open 443 tcp"));
        assert!(!Plan { firewall: false, ..plan() }.script("/tmp").contains("iptables"));
    }

    #[test]
    fn only_takes_what_makes_sense() {
        assert!(plan().check().is_ok());
        for name in ["", "relay", "192.0.2.7", "a..b", "a b.org", "x.org\"\n", "-a.org", "relay.example.org/x"] {
            assert!(Plan { name: name.into(), ..plan() }.check().is_err(), "{name}");
        }
        assert!(Plan { port: 8443, ..plan() }.check().is_err());
        assert!(Plan { port: 8443, certificate: Certificate::Own, ..plan() }.check().is_ok());
        for word in ["short", "with a space in it", "two\nlines are too many", "dollar$(id)dollar"] {
            assert!(Plan { password: word.into(), ..plan() }.check().is_err(), "{word}");
        }
        assert_ne!(password().unwrap(), password().unwrap());
    }

    #[test]
    fn knows_where_it_can_run() {
        let found = read("Linux x86_64\nsystemd\nglibc 2.39\n", 443);
        assert_eq!(found, Found { processor: "x86_64".into(), ..Default::default() });
        let found = read("Linux arm64\nsystemd\nglibc 2.35\nthere\nbusy LISTEN 0 511 0.0.0.0:443 0.0.0.0:*\n", 443);
        assert_eq!((found.processor.as_str(), found.there, found.busy), ("aarch64", true, Some(443)));
        let found = read("Linux aarch64\nsystemd\nglibc 2.41\nthere\nruns\nbusy LISTEN 0 1 *:443 *:*\n", 443);
        assert_eq!((found.busy, found.problem), (None, None));
        for text in [
            "Darwin arm64\n",
            "Linux riscv64\nsystemd\nglibc 2.41",
            "Linux x86_64\nglibc 2.41",
            "Linux x86_64\nsystemd\nglibc 2.31",
            "Linux x86_64\nsystemd",
        ] {
            assert!(read(text, 443).problem.is_some(), "{text}");
        }
    }
}
