//! Keep file I/O and line serialization off the playback thread.
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

enum Record {
    Line(SystemTime, String),
    Drain(mpsc::Sender<()>),
}

static LOG: OnceLock<SyncSender<Record>> = OnceLock::new();
static SKIPPED: AtomicUsize = AtomicUsize::new(0);

fn append(line: &str) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let path = std::path::PathBuf::from(dir)
        .join("NTPods")
        .join("daemon.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

fn format_line(time: SystemTime, mut text: String) -> String {
    let ts = crate::utc_timestamp(
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default(),
    );
    if text.contains(['\n', '\r']) {
        text = text.replace(['\n', '\r'], " ");
    }
    format!("{ts} {text}\n")
}

fn enqueue(tx: &SyncSender<Record>, skipped: &AtomicUsize, time: SystemTime, text: &str) {
    // A slow disk may cost diagnostics, but must never delay audio.
    if tx.try_send(Record::Line(time, text.to_owned())).is_err() {
        skipped.fetch_add(1, Ordering::Relaxed);
    }
}

fn write_records(rx: Receiver<Record>, skipped: &AtomicUsize, mut write: impl FnMut(&str)) {
    for record in rx {
        let missed = skipped.swap(0, Ordering::Relaxed);
        if missed > 0 {
            write(&format_line(
                SystemTime::now(),
                format!("log: skipped {missed} entries"),
            ));
        }
        match record {
            Record::Line(time, text) => write(&format_line(time, text)),
            Record::Drain(done) => {
                let _ = done.send(());
            }
        }
    }
}

pub(super) fn start() {
    let (tx, rx) = mpsc::sync_channel(1024);
    // If even thread creation fails, leave a disconnected queue rather than
    // falling back to synchronous file access on the audio thread.
    let _ = std::thread::Builder::new()
        .name("daemon-log".into())
        .spawn(move || write_records(rx, &SKIPPED, append));
    let _ = LOG.set(tx);
}

pub(super) fn log(s: &str) {
    let now = SystemTime::now();
    if let Some(tx) = LOG.get() {
        enqueue(tx, &SKIPPED, now, s);
    } else {
        // Short-lived helper processes exit before starting the daemon.
        append(&format_line(now, s.to_owned()));
    }
}

pub(super) fn drain() {
    if let Some(tx) = LOG.get() {
        let (done, ack) = mpsc::channel();
        if tx.try_send(Record::Drain(done)).is_ok() {
            let _ = ack.recv_timeout(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_queue_reports_loss_without_waiting_for_the_writer() {
        let (tx, rx) = mpsc::sync_channel(1);
        let skipped = AtomicUsize::new(0);
        for text in ["first", "second", "third"] {
            enqueue(&tx, &skipped, SystemTime::UNIX_EPOCH, text);
        }
        drop(tx);
        let mut lines = Vec::new();
        write_records(rx, &skipped, |line| lines.push(line.to_owned()));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" log: skipped 2 entries\n"));
        assert_eq!(lines[1], "1970-01-01T00:00:00.000Z first\n");
    }

    #[test]
    fn concurrent_records_each_produce_one_complete_line() {
        let (tx, rx) = mpsc::sync_channel(512);
        let skipped = &AtomicUsize::new(0);
        let mut lines = String::new();
        std::thread::scope(|scope| {
            scope.spawn(|| write_records(rx, skipped, |line| lines.push_str(line)));
            let threads: Vec<_> = (0..8)
                .map(|worker| {
                    let tx = tx.clone();
                    scope.spawn(move || {
                        for seq in 0..32 {
                            let text = format!("{worker} → {seq}\r\nnext");
                            enqueue(&tx, skipped, SystemTime::UNIX_EPOCH, &text);
                        }
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            let (done, ack) = mpsc::channel();
            tx.try_send(Record::Drain(done)).unwrap();
            ack.recv_timeout(Duration::from_secs(2)).unwrap();
            drop(tx);
        });
        let mut actual: Vec<_> = lines.lines().map(String::from).collect();
        let mut expected: Vec<_> = (0..8)
            .flat_map(|worker| {
                (0..32).map(move |seq| format!("1970-01-01T00:00:00.000Z {worker} → {seq}  next"))
            })
            .collect();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
    }
}
