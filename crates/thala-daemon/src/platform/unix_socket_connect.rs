//! 本檔由 container.rs 以 #[path] 引入；unsafe 只留在 platform/，不在 platform/mod.rs 增列模組宣告。
#![cfg(unix)]
#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn connect(path: &Path, deadline: Instant) -> io::Result<bool> {
    connect_impl(
        path,
        deadline,
        &mut |fd, addr, len| {
            // SAFETY: fd 與位址由 connect_impl 建立並保持有效。
            let rc = unsafe { libc::connect(fd, (addr as *const libc::sockaddr_un).cast(), len) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        },
        &mut |fd, timeout| {
            let millis = timeout.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
            let mut pollfd = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: pollfd 指向一個有效且可寫的 pollfd。
            let rc = unsafe { libc::poll(&mut pollfd, 1, millis) };
            if rc < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(rc > 0)
            }
        },
    )
}

#[cfg(test)]
pub(super) fn connect_with(
    path: &Path,
    deadline: Instant,
    connect: &mut dyn FnMut() -> io::Result<()>,
    poll: &mut dyn FnMut(Duration) -> io::Result<bool>,
) -> io::Result<bool> {
    connect_impl(
        path,
        deadline,
        &mut |_, _, _| connect(),
        &mut |_, timeout| poll(timeout),
    )
}

fn connect_impl(
    path: &Path,
    deadline: Instant,
    connect: &mut dyn FnMut(RawFd, &libc::sockaddr_un, libc::socklen_t) -> io::Result<()>,
    poll: &mut dyn FnMut(RawFd, Duration) -> io::Result<bool>,
) -> io::Result<bool> {
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: sockaddr_un 的全零值可作為初始化的空位址。
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Unix socket path",
        ));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    // SAFETY: 參數為有效的 socket 類型與旗標。
    let raw = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 成功的 socket 呼叫回傳唯一擁有的有效 fd。
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Unix connect timed out",
            ));
        }
        let error = match connect(fd.as_raw_fd(), &addr, len) {
            Ok(()) => return Ok(true),
            Err(error) => error,
        };
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ENOENT | libc::ECONNREFUSED | libc::EACCES | libc::EPERM) => {
                return Ok(false)
            }
            Some(libc::EINPROGRESS | libc::EALREADY) => break,
            _ => return Err(error),
        }
    }
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Unix connect timed out",
            ));
        }
        match poll(fd.as_raw_fd(), remaining) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
        let mut result: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&result) as libc::socklen_t;
        // SAFETY: result 與 len 指向大小正確的可寫緩衝區，fd 有效。
        if unsafe {
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&mut result as *mut libc::c_int).cast(),
                &mut len,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        return match result {
            0 => Ok(true),
            libc::ENOENT | libc::ECONNREFUSED | libc::EACCES | libc::EPERM => Ok(false),
            other => Err(io::Error::from_raw_os_error(other)),
        };
    }
}
