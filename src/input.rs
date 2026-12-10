//! The password being typed, what each key does to it, and which color the
//! screen shows. No X calls here.

use std::ffi::{CStr, c_uint};
use std::ptr;
use std::sync::atomic::{Ordering, compiler_fence};

use x11::keysym::*;
use x11::xlib::{KeySym, LockMask};

/// What a key press does.
#[derive(Debug, PartialEq)]
pub enum Key<'a> {
    /// Ignored outright: function, keypad and similar keys.
    Skip,
    /// Return: check the password.
    Submit,
    /// Escape or Ctrl+U.
    Clear,
    /// BackSpace.
    Erase,
    /// Printable text to append.
    Text(&'a [u8]),
    /// Volume, playback or brightness: passed on to the root window, so
    /// whatever handles them there still can.
    Media,
    /// Anything else (modifiers, control characters): changes nothing, but
    /// still counts as input for the color, unless `control_key_clear` says
    /// to ignore them.
    Other,
}

/// Classifies a key press from its keysym and the text `XLookupString` gave.
/// With `control_key_clear`, keys that would be `Other` (Caps Lock aside)
/// are skipped, so pressing Shift on an empty input doesn't count as
/// clearing it.
#[allow(non_upper_case_globals)] // the XK_ names are X's
pub fn key(ksym: KeySym, text: &[u8], control_key_clear: bool) -> Key<'_> {
    let ksym = match ksym as u32 {
        XK_KP_Enter => XK_Return,
        k @ XK_KP_0..=XK_KP_9 => k - XK_KP_0 + XK_0,
        k => k,
    };
    // Xutil.h's IsKeypadKey, IsFunctionKey, IsMiscFunctionKey, IsPFKey and
    // IsPrivateKeypadKey.
    if matches!(ksym, 0xff80..=0xffbd | 0xffbe..=0xffe0 | 0xff60..=0xff6b | 0x1100_0000..=0x1100_ffff)
    {
        return Key::Skip;
    }
    match (ksym, text) {
        (
            XF86XK_AudioPlay
            | XF86XK_AudioStop
            | XF86XK_AudioPrev
            | XF86XK_AudioNext
            | XF86XK_AudioRaiseVolume
            | XF86XK_AudioLowerVolume
            | XF86XK_AudioMute
            | XF86XK_AudioMicMute
            | XF86XK_MonBrightnessDown
            | XF86XK_MonBrightnessUp,
            _,
        ) => Key::Media,
        (XK_Return, _) => Key::Submit,
        (XK_Escape, _) | (_, [0x15]) => Key::Clear,
        (XK_BackSpace, _) => Key::Erase,
        (XK_Caps_Lock, _) => Key::Other,
        (_, [c, ..]) if !c.is_ascii_control() => Key::Text(text),
        _ if control_key_clear => Key::Skip,
        _ => Key::Other,
    }
}

/// Whether Caps Lock is on after a key press with modifier `state`: the
/// state is from before the press, so a Caps Lock press flips it.
#[allow(non_upper_case_globals)]
pub fn caps_lock(state: c_uint, ksym: KeySym) -> bool {
    (state & LockMask != 0) != (ksym as u32 == XK_Caps_Lock)
}

/// The configured colors. All but `Foreground` show the input state, as the
/// icon's color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    /// The message, and the icon until the first key press.
    Foreground,
    /// Input cleared, with nothing failed yet.
    Init,
    /// Typing, odd length.
    Input,
    /// Typing, even length, so each key press shows.
    InputAlt,
    /// Wrong password, or input cleared with `fail_on_clear`.
    Failed,
    /// Typing with Caps Lock on.
    Caps,
    /// Waiting for PAM to check the password.
    Pam,
}

impl Color {
    pub const ALL: [Color; 7] = [
        Color::Foreground,
        Color::Init,
        Color::Input,
        Color::InputAlt,
        Color::Failed,
        Color::Caps,
        Color::Pam,
    ];
}

/// The color for `len` typed bytes, with Caps Lock on or not, after a failed
/// attempt or not.
pub fn color(len: usize, caps: bool, failed: bool, fail_on_clear: bool) -> Color {
    if len > 0 && caps {
        Color::Caps
    } else if len % 2 == 1 {
        Color::Input
    } else if len > 0 {
        Color::InputAlt
    } else if failed || fail_on_clear {
        Color::Failed
    } else {
        Color::Init
    }
}

/// A password buffer that is never reallocated (so no stray copies are left
/// on the heap) and is wiped when cleared or dropped. Always NUL-terminated,
/// so it can go straight to `crypt`.
pub struct Password {
    buf: [u8; 256],
    len: usize,
}

impl Password {
    pub fn new() -> Self {
        Self {
            buf: [0; 256],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn as_cstr(&self) -> &CStr {
        CStr::from_bytes_until_nul(&self.buf).expect("buffer keeps a trailing NUL")
    }

    /// Appends `text`, or drops it if it wouldn't fit.
    pub fn push(&mut self, text: &[u8]) {
        let end = self.len + text.len();
        if end < self.buf.len() {
            self.buf[self.len..end].copy_from_slice(text);
            self.len = end;
        }
    }

    /// Drops the last byte. Keys give Latin-1, one byte per character.
    pub fn pop(&mut self) {
        if self.len > 0 {
            self.len -= 1;
            self.buf[self.len] = 0;
        }
    }

    pub fn clear(&mut self) {
        wipe(&mut self.buf);
        self.len = 0;
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe(&mut self.buf);
    }
}

/// Zeroes `buf` in a way the compiler won't optimize out.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, exclusive reference.
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(ksym: u32, text: &[u8]) -> Key<'_> {
        key(KeySym::from(ksym), text, false)
    }

    #[test]
    fn keys() {
        assert_eq!(k(XK_a, b"a"), Key::Text(b"a"));
        assert_eq!(k(XK_Return, b"\r"), Key::Submit);
        assert_eq!(k(XK_KP_Enter, b"\r"), Key::Submit);
        assert_eq!(k(XK_KP_5, b"5"), Key::Text(b"5"));
        assert_eq!(k(XK_Escape, b"\x1b"), Key::Clear);
        assert_eq!(k(XK_u, b"\x15"), Key::Clear);
        assert_eq!(k(XK_BackSpace, b"\x08"), Key::Erase);
        assert_eq!(k(XK_F1, b""), Key::Skip);
        assert_eq!(k(XK_KP_Add, b"+"), Key::Skip);
        assert_eq!(k(XK_Shift_L, b""), Key::Other);
        // Ctrl+C and friends never end up in the password.
        assert_eq!(k(XK_c, b"\x03"), Key::Other);
        assert_eq!(k(XK_eacute, b"\xe9"), Key::Text(b"\xe9"));
        assert_eq!(k(XF86XK_AudioMute, b""), Key::Media);
        assert_eq!(k(XK_Caps_Lock, b""), Key::Other);
    }

    #[test]
    fn control_key_clear() {
        let k = |ksym: u32, text| key(KeySym::from(ksym), text, true);
        assert_eq!(k(XK_Shift_L, b""), Key::Skip);
        assert_eq!(k(XK_c, b"\x03"), Key::Skip);
        assert_eq!(k(XK_u, b"\x15"), Key::Clear);
        assert_eq!(k(XK_Caps_Lock, b""), Key::Other);
        assert_eq!(k(XK_a, b"a"), Key::Text(b"a"));
    }

    #[test]
    fn caps() {
        let a = KeySym::from(XK_a);
        let caps = KeySym::from(XK_Caps_Lock);
        assert!(!caps_lock(0, a));
        assert!(caps_lock(LockMask, a));
        assert!(caps_lock(0, caps));
        assert!(!caps_lock(LockMask, caps));
    }

    #[test]
    fn colors() {
        assert_eq!(color(0, false, false, false), Color::Init);
        assert_eq!(color(0, false, false, true), Color::Failed);
        assert_eq!(color(0, true, true, false), Color::Failed);
        assert_eq!(color(1, false, true, true), Color::Input);
        assert_eq!(color(2, false, true, true), Color::InputAlt);
        assert_eq!(color(3, true, false, false), Color::Caps);
    }

    #[test]
    fn password() {
        let mut pw = Password::new();
        pw.push(b"hunter");
        pw.push(b"22");
        pw.pop();
        assert_eq!(pw.as_cstr(), c"hunter2");
        assert_eq!(pw.len(), 7);
        pw.clear();
        assert_eq!(pw.as_cstr(), c"");
        pw.pop();
        assert_eq!(pw.len(), 0);
    }

    #[test]
    fn password_drops_what_does_not_fit() {
        let mut pw = Password::new();
        pw.push(&[b'a'; 254]);
        pw.push(b"bc");
        assert_eq!(pw.len(), 254);
        pw.push(b"b");
        assert_eq!(pw.len(), 255);
        assert_eq!(pw.as_cstr().to_bytes().len(), 255);
    }
}
