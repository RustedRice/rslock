//! The icon and message on a lock window, drawn with Xft.

use std::ffi::{CString, c_int};

use x11::xft::{self, XftColor, XftDraw, XftFont};
use x11::xinerama;
use x11::xlib::{self, Display, Window};

use crate::config::Config;
use crate::input::Color;

/// Pixels from the icon's first baseline down to the message's.
const TEXT_OFFSET: c_int = 100;

/// Fonts and colors for one screen, opened once.
pub struct Text {
    dpy: *mut Display,
    screen: c_int,
    draw: *mut XftDraw,
    icon_font: *mut XftFont,
    text_font: *mut XftFont,
    /// Indexed by `Color`.
    colors: [XftColor; Color::ALL.len()],
}

impl Text {
    /// Dies if a font or color can't be loaded.
    pub fn new(dpy: *mut Display, screen: c_int, win: Window, config: &Config) -> Self {
        // SAFETY: `dpy` is open, `screen` is one of its screens and `win`
        // is on it.
        unsafe {
            let visual = xlib::XDefaultVisual(dpy, screen);
            let cmap = xlib::XDefaultColormap(dpy, screen);
            let colors = Color::ALL.map(|c| {
                let name = config.color(c);
                let cname = cstring(name);
                let mut color = std::mem::zeroed();
                if xft::XftColorAllocName(dpy, visual, cmap, cname.as_ptr(), &mut color) == 0 {
                    die!("cannot allocate color {name:?}");
                }
                color
            });
            let draw = xft::XftDrawCreate(dpy, win, visual, cmap);
            if draw.is_null() {
                die!("cannot create XftDraw");
            }
            Self {
                dpy,
                screen,
                draw,
                icon_font: open_font(dpy, screen, &config.icon_font),
                text_font: open_font(dpy, screen, &config.text_font),
                colors,
            }
        }
    }

    /// The pixel value of `color`.
    #[cfg(test)]
    pub fn pixel(&self, color: Color) -> std::ffi::c_ulong {
        self.colors[color as usize].pixel
    }

    /// Draws `icon` in `color` and `message` below it in the foreground
    /// color, centered on the first monitor.
    pub fn draw(&self, icon: &str, message: &str, color: Color) {
        let area = self.first_monitor();
        self.lines(self.icon_font, icon, area, 0, color);
        self.lines(
            self.text_font,
            message,
            area,
            TEXT_OFFSET,
            Color::Foreground,
        );
    }

    fn lines(&self, font: *mut XftFont, text: &str, area: Rect, offset: c_int, color: Color) {
        if text.is_empty() {
            return;
        }
        let width = |s: &str| {
            // SAFETY: `font` is open; the extents are written by Xft.
            unsafe {
                let mut ext = std::mem::zeroed();
                xft::XftTextExtentsUtf8(self.dpy, font, s.as_ptr(), s.len() as c_int, &mut ext);
                c_int::from(ext.xOff)
            }
        };
        // SAFETY: `font` is open.
        let line_height = unsafe { (*font).height };
        for (x, y, line) in layout(text, area, offset, line_height, 8 * width(" "), width) {
            // SAFETY: everything is open; `line` is valid UTF-8 of that length.
            unsafe {
                xft::XftDrawStringUtf8(
                    self.draw,
                    &self.colors[color as usize],
                    font,
                    x,
                    y,
                    line.as_ptr(),
                    line.len() as c_int,
                );
            }
        }
    }

    /// The first Xinerama monitor, or the whole screen without Xinerama.
    fn first_monitor(&self) -> Rect {
        // SAFETY: `dpy` is open; the screen list is freed here.
        unsafe {
            if xinerama::XineramaIsActive(self.dpy) != 0 {
                let mut n = 0;
                let info = xinerama::XineramaQueryScreens(self.dpy, &mut n);
                if !info.is_null() {
                    let first = (n > 0).then(|| *info);
                    xlib::XFree(info.cast());
                    if let Some(m) = first {
                        return Rect {
                            x: m.x_org.into(),
                            y: m.y_org.into(),
                            w: m.width.into(),
                            h: m.height.into(),
                        };
                    }
                }
            }
            Rect {
                x: 0,
                y: 0,
                w: xlib::XDisplayWidth(self.dpy, self.screen),
                h: xlib::XDisplayHeight(self.dpy, self.screen),
            }
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        // SAFETY: `dpy` is still open; each handle was created in `new` and
        // isn't used again.
        unsafe {
            let visual = xlib::XDefaultVisual(self.dpy, self.screen);
            let cmap = xlib::XDefaultColormap(self.dpy, self.screen);
            for color in &mut self.colors {
                xft::XftColorFree(self.dpy, visual, cmap, color);
            }
            xft::XftFontClose(self.dpy, self.icon_font);
            xft::XftFontClose(self.dpy, self.text_font);
            xft::XftDrawDestroy(self.draw);
        }
    }
}

fn cstring(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| die!("NUL in {s:?}"))
}

fn open_font(dpy: *mut Display, screen: c_int, name: &str) -> *mut XftFont {
    // SAFETY: `dpy` is open; `name` is NUL-terminated.
    let font = unsafe { xft::XftFontOpenName(dpy, screen, cstring(name).as_ptr()) };
    if font.is_null() {
        die!("cannot load font {name:?}");
    }
    font
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
}

/// Where each line of `text` goes, as baseline positions: the lines form a
/// left-aligned block, centered across `area` with its middle line a bit
/// above 3/7 of the way down, then moved `offset` down. Leading tabs indent
/// a line by `tab` pixels each. Empty lines take space but aren't returned.
fn layout(
    text: &str,
    area: Rect,
    offset: c_int,
    line_height: c_int,
    tab: c_int,
    width: impl Fn(&str) -> c_int,
) -> Vec<(c_int, c_int, &str)> {
    let lines: Vec<_> = text
        .split('\n')
        .map(|line| {
            let rest = line.trim_start_matches('\t');
            ((line.len() - rest.len()) as c_int * tab, rest)
        })
        .collect();
    let block = lines
        .iter()
        .map(|&(indent, rest)| indent + width(rest))
        .max()
        .unwrap_or(0);
    let x = area.x + (area.w - block) / 2;
    let y = area.y + area.h * 3 / 7 - (lines.len() as c_int - 1) * line_height / 3 + offset;
    (0..)
        .zip(lines)
        .filter(|(_, (_, rest))| !rest.is_empty())
        .map(|(k, (indent, rest))| (x + indent, y + k * line_height, rest))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 10,
        y: 0,
        w: 700,
        h: 700,
    };

    /// 10 pixels per byte.
    fn width(s: &str) -> c_int {
        s.len() as c_int * 10
    }

    #[test]
    fn one_line_is_centered() {
        assert_eq!(
            layout("locked", AREA, 0, 30, 80, width),
            [(10 + 320, 300, "locked")]
        );
        assert_eq!(layout("", AREA, 100, 30, 80, width), []);
    }

    #[test]
    fn lines_form_a_block() {
        // Widest line 20 + 50: the block starts at 10 + (700 - 70) / 2.
        // Three lines: the first moves up by 2 * 30 / 3.
        assert_eq!(
            layout("abc\n\n\t\tdefgh", AREA, 100, 30, 10, width),
            [(325, 380, "abc"), (345, 440, "defgh")]
        );
    }
}
