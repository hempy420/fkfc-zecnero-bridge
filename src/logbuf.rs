//! FKFC: where log lines go. Every line is kept in a ring for the screen's log
//! page, appended to the log file if one is set, and printed to standard output
//! unless the screen owns the terminal.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;

/// How many lines the ring keeps.
pub const RING_LINES: usize = 2000;

/// The shared log sink.
#[derive(Clone, Debug)]
pub struct LogSink {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    ring: Mutex<VecDeque<String>>,
    file: Mutex<Option<File>>,
    stdout: AtomicBool,
}

impl Default for LogSink {
    fn default() -> Self {
        Self::new()
    }
}

impl LogSink {
    /// Prints to standard output, no file.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                ring: Mutex::new(VecDeque::with_capacity(RING_LINES)),
                file: Mutex::new(None),
                stdout: AtomicBool::new(true),
            }),
        }
    }

    /// Also appends to `path` (created 0600 if missing).
    pub fn open_file(&self, path: &str) -> io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        *self.inner.file.lock().expect("log lock") = Some(file);
        Ok(())
    }

    /// Stops (or restarts) printing to standard output, while the screen is up.
    pub fn set_stdout(&self, on: bool) {
        self.inner.stdout.store(on, Ordering::Relaxed);
    }

    /// The last `n` lines, oldest first.
    pub fn lines(&self) -> Vec<String> {
        self.inner.ring.lock().expect("log lock").iter().cloned().collect()
    }

    /// Writes finished text: whole lines go to every destination.
    pub fn write_text(&self, text: &str) {
        {
            let mut ring = self.inner.ring.lock().expect("log lock");
            for line in text.lines() {
                if ring.len() == RING_LINES {
                    ring.pop_front();
                }
                ring.push_back(line.to_string());
            }
        }
        if let Some(file) = self.inner.file.lock().expect("log lock").as_mut() {
            let _ = file.write_all(text.as_bytes());
        }
        if self.inner.stdout.load(Ordering::Relaxed) {
            let mut out = io::stdout().lock();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
        }
    }
}

/// One event's text, handed to the sink when the event is done.
#[derive(Debug)]
pub struct EventWriter {
    sink: LogSink,
    buffer: Vec<u8>,
}

impl Write for EventWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventWriter {
    fn drop(&mut self) {
        if !self.buffer.is_empty() {
            self.sink.write_text(&String::from_utf8_lossy(&self.buffer));
        }
    }
}

impl<'a> MakeWriter<'a> for LogSink {
    type Writer = EventWriter;

    fn make_writer(&'a self) -> Self::Writer {
        EventWriter {
            sink: self.clone(),
            buffer: Vec::with_capacity(256),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_keeps_the_last_lines() {
        let sink = LogSink::new();
        sink.set_stdout(false);
        for i in 0..(RING_LINES + 5) {
            let mut w = sink.make_writer();
            writeln!(w, "line {i}").unwrap();
        }
        let lines = sink.lines();
        assert_eq!(lines.len(), RING_LINES);
        assert_eq!(lines[0], "line 5");
    }
}
