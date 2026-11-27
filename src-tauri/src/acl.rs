//! Permissions of the install folder, which holds the launcher and the client the game loads: no Windows account but
//! this one, SYSTEM and Administrators may change them. Win32 calls rather than `icacls`: behavior-based antivirus takes a
//! program that runs icacls on its own folder for malware. See docs/client-manifest.md.

use std::ffi::{OsStr, c_void};
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{GENERIC_ALL, LocalFree};
use windows_sys::Win32::Security::Authorization::{ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
    CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetAce, GetLengthSid, INHERIT_ONLY_ACE, InitializeAcl,
    InitializeSecurityDescriptor, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_DACL_PROTECTED, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SetKernelObjectSecurity,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, WELL_KNOWN_SID_TYPE,
    WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid, WinCreatorOwnerSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, READ_CONTROL, WRITE_DAC,
    WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION,
};

use crate::update::MARKER;
use crate::win;

/// The accounts that may own and change the launcher's files, and the ones a folder above the install folder may trust
/// as well.
struct Owners {
    user: Vec<u8>,
    system: Vec<u8>,
    admins: Vec<u8>,
    /// TrustedInstaller, which owns system folders such as `C:\`, and the placeholders an ACE may name instead of the
    /// creator or the owner of an object, who is one of the accounts above where the owner is checked.
    above: [Vec<u8>; 3],
}

/// The service SID of TrustedInstaller.
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

/// Rights on a folder that let an account rename or replace it or what is in it, or give itself such rights.
const REPLACE: u32 = DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER | GENERIC_ALL;

impl Owners {
    fn of_this_process() -> Result<Owners, String> {
        Ok(Owners {
            user: win::own_sid().ok_or("this Windows account can't be read")?,
            system: well_known_sid(WinLocalSystemSid)?,
            admins: well_known_sid(WinBuiltinAdministratorsSid)?,
            above: [
                string_sid(TRUSTED_INSTALLER)?,
                well_known_sid(WinCreatorOwnerSid)?,
                well_known_sid(WinCreatorOwnerRightsSid)?,
            ],
        })
    }

    fn trusted_above(&self, sid: &[u8]) -> bool {
        self.contains(sid) || self.above.iter().any(|a| a.as_slice() == sid)
    }

    fn all(&self) -> [&[u8]; 3] {
        [&self.user, &self.system, &self.admins]
    }

    fn contains(&self, sid: &[u8]) -> bool {
        self.all().contains(&sid)
    }
}

/// What of the install folder is checked.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// One file or folder, without what is in it.
    Item,
    /// A folder and everything in it.
    Tree,
    /// `client\`: with the `.darqlinemp` marker it is DarqlineMP's and a [`Part::Tree`]; without, it may be shared
    /// with another program, and only the folder itself, the folders in it with the marker and those `loadable` accepts
    /// are DarqlineMP's. A link in it is no one's: the launcher neither writes nor loads through one.
    Managed,
}

/// Makes what DarqlineMP runs or loads from `install_dir` private to this Windows account: the folder itself, the
/// launcher (`exe_name`) and its uninstaller, `Cache\files` with everything in it (the client uses the whole folder,
/// marked or not), and DarqlineMP's folders in `client\` with everything in them: the folders with the marker, and those
/// `loadable` accepts, which the launcher would run (`client::loadable`). A part that grants anyone else access, or that another account owns (an owner may always change the
/// permissions), gets this account as its owner and full access for this account, SYSTEM and Administrators alone, which
/// what is made in it later inherits. Other files keep their permissions: the folder of an earlier install, or its
/// `client\`, may be shared with another program. Fails, changing nothing, when the install folder or a folder above it
/// is a link, whose target's folders above would go unchecked, or when a folder above lets another account replace the
/// install folder, which no permission of its own prevents. Stops with an error at a link below, at a file with a second
/// name (a hard link) whose permissions would have to change, as they are those of a file
/// elsewhere too, and at a part whose permissions can't be set. Returns how many parts changed.
pub fn secure_install_dir(
    install_dir: &Path,
    exe_name: &OsStr,
    loadable: &dyn Fn(&Path) -> bool,
) -> Result<usize, String> {
    let owners = Owners::of_this_process()?;
    let root = open(install_dir, READ_CONTROL)
        .map_err(|e| unreadable(install_dir, &e))?
        .ok_or_else(|| unreadable(install_dir, &io::ErrorKind::NotFound.into()))?;
    no_link(install_dir, &root)?;
    for dir in install_dir.ancestors().skip(1) {
        if dir.as_os_str().is_empty() {
            break;
        }
        if !ancestor_safe(dir, &owners)? {
            return Err(format!(
                "the permissions of {} let another Windows account rename or replace {}: install DarqlineMP into a \
                 folder only your account and administrators may change, such as the default one",
                dir.display(),
                install_dir.display()
            ));
        }
    }
    secure_parts(install_dir, exe_name, loadable, &owners)
}

fn secure_parts(
    install_dir: &Path,
    exe_name: &OsStr,
    loadable: &dyn Fn(&Path) -> bool,
    owners: &Owners,
) -> Result<usize, String> {
    let cache = install_dir.join("Cache");
    let mut changed = 0;
    for (path, part) in [
        (install_dir.to_path_buf(), Part::Item),
        (install_dir.join(exe_name), Part::Item),
        (install_dir.join("uninstall.exe"), Part::Item),
        (install_dir.join("client"), Part::Managed),
        (cache.clone(), Part::Item),
        (cache.join("files"), Part::Tree),
    ] {
        secure(&path, part, loadable, owners, &mut changed)?;
    }
    Ok(changed)
}

/// Whether one of the trusted accounts owns `dir`, a folder above the install folder, and no one else has a right on it
/// that lets them rename or replace it or what is in it. A volume's root can't be renamed, so its delete right does not
/// count; nor does an ACE that only folders and files made in `dir` inherit. Fails on a link.
fn ancestor_safe(dir: &Path, owners: &Owners) -> Result<bool, String> {
    let rights = if dir.parent().is_none() {
        REPLACE & !DELETE
    } else {
        REPLACE
    };
    let file = open(dir, READ_CONTROL)
        .map_err(|e| unreadable(dir, &e))?
        .ok_or_else(|| unreadable(dir, &io::ErrorKind::NotFound.into()))?;
    no_link(dir, &file)?;
    inspect(&file, |owner, dacl| {
        owner.is_some_and(|o| owners.trusted_above(o))
            // SAFETY: a DACL of the live descriptor, or null.
            && unsafe { allows_only(dacl, rights, false, |sid| owners.trusted_above(sid)) }
    })
    .map_err(|e| unreadable(dir, &e))
}

fn no_link(path: &Path, file: &File) -> Result<(), String> {
    let info = file_info(file).map_err(|e| unreadable(path, &e))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!(
            "{} is a link: DarqlineMP uses no link in or on the way to its install folder",
            path.display()
        ));
    }
    Ok(())
}

/// Top down: once a folder is private, no other account can add, remove or rename what is in it.
fn secure(
    path: &Path,
    part: Part,
    loadable: &dyn Fn(&Path) -> bool,
    owners: &Owners,
    changed: &mut usize,
) -> Result<(), String> {
    let Some(file) = open(path, READ_CONTROL).map_err(|e| unreadable(path, &e))? else {
        return Ok(());
    };
    no_link(path, &file)?;
    let info = file_info(&file).map_err(|e| unreadable(path, &e))?;
    let dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let identity = Identity::of(&info);
    let (owner_ok, dacl_ok) = check(&file, owners).map_err(|e| unreadable(path, &e))?;
    drop(file);
    if !(owner_ok && dacl_ok) {
        if !dir && info.nNumberOfLinks > 1 {
            return Err(format!(
                "{} has a second name elsewhere on the disk (a hard link): its permissions can't change here alone",
                path.display()
            ));
        }
        reset(path, identity, owner_ok, owners).map_err(|e| {
            format!(
                "the permissions of {} can't be set so that only this Windows account may change it ({e})",
                path.display()
            )
        })?;
        *changed += 1;
    }
    if !dir || !matches!(part, Part::Tree | Part::Managed) {
        return Ok(());
    }
    let whole = part == Part::Tree || marked(path);
    let entries = fs::read_dir(path).map_err(|e| unreadable(path, &e))?;
    for entry in entries {
        let child = entry.map_err(|e| unreadable(path, &e))?.path();
        // Nothing is probed through a link: in a whole tree `secure` refuses one, in a shared folder it is skipped.
        let link = fs::symlink_metadata(&child).is_ok_and(|m| darqlinemp_manifest::is_link(&m));
        if whole || (!link && (marked(&child) || loadable(&child))) {
            secure(&child, Part::Tree, loadable, owners, changed)?;
        }
    }
    Ok(())
}

fn marked(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(MARKER)).is_ok_and(|m| m.is_file())
}

fn unreadable(path: &Path, e: &io::Error) -> String {
    format!("the permissions of {} can't be read ({e})", path.display())
}

/// Opens `path` for `access`, a link itself rather than what it leads to; None when nothing is there.
fn open(path: &Path, access: u32) -> io::Result<Option<File>> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    match fs::OpenOptions::new()
        .access_mode(access | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flags)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The object a path led to when it was checked, with its link state: every later open of the path must lead to the
/// same one, or a write could reach an object that never passed the check.
#[derive(Clone, Copy, PartialEq)]
struct Identity {
    volume: u32,
    index: u64,
    links: u32,
    reparse: bool,
}

impl Identity {
    fn of(info: &BY_HANDLE_FILE_INFORMATION) -> Identity {
        Identity {
            volume: info.dwVolumeSerialNumber,
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            links: info.nNumberOfLinks,
            reparse: info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
        }
    }
}

/// Opens `path` for `access`, failing unless it is still `expected`.
fn open_same(path: &Path, access: u32, expected: Option<Identity>) -> Result<File, String> {
    let file = open(path, access).map_err(|e| e.to_string())?.ok_or("it is gone")?;
    if let Some(expected) = expected
        && Identity::of(&file_info(&file).map_err(|e| e.to_string())?) != expected
    {
        return Err("it changed while it was checked".into());
    }
    Ok(file)
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: plain old data the call fills.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and an out pointer to the structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Whether one of `owners` owns the file, and whether its DACL grants access to `owners` alone.
fn check(file: &File, owners: &Owners) -> io::Result<(bool, bool)> {
    inspect(file, |owner, dacl| {
        (
            owner.is_some_and(|o| owners.contains(o)),
            // SAFETY: a DACL of the live descriptor, or null.
            unsafe { allows_only(dacl, u32::MAX, true, |sid| owners.contains(sid)) },
        )
    })
}

/// Calls `f` with the owner and the DACL (null when there is none) of the file.
fn inspect<T>(file: &File, f: impl FnOnce(Option<&[u8]>, *const ACL) -> T) -> io::Result<T> {
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: a live handle opened with READ_CONTROL and out pointers; the descriptor, which holds the owner and the
    // DACL, is freed below.
    let err = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    // SAFETY: the owner SID and the DACL live in `descriptor` until the free below.
    let owner = (!owner.is_null()).then(|| unsafe { sid_bytes(owner) });
    let result = f(owner, dacl);
    // SAFETY: the descriptor GetSecurityInfo allocated, freed once.
    unsafe { LocalFree(descriptor) };
    Ok(result)
}

/// Full access for `owners` alone, and with `!owner_ok` this account as the owner.
fn reset(path: &Path, identity: Identity, owner_ok: bool, owners: &Owners) -> Result<(), String> {
    let user = (!owner_ok).then_some(owners.user.as_slice());
    write_security(path, Some(identity), &owners.all(), user)?;
    let file = open_same(path, READ_CONTROL, Some(identity))?;
    match check(&file, owners).map_err(|e| e.to_string())? {
        (true, true) => Ok(()),
        _ => Err("Windows kept other permissions".into()),
    }
}

/// Gives `path` a protected DACL (the parent's grants no longer reach it) of full access for `sids`, inherited by what is
/// made in it, and `owner` when given, on `path` while it is still `expected`. Low-level calls: unlike
/// `SetNamedSecurityInfoW`, they change nothing in a folder.
fn write_security(path: &Path, expected: Option<Identity>, sids: &[&[u8]], owner: Option<&[u8]>) -> Result<(), String> {
    let size = size_of::<ACL>()
        + sids
            .iter()
            .map(|sid| size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid.len())
            .sum::<usize>();
    // u64 storage: an ACL is DWORD-aligned.
    let mut buf = vec![0u64; size.div_ceil(8)];
    let acl = buf.as_mut_ptr().cast::<ACL>();
    // SAFETY: `acl` points to `size` writable bytes.
    if unsafe { InitializeAcl(acl, size as u32, ACL_REVISION) } == 0 {
        return Err("the ACL can't be built".into());
    }
    for sid in sids {
        let mut sid = sid.to_vec();
        // SAFETY: an initialized ACL with room for this ACE, and a valid SID.
        let added = unsafe {
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                FILE_ALL_ACCESS,
                sid.as_mut_ptr().cast(),
            )
        };
        if added == 0 {
            return Err("the ACL can't be built".into());
        }
    }
    let mut owner = owner.map(<[u8]>::to_vec);
    // SAFETY: plain old data that InitializeSecurityDescriptor sets up.
    let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let sd: PSECURITY_DESCRIPTOR = (&raw mut descriptor).cast();
    // SAFETY: `sd` points to a SECURITY_DESCRIPTOR; the ACL and the owner SID outlive every use of it below.
    let built = unsafe {
        InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION) != 0
            && SetSecurityDescriptorDacl(sd, 1, acl, 0) != 0
            && SetSecurityDescriptorControl(sd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) != 0
            && owner
                .as_mut()
                .is_none_or(|sid| SetSecurityDescriptorOwner(sd, sid.as_mut_ptr().cast(), 0) != 0)
    };
    if !built {
        return Err("the security descriptor can't be built".into());
    }
    // The DACL first: an owner may always change it, and the new one lets this account take the ownership.
    set(&open_same(path, WRITE_DAC, expected)?, DACL_SECURITY_INFORMATION, sd)?;
    if owner.is_some() {
        set(&open_same(path, WRITE_OWNER, expected)?, OWNER_SECURITY_INFORMATION, sd)?;
    }
    Ok(())
}

fn set(file: &File, what: u32, sd: PSECURITY_DESCRIPTOR) -> Result<(), String> {
    // SAFETY: a live handle opened with the access `what` needs, and a valid descriptor.
    if unsafe { SetKernelObjectSecurity(file.as_raw_handle(), what, sd) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// # Safety
/// `sid` points to a valid SID.
unsafe fn sid_bytes<'a>(sid: PSID) -> &'a [u8] {
    // SAFETY: a valid SID of the length it reports, per the contract.
    unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) }
}

/// Whether every ACE of the DACL that allows any of `rights` names an account `trusted` accepts. A null DACL allows
/// everyone everything; a deny ACE never matters; an ACE of another kind counts as a grant to someone else. Without
/// `inherit_only`, an ACE that only what is made in the object inherits does not count.
///
/// # Safety
/// `dacl` is null or points to a valid ACL.
unsafe fn allows_only(dacl: *const ACL, rights: u32, inherit_only: bool, trusted: impl Fn(&[u8]) -> bool) -> bool {
    if dacl.is_null() {
        return false;
    }
    // SAFETY: a valid ACL, per the contract.
    let count = unsafe { (*dacl).AceCount };
    (0..u32::from(count)).all(|i| {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: an index below the ACE count.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
            return false;
        }
        // SAFETY: every ACE starts with its header.
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        let kind = u32::from(header.AceType);
        if kind == ACCESS_DENIED_ACE_TYPE || (!inherit_only && u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0) {
            return true;
        }
        if kind != ACCESS_ALLOWED_ACE_TYPE {
            return false;
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: an allow ACE.
        if unsafe { (*allowed).Mask } & rights == 0 {
            return true;
        }
        // SAFETY: an allow ACE, whose SID starts at `SidStart`.
        let sid = unsafe { (&raw mut (*allowed).SidStart).cast::<c_void>() };
        // SAFETY: a valid SID.
        trusted(unsafe { sid_bytes(sid) })
    })
}

fn string_sid(text: &str) -> Result<Vec<u8>, String> {
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid: PSID = null_mut();
    // SAFETY: a NUL-terminated string and an out pointer; the SID is freed below.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) } == 0 {
        return Err("a Windows account id can't be built".into());
    }
    // SAFETY: the valid SID the call allocated.
    let bytes = unsafe { sid_bytes(sid) }.to_vec();
    // SAFETY: allocated by ConvertStringSidToSidW, freed once.
    unsafe { LocalFree(sid) };
    Ok(bytes)
}

fn well_known_sid(kind: WELL_KNOWN_SID_TYPE) -> Result<Vec<u8>, String> {
    let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut len = SECURITY_MAX_SID_SIZE;
    // SAFETY: a buffer of `len` bytes.
    if unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut len) } == 0 {
        return Err("a Windows account id can't be built".into());
    }
    sid.truncate(len as usize);
    Ok(sid)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use windows_sys::Win32::Security::{GetSecurityDescriptorControl, WinWorldSid};

    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-acl-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// The parts of `dir`; the folders above a scratch folder are the test machine's.
    fn secure_dir(dir: &Path) -> Result<usize, String> {
        let legacy = |dir: &Path| dir.file_name().is_some_and(|name| name == "0.0.9");
        secure_parts(
            dir,
            OsStr::new("launcher.exe"),
            &legacy,
            &Owners::of_this_process().expect("owners"),
        )
    }

    fn open_to_everyone(path: &Path) {
        let owners = Owners::of_this_process().expect("owners");
        let everyone = well_known_sid(WinWorldSid).expect("sid");
        write_security(path, None, &[owners.user.as_slice(), everyone.as_slice()], None).expect("open to everyone");
        assert!(!private(path));
    }

    fn private(path: &Path) -> bool {
        let owners = Owners::of_this_process().expect("owners");
        let file = open(path, READ_CONTROL).expect("open").expect("there");
        check(&file, &owners).expect("check") == (true, true)
    }

    fn protected(path: &Path) -> bool {
        let file = open(path, READ_CONTROL).expect("open").expect("there");
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a live handle and out pointers; the descriptor is freed below.
        let err = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(err, 0);
        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: a live descriptor and out pointers.
        let ok = unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } != 0;
        // SAFETY: the descriptor GetSecurityInfo allocated.
        unsafe { LocalFree(descriptor) };
        ok && control & SE_DACL_PROTECTED != 0
    }

    /// The folder, the launcher, its uninstaller and the client and server-file trees become private and stay so for
    /// what is made in them later; another program's file in the folder keeps its permissions; a second pass changes
    /// nothing.
    #[test]
    fn the_launchers_parts_become_private_and_other_files_are_left_alone() {
        let dir = scratch("parts");
        let version = dir.join("client").join("0.1.0");
        let files = dir.join("Cache").join("files");
        fs::create_dir_all(&version).expect("dir");
        fs::create_dir_all(&files).expect("dir");
        fs::write(dir.join("client").join(MARKER), b"").expect("marker");
        let parts = [
            dir.clone(),
            dir.join("launcher.exe"),
            dir.join("uninstall.exe"),
            version.join("client.dll"),
            files.join("map.bin"),
        ];
        let other = dir.join("other.txt");
        for path in parts.iter().skip(1).chain([&other]) {
            fs::write(path, b"x").expect("file");
        }
        for path in parts.iter().chain([&other]) {
            open_to_everyone(path);
        }

        assert!(secure_dir(&dir).expect("secured") >= parts.len());
        for path in parts
            .iter()
            .chain([&dir.join("client"), &version, &dir.join("Cache"), &files])
        {
            assert!(private(path), "{}", path.display());
        }
        assert!(protected(&dir));
        assert!(!private(&other));
        fs::write(version.join("new.dll"), b"x").expect("file");
        assert!(private(&version.join("new.dll")));
        assert_eq!(secure_dir(&dir), Ok(0));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// A client file that is also a file outside the folder keeps the permissions it has there.
    #[test]
    fn a_file_with_a_second_name_is_refused_not_changed() {
        let dir = scratch("hardlink");
        let outside = scratch("hardlink-outside").join("elsewhere.dll");
        fs::write(&outside, b"x").expect("file");
        open_to_everyone(&outside);
        fs::create_dir_all(dir.join("client")).expect("dir");
        fs::write(dir.join("client").join(MARKER), b"").expect("marker");
        fs::hard_link(&outside, dir.join("client").join("client.dll")).expect("hard link");

        let err = secure_dir(&dir).expect_err("refused");
        assert!(err.contains("hard link"), "{err}");
        assert!(!private(&outside));
        fs::remove_dir_all(&dir).expect("cleanup");
        fs::remove_dir_all(outside.parent().expect("parent")).expect("cleanup");
    }

    /// A link in the client tree is refused, whatever it leads to.
    #[test]
    fn a_link_below_the_folder_is_refused() {
        let dir = scratch("link");
        let target = dir.join("target.dll");
        fs::write(&target, b"x").expect("file");
        fs::create_dir_all(dir.join("client")).expect("dir");
        fs::write(dir.join("client").join(MARKER), b"").expect("marker");
        if std::os::windows::fs::symlink_file(&target, dir.join("client").join("client.dll")).is_err() {
            // Symbolic links need Developer Mode or an elevated account.
            fs::remove_dir_all(&dir).expect("cleanup");
            return;
        }
        let err = secure_dir(&dir).expect_err("refused");
        assert!(err.contains("is a link"), "{err}");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// In a `client\` without the marker, shared with another program, only the folder itself and the version folders,
    /// marked or loadable (here 0.0.9 stands for a signed version of an older launcher), change.
    #[test]
    fn a_shared_client_folder_keeps_the_other_programs_files() {
        let dir = scratch("shared");
        let client = dir.join("client");
        let version = client.join("0.1.0");
        fs::create_dir_all(client.join("cache")).expect("dir");
        fs::create_dir_all(&version).expect("dir");
        fs::write(version.join(MARKER), b"").expect("marker");
        fs::write(version.join("client.dll"), b"x").expect("file");
        fs::write(client.join("cache").join("theirs.bin"), b"x").expect("file");
        let legacy = client.join("0.0.9");
        fs::create_dir_all(&legacy).expect("dir");
        fs::write(legacy.join("client.dll"), b"x").expect("file");
        open_to_everyone(&legacy.join("client.dll"));
        let theirs = client.join("0.0.8");
        fs::create_dir_all(&theirs).expect("dir");
        fs::write(theirs.join("keep.txt"), b"x").expect("file");
        open_to_everyone(&theirs.join("keep.txt"));
        open_to_everyone(&version.join("client.dll"));
        open_to_everyone(&client.join("cache").join("theirs.bin"));

        secure_dir(&dir).expect("secured");
        for path in [
            &client,
            &version,
            &version.join("client.dll"),
            &legacy.join("client.dll"),
        ] {
            assert!(private(path), "{}", path.display());
        }
        assert!(!private(&client.join("cache").join("theirs.bin")));
        assert!(
            !private(&theirs.join("keep.txt")),
            "named for a version, but no client the launcher would load"
        );
        let outside = scratch("shared-outside");
        fs::write(outside.join(MARKER), b"").expect("marker");
        open_to_everyone(&outside);
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(client.join("linked"))
            .arg(&outside)
            .output()
            .expect("mklink");
        assert!(made.status.success());
        secure_dir(&dir).expect("a link in a shared folder is skipped");
        assert!(!private(&outside));
        fs::remove_dir(client.join("linked")).expect("remove the junction");
        fs::remove_dir_all(&outside).expect("cleanup");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// A folder above the install folder that another account may change is refused; one only the trusted accounts may
    /// change, and the system volume's root, are not.
    #[test]
    fn a_folder_above_open_to_others_is_refused() {
        let owners = Owners::of_this_process().expect("owners");
        let dir = scratch("above");
        open_to_everyone(&dir);
        assert_eq!(ancestor_safe(&dir, &owners), Ok(false));
        write_security(&dir, None, &owners.all(), None).expect("private");
        assert_eq!(ancestor_safe(&dir, &owners), Ok(true));
        let mut root = std::env::var_os("SystemDrive").expect("drive");
        root.push("\\");
        let root = PathBuf::from(root);
        assert_eq!(ancestor_safe(&root, &owners), Ok(true), "{}", root.display());
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
