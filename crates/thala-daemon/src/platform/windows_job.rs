#![cfg(windows)]
#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::mem::{size_of, size_of_val, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::{PoisonError, RwLock};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, SetLastError, ERROR_ALREADY_EXISTS, FALSE,
    GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, REG_DWORD, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, OpenProcess, QueryFullProcessImageNameW, ResumeThread,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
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
const DISCOVERY_TERMINATION_EXIT_CODE: u32 = 0xE000_0002;
/// 探測命令的管線在建立子程序前後都是可繼承的。`std::process::Command` 會把這時所有可繼承的
/// handle 交給它啟動的子程序；長時間執行的子程序拿到寫入端後，探測命令即使已結束也等不到 EOF。
/// 探測之間以 handle 清單隔離，只取共用鎖。
static DISCOVERY_PIPES: RwLock<()> = RwLock::new(());

/// 在沒有探測管線可繼承時執行 `spawn`。
pub fn without_discovery_pipes<T>(spawn: impl FnOnce() -> T) -> T {
    let _exclusive = DISCOVERY_PIPES
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    spawn()
}

pub fn try_wait_discovery_process(process: &OwnedHandle) -> io::Result<Option<Option<i32>>> {
    // SAFETY: process is an open process handle retained by the caller.
    let result = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) };
    if result == WAIT_TIMEOUT {
        return Ok(None);
    }
    if result != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    let mut exit_code = 0_u32;
    // SAFETY: process is signaled and exit_code is writable for the API call.
    if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(Some(exit_code as i32)))
}

pub fn terminate_discovery_process(process: &OwnedHandle) -> io::Result<()> {
    // SAFETY: process is an open process handle retained by the caller.
    if unsafe { TerminateProcess(process.as_raw_handle(), DISCOVERY_TERMINATION_EXIT_CODE) } == 0 {
        let error = io::Error::last_os_error();
        if try_wait_discovery_process(process)?.is_some() {
            return Ok(());
        }
        return Err(error);
    }
    Ok(())
}

/// Create a Windows process suspended, place it in `job`, and only then resume it.
pub fn spawn_discovery_process(
    program: &str,
    arguments: &[String],
    environment: &BTreeMap<String, String>,
    job: &OwnedHandle,
) -> io::Result<(OwnedHandle, u32, Option<File>, Option<File>)> {
    spawn_discovery_process_with_before_create_and_assignment(
        program,
        arguments,
        environment,
        job,
        || Ok(()),
        |_| Ok(()),
    )
}

fn spawn_discovery_process_with_before_create_and_assignment(
    program: &str,
    arguments: &[String],
    environment: &BTreeMap<String, String>,
    job: &OwnedHandle,
    before_create: impl FnOnce() -> io::Result<()>,
    before_assignment: impl FnOnce(HANDLE) -> io::Result<()>,
) -> io::Result<(OwnedHandle, u32, Option<File>, Option<File>)> {
    // 先宣告，提早返回時才會在寫入端關閉之後釋放。
    let shared = DISCOVERY_PIPES
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let (stdout_read, stdout_write) = create_inheritable_pipe()?;
    let (stderr_read, stderr_write) = create_inheritable_pipe()?;
    let stdin = open_inheritable_null()?;
    let inherited_handles = [
        stdin.as_raw_handle(),
        stdout_write.as_raw_handle(),
        stderr_write.as_raw_handle(),
    ];
    let command_line = command_line(program, arguments);
    let mut command_line = command_line;
    let mut environment_block = environment_block(environment);
    let application = wide(program);
    let mut startup: STARTUPINFOEXW =
        // SAFETY: STARTUPINFOEXW is a C structure whose remaining fields must be zeroed.
        unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin.as_raw_handle();
    startup.StartupInfo.hStdOutput = stdout_write.as_raw_handle();
    startup.StartupInfo.hStdError = stderr_write.as_raw_handle();

    let mut attribute_bytes = 0_usize;
    // SAFETY: this sizing call is documented to fail while returning the required size.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attribute_bytes);
    }
    if attribute_bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attribute_storage = vec![0_usize; attribute_bytes.div_ceil(size_of::<usize>())];
    startup.lpAttributeList = attribute_storage.as_mut_ptr().cast();
    // SAFETY: aligned storage has the size returned by the sizing call and remains alive
    // through CreateProcessW and DeleteProcThreadAttributeList.
    if unsafe {
        InitializeProcThreadAttributeList(startup.lpAttributeList, 1, 0, &mut attribute_bytes)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: inherited_handles is live and contains only the three inheritable standard
    // handles configured above; the attribute list is initialized and writable.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            startup.lpAttributeList,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherited_handles.as_ptr().cast_mut().cast(),
            size_of_val(&inherited_handles),
            null_mut(),
            null_mut(),
        )
    };
    if updated == 0 {
        // SAFETY: the attribute list was successfully initialized above.
        unsafe { DeleteProcThreadAttributeList(startup.lpAttributeList) };
        return Err(io::Error::last_os_error());
    }
    if let Err(error) = before_create() {
        // SAFETY: the attribute list was successfully initialized above.
        unsafe { DeleteProcThreadAttributeList(startup.lpAttributeList) };
        return Err(error);
    }

    let mut process_info = PROCESS_INFORMATION {
        hProcess: null_mut(),
        hThread: null_mut(),
        dwProcessId: 0,
        dwThreadId: 0,
    };
    // SAFETY: all strings are NUL-terminated and alive; the mutable command line and
    // environment block meet CreateProcessW's writable buffer requirements; startup
    // handles and attribute-list storage remain alive for the call.
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_SUSPENDED
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_NO_WINDOW
                | EXTENDED_STARTUPINFO_PRESENT,
            environment_block.as_mut_ptr().cast(),
            null(),
            &startup.StartupInfo,
            &mut process_info,
        )
    };
    // SAFETY: the attribute list was successfully initialized above.
    unsafe { DeleteProcThreadAttributeList(startup.lpAttributeList) };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }

    let process = own_handle(process_info.hProcess)?;
    let thread = own_handle(process_info.hThread)?;
    let process_id = process_info.dwProcessId;
    drop(stdout_write);
    drop(stderr_write);
    drop(stdin);
    drop(shared);

    if let Err(error) = before_assignment(thread.as_raw_handle()) {
        // SAFETY: process is still suspended and this function owns its process handle.
        unsafe { TerminateProcess(process.as_raw_handle(), DISCOVERY_TERMINATION_EXIT_CODE) };
        // SAFETY: process is a valid waitable process handle.
        unsafe { WaitForSingleObject(process.as_raw_handle(), 1_000) };
        return Err(error);
    }

    // SAFETY: process is an open handle to a CREATE_SUSPENDED process and job is an
    // open Job Object; the process has not executed user code yet.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: the suspended process handle is valid and this path owns it.
        unsafe { TerminateProcess(process.as_raw_handle(), DISCOVERY_TERMINATION_EXIT_CODE) };
        // SAFETY: process is a valid waitable process handle.
        unsafe { WaitForSingleObject(process.as_raw_handle(), 1_000) };
        return Err(error);
    }
    // SAFETY: assigning succeeded; thread is the primary thread returned by this
    // CreateProcessW call, and only this call can resume it.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let error = io::Error::last_os_error();
        // SAFETY: process is assigned to job and still owned by this function.
        unsafe { TerminateJobObject(job.as_raw_handle(), DISCOVERY_TERMINATION_EXIT_CODE) };
        // SAFETY: process is a valid waitable process handle.
        unsafe { WaitForSingleObject(process.as_raw_handle(), 1_000) };
        return Err(error);
    }

    // SAFETY: ownership of each distinct read handle transfers to its File wrapper.
    let stdout = unsafe { File::from(OwnedHandle::from_raw_handle(stdout_read.into_raw_handle())) };
    // SAFETY: ownership of each distinct read handle transfers to its File wrapper.
    let stderr = unsafe { File::from(OwnedHandle::from_raw_handle(stderr_read.into_raw_handle())) };
    Ok((process, process_id, Some(stdout), Some(stderr)))
}

fn create_inheritable_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut reader = null_mut();
    let mut writer = null_mut();
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: all output pointers and the inheritable security descriptor remain valid.
    if unsafe { CreatePipe(&mut reader, &mut writer, &security, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreatePipe returned distinct valid handles, both owned by this function.
    let reader = own_handle(reader)?;
    // SAFETY: CreatePipe returned a valid writer handle owned by this function.
    let writer = own_handle(writer)?;
    // SAFETY: reader is a valid pipe read handle; only the write endpoint must inherit.
    if unsafe { SetHandleInformation(reader.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((reader, writer))
}

fn open_inheritable_null() -> io::Result<OwnedHandle> {
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: NUL is a valid device path and the security descriptor requests an
    // inheritable handle for the child stdin.
    let handle: HANDLE = unsafe {
        CreateFileW(
            wide("NUL").as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &security,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    own_handle(handle)
}

fn command_line(program: &str, arguments: &[String]) -> Vec<u16> {
    // Quote argv[0] unconditionally, as Rust std does on Windows. An unquoted program
    // path containing `/` (for example `System32/cmd.exe`) lets cmd.exe read `/cmd.exe`
    // as its `/c` switch.
    let mut command = quote_windows_argument_always(program);
    if is_cmd_script_command(program, arguments) {
        command.push_str(" /d /s /c ");
        command.push_str(&arguments[3]);
    } else {
        for argument in arguments {
            command.push(' ');
            command.push_str(&quote_windows_argument(argument));
        }
    }
    std::ffi::OsStr::new(&command)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn is_cmd_script_command(program: &str, arguments: &[String]) -> bool {
    std::path::Path::new(program)
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"))
        && arguments.len() == 4
        && arguments[0] == "/d"
        && arguments[1] == "/s"
        && arguments[2] == "/c"
}

fn quote_windows_argument(argument: &str) -> String {
    if !argument.is_empty()
        && !argument
            .chars()
            .any(|character| character.is_whitespace() || character == '"')
    {
        return argument.to_owned();
    }
    quote_windows_argument_always(argument)
}

fn quote_windows_argument_always(argument: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            character => {
                quoted.push_str(&"\\".repeat(backslashes));
                quoted.push(character);
                backslashes = 0;
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

fn environment_block(environment: &BTreeMap<String, String>) -> Vec<u16> {
    let mut entries = environment.iter().collect::<Vec<_>>();
    entries.sort_by(|(left, _), (right, _)| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });
    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(std::ffi::OsStr::new(&format!("{key}={value}")).encode_wide());
        block.push(0);
    }
    block.push(0);
    if environment.is_empty() {
        block.push(0);
    }
    block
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

#[cfg(all(test, feature = "test-support"))]
mod discovery_tests {
    use super::*;
    use std::io::Read;
    use std::sync::{mpsc, Arc, Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::authorization::AgentModel;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{ClaimId, JobId, StageId};
    use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
    use thala_domain::persona::Persona;
    use windows_sys::Win32::System::Threading::SuspendThread;

    #[derive(Default)]
    struct ProcessCreateBarrier {
        arrivals: Mutex<usize>,
        changed: Condvar,
    }

    impl ProcessCreateBarrier {
        fn wait_for_both(&self) -> io::Result<()> {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut arrivals = self
                .arrivals
                .lock()
                .map_err(|_| io::Error::other("process-create barrier was poisoned"))?;
            *arrivals += 1;
            self.changed.notify_all();
            while *arrivals < 2 {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "both discovery processes did not reach CreateProcessW",
                    ));
                }
                let (next, timeout) = self
                    .changed
                    .wait_timeout(arrivals, remaining)
                    .map_err(|_| io::Error::other("process-create barrier was poisoned"))?;
                arrivals = next;
                if timeout.timed_out() && *arrivals < 2 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "both discovery processes did not reach CreateProcessW",
                    ));
                }
            }
            Ok(())
        }
    }

    #[test]
    fn windows_discovery_primary_thread_is_suspended_before_job_assignment() {
        let directory = tempfile::tempdir().unwrap();
        let scenario_path = directory.path().join("scenario.json");
        std::fs::write(&scenario_path, "{}").unwrap();
        let executable = current_executable_path().unwrap();
        let fake = executable
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap()
            .join("thala-fake-harness.exe");
        assert!(fake.is_file(), "fake harness binary is missing");
        let environment = BTreeMap::from([
            (
                "HOME".into(),
                directory.path().to_string_lossy().into_owned(),
            ),
            (
                "USERPROFILE".into(),
                directory.path().to_string_lossy().into_owned(),
            ),
            ("THALA_FAKE_AS".into(), "codex".into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario_path.to_string_lossy().into_owned(),
            ),
        ]);
        let job_name = format!(
            r"Local\thala-discovery-test-{}-{}",
            std::process::id(),
            directory.path().file_name().unwrap().to_string_lossy()
        );
        let job = create_named_job_object(&job_name).unwrap();
        let mut child = spawn_discovery_process_with_before_create_and_assignment(
            &fake.to_string_lossy(),
            &["--version".into()],
            &environment,
            &job,
            || Ok(()),
            |thread| {
                // SAFETY: `thread` is the primary thread returned suspended by this call.
                let previous_suspend_count = unsafe { SuspendThread(thread) };
                if previous_suspend_count == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: undo the temporary suspend above, restoring the state observed.
                if unsafe { ResumeThread(thread) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                if previous_suspend_count == 1 {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "discovery primary thread was not suspended before Job Object assignment",
                    ))
                }
            },
        )
        .expect("CREATE_SUSPENDED must keep the primary thread stopped before assignment");

        let deadline = Instant::now() + Duration::from_secs(5);
        let exit_code = loop {
            if let Some(exit_code) = try_wait_discovery_process(&child.0).unwrap() {
                break exit_code;
            }
            assert!(Instant::now() < deadline, "fake harness did not exit");
            thread::sleep(Duration::from_millis(5));
        };
        let mut stdout = child.2.take().unwrap();
        let mut output = Vec::new();
        stdout.read_to_end(&mut output).unwrap();
        assert_eq!(exit_code, Some(0));
        assert!(String::from_utf8_lossy(&output).contains("codex fake 0.1.0"));
    }

    /// 探測管線已建立、探測程序還沒建立時，由另一個執行緒啟動長時間執行的子程序。
    /// 沒有互斥時它會立即啟動並拿到寫入端；有互斥時要等寫入端關閉後才啟動。
    fn assert_discovery_ends_beside(
        start: impl FnOnce(
                &std::path::Path,
                BTreeMap<String, String>,
                &std::path::Path,
            ) -> std::process::Child
            + Send
            + 'static,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let executable = current_executable_path().unwrap();
        let fake = executable
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap()
            .join("thala-fake-harness.exe");
        assert!(fake.is_file(), "fake harness binary is missing");
        let home = directory.path().to_string_lossy().into_owned();
        let environment = |name: &str, scenario: serde_json::Value| {
            let path = directory.path().join(name);
            std::fs::write(&path, scenario.to_string()).unwrap();
            BTreeMap::from([
                ("HOME".to_owned(), home.clone()),
                ("USERPROFILE".to_owned(), home.clone()),
                ("THALA_FAKE_AS".to_owned(), "codex".to_owned()),
                (
                    "THALA_FAKE_SCENARIO".to_owned(),
                    path.to_string_lossy().into_owned(),
                ),
            ])
        };
        let slow = environment("slow.json", serde_json::json!({"sleep_ms": 30_000}));
        let normal = environment("normal.json", serde_json::json!({}));
        let job = create_named_job_object(&format!(
            r"Local\thala-discovery-inherit-{}-{}",
            std::process::id(),
            directory.path().file_name().unwrap().to_string_lossy()
        ))
        .unwrap();
        let (started_sender, started) = mpsc::channel();
        let (program, root) = (fake.clone(), directory.path().to_path_buf());

        let mut discovery = spawn_discovery_process_with_before_create_and_assignment(
            &fake.to_string_lossy(),
            &["--version".into()],
            &normal,
            &job,
            || {
                thread::spawn(move || {
                    let _ = started_sender.send(start(&program, slow, &root));
                });
                thread::sleep(Duration::from_secs(1));
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
        let mut long_running = started
            .recv_timeout(Duration::from_secs(10))
            .expect("long-running child was not started");

        let mut stdout = discovery.2.take().unwrap();
        let (output_sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = output_sender.send(stdout.read_to_end(&mut bytes).map(|_| bytes));
        });
        let output = output.recv_timeout(Duration::from_secs(5));
        let still_running = long_running.try_wait().unwrap().is_none();
        let _ = long_running.kill();
        let _ = long_running.wait();
        assert!(still_running, "the long-running child exited too early");
        let output = output
            .expect("discovery stdout must reach EOF while the long-running child is alive")
            .unwrap();
        assert!(String::from_utf8_lossy(&output).contains("codex fake 0.1.0"));
    }

    #[test]
    fn windows_discovery_pipes_are_not_inherited_by_core() {
        assert_discovery_ends_beside(|program, environment, _| {
            let mut command = std::process::Command::new(program);
            command
                .arg("--version")
                .env_clear()
                .envs(environment)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            crate::platform::spawn_without_discovery_pipes(&mut command).unwrap()
        });
    }

    #[test]
    fn windows_discovery_pipes_are_not_inherited_by_job_wrapper() {
        assert_discovery_ends_beside(|program, environment, root| {
            let digest = Digest::of(&"discovery-pipes");
            let launch = LaunchRecord {
                format_version: 1,
                job: JobRef {
                    job: JobId::from("discovery-pipes"),
                    attempt: 1,
                },
                claim: ClaimId::from("discovery-pipes"),
                stage: StageId::from("discovery-pipes"),
                persona: Persona::Builder,
                kind: LaunchKind::Harness,
                agent_model: AgentModel {
                    harness: "codex".into(),
                    model: "fake".into(),
                },
                shell: Shell::PowerShell,
                shell_program: "pwsh".into(),
                stage_contract_digest: digest,
                input_manifest_digest: digest,
                skill_list_digest: digest,
                materialized_skills: Vec::new(),
                skill_mount: root.join("mounts").to_string_lossy().into_owned(),
                runtime_instance_id: "discovery-pipes".into(),
                nonce: std::process::id().to_string(),
                isolation: JobIsolation::SameUidOptIn,
                worktree_path: None,
                job_home: root.to_string_lossy().into_owned(),
                argv: Vec::new(),
                env: BTreeMap::new(),
                uid_gid: None,
                timeout_secs: 30,
                launch_commit: None,
                worktrees_before: std::collections::BTreeSet::new(),
                seed_digests: BTreeMap::new(),
                checkout_baseline_digest: None,
                build_input: None,
            };
            crate::platform::windows::spawn_wrapper_with_executable(
                program,
                &root.join("launch.json").to_string_lossy(),
                &root.join("daemon.json").to_string_lossy(),
                &launch,
                &environment,
            )
            .unwrap()
        });
    }

    #[test]
    fn windows_discovery_concurrent_processes_keep_stdout_handles_isolated() {
        let directory = tempfile::tempdir().unwrap();
        let slow_scenario = directory.path().join("slow-scenario.json");
        let normal_scenario = directory.path().join("normal-scenario.json");
        std::fs::write(
            &slow_scenario,
            serde_json::json!({"sleep_ms": 30_000}).to_string(),
        )
        .unwrap();
        std::fs::write(&normal_scenario, "{}").unwrap();

        let executable = current_executable_path().unwrap();
        let fake = executable
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap()
            .join("thala-fake-harness.exe");
        assert!(fake.is_file(), "fake harness binary is missing");

        let unique = directory.path().file_name().unwrap().to_string_lossy();
        let slow_job = Arc::new(
            create_named_job_object(&format!(
                r"Local\thala-discovery-slow-{}-{unique}",
                std::process::id()
            ))
            .unwrap(),
        );
        let normal_job = Arc::new(
            create_named_job_object(&format!(
                r"Local\thala-discovery-normal-{}-{unique}",
                std::process::id()
            ))
            .unwrap(),
        );
        let create_barrier = Arc::new(ProcessCreateBarrier::default());
        let home = directory.path().to_path_buf();
        let spawn = move |scenario: std::path::PathBuf,
                          job: Arc<OwnedHandle>,
                          create_barrier: Arc<ProcessCreateBarrier>,
                          fake: std::path::PathBuf| {
            let home = home.clone();
            let (result_sender, result_receiver) = mpsc::sync_channel(1);
            let _ = thread::spawn(move || {
                let environment = BTreeMap::from([
                    ("HOME".into(), home.to_string_lossy().into_owned()),
                    ("USERPROFILE".into(), home.to_string_lossy().into_owned()),
                    ("THALA_FAKE_AS".into(), "codex".into()),
                    (
                        "THALA_FAKE_SCENARIO".into(),
                        scenario.to_string_lossy().into_owned(),
                    ),
                ]);
                let result = spawn_discovery_process_with_before_create_and_assignment(
                    &fake.to_string_lossy(),
                    &["--version".into()],
                    &environment,
                    &job,
                    || create_barrier.wait_for_both(),
                    |_| Ok(()),
                );
                let _ = result_sender.send(result);
            });
            result_receiver
        };

        let slow_result = spawn(
            slow_scenario,
            Arc::clone(&slow_job),
            Arc::clone(&create_barrier),
            fake.clone(),
        );
        let normal_result = spawn(
            normal_scenario,
            Arc::clone(&normal_job),
            Arc::clone(&create_barrier),
            fake,
        );
        let spawn_deadline = Instant::now() + Duration::from_secs(8);
        let slow = slow_result
            .recv_timeout(spawn_deadline.saturating_duration_since(Instant::now()))
            .expect("slow discovery creation timed out")
            .expect("slow discovery spawn");
        let mut normal = normal_result
            .recv_timeout(spawn_deadline.saturating_duration_since(Instant::now()))
            .expect("normal discovery creation timed out")
            .expect("normal discovery spawn");

        let mut normal_stdout = normal.2.take().unwrap();
        let (output_sender, output_receiver) = mpsc::sync_channel(1);
        let _normal_reader = thread::spawn(move || {
            let mut output = Vec::new();
            let result = normal_stdout.read_to_end(&mut output);
            let _ = output_sender.send(result.map(|_| output));
        });
        let output_before_slow_exit = output_receiver.recv_timeout(Duration::from_secs(5)).ok();
        let eof_arrived_before_slow_exit = output_before_slow_exit.is_some();
        let slow_was_still_running = try_wait_discovery_process(&slow.0)
            .expect("slow process wait")
            .is_none();

        let _ = terminate_job_object(&slow_job, DISCOVERY_TERMINATION_EXIT_CODE);
        let _ = terminate_job_object(&normal_job, DISCOVERY_TERMINATION_EXIT_CODE);
        let cleanup_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < cleanup_deadline {
            let slow_exited = try_wait_discovery_process(&slow.0).ok().flatten().is_some();
            let normal_exited = try_wait_discovery_process(&normal.0)
                .ok()
                .flatten()
                .is_some();
            if slow_exited && normal_exited {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output_after_cleanup = output_before_slow_exit
            .or_else(|| output_receiver.recv_timeout(Duration::from_secs(1)).ok());
        assert!(
            eof_arrived_before_slow_exit,
            "normal discovery stdout must reach EOF while the other discovery is still running"
        );
        assert!(
            slow_was_still_running,
            "the slow discovery must still be running when normal stdout reaches EOF"
        );
        assert!(String::from_utf8_lossy(
            &output_after_cleanup
                .unwrap()
                .expect("normal discovery stdout read")
        )
        .contains("codex fake 0.1.0"));
    }
}

#[cfg(test)]
mod command_line_tests {
    use super::*;

    fn command_line_text(program: &str, arguments: &[String]) -> String {
        let mut wide = command_line(program, arguments);
        assert_eq!(wide.pop(), Some(0), "command line must be NUL-terminated");
        String::from_utf16(&wide).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_command_line_quotes_program_path() {
        // Same shape windows_command_program() hands over: one pre-quoted shim command after /c.
        let shim_command = format!("\"\"{}\" --version\"", r"C:\tools with spaces\codex.cmd");
        let cmd_arguments = [
            "/d".to_owned(),
            "/s".to_owned(),
            "/c".to_owned(),
            shim_command,
        ];

        let line = command_line_text(r"C:\Windows\System32\cmd.exe", &cmd_arguments);

        assert!(
            line.starts_with('"'),
            "command line must start with a quoted program: {line}"
        );
        let quoted_program = line.split('"').nth(1).unwrap();
        assert!(
            !quoted_program.contains('/'),
            "program path must not contain '/': {quoted_program}"
        );
        assert_eq!(
            line,
            r#""C:\Windows\System32\cmd.exe" /d /s /c ""C:\tools with spaces\codex.cmd" --version""#
        );

        let plain = command_line_text(r"C:\Tools\codex.exe", &["--version".to_owned()]);
        assert_eq!(plain, r#""C:\Tools\codex.exe" --version"#);
    }
}
