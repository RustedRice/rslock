# rslock

A Rust port of slock, the simple screen locker for X.

It ports [slock](https://tools.suckless.org/slock) 1.6 with a set of patches applied
(pixelated screenshot background, lock icon and message, Caps Lock color,
PAM, DPMS, ...) and a TOML config file. rslock keeps all of that and nearly
all of the config keys, and fixes the C fork's bugs along the way, a few of
them security holes.

## What's different from slock

### slock patches applied

These are built in, and most can be turned off in the config file. The
second column says which key controls each one, and where rslock does
something different from the original patch.

| Patch | In rslock |
|---|---|
| [alternate-colors](https://tools.suckless.org/slock/patches/alternate-colors/) | The icon switches between `color_input` and `color_inputalt` with every key, so each press shows. |
| [blur-pixelated-screen](https://tools.suckless.org/slock/patches/blur-pixelated-screen/) | The background is a screenshot of each screen, blurred by `blurradius` and cut into `pixelsize` squares. Pixelated by default, not blurred. |
| [capscolor](https://tools.suckless.org/slock/patches/capscolor/) | The icon turns `color_caps` while you type with Caps Lock on. |
| [control-clear](https://tools.suckless.org/slock/patches/control-clear/) | Off by default: with `controlkeyclear = true`, keys that type nothing (Shift, Ctrl+C, ...) are ignored instead of counting as a cleared input. |
| [dpms](https://tools.suckless.org/slock/patches/dpms/) | `enabledpms` turns the monitor off after `monitortime` seconds while locked. Your DPMS settings are put back on unlock. |
| [dwmlogoandblurscreen](https://tools.suckless.org/slock/patches/dwmlogoandblurscreen/) | The dwm logo is replaced by `display_icon`, a glyph drawn with `icon_font` (Font Awesome's lock by default). |
| [failure-command](https://tools.suckless.org/slock/patches/failure-command/) | After `failcount` wrong passwords, `failcommand` runs with `sh -c`, as you, and again after each wrong password after that. |
| [mediakeys](https://tools.suckless.org/slock/patches/mediakeys/) | Volume, mute, playback and brightness keys still reach whatever handles them on the root window. |
| [message-xft](https://github.com/nathanielevan/slock/blob/master/slock-message-xft-20210315-ae681c5.patch) | `display_text`, or `-m`, is drawn under the icon with `text_font`. `\n` starts a new line and leading tabs indent it. |
| [pam_auth](https://tools.suckless.org/slock/patches/pam_auth/) | Off by default: `enablepam = true` checks the password through the `pam_service` PAM service. The icon shows `color_pam` while it checks. |
| [quickcancel](https://tools.suckless.org/slock/patches/quickcancel/) | A key press or mouse move in the first `timetocancel` seconds unlocks without a password. Any key does, not just the mouse. |

### Other changes

- **Lock icon** instead of the dwm logo; any glyph in any font.
- **Background image.** `bgimage` replaces the screenshot with an image,
  stretched to each screen, then blurred and pixelated the same way.
- **Config file.** Colors, fonts, text and every switch are set in
  `rslock.toml` instead of `config.h`; see [Configuration](#configuration).

## Usage

    rslock [-v] [-m message] [cmd [arg ...]]

| Flag | What it does |
|---|---|
| `-m message` | Show `message` instead of `display_text`. |
| `-v` | Print the version. |
| `cmd [arg ...]` | Run `cmd`, as you, once the screen is locked. |

`rslock(1)` has the same in man page form.

### Examples

Lock the screen, then suspend:

    rslock systemctl suspend

Leave a message:

    rslock -m "$(printf 'Out for lunch\n\tback at 1')"

Lock after 5 minutes idle, and before suspending, with
[xss-lock](https://bitbucket.org/raymonad/xss-lock), in `~/.xinitrc` or
your window manager's autostart. The first `timetocancel` seconds still
let you cancel an idle lock with a nudge of the mouse:

    xset s 300
    xss-lock -- rslock &

## Configuration

rslock reads `$XDG_CONFIG_HOME/rslock/rslock.toml`, or
`~/.config/rslock/rslock.toml` when `XDG_CONFIG_HOME` is unset.

The file is optional, and so is every key in it: a missing key keeps the
default. Unknown keys and bad values are errors, not warnings: rslock
won't lock and tells you the file and line, so a typo never silently does
nothing (or locks you out).

[`rslock.toml`](rslock.toml) in this repo sets every key to its default,
with a comment on each (`make install` puts it in
`/usr/local/share/doc/rslock/`). Copy it as a starting point, or start from
an empty file and add only what you want to change:

```toml
text_font = "JetBrains Mono:size=16"
display_text = "Locked.\nType password to unlock"
color_input = "#458588"
color_inputalt = "#83a598"
pixelsize = 0
blurradius = 12
failcount = 0
```

The format is a small part of TOML: one `key = value` per line, values
being quoted strings, whole numbers or `true`/`false`, `#` starting a
comment. No tables or arrays. `"..."` strings take TOML's escapes (`\n`,
`\t`, `\"`, `\\`, `\uXXXX`); `'...'` strings are taken as is.

### Settings

| Key | Default | What it does |
|---|---|---|
| `display_text` | `"Type password to unlock"` | The message under the icon. `\n` starts a new line, leading `\t`s indent it. `-m` overrides it; `""` shows none. |
| `text_font` | `"Sans:size=20"` | Xft font for the message. |
| `display_icon` | `"\uf023"` | The icon, any text. The default is Font Awesome's lock; `""` shows none. |
| `icon_font` | `"FontAwesome:size=92"` | Xft font for the icon. |
| `bgimage` | `""` | Image to show instead of a screenshot, any format Imlib2 reads. An absolute path; `~` isn't expanded. |
| `blurradius` | `0` | Blur radius in pixels; 0 turns blur off. |
| `pixelsize` | `8` | Size of the pixelation squares; 0 or 1 turns pixelation off. |
| `timetocancel` | `3` | Seconds after locking in which a key press or mouse move unlocks without a password; 0 turns it off. |
| `failonclear` | `true` | Show `color_failed` when the input is cleared, not only after a wrong password. |
| `controlkeyclear` | `false` | Ignore keys that type nothing, so pressing Shift or Ctrl on an empty input doesn't count as clearing it. |
| `failcount` | `10` | Wrong passwords before `failcommand` runs; 0 never runs it. |
| `failcommand` | `"shutdown -h now"` | Run with `sh -c`, as you, after `failcount` wrong passwords and after each one after that. `""` runs nothing. |
| `enabledpms` | `true` | Turn the monitor off after `monitortime` while locked. Your DPMS settings come back on unlock. |
| `monitortime` | `30` | Seconds before the monitor turns off, at most 65535. |
| `enablepam` | `false` | Check the password through PAM instead of reading your hash from the shadow file. |
| `pam_service` | `"login"` | PAM service to use: a file in `/etc/pam.d` or `/usr/lib/pam.d`. |

### Colors

The colors are the icon's (and the message's): the background stays the
screenshot or `bgimage`. Each is an X color name or `#rrggbb`.

| Key | Default | Shown |
|---|---|---|
| `color_foreground` | `"#ffffff"` | For the message, and for the icon until the first key press. |
| `color_init` | `"#2d2d2d"` | Input cleared, with no wrong password yet and `failonclear = false`. |
| `color_input` | `"#005577"` | Typing: after an odd number of chars. |
| `color_inputalt` | `"#227799"` | Typing: after an even number of chars. |
| `color_failed` | `"#CC3333"` | After a wrong password, or a cleared input with `failonclear`. |
| `color_caps` | `"red"` | Typing with Caps Lock on. |
| `color_pam` | `"#9400D3"` | While PAM checks the password. |

### Coming from slock

The C fork's `slock.toml` takes a few changes to work as `rslock.toml`;
rslock points at the line of anything it doesn't take:

- Change switches from `1`/`0` to `true`/`false`.
- Delete `user` and `group`.
- Delete `enableblur` and `enablepixel`. If either was `0`, set
  `blurradius` or `pixelsize` to `0` instead.

## Keys

| Key | What it does |
|---|---|
| Return | Check the password. Keypad Enter works too. |
| Escape, Ctrl+u | Clear the input. |
| BackSpace | Erase the last char. |
| Media keys | Passed on: volume, mute, playback and brightness still work. |
| Function and keypad keys | Ignored, except keypad digits, which type digits. |

Nothing is shown as you type, not even dots; only the icon's color
changes.

## Security

rslock has to be setuid root (`make install` does that), and gets rid of
root as soon as it can:

- It reads your config and opens `bgimage` as you, so it can't be pointed
  at files you couldn't read.
- As root it reads your password hash from the shadow file (unless
  `enablepam` is on) and keeps the
  OOM killer away from itself, so running out of memory can't unlock the
  screen.
- It forks a helper that becomes you for good, to run the post-lock
  command and `failcommand` and to check passwords with PAM.
- Then it drops to `nobody` for good, and only then decodes `bgimage`.

Two ways around any X screen locker are switching to another VT and
killing the X server with Ctrl+Alt+Backspace. To close them, turn both
off in your `xorg.conf`:

    Section "ServerFlags"
        Option "DontVTSwitch" "True"
        Option "DontZap"      "True"
    EndSection

## Building

Needs Rust and the X, Imlib2, PAM and libxcrypt development packages:

- Fedora: `libX11-devel libXrandr-devel libXft-devel libXinerama-devel
  libXext-devel imlib2-devel pam-devel libxcrypt-devel`
- Arch: `base-devel rust libx11 libxrandr libxft libxinerama imlib2`
  (`pam` and `libxcrypt` are in `base`; `rustup` works in place of
  `rust`).

Then:

    make
    make test

`make test` drives the real lock window in a private Xvfb when `Xvfb` is
installed (`xorg-x11-server-Xvfb` on Fedora, `xorg-server-xvfb` on Arch),
and skips those tests when it isn't.

The default icon needs a font fontconfig matches as `FontAwesome`: Font
Awesome 4, `fontawesome4-fonts` on Fedora. With a newer Font Awesome, set
`icon_font` to the family `fc-list | grep -i awesome` shows, e.g.
`"Font Awesome 6 Free:style=Solid:size=92"`.

## Installing

    make
    sudo make install

Run `make` as yourself first: `make install` doesn't build, so cargo never
runs as root. It installs `rslock` setuid root under `/usr/local`, with its
man page, and the sample config as
`/usr/local/share/doc/rslock/rslock.toml`. To start from it:

    mkdir -p ~/.config/rslock
    cp /usr/local/share/doc/rslock/rslock.toml ~/.config/rslock/

`PREFIX`, `MANPREFIX` and `DESTDIR` work as in slock. `sudo make uninstall`
removes it all again.

## License

MIT, see [LICENSE](LICENSE).
