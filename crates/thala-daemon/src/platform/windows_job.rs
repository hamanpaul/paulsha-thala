#![cfg(windows)]
#![allow(unsafe_code)]

use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, SetLastError, ERROR_ALREADY_EXISTS, FALSE,
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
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
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

const BOOT_ID_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
// The only rights needed by the reopen path. These access-mask values are
// defined in System_SystemServices, which WP0 intentionally did not enable.
const JOB_OBJECT_ASSIGN_PROCESS: u32 = 0x0001;
const JOB_OBJECT_QUERY: u32 = 0x0004;
const JOB_OBJECT_TERMINATE: u32 = 0x0008;
const JOB_OBJECT_BASIC_PROCESS_ID_LIST: i32 = 3;
const ERROR_MORE_DATA: u32 = 234;
pub const PROCESS_STILL_ACTIVE: u32 = 259;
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

pub fn current_executable_path() -> io::Result<std::path::PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    let mut length = buffer.len() as u32;
    // SAFETY: current process is a valid pseudo-handle and buffer/length are writable.
    let queried = unsafe {
        QueryFullProcessImageNameW(GetCurrentProcess(), 0, buffer.as_mut_ptr(), &mut length)
    };
    if queried == 0 || length as usize >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length as usize],
    )))
}

/// Create a named Job Object without setting KILL_ON_JOB_CLOSE or either breakaway flag.
pub fn create_named_job_object(name: &str) -> io::Result<OwnedHandle> {
    let name = wide(name);
    // SAFETY: clearing the calling thread's last-error value is valid before the API call.
    unsafe { SetLastError(0) };
    // SAFETY: name is NUL-terminated and remains alive for the call; a null security
    // descriptor selects the current process token's default DACL.
    let handle = unsafe { CreateJobObjectW(null(), name.as_ptr()) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // GetLastError must be read immediately after CreateJobObjectW: the API
    // returns a handle to an existing object when the nonce unexpectedly collides.
    // SAFETY: GetLastError reads the calling thread's last-error value and has no preconditions.
    let error = unsafe { GetLastError() };
    if error == ERROR_ALREADY_EXISTS {
        // SAFETY: CreateJobObjectW returned a valid handle owned by this call.
        unsafe { CloseHandle(handle) };
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "named Job Object already exists",
        ));
    }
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

pub fn assign_process_id(process_id: u32, job: &OwnedHandle) -> io::Result<()> {
    let process = own_handle(
        // SAFETY: OpenProcess requests the two rights required for Job Object assignment.
        unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, process_id) },
    )?;
    // SAFETY: process and job are open handles and process has assignment rights.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn current_process_is_in_job(job: &OwnedHandle) -> io::Result<bool> {
    let mut is_member = FALSE;
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and `is_member` is writable.
    if unsafe { IsProcessInJob(GetCurrentProcess(), job.as_raw_handle(), &mut is_member) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(is_member != FALSE)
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

pub fn make_job_object_handle_noninheritable(job: &OwnedHandle) -> io::Result<()> {
    // SAFETY: job is an open Job Object handle; this clears only its inherit bit.
    let updated = unsafe { SetHandleInformation(job.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) };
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

/// List process IDs currently assigned to a Job Object.
pub fn process_ids(job: &OwnedHandle) -> io::Result<Vec<u32>> {
    #[repr(C)]
    struct ProcessIdList {
        assigned: u32,
        listed: u32,
        ids: [usize; 0],
    }
    let header = size_of::<ProcessIdList>();
    let mut capacity = 64_usize;
    loop {
        let words = (header + capacity * size_of::<usize>()).div_ceil(size_of::<u64>());
        let mut storage = vec![0_u64; words];
        // SAFETY: the buffer is suitably aligned and sized for the header plus
        // `capacity` process IDs; Windows fills only the supplied output buffer.
        let queried = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                storage.as_mut_ptr().cast(),
                (storage.len() * size_of::<u64>()) as u32,
                null_mut(),
            )
        };
        if queried == 0 {
            // SAFETY: GetLastError reports the failed query's thread-local error code.
            let error = unsafe { GetLastError() };
            if error == ERROR_MORE_DATA && capacity < 1_000_000 {
                capacity *= 2;
                continue;
            }
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful query initialized the two header fields and each
        // process ID reported by NumberOfProcessIdsInList.
        let list = unsafe { &*storage.as_ptr().cast::<ProcessIdList>() };
        // SAFETY: the successful query filled exactly `list.listed` IDs into this aligned buffer.
        let ids = unsafe { std::slice::from_raw_parts(list.ids.as_ptr(), list.listed as usize) };
        return Ok(ids.iter().map(|pid| *pid as u32).collect());
    }
}

/// Check whether a process ID is a member of the given Job Object.
pub fn process_id_is_in_job(process_id: u32, job: &OwnedHandle) -> io::Result<bool> {
    // SAFETY: OpenProcess receives a process ID and requests query-only access.
    let process = own_handle(
        // SAFETY: OpenProcess receives a process ID and requests query-only access.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id) },
    )?;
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

/// Read the process creation timestamp used to distinguish PID reuse.
pub fn process_start_time(process_id: u32) -> io::Result<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let process = own_handle(
        // SAFETY: OpenProcess receives a process ID and requests query-only access.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id) },
    )?;
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: process is open for query and each FILETIME output is writable.
    if unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Read process creation time only while the process handle is still active.
pub fn live_process_start_time(process_id: u32) -> io::Result<Option<u64>> {
    let process = match own_handle(
        // SAFETY: OpenProcess receives a process ID and requests query and wait access.
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                FALSE,
                process_id,
            )
        },
    ) {
        Ok(process) => process,
        Err(error) if matches!(error.raw_os_error(), Some(2 | 87)) => return Ok(None),
        Err(error) => return Err(error),
    };
    // SAFETY: process is a valid waitable process handle; zero polls without blocking.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => return Ok(None),
        WAIT_TIMEOUT => {}
        _ => return Err(io::Error::last_os_error()),
    }
    let mut created = windows_sys::Win32::Foundation::FILETIME::default();
    let mut exited = windows_sys::Win32::Foundation::FILETIME::default();
    let mut kernel = windows_sys::Win32::Foundation::FILETIME::default();
    let mut user = windows_sys::Win32::Foundation::FILETIME::default();
    // SAFETY: process is open for query and each FILETIME output is writable.
    if unsafe {
        windows_sys::Win32::System::Threading::GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(
        (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
    ))
}

/// Read a process exit code, preserving STILL_ACTIVE so callers can distinguish
/// a denied termination of a live member from a process that has already exited.
pub fn process_exit_code(process_id: u32) -> io::Result<Option<u32>> {
    let process = match own_handle(
        // SAFETY: OpenProcess requests query and wait access for the supplied process ID.
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                FALSE,
                process_id,
            )
        },
    ) {
        Ok(process) => process,
        Err(error) if matches!(error.raw_os_error(), Some(2 | 87)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut exit_code = 0_u32;
    // SAFETY: process is open for query and exit_code points to writable storage.
    if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if exit_code == PROCESS_STILL_ACTIVE {
        // Exit code 259 is legal too; use the waitable handle to distinguish
        // that completed process from one that is still running.
        // SAFETY: process is a valid waitable handle; zero polls without blocking.
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => return Ok(None),
            WAIT_TIMEOUT => {}
            _ => return Err(io::Error::last_os_error()),
        }
    }
    Ok(Some(exit_code))
}

/// Return the executable image basename for diagnostics without making it a
/// prerequisite for process-tree cleanup.
pub fn process_image_name(process_id: u32) -> io::Result<Option<String>> {
    let process = match own_handle(
        // SAFETY: OpenProcess requests only limited query access for the process ID.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id) },
    ) {
        Ok(process) => process,
        Err(error) if matches!(error.raw_os_error(), Some(2 | 87)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut buffer = vec![0_u16; 32_768];
    let mut length = buffer.len() as u32;
    // SAFETY: process is open for limited query access and buffer/length are writable.
    let queried = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut length)
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize > buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "process image path exceeded the query buffer",
        ));
    }
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]));
    Ok(path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned()))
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

/// Terminate a process only after verifying the same open handle belongs to the supplied job.
pub fn terminate_job_member(
    process_id: u32,
    job: &OwnedHandle,
    exit_code: u32,
) -> io::Result<bool> {
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    let process = match own_handle(
        // SAFETY: OpenProcess receives a process ID and requests query, terminate and wait access.
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
                FALSE,
                process_id,
            )
        },
    ) {
        Ok(process) => process,
        Err(error) if matches!(error.raw_os_error(), Some(2 | 87)) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut is_member = FALSE;
    // SAFETY: both handles are open and the output bool is writable.
    if unsafe { IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut is_member) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if is_member == FALSE {
        return Ok(false);
    }
    // SAFETY: process is the same open handle just proven to belong to job.
    if unsafe { TerminateProcess(process.as_raw_handle(), exit_code) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(87) {
            return Ok(false);
        }
        return Err(error);
    }
    // SAFETY: process is a valid waitable handle and termination was requested above.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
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
