//! Host-side helpers for the socket transport to a cell: who is on the other end of a pipe or
//! socket, and a listener only the current user can reach.
#![allow(
    unsafe_code,
    reason = "Win32 and libc calls with no safe std or tokio equivalent; each block has a SAFETY note"
)]

/// The process at the other end of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerInfo {
    pub pid: u32,
    /// The peer runs as the same user as this process.
    pub same_user: bool,
}

#[cfg(windows)]
pub(crate) use win::token_user;
#[cfg(windows)]
pub use win::{peer_process, pipe_server, pipe_server_with_descriptor};

#[cfg(unix)]
pub use unix::{peer_process, unix_listener};

#[cfg(windows)]
mod win {
    use super::PeerInfo;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HLOCAL, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// A handle closed on drop.
    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful Open* call and is closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The `TOKEN_USER` of `process`'s token, in an 8-byte aligned buffer.
    pub(crate) fn token_user(process: HANDLE) -> io::Result<Vec<u64>> {
        let mut tok: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is a live process handle; `tok` is a valid out-pointer.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut tok) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let tok = Owned(tok);
        let mut need = 0u32;
        // SAFETY: a null buffer of length 0 asks only for the required size.
        unsafe { GetTokenInformation(tok.0, TokenUser, std::ptr::null_mut(), 0, &raw mut need) };
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        // SAFETY: `buf` has at least `need` bytes and is aligned for TOKEN_USER.
        let ok = unsafe {
            GetTokenInformation(
                tok.0,
                TokenUser,
                buf.as_mut_ptr().cast(),
                need,
                &raw mut need,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    /// The pid and user of the client of a named pipe server end.
    pub fn peer_process(pipe: &impl AsRawHandle) -> io::Result<PeerInfo> {
        let mut pid = 0u32;
        // SAFETY: the handle is live for the borrow; `pid` is a valid out-pointer.
        if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: plain open by pid; null means failure, checked below.
        let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if p.is_null() {
            let e = io::Error::last_os_error();
            // A process we may not even query is not ours.
            return if e.raw_os_error() == i32::try_from(ERROR_ACCESS_DENIED).ok() {
                Ok(PeerInfo {
                    pid,
                    same_user: false,
                })
            } else {
                Err(e)
            };
        }
        let p = Owned(p);
        let theirs = token_user(p.0)?;
        // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
        let ours = token_user(unsafe { GetCurrentProcess() })?;
        let sid = |b: &[u64]| {
            // SAFETY: the buffer was filled by GetTokenInformation(TokenUser) and is aligned.
            unsafe { (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        };
        // SAFETY: both SIDs point into live, initialised buffers.
        let same_user = unsafe { EqualSid(sid(&theirs), sid(&ours)) } != 0;
        Ok(PeerInfo { pid, same_user })
    }

    /// A named pipe server end whose security descriptor is the SDDL string `sddl`, built elsewhere
    /// (this does no DACL work itself). `first` makes it the first instance of `name` (fails if one
    /// exists, so nobody can squat the name); remote clients are refused.
    pub fn pipe_server(name: &str, sddl: &str, first: bool) -> io::Result<NamedPipeServer> {
        let w: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut sd: *mut c_void = std::ptr::null_mut();
        // SAFETY: `w` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                1, // SDDL_REVISION_1
                &raw mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `sd` is a valid self-relative descriptor, alive until the LocalFree below.
        let r = unsafe { pipe_server_with_descriptor(name, sd, first) };
        // SAFETY: `sd` was allocated by the conversion above and is not used again.
        unsafe { LocalFree(sd as HLOCAL) };
        r
    }

    /// Like [`pipe_server`] with a security descriptor already built by the caller.
    ///
    /// # Safety
    /// `descriptor` must point to a valid `SECURITY_DESCRIPTOR` that outlives this call.
    pub unsafe fn pipe_server_with_descriptor(
        name: &str,
        descriptor: *mut c_void,
        first: bool,
    ) -> io::Result<NamedPipeServer> {
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let mut o = ServerOptions::new();
        o.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: `sa` is a valid SECURITY_ATTRIBUTES for the duration of the call, and the caller
        // guarantees the descriptor it points to.
        unsafe { o.create_with_security_attributes_raw(name, (&raw mut sa).cast()) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tokio::net::windows::named_pipe::ClientOptions;

        #[tokio::test]
        async fn peer_of_a_pipe_is_this_process_and_user() {
            let name = format!(r"\\.\pipe\log10-ipc-test-{}", std::process::id());
            // Owner and SYSTEM only: an SDDL produced elsewhere, passed through unchanged.
            let server = pipe_server(&name, "D:P(A;;GA;;;OW)(A;;GA;;;SY)", true).expect("server");
            let client = ClientOptions::new().open(&name).expect("client");
            server.connect().await.expect("connect");
            let p = peer_process(&server).expect("peer");
            assert_eq!(p.pid, std::process::id());
            assert!(p.same_user);
            // A second "first" instance of the same name is refused.
            assert!(pipe_server(&name, "D:P(A;;GA;;;OW)", true).is_err());
            // A malformed SDDL is an error, not a default-open pipe.
            assert!(pipe_server(&format!("{name}-2"), "not sddl", true).is_err());
            drop(client);
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::PeerInfo;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use tokio::net::{UnixListener, UnixStream};

    /// The pid and user of the peer of a connected unix socket (SO_PEERCRED / getpeereid).
    pub fn peer_process(sock: &UnixStream) -> io::Result<PeerInfo> {
        let c = sock.peer_cred()?;
        let pid = c
            .pid()
            .and_then(|p| u32::try_from(p).ok())
            .ok_or_else(|| io::Error::other("the platform gives no peer pid"))?;
        // SAFETY: geteuid takes no arguments and cannot fail.
        let me = unsafe { libc::geteuid() };
        Ok(PeerInfo {
            pid,
            same_user: c.uid() == me,
        })
    }

    /// Binds a unix socket at `path` that only this user can connect to (mode 0600). The socket
    /// exists with the umask's mode until the chmod, so `path` must lie in a directory that is
    /// not accessible to other users (e.g. mode 0700). A stale socket file at `path` is replaced.
    pub fn unix_listener(path: &Path) -> io::Result<UnixListener> {
        if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
            std::fs::remove_file(path)?;
        }
        let l = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(l)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn peer_of_a_socket_is_this_process_and_user() {
            let (a, _b) = UnixStream::pair().expect("pair");
            let p = peer_process(&a).expect("peer");
            assert_eq!(p.pid, std::process::id());
            assert!(p.same_user);
        }

        #[tokio::test]
        async fn listener_is_private_and_replaces_a_stale_socket() {
            let d = crate::testutil::temp();
            let path = d.path().join("s.sock");
            drop(unix_listener(&path).expect("first"));
            let l = unix_listener(&path).expect("again");
            let mode = std::fs::metadata(&path).expect("m").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let c = tokio::spawn({
                let path = path.clone();
                async move { UnixStream::connect(path).await }
            });
            let (s, _) = l.accept().await.expect("accept");
            assert!(peer_process(&s).expect("peer").same_user);
            c.await.expect("join").expect("connect");
        }
    }
}
