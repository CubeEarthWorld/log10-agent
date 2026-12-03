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
    GENERIC_ALL, GENERIC_READ, GetLastError, INVALID_HANDLE_VALUE, LocalFree,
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
    ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, AclSizeInformation, AddAce,
    DACL_SECURITY_INFORMATION, DeriveCapabilitySidsFromName, EqualSid, FreeSid, GetAce,
    GetAclInformation, GetLengthSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorSacl, INHERIT_ONLY_ACE, INHERITED_ACE, InitializeAcl,
    InitializeSecurityDescriptor, LABEL_SECURITY_INFORMATION, NO_INHERITANCE,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SE_DACL_AUTO_INHERITED,
    SE_DACL_PROTECTED, SE_SACL_AUTO_INHERITED, SE_SACL_PROTECTED, SECURITY_DESCRIPTOR,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetKernelObjectSecurity, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, SetSecurityDescriptorSacl, TOKEN_USER,
    UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Capability every session container carries; `install` grants it read on the toolchains.
pub const TOOLCHAIN_CAPABILITY: &str = "log10.toolchain";
pub(crate) const RX: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
/// The well-known SID of ALL APPLICATION PACKAGES: every AppContainer carries it.
pub(crate) const ALL_APP_PACKAGES: &str = "S-1-15-2-1";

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
/// `Hide`: the DACL was replaced by `hide`; `Entry::saved` holds the original.
/// `Label`: the integrity label was replaced; `Entry::saved` holds the original label SDDL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Tree,
    /// Like `Tree`, read and execute only: a folder the cell may read but never change.
    Read,
    Here,
    Hide,
    Label,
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

/// Cuts `sid` off `path` entirely: the DACL stops inheriting, keeps every other ACE as an
/// explicit copy and drops all of `sid`'s ACEs. Measured in W10b: a deny ACE does not stop an
/// AppContainer from using a file it inherits Modify on; having no allow ACE does. The
/// original DACL is recorded as SDDL first; `revoke_all` puts it back.
pub(crate) fn hide(m: &Path, path: &Path, sid: &Sid) -> io::Result<()> {
    let sid_s = sid.string()?;
    let done = |e: &Entry| e.scope == Scope::Hide && e.path == path && e.sid == sid_s;
    if read_manifest(m)?.iter().any(done) {
        return Ok(()); // already hidden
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
        scope: Scope::Hide,
        sid: sid_s,
        path: path.into(),
        // SAFETY: `s` is the NUL-terminated string just returned.
        saved: unsafe { from_wide(s) },
    };
    append(m, &entry)?;
    let mut new = without(dacl, sid, true)?;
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

/// A copy of `dacl` without `sid`'s allow/deny ACEs. `explicit`: every remaining ACE is made
/// explicit and `sid`'s inherited ACEs are dropped too (a replaced DACL must not re-inherit).
/// Otherwise only `sid`'s explicit ACEs are dropped; inherited ones stay for the next propagation.
fn without(dacl: *mut ACL, sid: &Sid, explicit: bool) -> io::Result<Vec<u32>> {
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
        if mine && (explicit || !inherited) {
            continue;
        }
        // SAFETY: the ACE is `AceSize` readable bytes.
        let mut copy =
            unsafe { std::slice::from_raw_parts(ace.cast::<u8>(), usize::from(hdr.AceSize)) }
                .to_vec();
        if explicit && let Some(flags) = copy.get_mut(1) {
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
    Ok(buf)
}

/// Removes `sid`'s explicit ACEs (allow and deny) from one object, without a walk.
fn revoke_here(e: &Entry) -> io::Result<()> {
    let sid = Sid::parse(&e.sid)?;
    let p = wide(&e.path);
    let (dacl, sd) = get_dacl(&p)?;
    let mut new = without(dacl, &sid, false)?;
    set_dacl_here(&p, sd.0, new.as_mut_ptr().cast())
}

/// Puts back the DACL `hide` replaced, with its original inheritance setting.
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

/// The object's integrity label as SDDL (`S:(ML;…)`), empty when it carries none.
pub(crate) fn label_sddl(path: &Path) -> io::Result<String> {
    let p = wide(path);
    let mut sd = null_mut();
    // SAFETY: `p` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor freed by the guard.
    win32(unsafe {
        GetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    })?;
    let sd = Local(sd);
    let mut s = null_mut();
    // SAFETY: `sd.0` is the valid descriptor just returned; `s` receives a LocalAlloc'd string.
    check(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.0,
            SDDL_REVISION_1,
            LABEL_SECURITY_INFORMATION,
            &mut s,
            null_mut(),
        )
    })?;
    let _s = Local(s.cast());
    // SAFETY: `s` is the NUL-terminated string just returned.
    Ok(unsafe { from_wide(s) })
}

/// True when `sddl` holds a Medium-or-higher label that inherits into children.
fn medium_inherits(sddl: &str) -> bool {
    sddl.split("(ML;").skip(1).any(|ace| {
        let flags = ace.split(';').next().unwrap_or_default();
        let level = ace.split(';').nth(4).unwrap_or_default();
        let inherits = flags.contains("OI") || flags.contains("CI");
        inherits && matches!(level.trim_end_matches(')'), "ME" | "HI" | "SI")
    })
}

/// True when `folder` needs a Low label for the cell to create files in it: an ancestor
/// carries an inherited Medium+ label, or the folder's own label is above Low (design §3.4).
pub(crate) fn needs_low_label(folder: &Path) -> io::Result<bool> {
    let own = label_sddl(folder)?;
    if own.contains(";;;LW)") {
        return Ok(false); // already Low
    }
    if own.contains("(ML;") {
        return Ok(true);
    }
    for a in folder.ancestors().skip(1) {
        if medium_inherits(&label_sddl(a)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Records the current label, then sets `sddl` (empty removes it), propagating to the subtree
/// so existing files become writable by the Low cell. `revoke_all` puts the original back.
pub(crate) fn set_label(m: &Path, folder: &Path, sid: &str, sddl: &str) -> io::Result<()> {
    // Idempotent by scope+path: a second call must not record the new label as the original.
    let listed = read_manifest(m)?
        .iter()
        .any(|e| e.scope == Scope::Label && e.path == folder && e.sid == sid);
    if !listed {
        append(
            m,
            &Entry {
                scope: Scope::Label,
                sid: sid.into(),
                path: folder.into(),
                saved: label_sddl(folder)?,
            },
        )?;
    }
    apply_label(folder, sddl)
}

/// Writes the label SDDL (empty: a null SACL, which removes the label and propagates the
/// removal to the subtree's inherited label ACEs).
fn apply_label(folder: &Path, sddl: &str) -> io::Result<()> {
    let p = wide(folder);
    let mut sacl = null_mut();
    let _sd = if sddl.is_empty() {
        None // a null SACL removes the label
    } else {
        let w = wide(sddl);
        let mut sd = null_mut();
        // SAFETY: `w` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        })?;
        let sd = Local(sd);
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: `sd` is valid; the out-pointers are valid; `sacl` points into `sd`.
        check(unsafe { GetSecurityDescriptorSacl(sd.0, &mut present, &mut sacl, &mut defaulted) })?;
        Some(sd)
    };
    // SAFETY: `p` NUL-terminated; `sacl` is null or valid while `_sd` lives.
    win32(unsafe {
        SetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            sacl,
        )
    })
}

/// Puts back the label `set_label` replaced. A null SACL removes the label and propagates
/// the removal to the subtree, but leaves the protected/auto-inherited control bits behind;
/// those are reset per object (no privilege needed for label-only changes). Objects that
/// carry a label of their own are left alone.
fn restore_label(e: &Entry) -> io::Result<()> {
    apply_label(&e.path, "")?;
    if !e.saved.is_empty() {
        apply_label(&e.path, &e.saved)?;
    }
    reset_label_bits(&e.path)
}

/// Depth-first walk over real objects (links never followed), `f` applied to each.
fn walk(dir: &Path, f: &mut impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    f(dir)?;
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        let md = fs::symlink_metadata(&p)?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            walk(&p, f)?;
        } else {
            f(&p)?;
        }
    }
    Ok(())
}

/// Clears the SACL control bits on every unlabeled object of the subtree, so a removed
/// label leaves exactly the original state (an empty SDDL, not `S:AI…NO_ACCESS_CONTROL`).
fn reset_label_bits(root: &Path) -> io::Result<()> {
    walk(root, &mut |p| {
        if label_sddl(p)?.contains("(ML;") {
            return Ok(()); // a label of its own: not ours to touch
        }
        let w = wide(p);
        // SAFETY: `w` is NUL-terminated; the handle is opened only to read and write the label.
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                READ_CONTROL | WRITE_OWNER,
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
        // SAFETY: an all-zero SECURITY_DESCRIPTOR is valid input to InitializeSecurityDescriptor.
        let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let psd = (&raw mut sd).cast::<c_void>();
        // SAFETY: `psd` is a local absolute SD alive across the calls; a present=FALSE SACL
        // removes it; `h` is our open handle.
        let ok = unsafe {
            InitializeSecurityDescriptor(psd, 1) != 0
                && SetSecurityDescriptorSacl(psd, 0, null_mut(), 0) != 0
                && SetSecurityDescriptorControl(psd, SE_SACL_PROTECTED | SE_SACL_AUTO_INHERITED, 0)
                    != 0
                && SetKernelObjectSecurity(h, LABEL_SECURITY_INFORMATION, psd) != 0
        };
        // SAFETY: plain call, read before CloseHandle can overwrite it.
        let e = unsafe { GetLastError() };
        // SAFETY: `h` is our handle, closed once.
        unsafe { CloseHandle(h) };
        if ok { Ok(()) } else { win32(e) }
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

/// Adds (`GRANT_ACCESS`/`DENY_ACCESS`) or removes (`REVOKE_ACCESS`: every explicit ACE of `sid`)
/// an ACE. `tree`: inheritable and propagated to the subtree; otherwise this object only.
pub(crate) fn set_ace(
    path: &Path,
    sid: &Sid,
    mask: u32,
    mode: ACCESS_MODE,
    tree: bool,
) -> io::Result<()> {
    let p = wide(path);
    let (dacl, sd) = get_dacl(&p)?;
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: match tree {
            false => NO_INHERITANCE,
            true => SUB_CONTAINERS_AND_OBJECTS_INHERIT,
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
    match tree {
        false => set_dacl_here(&p, sd.0, new),
        // SAFETY: `p` NUL-terminated; `new` is a valid ACL from SetEntriesInAclW.
        true => win32(unsafe {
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

/// One manifest line: `tree|here|hide=<DACL SDDL>|label=<label SDDL> <TAB> SID <TAB> path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub scope: Scope,
    pub sid: String,
    pub path: PathBuf,
    /// The replaced DACL (`Hide`) or label (`Label`), else empty.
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
            Scope::Read => "read".into(),
            Scope::Here => "here".into(),
            Scope::Hide => format!("hide={}", self.saved),
            Scope::Label => format!("label={}", self.saved),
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
                Some("read") => (Scope::Read, ""),
                Some("here") => (Scope::Here, ""),
                Some(k) => match k.strip_prefix("hide=") {
                    Some(s) => (Scope::Hide, s),
                    None => match k.strip_prefix("label=") {
                        Some(s) => (Scope::Label, s),
                        None => {
                            return Err(io::Error::other(format!("bad manifest line: {l}")));
                        }
                    },
                },
                None => return Err(io::Error::other(format!("bad manifest line: {l}"))),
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
    set_ace(
        &e.path,
        sid,
        mask,
        mode,
        matches!(e.scope, Scope::Tree | Scope::Read),
    )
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

/// The inverse of one recorded entry. A gone object counts as removed.
fn undo(e: &Entry) -> io::Result<()> {
    let r = match e.scope {
        Scope::Hide => restore(e),
        Scope::Label => restore_label(e),
        Scope::Here => revoke_here(e),
        // Tree entries only ever hold allow ACEs (workspace M, toolchain and read-only RX).
        Scope::Tree | Scope::Read => {
            Sid::parse(&e.sid).and_then(|sid| set_ace(&e.path, &sid, 0, REVOKE_ACCESS, true))
        }
    };
    match r {
        Err(err)
            if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]
                .iter()
                .any(|&c| err.raw_os_error() == Some(c as i32)) =>
        {
            Ok(())
        }
        r => r,
    }
}

/// Removes one recorded entry and its line. Used when a hidden file stops being a secret.
pub(crate) fn revoke_entry(m: &Path, e: &Entry) -> io::Result<()> {
    undo(e)?;
    let rest: Vec<Entry> = read_manifest(m)?.into_iter().filter(|x| x != e).collect();
    write_manifest(m, &rest)
}

/// Removes every ACE the manifest lists (newest first). Lines that fail stay in the manifest.
pub(crate) fn revoke_all(m: &Path) -> io::Result<()> {
    let mut left = Vec::new();
    let mut errors = Vec::new();
    for e in read_manifest(m)?.into_iter().rev() {
        if let Err(err) = undo(&e) {
            errors.push(format!("{}: {err}", e.path.display()));
            left.insert(0, e);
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

/// Whether `path`'s DACL (inherited ACEs included) has an allow ACE for `sid` that applies to
/// the object itself and includes read. Reads only; deny ACEs are not weighed.
pub(crate) fn allows_read(path: &Path, sid: &Sid) -> io::Result<bool> {
    let (dacl, _sd) = get_dacl(&wide(path))?;
    let mut info = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    // SAFETY: `dacl` is valid while `_sd` lives; `info` is the struct AclSizeInformation expects.
    check(unsafe {
        GetAclInformation(
            dacl,
            (&raw mut info).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    })?;
    let read = FILE_READ_DATA | GENERIC_READ | GENERIC_ALL;
    for i in 0..info.AceCount {
        let mut ace = null_mut();
        // SAFETY: `i < AceCount`; `ace` receives a pointer into `dacl`.
        check(unsafe { GetAce(dacl, i, &mut ace) })?;
        // SAFETY: GetAce returned a valid ACE, which starts with an ACE_HEADER.
        let hdr = unsafe { *ace.cast::<ACE_HEADER>() };
        // ACCESS_ALLOWED_ACE_TYPE = 0; an inherit-only ACE does not apply to the object itself.
        if hdr.AceType != 0 || u32::from(hdr.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        // SAFETY: an allowed ACE holds its mask after the 4-byte header and its SID after the mask.
        let (mask, same) = unsafe {
            (
                ace.cast::<u8>().add(4).cast::<u32>().read_unaligned(),
                EqualSid(ace.cast::<u8>().add(8).cast(), sid.ptr()) != 0,
            )
        };
        if same && mask & read != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the current user owns `path` (an installer running as admin leaves Administrators,
/// SYSTEM or TrustedInstaller as owner instead).
pub(crate) fn owned_by_me(path: &Path) -> io::Result<bool> {
    let p = wide(path);
    let (mut owner, mut sd) = (null_mut(), null_mut());
    // SAFETY: `p` is NUL-terminated; out-pointers are valid; `sd` owns `owner` and is freed by the guard.
    win32(unsafe {
        GetNamedSecurityInfoW(
            p.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    })?;
    let _sd = Local(sd);
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
    let me = crate::ipc::token_user(unsafe { GetCurrentProcess() })?;
    // SAFETY: `me` was filled by GetTokenInformation(TokenUser) and is aligned; `owner` points
    // into `sd`, alive until the end of this function.
    Ok(unsafe { EqualSid((*me.as_ptr().cast::<TOKEN_USER>()).User.Sid, owner) } != 0)
}

pub(crate) fn install_manifest(home: &Path) -> PathBuf {
    home.join("cell").join("install.acl")
}

/// The per-folder capability name: FNV-1a 64 of the lower-cased path (case-insensitive, as
/// Windows treats paths). One capability per folder, so a session in A cannot read B.
pub fn folder_capability(folder: &Path) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in folder.to_string_lossy().to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("log10.folder.{h:016x}")
}

/// The trust record of one folder: every ACE and label `trust` added, under `<home>\cell\trust`.
pub(crate) fn trust_manifest(home: &Path, folder: &Path) -> PathBuf {
    let name = folder_capability(folder);
    let hash = name.rsplit('.').next().unwrap_or_default();
    home.join("cell").join("trust").join(format!("{hash}.acl"))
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

/// The directories `install` granted, from its record (for `doctor`).
pub fn installed(home: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = read_manifest(&install_manifest(home))?
        .into_iter()
        .map(|e| e.path)
        .collect();
    v.sort();
    v.dedup();
    Ok(v)
}

/// Removes exactly the ACEs `install` recorded, and the toolchain copies (log10's own data).
pub fn uninstall(home: &Path) -> io::Result<()> {
    revoke_all(&install_manifest(home))?;
    match fs::remove_dir_all(super::toolchain::copies_root(home)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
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
        let mut e = [
            Scope::Tree,
            Scope::Read,
            Scope::Here,
            Scope::Hide,
            Scope::Label,
        ]
        .map(|scope| Entry::new(scope, "S-1-15-3-1", r"C:\w s\x".into()));
        e[3].saved = "D:PAI(A;OICI;FA;;;SY)".into();
        e[4].saved = "S:(ML;OICI;NW;;;ME)".into();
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

    #[test]
    fn folder_capability_is_stable_and_case_insensitive() {
        let a = folder_capability(Path::new(r"C:\X\ws"));
        assert_eq!(a, folder_capability(Path::new(r"c:\x\WS")));
        assert_ne!(a, folder_capability(Path::new(r"C:\X\ws2")));
        assert!(a.starts_with("log10.folder."));
        let sid = capability_sid(&a).expect("cap").string().expect("s");
        assert!(sid.starts_with("S-1-15-3-1024-"), "{sid}");
    }

    #[test]
    fn medium_label_detection() {
        assert!(medium_inherits("S:(ML;OICI;NW;;;ME)"));
        assert!(medium_inherits("S:(ML;CI;NW;;;HI)"));
        assert!(medium_inherits("S:(ML;OICI;NW;;;SI)"));
        assert!(!medium_inherits("S:(ML;OICI;NW;;;LW)"));
        assert!(!medium_inherits("S:(ML;;NW;;;ME)")); // not inheritable
        assert!(!medium_inherits("S:"));
        assert!(!medium_inherits(""));
    }
}
