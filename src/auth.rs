//! Privileges and the password hash: the parts that need root.

use std::ffi::{CStr, CString, c_char, c_uint};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command};
use std::ptr;
use std::sync::Mutex;

use crate::{input, pam};

#[link(name = "crypt")]
unsafe extern "C" {
    fn crypt(key: *const c_char, salt: *const c_char) -> *mut c_char;
}

/// `crypt(3)` uses a static result buffer, so serialize access across threads.
static CRYPT: Mutex<()> = Mutex::new(());

/// Hashes `key` with the method and salt in `setting`, or `None` if
/// `setting` isn't a hash libcrypt understands (it returns NULL or a
/// failure token starting with '*').
fn hash_with(key: &CStr, setting: &CStr) -> Option<CString> {
    let _guard = CRYPT.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: both are NUL-terminated; the result points to static storage
    // and is copied before releasing the lock.
    let out = unsafe { crypt(key.as_ptr(), setting.as_ptr()) };
    if out.is_null() {
        return None;
    }
    // SAFETY: non-null results are NUL-terminated.
    let out = unsafe { CStr::from_ptr(out) };
    (!out.to_bytes().starts_with(b"*")).then(|| out.to_owned())
}

/// Whether `password` matches `hash`.
pub fn matches(hash: &CStr, password: &CStr) -> bool {
    hash_with(password, hash).is_some_and(|h| h.as_c_str() == hash)
}

/// The current user's password hash, from the shadow file if need be. Dies
/// if it can't be read, or if it's one no password can match.
pub fn hash() -> CString {
    // SAFETY: getpwuid/getspnam return NULL or a pointer to static storage,
    // copied out before any other passwd call.
    let hash = unsafe {
        *libc::__errno_location() = 0;
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            match Error::last_os_error() {
                e if e.raw_os_error() != Some(0) => die!("getpwuid: {e}"),
                _ => die!("cannot retrieve password entry"),
            }
        }
        let mut hash = CStr::from_ptr((*pw).pw_passwd);
        if hash == c"x" {
            *libc::__errno_location() = 0;
            let sp = libc::getspnam((*pw).pw_name);
            if sp.is_null() {
                match Error::last_os_error() {
                    e if e.kind() == ErrorKind::PermissionDenied => {
                        die!(
                            "getspnam: cannot retrieve shadow entry. rslock has to be setuid root: sudo make install"
                        );
                    }
                    e if e.raw_os_error() != Some(0) => die!("getspnam: {e}"),
                    _ => die!("getspnam: no shadow entry (try enablepam = true)"),
                }
            }
            hash = CStr::from_ptr((*sp).sp_pwdp);
        }
        hash.to_owned()
    };
    // Catches locked accounts ("!", "*") and unsupported methods up front,
    // instead of a screen nothing can unlock.
    if hash_with(c"", &hash).is_none() {
        die!("crypt: your password hash can't be checked");
    }
    hash
}

/// The uid and gid of `user` and `group`.
pub fn lookup(user: &str, group: &str) -> (libc::uid_t, libc::gid_t) {
    let not_found = |e: Error| match e.raw_os_error() {
        Some(0) | None => "entry not found".to_string(),
        _ => e.to_string(),
    };
    let user_c = CString::new(user).unwrap();
    let group_c = CString::new(group).unwrap();
    // SAFETY: NUL-terminated names; results are read before the next call.
    unsafe {
        *libc::__errno_location() = 0;
        let pw = libc::getpwnam(user_c.as_ptr());
        if pw.is_null() {
            die!("getpwnam {user}: {}", not_found(Error::last_os_error()));
        }
        let uid = (*pw).pw_uid;
        *libc::__errno_location() = 0;
        let gr = libc::getgrnam(group_c.as_ptr());
        if gr.is_null() {
            die!("getgrnam {group}: {}", not_found(Error::last_os_error()));
        }
        (uid, (*gr).gr_gid)
    }
}

/// Switches to `uid`/`gid` for good, dropping supplementary groups.
pub fn drop_privileges(uid: libc::uid_t, gid: libc::gid_t) {
    // SAFETY: plain syscalls.
    unsafe {
        if libc::setgroups(0, ptr::null()) < 0 {
            die!("setgroups: {}", Error::last_os_error());
        }
        if libc::setgid(gid) < 0 {
            die!("setgid: {}", Error::last_os_error());
        }
        if libc::setuid(uid) < 0 {
            die!("setuid: {}", Error::last_os_error());
        }
    }
}

/// Runs `f` with the invoking user's permissions instead of root's, so a
/// setuid rslock can't be pointed at files that user couldn't read.
pub fn as_real_user<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: plain syscalls. The saved set-user-ID keeps root, so the
    // effective ids can be switched back.
    unsafe {
        let (egid, euid) = (libc::getegid(), libc::geteuid());
        if libc::setegid(libc::getgid()) < 0 {
            die!("setegid: {}", Error::last_os_error());
        }
        if libc::seteuid(libc::getuid()) < 0 {
            die!("seteuid: {}", Error::last_os_error());
        }
        let out = f();
        if libc::seteuid(euid) < 0 {
            die!("seteuid: {}", Error::last_os_error());
        }
        if libc::setegid(egid) < 0 {
            die!("setegid: {}", Error::last_os_error());
        }
        out
    }
}

/// A helper process that does what rslock can't do as `nobody`, as the
/// invoking user: run the post-lock command, run the fail command (`nobody`
/// can't suspend or shut anything down), and check a password through PAM
/// (pam_unix only checks your own password without root). Forked while
/// rslock can still switch to that user.
pub struct UserHelper {
    stream: Option<UnixStream>,
    pid: libc::pid_t,
}

const RUN_POST_LOCK: u8 = b'c';
const RUN_FAIL_COMMAND: u8 = b'f';
const CHECK_PASSWORD: u8 = b'p';

impl UserHelper {
    /// Forks the helper. Call it before reading the hash or opening the
    /// display, so the helper has neither.
    pub fn spawn(fail_command: &str, pam_service: &str, post_lock_command: &[String]) -> Self {
        let (ours, theirs) = UnixStream::pair().unwrap_or_else(|e| die!("socketpair: {e}"));
        // SAFETY: rslock has no other threads yet, so the child is free to
        // allocate.
        match unsafe { libc::fork() } {
            -1 => die!("fork: {}", Error::last_os_error()),
            0 => {
                drop(ours);
                let theirs = above_stdio(theirs);
                keep_only(theirs.as_raw_fd());
                serve(theirs, fail_command, pam_service, post_lock_command)
            }
            pid => Self {
                stream: Some(ours),
                pid,
            },
        }
    }

    fn stream(&self) -> &UnixStream {
        self.stream.as_ref().expect("stream live until drop")
    }

    /// Starts the post-lock command; doesn't wait for it.
    pub fn run_post_lock_command(&self) {
        if let Err(e) = self.stream().write_all(&[RUN_POST_LOCK]) {
            warn!("post-lock command: {e}");
        }
    }

    /// Starts the fail command; doesn't wait for it.
    pub fn run_fail_command(&self) {
        if let Err(e) = self.stream().write_all(&[RUN_FAIL_COMMAND]) {
            warn!("fail command: {e}");
        }
    }

    /// Whether PAM accepts `password` (at most 255 bytes, as `Password`
    /// keeps it).
    pub fn check_password(&self, password: &CStr) -> bool {
        let pw = password.to_bytes();
        let mut request = [0u8; 257];
        request[0] = CHECK_PASSWORD;
        request[1] = u8::try_from(pw.len()).expect("password longer than 255 bytes");
        request[2..2 + pw.len()].copy_from_slice(pw);
        let mut stream = self.stream();
        let sent = stream.write_all(&request[..2 + pw.len()]);
        input::wipe(&mut request);
        let mut reply = [0];
        match sent.and_then(|()| stream.read_exact(&mut reply)) {
            Ok(()) => reply[0] == 1,
            Err(e) => {
                warn!("PAM helper: {e}");
                false
            }
        }
    }
}

impl Drop for UserHelper {
    fn drop(&mut self) {
        // Close the socket first so the helper sees EOF and exits, then reap it.
        drop(self.stream.take());
        loop {
            // SAFETY: `self.pid` is a child we spawned and haven't reaped yet.
            let r = unsafe { libc::waitpid(self.pid, ptr::null_mut(), 0) };
            if r >= 0 || Error::last_os_error().kind() != ErrorKind::Interrupted {
                break;
            }
        }
    }
}

/// Moves `stream` out of fds 0..=2 if stdin/stdout/stderr were closed when
/// rslock started, so stderr writes can never corrupt the helper protocol.
fn above_stdio(stream: UnixStream) -> UnixStream {
    if stream.as_raw_fd() >= 3 {
        return stream;
    }
    // SAFETY: `stream` is an open fd; on success `fd` is a fresh owned fd.
    let fd = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        die!("helper: fcntl: {}", Error::last_os_error());
    }
    // SAFETY: `fd` was just created by `F_DUPFD_CLOEXEC`.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    UnixStream::from(owned)
}

/// Closes every fd but stdio and `fd`. Anything else inherited is not the
/// helper's to keep; another helper's socket would keep that one from ever
/// seeing rslock exit.
fn keep_only(fd: RawFd) {
    let fd = fd as c_uint;
    // SAFETY: plain syscalls; nothing in this process uses the other fds.
    let closed = unsafe {
        (fd <= 3 || libc::close_range(3, fd - 1, 0) == 0)
            && libc::close_range((fd + 1).max(3), c_uint::MAX, 0) == 0
    };
    if !closed {
        die!("helper: close_range: {}", Error::last_os_error());
    }
}

/// The helper: becomes the invoking user for good, then serves requests
/// until rslock exits (end of file).
fn serve(
    mut requests: UnixStream,
    fail_command: &str,
    pam_service: &str,
    post_lock_command: &[String],
) -> ! {
    // SAFETY: plain syscalls. With root as the effective id, setuid sets the
    // saved id too, so root is gone for good. getpwuid's result is copied
    // before any other passwd call.
    let user = unsafe {
        if libc::setgid(libc::getgid()) < 0 {
            die!("helper: setgid: {}", Error::last_os_error());
        }
        if libc::setuid(libc::getuid()) < 0 {
            die!("helper: setuid: {}", Error::last_os_error());
        }
        let pw = libc::getpwuid(libc::getuid());
        (!pw.is_null()).then(|| CStr::from_ptr((*pw).pw_name).to_owned())
    };
    // Commands still running: not waited for, so a slow one can't hold up
    // the next password check, but reaped once done.
    let mut running = Vec::new();
    let mut kind = [0];
    while requests.read_exact(&mut kind).is_ok() {
        running.retain_mut(|c: &mut Child| !matches!(c.try_wait(), Ok(Some(_))));
        match kind[0] {
            RUN_POST_LOCK => {
                if let Some((prog, rest)) = post_lock_command.split_first() {
                    match Command::new(prog).args(rest).spawn() {
                        Ok(child) => running.push(child),
                        Err(e) => warn!("post-lock command: {prog}: {e}"),
                    }
                }
            }
            RUN_FAIL_COMMAND => match Command::new("sh").arg("-c").arg(fail_command).spawn() {
                Ok(child) => running.push(child),
                Err(e) => warn!("fail command: sh: {e}"),
            },
            CHECK_PASSWORD => {
                let mut len = [0];
                // Zeroed, so the password is NUL-terminated wherever it ends.
                let mut buf = [0u8; 256];
                let ok = requests.read_exact(&mut len).is_ok()
                    && requests.read_exact(&mut buf[..usize::from(len[0])]).is_ok();
                if !ok {
                    break;
                }
                let password = CStr::from_bytes_until_nul(&buf).expect("zero-filled");
                let result = match &user {
                    Some(user) => pam::authenticate(pam_service, user, password),
                    None => Err("cannot retrieve password entry".into()),
                };
                input::wipe(&mut buf);
                if let Err(e) = &result {
                    warn!("PAM: {e}");
                }
                if requests.write_all(&[u8::from(result.is_ok())]).is_err() {
                    break;
                }
            }
            other => die!("helper: unknown request {other}"),
        }
    }
    std::process::exit(0)
}

/// Keeps the OOM killer away, so it can't unlock the screen.
pub fn dont_kill_me() {
    match std::fs::write("/proc/self/oom_score_adj", "-1000") {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            die!("unable to disable OOM killer. rslock has to be setuid root: sudo make install")
        }
        Err(e) => die!("/proc/self/oom_score_adj: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_the_right_password() {
        let hash = hash_with(c"hunter2", c"$6$saltsalt$").unwrap();
        assert!(matches(&hash, c"hunter2"));
        assert!(!matches(&hash, c"hunter3"));
        assert!(!matches(&hash, c""));
    }

    #[test]
    fn helper_runs_the_fail_command() {
        let out = std::env::temp_dir().join(format!("rslock-fail-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let helper = UserHelper::spawn(&format!("printf x >> '{}'", out.display()), "", &[]);
        helper.run_fail_command();
        helper.run_fail_command();
        drop(helper);
        // The helper starts both runs, then sees the closed socket and
        // exits.
        for _ in 0..100 {
            if std::fs::read(&out).is_ok_and(|b| b == b"xx") {
                std::fs::remove_file(&out).unwrap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("got {:?}", std::fs::read_to_string(&out));
    }

    #[test]
    fn helper_runs_the_post_lock_command() {
        let out = std::env::temp_dir().join(format!("rslock-cmd-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let cmd: Vec<String> = [
            "sh",
            "-c",
            "printf '%s|%s' \"$1\" \"$2\" > \"$3\"",
            "--",
            "a b",
            "c",
            &out.to_string_lossy(),
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let helper = UserHelper::spawn("", "", &cmd);
        helper.run_post_lock_command();
        drop(helper);
        for _ in 0..100 {
            if std::fs::read(&out).is_ok_and(|b| b == b"a b|c") {
                std::fs::remove_file(&out).unwrap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("got {:?}", std::fs::read_to_string(&out));
    }

    #[test]
    fn helper_survives_bad_post_lock_command() {
        let out = std::env::temp_dir().join(format!("rslock-badcmd-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let cmd = vec!["/nonexistent/rslock-post-lock-cmd".to_string()];
        let helper = UserHelper::spawn(&format!("printf ok > '{}'", out.display()), "", &cmd);
        helper.run_post_lock_command();
        helper.run_fail_command();
        drop(helper);
        for _ in 0..100 {
            if std::fs::read(&out).is_ok_and(|b| b == b"ok") {
                std::fs::remove_file(&out).unwrap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("got {:?}", std::fs::read_to_string(&out));
    }

    /// The round trip; `pam` tests PAM itself. A service that doesn't exist
    /// falls back to "other", which denies.
    #[test]
    fn helper_answers_password_checks() {
        let helper = UserHelper::spawn("", "rslock-test-no-such-service", &[]);
        assert!(!helper.check_password(c"hunter2"));
        assert!(!helper.check_password(&CString::new([b'a'; 255]).unwrap()));
    }

    #[test]
    fn locked_accounts_match_nothing() {
        assert!(hash_with(c"", c"!").is_none());
        assert!(!matches(c"!", c""));
        assert!(!matches(c"*", c""));
        assert!(!matches(c"", c""));
    }
}
