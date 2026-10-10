#![cfg(windows)]
#![allow(unsafe_code)]

use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    SetHandleInformation, FALSE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, REG_DWORD, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, TerminateProcess, WaitForSingleObject, INFINITE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

const BOOT_ID_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
// The only rights needed by the reopen path. These access-mask values are
// defined in System_SystemServices, which WP0 intentionally did not enable.
const JOB_OBJECT_ASSIGN_PROCESS: u32 = 0x0001;
const JOB_OBJECT_QUERY: u32 = 0x0004;
const JOB_OBJECT_TERMINATE: u32 = 0x0008;
const JOB_OBJECT_SPIKE_ACCESS: u32 =
    JOB_OBJECT_ASSIGN_PROCESS | JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE;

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

/// Create a named Job Object without setting KILL_ON_JOB_CLOSE or either breakaway flag.
pub fn create_named_job_object(name: &str) -> io::Result<OwnedHandle> {
    let name = wide(name);
    // SAFETY: name is NUL-terminated and remains alive for the call; a null security
    // descriptor selects the current process token's default DACL.
    let handle = unsafe { CreateJobObjectW(null(), name.as_ptr()) };
    own_handle(handle)
}

/// Reopen a named Job Object with the rights needed to inspect and stop its members.
pub fn open_named_job_object(name: &str) -> io::Result<OwnedHandle> {
    let name = wide(name);
    // SAFETY: name is NUL-terminated and remains alive for the call.
    let handle = unsafe { OpenJobObjectW(JOB_OBJECT_SPIKE_ACCESS, FALSE, name.as_ptr()) };
    own_handle(handle)
}

/// Assign the current process to an already-open Job Object.
pub fn assign_current_process(job: &OwnedHandle) -> io::Result<()> {
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and job is an open
    // Job Object handle held by the caller.
    let assigned = unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) };
    if assigned == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Mark the open Job Object handle inheritable by processes spawned from this process.
///
/// On Windows, `std::process::Command` creates child processes with handle inheritance
/// enabled. Marking this handle before spawning the shell keeps the named Job Object
/// alive even if the wrapper exits before its descendants.
pub fn make_job_object_handle_inheritable(job: &OwnedHandle) -> io::Result<()> {
    // SAFETY: job is an open Job Object handle; the mask and flags set only its
    // HANDLE_FLAG_INHERIT bit.
    let updated = unsafe {
        SetHandleInformation(
            job.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if updated == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Return the number of processes currently associated with a Job Object.
pub fn active_processes(job: &OwnedHandle) -> io::Result<u32> {
    let mut information = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: information points to a writable value of the size passed below.
    let queried = unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&mut information as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            null_mut(),
        )
    };
    if queried == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(information.ActiveProcesses)
    }
}

/// Check whether a process ID is a member of the given Job Object.
pub fn process_id_is_in_job(process_id: u32, job: &OwnedHandle) -> io::Result<bool> {
    // SAFETY: OpenProcess receives a process ID and requests query-only access.
    let process =
        own_handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id) })?;
    let mut is_member = 0;
    // SAFETY: process and job are valid handles and is_member is writable.
    let queried =
        unsafe { IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut is_member) };
    if queried == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(is_member != 0)
    }
}

/// Terminate a process by ID and wait until Windows has completed its exit.
pub fn terminate_process_id(process_id: u32, exit_code: u32) -> io::Result<()> {
    // SAFETY: OpenProcess receives a process ID and requests only termination and wait access.
    let process = own_handle(unsafe {
        OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, FALSE, process_id)
    })?;
    // SAFETY: process is an open process handle with PROCESS_TERMINATE access.
    let terminated = unsafe { TerminateProcess(process.as_raw_handle(), exit_code) };
    if terminated == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: process is a valid waitable process handle; INFINITE waits until exit.
    let waited = unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
    if waited != WAIT_OBJECT_0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Terminate every process associated with a Job Object.
pub fn terminate_job_object(job: &OwnedHandle, exit_code: u32) -> io::Result<()> {
    // SAFETY: job is an open Job Object handle.
    let terminated = unsafe { TerminateJobObject(job.as_raw_handle(), exit_code) };
    if terminated == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Read the Windows boot counter used by the runtime epoch contract.
pub fn read_boot_id() -> io::Result<u32> {
    let key = wide(BOOT_ID_KEY);
    let value = wide("BootId");
    let mut kind = 0;
    let mut boot_id = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: key/value are NUL-terminated; output pointers refer to initialized
    // writable storage whose size is passed to RegGetValueW.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut kind,
            (&mut boot_id as *mut u32).cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if kind != REG_DWORD || size != size_of::<u32>() as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "BootId registry value is not a DWORD",
        ));
    }
    Ok(boot_id)
}
