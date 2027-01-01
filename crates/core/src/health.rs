//! How a server or this computer is doing: processor, memory, graphics, disks, network, processes and containers.
//!
//! One script reads what the system itself tells, writes a report, waits, and starts again until nobody listens any more.
//! It installs nothing, writes no file, and asks for no more rights than the account has. Of a process only the name of its
//! program is taken, because what stands behind that can hold passwords.

use crate::place::Source;
use crate::script::Script;
use crate::ssh::{Hub, Lane};
use std::collections::HashMap;
use std::io::{self, BufRead};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    pub name: String,
    /// Such as `Ubuntu 24.04.3 LTS`
    pub system: String,
    pub kernel: String,
    pub chip: String,
    pub cores: u32,
    /// Seconds since it was started
    pub up: Option<u64>,
    /// How many processes wanted to run, over 1, 5 and 15 minutes
    pub load: Option<[f32; 3]>,
    /// From 0 to 1, over all cores
    pub cpu: Option<f32>,
    pub memory: Option<Part>,
    pub swap: Option<Part>,
    pub disks: Vec<Disk>,
    pub gpus: Vec<Gpu>,
    /// Bytes per second that come in and go out
    pub network: Option<(u64, u64)>,
    /// Bytes per second read from disks and written to them
    pub traffic: Option<(u64, u64)>,
    /// Open files, and how many there may be
    pub files: Option<Part>,
    /// The busiest ones first
    pub processes: Vec<Process>,
    pub process_count: usize,
    /// Who is signed in, and since when or from where
    pub people: Vec<(String, String)>,
    pub containers: Containers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub used: u64,
    pub total: u64,
}

impl Part {
    pub fn share(self) -> f32 {
        if self.total == 0 { 0. } else { (self.used as f64 / self.total as f64).clamp(0., 1.) as f32 }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub at: String,
    pub space: Part,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub busy: Option<f32>,
    pub memory: Option<Part>,
    /// Degrees Celsius
    pub heat: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    pub id: u32,
    pub name: String,
    pub user: String,
    /// 1 is one whole core
    pub cpu: f32,
    pub memory: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Containers {
    /// There is no Docker or Podman, or nobody asked.
    #[default]
    None,
    /// There is, but this account may not use it.
    Refused(String),
    All(Vec<Container>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Running {
    Yes,
    Paused,
    /// It ends and is started again, over and over.
    Restarting,
    #[default]
    No,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub project: Option<String>,
    pub running: Running,
    /// Its own test of itself failed.
    pub ill: bool,
    /// In Docker's words, such as `Up 3 hours (healthy)`
    pub status: String,
    pub ports: String,
    pub cpu: Option<f32>,
    pub memory: Option<u64>,
}

/// What is read besides the basics
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wanted {
    pub containers: bool,
    /// Also how much each of them uses, which takes the server two seconds of waiting
    pub use_of_containers: bool,
}

const COMMON: &str = r#"
say() { printf '\n==%s\n' "$1"; }
say name; hostname 2>/dev/null || uname -n
say system; uname -s; uname -r
(. /etc/os-release && printf '%s\n' "$PRETTY_NAME") 2>/dev/null || { command -v sw_vers >/dev/null 2>&1 && printf 'macOS %s\n' "$(sw_vers -productVersion)"; }
disks() { df -kPl 2>/dev/null || df -kP 2>/dev/null; }
people() { who 2>/dev/null; }
"#;

/// Linux tells everything in `/proc`. What is used per second follows from two reports.
const LINUX: &str = r#"
say cores; getconf _NPROCESSORS_ONLN 2>/dev/null || grep -c '^processor' /proc/cpuinfo
say chip; sed -n 's/^\(model name\|Hardware\|Model\)[^:]*: *//p' /proc/cpuinfo | head -n 1
say page; getconf PAGESIZE 2>/dev/null || echo 4096
pause=1
while :; do
say up; cat /proc/uptime
say stat; head -n 1 /proc/stat
say load; cat /proc/loadavg
say memory; grep -E '^(MemTotal|MemFree|MemAvailable|Buffers|Cached|SwapTotal|SwapFree):' /proc/meminfo
say files; cat /proc/sys/fs/file-nr
say net; cat /proc/net/dev
say io; cat /proc/diskstats
say processes; cat /proc/[0-9]*/stat 2>/dev/null
say owners; ps -eo pid=,user=,args= 2>/dev/null | while read -r id user a b c rest; do printf '%s %s %s %s %s\n' "$id" "$user" "${a##*/}" "${b##*/}" "${c##*/}"; done
say disks; disks
say people; people
if command -v nvidia-smi >/dev/null 2>&1; then say gpu; nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv,noheader,nounits 2>/dev/null; fi
for d in /sys/class/drm/card[0-9]/device; do if [ -r "$d/gpu_busy_percent" ]; then say amd; cat "$d/gpu_busy_percent" "$d/mem_info_vram_used" "$d/mem_info_vram_total" 2>/dev/null; fi; done
CONTAINERS
say end
sleep $pause; pause=3
done
"#;

/// A Mac has programs for it. Its `top` would tell the same, but is hard work for the Mac itself.
const MAC: &str = r#"
say cores; sysctl -n hw.ncpu
say chip; sysctl -n machdep.cpu.brand_string
say total; sysctl -n hw.memsize
say page; sysctl -n hw.pagesize
pause=1
while :; do
say up; echo $(( $(date +%s) - $(sysctl -n kern.boottime | sed 's/.*{ sec = \([0-9]*\).*/\1/') ))
say load; sysctl -n vm.loadavg | tr -d '{}'
say vm; vm_stat
say swap; sysctl -n vm.swapusage
say files; printf '%s 0 %s\n' "$(sysctl -n kern.num_files)" "$(sysctl -n kern.maxfiles)"
say disks; disks
say people; people
say mac-gpu; ioreg -r -d 1 -w 0 -c IOAccelerator 2>/dev/null | grep -oE '"(Device Utilization %|model)"=("[^"]*"|[0-9]+)'
CONTAINERS
say net; netstat -ibn 2>/dev/null | awk '$1 ~ /^en/ && $3 ~ /^<Link/ { i += $(NF-4); o += $(NF-1) } END { print i+0, o+0 }'
say io; ioreg -c IOBlockStorageDriver -r -w 0 -d 1 2>/dev/null | grep -oE '"Bytes \((Read|Write)\)"=[0-9]+'
say count; ps -Ax -o pid= 2>/dev/null | wc -l
say processes; ps -Aceo pid=,pcpu=,rss=,user=,comm= -r 2>/dev/null | head -n 60
say stat; iostat -n 0 -w $pause -c 2 | tail -n 1
say end
pause=4
done
"#;

const CONTAINERS: &str = r#"d=$(command -v docker || command -v podman)
if [ -n "$d" ]; then
say containers
"$d" ps -a --no-trunc --format '{{.Names}}	{{.Image}}	{{.Status}}	{{.Ports}}	{{.Label "com.docker.compose.project"}}' 2>&1 || say refused
USE
fi"#;

const USE: &str = r#"say use
"$d" stats --no-stream --format '{{.Name}}	{{.CPUPerc}}	{{.MemUsage}}' 2>/dev/null"#;

fn script(wanted: Wanted, here: bool) -> String {
    let more = CONTAINERS.replace("USE", if wanted.use_of_containers { USE } else { "" });
    let more = if wanted.containers { more } else { String::new() };
    // Programs from the system come first, so that nobody's own `top` or `ps` is run.
    let mut path = "PATH=/usr/bin:/bin:/usr/sbin:/sbin:/usr/local/bin:$PATH".to_string();
    if here {
        let own = crate::programs::path().to_string_lossy().into_owned();
        path = format!("PATH=/usr/bin:/bin:/usr/sbin:/sbin:{}", crate::ssh::quote(&own));
    }
    format!(
        "{path}; export PATH\n{COMMON}\ncase $(uname -s) in\nLinux) {}\n;;\nDarwin) {}\n;;\n*) say unknown ;;\nesac\n",
        LINUX.replace("CONTAINERS", &more),
        MAC.replace("CONTAINERS", &more)
    )
}

/// Reports one after the other, as long as it is kept.
pub struct Watching {
    script: Script,
    reader: Reader,
}

/// Starts to watch. Signs in at the server if nobody is connected to it yet.
pub fn watch(hub: &Hub, source: &Source, wanted: Wanted) -> io::Result<Watching> {
    // Signs in as for looking at the files there, so that those open at once afterwards, without another question.
    if source.host().is_some() && hub.runs_at_once(source) {
        hub.fs(source, Lane::Browse)?;
    }
    let script = hub.script(source, &script(wanted, *source == Source::LOCAL))?;
    Ok(Watching { script, reader: Reader::default() })
}

impl Watching {
    /// Waits for the next report.
    pub fn report(&mut self) -> io::Result<Health> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if self.script.read_until(b'\n', &mut line)? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "It stopped telling how it is"));
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']);
            if text == "==unknown" {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Yonder can't tell how a {} is doing", self.reader.first("system")),
                ));
            }
            if text == "==end" {
                if let Some(health) = self.reader.report() {
                    return Ok(health);
                }
            } else {
                self.reader.line(text);
            }
        }
    }

    /// Why it ended, in the words of the other side
    pub fn why(self) -> Option<String> {
        self.script.finish().ok().and_then(|(_, said)| said.last().cloned())
    }
}

/// Turns what the script writes into reports.
#[derive(Default)]
struct Reader {
    parts: HashMap<String, Vec<String>>,
    now: String,
    /// What was counted in the report before
    before: Option<Counted>,
}

#[derive(Clone, Default)]
struct Counted {
    up: f64,
    /// Busy and all ticks of all cores
    ticks: (u64, u64),
    net: (u64, u64),
    io: (u64, u64),
    processes: HashMap<u32, u64>,
}

fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.trim().parse().ok()
}

/// Such as `512M`, `1.5GiB` or `24K`
fn amount(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches(['+', '-']);
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let n: f64 = text[..end].parse().ok()?;
    let (unit, step) = (&text[end..], if text.ends_with("iB") || !text.ends_with('B') { 1024f64 } else { 1000. });
    let power = match unit.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('k') => 1,
        Some('m') => 2,
        Some('g') => 3,
        Some('t') => 4,
        _ => 0,
    };
    Some((n * step.powi(power)) as u64)
}

/// Programs that run others, whose names say more
const RUNNERS: &[&str] = &["node", "python", "ruby", "perl", "java", "php", "sh", "bash", "deno", "bun"];

fn is_runner(name: &str) -> bool {
    RUNNERS.iter().any(|r| name.strip_prefix(r).is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.')))
}

/// `node server.js` for a process that is only called `node`. Nothing that could be more than a file's name is taken.
fn full_name(name: &str, words: &[&str]) -> String {
    let fits = |w: &&&str| {
        let file = w.rsplit_once('.').is_some_and(|(n, e)| !n.is_empty() && (1..=4).contains(&e.len()));
        file && w.len() < 40 && w.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
    };
    match words.iter().skip(1).find(fits).filter(|_| is_runner(name)) {
        Some(file) => format!("{name} {file}"),
        None => name.to_string(),
    }
}

impl Reader {
    fn line(&mut self, text: &str) {
        match text.strip_prefix("==") {
            Some(part) if part.chars().all(|c| c.is_ascii_lowercase() || c == '-') => {
                self.now = part.into();
                self.parts.entry(self.now.clone()).or_default();
            }
            // Enough for any server, and not too much for this computer if one writes without end
            _ if !text.trim().is_empty() => {
                let part = self.parts.entry(self.now.clone()).or_default();
                if part.len() < 50_000 {
                    part.push(text.into());
                }
            }
            _ => {}
        }
    }

    fn first(&self, part: &str) -> String {
        self.all(part).first().cloned().unwrap_or_default()
    }

    fn all(&self, part: &str) -> &[String] {
        self.parts.get(part).map_or(&[], |p| p.as_slice())
    }

    /// None for the first one where two are needed.
    fn report(&mut self) -> Option<Health> {
        let system = self.all("system");
        let mac = system.first().is_some_and(|s| s == "Darwin");
        let mut out = Health {
            name: self.first("name").split('.').next().unwrap_or_default().into(),
            system: system.get(2).or(system.first()).cloned().unwrap_or_default(),
            kernel: system.get(1).cloned().unwrap_or_default(),
            chip: self.first("chip"),
            cores: number(&self.first("cores")).unwrap_or(1).max(1),
            ..Default::default()
        };
        let mut load = self.first("load").split_whitespace().filter_map(number::<f32>).collect::<Vec<_>>();
        load.truncate(3);
        out.load = load.try_into().ok();
        out.up = self.first("up").split_whitespace().next().and_then(number::<f64>).map(|s| s as u64);
        let files: Vec<u64> = self.first("files").split_whitespace().filter_map(number).collect();
        if let [used, _, total] = files[..] {
            // Some systems say that there may be as many as anyone could ever want.
            let total = if total > 1 << 40 { 0 } else { total };
            out.files = Some(Part { used, total });
        }
        out.disks = self.disks(mac);
        out.people = self.people();
        out.containers = self.containers();
        let whole = if mac { self.mac(&mut out) } else { self.linux(&mut out) };
        // What is told once stays.
        self.parts.retain(|name, _| ["name", "system", "cores", "chip", "page", "total"].contains(&name.as_str()));
        whole.then_some(out)
    }

    fn disks(&self, mac: bool) -> Vec<Disk> {
        let mut seen: Vec<String> = Vec::new();
        let mut out: Vec<Disk> = Vec::new();
        for line in self.all("disks").iter().skip(1) {
            let words: Vec<&str> = line.split_whitespace().collect();
            // The name of a device can have blanks in it, so the numbers are found from the one with the percent sign.
            let Some(percent) = words.iter().position(|w| w.ends_with('%')).filter(|p| *p >= 4) else { continue };
            let device = words[..percent - 3].join(" ");
            let at = words[percent + 1..].join(" ");
            let n = |i: usize| number::<u64>(words[i]).unwrap_or(0) * 1024;
            let (total, used, free) = (n(percent - 3), n(percent - 2), n(percent - 1));
            let odd = ["tmpfs", "devtmpfs", "udev", "shm", "none", "overlay", "efivarfs", "devfs", "map", "run", "dev"];
            let odd = odd.iter().any(|o| device.split_whitespace().next() == Some(*o))
                || ["/snap/", "/boot", "/dev", "/run", "/System/", "/etc/", "/private/var/"]
                    .iter()
                    .any(|p| at.starts_with(p));
            if total == 0 || (odd && at != "/") || seen.contains(&device) {
                continue;
            }
            seen.push(device);
            // Several parts of a Mac's disk share its room.
            let used = if mac { total.saturating_sub(free) } else { used };
            let total = if mac { total } else { used + free };
            out.push(Disk { at, space: Part { used, total } });
        }
        out
    }

    fn people(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for line in self.all("people") {
            let Some((name, rest)) = line.split_once(char::is_whitespace) else { continue };
            let from = rest.rsplit_once('(').and_then(|(_, f)| f.split(')').next()).unwrap_or("here");
            let one = (name.to_string(), from.to_string());
            if !out.contains(&one) {
                out.push(one);
            }
        }
        out
    }

    fn containers(&self) -> Containers {
        if !self.parts.contains_key("containers") {
            return Containers::None;
        }
        if self.parts.contains_key("refused") {
            let text = self.all("containers").join(" ").to_lowercase();
            return Containers::Refused(if text.contains("permission denied") {
                "This account may not use Docker".into()
            } else {
                "Docker isn't running".into()
            });
        }
        let uses: HashMap<&str, (Option<f32>, Option<u64>)> = self
            .all("use")
            .iter()
            .filter_map(|l| {
                let mut parts = l.split('\t');
                let name = parts.next()?;
                let cpu = parts.next().and_then(|c| number::<f32>(c.trim().trim_end_matches('%'))).map(|c| c / 100.);
                Some((name, (cpu, parts.next().and_then(|m| amount(m.split('/').next()?)))))
            })
            .collect();
        let read = |line: &String| {
            let mut parts = line.split('\t');
            let name = parts.next()?.split(',').next()?.trim().to_string();
            let image = parts.next()?.to_string();
            let status = parts.next()?.trim().to_string();
            let ports = parts.next().unwrap_or_default().to_string();
            let project = parts.next().map(str::to_string).filter(|p| !p.is_empty());
            let running = match status.split_whitespace().next()? {
                _ if status.contains("(Paused)") || status.starts_with("Paused") => Running::Paused,
                "Up" => Running::Yes,
                "Restarting" => Running::Restarting,
                _ => Running::No,
            };
            let (cpu, memory) = uses.get(name.as_str()).copied().unwrap_or_default();
            let ill = status.contains("(unhealthy)");
            let image = image.split("@sha256:").next().unwrap_or_default().to_string();
            Some(Container { name, image, project, running, ill, status, ports: short_ports(&ports), cpu, memory })
        };
        let mut all: Vec<Container> = self.all("containers").iter().filter_map(read).collect();
        all.sort_by(|a, b| (a.running, &a.project, &a.name).cmp(&(b.running, &b.project, &b.name)));
        Containers::All(all)
    }

    fn linux(&mut self, out: &mut Health) -> bool {
        let page: u64 = number(&self.first("page")).unwrap_or(4096);
        let memory: HashMap<String, u64> = self
            .all("memory")
            .iter()
            .filter_map(|l| {
                let (name, rest) = l.split_once(':')?;
                Some((name.to_string(), number::<u64>(rest.trim().trim_end_matches("kB"))? * 1024))
            })
            .collect();
        let get = |name: &str| memory.get(name).copied().unwrap_or(0);
        if let Some(total) = memory.get("MemTotal").copied() {
            let old = get("MemFree") + get("Buffers") + get("Cached");
            let free = memory.get("MemAvailable").copied().unwrap_or(old);
            out.memory = Some(Part { used: total.saturating_sub(free), total });
        }
        if get("SwapTotal") > 0 {
            let total = get("SwapTotal");
            out.swap = Some(Part { used: total.saturating_sub(get("SwapFree")), total });
        }
        let ticks: Vec<u64> = self.first("stat").split_whitespace().skip(1).filter_map(number).collect();
        // User, nice, system, idle, waiting for a disk, interrupts twice, and what others took. Guests are in user already.
        let whole: u64 = ticks.iter().take(8).sum();
        let idle = ticks.iter().skip(3).take(2).sum::<u64>();
        let up = self.first("up").split_whitespace().next().and_then(number).unwrap_or(0f64);
        let mut now = Counted { up, ticks: (whole - idle.min(whole), whole), ..Default::default() };
        for line in self.all("net") {
            let Some((name, rest)) = line.split_once(':') else { continue };
            let name = name.trim();
            // What goes through a bridge was counted at the real card already.
            if ["lo", "veth", "br-", "docker", "virbr", "cni", "flannel", "cali", "tun", "wg"]
                .iter()
                .any(|n| name.starts_with(n))
            {
                continue;
            }
            let n: Vec<u64> = rest.split_whitespace().filter_map(number).collect();
            if n.len() >= 9 {
                now.net = (now.net.0 + n[0], now.net.1 + n[8]);
            }
        }
        for line in self.all("io") {
            let words: Vec<&str> = line.split_whitespace().collect();
            let Some(name) = words.get(2).filter(|_| words.len() >= 10) else { continue };
            let whole = ["sd", "vd", "hd", "xvd"].iter().any(|p| {
                name.strip_prefix(p).is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_lowercase()))
            }) || (["nvme", "mmcblk"].iter().any(|p| name.starts_with(p)) && !name.contains('p'));
            if whole {
                let sectors = |i: usize| number::<u64>(words[i]).unwrap_or(0) * 512;
                now.io = (now.io.0 + sectors(5), now.io.1 + sectors(9));
            }
        }
        let owners: HashMap<u32, Vec<&str>> = self
            .all("owners")
            .iter()
            .filter_map(|l| {
                let mut words = l.split_whitespace();
                Some((number(words.next()?)?, words.collect()))
            })
            .collect();
        let before = self.before.clone();
        let passed = before.as_ref().map_or(0, |b| whole.saturating_sub(b.ticks.1));
        for line in self.all("processes") {
            // The name is in brackets and can hold anything, also brackets.
            let (Some(from), Some(to)) = (line.find('('), line.rfind(')')) else { continue };
            let Some(id) = number::<u32>(&line[..from]) else { continue };
            let rest: Vec<&str> = line[to + 1..].split_whitespace().collect();
            let n = |i: usize| rest.get(i).and_then(|w| number::<u64>(w)).unwrap_or(0);
            let (used, pages, kernel) = (n(11) + n(12), n(21), rest.get(1) == Some(&"2") || id == 2);
            now.processes.insert(id, used);
            out.process_count += 1;
            let then = before.as_ref().and_then(|b| b.processes.get(&id));
            let share = match then {
                Some(then) if passed > 0 => used.saturating_sub(*then) as f32 / passed as f32 * out.cores as f32,
                _ => 0.,
            };
            if kernel && share < 0.01 {
                continue;
            }
            let words = owners.get(&id);
            let name = line.get(from + 1..to).unwrap_or_default();
            out.processes.push(Process {
                id,
                name: full_name(name, words.map_or(&[], |w| &w[1..])),
                user: words.and_then(|w| w.first()).unwrap_or(&"").to_string(),
                cpu: share,
                memory: pages * page,
            });
        }
        out.gpus = self.gpus();
        if let Some(before) = &before {
            out.cpu = (passed > 0)
                .then(|| now.ticks.0.saturating_sub(before.ticks.0) as f32 / passed as f32)
                .map(|c| c.clamp(0., 1.));
            let time = now.up - before.up;
            let each = |now: (u64, u64), then: (u64, u64)| {
                let speed = |n: u64, t: u64| (n.saturating_sub(t) as f64 / time) as u64;
                (time > 0.).then(|| (speed(now.0, then.0), speed(now.1, then.1)))
            };
            (out.network, out.traffic) = (each(now.net, before.net), each(now.io, before.io));
        }
        sort(&mut out.processes);
        self.before.replace(now).is_some()
    }

    fn gpus(&self) -> Vec<Gpu> {
        let read = |line: &String| {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            let [name, busy, used, total, heat] = parts[..] else { return None };
            let (used, total) = (number::<u64>(used), number::<u64>(total));
            Some(Gpu {
                name: name.into(),
                busy: number::<f32>(busy).map(|b| b / 100.),
                memory: used.zip(total).map(|(u, t)| Part { used: u << 20, total: t << 20 }),
                heat: number(heat),
            })
        };
        let mut all: Vec<Gpu> = self.all("gpu").iter().filter_map(read).collect();
        for card in self.all("amd").chunks(3) {
            let n = |i: usize| card.get(i).and_then(|t| number::<u64>(t));
            let memory = n(1).zip(n(2)).map(|(used, total)| Part { used, total });
            all.push(Gpu { name: "Graphics".into(), busy: n(0).map(|b| b as f32 / 100.), memory, heat: None });
        }
        all
    }

    fn mac(&mut self, out: &mut Health) -> bool {
        let page: u64 = number(&self.first("page")).unwrap_or(16384);
        let total: u64 = number(&self.first("total")).unwrap_or(0);
        let pages = |name: &str| {
            let line = self.all("vm").iter().find(|l| l.starts_with(name));
            line.and_then(|l| number::<u64>(l.rsplit(':').next()?.trim().trim_end_matches('.'))).unwrap_or(0)
        };
        // As the Mac's own Activity Monitor counts it
        let used = (pages("Anonymous pages").saturating_sub(pages("Pages purgeable"))
            + pages("Pages wired down")
            + pages("Pages occupied by compressor"))
            * page;
        out.memory = Some(Part { used: used.min(total), total });
        let swap = self.first("swap");
        let of = |name: &str| {
            let rest = swap.split(name).nth(1)?;
            amount(rest.trim_start_matches([' ', '=']).split_whitespace().next()?)
        };
        out.swap = of("used").zip(of("total")).filter(|s| s.1 > 0).map(|(used, total)| Part { used, total });
        let gpu = self.all("mac-gpu");
        let value = |name: &str| {
            let line = gpu.iter().find(|l| l.contains(name))?;
            Some(line.split_once("\"=")?.1.trim_matches('"').to_string())
        };
        if let Some(busy) = value("Device Utilization").and_then(|v| number::<f32>(&v)) {
            let name = value("model").unwrap_or_else(|| "Graphics".into());
            out.gpus.push(Gpu { name, busy: Some(busy / 100.), ..Default::default() });
        }
        out.process_count = number(&self.first("count")).unwrap_or(0);
        // User, system and idle, in percent
        let idle = self.first("stat").split_whitespace().nth(2).and_then(number::<f32>);
        out.cpu = idle.map(|i| (1. - i / 100.).clamp(0., 1.));
        let net: Vec<u64> = self.first("net").split_whitespace().filter_map(number).collect();
        let sum = |name: &str| -> u64 {
            self.all("io")
                .iter()
                .filter(|l| l.contains(name))
                .filter_map(|l| number::<u64>(l.rsplit('=').next()?))
                .sum()
        };
        let now = Counted {
            up: out.up.unwrap_or(0) as f64,
            net: (net.first().copied().unwrap_or(0), net.get(1).copied().unwrap_or(0)),
            io: (sum("Read"), sum("Write")),
            ..Default::default()
        };
        if let Some(before) = self.before.as_ref().filter(|b| now.up > b.up) {
            let time = now.up - before.up;
            let speed = |n: u64, t: u64| (n.saturating_sub(t) as f64 / time) as u64;
            out.network = Some((speed(now.net.0, before.net.0), speed(now.net.1, before.net.1)));
            out.traffic = Some((speed(now.io.0, before.io.0), speed(now.io.1, before.io.1)));
        }
        for line in self.all("processes") {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [id, cpu, memory, user, name @ ..] = &words[..] else { continue };
            let (Some(id), Some(cpu)) = (number(id), number::<f32>(cpu)) else { continue };
            let memory = number::<u64>(memory).unwrap_or(0) * 1024;
            let user = user.to_string();
            out.processes.push(Process { id, name: name.join(" "), user, cpu: cpu / 100., memory });
        }
        sort(&mut out.processes);
        self.before = Some(now);
        true
    }
}

fn sort(all: &mut [Process]) {
    all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));
}

/// `0.0.0.0:8080->80/tcp, [::]:8080->80/tcp` is `8080 → 80`, and a port that nobody outside sees is left out.
fn short_ports(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for port in text.split(", ") {
        let Some((from, to)) = port.split_once("->") else { continue };
        let (host, from) = from.rsplit_once(':').unwrap_or(("", from));
        let to = to.trim_end_matches("/tcp");
        let only_here = if host.starts_with("127.") || host == "[::1]" { " (only there)" } else { "" };
        let port = if from == to { from.to_string() } else { format!("{from} → {to}") } + only_here;
        if !out.contains(&port) {
            out.push(port);
        }
    }
    out.join(", ")
}

/// Follows what a container on a server writes.
pub fn log_of(name: &str) -> Option<String> {
    crate::place::valid_host(name).then(|| {
        let name = crate::ssh::quote(name);
        format!(
            "PATH=/usr/bin:/bin:/usr/sbin:/sbin:/usr/local/bin:$PATH; d=$(command -v docker || command -v podman) || exit 1; \
             \"$d\" logs --follow --tail 1000 {name} 2>&1"
        )
    })
}

/// How long an answer may take
pub const PATIENCE: Duration = Duration::from_secs(5);

/// Whether a server is there, without signing in: how long its first word took.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Knock {
    Answers(Duration),
    Silent,
    /// It stands behind another server, so only signing in would tell.
    Behind,
}

/// Where a server is, as the ssh program understands the configuration. None if the way there leads through another one.
pub fn way_to(hub: &Hub, host: &str) -> io::Result<Option<(String, u16)>> {
    let text = hub.explain_host(host)?;
    Ok(read_way(&text))
}

fn read_way(text: &str) -> Option<(String, u16)> {
    let find = |name: &str| {
        text.lines().find_map(|l| l.split_once(' ').filter(|(n, _)| *n == name).map(|(_, v)| v.trim().to_string()))
    };
    let real = |v: &String| !v.is_empty() && v != "none";
    if find("proxyjump").filter(real).or(find("proxycommand").filter(real)).is_some() {
        return None;
    }
    Some((find("hostname")?, find("port")?.parse().ok()?))
}

/// Knocks at a port. With `greets`, something has to be said as well, as SSH servers do by themselves.
pub fn knock(address: &str, port: u16, greets: bool) -> Knock {
    use std::io::Read;
    use std::net::{TcpStream, ToSocketAddrs};
    let start = std::time::Instant::now();
    let Ok(all) = (address, port).to_socket_addrs() else { return Knock::Silent };
    for address in all.take(4) {
        let left = PATIENCE.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        let asked = std::time::Instant::now();
        let Ok(mut stream) = TcpStream::connect_timeout(&address, left) else { continue };
        let took = asked.elapsed();
        if !greets {
            return Knock::Answers(took);
        }
        let _ = stream.set_read_timeout(Some(left));
        let mut word = [0; 4];
        if stream.read_exact(&mut word).is_ok() && word == *b"SSH-" {
            return Knock::Answers(took);
        }
    }
    Knock::Silent
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(reader: &mut Reader, text: &str) -> Option<Health> {
        text.lines().for_each(|l| reader.line(l));
        reader.report()
    }

    #[test]
    fn reads_linux() {
        let once = "==name\nharbor.example.org\n==system\nLinux\n6.8.0\nUbuntu 24.04.3 LTS\n==cores\n4\n\
                    ==chip\nNeoverse-N1\n==page\n4096\n";
        let report = |up: u32, busy: u32, idle: u32, node: u32, bytes: u32| {
            format!(
                "==up\n{up}.50 100.0\n==stat\ncpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n==load\n0.50 0.40 0.30 1/200 999\n\
                 ==memory\nMemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 400 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n\
                 ==files\n1200 0 9223372036854775807\n\
                 ==net\nInter-| Receive\n face |bytes\n    lo: 9999 1 0 0 0 0 0 0 9999 1 0 0 0 0 0 0\n\
                 eth0: {bytes} 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0\n  veth1: 5 1 0 0 0 0 0 0 5 1 0 0 0 0 0 0\n\
                 ==io\n 8 0 sda 1 0 {bytes} 0 1 0 8 0 0 0 0\n 8 1 sda1 1 0 500 0 1 0 500 0 0 0 0\n\
                 ==processes\n1 (systemd) S 0 1 1 0 -1 0 0 0 0 0 5 5 0 0 20 0 1 0 1 1 10 0\n\
                 2 (kthreadd) S 0 0 0 0 -1 0 0 0 0 0 5 5 0 0 20 0 1 0 1 1 0 0\n\
                 77 (node (a) b) R 1 1 1 0 -1 0 0 0 0 0 {node} 0 0 0 20 0 1 0 1 1 200 0\n\
                 ==owners\n1 root systemd --system\n77 ada node --port=1 server.js token=secret\n\
                 ==disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000 600 300 67% /\n\
                 tmpfs 100 1 99 1% /run\n/dev/sda1 1000 600 300 67% /var/lib/twice\n/dev/sdb 4000 1000 3000 25% /data one\n\
                 ==people\nada pts/0 2026-12-30 09:00 (192.0.2.7)\nada pts/1 2026-12-30 09:01 (192.0.2.7)\nbob tty1 today\n\
                 ==gpu\nTesla T4, 35, 1024, 16384, 51\n\
                 ==containers\nweb\tnginx:1\tUp 3 hours (healthy)\t0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 443/tcp\tshop\n\
                 db\tpostgres:18@sha256:abc\tExited (0) 2 days ago\t\tshop\nold\tx\tRestarting (1) 2 seconds ago\t\t\n\
                 ==use\nweb\t12.5%\t100MiB / 2GiB\n"
            )
        };
        let mut reader = Reader::default();
        once.lines().for_each(|l| reader.line(l));
        assert_eq!(read(&mut reader, &report(100, 100, 900, 50, 1000)), None, "the first one is only to compare with");
        let health = read(&mut reader, &report(104, 200, 1100, 100, 5000)).unwrap();
        assert_eq!((health.name.as_str(), health.system.as_str(), health.cores), ("harbor", "Ubuntu 24.04.3 LTS", 4));
        assert_eq!((health.up, health.load), (Some(104), Some([0.5, 0.4, 0.3])));
        assert!((health.cpu.unwrap() - 1. / 3.).abs() < 0.001, "{:?}", health.cpu);
        assert_eq!(health.memory, Some(Part { used: 600 * 1024, total: 1000 * 1024 }));
        assert_eq!((health.swap, health.files), (None, Some(Part { used: 1200, total: 0 })));
        assert_eq!((health.network, health.traffic), (Some((1000, 0)), Some((512_000, 0))));
        // Half a second of 300 ticks on 4 cores
        let busy = &health.processes[0];
        assert_eq!((busy.id, busy.user.as_str(), busy.memory), (77, "ada", 200 * 4096));
        assert!((busy.cpu - 50. / 300. * 4.).abs() < 0.001, "{}", busy.cpu);
        assert_eq!((health.process_count, health.processes.len()), (3, 2), "idle parts of the kernel aren't listed");
        let disks: Vec<_> =
            health.disks.iter().map(|d| (d.at.as_str(), d.space.used / 1024, d.space.total / 1024)).collect();
        assert_eq!(disks, [("/", 600, 900), ("/data one", 1000, 4000)]);
        assert_eq!(health.people, [("ada".into(), "192.0.2.7".into()), ("bob".into(), "here".into())]);
        assert_eq!((health.gpus[0].busy, health.gpus[0].heat), (Some(0.35), Some(51.)));
        let Containers::All(all) = health.containers else { panic!("{:?}", health.containers) };
        let short: Vec<_> = all.iter().map(|c| (c.name.as_str(), c.running)).collect();
        assert_eq!(short, [("web", Running::Yes), ("old", Running::Restarting), ("db", Running::No)]);
        assert_eq!((all[0].ports.as_str(), all[0].cpu, all[0].memory), ("8080 → 80", Some(0.125), Some(100 << 20)));
        assert_eq!((all[2].image.as_str(), all[2].project.as_deref()), ("postgres:18", Some("shop")));
    }

    #[test]
    fn reads_a_mac() {
        let once = "==name\nattic.local\n==system\nDarwin\n27.3.0\nmacOS 27.3.1\n==cores\n10\n==chip\nApple M4\n\
                    ==total\n17179869184\n==page\n16384\n";
        let report = |up: u32, bytes: u64| {
            format!(
                "==up\n{up}\n==load\n 6.89 9.42 9.50 \n==vm\nMach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                 Pages wired down:   200000.\nPages purgeable:   1000.\nAnonymous pages:   301000.\n\
                 Pages occupied by compressor:   100000.\n\
                 ==swap\ntotal = 8192.00M  used = 4096.00M  free = 4096.00M  (encrypted)\n==files\n7983 0 122880\n\
                 ==disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n\
                 /dev/disk3s1s1 1000 30 400 7% /\n/dev/disk3s6 1000 90 400 5% /System/Volumes/VM\n\
                 /dev/disk5s1 2000 500 1500 25% /Volumes/Old films\n\
                 ==mac-gpu\n\"model\"=\"Apple M4\"\n\"Device Utilization %\"=16\n==net\n{bytes} 500\n\
                 ==io\n\"Bytes (Read)\"=1000\n\"Bytes (Write)\"={bytes}\n==count\n     622\n\
                 ==processes\n 1738  56.5 2000 ada       Some Helper\n    9   0.0 9000 root      launchd\n==stat\n 14  9 75  6.06 9.16 9.41\n"
            )
        };
        let mut reader = Reader::default();
        once.lines().for_each(|l| reader.line(l));
        let health = read(&mut reader, &report(500, 1000)).unwrap();
        assert_eq!((health.system.as_str(), health.cpu, health.cores), ("macOS 27.3.1", Some(0.25), 10));
        assert_eq!(health.memory, Some(Part { used: 600_000 * 16384, total: 16 << 30 }));
        assert_eq!((health.swap, health.network), (Some(Part { used: 4 << 30, total: 8 << 30 }), None));
        assert_eq!((health.gpus[0].name.as_str(), health.gpus[0].busy), ("Apple M4", Some(0.16)));
        let disks: Vec<_> = health.disks.iter().map(|d| (d.at.as_str(), d.space.used / 1024)).collect();
        assert_eq!(disks, [("/", 600), ("/Volumes/Old films", 500)]);
        let busy = &health.processes[0];
        assert_eq!(
            (busy.name.as_str(), busy.cpu, busy.memory, health.process_count),
            ("Some Helper", 0.565, 2000 * 1024, 622)
        );
        let health = read(&mut reader, &report(504, 9000)).unwrap();
        assert_eq!((health.network, health.traffic), (Some((2000, 0)), Some((0, 2000))));
    }

    #[test]
    fn takes_only_names_of_programs() {
        assert_eq!(full_name("node", &["node", "--port=1", "server.js", "token=x"]), "node server.js");
        assert_eq!(full_name("python3.13", &["python3.13", "-m", "http.server"]), "python3.13");
        assert_eq!(full_name("node", &["node", "--key", "sk_live_5"]), "node");
        assert_eq!(full_name("postgres", &["postgres:", "ada", "harbor.sql"]), "postgres");
    }

    #[test]
    fn reads_amounts_and_refusals() {
        assert_eq!(
            (amount("512M"), amount("1.5GiB"), amount("24K+")),
            (Some(512 << 20), Some(3 << 29), Some(24 << 10))
        );
        assert_eq!((amount("2kB"), amount("0B"), amount("")), (Some(2000), Some(0), None));
        let mut reader = Reader::default();
        let text = "==containers\npermission denied while trying to connect to the Docker daemon socket\n==refused\n";
        text.lines().for_each(|l| reader.line(l));
        assert_eq!(reader.containers(), Containers::Refused("This account may not use Docker".into()));
        assert_eq!(short_ports("127.0.0.1:5432->5432/tcp, 6379/tcp"), "5432 (only there)");
    }

    #[test]
    fn finds_the_way() {
        let usual = "user ada\nhostname 192.0.2.5\nport 2222\nproxycommand none\n";
        assert_eq!(read_way(usual), Some(("192.0.2.5".into(), 2222)));
        assert_eq!(read_way("hostname inner\nport 22\nproxyjump harbor\n"), None);
    }

    #[test]
    fn knocks() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (at, stream) in server.incoming().enumerate() {
                let words: &[u8] = if at == 0 { b"SSH-2.0-test\r\n" } else { b"HTTP/1.1 no" };
                stream.unwrap().write_all(words).unwrap();
            }
        });
        assert!(matches!(knock("127.0.0.1", port, true), Knock::Answers(_)));
        assert_eq!(knock("127.0.0.1", port, true), Knock::Silent, "something else answers there");
        assert!(matches!(knock("127.0.0.1", port, false), Knock::Answers(_)));
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(knock("127.0.0.1", closed, true), Knock::Silent);
    }

    #[cfg(unix)]
    #[test]
    fn watches_this_computer() {
        let hub = Hub::new(Default::default(), std::sync::Arc::new(|_| None));
        // Never its containers: they are nobody's business.
        let mut watching = watch(&hub, &Source::LOCAL, Wanted::default()).unwrap();
        let health = watching.report().unwrap();
        assert!(!health.name.is_empty() && !health.system.is_empty() && health.cores > 0);
        assert!(health.cpu.is_some_and(|c| (0. ..=1.).contains(&c)), "{:?}", health.cpu);
        assert!(
            health.memory.is_some_and(|m| m.total > 1 << 28 && m.used > 0 && m.used < m.total),
            "{:?}",
            health.memory
        );
        assert!(health.up.is_some_and(|u| u > 0) && health.load.is_some());
        // The sandbox of these tests keeps a Mac's `ps` from running.
        assert!(health.process_count > 0 || cfg!(target_os = "macos"));
        assert_eq!(health.containers, Containers::None);
    }
}
