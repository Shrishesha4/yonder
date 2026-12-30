//! What the libraries for drawing complain about goes to the terminal. Otherwise nobody could find out why a window stays
//! empty. `YONDER_LOG=info` tells more, also `warn`, `debug` and `off`.

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Terminal;

impl Log for Terminal {
    fn enabled(&self, about: &Metadata) -> bool {
        about.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let level = if record.level() == Level::Error { "error" } else { "note" };
            eprintln!("{level} ({}): {}", record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

pub fn to_the_terminal() {
    let wanted = std::env::var("YONDER_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(LevelFilter::Error);
    if log::set_logger(&Terminal).is_ok() {
        log::set_max_level(wanted);
    }
}
