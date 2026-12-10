//! The X side: cover every screen, grab input, and read the password.

use std::cell::Cell;
use std::ffi::{CStr, c_int, c_uint};
use std::ptr;
use std::thread::sleep;
use std::time::Duration;

use x11::xlib::{self, Display, Window};
use x11::xrandr;

use crate::background::{self, Image};
use crate::config::Config;
use crate::draw::Text;
use crate::input::{self, Color, Key, Password};

/// One locked screen.
struct Lock {
    win: Window,
    text: Text,
}

/// Every screen of a display, locked.
pub struct Locker<'a> {
    dpy: *mut Display,
    config: &'a Config,
    /// The RandR event base, if the server has RandR.
    randr: Option<c_int>,
    locks: Vec<Lock>,
    /// Input before this (boot clock) cancels the lock.
    cancel_until: Duration,
    /// The icon's color.
    shown: Cell<Color>,
}

impl<'a> Locker<'a> {
    /// Covers every screen of `dpy` with `image`, or a screenshot without
    /// one, and grabs pointer and keyboard. Returns `None` (after saying
    /// why) if any screen can't be grabbed.
    pub fn new(dpy: *mut Display, config: &'a Config, image: Option<&Image>) -> Option<Self> {
        let (mut base, mut err) = (0, 0);
        // SAFETY: `dpy` is open.
        let randr = unsafe { xrandr::XRRQueryExtension(dpy, &mut base, &mut err) != 0 };
        let randr = randr.then_some(base);
        // SAFETY: `dpy` is open.
        let screens = unsafe { xlib::XScreenCount(dpy) };
        let locks = (0..screens)
            .map(|screen| lock_screen(dpy, screen, config, image, randr.is_some()))
            .collect::<Option<_>>()?;
        let locker = Self {
            dpy,
            config,
            randr,
            locks,
            cancel_until: boot_clock() + Duration::from_secs(config.time_to_cancel.into()),
            shown: Cell::new(Color::Foreground),
        };
        for lock in &locker.locks {
            locker.redraw(lock);
        }
        // SAFETY: `dpy` is open.
        unsafe { xlib::XSync(dpy, xlib::False) };
        Some(locker)
    }

    /// Reads key presses until `check` accepts the typed password, or until
    /// a key press or mouse move within `time_to_cancel` of locking.
    pub fn wait(&self, mut check: impl FnMut(&CStr) -> bool) {
        let mut password = Password::new();
        let mut failed = false;
        // SAFETY: XEvent is a union of plain C structs.
        let mut ev: xlib::XEvent = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: `dpy` is open.
            unsafe { xlib::XNextEvent(self.dpy, &mut ev) };
            let kind = ev.get_type();
            if (kind == xlib::KeyPress || kind == xlib::MotionNotify)
                && boot_clock() < self.cancel_until
            {
                return;
            }
            if kind == xlib::KeyPress {
                let mut buf = [0u8; 32];
                let mut ksym = 0;
                // SAFETY: a KeyPress event; `buf` is as long as we say.
                let n = unsafe {
                    xlib::XLookupString(
                        &mut ev.key,
                        buf.as_mut_ptr().cast(),
                        buf.len() as c_int,
                        &mut ksym,
                        ptr::null_mut(),
                    )
                };
                let key = input::key(
                    ksym,
                    &buf[..n.max(0) as usize],
                    self.config.control_key_clear,
                );
                // SAFETY: a KeyPress event.
                let caps = input::caps_lock(unsafe { ev.key.state }, ksym);
                match key {
                    Key::Skip => {
                        input::wipe(&mut buf);
                        continue;
                    }
                    Key::Media => {
                        // SAFETY: `dpy` is open; `ev` is a key event.
                        unsafe {
                            let root = xlib::XDefaultRootWindow(self.dpy);
                            let mask = xlib::KeyPressMask;
                            xlib::XSendEvent(self.dpy, root, xlib::True, mask, &mut ev);
                        }
                        input::wipe(&mut buf);
                        continue;
                    }
                    Key::Submit => {
                        if self.config.enable_pam {
                            // PAM can take seconds; show that it's checking.
                            self.show(Color::Pam);
                            // SAFETY: `dpy` is open.
                            unsafe { xlib::XSync(self.dpy, xlib::False) };
                        }
                        if check(password.as_cstr()) {
                            input::wipe(&mut buf);
                            return;
                        }
                        // SAFETY: `dpy` is open.
                        unsafe { xlib::XBell(self.dpy, 100) };
                        failed = true;
                        password.clear();
                    }
                    Key::Clear => password.clear(),
                    Key::Erase => password.pop(),
                    Key::Text(text) => password.push(text),
                    Key::Other => {}
                }
                input::wipe(&mut buf);
                self.show(input::color(
                    password.len(),
                    caps,
                    failed,
                    self.config.fail_on_clear,
                ));
            } else if kind == xlib::Expose {
                // SAFETY: the event type says this is what it holds.
                let expose = unsafe { ev.expose };
                let lock = self.locks.iter().find(|l| l.win == expose.window);
                if let Some(lock) = lock.filter(|_| expose.count == 0) {
                    self.redraw(lock);
                }
            } else if self
                .randr
                .is_some_and(|base| kind == base + xrandr::RRScreenChangeNotify)
            {
                // SAFETY: the event type says this is what it holds; update
                // Xlib's cached screen size before redrawing.
                unsafe { xrandr::XRRUpdateConfiguration(&mut ev) };
                let rre =
                    unsafe { &*(ptr::from_ref(&ev).cast::<xrandr::XRRScreenChangeNotifyEvent>()) };
                self.resize(rre);
            } else if let Some(win) = substructure_window(&ev)
                && self.locks.iter().all(|l| l.win != win)
            {
                // Another window appeared or restacked: stay on top of it.
                for lock in &self.locks {
                    // SAFETY: `dpy` is open; `win` is ours.
                    unsafe { xlib::XRaiseWindow(self.dpy, lock.win) };
                }
            }
        }
    }

    /// Shows the icon in `color`, if it isn't already.
    fn show(&self, color: Color) {
        if color != self.shown.get() {
            self.shown.set(color);
            for lock in &self.locks {
                self.redraw(lock);
            }
        }
    }

    fn redraw(&self, lock: &Lock) {
        // SAFETY: `dpy` is open; `win` is ours.
        unsafe { xlib::XClearWindow(self.dpy, lock.win) };
        let c = self.config;
        lock.text
            .draw(&c.display_icon, &c.display_text, self.shown.get());
    }

    /// Follows a screen's new size (or rotation).
    fn resize(&self, rre: &xrandr::XRRScreenChangeNotifyEvent) {
        let Some(lock) = self.locks.iter().find(|l| l.win == rre.window) else {
            return;
        };
        let rotated = matches!(
            c_int::from(rre.rotation),
            xrandr::RR_Rotate_90 | xrandr::RR_Rotate_270
        );
        let (w, h) = if rotated {
            (rre.height, rre.width)
        } else {
            (rre.width, rre.height)
        };
        // SAFETY: `dpy` is open; `win` is ours.
        unsafe { xlib::XResizeWindow(self.dpy, lock.win, w as c_uint, h as c_uint) };
        self.redraw(lock);
    }
}

/// The affected child window for root substructure events that can put a
/// window above ours.
fn substructure_window(ev: &xlib::XEvent) -> Option<Window> {
    // SAFETY: each branch reads the union field matching `ev.get_type()`.
    unsafe {
        match ev.get_type() {
            xlib::CreateNotify => Some(ev.create_window.window),
            xlib::MapNotify => Some(ev.map.window),
            xlib::ConfigureNotify => Some(ev.configure.window),
            xlib::CirculateNotify => Some(ev.circulate.window),
            _ => None,
        }
    }
}

/// Time since boot, suspend included: a lock taken just before suspending
/// mustn't be cancelable for `time_to_cancel` after waking up.
fn boot_clock() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is writable.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } < 0 {
        die!("clock_gettime: {}", std::io::Error::last_os_error());
    }
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Covers `screen` with a window and grabs input on it, retrying for 600ms
/// while another client holds a grab.
fn lock_screen(
    dpy: *mut Display,
    screen: c_int,
    config: &Config,
    image: Option<&Image>,
    randr: bool,
) -> Option<Lock> {
    let bg = background::pixmap(dpy, screen, image, config.blur_radius, config.pixel_size);
    // SAFETY: `dpy` is open and `screen` is one of its screens; everything
    // passed to Xlib below is initialized.
    unsafe {
        let root = xlib::XRootWindow(dpy, screen);
        let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
        wa.override_redirect = xlib::True;
        wa.background_pixmap = bg;
        let win = xlib::XCreateWindow(
            dpy,
            root,
            0,
            0,
            xlib::XDisplayWidth(dpy, screen) as c_uint,
            xlib::XDisplayHeight(dpy, screen) as c_uint,
            0,
            xlib::XDefaultDepth(dpy, screen),
            xlib::CopyFromParent as c_uint,
            xlib::XDefaultVisual(dpy, screen),
            xlib::CWOverrideRedirect | xlib::CWBackPixmap,
            &mut wa,
        );
        // The window keeps its own reference.
        xlib::XFreePixmap(dpy, bg);

        let blank = [0; 8];
        let pmap = xlib::XCreateBitmapFromData(dpy, win, blank.as_ptr(), 8, 8);
        let mut black: xlib::XColor = std::mem::zeroed();
        let invisible = xlib::XCreatePixmapCursor(dpy, pmap, pmap, &mut black, &mut black, 0, 0);
        xlib::XFreePixmap(dpy, pmap);
        xlib::XDefineCursor(dpy, win, invisible);
        xlib::XSelectInput(dpy, win, xlib::ExposureMask);
        let text = Text::new(dpy, screen, win, config);

        let (mut ptgrab, mut kbgrab) = (-1, -1);
        for _ in 0..6 {
            if ptgrab != xlib::GrabSuccess {
                let mask =
                    xlib::ButtonPressMask | xlib::ButtonReleaseMask | xlib::PointerMotionMask;
                ptgrab = xlib::XGrabPointer(
                    dpy,
                    root,
                    xlib::False,
                    mask as c_uint,
                    xlib::GrabModeAsync,
                    xlib::GrabModeAsync,
                    0,
                    invisible,
                    xlib::CurrentTime,
                );
            }
            if kbgrab != xlib::GrabSuccess {
                kbgrab = xlib::XGrabKeyboard(
                    dpy,
                    root,
                    xlib::True,
                    xlib::GrabModeAsync,
                    xlib::GrabModeAsync,
                    xlib::CurrentTime,
                );
            }
            if ptgrab == xlib::GrabSuccess && kbgrab == xlib::GrabSuccess {
                xlib::XFreeCursor(dpy, invisible);
                xlib::XMapRaised(dpy, win);
                if randr {
                    xrandr::XRRSelectInput(dpy, win, xrandr::RRScreenChangeNotifyMask);
                }
                xlib::XSelectInput(dpy, root, xlib::SubstructureNotifyMask);
                return Some(Lock { win, text });
            }
            // Retry while someone else holds a grab, give up on anything else.
            let failed = |g| g != xlib::GrabSuccess && g != xlib::AlreadyGrabbed;
            if failed(ptgrab) || failed(kbgrab) {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        xlib::XFreeCursor(dpy, invisible);
        if ptgrab != xlib::GrabSuccess {
            warn!("unable to grab mouse pointer for screen {screen}");
        }
        if kbgrab != xlib::GrabSuccess {
            warn!("unable to grab keyboard for screen {screen}");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xvfb::{Conn, Xvfb};
    use std::cell::RefCell;
    use std::ffi::c_ulong;
    use x11::keysym::*;

    /// How many pixels on screen have value `pixel`.
    fn count(x: &Conn, pixel: c_ulong) -> usize {
        // SAFETY: open connection; the image is freed here.
        unsafe {
            let (w, h) = (640, 480);
            let img = xlib::XGetImage(x.0, x.root(), 0, 0, w, h, !0, xlib::ZPixmap);
            assert!(!img.is_null());
            let mut n = 0;
            for y in 0..h as c_int {
                for px in 0..w as c_int {
                    n += usize::from(xlib::XGetPixel(img, px, y) == pixel);
                }
            }
            xlib::XDestroyImage(img);
            n
        }
    }

    /// Sends key presses to `win`, as if typed.
    fn type_keys(x: &Conn, win: Window, keys: &[(u32, c_uint)]) {
        for &(ksym, state) in keys {
            // SAFETY: open connection; the event is fully initialized.
            unsafe {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                ev.key.type_ = xlib::KeyPress;
                ev.key.display = x.0;
                ev.key.window = win;
                ev.key.root = x.root();
                ev.key.same_screen = xlib::True;
                ev.key.state = state;
                ev.key.keycode = c_uint::from(xlib::XKeysymToKeycode(x.0, c_ulong::from(ksym)));
                assert!(ev.key.keycode != 0, "no keycode for keysym {ksym:#x}");
                xlib::XSendEvent(x.0, win, xlib::False, 0, &mut ev);
            }
        }
        // SAFETY: open connection.
        unsafe { xlib::XSync(x.0, xlib::False) };
    }

    fn typed(s: &str) -> Vec<(u32, c_uint)> {
        s.bytes().map(|b| (u32::from(b), 0)).collect()
    }

    /// No quick cancel (typed keys would end the lock), and a solid block
    /// for an icon, so its color shows up as exact pixel values.
    fn config() -> Config {
        Config {
            time_to_cancel: 0,
            icon_font: "monospace:size=40".into(),
            display_icon: "\u{2588}".into(),
            ..Config::default()
        }
    }

    #[test]
    fn locks_and_unlocks() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = config();
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);

        let locker = Locker::new(ours.0, &config, None).expect("lock");
        let win = locker.locks[0].win;

        // Input is ours, and the icon shows in the foreground color.
        // SAFETY: open connection.
        let grab = unsafe {
            xlib::XGrabKeyboard(
                probe.0,
                probe.root(),
                xlib::True,
                xlib::GrabModeAsync,
                xlib::GrabModeAsync,
                xlib::CurrentTime,
            )
        };
        assert_eq!(grab, xlib::AlreadyGrabbed);
        let text = &locker.locks[0].text;
        assert!(count(&probe, text.pixel(Color::Foreground)) > 0);

        // Every Return reaches `check`; the last one (or a premature yes)
        // ends `wait`, so a broken loop fails the test instead of hanging.
        let mut keys = typed("nope");
        keys.push((XK_Return, 0));
        keys.extend(typed("junk"));
        keys.push((XK_u, xlib::ControlMask));
        keys.extend(typed("bad"));
        keys.push((XK_Return, 0));
        keys.extend(typed("more"));
        keys.push((XK_Escape, 0));
        keys.extend(typed("hunter22"));
        keys.extend([
            (XK_BackSpace, 0),
            (XK_F1, 0),
            (XK_Return, 0),
            (XK_Return, 0),
        ]);
        type_keys(&probe, win, &keys);

        let tried = RefCell::new(Vec::new());
        locker.wait(|pw| {
            tried.borrow_mut().push(pw.to_owned());
            pw == c"hunter2" || tried.borrow().len() >= 4
        });
        let tried: Vec<_> = tried.into_inner();
        assert_eq!(tried, [c"nope", c"bad", c"hunter2"].map(CStr::to_owned));
    }

    #[test]
    fn icon_color_follows_input() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = config();
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");
        let win = locker.locks[0].win;
        let text = &locker.locks[0].text;

        let mut keys = vec![(XK_a, xlib::LockMask), (XK_Return, 0), (XK_Return, 0)];
        keys.extend(typed("ab"));
        keys.push((XK_Return, 0));
        keys.extend(typed("a"));
        keys.push((XK_Return, 0));
        type_keys(&probe, win, &keys);

        // What's on screen as each Return arrives.
        let mut seen = Vec::new();
        locker.wait(|_| {
            // SAFETY: open connection.
            unsafe { xlib::XSync(ours.0, xlib::False) };
            let color = locker.shown.get();
            assert!(count(&probe, text.pixel(color)) > 0, "{color:?} not drawn");
            seen.push(color);
            seen.len() == 4
        });
        use Color::*;
        assert_eq!(seen, [Caps, Failed, InputAlt, Input]);
    }

    #[test]
    fn pam_color_while_checking() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = Config {
            enable_pam: true,
            ..config()
        };
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");
        let text = &locker.locks[0].text;
        type_keys(&probe, locker.locks[0].win, &[(XK_a, 0), (XK_Return, 0)]);
        locker.wait(|_| {
            assert!(
                count(&probe, text.pixel(Color::Pam)) > 0,
                "PAM color not drawn"
            );
            true
        });
    }

    #[test]
    fn input_right_after_locking_cancels() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = Config {
            time_to_cancel: 60,
            ..config()
        };
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");
        // The Return only arrives if the "x" didn't cancel.
        type_keys(&probe, locker.locks[0].win, &[(XK_x, 0), (XK_Return, 0)]);
        locker.wait(|_| panic!("no password needed"));
    }

    #[test]
    fn media_keys_reach_the_root_window() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = config();
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");
        // SAFETY: open connection.
        unsafe { xlib::XSelectInput(probe.0, probe.root(), xlib::KeyPressMask) };
        type_keys(
            &probe,
            locker.locks[0].win,
            &[(XF86XK_AudioMute, 0), (XK_Return, 0)],
        );
        locker.wait(|_| {
            // Media keys must not turn the icon red via fail_on_clear.
            assert_eq!(locker.shown.get(), Color::Foreground);
            true
        });
        // SAFETY: open connection; the event is a KeyPress, checked first.
        unsafe {
            xlib::XSync(ours.0, xlib::False);
            let mut ev: xlib::XEvent = std::mem::zeroed();
            assert!(xlib::XCheckTypedEvent(probe.0, xlib::KeyPress, &mut ev) != 0);
            let mute = xlib::XKeysymToKeycode(probe.0, XF86XK_AudioMute.into());
            assert_eq!(ev.key.keycode, c_uint::from(mute));
        }
    }

    #[test]
    fn stays_on_top_of_new_windows() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = config();
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");

        // Another client maps a fullscreen override-redirect window on top.
        // SAFETY: open connection; `wa` is zero-initialized.
        unsafe {
            let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
            wa.override_redirect = xlib::True;
            wa.background_pixel = 0x112233;
            let popup = xlib::XCreateWindow(
                probe.0,
                probe.root(),
                0,
                0,
                640,
                480,
                0,
                xlib::CopyFromParent,
                xlib::CopyFromParent as c_uint,
                ptr::null_mut(),
                xlib::CWOverrideRedirect | xlib::CWBackPixel,
                &mut wa,
            );
            xlib::XMapRaised(probe.0, popup);
            xlib::XSync(probe.0, xlib::False);
        }
        // Popup currently covers the lock window.
        assert_eq!(count(&probe, 0x112233), 640 * 480);

        // Once `wait` handles the MapNotify, it raises the lock window back on top.
        type_keys(&probe, locker.locks[0].win, &[(XK_Return, 0)]);
        locker.wait(|_| {
            // SAFETY: open connection.
            unsafe { xlib::XSync(ours.0, xlib::False) };
            assert_eq!(count(&probe, 0x112233), 0);
            true
        });
    }

    #[test]
    fn redraws_on_expose() {
        let Some(xvfb) = Xvfb::start() else { return };
        let config = config();
        let ours = Conn::open(&xvfb);
        let probe = Conn::open(&xvfb);
        let locker = Locker::new(ours.0, &config, None).expect("lock");
        let win = locker.locks[0].win;
        let text = &locker.locks[0].text;

        // Wipe the drawn icon and request an Expose event.
        // SAFETY: open connection.
        unsafe {
            xlib::XClearArea(probe.0, win, 0, 0, 0, 0, xlib::True);
            xlib::XSync(probe.0, xlib::False);
        }
        assert_eq!(count(&probe, text.pixel(Color::Foreground)), 0);

        type_keys(&probe, win, &[(XK_Return, 0)]);
        locker.wait(|_| {
            // SAFETY: open connection.
            unsafe { xlib::XSync(ours.0, xlib::False) };
            assert!(count(&probe, text.pixel(Color::Foreground)) > 0);
            true
        });
    }
}
