//! Test harness: a private Xvfb per test, so tests talk to a real server.

use std::ffi::CString;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

use x11::xlib::{self, Display, Window};

/// Xlib and Xft keep global state that isn't safe to share across threads,
/// even with one connection each, so X tests run one at a time.
static X_TESTS: Mutex<()> = Mutex::new(());

/// A running 640x480 Xvfb, killed on drop. Holds the test lock while alive.
pub struct Xvfb {
    child: Child,
    /// The display name, e.g. `:99`.
    pub display: String,
    _serial: MutexGuard<'static, ()>,
}

impl Xvfb {
    /// Starts a server, or returns `None` (with a note) if Xvfb isn't
    /// installed, so X tests skip themselves.
    pub fn start() -> Option<Self> {
        let serial = X_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let spawned = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-br",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "640x480x24",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Xvfb not installed, skipping");
                return None;
            }
            Err(e) => panic!("can't start Xvfb: {e}"),
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(!line.trim().is_empty(), "Xvfb didn't report a display");
        Some(Self {
            child,
            display: format!(":{}", line.trim()),
            _serial: serial,
        })
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An X11 connection to an `Xvfb` instance, closed on drop.
pub struct Conn(pub *mut Display);

impl Conn {
    pub fn open(xvfb: &Xvfb) -> Self {
        let name = CString::new(xvfb.display.as_str()).unwrap();
        // SAFETY: closed in Drop.
        let dpy = unsafe { xlib::XOpenDisplay(name.as_ptr()) };
        assert!(!dpy.is_null());
        Self(dpy)
    }

    pub fn root(&self) -> Window {
        // SAFETY: open connection.
        unsafe { xlib::XDefaultRootWindow(self.0) }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: opened in `open`, not used after this.
        unsafe { xlib::XCloseDisplay(self.0) };
    }
}
