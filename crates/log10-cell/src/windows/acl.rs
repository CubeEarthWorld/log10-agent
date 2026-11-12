//! SIDs, ACEs, and the manifests that list every ACE log10 adds to files it does not own.
//! An ACE is recorded (and fsynced) before it is applied, so a crash can only leave a
//! manifest line without its ACE, never an ACE without a line.

#![allow(
    unsafe_code,
    reason = "SID, ACL and AppContainer profile APIs have no safe wrapper; each block states its invariant"
)]

use std::ffi::{OsStr, c_void};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    GetLastError, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ACCESS_MODE, ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, AclSizeInformation, AddAccessAllowedAceEx,
    AddAce, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, DeriveCapabilitySidsFromName,
    EqualSid, FreeSid, GetAce, GetAclInformation, GetLengthSid, GetSecurityDescriptorControl,
    GetSecurityDescriptorDacl, INHERITED_ACE, InitializeAcl, InitializeSecurityDescriptor,
    NO_INHERITANCE, OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
    SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetKernelObjectSecurity, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
};

/// Capability every session container carries; `install` grants it read on the toolchains.
pub const TOOLCHAIN_CAPABILITY: &str = "log10.toolchain";
const RX: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn hresult(code: i32) -> io::Result<()> {
    let u = code as u32;
    match u {
        _ if code >= 0 => Ok(()),
        _ if u & 0xFFFF_0000 == 0x8007_0000 => {
            Err(io::Error::from_raw_os_error((u & 0xFFFF) as i32))
        }
        _ => Err(io::Error::other(format!("HRESULT {u:#x}"))),
    }
}

fn win32(code: u32) -> io::Result<()> {
    match code {
        0 => Ok(()),
        c => Err(io::Error::from_raw_os_error(c as i32)),
    }
}

/// Frees a `LocalAlloc`ed pointer on drop.
pub(crate) struct Local(pub(crate) *mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: every `Local` wraps a pointer the API documents as freed with LocalFree, once.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// An owned SID (u32 storage keeps the SID's 4-byte alignment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sid(Vec<u32>);

impl Sid {
    /// # Safety
    /// `p` must point to a valid SID.
    unsafe fn copy(p: PSID) -> Self {
        // SAFETY: `p` is a valid SID (caller contract).
        let len = unsafe { GetLengthSid(p) } as usize;
        let mut v = vec![0u32; len.div_ceil(4)];
        // SAFETY: a valid SID is `len` readable bytes; `v` has room for at least `len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(p.cast::<u8>(), v.as_mut_ptr().cast::<u8>(), len) };
        Self(v)
    }

    /// For APIs that take a `PSID`; none of them write through it.
    pub(crate) fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    pub fn parse(s: &str) -> io::Result<Self> {
        let w = wide(s);
        let mut p = null_mut();
        // SAFETY: `w` is NUL-terminated; `p` is an out-pointer.
        if unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut p) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(p);
        // SAFETY: `p` is the valid SID just returned.
        Ok(unsafe { Self::copy(p) })
    }

    /// `S-1-15-…` form.
    pub fn string(&self) -> io::Result<String> {
        let mut s = null_mut();
        // SAFETY: `self` holds a valid SID; `s` receives a LocalAlloc'd NUL-terminated string.
        if unsafe { ConvertSidToStringSidW(self.ptr(), &mut s) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(s.cast());
        // SAFETY: `s` is the NUL-terminated string just returned.
        Ok(unsafe { from_wide(s) })
    }
}

/// Creates the AppContainer profile (no capabilities stored; they are passed at launch),
/// or returns the SID of the existing one.
pub(crate) fn create_profile(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let mut p = null_mut();
    // SAFETY: strings are NUL-terminated; zero capabilities with a null array; `p` is an out-pointer.
    let code =
        unsafe { CreateAppContainerProfile(w.as_ptr(), w.as_ptr(), w.as_ptr(), null(), 0, &mut p) };
    if code == 0x8007_00B7_u32 as i32 {
        return container_sid(name); // HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS): reuse
    }
    hresult(code)?;
    // SAFETY: `p` is a valid SID owned by us until FreeSid.
    let sid = unsafe { Sid::copy(p) };
    // SAFETY: documented deallocator for this SID; freed once.
    unsafe { FreeSid(p) };
    Ok(sid)
}

/// The container SID is a hash of the name: derivable whether or not the profile exists.
pub(crate) fn container_sid(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let mut p = null_mut();
    // SAFETY: `w` is NUL-terminated; `p` is an out-pointer.
    hresult(unsafe { DeriveAppContainerSidFromAppContainerName(w.as_ptr(), &mut p) })?;
    // SAFETY: `p` is a valid SID owned by us until FreeSid.
    let sid = unsafe { Sid::copy(p) };
    // SAFETY: documented deallocator for this SID; freed once.
    unsafe { FreeSid(p) };
    Ok(sid)
}

pub(crate) fn delete_profile(name: &str) -> io::Result<()> {
    let w = wide(name);
    // SAFETY: `w` is NUL-terminated.
    match hresult(unsafe { DeleteAppContainerProfile(w.as_ptr()) }) {
        Err(e)
            if [ERROR_NOT_FOUND, ERROR_FILE_NOT_FOUND]
                .iter()
                .any(|&c| e.raw_os_error() == Some(c as i32)) =>
        {
            Ok(())
        }
        r => r,
    }
}

/// The capability SID (`S-1-15-3-1024-…`) for a custom capability name.
pub fn capability_sid(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let (mut g, mut gn, mut c, mut cn) = (null_mut(), 0u32, null_mut(), 0u32);
    // SAFETY: `w` is NUL-terminated; the four out-pointers are valid.
    if unsafe { DeriveCapabilitySidsFromName(w.as_ptr(), &mut g, &mut gn, &mut c, &mut cn) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let take = |arr: *mut PSID, n: u32| -> Vec<Sid> {
        if arr.is_null() {
            return Vec::new();
        }
        let _arr = Local(arr.cast());
        (0..n as usize)
            .map(|i| {
                // SAFETY: `arr` holds `n` LocalAlloc'd SIDs and `i < n`.
                let p = unsafe { *arr.add(i) };
                let _sid = Local(p);
                // SAFETY: `p` is a valid SID, freed after the copy.
                unsafe { Sid::copy(p) }
            })
            .collect()
    };
    take(g, gn);
    take(c, cn)
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::other("DeriveCapabilitySidsFromName returned no SID"))
}

/// `Tree`: inheritable, propagated to the existing subtree. `Here`: this object only, no walk.
/// `Protect`: the DACL was replaced by `protect`; `Entry::saved` holds the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Tree,
    Here,
    Protect,
}

fn get_dacl(p: &[u16]) -> io::Result<(*mut ACL, Local)> {
    let (mut dacl, mut sd) = (null_mut(), null_mut());
    // SAFETY: `p` is NUL-terminated; out-pointers are valid; `sd` (which owns `dacl`) is
    // returned in a guard that frees it.
    win32(unsafe {
        GetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    })?;
    let sd = Local(sd);
    match dacl.is_null() {
        true => Err(io::Error::other("object has no DACL")),
        false => Ok((dacl, sd)),
    }
}

fn check(ok: i32) -> io::Result<()> {
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Leaves `sid` read+execute only on `path` and below it: the DACL stops inheriting, keeps
/// every other ACE as an explicit copy, drops `sid`'s ACEs and adds RX. Measured in W10b: a
/// deny ACE or a Medium label does not stop an AppContainer from writing a file it inherits
/// Modify on (directory add-file and delete are stopped); having no allow ACE does. The
/// original DACL is recorded as SDDL first; `revoke_all` puts it back.
pub(crate) fn protect(m: &Path, path: &Path, sid: &Sid) -> io::Result<()> {
    let sid_s = sid.string()?;
    let done = |e: &Entry| e.scope == Scope::Protect && e.path == path && e.sid == sid_s;
    if read_manifest(m)?.iter().any(done) {
        return Ok(()); // reused session: already protected
    }
    let p = wide(path);
    let (dacl, sd) = get_dacl(&p)?;
    let mut s = null_mut();
    // SAFETY: `sd.0` is the valid descriptor from GetNamedSecurityInfoW; `s` receives a
    // LocalAlloc'd string freed by the guard.
    check(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut s,
            null_mut(),
        )
    })?;
    let _s = Local(s.cast());
    let entry = Entry {
        scope: Scope::Protect,
        sid: sid_s,
        path: path.into(),
        // SAFETY: `s` is the NUL-terminated string just returned.
        saved: unsafe { from_wide(s) },
    };
    append(m, &entry)?;
    let mut new = without(dacl, sid, Some(path.is_dir()))?;
    // SAFETY: `p` NUL-terminated; `new` holds a valid ACL built by `without`.
    win32(unsafe {
        SetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new.as_mut_ptr().cast(),
            null(),
        )
    })
}

/// A copy of `dacl` without `sid`'s allow/deny ACEs. `protect: Some(is_dir)`: every ACE
/// made explicit and RX for `sid` added. `None`: only `sid`'s explicit ACEs are dropped
/// (REVOKE_ACCESS would keep its deny ACEs), inherited ones stay for the next propagation.
fn without(dacl: *mut ACL, sid: &Sid, protect: Option<bool>) -> io::Result<Vec<u32>> {
    let mut info = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    // SAFETY: `dacl` is valid; `info` is the struct AclSizeInformation expects, with its size.
    check(unsafe {
        GetAclInformation(
            dacl,
            (&raw mut info).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    })?;
    // SAFETY: `sid` holds a valid SID.
    let size = info.AclBytesInUse + 16 + unsafe { GetLengthSid(sid.ptr()) };
    let mut buf = vec![0u32; (size as usize).div_ceil(4)];
    let new = buf.as_mut_ptr().cast::<ACL>();
    // SAFETY: `buf` has at least `size` bytes, 4-aligned.
    check(unsafe { InitializeAcl(new, size, ACL_REVISION) })?;
    for i in 0..info.AceCount {
        let mut ace = null_mut();
        // SAFETY: `i < AceCount`; `ace` receives a pointer into `dacl`.
        check(unsafe { GetAce(dacl, i, &mut ace) })?;
        // SAFETY: GetAce returned a valid ACE, which starts with an ACE_HEADER.
        let hdr = unsafe { *ace.cast::<ACE_HEADER>() };
        // ACCESS_ALLOWED_ACE_TYPE = 0, ACCESS_DENIED_ACE_TYPE = 1 (SystemServices feature not enabled).
        // SAFETY: allowed/denied ACEs hold their SID after the 4-byte header and 4-byte mask.
        let mine =
            hdr.AceType <= 1 && unsafe { EqualSid(ace.cast::<u8>().add(8).cast(), sid.ptr()) } != 0;
        let inherited = u32::from(hdr.AceFlags) & INHERITED_ACE != 0;
        if mine && (protect.is_some() || !inherited) {
            continue;
        }
        // SAFETY: the ACE is `AceSize` readable bytes.
        let mut copy =
            unsafe { std::slice::from_raw_parts(ace.cast::<u8>(), usize::from(hdr.AceSize)) }
                .to_vec();
        if let (Some(flags), Some(_)) = (copy.get_mut(1), protect) {
            *flags &= !(INHERITED_ACE as u8);
        }
        // SAFETY: `copy` is one complete ACE; `new` has room for it (sized from the original).
        check(unsafe {
            AddAce(
                new,
                ACL_REVISION,
                u32::MAX,
                copy.as_ptr().cast(),
                copy.len() as u32,
            )
        })?;
    }
    if let Some(dir) = protect {
        let inherit = if dir {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        // SAFETY: `new` has room for one more allowed ACE (16 spare bytes plus the SID length).
        check(unsafe { AddAccessAllowedAceEx(new, ACL_REVISION, inherit, RX, sid.ptr()) })?;
    }
    Ok(buf)
}

/// Removes `sid`'s explicit ACEs (allow and deny) from one object, without a walk.
fn revoke_here(e: &Entry) -> io::Result<()> {
    let sid = Sid::parse(&e.sid)?;
    let p = wide(&e.path);
    let (dacl, sd) = get_dacl(&p)?;
    let mut new = without(dacl, &sid, None)?;
    set_dacl_here(&p, sd.0, new.as_mut_ptr().cast())
}

/// Puts back the DACL `protect` replaced, with its original inheritance setting.
fn restore(e: &Entry) -> io::Result<()> {
    let w = wide(&e.saved);
    let mut sd = null_mut();
    // SAFETY: `w` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor freed by the guard.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    })?;
    let _sd = Local(sd);
    let (mut present, mut dacl, mut defaulted) = (0, null_mut(), 0);
    let (mut ctl, mut rev) = (0u16, 0u32);
    // SAFETY: `sd` is valid; the out-pointers are valid; `dacl` points into `sd`.
    check(unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) })?;
    // SAFETY: as above.
    check(unsafe { GetSecurityDescriptorControl(sd, &mut ctl, &mut rev) })?;
    let inherit = match ctl & SE_DACL_PROTECTED {
        0 => UNPROTECTED_DACL_SECURITY_INFORMATION,
        _ => PROTECTED_DACL_SECURITY_INFORMATION,
    };
    let p = wide(&e.path);
    // SAFETY: `p` NUL-terminated; `dacl` is valid while `sd` lives.
    win32(unsafe {
        SetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | inherit,
            null_mut(),
            null_mut(),
            dacl,
            null(),
        )
    })
}

/// # Safety
/// `s` must be a valid NUL-terminated UTF-16 string.
unsafe fn from_wide(s: *const u16) -> String {
    let mut len = 0;
    // SAFETY: every index up to and including the NUL is readable (caller contract).
    while unsafe { *s.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` u16s before the NUL are readable.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, len) })
}

/// Adds (`GRANT_ACCESS`/`DENY_ACCESS`) or removes (`REVOKE_ACCESS`: every explicit ACE of `sid`) an ACE.
pub(crate) fn set_ace(
    path: &Path,
    sid: &Sid,
    mask: u32,
    mode: ACCESS_MODE,
    scope: Scope,
) -> io::Result<()> {
    let p = wide(path);
    let (dacl, sd) = get_dacl(&p)?;
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: match scope {
            Scope::Here => NO_INHERITANCE,
            Scope::Tree | Scope::Protect => SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.ptr().cast(),
        },
    };
    let mut new = null_mut();
    // SAFETY: `ea` is one valid entry; `dacl` points into `sd`, alive until the end of this function.
    win32(unsafe { SetEntriesInAclW(1, &ea, dacl, &mut new) })?;
    let _new = Local(new.cast());
    match scope {
        Scope::Here => set_dacl_here(&p, sd.0, new),
        // SAFETY: `p` NUL-terminated; `new` is a valid ACL from SetEntriesInAclW.
        Scope::Tree | Scope::Protect => win32(unsafe {
            SetNamedSecurityInfoW(
                p.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                new,
                null(),
            )
        }),
    }
}

/// Writes a DACL on one object without walking its subtree (SetNamedSecurityInfo would
/// re-propagate everything below it). Keeps the protected/auto-inherited bits.
fn set_dacl_here(p: &[u16], old: *mut c_void, dacl: *mut ACL) -> io::Result<()> {
    // SAFETY: `p` is NUL-terminated; the handle is opened only to read and write the DACL.
    let h = unsafe {
        CreateFileW(
            p.as_ptr(),
            READ_CONTROL | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let (mut ctl, mut rev) = (0u16, 0u32);
    // SAFETY: an all-zero SECURITY_DESCRIPTOR is valid input to InitializeSecurityDescriptor.
    let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let psd = (&raw mut sd).cast::<c_void>();
    let keep = SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED;
    // SAFETY: `old` is the valid SD from GetNamedSecurityInfoW; `psd` is a local absolute SD that
    // outlives SetKernelObjectSecurity; `dacl` is valid; `h` is our open handle.
    let ok = unsafe {
        GetSecurityDescriptorControl(old, &mut ctl, &mut rev) != 0
            && InitializeSecurityDescriptor(psd, 1) != 0
            && SetSecurityDescriptorDacl(psd, 1, dacl, 0) != 0
            && SetSecurityDescriptorControl(psd, keep, ctl & keep) != 0
            && SetKernelObjectSecurity(h, DACL_SECURITY_INFORMATION, psd) != 0
    };
    // SAFETY: plain call, read before CloseHandle can overwrite it.
    let e = unsafe { GetLastError() };
    // SAFETY: `h` is our handle, closed once.
    unsafe { CloseHandle(h) };
    if ok { Ok(()) } else { win32(e) }
}

/// One manifest line: `tree|here|protect=<original DACL SDDL> <TAB> SID <TAB> path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub scope: Scope,
    pub sid: String,
    pub path: PathBuf,
    /// The replaced DACL (`Protect` only), else empty.
    pub saved: String,
}

impl Entry {
    pub(crate) fn new(scope: Scope, sid: &str, path: PathBuf) -> Self {
        Self {
            scope,
            sid: sid.into(),
            path,
            saved: String::new(),
        }
    }

    fn line(&self) -> String {
        let s = match self.scope {
            Scope::Tree => "tree".into(),
            Scope::Here => "here".into(),
            Scope::Protect => format!("protect={}", self.saved),
        };
        format!("{s}\t{}\t{}\n", self.sid, self.path.display())
    }
}

pub(crate) fn read_manifest(m: &Path) -> io::Result<Vec<Entry>> {
    let text = match fs::read_to_string(m) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    text.lines()
        .map(|l| {
            let mut f = l.splitn(3, '\t');
            let (scope, saved) = match f.next() {
                Some("tree") => (Scope::Tree, ""),
                Some("here") => (Scope::Here, ""),
                Some(k) if k.starts_with("protect=") => {
                    (Scope::Protect, k.trim_start_matches("protect="))
                }
                _ => return Err(io::Error::other(format!("bad manifest line: {l}"))),
            };
            match (f.next(), f.next()) {
                (Some(sid), Some(path)) => Ok(Entry {
                    scope,
                    sid: sid.into(),
                    path: path.into(),
                    saved: saved.into(),
                }),
                _ => Err(io::Error::other(format!("bad manifest line: {l}"))),
            }
        })
        .collect()
}

fn write_manifest(m: &Path, entries: &[Entry]) -> io::Result<()> {
    if entries.is_empty() {
        return match fs::remove_file(m) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        };
    }
    let tmp = m.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(
        entries
            .iter()
            .map(Entry::line)
            .collect::<String>()
            .as_bytes(),
    )?;
    f.sync_all()?;
    fs::rename(tmp, m)
}

/// Records `e` (unless already listed), then applies the ACE.
pub(crate) fn grant(
    m: &Path,
    e: &Entry,
    sid: &Sid,
    mask: u32,
    mode: ACCESS_MODE,
) -> io::Result<()> {
    if !read_manifest(m)?.contains(e) {
        append(m, e)?;
    }
    set_ace(&e.path, sid, mask, mode, e.scope)
}

fn append(m: &Path, e: &Entry) -> io::Result<()> {
    if let Some(dir) = m.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(m)?;
    f.write_all(e.line().as_bytes())?;
    f.sync_all()
}

/// `grant`, except that access denied (a directory the user may not re-ACL, such as
/// `C:\Users`) withdraws the line and returns `false`: nothing was applied.
pub(crate) fn grant_if_allowed(
    m: &Path,
    e: &Entry,
    sid: &Sid,
    mask: u32,
    mode: ACCESS_MODE,
) -> io::Result<bool> {
    match grant(m, e, sid, mask, mode) {
        Err(err) if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            let rest: Vec<Entry> = read_manifest(m)?.into_iter().filter(|x| x != e).collect();
            write_manifest(m, &rest).map(|()| false)
        }
        r => r.map(|()| true),
    }
}

/// Removes every ACE the manifest lists (newest first). Lines that fail stay in the manifest.
pub(crate) fn revoke_all(m: &Path) -> io::Result<()> {
    let mut left = Vec::new();
    let mut errors = Vec::new();
    for e in read_manifest(m)?.into_iter().rev() {
        let r = match e.scope {
            Scope::Protect => restore(&e),
            Scope::Here => revoke_here(&e),
            // Tree entries only ever hold allow ACEs (workspace M, toolchain RX).
            Scope::Tree => {
                Sid::parse(&e.sid).and_then(|sid| set_ace(&e.path, &sid, 0, REVOKE_ACCESS, e.scope))
            }
        };
        match r {
            Err(err)
                if ![ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]
                    .iter()
                    .any(|&c| err.raw_os_error() == Some(c as i32)) =>
            {
                errors.push(format!("{}: {err}", e.path.display()));
                left.insert(0, e);
            }
            _ => {}
        }
    }
    write_manifest(m, &left)?;
    match errors.is_empty() {
        true => Ok(()),
        false => Err(io::Error::other(format!(
            "ACEs not removed: {}",
            errors.join("; ")
        ))),
    }
}

/// Absolute, `..`-free, UTF-8 without tab/newline (manifest-safe), and never a drive root,
/// `C:\Users`, the user profile or any of their ancestors: an inheritable ACE there would
/// reach every file of the user.
pub(crate) fn checked(p: &Path) -> Result<&str, String> {
    let s = p
        .to_str()
        .filter(|s| !s.contains(['\t', '\n', '\r']))
        .ok_or_else(|| format!("unsupported path: {}", p.display()))?;
    let normal = p.is_absolute()
        && p.components().all(|c| {
            matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        });
    let low = |q: &Path| PathBuf::from(q.to_string_lossy().to_lowercase());
    let mut broad: Vec<PathBuf> = vec![r"C:\Users".into()];
    broad.extend(std::env::var_os("USERPROFILE").map(PathBuf::from));
    let too_broad = !p.components().any(|c| matches!(c, Component::Normal(_)))
        || broad.iter().any(|b| low(b).starts_with(low(p)));
    match normal && !too_broad {
        true => Ok(s),
        false => Err(format!("refusing path {s}: not normal, or too broad")),
    }
}

/// What `install` granted. `elapsed` is per directory (the ACE walk is the slow part).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub capability_sid: String,
    pub granted: Vec<(PathBuf, Duration)>,
    /// Already listed in the manifest; re-applied without a walk.
    pub already: Vec<PathBuf>,
}

pub(crate) fn install_manifest(home: &Path) -> PathBuf {
    home.join("cell").join("install.acl")
}

/// One-time setup: grants the toolchain capability inheritable read+execute on `toolchains`
/// (for example `%USERPROFILE%\.rustup`, `%USERPROFILE%\.cargo\bin`, Python), recorded in
/// `<home>\cell\install.acl`. Each large tree takes tens of seconds.
pub fn install(home: &Path, toolchains: &[PathBuf]) -> io::Result<InstallReport> {
    let cap = capability_sid(TOOLCHAIN_CAPABILITY)?;
    let sid = cap.string()?;
    let m = install_manifest(home);
    let have = read_manifest(&m)?;
    let mut report = InstallReport {
        capability_sid: sid.clone(),
        granted: Vec::new(),
        already: Vec::new(),
    };
    for t in toolchains {
        checked(t).map_err(io::Error::other)?;
        if !fs::symlink_metadata(t)?.is_dir() {
            return Err(io::Error::other(format!(
                "not a directory: {}",
                t.display()
            )));
        }
        let e = Entry::new(Scope::Tree, &sid, t.clone());
        if have.contains(&e) {
            report.already.push(t.clone());
            continue;
        }
        let start = Instant::now();
        grant(&m, &e, &cap, RX, GRANT_ACCESS)?;
        report.granted.push((t.clone(), start.elapsed()));
    }
    Ok(report)
}

/// Removes exactly the ACEs `install` recorded.
pub fn uninstall(home: &Path) -> io::Result<()> {
    revoke_all(&install_manifest(home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broad_paths_are_refused() {
        for p in [
            r"C:\",
            r"C:\Users",
            r"C:\Users\",
            r"relative\x",
            r"C:\a\..\b",
        ] {
            assert!(checked(Path::new(p)).is_err(), "{p}");
        }
        if let Some(up) = std::env::var_os("USERPROFILE") {
            assert!(checked(Path::new(&up)).is_err());
            assert!(checked(&PathBuf::from(&up).join(".rustup")).is_ok());
        }
        assert!(checked(Path::new(r"C:\Python312")).is_ok());
        assert!(checked(Path::new("C:\\a\tb")).is_err());
    }

    #[test]
    fn manifest_round_trips_and_sids_derive() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
        let m = dir.path().join("x.acl");
        assert!(read_manifest(&m).expect("missing is empty").is_empty());
        let mut e = [Scope::Tree, Scope::Here, Scope::Protect]
            .map(|scope| Entry::new(scope, "S-1-15-3-1", r"C:\w s\x".into()));
        e[2].saved = "D:PAI(A;OICI;FA;;;SY)".into();
        write_manifest(&m, &e).expect("write");
        assert_eq!(read_manifest(&m).expect("read"), e);
        write_manifest(&m, &[]).expect("empty removes");
        assert!(!m.exists());

        let cap = capability_sid(TOOLCHAIN_CAPABILITY)
            .expect("cap")
            .string()
            .expect("s");
        assert!(cap.starts_with("S-1-15-3-1024-"), "{cap}");
        let c = container_sid("log10.cell.unit").expect("sid");
        assert!(c.string().expect("s").starts_with("S-1-15-2-"));
        assert_eq!(Sid::parse(&c.string().expect("s")).expect("parse"), c);
    }
}
