//! Windows: the agents runtime folder holds each session's key (the header
//! file, the settings file's `?key=` URL), so it carries a DACL of its own
//! that grants this user and SYSTEM alone, protected from inheritance. Its
//! parent may be anywhere `CHIMAERA_HOME` or `CHIMAERA_RUNTIME_DIR` points:
//! under the profile the inherited ACL is already private, but a folder
//! under a volume root inherits read access for every local user
//! (`BUILTIN\Users` on a default `C:\`). Both entries are inheritable, so
//! every file made in the folder afterwards carries them and nothing else.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl,
    GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, TokenUser, WinLocalSystemSid,
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `ACCESS_ALLOWED_ACE_TYPE` (winnt.h), which windows-sys keeps behind a
/// feature this crate has no other use for.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// Give `dir` the owner-only DACL unless it has it already (a check, so a
/// folder already private is never rewritten: setting a DACL walks every
/// file below it). An error when the DACL can't be read or set (a volume
/// without ACLs, a folder this user may not change): the caller then
/// writes no key there.
pub(super) fn protect(dir: &Path) -> io::Result<()> {
    let user = User::current()?;
    let folder = open(dir)?;
    if grants(&folder, &user)? == Some(true) {
        return Ok(());
    }
    set_owner_only(&folder, &user)
}

/// `dir`, opened to read and change its DACL. Following a link the user
/// made, as the rest of the runtime folder's handling does: the folder that
/// holds the files is the one made private.
fn open(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, READ_CONTROL, WRITE_DAC,
    };
    std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
}

/// Memory Windows handed out with `LocalAlloc`, freed on drop.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a call that allocates with
            // LocalAlloc and is freed once, here.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// This process's user: its SID, and the SID's string form for SDDL.
struct User {
    /// The `TOKEN_USER` the SID points into, kept aligned.
    token_user: Vec<u64>,
    sddl: String,
}

impl User {
    fn current() -> io::Result<Self> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: the pseudo handle of this process; `raw` receives a token
        // handle, owned below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle this call opened and nothing else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut len = 0u32;
        // SAFETY: asks only for the size; no buffer is written.
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                std::ptr::null_mut(),
                0,
                &mut len,
            )
        };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut token_user = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: the buffer holds `len` bytes, 8-byte aligned, and outlives
        // the call.
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                token_user.as_mut_ptr().cast(),
                len,
                &mut len,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut user = Self {
            token_user,
            sddl: String::new(),
        };
        let mut text = std::ptr::null_mut();
        // SAFETY: a valid SID; `text` receives a LocalAlloc'd string.
        if unsafe { ConvertSidToStringSidW(user.sid(), &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let text = Local(text.cast());
        let wide = text.0 as *const u16;
        // SAFETY: a NUL-terminated UTF-16 string Windows wrote.
        user.sddl = unsafe {
            let len = (0..).take_while(|&i| *wide.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(wide, len))
        };
        Ok(user)
    }

    fn sid(&self) -> PSID {
        // SAFETY: the buffer holds the TOKEN_USER GetTokenInformation wrote;
        // its SID points into the same buffer, which lives as long as self.
        unsafe { (*(self.token_user.as_ptr() as *const TOKEN_USER)).User.Sid }
    }
}

/// Whether the object's DACL grants this user and SYSTEM and no one else:
/// `Some(protected)` when it does, with whether it is protected from
/// inheritance; `None` when it grants anything else (or nothing to this
/// user).
fn grants(object: &File, user: &User) -> io::Result<Option<bool>> {
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: an open handle with READ_CONTROL; the out pointers live
    // through the call; the descriptor is freed by `Local`.
    let error = unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if error != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let descriptor = Local(descriptor);
    // A null DACL grants everyone everything.
    if dacl.is_null() {
        return Ok(None);
    }
    let (mut control, mut revision) = (0u16, 0u32);
    // SAFETY: a descriptor GetSecurityInfo returned, alive in `descriptor`.
    if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points into the live descriptor; `size` is the struct
    // the class asks for.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut user_granted = false;
    for index in 0..size.AceCount {
        let mut ace = std::ptr::null_mut();
        // SAFETY: an index below the ACL's count; `ace` receives a pointer
        // into the live descriptor.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with its header.
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            return Ok(None);
        }
        // SAFETY: an allowed ACE's SID starts at `SidStart`, inside the ACE.
        let sid =
            unsafe { std::ptr::addr_of_mut!((*(ace as *mut ACCESS_ALLOWED_ACE)).SidStart) } as PSID;
        // SAFETY: both SIDs are valid for the calls.
        let is_user = unsafe { EqualSid(sid, user.sid()) } != 0;
        // SAFETY: as above.
        let is_system = unsafe { IsWellKnownSid(sid, WinLocalSystemSid) } != 0;
        if !is_user && !is_system {
            return Ok(None);
        }
        user_granted |= is_user;
    }
    Ok(user_granted.then_some(control & SE_DACL_PROTECTED != 0))
}

fn set_owner_only(folder: &File, user: &User) -> io::Result<()> {
    let sddl = format!("D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)", user.sddl);
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated string; `descriptor` receives a LocalAlloc'd
    // descriptor, freed by `Local`.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let descriptor = Local(descriptor);
    let (mut present, mut defaulted) = (0, 0);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: the live descriptor; the out pointers live through the call.
    let ok =
        unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) };
    if ok == 0 || present == 0 || dacl.is_null() {
        return Err(io::Error::other("the owner-only DACL did not parse"));
    }
    // SAFETY: an open handle with WRITE_DAC; `dacl` lives in `descriptor`.
    let error = unsafe {
        SetSecurityInfo(
            folder.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    if error != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// A folder made where the parent grants other users access (the
    /// system temp folder's inherited ACL stands in for a volume root's)
    /// becomes this user's and SYSTEM's alone; a key file written in it
    /// inherits only those two; a second call changes nothing.
    #[test]
    fn the_agents_folder_grants_this_user_alone() {
        let runtime = chimaera_core::test_support::temp_path("chimaera-owner-only");
        let agents = super::super::ensure_agents_dir(&runtime).unwrap();
        let user = User::current().unwrap();
        assert_eq!(grants(&open(&agents).unwrap(), &user).unwrap(), Some(true));

        let key = agents.join("s-1-statusline.hdr");
        super::super::write_private_file(&key, b"Authorization: Bearer k\n", 0o600).unwrap();
        let file = std::fs::OpenOptions::new()
            .access_mode(windows_sys::Win32::Storage::FileSystem::READ_CONTROL)
            .open(&key)
            .unwrap();
        assert_eq!(grants(&file, &user).unwrap(), Some(false));

        protect(&agents).unwrap();
        assert_eq!(grants(&open(&agents).unwrap(), &user).unwrap(), Some(true));
    }

    /// A folder whose ACL grants anyone else is not taken as private.
    #[test]
    fn an_inherited_open_acl_is_not_private() {
        let dir = chimaera_core::test_support::temp_path("chimaera-owner-only-open");
        std::fs::create_dir_all(&dir).unwrap();
        let user = User::current().unwrap();
        assert_ne!(grants(&open(&dir).unwrap(), &user).unwrap(), Some(true));
        protect(&dir).unwrap();
        assert_eq!(grants(&open(&dir).unwrap(), &user).unwrap(), Some(true));
    }
}
