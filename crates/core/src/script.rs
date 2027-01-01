//! Small shell scripts that run where the files are, so that a search or an archive on a server doesn't have to come
//! here first.
//!
//! Whatever goes into a script from outside, such as a file's name, has to pass through [`quote`](crate::ssh::quote).

use crate::place::Source;
use parking_lot::Mutex;
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::Arc;

/// Longer scripts than this don't fit on every system's command line.
pub const LONGEST: usize = 60_000;

/// Ends the script with everything it started when its input closes, which happens when Yonder lets go of it, ends, or
/// loses the connection. Otherwise a search on a server would go on for nobody. What the script leaves running when it
/// ends by itself is meant to stay.
const LEASH: &str = "exec 3<&0 </dev/null; { cat <&3; kill -TERM -$$ || kill -TERM $$; } >/dev/null 2>&1 & \
exec 3<&-; trap \"kill $! 2>/dev/null\" EXIT; export LC_ALL=C; ";

pub fn on_a_leash(script: &str) -> String {
    format!("{LEASH}{script}\n")
}

/// A script that is running.
pub struct Script {
    child: Option<Child>,
    out: Option<BufReader<Box<dyn Read + Send>>>,
    said: Arc<Mutex<Vec<String>>>,
    listener: Option<std::thread::JoinHandle<()>>,
    source: Source,
}

impl Script {
    pub fn start(command: Command, source: &Source) -> io::Result<Self> {
        Self::launch(command, source, false)
    }

    /// Takes what it complains about for a part of what it writes.
    pub fn start_merged(command: Command, source: &Source) -> io::Result<Self> {
        Self::launch(command, source, true)
    }

    fn launch(mut command: Command, source: &Source, merged: bool) -> io::Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut both: Option<Box<dyn Read + Send>> = None;
        if merged {
            let (read, write) = io::pipe()?;
            command.stdout(write.try_clone()?).stderr(write);
            both = Some(Box::new(read));
        }
        // A group of its own, so that ending it doesn't end Yonder.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // No console window
        let mut child = command.spawn()?;
        // It holds our copy of the pipe's other end, which would never close.
        drop(command);
        let out = both.or_else(|| Some(Box::new(child.stdout.take()?)));
        let out = out.map(|o| BufReader::with_capacity(128 * 1024, o));
        let said = Arc::new(Mutex::new(Vec::new()));
        let listener = child.stderr.take().map(|e| listen(e, said.clone()));
        Ok(Self { child: Some(child), out, said, listener, source: source.clone() })
    }

    /// Waits for the end. Gives the exit code, and what was complained about last.
    pub fn finish(mut self) -> io::Result<(i32, Vec<String>)> {
        if let Some(mut out) = self.out.take() {
            io::copy(&mut out, &mut io::sink())?;
        }
        let mut child = self.child.take().ok_or(io::ErrorKind::InvalidInput)?;
        let status = child.wait()?;
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        let said = std::mem::take(&mut *self.said.lock());
        Ok((status.code().unwrap_or(-1), said))
    }

    /// Waits for the end, and fails if the script did.
    pub fn succeed(self) -> io::Result<()> {
        let place = self.source.label();
        match self.finish()? {
            (0, _) => Ok(()),
            (code, said) => Err(io::Error::other(match said.last() {
                Some(last) => last.clone(),
                None => format!("{place}: the command ended with code {code}"),
            })),
        }
    }

    /// Everything it writes, once it is done.
    pub fn text(mut self) -> io::Result<String> {
        let mut data = Vec::new();
        self.read_to_end(&mut data)?;
        self.succeed()?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    }
}

impl Read for Script {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.out.as_mut().map_or(Ok(0), |o| o.read(buffer))
    }
}

impl BufRead for Script {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.out.as_mut().map_or(Ok(&[]), |o| o.fill_buf())
    }

    fn consume(&mut self, n: usize) {
        if let Some(out) = &mut self.out {
            out.consume(n)
        }
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        // This is what the leash notices.
        drop(child.stdin.take());
        // Files and other scripts can share the connection that this one opened. Then ssh waits for those, and ending it by
        // force would end them as well.
        let shared = matches!(self.source, Source::Ssh { .. });
        std::thread::spawn(move || {
            if shared {
                let _ = child.wait();
                return;
            }
            for _ in 0..20 {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

fn listen(errors: ChildStderr, said: Arc<Mutex<Vec<String>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut errors = BufReader::new(errors);
        let mut line = Vec::new();
        while errors.by_ref().take(4096).read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line).trim().to_string();
            line.clear();
            if !text.is_empty() {
                let mut said = said.lock();
                if said.len() >= 20 {
                    said.remove(0);
                }
                said.push(text);
            }
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn run(script: &str) -> Script {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &on_a_leash(script)]);
        Script::start(command, &Source::LOCAL).unwrap()
    }

    #[test]
    fn gives_output_and_errors() {
        assert_eq!(run("printf 'a\\nb'").text().unwrap(), "a\nb");
        assert_eq!(
            run("echo first >&2; echo 'no such thing' >&2; exit 3").succeed().unwrap_err().to_string(),
            "no such thing"
        );
        assert_eq!(run("exit 4").finish().unwrap(), (4, vec![]));
        // It must not wait for input that never comes.
        assert_eq!(run("cat; echo done").text().unwrap(), "done\n");
    }

    #[test]
    fn both_outputs_as_one() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo out; echo err >&2; exit 2"]);
        let mut script = Script::start_merged(command, &Source::LOCAL).unwrap();
        let mut text = String::new();
        script.read_to_string(&mut text).unwrap();
        assert_eq!((text.as_str(), script.finish().unwrap()), ("out\nerr\n", (2, vec![])));
    }

    #[test]
    fn what_it_leaves_running_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let mark_ = crate::ssh::quote(&mark.to_string_lossy());
        run(&format!("(sleep 1; echo late > {mark_}) >/dev/null 2>&1 & echo ready")).succeed().unwrap();
        std::thread::sleep(Duration::from_millis(1600));
        assert!(mark.exists());
    }

    #[test]
    fn ends_with_everything_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let script =
            format!("(sleep 2; echo late > {0}) & echo ready; wait", crate::ssh::quote(&mark.to_string_lossy()));
        let mut running = run(&script);
        let mut line = String::new();
        running.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        let start = Instant::now();
        drop(running);
        assert!(start.elapsed() < Duration::from_millis(500), "nobody waits for it");
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!mark.exists(), "its children ended too");
    }
}
