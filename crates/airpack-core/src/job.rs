//! Jobs: cancellation and progress shared between the engine and any front end.
//!
//! The UI polls the counters; workers call [`JobCtl::check`] between chunks and stop with
//! [`Error::Cancelled`] when the flag is set.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{Error, Result};

/// A handle to a running job, cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct JobCtl {
    cancelled: Arc<AtomicBool>,
    bytes_done: Arc<AtomicU64>,
    bytes_total: Arc<AtomicU64>,
    files_done: Arc<AtomicU64>,
    files_total: Arc<AtomicU64>,
}

impl JobCtl {
    /// A fresh job.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the job to stop. The worker notices at its next check.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Fails with [`Error::Cancelled`] if cancellation was requested.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Records the totals for the job.
    pub fn set_totals(&self, bytes: u64, files: u64) {
        self.bytes_total.store(bytes, Ordering::Relaxed);
        self.files_total.store(files, Ordering::Relaxed);
    }

    /// Adds to the byte counter.
    pub fn add_bytes(&self, n: u64) {
        self.bytes_done.fetch_add(n, Ordering::Relaxed);
    }

    /// Adds to the finished-file counter.
    pub fn add_file(&self) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
    }

    /// Bytes done so far.
    pub fn bytes_done(&self) -> u64 {
        self.bytes_done.load(Ordering::Relaxed)
    }

    /// Total bytes, as set by the caller.
    pub fn bytes_total(&self) -> u64 {
        self.bytes_total.load(Ordering::Relaxed)
    }

    /// Files done so far.
    pub fn files_done(&self) -> u64 {
        self.files_done.load(Ordering::Relaxed)
    }

    /// Total files, as set by the caller.
    pub fn files_total(&self) -> u64 {
        self.files_total.load(Ordering::Relaxed)
    }

    /// The cancellation flag, for backends that take one directly.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// The byte counter, for backends that report progress through an atomic.
    pub fn progress_counter(&self) -> Arc<AtomicU64> {
        self.bytes_done.clone()
    }

    /// A snapshot for display: `(files_done, files_total, bytes_done, bytes_total)`.
    pub fn snapshot(&self) -> (u64, u64, u64, u64) {
        (
            self.files_done(),
            self.files_total(),
            self.bytes_done(),
            self.bytes_total(),
        )
    }
}

/// Wraps a reader, counts what goes through it and checks for cancellation.
pub struct CountingReader<R> {
    inner: R,
    ctl: JobCtl,
    chunk: u64,
}

impl<R> CountingReader<R> {
    /// Wraps `inner`, reporting every `chunk` bytes, and checking cancellation at that rate.
    pub fn new(inner: R, ctl: JobCtl, chunk: u64) -> Self {
        Self {
            inner,
            ctl,
            chunk: chunk.max(1),
        }
    }
}

impl<R: std::io::Read> std::io::Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ctl.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        let want = buf.len().min(self.chunk as usize);
        let n = self.inner.read(&mut buf[..want])?;
        self.ctl.add_bytes(n as u64);
        Ok(n)
    }
}

/// Wraps a writer, counts what goes through it and checks for cancellation.
pub struct CountingWriter<W> {
    inner: W,
    ctl: JobCtl,
    chunk: u64,
}

impl<W> CountingWriter<W> {
    /// Wraps `inner`, reporting every `chunk` bytes.
    pub fn new(inner: W, ctl: JobCtl, chunk: u64) -> Self {
        Self {
            inner,
            ctl,
            chunk: chunk.max(1),
        }
    }

    /// The inner writer.
    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: std::io::Write> std::io::Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.ctl.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        let want = buf.len().min(self.chunk as usize);
        let n = self.inner.write(&buf[..want])?;
        self.ctl.add_bytes(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// How often a front end should refresh a running job's display.
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
