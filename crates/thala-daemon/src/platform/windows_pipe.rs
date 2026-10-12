#![cfg(windows)]
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    DuplicateHandle, GetLastError, LocalFree, DUPLICATE_SAME_ACCESS, ERROR_BROKEN_PIPE,
    ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
    ERROR_PIPE_NOT_CONNECTED, ERROR_SEM_TIMEOUT, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Foundation::{FALSE, GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PeekNamedPipe, SetNamedPipeHandleState, WaitNamedPipeW,
    PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::IO::CancelSynchronousIo;

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer is returned by a Windows LocalAlloc-based API.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn own_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: a successful Win32 handle-returning API transfers one owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn current_user_security_descriptor() -> io::Result<LocalAllocation> {
    let mut token_handle = null_mut();
    // SAFETY: the current process pseudo-handle is valid and token_handle is writable.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle) };
    if opened == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = own_handle(token_handle)?;

    let mut required = 0_u32;
    // SAFETY: this first call requests the required buffer size; a null buffer is
    // permitted by GetTokenInformation for that query.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            null_mut(),
            0,
            &mut required,
        );
    }
    if required == 0 {
        return Err(io::Error::last_os_error());
    }

    let words = (required as usize).div_ceil(size_of::<usize>());
    let mut token_user_buffer = vec![0_usize; words];
    // SAFETY: the aligned buffer is at least `required` bytes and the API writes
    // the TOKEN_USER value reported by the sizing call above.
    let queried = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            token_user_buffer.as_mut_ptr().cast(),
            required,
            &mut required,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: the successful TokenUser query initialized a TOKEN_USER at the
    // beginning of the suitably aligned output buffer.
    let sid = unsafe { (*token_user_buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut sid_string = null_mut();
    // SAFETY: sid points into the live TOKEN_USER buffer; sid_string is writable.
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut sid_string) };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid_allocation = LocalAllocation(sid_string.cast());

    // SAFETY: ConvertSidToStringSidW returned a valid NUL-terminated wide string.
    let sid_length = unsafe {
        let mut length = 0;
        while *sid_string.add(length) != 0 {
            length += 1;
        }
        length
    };
    // SAFETY: the slice covers the SID string excluding its terminating NUL.
    let sid_text =
        unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, sid_length)) };
    let sddl = wide(&format!("D:P(A;;GA;;;{sid_text})"));
    let mut descriptor = null_mut();
    // SAFETY: sddl is NUL-terminated and descriptor points to writable storage.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(sid_allocation);
    Ok(LocalAllocation(descriptor))
}

/// Create a local byte-mode duplex pipe restricted to the current user's SID.
pub fn create_server_pipe(name: &str) -> io::Result<OwnedHandle> {
    create_server_pipe_instance(name, true)
}

/// Create a local server instance; only the first instance claims the name atomically.
pub fn create_server_pipe_instance(name: &str, first_instance: bool) -> io::Result<OwnedHandle> {
    let name = wide(name);
    let descriptor = current_user_security_descriptor()?;
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: FALSE,
    };
    let first_instance_flag = if first_instance {
        FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        0
    };
    // SAFETY: name is NUL-terminated, security remains alive for the call, and
    // the mode explicitly rejects remote clients while using byte framing.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | first_instance_flag,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &security,
        )
    };
    own_handle(handle)
}

/// Complete a blocking server-side connection; an already-connected client is success.
pub fn connect_named_pipe(server: &OwnedHandle) -> io::Result<()> {
    // SAFETY: server is an open Named Pipe server handle; null selects a blocking
    // connection without an OVERLAPPED structure.
    let connected = unsafe { ConnectNamedPipe(server.as_raw_handle(), null_mut()) };
    // SAFETY: GetLastError reads the calling thread's Win32 error state.
    let error = unsafe { GetLastError() };
    if connected != 0 || error == ERROR_PIPE_CONNECTED {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Duplicate the calling thread handle so another thread can cancel its synchronous I/O.
pub fn duplicate_current_thread_for_cancellation() -> io::Result<OwnedHandle> {
    let mut duplicate = null_mut();
    // SAFETY: both process and thread handles are valid pseudo-handles for the current process;
    // DuplicateHandle writes one owned handle to `duplicate` on success.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut duplicate,
            0,
            FALSE,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if duplicated == 0 {
        return Err(io::Error::last_os_error());
    }
    own_handle(duplicate)
}

/// Cancel pending synchronous I/O issued by the thread represented by `thread`.
pub fn cancel_synchronous_io(thread: &OwnedHandle) -> io::Result<bool> {
    // SAFETY: `thread` is a duplicated handle to a live thread with the same access as the
    // current-thread pseudo-handle from which it was created.
    if unsafe { CancelSynchronousIo(thread.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_NOT_FOUND as i32) {
            return Ok(false);
        }
        return Err(error);
    }
    Ok(true)
}

/// Identify a synchronous operation cancelled by `CancelSynchronousIo`.
pub fn is_synchronous_io_cancelled(error: &io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as i32)
}

/// Read a live local Named Pipe handle's mode for monitor transport assertions.
pub fn named_pipe_mode(handle: &impl AsRawHandle) -> io::Result<u32> {
    let mut mode = 0_u32;
    // SAFETY: `handle` is supplied by the caller and the required mode output is writable; all
    // optional outputs are null because the monitor only inspects blocking/read framing flags.
    let queried = unsafe {
        windows_sys::Win32::System::Pipes::GetNamedPipeHandleStateW(
            handle.as_raw_handle(),
            &mut mode,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    };
    if queried == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(mode)
    }
}

/// Switch a connected local pipe instance to pollable I/O for bounded monitor reads and writes.
pub fn set_pipe_nonblocking(handle: &OwnedHandle) -> io::Result<()> {
    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    // SAFETY: handle is an open Named Pipe handle and `mode` is writable for the call.
    let changed =
        unsafe { SetNamedPipeHandleState(handle.as_raw_handle(), &mode, null_mut(), null_mut()) };
    if changed == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Identify errors caused by a client that connected and closed before server acceptance.
pub fn is_client_disconnected(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == ERROR_NO_DATA as i32
            || code == ERROR_BROKEN_PIPE as i32
            || code == ERROR_PIPE_NOT_CONNECTED as i32
    })
}

/// Return whether ConnectNamedPipe is still waiting for a client in nonblocking mode.
pub fn is_pipe_listening(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_PIPE_LISTENING as i32)
}

/// Open the client end of a local Named Pipe as a standard file handle.
pub fn open_client_pipe(name: &str) -> io::Result<File> {
    let name = wide(name);
    // SAFETY: name is NUL-terminated; the other null handles request default
    // security and no template file.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    let handle = own_handle(handle)?;
    Ok(File::from(handle))
}

/// Open a monitor client handle in blocking mode until its shared connect deadline.
pub fn open_monitor_client_pipe_until(name: &str, deadline: Instant) -> io::Result<File> {
    open_client_pipe_until(name, deadline)
}

fn open_client_pipe_until(name: &str, deadline: Instant) -> io::Result<File> {
    open_client_pipe_until_with_busy_hook(name, deadline, || {})
}

#[cfg(test)]
pub(crate) fn open_monitor_client_pipe_until_with_busy_hook(
    name: &str,
    deadline: Instant,
    on_pipe_busy: impl FnMut(),
) -> io::Result<File> {
    open_client_pipe_until_with_busy_hook(name, deadline, on_pipe_busy)
}

fn open_client_pipe_until_with_busy_hook(
    name: &str,
    deadline: Instant,
    mut on_pipe_busy: impl FnMut(),
) -> io::Result<File> {
    let name = wide(name);
    loop {
        // SAFETY: name is NUL-terminated; the other null handles request default
        // security and no template file.
        let raw_handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        match own_handle(raw_handle) {
            Ok(handle) => return Ok(File::from(handle)),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "monitor named pipe remained busy for 5 seconds",
                    ));
                }
                on_pipe_busy();
                let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
                // SAFETY: name is NUL-terminated and the timeout bounds this Win32 wait.
                let waited = unsafe { WaitNamedPipeW(name.as_ptr(), wait_ms) };
                if waited == 0 {
                    let wait_error = io::Error::last_os_error();
                    if wait_error.raw_os_error() == Some(ERROR_SEM_TIMEOUT as i32)
                        && Instant::now() < deadline
                    {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "monitor named pipe remained busy for 5 seconds",
                        ));
                    }
                    return Err(wait_error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// Return bytes currently queued for a monitor client without consuming the reply.
pub fn monitor_pipe_available_bytes(file: &File) -> io::Result<u32> {
    let mut available = 0_u32;
    // SAFETY: the file owns a live Named Pipe handle and `available` is writable.
    let peeked = unsafe {
        PeekNamedPipe(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if peeked == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(available)
    }
}

/// Check whether a connected local pipe client remains attached without consuming bytes.
pub fn named_pipe_client_connected(file: &File) -> io::Result<bool> {
    match monitor_pipe_available_bytes(file) {
        Ok(_) => Ok(true),
        Err(error) if is_client_disconnected(&error) => Ok(false),
        Err(error) => Err(error),
    }
}
