//! Local diagnostics log for field debugging: one line per boundary event in
//! the app data folder, bounded in size, written off the calling thread.
//!
//! Lines name what happened at a boundary (a host request that failed, an
//! adapter process starting or exiting, a protocol frame that did not parse, an
//! RPC that timed out, a signal the supervisor sent, a connection check that
//! failed at a stage). A CLI that stops answering or exits also leaves its last
//! stderr line, masked by `provider_io`, and a panic leaves its thread and
//! source location. Lines never carry prompts, model output, file contents,
//! panic messages, tokens, account identifiers or environment values. A failed
//! or dropped write changes no result: callers never see an error from here.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Once, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, thread};

pub const FILE_NAME: &str = "diagnostics.log";
pub const ROTATED_FILE_NAME: &str = "diagnostics.log.1";
/// The current file rotates once it would exceed this; one older generation is kept.
const LIMIT: u64 = 4 * 1024 * 1024;
/// A longer message is cut: a line is an event name and a reason, not a payload.
const MAX_LINE: usize = 1024;
/// Lines waiting for the writer thread; beyond this they are counted and dropped.
const QUEUE: usize = 512;
/// A main-thread panic waits up to this long for its line to land.
const PANIC_FLUSH: Duration = Duration::from_millis(200);

/// Record one boundary event. `area` groups lines (host, process, protocol,
/// connection); the message must describe the event without its payload.
#[macro_export]
macro_rules! diagnostic {
    ($area:expr, $($arg:tt)*) => {
        $crate::diagnostics::record($area, format_args!($($arg)*))
    };
}

enum Event {
    Line(String),
    Target(PathBuf),
    Flush(SyncSender<()>),
}

struct Log {
    sender: SyncSender<Event>,
    dropped: AtomicUsize,
    target: OnceLock<PathBuf>,
}

static LOG: OnceLock<Log> = OnceLock::new();

fn log() -> &'static Log {
    LOG.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        // The writer lives for the process. Lines sent before a target is
        // installed are discarded; a spawn failure disconnects the channel and
        // every later line is counted as dropped.
        let _ = thread::Builder::new()
            .name("app-diagnostics".into())
            .spawn(move || {
                let mut writer: Option<Writer> = None;
                for event in receiver {
                    match event {
                        Event::Target(path) => writer = Some(Writer::new(path)),
                        Event::Line(line) => {
                            if let Some(writer) = &mut writer {
                                writer.append(&line);
                            }
                        }
                        Event::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            });
        Log {
            sender,
            dropped: AtomicUsize::new(0),
            target: OnceLock::new(),
        }
    })
}

/// Direct every line to `directory/diagnostics.log`. One app data folder per
/// process: the first installed target stays, and later calls are ignored.
/// From then on, every panic in the process also leaves a line.
pub fn install(directory: &Path) {
    let log = log();
    let path = directory.join(FILE_NAME);
    if log.target.set(path.clone()).is_ok() {
        let _ = log.sender.send(Event::Target(path));
    }
    record_panics();
}

/// The process-wide target every test in this binary shares.
#[cfg(test)]
pub(crate) fn install_for_tests() -> &'static Path {
    static TARGET: OnceLock<tempfile::TempDir> = OnceLock::new();
    let directory = TARGET.get_or_init(|| tempfile::tempdir().unwrap());
    install(directory.path());
    log().target.get().unwrap()
}

pub fn record(area: &str, message: fmt::Arguments<'_>) {
    let log = log();
    let dropped = log.dropped.swap(0, Ordering::AcqRel);
    if dropped > 0
        && log
            .sender
            .try_send(Event::Line(dropped_notice(dropped)))
            .is_err()
    {
        log.dropped.fetch_add(dropped, Ordering::AcqRel);
    }
    if log
        .sender
        .try_send(Event::Line(line(SystemTime::now(), area, message)))
        .is_err()
    {
        log.dropped.fetch_add(1, Ordering::AcqRel);
    }
}

fn dropped_notice(dropped: usize) -> String {
    line(
        SystemTime::now(),
        "diagnostics",
        format_args!("{dropped} lines dropped while the writer was behind"),
    )
}

/// Wait until every line queued so far is written, for shutdown and tests.
pub fn flush(timeout: Duration) {
    let log = log();
    let dropped = log.dropped.swap(0, Ordering::AcqRel);
    if dropped > 0 {
        let _ = log.sender.send(Event::Line(dropped_notice(dropped)));
    }
    let (ack, done) = mpsc::sync_channel(1);
    if log.sender.send(Event::Flush(ack)).is_ok() {
        let _ = done.recv_timeout(timeout);
    }
}

/// Record each panic's thread and `file:line`, then run the previous hook so
/// the default report still reaches stderr. The message is never recorded
/// because it may carry user data. A panic inside the hook never reaches it
/// again: std aborts on a panic while one is being reported. Later calls change
/// nothing.
fn record_panics() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            record_panic(info);
            previous(info);
        }));
    });
}

fn record_panic(info: &PanicHookInfo<'_>) {
    // `get`, not `log()`: a panic inside the log's own setup must not re-enter it.
    let (Some(log), Some(at)) = (LOG.get(), info.location()) else {
        return;
    };
    let thread = thread::current();
    let name = thread.name().unwrap_or("unnamed");
    record(
        "panic",
        format_args!(
            "thread {name} panicked at {}:{}",
            source_path(at.file()),
            at.line()
        ),
    );
    // A panic on the main thread ends the process once the hook returns, so it
    // waits briefly for its line; a full queue is not waited on.
    if name == "main" {
        let (ack, done) = mpsc::sync_channel(1);
        if log.sender.try_send(Event::Flush(ack)).is_ok() {
            let _ = done.recv_timeout(PANIC_FLUSH);
        }
    }
}

/// A workspace path is relative. A dependency's path is absolute and may name
/// the user's home folder, so only its last three components are kept.
fn source_path(file: &str) -> &str {
    if !file.starts_with('/') {
        return file;
    }
    file.rmatch_indices('/')
        .nth(2)
        .map_or(file, |(at, _)| &file[at + 1..])
}

fn line(now: SystemTime, area: &str, message: fmt::Arguments<'_>) -> String {
    let mut text = format!("{} {area} {message}", timestamp(now));
    // One event per line: control characters in a reason become spaces.
    if text.chars().any(char::is_control) {
        text = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
    }
    if text.len() > MAX_LINE {
        let mut cut = MAX_LINE - 1;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('…');
    }
    text.push('\n');
    text
}

/// The lines `directory`'s log holds from `since` on, oldest first, the
/// rotated generation included. Each line starts with its UTC timestamp, so
/// lines compare by text.
#[must_use]
pub fn recent(directory: &Path, since: SystemTime) -> String {
    let from = timestamp(since);
    let mut out = String::new();
    for name in [ROTATED_FILE_NAME, FILE_NAME] {
        let Ok(text) = fs::read_to_string(directory.join(name)) else {
            continue;
        };
        for line in text.lines().filter(|line| *line >= from.as_str()) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// UTC, ISO 8601 with milliseconds; std has no calendar, so the civil date
/// comes from the days-from-epoch conversion in Howard Hinnant's date algorithms.
#[must_use]
pub fn timestamp(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let seconds = since.as_secs();
    let days = (seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60,
        since.subsec_millis()
    )
}

struct Writer {
    path: PathBuf,
    file: Option<File>,
    written: u64,
}
impl Writer {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            written: 0,
        }
    }
    fn append(&mut self, line: &str) {
        if self.write(line).is_err() {
            // Retry from a fresh descriptor next time; the line itself is lost.
            self.file = None;
        }
    }
    fn write(&mut self, line: &str) -> io::Result<()> {
        if self.file.is_some() && self.written + line.len() as u64 > LIMIT {
            self.file = None;
            fs::rename(&self.path, self.path.with_file_name(ROTATED_FILE_NAME))?;
        }
        if self.file.is_none() {
            let mut options = OpenOptions::new();
            options.append(true).create(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let file = options.open(&self.path)?;
            self.written = file.metadata()?.len();
            if self.written + line.len() as u64 > LIMIT {
                drop(file);
                fs::rename(&self.path, self.path.with_file_name(ROTATED_FILE_NAME))?;
                self.written = 0;
                self.file = Some(options.open(&self.path)?);
            } else {
                self.file = Some(file);
            }
        }
        let file = self.file.as_mut().expect("opened above");
        file.write_all(line.as_bytes())?;
        self.written += line.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_lines_span_the_rotated_file_and_start_at_the_given_time() {
        let dir = tempfile::tempdir().unwrap();
        let at = |s: u64| UNIX_EPOCH + Duration::from_secs(s);
        let write = |name: &str, lines: &[String]| {
            fs::write(dir.path().join(name), lines.join("\n") + "\n").unwrap();
        };
        write(
            ROTATED_FILE_NAME,
            &[
                line(at(10), "host", format_args!("old")),
                line(at(3600), "host", format_args!("kept")),
            ],
        );
        write(FILE_NAME, &[line(at(3700), "process", format_args!("new"))]);
        let recent = recent(dir.path(), at(3600));
        let areas: Vec<_> = recent
            .lines()
            .map(|l| l.split(' ').nth(2).unwrap())
            .collect();
        assert_eq!(areas, ["kept", "new"]);
    }

    #[test]
    fn timestamps_are_utc_calendar_dates() {
        assert_eq!(super::timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            super::timestamp(UNIX_EPOCH + Duration::from_millis(1_792_412_193_250)),
            "2026-10-19T12:16:33.250Z"
        );
        assert_eq!(
            super::timestamp(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00.000Z"
        );
    }

    #[test]
    fn lines_stay_single_and_bounded() {
        let text = super::line(
            UNIX_EPOCH,
            "protocol",
            format_args!("reason with\nnewline\tand tab"),
        );
        assert_eq!(
            text,
            "1970-01-01T00:00:00.000Z protocol reason with newline and tab\n"
        );
        let long = "é".repeat(MAX_LINE);
        let text = super::line(UNIX_EPOCH, "host", format_args!("{long}"));
        assert!(text.len() <= MAX_LINE + "…\n".len());
        assert!(text.ends_with("…\n"));
        assert_eq!(text.matches('\n').count(), 1);
    }

    #[test]
    fn writer_rotates_once_past_the_limit_and_keeps_one_generation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE_NAME);
        let rotated = path.with_file_name(ROTATED_FILE_NAME);
        fs::write(&path, vec![b'x'; LIMIT as usize]).unwrap();
        // A file already at the limit rotates before the first line lands.
        let mut writer = Writer::new(path.clone());
        writer.append("first after rotation\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "first after rotation\n");
        assert_eq!(fs::metadata(&rotated).unwrap().len(), LIMIT);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // Filling it again rotates once more and replaces the kept generation.
        let line = format!("{}\n", "y".repeat(1023));
        for _ in 0..(LIMIT / line.len() as u64) {
            writer.append(&line);
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), line);
        let kept = fs::read_to_string(&rotated).unwrap();
        assert!(kept.starts_with("first after rotation\n"));
        assert!(kept.ends_with(&line) && kept.len() as u64 <= LIMIT);
    }

    #[test]
    fn writer_keeps_going_after_a_failed_write() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("absent").join(FILE_NAME);
        let mut writer = Writer::new(missing.clone());
        writer.append("lost\n");
        assert!(!missing.exists());
        fs::create_dir(missing.parent().unwrap()).unwrap();
        writer.append("kept\n");
        assert_eq!(fs::read_to_string(&missing).unwrap(), "kept\n");
    }

    #[test]
    fn recorded_lines_reach_the_installed_file_without_blocking() {
        let path = super::install_for_tests();
        let started = std::time::Instant::now();
        for i in 0..(QUEUE * 4) {
            diagnostic!("host", "request burst-{i} failed: reason");
        }
        let queued = started.elapsed();
        super::flush(Duration::from_secs(5));
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains(" host request burst-0 failed: reason\n"));
        // Four queues' worth either landed or were counted, never waited on.
        let landed = text.lines().filter(|l| l.contains("burst-")).count();
        let dropped: usize = text
            .lines()
            .filter_map(|l| {
                l.split_once(" diagnostics ")?
                    .1
                    .split(' ')
                    .next()?
                    .parse::<usize>()
                    .ok()
            })
            .sum();
        assert!(landed <= QUEUE * 4 && landed + dropped >= QUEUE * 4);
        assert!(queued < Duration::from_secs(1), "{queued:?}");
    }

    #[test]
    fn a_panic_records_its_thread_and_location_without_its_message() {
        let path = super::install_for_tests();
        super::record_panics();
        let thread = "diagnostics-panic-test";
        let (sender, receiver) = mpsc::channel();
        let joined = thread::Builder::new()
            .name(thread.into())
            .spawn(move || {
                sender.send(line!() + 1).unwrap();
                panic!("secret-payload");
            })
            .unwrap()
            .join();
        assert!(joined.is_err());
        let line = receiver.recv().unwrap();
        super::flush(Duration::from_secs(5));
        let text = fs::read_to_string(path).unwrap();
        let recorded: Vec<_> = text.lines().filter(|l| l.contains(thread)).collect();
        let expected = format!(" panic thread {thread} panicked at {}:{line}", file!());
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert!(recorded[0].ends_with(&expected), "{recorded:?}");
        assert!(!recorded[0].contains("secret-payload"));
    }

    #[test]
    fn dependency_paths_keep_only_their_last_components() {
        assert_eq!(
            super::source_path("crates/a/src/lib.rs"),
            "crates/a/src/lib.rs"
        );
        assert_eq!(
            super::source_path("/Users/someone/.cargo/registry/src/index/tauri-2.12.0/src/app.rs"),
            "tauri-2.12.0/src/app.rs"
        );
        assert_eq!(super::source_path("/a/b.rs"), "/a/b.rs");
    }

    #[test]
    #[ignore = "prints the cost of one recorded line; run with --nocapture"]
    fn record_cost() {
        let path = super::install_for_tests();
        super::flush(Duration::from_secs(5));
        let lines = 100_000u32;
        let started = std::time::Instant::now();
        for i in 0..lines {
            diagnostic!(
                "protocol",
                "frame {i} did not parse: invalid provider JSON frame"
            );
        }
        let caller = started.elapsed();
        super::flush(Duration::from_secs(60));
        let total = started.elapsed();
        let written = fs::read_to_string(path).unwrap();
        println!(
            "caller {:?} per line, caller+writer {:?} per line, {} lines on disk of {lines}",
            caller / lines,
            total / lines,
            written.lines().filter(|l| l.contains(" protocol ")).count()
        );
    }
}
