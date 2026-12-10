//! Turning the monitor off sooner while locked (DPMS).

use x11::dpms;
use x11::xlib::{self, Display};

/// The DPMS settings from before locking, put back on drop.
pub struct Dpms {
    dpy: *mut Display,
    /// Standby, suspend and off, in seconds.
    timeouts: (u16, u16, u16),
    was_enabled: bool,
}

impl Dpms {
    /// Turns DPMS on with every timeout set to `seconds`. The screen is
    /// locked by now, so if the server can't, this says so and carries on:
    /// exiting would unlock it.
    pub fn set(dpy: *mut Display, seconds: u16) -> Option<Self> {
        let (mut level, mut enabled) = (0, 0);
        let (mut standby, mut suspend, mut off) = (0, 0, 0);
        // SAFETY: `dpy` is open; the out-params are writable.
        unsafe {
            if dpms::DPMSCapable(dpy) == 0 || dpms::DPMSInfo(dpy, &mut level, &mut enabled) == 0 {
                warn!("the X server has no DPMS, monitortime ignored");
                return None;
            }
            if dpms::DPMSGetTimeouts(dpy, &mut standby, &mut suspend, &mut off) == 0 {
                warn!("DPMSGetTimeouts failed, monitortime ignored");
                return None;
            }
            dpms::DPMSEnable(dpy);
            dpms::DPMSSetTimeouts(dpy, seconds, seconds, seconds);
            xlib::XSync(dpy, xlib::False);
        }
        Some(Self {
            dpy,
            timeouts: (standby, suspend, off),
            was_enabled: enabled != 0,
        })
    }
}

impl Drop for Dpms {
    fn drop(&mut self) {
        let (standby, suspend, off) = self.timeouts;
        // SAFETY: `dpy` is still open: it's closed only at exit.
        unsafe {
            dpms::DPMSSetTimeouts(self.dpy, standby, suspend, off);
            if !self.was_enabled {
                dpms::DPMSDisable(self.dpy);
            }
            xlib::XSync(self.dpy, xlib::False);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xvfb::{Conn, Xvfb};

    fn timeouts(dpy: *mut Display) -> (u16, u16, u16, bool) {
        let (mut s, mut p, mut o, mut level, mut on) = (0, 0, 0, 0, 0);
        // SAFETY: open connection.
        unsafe {
            dpms::DPMSGetTimeouts(dpy, &mut s, &mut p, &mut o);
            dpms::DPMSInfo(dpy, &mut level, &mut on);
        }
        (s, p, o, on != 0)
    }

    /// Zero timeouts (that stage off) made C slock exit after locking. Xvfb
    /// has no DPMS, so there this checks that rslock carries on without it.
    #[test]
    fn sets_and_restores() {
        let Some(xvfb) = Xvfb::start() else { return };
        let x = Conn::open(&xvfb);
        // SAFETY: open connection.
        if unsafe { dpms::DPMSCapable(x.0) } == 0 {
            assert!(Dpms::set(x.0, 30).is_none());
        } else {
            // SAFETY: open connection.
            unsafe {
                dpms::DPMSSetTimeouts(x.0, 0, 0, 600);
                dpms::DPMSDisable(x.0);
            }
            let dpms = Dpms::set(x.0, 30).expect("DPMS");
            assert_eq!(timeouts(x.0), (30, 30, 30, true));
            drop(dpms);
            assert_eq!(timeouts(x.0), (0, 0, 600, false));
        }
    }
}
