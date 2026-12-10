//! rslock: simple screen locker for X, a Rust port of vincent's slock fork.

/// Prints `rslock: <message>` to stderr, ignoring I/O errors (safe after
/// locking or in the helper, where a broken stderr pipe mustn't panic).
macro_rules! warn {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "rslock: {}", format_args!($($arg)*));
    }};
}

/// Prints `rslock: <message>` and exits with status 1.
macro_rules! die {
    ($($arg:tt)*) => {{
        warn!($($arg)*);
        std::process::exit(1)
    }};
}

mod auth;
mod background;
mod config;
mod dpms;
mod draw;
mod input;
mod lock;
mod pam;
#[cfg(test)]
mod xvfb;

use std::ptr;

use x11::xlib;

use background::ImageFile;
use config::Config;
use dpms::Dpms;
use lock::Locker;

/// Who rslock runs as once it has the password hash. Compiled in on
/// purpose, not read from `rslock.toml`: rslock is setuid root and anyone can
/// write their own config, so `user = "root"` there would hand out root.
const USER: &str = "nobody";
const GROUP: &str = "nobody";

fn usage() -> ! {
    die!("usage: rslock [-v] [-m message] [cmd [arg ...]]")
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Args {
    Version,
    Lock {
        /// `-m`: replaces `display_text`.
        message: Option<String>,
        /// Runs once the screen is locked, e.g. `rslock systemctl suspend`.
        cmd: Vec<String>,
    },
}

/// Parses the arguments after the program name; `None` means bad usage.
fn parse_args(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let mut message = None;
    let cmd = loop {
        match args.next() {
            Some(a) if a == "-v" => return Some(Args::Version),
            Some(a) if a == "-m" => message = Some(args.next()?),
            Some(a) if a == "--" => break args.collect(),
            Some(a) if a.starts_with('-') => return None,
            Some(a) => break std::iter::once(a).chain(args).collect(),
            None => break Vec::new(),
        }
    };
    Some(Args::Lock { message, cmd })
}

fn main() {
    let (message, cmd) = match parse_args(std::env::args().skip(1)) {
        Some(Args::Version) => {
            println!("rslock-{}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some(Args::Lock { message, cmd }) => (message, cmd),
        None => usage(),
    };
    let (mut config, bg_image) = auth::as_real_user(|| {
        let config = Config::load();
        if config.enable_pam {
            pam::check_service(&config.pam_service);
        }
        let bg_image = ImageFile::open(&config.bg_image);
        (config, bg_image)
    });
    if let Some(message) = message {
        config.display_text = message;
    }
    let (uid, gid) = auth::lookup(USER, GROUP);
    auth::dont_kill_me();
    let run_fail_command = config.fail_count > 0 && !config.fail_command.is_empty();
    let keep_helper = run_fail_command || config.enable_pam;
    let mut helper = (keep_helper || !cmd.is_empty())
        .then(|| auth::UserHelper::spawn(&config.fail_command, &config.pam_service, &cmd));

    // With PAM, the helper checks passwords instead.
    let hash = (!config.enable_pam).then(auth::hash);

    // Open $DISPLAY as the invoking user so libX11 never reads $XAUTHORITY as
    // root, then drop to `nobody` for good.
    // SAFETY: opens $DISPLAY; checked below and closed at exit.
    let dpy = auth::as_real_user(|| unsafe { xlib::XOpenDisplay(ptr::null()) });
    if dpy.is_null() {
        die!("cannot open display");
    }
    auth::drop_privileges(uid, gid);

    // Imlib2 dlopens loaders/filters from these. rslock is `nobody` by now,
    // but that's no reason to run the user's code as `nobody`.
    // SAFETY: rslock is single-threaded.
    unsafe {
        std::env::remove_var("IMLIB2_LOADER_PATH");
        std::env::remove_var("IMLIB2_FILTER_PATH");
    }

    // Decoded only now, as `nobody`, and freed once it's on screen.
    let bg_image = bg_image.map(ImageFile::load);
    let Some(locker) = Locker::new(dpy, &config, bg_image.as_ref()) else {
        // SAFETY: `dpy` is open and not used after this.
        unsafe { xlib::XCloseDisplay(dpy) };
        std::process::exit(1);
    };
    drop(bg_image);

    if !cmd.is_empty()
        && let Some(h) = &helper
    {
        h.run_post_lock_command();
        if !keep_helper {
            helper = None;
        }
    }
    // Put back on drop.
    let dpms = config
        .enable_dpms
        .then(|| Dpms::set(dpy, config.monitor_time))
        .flatten();

    let mut failures = 0u32;
    locker.wait(|password| {
        let ok = match (&hash, &helper) {
            (Some(hash), _) => auth::matches(hash, password),
            (None, Some(helper)) => helper.check_password(password),
            (None, None) => unreachable!("PAM always has a helper"),
        };
        if !ok {
            failures = failures.saturating_add(1);
            if run_fail_command
                && failures >= config.fail_count
                && let Some(helper) = &helper
            {
                helper.run_fail_command();
            }
        }
        ok
    });
    drop(dpms);
    drop(locker);
    // SAFETY: everything using `dpy` has been dropped.
    unsafe { xlib::XCloseDisplay(dpy) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Args> {
        parse_args(args.iter().map(|a| a.to_string()))
    }

    fn lock(message: Option<&str>, cmd: &[&str]) -> Option<Args> {
        Some(Args::Lock {
            message: message.map(Into::into),
            cmd: cmd.iter().map(|a| a.to_string()).collect(),
        })
    }

    #[test]
    fn args() {
        assert_eq!(parse(&[]), lock(None, &[]));
        assert_eq!(parse(&["-v"]), Some(Args::Version));
        assert_eq!(parse(&["-m", "away", "-v"]), Some(Args::Version));
        assert_eq!(parse(&["-m", "back soon"]), lock(Some("back soon"), &[]));
        assert_eq!(
            parse(&["-m", "zzz", "systemctl", "suspend", "-i"]),
            lock(Some("zzz"), &["systemctl", "suspend", "-i"])
        );
        assert_eq!(parse(&["--", "-m", "x"]), lock(None, &["-m", "x"]));
        assert_eq!(parse(&["-m"]), None);
        assert_eq!(parse(&["-x"]), None);
    }
}
