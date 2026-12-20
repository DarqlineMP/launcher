//! Windows process plumbing for starting SA DE and loading the client into it. Nothing here reads or writes the
//! game's memory beyond the library path that `LoadLibraryW` needs.

use std::ffi::{OsStr, OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, FILETIME, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, CreateRemoteThread, GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_CREATE_THREAD, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
    QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, SW_SHOWNORMAL,
};

pub const GAME_EXE: &str = "SanAndreas.exe";
const LOAD_TIMEOUT_MS: u32 = 120_000;

struct Handle(HANDLE);

impl Handle {
    fn open(access: u32, pid: u32) -> Option<Handle> {
        // SAFETY: plain FFI call; a null result is checked.
        let h = unsafe { OpenProcess(access, 0, pid) };
        (!h.is_null()).then_some(Handle(h))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> OsString {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end])
}

/// Ids of every running `SanAndreas.exe`.
pub fn game_pids() -> Vec<u32> {
    pids_named(GAME_EXE)
}

/// Ids of every running process whose executable has this file name.
pub fn pids_named(exe: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    // SAFETY: snapshot handle checked and closed by `Handle`; the entry is initialized with its size.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return pids;
        }
        let _snap = Handle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            if from_wide(&entry.szExeFile).eq_ignore_ascii_case(exe) {
                pids.push(entry.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut entry);
        }
    }
    pids
}

/// The executable a process runs, or None when it is gone or not ours to query.
pub fn image_path(pid: u32) -> Option<PathBuf> {
    let process = Handle::open(PROCESS_QUERY_LIMITED_INFORMATION, pid)?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer holds `len` u16.
    let ok = unsafe { QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

/// The identity of a file on disk (volume serial number and file index), or None when it can't be opened.
pub fn file_id(path: &Path) -> Option<(u32, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    // SAFETY: plain old data the call fills.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and an out pointer to the structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    Some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

/// Whether `pid` runs as the Windows account this launcher runs as. A process of another account, or one this account
/// may not query, is not.
pub fn same_user(pid: u32) -> bool {
    let Some(process) = Handle::open(PROCESS_QUERY_LIMITED_INFORMATION, pid) else {
        return false;
    };
    match (user_sid(process.0), own_sid()) {
        (Some(theirs), Some(ours)) => theirs == ours,
        _ => false,
    }
}

/// The SID of the account this launcher runs as.
pub fn own_sid() -> Option<Vec<u8>> {
    // SAFETY: the pseudo handle of this process needs no closing.
    user_sid(unsafe { GetCurrentProcess() })
}

/// The SID of the account a process runs as, as bytes: two SIDs are equal when their bytes are.
fn user_sid(process: HANDLE) -> Option<Vec<u8>> {
    let mut token = null_mut();
    // SAFETY: `process` is a live handle; the token handle is owned below.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Handle(token);
    let mut len = 0u32;
    // SAFETY: a size query with no buffer.
    unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut len) };
    // u64 storage: TOKEN_USER holds a pointer and needs its alignment.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer holds `len` bytes.
    if unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) } == 0 {
        return None;
    }
    // SAFETY: GetTokenInformation filled a TOKEN_USER whose SID points into the same buffer.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: a valid SID of the length it reports.
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    // SAFETY: as above.
    Some(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len) }.to_vec())
}

pub fn is_alive(pid: u32) -> bool {
    Handle::open(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, pid).is_some_and(|p| running(&p))
}

/// Not yet signaled. The exit code is no test: `ExitProcess` sets it before the process's DLLs get
/// `DLL_PROCESS_DETACH`, where the client still removes its session marker; the object is signaled only after.
fn running(process: &Handle) -> bool {
    // SAFETY: valid handle opened with SYNCHRONIZE.
    unsafe { WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT }
}

/// A running process's creation time as a `FILETIME` in one number: with the pid it names one process, since pids are
/// reused. None once it has exited, though its object stays openable while another process holds a handle to it.
pub fn running_since(pid: u32) -> Option<u64> {
    let process = Handle::open(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, pid)?;
    if !running(&process) {
        return None;
    }
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: valid handle and out pointers.
    let ok = unsafe { GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) } != 0;
    ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// The string value `name` of `HKEY_CURRENT_USER\<key>`: only this Windows account and administrators may change it.
pub fn user_registry_string(key: &str, name: &str) -> Option<OsString> {
    let key = wide(OsStr::new(key));
    let name = wide(OsStr::new(name));
    let mut buf = vec![0u16; 32768];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: a NUL-terminated key and value name, and a buffer of `len` bytes; a REG_SZ read this way ends with a NUL.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    (err == 0).then(|| from_wide(&buf))
}

/// `dir` with a trailing `\`: without one, the shell runs a program of that name next to the folder (`Logs.exe` beside
/// `Logs`) rather than opening the folder.
fn as_folder(dir: &Path) -> OsString {
    let mut path = dir.as_os_str().to_owned();
    if !path.to_string_lossy().ends_with(['\\', '/']) {
        path.push("\\");
    }
    path
}

/// Opens a folder in File Explorer.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    shell_open(&as_folder(dir))
}

/// Opens a link in the default browser. The caller has checked it: the shell runs whatever `target` names.
pub fn open_link(url: &str) -> Result<(), String> {
    shell_open(OsStr::new(url))
}

fn shell_open(target: &OsStr) -> Result<(), String> {
    let target = wide(target);
    let verb = wide(OsStr::new("open"));
    // SAFETY: null-terminated wide strings that outlive the call.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as usize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute failed ({})", result as usize))
    }
}

pub fn terminate(pid: u32) -> bool {
    let Some(process) = Handle::open(PROCESS_TERMINATE, pid) else {
        return false;
    };
    // SAFETY: valid handle with PROCESS_TERMINATE.
    unsafe { TerminateProcess(process.0, 1) != 0 }
}

/// Whether the process shows a top-level window: the game's engine is up.
pub fn has_window(pid: u32) -> bool {
    struct Search {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> i32 {
        // SAFETY: `param` is the `Search` passed below, alive for the whole EnumWindows call.
        let search = unsafe { &mut *(param as *mut Search) };
        let mut owner = 0u32;
        // SAFETY: plain FFI on a window handle EnumWindows gave.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == search.pid && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
                search.found = true;
                return 0;
            }
        }
        1
    }
    let mut search = Search { pid, found: false };
    // SAFETY: the callback only touches `search`, which outlives the call.
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    search.found
}

/// Starts `exe` from its own folder; the process id. The copy may exit for its store to start it again: Steam's own
/// copy always does, so it is started through Steam.
pub fn start_process(exe: &Path) -> Result<u32, String> {
    let app = wide(exe.as_os_str());
    let mut cmdline = wide(OsStr::new(&format!("\"{}\"", exe.display())));
    let dir = exe.parent().map(|d| wide(d.as_os_str()));
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: null-terminated wide strings and initialized structs that outlive the call; both returned handles are
    // closed here.
    unsafe {
        let ok = CreateProcessW(
            app.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            &startup,
            &mut info,
        );
        if ok == 0 {
            return Err(format!("CreateProcess: {}", std::io::Error::last_os_error()));
        }
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(info.dwProcessId)
}

/// Opens a URL with its registered handler (Steam for `steam://`).
pub fn open_url(url: &str) -> Result<(), String> {
    let url = wide(OsStr::new(url));
    let verb = wide(OsStr::new("open"));
    // SAFETY: null-terminated wide strings that outlive the call.
    let result = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), url.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    // ShellExecute reports success with a value above 32.
    if result as usize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute failed ({})", result as usize))
    }
}

/// Loads `dll` into the process with `LoadLibraryW` on a remote thread. The wide path keeps a non-ASCII user folder
/// intact. The thread's exit code holds only 32 bits of the module handle, so it proves nothing: the client's pipe
/// confirms the load.
pub fn inject(pid: u32, dll: &Path) -> Result<(), String> {
    let access =
        PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ | PROCESS_QUERY_INFORMATION;
    let process =
        Handle::open(access, pid).ok_or_else(|| format!("OpenProcess: {}", std::io::Error::last_os_error()))?;
    let path = wide(dll.as_os_str());
    let bytes = path.len() * 2;
    // SAFETY: every pointer below is either checked for null or sized from `path`; the remote buffer is freed only
    // after the thread that reads it has finished.
    unsafe {
        let remote = VirtualAllocEx(process.0, null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            return Err(format!("VirtualAllocEx: {}", std::io::Error::last_os_error()));
        }
        let free = || VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        if WriteProcessMemory(process.0, remote, path.as_ptr() as *const c_void, bytes, null_mut()) == 0 {
            free();
            return Err(format!("WriteProcessMemory: {}", std::io::Error::last_os_error()));
        }
        // kernel32 sits at the same address in every process of a boot session.
        let kernel32 = GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr());
        let Some(load_library) = GetProcAddress(kernel32, c"LoadLibraryW".as_ptr() as *const u8) else {
            free();
            return Err("LoadLibraryW not found".into());
        };
        // SAFETY: LoadLibraryW has the thread-routine shape: one pointer argument, a pointer-sized result.
        let start: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(load_library);
        let thread = CreateRemoteThread(process.0, null(), 0, Some(start), remote, 0, null_mut());
        if thread.is_null() {
            free();
            return Err(format!("CreateRemoteThread: {}", std::io::Error::last_os_error()));
        }
        let thread = Handle(thread);
        // A game held up at start (a store launcher updating, a slow disk) runs the loader late: wait while it lives.
        let mut waited = 0;
        while WaitForSingleObject(thread.0, 500) != WAIT_OBJECT_0 {
            waited += 500;
            if waited >= LOAD_TIMEOUT_MS || !is_alive(pid) {
                // The thread may still read the path: leave the buffer to the process.
                return Err(format!("the client didn't load within {} s", waited / 1000));
            }
        }
        free();
    }
    Ok(())
}

pub fn pipe_name(pid: u32) -> String {
    format!(r"\\.\pipe\darqlinemp-{pid}")
}

/// The process that created the pipe at the other end of `pipe`.
pub fn pipe_server_pid(pipe: HANDLE) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: `pipe` is a live client pipe handle owned by the caller.
    (unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) } != 0).then_some(pid)
}

/// Whether the client in `pid` made its pipe. Opening the pipe to look would take its one instance, so this only
/// waits on it: busy (a launcher is connected) still means it exists.
pub fn pipe_exists(pid: u32) -> bool {
    let name = wide(OsStr::new(&pipe_name(pid)));
    // SAFETY: null-terminated wide string that outlives the call.
    unsafe { WaitNamedPipeW(name.as_ptr(), 1) != 0 || GetLastError() != ERROR_FILE_NOT_FOUND }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_opens_with_a_trailing_separator() {
        assert_eq!(
            as_folder(Path::new(r"C:\Games\Logs")),
            OsString::from(r"C:\Games\Logs\")
        );
        assert_eq!(
            as_folder(Path::new(r"C:\Games\Logs\")),
            OsString::from(r"C:\Games\Logs\")
        );
    }
}
