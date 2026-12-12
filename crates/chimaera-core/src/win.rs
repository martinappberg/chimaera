//! Windows helpers every crate shares, one copy each: UTF-16 strings, the
//! system folders, Windows PowerShell (its path, its encoded commands, the
//! module path a PowerShell 7 launcher leaves behind), a command line's
//! quoting, the process table, registry reads, and whether a managed
//! (Group Policy) execution policy refuses unsigned PowerShell scripts.
//!
//! Large FFI that belongs to one place (the app's pane views, title bar and
//! notifications, the terminal bridge's console) stays where it is.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RRF_NOEXPAND, RRF_RT_REG_DWORD,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

// --- Strings

/// `s` as a NUL-terminated UTF-16 string, the form every `W` API takes.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// The text of a UTF-16 buffer up to its first NUL (all of it without one).
pub fn from_wide(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

// --- System folders and Windows PowerShell

/// The Windows folder (`C:\Windows`), asked of Windows itself, so an
/// environment without `SystemRoot` (or one that names another folder)
/// can't move it; `SystemRoot`, then `C:\Windows`, only if that fails.
pub fn windows_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
        let mut buf = [0u16; 512];
        // SAFETY: `buf` holds as many units as the size passed; the call
        // writes at most that many and returns how many it wrote.
        let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n > 0 && n < buf.len() {
            return PathBuf::from(OsString::from_wide(&buf[..n]));
        }
        std::env::var_os("SystemRoot")
            .filter(|root| !root.is_empty())
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
    })
}

/// `System32` in [`windows_dir`]: where `cmd.exe`, `wsl.exe` and every
/// other program Windows ships live.
pub fn system_dir() -> PathBuf {
    windows_dir().join("System32")
}

/// Windows PowerShell 5.1, which every Windows ships, by its full path in
/// [`system_dir`]. Never a bare `powershell.exe`: that is looked up on
/// PATH, where a workspace's folder can hold another. Does not look whether
/// the file is there.
pub fn windows_powershell() -> PathBuf {
    system_dir().join(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// `-EncodedCommand`'s argument: base64 of the script's UTF-16LE. A plain
/// `-Command` goes through PowerShell's own re-parsing of its command line,
/// which eats quotes. No execution policy governs an encoded command, so a
/// script of Chimaera's own is not sent this way where a managed policy
/// refuses unsigned scripts ([`powershell_policy_refuses`]).
pub fn encoded_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (at(0) << 16) | (at(1) << 8) | at(2);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether a `PSModulePath` value names PowerShell 7's own module folders:
/// one under a PowerShell 7 install (`PowerShell\7\Modules`, a preview's
/// `PowerShell\7-preview`, a .NET tool's `powershell\7.x`, a Store
/// install's `Microsoft.PowerShell_7…`) or the user's
/// `Documents\PowerShell\Modules` (`documents`). PowerShell 7 puts those in
/// front of the value it hands its children, and Windows PowerShell 5.1
/// started under it then loads 7's `Microsoft.PowerShell.Security` and
/// fails (`Get-ExecutionPolicy`, `Get-Acl`, `ConvertTo-SecureString`).
pub fn names_powershell7_modules(value: &OsStr, documents: Option<&Path>) -> bool {
    let user = documents.map(|d| d.join(r"PowerShell\Modules"));
    value.to_string_lossy().split(';').any(|entry| {
        let entry = Path::new(entry.trim());
        if user.as_deref().is_some_and(|user| same_path(entry, user)) {
            return true;
        }
        let names: Vec<String> = entry
            .components()
            .filter_map(|c| match c {
                Component::Normal(name) => Some(name.to_string_lossy().to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        names
            .iter()
            .any(|n| n.starts_with("microsoft.powershell_7"))
            || names
                .windows(2)
                .any(|pair| pair[0] == "powershell" && is_powershell7_version(&pair[1]))
    })
}

/// A PowerShell 7 install folder's name, lowercase: `7`, `7-preview`, or a
/// version (`7.5.0`). Exact, so a `powershell\7zip` tools folder is not one.
fn is_powershell7_version(name: &str) -> bool {
    name == "7"
        || name == "7-preview"
        || name
            .strip_prefix("7.")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Take a `PSModulePath` that names PowerShell 7's module folders
/// ([`names_powershell7_modules`]) out of this process's environment, so
/// each PowerShell it starts, and each one those start, builds its own
/// (5.1 and 7 each from the registry's user and machine values). For a
/// daemon's start, before it starts anything: a `chimaera` run from a
/// PowerShell 7 terminal inherits 7's value.
pub fn drop_powershell7_module_path() -> bool {
    const NAME: &str = "PSModulePath";
    let Some(value) = std::env::var_os(NAME) else {
        return false;
    };
    if !names_powershell7_modules(&value, dirs::document_dir().as_deref()) {
        return false;
    }
    std::env::remove_var(NAME);
    true
}

// --- Command lines

/// Append `arg` to a Windows command line, after a space when the line is
/// not empty, so the MSVC runtime's split (`CommandLineToArgvW`, and Rust's,
/// Go's, node's and Chromium's) reads it back unchanged. An argument that is
/// empty or holds whitespace or a `"` is quoted, and so is every one with
/// `quote_all`: under `cmd.exe` (a batch file) that keeps `&`, `|`, `<`,
/// `>`, `^` and parentheses literal. Backslashes double only before a quote,
/// a written one or the closing one. The first word (the program) is split
/// by other rules, with no escapes: only a path without `"` and without a
/// trailing backslash reads back the same there.
pub fn push_arg(line: &mut String, arg: &str, quote_all: bool) {
    if !line.is_empty() {
        line.push(' ');
    }
    let quote =
        quote_all || arg.is_empty() || arg.contains(|c: char| c.is_whitespace() || c == '"');
    if !quote {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.extend(std::iter::repeat_n('\\', backslashes));
                line.push(c);
                backslashes = 0;
            }
        }
    }
    line.extend(std::iter::repeat_n('\\', backslashes * 2));
    line.push('"');
}

// --- Processes

/// One entry of the process table.
#[derive(Clone, Debug)]
pub struct Process {
    pub pid: u32,
    /// The pid of the process that started it, as recorded then: Windows
    /// never re-parents, so that process may be gone and its pid reused.
    /// Check with [`parent_counts`] before taking it for the parent.
    pub parent: u32,
    /// The executable's file name (`bash.exe`).
    pub exe: String,
}

/// Walk one Toolhelp snapshot of every process until `each` says stop.
/// False when no snapshot could be taken.
fn walk_processes(mut each: impl FnMut(&PROCESSENTRY32W) -> bool) -> bool {
    // SAFETY: plain call; INVALID_HANDLE_VALUE is the failure case.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return false;
    }
    // SAFETY: a handle just opened, owned here and closed once on drop.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is open; `entry` has its size set and outlives
    // each call, which fills it.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while more && each(&entry) {
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    true
}

/// Every process running now (one Toolhelp snapshot); empty when the
/// snapshot fails.
pub fn processes() -> Vec<Process> {
    let mut out = Vec::new();
    walk_processes(|entry| {
        out.push(Process {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            exe: from_wide(&entry.szExeFile),
        });
        true
    });
    out
}

/// The pid `pid`'s process table entry names as its parent, unchecked
/// (see [`Process::parent`]). None for a pid not running, or 0.
pub fn parent_of(pid: u32) -> Option<u32> {
    let mut parent = None;
    walk_processes(|entry| {
        if entry.th32ProcessID == pid {
            parent = Some(entry.th32ParentProcessID);
        }
        parent.is_none()
    });
    parent.filter(|&p| p != 0)
}

/// A process opened by pid with `access` (a `PROCESS_*` mask). The handle
/// pins the process: while it is open the pid can't name another.
pub fn open_process(pid: u32, access: u32) -> Option<OwnedHandle> {
    // SAFETY: plain call; null is the failure case.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    // SAFETY: a handle just opened, owned by the caller from here.
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A process opened by pid to wait for and end ([`wait_exit`],
/// [`terminate`]), pinned while the handle is open.
pub fn open_process_to_end(pid: u32) -> Option<OwnedHandle> {
    open_process(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)
}

/// Whether the process behind `process` exits within `timeout` (at once
/// when it already has). Needs synchronize access.
pub fn wait_exit(process: BorrowedHandle<'_>, timeout: std::time::Duration) -> bool {
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: the handle is open with synchronize access.
    unsafe { WaitForSingleObject(process.as_raw_handle(), ms) == WAIT_OBJECT_0 }
}

/// End the process behind `process` now (exit code 1). Needs terminate
/// access. False when it could not be ended (it may have exited already).
pub fn terminate(process: BorrowedHandle<'_>) -> bool {
    // SAFETY: the handle is open with terminate access.
    unsafe { TerminateProcess(process.as_raw_handle(), 1) != 0 }
}

/// This process, as a handle the calls here take.
pub fn current_process() -> BorrowedHandle<'static> {
    // SAFETY: the pseudo handle is valid for the process's whole life and
    // needs no closing.
    unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) }
}

/// When the process behind `process` was created, in the 100 ns ticks of a
/// `FILETIME`. Needs query access.
pub fn created_ticks(process: BorrowedHandle<'_>) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is open with query rights; the four FILETIMEs
    // outlive the call, which fills them.
    let ok = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Whether a process created at `parent` (ticks) can be the parent of one
/// created at `child`: it must be the older. A process table entry keeps a
/// parent's pid after that parent exits, so a younger process holding the
/// pid now is someone else.
pub fn parent_counts(parent: u64, child: u64) -> bool {
    parent <= child
}

/// The full path of the executable behind `process`. Needs query access.
pub fn image_path(process: BorrowedHandle<'_>) -> Option<PathBuf> {
    let mut name = vec![0u16; 32 * 1024];
    let mut len = name.len() as u32;
    // SAFETY: the handle is open; `name` holds `len` UTF-16 units and
    // outlives the call, which writes back how many it used.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            name.as_mut_ptr(),
            &mut len,
        )
    };
    (ok != 0).then(|| OsString::from_wide(&name[..len as usize]).into())
}

/// This process's parent, while it runs: its pid and a handle with query
/// access that pins it. None when it has exited, can't be opened, or its
/// pid now names a process created after this one ([`parent_counts`]).
pub fn open_parent() -> Option<(u32, OwnedHandle)> {
    let pid = parent_of(std::process::id())?;
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let ours = created_ticks(current_process())?;
    parent_counts(created_ticks(process.as_handle())?, ours).then_some((pid, process))
}

// --- Registry

/// The registry root a read starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

impl Hive {
    fn key(self) -> HKEY {
        match self {
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }
}

/// The longest string value read, in UTF-16 units; a longer one reads as
/// absent.
const STRING_MAX: usize = 32 * 1024;

/// A string value of `hive\path`: a `REG_SZ`, or a `REG_EXPAND_SZ` with its
/// `%NAME%` references expanded against this process's environment.
pub fn reg_string(hive: Hive, path: &str, name: &str) -> Option<String> {
    read_string(hive, path, name, RRF_RT_REG_SZ)
}

/// A string value of `hive\path` as stored: a `REG_EXPAND_SZ` keeps its
/// `%NAME%` references, for a caller that resolves them itself.
pub fn reg_string_unexpanded(hive: Hive, path: &str, name: &str) -> Option<String> {
    read_string(
        hive,
        path,
        name,
        RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
    )
}

/// Every read sees the 64-bit view, the one a 64-bit Windows keeps its own
/// settings in, whatever this build's bitness.
fn read_string(hive: Hive, path: &str, name: &str, flags: u32) -> Option<String> {
    let (path, name) = (wide(path), wide(name));
    let mut buf = vec![0u16; 256];
    loop {
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: the key and value names are NUL-terminated; `bytes` is the
        // buffer's size in bytes, which RegGetValueW never writes past.
        let rc = unsafe {
            RegGetValueW(
                hive.key(),
                path.as_ptr(),
                name.as_ptr(),
                flags | RRF_SUBKEY_WOW6464KEY,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let need = (bytes as usize).div_ceil(2);
        if rc == ERROR_MORE_DATA && need > buf.len() && need <= STRING_MAX {
            buf.resize(need, 0);
            continue;
        }
        if rc != ERROR_SUCCESS {
            return None;
        }
        return Some(from_wide(&buf[..need.min(buf.len())]));
    }
}

/// A `REG_DWORD` value of `hive\path`.
pub fn reg_dword(hive: Hive, path: &str, name: &str) -> Option<u32> {
    let (path, name) = (wide(path), wide(name));
    let mut value = 0u32;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: as in `read_string`, into one DWORD.
    let rc = unsafe {
        RegGetValueW(
            hive.key(),
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            std::ptr::from_mut(&mut value).cast(),
            &mut bytes,
        )
    };
    (rc == ERROR_SUCCESS).then_some(value)
}

/// The names of `hive\path`'s subkeys, at most `max`, in the registry's
/// order; empty when the key can't be opened.
pub fn reg_subkeys(hive: Hive, path: &str, max: usize) -> Vec<String> {
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened below, closed once, here.
            unsafe { RegCloseKey(self.0) };
        }
    }
    let path = wide(path);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and outlives the call; `key` is
    // written only on success.
    let rc = unsafe {
        RegOpenKeyExW(
            hive.key(),
            path.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if rc != ERROR_SUCCESS {
        return Vec::new();
    }
    let key = Key(key);
    let mut names = Vec::new();
    for index in 0..max {
        // A key name is at most 255 characters.
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: `name` is as long as `len` says; the optional
        // out-parameters are null; the key is open.
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                index as u32,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&name[..len as usize]));
    }
    names
}

// --- Managed PowerShell execution policy

/// Which PowerShell a managed execution policy is read for: each edition
/// has its own Group Policy key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerShellEdition {
    /// Windows PowerShell 5.1 (`powershell.exe`).
    Windows,
    /// PowerShell 7 (`pwsh.exe`).
    Core,
}

impl PowerShellEdition {
    /// The edition a program path names: `pwsh` is PowerShell 7, anything
    /// else Windows PowerShell.
    pub fn of(program: &str) -> Self {
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        let name = name.to_ascii_lowercase();
        if name.strip_suffix(".exe").unwrap_or(&name) == "pwsh" {
            PowerShellEdition::Core
        } else {
            PowerShellEdition::Windows
        }
    }
}

/// The Group Policy key of Windows PowerShell's "Turn on Script Execution",
/// under `HKLM` (MachinePolicy) and `HKCU` (UserPolicy).
const WINDOWS_POWERSHELL_POLICY_KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\PowerShell";
/// PowerShell 7's own, same values, under the same two roots.
const POWERSHELL_CORE_POLICY_KEY: &str = r"SOFTWARE\Policies\Microsoft\PowerShellCore";

/// The values one policy key holds, as read. A person's own
/// `Set-ExecutionPolicy` (the `LocalMachine` and `CurrentUser` scopes,
/// under `...\PowerShell\1\ShellIds`) is not here: it is not managed, and
/// the process scope a launch sets outranks it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyKey {
    /// `EnableScripts`: 0 turns scripts off (Restricted), 1 turns them on
    /// under `execution_policy`; absent or any other value, no policy.
    pub enable_scripts: Option<u32>,
    /// `ExecutionPolicy`: read only when `enable_scripts` is 1.
    pub execution_policy: Option<String>,
    /// `UseWindowsPowerShellPolicySetting` (PowerShell 7's key only): 1
    /// makes PowerShell 7 read Windows PowerShell's key of the same root.
    pub use_windows_powershell: Option<u32>,
}

/// The four policy keys a managed execution policy can come from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManagedPolicy {
    pub machine_windows: PolicyKey,
    pub user_windows: PolicyKey,
    pub machine_core: PolicyKey,
    pub user_core: PolicyKey,
}

/// The policy name one key sets, the way PowerShell reads it
/// (`SecuritySupport.GetGroupPolicyValue`): `EnableScripts` 0 is
/// Restricted, 1 is whatever `ExecutionPolicy` says, and without a valid
/// `EnableScripts` the key sets nothing, whatever else it holds.
fn key_policy(key: &PolicyKey) -> Option<&str> {
    match key.enable_scripts? {
        0 => Some("Restricted"),
        1 => key.execution_policy.as_deref().map(str::trim),
        _ => None,
    }
    .filter(|p| !p.is_empty())
}

/// The managed execution policy `edition` runs under, if any: the machine's
/// key first (MachinePolicy outranks UserPolicy), then the user's. A
/// PowerShell 7 key with `UseWindowsPowerShellPolicySetting` = 1 stands for
/// Windows PowerShell's key of the same root.
pub fn managed_policy(edition: PowerShellEdition, policy: &ManagedPolicy) -> Option<&str> {
    key_policy(edition_key(
        edition,
        &policy.machine_core,
        &policy.machine_windows,
    ))
    .or_else(|| {
        key_policy(edition_key(
            edition,
            &policy.user_core,
            &policy.user_windows,
        ))
    })
}

/// The key of one root that `edition` reads.
fn edition_key<'a>(
    edition: PowerShellEdition,
    core: &'a PolicyKey,
    windows: &'a PolicyKey,
) -> &'a PolicyKey {
    match edition {
        PowerShellEdition::Core if core.use_windows_powershell != Some(1) => core,
        _ => windows,
    }
}

/// Whether a managed policy refuses unsigned scripts for `edition`: it is
/// `AllSigned` or `Restricted` (any case). `RemoteSigned`, `Unrestricted`,
/// `Bypass`, a name PowerShell doesn't know, or no managed policy at all do
/// not refuse.
pub fn policy_refuses_unsigned(edition: PowerShellEdition, policy: &ManagedPolicy) -> bool {
    managed_policy(edition, policy).is_some_and(|p| {
        p.eq_ignore_ascii_case("AllSigned") || p.eq_ignore_ascii_case("Restricted")
    })
}

/// One policy key as the registry holds it now. `EnableScripts` is a DWORD
/// as Group Policy writes it; a string holding a number counts too, as
/// PowerShell compares the value's text.
fn read_policy_key(hive: Hive, path: &str) -> PolicyKey {
    let number = |name: &str| {
        reg_dword(hive, path, name)
            .or_else(|| reg_string(hive, path, name).and_then(|s| s.trim().parse().ok()))
    };
    PolicyKey {
        enable_scripts: number("EnableScripts"),
        execution_policy: reg_string(hive, path, "ExecutionPolicy"),
        use_windows_powershell: reg_dword(hive, path, "UseWindowsPowerShellPolicySetting"),
    }
}

/// The four policy keys as the registry holds them now. Blocking: eleven
/// small registry reads, no process started.
pub fn read_managed_policy() -> ManagedPolicy {
    ManagedPolicy {
        machine_windows: read_policy_key(Hive::LocalMachine, WINDOWS_POWERSHELL_POLICY_KEY),
        user_windows: read_policy_key(Hive::CurrentUser, WINDOWS_POWERSHELL_POLICY_KEY),
        machine_core: read_policy_key(Hive::LocalMachine, POWERSHELL_CORE_POLICY_KEY),
        user_core: read_policy_key(Hive::CurrentUser, POWERSHELL_CORE_POLICY_KEY),
    }
}

/// The variable a DEBUG build reads in place of the registry: `refuse`
/// makes every PowerShell's managed policy refuse unsigned scripts, `allow`
/// makes none. How a test or a live check stands in for a Group Policy it
/// cannot set. A release build has no such switch.
#[cfg(debug_assertions)]
pub const TEST_POWERSHELL_POLICY_ENV: &str = "CHIMAERA_TEST_POWERSHELL_POLICY";

/// Whether this machine's managed (Group Policy) execution policy refuses
/// unsigned scripts for the PowerShell at `program`, read from the registry
/// now ([`read_managed_policy`], [`policy_refuses_unsigned`]). Then Chimaera
/// loads none of its own script text into it: no `-ExecutionPolicy` flag
/// outranks such a policy, and a script block or an encoded command would
/// only step around it. Blocking (registry reads).
pub fn powershell_policy_refuses(program: &str) -> bool {
    #[cfg(debug_assertions)]
    if let Some(forced) = std::env::var_os(TEST_POWERSHELL_POLICY_ENV) {
        if forced.eq_ignore_ascii_case("refuse") {
            return true;
        }
        if forced.eq_ignore_ascii_case("allow") {
            return false;
        }
    }
    policy_refuses_unsigned(PowerShellEdition::of(program), &read_managed_policy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_strings_end_in_one_nul_and_read_back() {
        assert_eq!(wide("ab"), [u16::from(b'a'), u16::from(b'b'), 0]);
        assert_eq!(wide(Path::new(r"C:\é")).last(), Some(&0));
        assert_eq!(from_wide(&wide("grüß")), "grüß");
        assert_eq!(from_wide(&[u16::from(b'x')]), "x");
    }

    #[test]
    fn the_windows_folder_holds_cmd_and_windows_powershell() {
        assert!(windows_dir().is_absolute());
        assert!(system_dir().join("cmd.exe").is_file());
        assert!(
            windows_powershell().is_file(),
            "{}",
            windows_powershell().display()
        );
    }

    /// Known answers: base64 of the UTF-16LE text, as `-EncodedCommand`
    /// reads it, every padding length included.
    #[test]
    fn an_encoded_command_is_base64_of_utf16le() {
        assert_eq!(encoded_command(""), "");
        assert_eq!(encoded_command("é"), "6QA=");
        assert_eq!(encoded_command("ab"), "YQBiAA==");
        assert_eq!(encoded_command("dir"), "ZABpAHIA");
        assert_eq!(base64(b"\xff\xfe\xfd\xfc"), "//79/A==");
    }

    /// PowerShell runs what was encoded, quotes and all.
    #[test]
    fn windows_powershell_runs_an_encoded_command() {
        let out = crate::proc::command(windows_powershell())
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
            ])
            .arg(encoded_command(r#"[Console]::Out.Write('a "b" ' + "c'd")"#))
            .stdin(std::process::Stdio::null())
            .output()
            .expect("Windows PowerShell starts");
        assert_eq!(String::from_utf8_lossy(&out.stdout), r#"a "b" c'd"#);
    }

    /// What `CommandLineToArgvW` makes of `line`, its first word (a program
    /// it splits by other rules) left out.
    fn split(line: &str) -> Vec<String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
        let text = wide(format!("prog {line}"));
        let mut count = 0i32;
        // SAFETY: `text` is NUL-terminated; the returned array is freed once
        // below with LocalFree, as the API requires.
        let argv = unsafe { CommandLineToArgvW(text.as_ptr(), &mut count) };
        assert!(!argv.is_null());
        let args = (1..count as usize)
            .map(|i| {
                // SAFETY: `argv` holds `count` NUL-terminated strings, each
                // read up to its NUL and no further.
                unsafe {
                    let arg = *argv.add(i);
                    let len = (0..).take_while(|&n| *arg.add(n) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
                }
            })
            .collect();
        // SAFETY: allocated by CommandLineToArgvW, freed once.
        unsafe { LocalFree(argv.cast()) };
        args
    }

    fn line(args: &[&str], quote_all: bool) -> String {
        let mut out = String::new();
        for arg in args {
            push_arg(&mut out, arg, quote_all);
        }
        out
    }

    #[test]
    fn arguments_quote_the_way_the_msvc_runtime_splits_them() {
        assert_eq!(
            line(&["--headless=new", "a/b"], false),
            "--headless=new a/b"
        );
        assert_eq!(line(&["x y", ""], false), r#""x y" """#);
        assert_eq!(
            line(&[r"C:\dir with space\"], false),
            r#""C:\dir with space\\""#
        );
        assert_eq!(line(&[r#"say "hi""#], false), r#""say \"hi\"""#);
        assert_eq!(line(&[r#"a\"b"#], false), r#""a\\\"b""#);
        assert_eq!(line(&[r"C:\plain\path"], false), r"C:\plain\path");
        assert_eq!(line(&["plugin", "a&b|c"], true), r#""plugin" "a&b|c""#);
        // Curly quotes are ordinary characters to the MSVC runtime.
        assert_eq!(line(&["a\u{201c}b"], false), "a\u{201c}b");
    }

    /// Every argument comes back from Windows' own split as it went in.
    #[test]
    fn quoted_arguments_round_trip_through_command_line_to_argv() {
        let cases: &[&[&str]] = &[
            &["plain", "two words", ""],
            &[r"C:\dir with space\", r"C:\no\space\"],
            &[r#"a\"b"#, r#"\\"#, r#"\"#, r#"x\\\"y"#],
            &[r#"say "hi""#, r#"owner/x" "--flag"#, "\"", "\"\""],
            &["tab\there", "line\nbreak", "é ü 😀"],
            &["a&b|c", "(x)", "^"],
        ];
        for args in cases {
            for quote_all in [false, true] {
                let line = line(args, quote_all);
                assert_eq!(split(&line), *args, "{line}");
            }
        }
    }

    #[test]
    fn the_process_table_holds_this_process_and_its_parent() {
        let own = std::process::id();
        let all = processes();
        let me = all.iter().find(|p| p.pid == own).expect("this process");
        assert_eq!(parent_of(own), Some(me.parent));
        assert!(me.exe.to_ascii_lowercase().ends_with(".exe"), "{}", me.exe);
        // The test runner started this process, so it is older and running.
        let (pid, parent) = open_parent().expect("the parent runs");
        assert_eq!(pid, me.parent);
        let image = image_path(parent.as_handle()).expect("the parent's image");
        assert!(image.is_absolute(), "{}", image.display());
        let own_image = image_path(current_process()).expect("own image");
        assert_eq!(
            own_image
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase()),
            Some(me.exe.to_lowercase())
        );
        assert!(parent_counts(
            created_ticks(parent.as_handle()).unwrap(),
            created_ticks(current_process()).unwrap()
        ));
        assert!(!parent_counts(2, 1));
        assert_eq!(parent_of(u32::MAX - 3), None);
    }

    /// A child started now is younger than this process: it never counts
    /// as this process's parent, whatever its table entry says.
    #[test]
    fn a_younger_process_is_never_the_parent() {
        let mut child = crate::proc::command(system_dir().join("cmd.exe"))
            .args(["/d", "/c", "ping -n 3 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let process = open_process(child.id(), PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        let young = created_ticks(process.as_handle()).unwrap();
        let ours = created_ticks(current_process()).unwrap();
        assert!(!parent_counts(young, ours));
        assert!(parent_counts(ours, young));
        assert_eq!(parent_of(child.id()), Some(std::process::id()));
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Keys every Windows has: a machine string and DWORD, a value stored
    /// expandable (read expanded and as stored), user values, and subkeys.
    #[test]
    fn the_registry_reads_keys_every_windows_has() {
        const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        const MACHINE_ENV: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
        let build = reg_string(Hive::LocalMachine, VERSION, "CurrentBuildNumber").unwrap();
        assert!(build.parse::<u32>().is_ok(), "{build}");
        assert_eq!(
            reg_string_unexpanded(Hive::LocalMachine, VERSION, "CurrentBuildNumber"),
            Some(build)
        );
        // A DWORD read refuses a string, and a string read a DWORD.
        assert_eq!(
            reg_dword(Hive::LocalMachine, VERSION, "CurrentBuildNumber"),
            None
        );
        assert!(
            reg_dword(Hive::LocalMachine, VERSION, "CurrentMajorVersionNumber")
                .is_some_and(|v| v >= 10)
        );
        assert_eq!(
            reg_string(Hive::LocalMachine, VERSION, "CurrentMajorVersionNumber"),
            None
        );
        // `windir` is stored as `%SystemRoot%`.
        let stored = reg_string_unexpanded(Hive::LocalMachine, MACHINE_ENV, "windir").unwrap();
        let expanded = reg_string(Hive::LocalMachine, MACHINE_ENV, "windir").unwrap();
        assert!(stored.eq_ignore_ascii_case("%SystemRoot%"), "{stored}");
        assert!(same_path(Path::new(&expanded), windows_dir()), "{expanded}");
        assert!(reg_string(Hive::CurrentUser, "Environment", "PATH")
            .or_else(|| reg_string(Hive::CurrentUser, "Environment", "TEMP"))
            .is_some());
        assert_eq!(
            reg_string(Hive::CurrentUser, "Environment", "no such value"),
            None
        );
        let keys = reg_subkeys(Hive::LocalMachine, r"SYSTEM\CurrentControlSet", 64);
        assert!(
            keys.iter().any(|k| k.eq_ignore_ascii_case("Services")),
            "{keys:?}"
        );
        assert_eq!(
            reg_subkeys(Hive::LocalMachine, r"SYSTEM\CurrentControlSet", 1).len(),
            1
        );
        assert!(reg_subkeys(Hive::CurrentUser, r"Software\chimaera-no-such-key", 8).is_empty());
    }

    #[test]
    fn powershell7_module_folders_are_told_from_windows_powershells() {
        let docs = Path::new(r"C:\Users\me\Documents");
        let yes = |v: &str| names_powershell7_modules(OsStr::new(v), Some(docs));
        // What PowerShell 7 hands its children.
        assert!(yes(
            r"C:\Users\me\Documents\PowerShell\Modules;C:\Program Files\PowerShell\Modules;c:\program files\powershell\7\Modules;C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules"
        ));
        assert!(yes(r"C:\Program Files\PowerShell\7\Modules"));
        assert!(yes(r"C:\Program Files\PowerShell\7-preview\Modules\"));
        assert!(yes(r"c:\users\me\documents\powershell\modules\"));
        assert!(yes(
            r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.5.0.0_x64__8wekyb3d8bbwe\Modules"
        ));
        assert!(yes(
            r"C:\Users\me\.dotnet\tools\.store\powershell\7.5.0\powershell\7.5.0\tools\net9.0\any\win\Modules"
        ));
        // What Windows PowerShell and Explorer hand theirs.
        assert!(!yes(
            r"C:\Users\me\Documents\WindowsPowerShell\Modules;C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules"
        ));
        assert!(!yes(
            r"%ProgramFiles%\WindowsPowerShell\Modules;C:\Program Files (x86)\Microsoft SQL Server\160\Tools\PowerShell\Modules\"
        ));
        assert!(!yes(""));
        // A `powershell` folder whose child only starts with a 7.
        assert!(!yes(r"D:\tools\powershell\7zip"));
        assert!(!yes(r"D:\tools\PowerShell\7zip\Modules"));
        assert!(!yes(r"D:\tools\powershell\7.zip\Modules"));
        assert!(yes(r"D:\tools\powershell\7"));
        assert!(yes(r"D:\tools\PowerShell\7-Preview\Modules"));
        assert!(yes(r"D:\tools\powershell\7.4.6\Modules"));
    }

    /// The bug a PowerShell 7 launcher leaves: Windows PowerShell started
    /// under 7's `PSModulePath` can't load its own security module. With the
    /// value as the daemon's start leaves it, `Get-ExecutionPolicy` runs.
    /// Needs PowerShell 7 installed (GitHub's Windows runners have it).
    #[test]
    fn windows_powershell_loads_its_security_module_under_a_powershell7_parent() {
        let Some(install) = std::env::var_os("ProgramFiles")
            .map(|p| PathBuf::from(p).join(r"PowerShell\7"))
            .filter(|p| p.join("Modules").is_dir())
        else {
            eprintln!("skipped: no PowerShell 7 installed");
            return;
        };
        let inherited = format!(
            "{};{}",
            install.join("Modules").display(),
            std::env::var("PSModulePath").unwrap_or_default()
        );
        let run = |module_path: Option<&str>| {
            let mut cmd = crate::proc::command(windows_powershell());
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-ExecutionPolicy -ErrorAction Stop | Out-Null; [Console]::Out.Write('ok')",
            ])
            .stdin(std::process::Stdio::null());
            match module_path {
                Some(value) => cmd.env("PSModulePath", value),
                None => cmd.env_remove("PSModulePath"),
            };
            let out = cmd.output().expect("Windows PowerShell starts");
            (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        };
        let (out, err) = run(Some(&inherited));
        if out != "ok" {
            eprintln!("as inherited, Windows PowerShell fails: {err}");
        }
        let kept =
            (!names_powershell7_modules(OsStr::new(&inherited), dirs::document_dir().as_deref()))
                .then_some(inherited.as_str());
        assert_eq!(kept, None, "the daemon's start keeps {inherited}");
        let (out, err) = run(kept);
        assert_eq!(out, "ok", "{err}");
    }

    fn key(enable: Option<u32>, policy: Option<&str>) -> PolicyKey {
        PolicyKey {
            enable_scripts: enable,
            execution_policy: policy.map(str::to_string),
            use_windows_powershell: None,
        }
    }

    const EDITIONS: [PowerShellEdition; 2] = [PowerShellEdition::Windows, PowerShellEdition::Core];

    /// The same policy in one key of `edition`'s own (`machine` or user).
    fn only(edition: PowerShellEdition, machine: bool, k: PolicyKey) -> ManagedPolicy {
        let mut p = ManagedPolicy::default();
        match (edition, machine) {
            (PowerShellEdition::Windows, true) => p.machine_windows = k,
            (PowerShellEdition::Windows, false) => p.user_windows = k,
            (PowerShellEdition::Core, true) => p.machine_core = k,
            (PowerShellEdition::Core, false) => p.user_core = k,
        }
        p
    }

    #[test]
    fn the_edition_is_read_off_the_program() {
        for (program, want) in [
            ("pwsh", PowerShellEdition::Core),
            (
                r"C:\Program Files\PowerShell\7\PWSH.EXE",
                PowerShellEdition::Core,
            ),
            (
                "C:/Program Files/PowerShell/7/pwsh.exe",
                PowerShellEdition::Core,
            ),
            ("powershell.exe", PowerShellEdition::Windows),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                PowerShellEdition::Windows,
            ),
            (
                r"C:\tools\pwsh-preview\notpwsh.exe",
                PowerShellEdition::Windows,
            ),
        ] {
            assert_eq!(PowerShellEdition::of(program), want, "{program}");
        }
    }

    /// Each policy name in each key of each edition, any case: only
    /// AllSigned and Restricted refuse.
    #[test]
    fn only_allsigned_and_restricted_refuse_unsigned_scripts() {
        let names = [
            ("AllSigned", true),
            ("allsigned", true),
            (" ALLSIGNED ", true),
            ("Restricted", true),
            ("restricted", true),
            ("RemoteSigned", false),
            ("Unrestricted", false),
            ("Bypass", false),
            ("bypass", false),
            ("Undefined", false),
            ("NoSuchPolicy", false),
            ("", false),
        ];
        for edition in EDITIONS {
            for machine in [true, false] {
                for (name, refuses) in names {
                    let p = only(edition, machine, key(Some(1), Some(name)));
                    assert_eq!(
                        policy_refuses_unsigned(edition, &p),
                        refuses,
                        "{edition:?} machine={machine} {name:?}"
                    );
                }
            }
        }
        for edition in EDITIONS {
            assert!(!policy_refuses_unsigned(edition, &ManagedPolicy::default()));
        }
    }

    /// `EnableScripts` 0 is Restricted whatever `ExecutionPolicy` says; 1
    /// defers to it; absent or any other value sets no policy, so an
    /// `ExecutionPolicy` on its own is not one.
    #[test]
    fn enable_scripts_gates_the_execution_policy() {
        for edition in EDITIONS {
            for machine in [true, false] {
                let refuses = |k| policy_refuses_unsigned(edition, &only(edition, machine, k));
                assert!(refuses(key(Some(0), None)));
                assert!(refuses(key(Some(0), Some("Unrestricted"))));
                assert!(refuses(key(Some(0), Some("Bypass"))));
                assert!(refuses(key(Some(1), Some("AllSigned"))));
                assert!(!refuses(key(Some(1), None)));
                assert!(!refuses(key(Some(1), Some("RemoteSigned"))));
                assert!(!refuses(key(None, Some("AllSigned"))));
                assert!(!refuses(key(Some(2), Some("AllSigned"))));
                assert!(!refuses(key(None, None)));
            }
        }
    }

    /// MachinePolicy outranks UserPolicy; a machine key that sets nothing
    /// leaves the user's in force.
    #[test]
    fn the_machine_policy_outranks_the_users() {
        for edition in EDITIONS {
            let both = |m: PolicyKey, u: PolicyKey| {
                let mut p = only(edition, true, m);
                let user = only(edition, false, u);
                p.user_windows = user.user_windows;
                p.user_core = user.user_core;
                policy_refuses_unsigned(edition, &p)
            };
            let all = || key(Some(1), Some("AllSigned"));
            let open = || key(Some(1), Some("Unrestricted"));
            assert!(!both(open(), all()), "{edition:?}");
            assert!(both(all(), open()), "{edition:?}");
            assert!(both(key(Some(0), None), open()), "{edition:?}");
            assert!(!both(open(), key(Some(0), None)), "{edition:?}");
            assert!(both(key(None, Some("Unrestricted")), all()), "{edition:?}");
            assert!(both(key(Some(1), None), key(Some(0), None)), "{edition:?}");
            assert!(both(PolicyKey::default(), all()), "{edition:?}");
            assert!(!both(PolicyKey::default(), PolicyKey::default()));
        }
    }

    /// Each edition reads its own key: Windows PowerShell's policy says
    /// nothing about PowerShell 7 and the other way round, unless
    /// PowerShell 7's key says `UseWindowsPowerShellPolicySetting` = 1, and
    /// then for that root only.
    #[test]
    fn each_edition_reads_its_own_key_unless_told_to_use_windows_powershells() {
        use PowerShellEdition::{Core, Windows};
        let all = || key(Some(1), Some("AllSigned"));
        let windows_only = ManagedPolicy {
            machine_windows: all(),
            ..Default::default()
        };
        assert!(policy_refuses_unsigned(Windows, &windows_only));
        assert!(!policy_refuses_unsigned(Core, &windows_only));
        let core_only = ManagedPolicy {
            user_core: all(),
            ..Default::default()
        };
        assert!(policy_refuses_unsigned(Core, &core_only));
        assert!(!policy_refuses_unsigned(Windows, &core_only));

        let fallback = PolicyKey {
            use_windows_powershell: Some(1),
            ..key(Some(1), Some("Unrestricted"))
        };
        // The machine's PowerShell 7 key defers to Windows PowerShell's.
        let deferred = ManagedPolicy {
            machine_core: fallback.clone(),
            machine_windows: all(),
            ..Default::default()
        };
        assert!(policy_refuses_unsigned(Core, &deferred));
        // Deferring to a key that sets nothing: the user's root is next.
        let empty = ManagedPolicy {
            machine_core: fallback.clone(),
            user_core: all(),
            ..Default::default()
        };
        assert!(policy_refuses_unsigned(Core, &empty));
        // The user's root defers on its own say only: the machine's switch
        // leaves it reading PowerShell 7's own (empty) key.
        let user_root = ManagedPolicy {
            machine_core: fallback.clone(),
            user_windows: all(),
            ..Default::default()
        };
        assert!(!policy_refuses_unsigned(Core, &user_root));
        let user_deferred = ManagedPolicy {
            user_core: PolicyKey {
                use_windows_powershell: Some(1),
                ..PolicyKey::default()
            },
            user_windows: all(),
            ..Default::default()
        };
        assert!(policy_refuses_unsigned(Core, &user_deferred));
        let user_not_deferred = ManagedPolicy {
            user_core: key(Some(1), Some("RemoteSigned")),
            user_windows: all(),
            ..Default::default()
        };
        assert!(!policy_refuses_unsigned(Core, &user_not_deferred));
        // Any value but 1 does not defer.
        let not_one = ManagedPolicy {
            machine_core: PolicyKey {
                use_windows_powershell: Some(0),
                ..key(Some(1), Some("Unrestricted"))
            },
            machine_windows: all(),
            ..Default::default()
        };
        assert!(!policy_refuses_unsigned(Core, &not_one));
        // Windows PowerShell never reads PowerShell 7's switch.
        let switch_on_windows = ManagedPolicy {
            machine_windows: PolicyKey {
                use_windows_powershell: Some(1),
                ..key(Some(1), Some("RemoteSigned"))
            },
            machine_core: all(),
            ..Default::default()
        };
        assert!(!policy_refuses_unsigned(Windows, &switch_on_windows));
    }

    /// The answer is the rule over what the registry holds, whatever this
    /// machine's Group Policy is (the test sets none).
    #[test]
    fn the_policy_read_matches_the_rule_over_what_it_read() {
        let read = read_managed_policy();
        for edition in EDITIONS {
            let program = match edition {
                PowerShellEdition::Windows => "powershell.exe",
                PowerShellEdition::Core => "pwsh.exe",
            };
            if std::env::var_os("CHIMAERA_TEST_POWERSHELL_POLICY").is_none() {
                assert_eq!(
                    powershell_policy_refuses(program),
                    policy_refuses_unsigned(edition, &read)
                );
            }
        }
    }
}
