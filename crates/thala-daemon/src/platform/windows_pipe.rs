#![cfg(windows)]
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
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
    ConnectNamedPipe, CreateNamedPipeW, PeekNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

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

/// Check whether a connected local pipe client remains attached without consuming bytes.
pub fn named_pipe_client_connected(file: &File) -> io::Result<bool> {
    let mut available = 0_u32;
    // SAFETY: the file owns a live Named Pipe handle; output storage is writable and
    // the zero-length peek does not write through a data buffer.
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
    if peeked != 0 {
        return Ok(true);
    }
    // SAFETY: GetLastError reads this thread's Win32 status from PeekNamedPipe.
    let error = unsafe { GetLastError() };
    if error == ERROR_BROKEN_PIPE || error == ERROR_PIPE_NOT_CONNECTED {
        Ok(false)
    } else {
        Err(io::Error::from_raw_os_error(error as i32))
    }
}
