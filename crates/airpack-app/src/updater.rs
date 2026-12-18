//! Background checks for a newer release and installation of its signed update.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use airpack_core::Error;
use airpack_core::update::{self, Manifest};
use cpui::Waker;

/// What an update job finished with.
pub enum UpdateDone {
    /// The manifest was read and compared with the running version.
    Checked {
        /// Whether the check was started automatically at launch.
        auto: bool,
        /// The manifest, or why it could not be read.
        result: Result<Manifest, Error>,
    },
    /// The update was downloaded, verified and installed.
    Installed {
        /// The version installed.
        version: String,
        /// The files written, or why installation failed.
        result: Result<Vec<PathBuf>, Error>,
    },
}

/// A running update job.
pub struct UpdateJob {
    /// Where the result arrives.
    pub rx: Receiver<UpdateDone>,
}

/// Reads the manifest at `source` on its own thread.
pub fn spawn_check(source: String, auto: bool, waker: Waker) -> UpdateJob {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = update::load(&source);
        let _ = tx.send(UpdateDone::Checked { auto, result });
        waker.wake();
    });
    UpdateJob { rx }
}

/// Downloads, verifies and installs `manifest` on its own thread.
pub fn spawn_install(manifest: Manifest, source: String, waker: Waker) -> UpdateJob {
    let (tx, rx) = mpsc::channel();
    let version = manifest.version.clone();
    std::thread::spawn(move || {
        let result = update::apply(&manifest, &source, None);
        let _ = tx.send(UpdateDone::Installed { version, result });
        waker.wake();
    });
    UpdateJob { rx }
}
