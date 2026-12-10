//! The lock window background: `bgimage` or a screenshot, blurred and
//! pixelated with Imlib2.
//!
//! Imlib2 decodes images with dlopen'd loaders, so it only runs once rslock
//! is `nobody` for good. The image file is opened earlier, as the user.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::os::fd::IntoRawFd;
use std::ptr::NonNull;

use x11::xlib::{self, Colormap, Display, Drawable, Pixmap, Visual};

#[link(name = "Imlib2")]
unsafe extern "C" {
    fn imlib_context_set_display(display: *mut Display);
    fn imlib_context_set_visual(visual: *mut Visual);
    fn imlib_context_set_colormap(colormap: Colormap);
    fn imlib_context_set_drawable(drawable: Drawable);
    fn imlib_context_set_image(image: *mut c_void);
    fn imlib_context_set_anti_alias(anti_alias: c_char);
    fn imlib_context_set_blend(blend: c_char);
    fn imlib_load_image_fd(fd: c_int, file: *const c_char) -> *mut c_void;
    fn imlib_get_error() -> c_int;
    fn imlib_strerror(err: c_int) -> *const c_char;
    fn imlib_create_image_from_drawable(
        mask: Pixmap,
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        need_to_grab_x: c_char,
    ) -> *mut c_void;
    fn imlib_create_cropped_scaled_image(
        src_x: c_int,
        src_y: c_int,
        src_width: c_int,
        src_height: c_int,
        dst_width: c_int,
        dst_height: c_int,
    ) -> *mut c_void;
    fn imlib_image_get_width() -> c_int;
    fn imlib_image_get_height() -> c_int;
    fn imlib_image_blur(radius: c_int);
    fn imlib_render_image_on_drawable(x: c_int, y: c_int);
    fn imlib_free_image();
}

/// `bgimage`, opened with the user's permissions but not decoded yet.
pub struct ImageFile {
    file: File,
    /// Only used to guess the format.
    name: CString,
}

impl ImageFile {
    /// Opens `path`; `None` if it's empty (use a screenshot). Dies if it
    /// can't be opened.
    pub fn open(path: &str) -> Option<Self> {
        if path.is_empty() {
            return None;
        }
        let file = File::open(path).unwrap_or_else(|e| die!("{path}: {e}"));
        let name = CString::new(path).unwrap_or_else(|_| die!("NUL in {path:?}"));
        Some(Self { file, name })
    }

    /// Decodes the image. Dies if it isn't one Imlib2 can read.
    pub fn load(self) -> Image {
        // SAFETY: the fd is ours to give away (Imlib2 closes it); `name`
        // is NUL-terminated.
        let image = unsafe { imlib_load_image_fd(self.file.into_raw_fd(), self.name.as_ptr()) };
        Image::new(image).unwrap_or_else(|| {
            // SAFETY: Imlib2 returns a static string for any error code.
            let why = unsafe { CStr::from_ptr(imlib_strerror(imlib_get_error())) };
            die!("{}: {}", self.name.to_string_lossy(), why.to_string_lossy())
        })
    }
}

/// An Imlib2 image, freed on drop.
pub struct Image(NonNull<c_void>);

impl Image {
    fn new(image: *mut c_void) -> Option<Self> {
        NonNull::new(image).map(Self)
    }

    /// Makes this the image Imlib2 calls work on.
    fn select(&self) {
        // SAFETY: a live image.
        unsafe { imlib_context_set_image(self.0.as_ptr()) };
    }

    /// A copy stretched to `w`x`h` (at least 1x1).
    fn scaled(&self, w: c_int, h: c_int) -> Self {
        self.select();
        // SAFETY: the context image is live.
        let image = unsafe {
            let (sw, sh) = (imlib_image_get_width(), imlib_image_get_height());
            imlib_create_cropped_scaled_image(0, 0, sw, sh, w.max(1), h.max(1))
        };
        Self::new(image).unwrap_or_else(|| die!("cannot scale image to {w}x{h}"))
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        self.select();
        // SAFETY: frees the context image, which isn't used again.
        unsafe { imlib_free_image() };
    }
}

/// The background for `screen`: `image` stretched to the screen, or a
/// screenshot of it without one, then blurred by `blur` pixels and cut
/// into `pixel`-sized squares (0 and 1 turn each off).
pub fn pixmap(
    dpy: *mut Display,
    screen: c_int,
    image: Option<&Image>,
    blur: u32,
    pixel: u32,
) -> Pixmap {
    // SAFETY: `dpy` is open and `screen` is one of its screens.
    let (root, w, h, depth) = unsafe {
        let root = xlib::XRootWindow(dpy, screen);
        imlib_context_set_display(dpy);
        imlib_context_set_visual(xlib::XDefaultVisual(dpy, screen));
        imlib_context_set_colormap(xlib::XDefaultColormap(dpy, screen));
        imlib_context_set_drawable(root);
        // Transparent parts of `bgimage` would otherwise be blended with
        // whatever a fresh pixmap holds.
        imlib_context_set_blend(0);
        let w = xlib::XDisplayWidth(dpy, screen);
        let h = xlib::XDisplayHeight(dpy, screen);
        (root, w, h, xlib::XDefaultDepth(dpy, screen))
    };
    let mut bg = match image {
        Some(image) => image.scaled(w, h),
        None => {
            // SAFETY: the context drawable is the root window, `w`x`h` big.
            let shot = unsafe { imlib_create_image_from_drawable(0, 0, 0, w, h, 1) };
            Image::new(shot).unwrap_or_else(|| die!("cannot take a screenshot of screen {screen}"))
        }
    };
    if blur > 0 {
        bg.select();
        // SAFETY: the context image is live.
        unsafe { imlib_image_blur(blur.try_into().unwrap_or(c_int::MAX)) };
    }
    if pixel > 1 {
        let n = c_int::try_from(pixel).unwrap_or(c_int::MAX);
        let small = bg.scaled(w / n, h / n);
        // Blown back up without smoothing, so each pixel becomes a square.
        // SAFETY: a plain context setting.
        unsafe { imlib_context_set_anti_alias(0) };
        bg = small.scaled(w, h);
        // SAFETY: a plain context setting.
        unsafe { imlib_context_set_anti_alias(1) };
    }
    bg.select();
    // SAFETY: `dpy` is open; the pixmap is the context image's size.
    unsafe {
        let pixmap = xlib::XCreatePixmap(dpy, root, w as _, h as _, depth as _);
        imlib_context_set_drawable(pixmap);
        imlib_render_image_on_drawable(0, 0);
        pixmap
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xvfb::{Conn, Xvfb};
    use std::ffi::c_ulong;

    /// The 640x480 pixels of `pixmap`, row by row; frees `pixmap`.
    fn pixels(x: &Conn, pixmap: Pixmap) -> Vec<c_ulong> {
        // SAFETY: open connection; the image is freed here.
        unsafe {
            let img = xlib::XGetImage(x.0, pixmap, 0, 0, 640, 480, !0, xlib::ZPixmap);
            assert!(!img.is_null());
            let mut out = Vec::new();
            for y in 0..480 {
                for x in 0..640 {
                    out.push(xlib::XGetPixel(img, x, y));
                }
            }
            xlib::XDestroyImage(img);
            xlib::XFreePixmap(x.0, pixmap);
            out
        }
    }

    #[test]
    fn screenshot_of_the_screen() {
        let Some(xvfb) = Xvfb::start() else { return };
        let x = Conn::open(&xvfb);
        // SAFETY: open connection.
        unsafe {
            xlib::XSetWindowBackground(x.0, x.root(), 0x336699);
            xlib::XClearWindow(x.0, x.root());
        }
        let bg = pixmap(x.0, 0, None, 0, 1);
        assert!(pixels(&x, bg).iter().all(|&p| p == 0x336699));
    }

    #[test]
    fn image_pixelated_into_squares() {
        let Some(xvfb) = Xvfb::start() else { return };
        let x = Conn::open(&xvfb);
        // 640x480 of noise, so any smoothing would show.
        let mut ppm = b"P6 640 480 255\n".to_vec();
        let mut seed = 1u32;
        ppm.extend((0..640 * 480 * 3).map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as u8
        }));
        let path = std::env::temp_dir().join(format!("rslock-test-{}.ppm", std::process::id()));
        std::fs::write(&path, ppm).unwrap();
        let image = ImageFile::open(path.to_str().unwrap()).unwrap().load();
        std::fs::remove_file(&path).unwrap();

        let px = pixels(&x, pixmap(x.0, 0, Some(&image), 0, 8));
        let at = |x: usize, y: usize| px[y * 640 + x];
        for y in 0..480 {
            for x in 0..640 {
                assert_eq!(at(x, y), at(x / 8 * 8, y / 8 * 8), "({x}, {y})");
            }
        }
        assert_ne!(at(0, 0), at(8, 0));
    }

    #[test]
    fn blur_softens_sharp_edge() {
        let Some(xvfb) = Xvfb::start() else { return };
        let x = Conn::open(&xvfb);
        // Left half black, right half white.
        let mut ppm = b"P6 640 480 255\n".to_vec();
        for _ in 0..480 {
            ppm.extend(std::iter::repeat_n(0u8, 320 * 3));
            ppm.extend(std::iter::repeat_n(255u8, 320 * 3));
        }
        let path = std::env::temp_dir().join(format!("rslock-blur-{}.ppm", std::process::id()));
        std::fs::write(&path, ppm).unwrap();
        let image = ImageFile::open(path.to_str().unwrap()).unwrap().load();
        std::fs::remove_file(&path).unwrap();

        let px = pixels(&x, pixmap(x.0, 0, Some(&image), 5, 1));
        let at = |x: usize, y: usize| px[y * 640 + x];
        // Far from the boundary stays black/white; the boundary blends into gray.
        assert_eq!(at(0, 240), 0x000000);
        assert_eq!(at(639, 240), 0xffffff);
        let edge = at(320, 240);
        assert!(edge != 0x000000 && edge != 0xffffff, "edge={edge:#08x}");
    }
}
