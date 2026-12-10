//! Checking a password through PAM. Runs in the user helper (see `auth`),
//! as the invoking user: that's who pam_unix will check a password for
//! without root, and the service is the user's choice.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

#[repr(C)]
struct Message {
    style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct Response {
    resp: *mut c_char,
    retcode: c_int,
}

type ConvFn = extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int;

#[repr(C)]
struct Conv {
    conv: ConvFn,
    appdata: *mut c_void,
}

enum Handle {}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start_confdir(
        service: *const c_char,
        user: *const c_char,
        conv: *const Conv,
        confdir: *const c_char,
        pamh: *mut *mut Handle,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut Handle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(pamh: *mut Handle, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut Handle, status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut Handle, errnum: c_int) -> *const c_char;
}

/// Dies unless `service` names a file in the PAM config directories. PAM
/// falls back to its "other" service for unknown names, which usually
/// denies everything: a typo would lock the screen for good.
pub fn check_service(service: &str) {
    if !service_exists(
        service,
        &[Path::new("/etc/pam.d"), Path::new("/usr/lib/pam.d")],
    ) {
        die!("pam_service {service:?}: no such PAM service");
    }
}

fn service_exists(service: &str, dirs: &[&Path]) -> bool {
    !service.is_empty()
        && !service.contains('/')
        && dirs.iter().any(|dir| dir.join(service).is_file())
}

/// Whether `password` lets `user` in through `service`: authentication,
/// then the account check (expired, locked...).
pub fn authenticate(service: &str, user: &CStr, password: &CStr) -> Result<(), String> {
    run(service, user, password, None)
}

/// `authenticate`, reading the service from `confdir` instead of the
/// system's PAM directories (tests).
fn run(service: &str, user: &CStr, password: &CStr, confdir: Option<&CStr>) -> Result<(), String> {
    let service = CString::new(service).map_err(|e| e.to_string())?;
    let conv = Conv {
        conv: converse,
        appdata: password.as_ptr().cast_mut().cast(),
    };
    let confdir = confdir.map_or(ptr::null(), CStr::as_ptr);
    let mut pamh = ptr::null_mut();
    // SAFETY: NUL-terminated strings and a `conv` that outlive the handle,
    // which is ended before returning.
    unsafe {
        let mut status =
            pam_start_confdir(service.as_ptr(), user.as_ptr(), &conv, confdir, &mut pamh);
        if status != PAM_SUCCESS {
            return Err(format!("pam_start failed ({status})"));
        }
        status = pam_authenticate(pamh, 0);
        if status == PAM_SUCCESS {
            status = pam_acct_mgmt(pamh, 0);
        }
        let out = if status == PAM_SUCCESS {
            Ok(())
        } else {
            Err(CStr::from_ptr(pam_strerror(pamh, status))
                .to_string_lossy()
                .into_owned())
        };
        pam_end(pamh, status);
        out
    }
}

/// Answers every prompt with the password: the module asked for it, and
/// there's no one to ask anything else. Messages go to stderr.
extern "C" fn converse(
    n: c_int,
    msgs: *mut *const Message,
    out: *mut *mut Response,
    password: *mut c_void,
) -> c_int {
    let Ok(n) = usize::try_from(n) else {
        return PAM_CONV_ERR;
    };
    if n == 0 || msgs.is_null() || out.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: Linux-PAM passes `n` message pointers and expects a malloc'd
    // array of `n` responses with malloc'd strings, which it frees.
    unsafe {
        let resps = libc::calloc(n, size_of::<Response>()).cast::<Response>();
        if resps.is_null() {
            return PAM_BUF_ERR;
        }
        for i in 0..n {
            let msg_ptr = *msgs.add(i);
            if msg_ptr.is_null() {
                free(resps, i);
                return PAM_CONV_ERR;
            }
            let msg = &*msg_ptr;
            match msg.style {
                PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => {
                    let copy = libc::strdup(password.cast());
                    if copy.is_null() {
                        free(resps, i);
                        return PAM_BUF_ERR;
                    }
                    (*resps.add(i)).resp = copy;
                }
                PAM_ERROR_MSG | PAM_TEXT_INFO if !msg.msg.is_null() => {
                    warn!("{}", CStr::from_ptr(msg.msg).to_string_lossy());
                }
                PAM_ERROR_MSG | PAM_TEXT_INFO => {}
                _ => {
                    free(resps, i);
                    return PAM_CONV_ERR;
                }
            }
        }
        *out = resps;
    }
    PAM_SUCCESS
}

/// Frees the first `n` responses (wiping the passwords) and the array.
unsafe fn free(resps: *mut Response, n: usize) {
    for i in 0..n {
        // SAFETY: (caller) `resps` holds at least `n` responses, each NULL or
        // a strdup'd string.
        unsafe {
            let s = (*resps.add(i)).resp;
            if !s.is_null() {
                libc::explicit_bzero(s.cast(), libc::strlen(s));
                libc::free(s.cast());
            }
        }
    }
    // SAFETY: (caller) calloc'd.
    unsafe { libc::free(resps.cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn service_check_rejects_missing_and_traversal() {
        let dir = std::env::temp_dir().join(format!("rslock-pam-svc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("login"), "").unwrap();
        std::fs::write(dir.join("sub/nested"), "").unwrap();
        let dirs = [dir.as_path()];

        assert!(service_exists("login", &dirs));
        assert!(!service_exists("missing", &dirs));
        assert!(!service_exists("", &dirs));
        assert!(!service_exists(".", &dirs));
        assert!(!service_exists("..", &dirs));
        assert!(!service_exists("sub", &dirs));
        assert!(!service_exists("sub/nested", &dirs));
        assert!(!service_exists("../login", &dirs));
        assert!(!service_exists("login\0", &dirs));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A service whose only check is that the password is "hunter2", which
    /// pam_exec reads through the conversation.
    #[test]
    fn checks_the_password() {
        let dir = std::env::temp_dir().join(format!("rslock-pam-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // PAM config has no quoting, so the check goes in a script.
        let script = dir.join("check");
        std::fs::write(&script, "#!/bin/sh\nread -r p\n[ \"$p\" = hunter2 ]\n").unwrap();
        std::fs::set_permissions(&script, PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(
            dir.join("test"),
            format!(
                "auth required pam_exec.so quiet expose_authtok {}\n\
                 account required pam_permit.so\n",
                script.display()
            ),
        )
        .unwrap();
        let confdir = CString::new(dir.to_str().unwrap()).unwrap();
        let check = |pw: &CStr| run("test", c"nobody", pw, Some(&confdir));
        assert_eq!(check(c"hunter2"), Ok(()));
        assert!(check(c"hunter3").is_err());
        assert!(check(c"").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
