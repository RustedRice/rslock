//! Settings: built-in defaults, overridden by `rslock.toml`.
//!
//! The file is flat `key = value` lines, a small subset of TOML: values are
//! quoted strings, whole numbers or `true`/`false`, `#` starts a comment.
//! Anything else, unknown keys included, is an error, so a typo can't
//! quietly leave a default in place.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::str::Chars;

use crate::input::Color;

#[derive(Debug, PartialEq)]
pub struct Config {
    pub color_foreground: String,
    pub color_init: String,
    pub color_input: String,
    pub color_inputalt: String,
    pub color_failed: String,
    pub color_caps: String,
    pub color_pam: String,
    /// Treat a cleared input like a wrong password (color).
    pub fail_on_clear: bool,
    /// 0 turns blur off.
    pub blur_radius: u32,
    /// 0 or 1 turns pixelation off.
    pub pixel_size: u32,
    /// Seconds after locking in which mouse or key input cancels the lock.
    pub time_to_cancel: u32,
    pub icon_font: String,
    pub display_icon: String,
    pub text_font: String,
    /// Also set with `-m`.
    pub display_text: String,
    /// Empty: use a screenshot.
    pub bg_image: String,
    /// Failed attempts before `fail_command` runs; 0 never runs it.
    pub fail_count: u32,
    pub fail_command: String,
    /// Ignore control keys (Shift, Ctrl+C...) instead of treating them as a clear.
    pub control_key_clear: bool,
    pub enable_dpms: bool,
    /// Seconds before the monitor turns off (DPMS takes 16 bits).
    pub monitor_time: u16,
    pub enable_pam: bool,
    pub pam_service: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            color_foreground: "#ffffff".into(),
            color_init: "#2d2d2d".into(),
            color_input: "#005577".into(),
            color_inputalt: "#227799".into(),
            color_failed: "#CC3333".into(),
            color_caps: "red".into(),
            color_pam: "#9400D3".into(),
            fail_on_clear: true,
            blur_radius: 0,
            pixel_size: 8,
            time_to_cancel: 3,
            icon_font: "FontAwesome:size=92".into(),
            display_icon: "\u{f023}".into(),
            text_font: "Sans:size=20".into(),
            display_text: "Type password to unlock".into(),
            bg_image: String::new(),
            fail_count: 10,
            fail_command: "shutdown -h now".into(),
            control_key_clear: false,
            enable_dpms: true,
            monitor_time: 30,
            enable_pam: false,
            pam_service: "login".into(),
        }
    }
}

impl Config {
    /// The defaults, overridden by `rslock/rslock.toml` in `$XDG_CONFIG_HOME`
    /// or `~/.config`, if there is one. Dies if it can't be read or parsed.
    pub fn load() -> Self {
        let Some(path) = path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        ) else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text).unwrap_or_else(|e| die!("{}:{e}", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => Self::default(),
            Err(e) => die!("{}: {e}", path.display()),
        }
    }

    /// The X color name for `color`.
    pub fn color(&self, color: Color) -> &str {
        match color {
            Color::Foreground => &self.color_foreground,
            Color::Init => &self.color_init,
            Color::Input => &self.color_input,
            Color::InputAlt => &self.color_inputalt,
            Color::Failed => &self.color_failed,
            Color::Caps => &self.color_caps,
            Color::Pam => &self.color_pam,
        }
    }
}

/// Where `rslock.toml` lives, given `$XDG_CONFIG_HOME` and `$HOME`. Relative
/// paths don't count (XDG says to ignore them).
fn path(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |v: Option<OsString>| v.map(PathBuf::from).filter(|p| p.is_absolute());
    let dir = absolute(xdg).or_else(|| Some(absolute(home)?.join(".config")))?;
    Some(dir.join("rslock/rslock.toml"))
}

/// Applies the settings in `text` to the defaults. Errors start with the
/// line number: `3: unknown key "foo"`.
fn parse(text: &str) -> Result<Config, String> {
    let mut c = Config::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        set(&mut c, line).map_err(|e| format!("{}: {e}", n + 1))?;
    }
    Ok(c)
}

/// Applies one `key = value` line.
fn set(c: &mut Config, line: &str) -> Result<(), String> {
    let (key, v) = line.split_once('=').ok_or("expected key = value")?;
    let (key, v) = (key.trim(), v.trim());
    match key {
        "color_foreground" => c.color_foreground = string(v)?,
        "color_init" => c.color_init = string(v)?,
        "color_input" => c.color_input = string(v)?,
        "color_inputalt" => c.color_inputalt = string(v)?,
        "color_failed" => c.color_failed = string(v)?,
        "color_caps" => c.color_caps = string(v)?,
        "color_pam" => c.color_pam = string(v)?,
        "failonclear" => c.fail_on_clear = boolean(v)?,
        "blurradius" => c.blur_radius = number(v)?,
        "pixelsize" => c.pixel_size = number(v)?,
        "timetocancel" => c.time_to_cancel = number(v)?,
        "icon_font" => c.icon_font = string(v)?,
        "display_icon" => c.display_icon = string(v)?,
        "text_font" => c.text_font = string(v)?,
        "display_text" => c.display_text = string(v)?,
        "bgimage" => c.bg_image = string(v)?,
        "failcount" => c.fail_count = number(v)?,
        "failcommand" => c.fail_command = string(v)?,
        "controlkeyclear" => c.control_key_clear = boolean(v)?,
        "enabledpms" => c.enable_dpms = boolean(v)?,
        "monitortime" => {
            c.monitor_time = number(v)?
                .try_into()
                .map_err(|_| format!("at most 65535, got {}", bare(v)))?
        }
        "enablepam" => c.enable_pam = boolean(v)?,
        "pam_service" => c.pam_service = string(v)?,
        _ => return Err(format!("unknown key {key:?}")),
    }
    Ok(())
}

/// A value without quotes, minus any trailing comment.
fn bare(v: &str) -> &str {
    v.split('#').next().unwrap_or_default().trim_end()
}

fn number(v: &str) -> Result<u32, String> {
    let v = bare(v);
    v.parse()
        .map_err(|_| format!("expected a whole number, got {v}"))
}

fn boolean(v: &str) -> Result<bool, String> {
    let v = bare(v);
    match v {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected true or false, got {v}")),
    }
}

/// A "basic" (escapes allowed) or 'literal' TOML string.
fn string(v: &str) -> Result<String, String> {
    let mut chars = v.chars();
    let quote = match chars.next() {
        Some(q @ ('"' | '\'')) => q,
        _ => return Err(format!("expected a quoted string, got {v}")),
    };
    let mut s = String::new();
    loop {
        match chars.next().ok_or("unterminated string")? {
            c if c == quote => break,
            '\\' if quote == '"' => s.push(escape(&mut chars)?),
            c => s.push(c),
        }
    }
    let rest = chars.as_str().trim_start();
    if !rest.is_empty() && !rest.starts_with('#') {
        return Err(format!("unexpected {rest:?} after the string"));
    }
    Ok(s)
}

/// The character for the escape after a backslash.
fn escape(chars: &mut Chars) -> Result<char, String> {
    Ok(match chars.next() {
        Some('"') => '"',
        Some('\\') => '\\',
        Some('n') => '\n',
        Some('t') => '\t',
        Some(u @ ('u' | 'U')) => {
            let len = if u == 'u' { 4 } else { 8 };
            let hex: String = chars.by_ref().take(len).collect();
            let valid = hex.len() == len && hex.chars().all(|c| c.is_ascii_hexdigit());
            valid
                .then(|| char::from_u32(u32::from_str_radix(&hex, 16).ok()?))
                .flatten()
                .ok_or_else(|| format!("bad escape \\{u}{hex}"))?
        }
        Some(c) => return Err(format!("unknown escape \\{c}")),
        None => return Err("unterminated string".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_file_matches_defaults() {
        assert_eq!(parse(include_str!("../rslock.toml")), Ok(Config::default()));
    }

    /// The README's tables list every key with the default `rslock.toml`
    /// sets, so neither can drift from the other.
    #[test]
    fn readme_documents_every_setting() {
        let readme = include_str!("../README.md");
        let keys: Vec<_> = include_str!("../rslock.toml")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(" = "))
            .collect();
        assert_eq!(keys.len(), 23, "{keys:?}");
        for (key, default) in keys {
            let row = format!("| `{key}` | `{default}` |");
            assert!(readme.contains(&row), "README.md has no {row}");
        }
    }

    #[test]
    fn overrides() {
        let c = parse(
            r##"
            # a comment
            color_init = "#000000"   # not a comment start: inside the string
              color_failed='C:\red'
            failonclear = false # trailing comment
            pixelsize = 1
            display_icon = "\uf023 \"locked\"\t\U0001F512"
            display_text = ""
            "##,
        )
        .unwrap();
        assert_eq!(c.color_init, "#000000");
        assert_eq!(c.color_failed, r"C:\red");
        assert!(!c.fail_on_clear);
        assert_eq!(c.pixel_size, 1);
        assert_eq!(c.display_icon, "\u{f023} \"locked\"\t\u{1F512}");
        assert_eq!(c.display_text, "");
        assert_eq!(c.color_input, Config::default().color_input);
    }

    #[test]
    fn errors_name_the_line() {
        let err = |text| parse(text).unwrap_err();
        assert_eq!(err("\n\nuser = \"root\""), r#"3: unknown key "user""#);
        assert_eq!(err("[colors]"), "1: expected key = value");
        assert_eq!(err("failonclear = 1"), "1: expected true or false, got 1");
        assert_eq!(
            err("failonclear = yes # note"),
            "1: expected true or false, got yes"
        );
        assert_eq!(err("pixelsize = -1"), "1: expected a whole number, got -1");
        assert_eq!(err("monitortime = 65536"), "1: at most 65535, got 65536");
        assert_eq!(
            err("color_init = red"),
            "1: expected a quoted string, got red"
        );
        assert_eq!(err("color_init = \"red"), "1: unterminated string");
        assert_eq!(
            err("color_init = \"red\" x"),
            r#"1: unexpected "x" after the string"#
        );
        assert_eq!(err(r#"display_icon = "\x""#), r"1: unknown escape \x");
        assert_eq!(err(r#"display_icon = "\u12""#), r#"1: bad escape \u12""#);
    }

    #[test]
    fn finds_the_file() {
        let p =
            |xdg: Option<&str>, home: Option<&str>| path(xdg.map(Into::into), home.map(Into::into));
        let file = |s: &str| Some(PathBuf::from(s));
        assert_eq!(p(Some("/x"), Some("/h")), file("/x/rslock/rslock.toml"));
        assert_eq!(p(None, Some("/h")), file("/h/.config/rslock/rslock.toml"));
        assert_eq!(
            p(Some(""), Some("/h")),
            file("/h/.config/rslock/rslock.toml")
        );
        assert_eq!(
            p(Some("rel"), Some("/h")),
            file("/h/.config/rslock/rslock.toml")
        );
        assert_eq!(p(None, None), None);
        assert_eq!(p(None, Some("")), None);
    }
}
