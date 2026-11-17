//! Linux cell launch (design §3.2). The plan, env and syscall table are pure
//! (`crate::plan`, `crate::seccomp`); this module only executes them.
//!
//! Process tree: host → H (`helper_main`, a fresh exec of `CellSpec::helper`)
//! → I (PID 1 of the new PID namespace) → payload (`CellSpec::argv`).
//! - H checks it is single-threaded, records the host namespace inodes,
//!   `unshare`s user, mount, PID, net, IPC and UTS, maps its uid/gid 1:1 and forks I.
//!   H only relays I's exit status; if H dies, I gets SIGKILL and the PID namespace ends.
//! - I checks PID 1 and that every namespace inode differs from the host's,
//!   builds the root in a tmpfs, `pivot_root`s, brings up loopback, applies
//!   Landlock, drops capabilities, applies the seccomp filters to all threads,
//!   reports to the host, starts the proxy forwarder and the payload, and reaps.
//! - Any failure before the report fails the launch: nothing ever runs on the host.
//!
//! Proxy contract (W9b): the host's egress proxy listens on the Unix socket
//! `CellSpec::proxy`; the cell sees it at `plan::PROXY_SOCKET` and forwards
//! `127.0.0.1:PROXY_PORT` to it; `HTTP(S)_PROXY` point there. The socket is the
//! cell's only way out of its empty network namespace.

#![allow(
    unsafe_code,
    reason = "fork, unshare, fd ownership and mount_setattr have no safe wrapper; each block states its invariant"
)]

use crate::plan::{self, CellReport, CellSpec, Landlock, Op};
use crate::seccomp::{self, Arch, Cond};
use rustix::mount::{MountFlags, MountPropagationFlags, UnmountFlags};
use std::ffi::{CString, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

const NAMESPACES: [&str; 6] = ["user", "mnt", "pid", "net", "ipc", "uts"];

fn err(context: &str, e: impl std::fmt::Display) -> String {
    format!("{context}: {e}")
}

// ------------------------------------------------------------------ host side

/// Device and inode of `workspace/.git`, without following a link.
pub fn git_id(workspace: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(workspace.join(".git"))
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// Call after the cell (the child `enter` returned) has exited and before the host runs git:
/// errors if `.git` is no longer the directory recorded at start.
pub fn verify_git(spec: &CellSpec, report: &CellReport) -> Result<(), String> {
    plan::git_unchanged(report.git, git_id(&spec.workspace))
}

/// Starts a cell and waits for its PID 1 to report. The returned child is H:
/// its exit status is the payload's, and killing it ends the whole cell.
/// The report carries `.git`'s identity at start; check it with [`verify_git`] at exit.
pub fn enter(spec: &CellSpec) -> io::Result<(Child, CellReport)> {
    spec.validate().map_err(io::Error::other)?;
    let git = git_id(&spec.workspace);
    let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
    let fd = write.as_raw_fd();
    let mut cmd = Command::new(&spec.helper);
    cmd.arg(plan::HELPER_ARG)
        .arg(fd.to_string())
        .args(spec.to_args())
        .env_clear()
        .envs(plan::cell_env(
            std::env::vars_os(),
            &spec.env_allow,
            spec.proxy.is_some(),
        ));
    // SAFETY: the closure runs in the child between fork and exec and only
    // calls fcntl(2), which is async-signal-safe; `fd` stays open in the parent until spawn returns.
    unsafe {
        cmd.pre_exec(move || {
            let fd = std::os::fd::BorrowedFd::borrow_raw(fd);
            rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty())?;
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    drop(write);
    let mut text = String::new();
    File::from(read).read_to_string(&mut text)?;
    match CellReport::decode(&text) {
        Ok(report) => Ok((child, CellReport { git, ..report })),
        Err(e) => {
            child.kill().ok();
            child.wait().ok();
            Err(io::Error::other(format!("cell refused to start: {e}")))
        }
    }
}

// ------------------------------------------------------------------ helper side

/// Entry of the helper process; `args` are the arguments after `plan::HELPER_ARG`.
/// Call it before any thread starts; the caller exits with the returned code.
pub fn helper_main(args: &[OsString]) -> i32 {
    let Some((fd, rest)) = args.split_first() else {
        return 2;
    };
    let Some(fd) = fd
        .to_str()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|fd| *fd > 2)
    else {
        return 2;
    };
    // SAFETY: the host passed the number of the pipe write end it opened for
    // this process alone (`enter`); nothing else in this fresh process owns it.
    let report = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    if rustix::io::fcntl_setfd(&report, rustix::io::FdFlags::CLOEXEC).is_err() {
        return 2;
    }
    // Taken (and so closed) by whoever sends the report; the host reads to EOF.
    let mut report = Some(report);
    match run(rest, &mut report) {
        Ok(Role::Helper(pid, alive)) => {
            drop(report);
            let code = wait_for(pid);
            drop(alive);
            code
        }
        Ok(Role::Init(code)) => code,
        Err(e) => {
            if let Some(mut f) = report {
                f.write_all(format!("err {e}\n").as_bytes()).ok();
            }
            1
        }
    }
}

enum Role {
    /// H: the pid of I and the write end of the liveness pipe I watches.
    Helper(rustix::process::Pid, OwnedFd),
    /// I: the payload's exit code.
    Init(i32),
}

fn run(args: &[OsString], report: &mut Option<File>) -> Result<Role, String> {
    let spec = CellSpec::from_args(args)?;
    if std::fs::read_dir("/proc/self/task")
        .map_err(|e| err("/proc/self/task", e))?
        .count()
        != 1
    {
        return Err("the cell helper must start before any thread".into());
    }
    let host_ns = namespaces()?;
    let (uid, gid) = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    use rustix::thread::UnshareFlags as U;
    // SAFETY: single-threaded (checked above), and FILES is not unshared, so no
    // other thread can observe a split file table.
    unsafe {
        rustix::thread::unshare_unsafe(
            U::NEWUSER | U::NEWNS | U::NEWPID | U::NEWNET | U::NEWIPC | U::NEWUTS,
        )
    }
    .map_err(|e| err("unshare (user namespaces unavailable?)", e))?;
    for (file, text) in [
        ("/proc/self/setgroups", "deny".to_owned()),
        ("/proc/self/uid_map", format!("{uid} {uid} 1")),
        ("/proc/self/gid_map", format!("{gid} {gid} 1")),
    ] {
        std::fs::write(file, text).map_err(|e| err(file, e))?;
    }
    let (alive_r, alive_w) =
        rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(|e| err("pipe", e))?;
    // SAFETY: the process is single-threaded (checked above), so the child's
    // copy of the address space holds no lock taken by another thread.
    match unsafe { libc::fork() } {
        -1 => Err(err("fork", io::Error::last_os_error())),
        0 => {
            drop(alive_w);
            init(&spec, &host_ns, report, alive_r).map(Role::Init)
        }
        pid => {
            drop(alive_r);
            let pid = rustix::process::Pid::from_raw(pid).ok_or("fork returned a bad pid")?;
            Ok(Role::Helper(pid, alive_w))
        }
    }
}

fn namespaces() -> Result<Vec<u64>, String> {
    NAMESPACES
        .iter()
        .map(|n| {
            let p = format!("/proc/self/ns/{n}");
            std::fs::metadata(&p)
                .map(|m| m.ino())
                .map_err(|e| err(&p, e))
        })
        .collect()
}

fn wait_for(pid: rustix::process::Pid) -> i32 {
    loop {
        match rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty()) {
            Ok(Some((_, s))) => return plan::exit_code(s.exit_status(), s.terminating_signal()),
            Err(rustix::io::Errno::INTR) => {}
            Ok(None) | Err(_) => return 1,
        }
    }
}

/// I: PID 1 of the cell.
fn init(
    spec: &CellSpec,
    host_ns: &[u64],
    report: &mut Option<File>,
    alive: OwnedFd,
) -> Result<i32, String> {
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
        .map_err(|e| err("PR_SET_PDEATHSIG", e))?;
    // H may have died before the line above: its end of `alive` is then closed.
    let mut fds = [rustix::event::PollFd::new(
        &alive,
        rustix::event::PollFlags::IN,
    )];
    let now = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if rustix::event::poll(&mut fds, Some(&now)).is_ok_and(|n| n > 0) {
        // shortcut: H never writes, so readiness can only mean hang-up.
        return Err("the cell helper died".into());
    }
    drop(alive);
    if rustix::process::getpid().as_raw_nonzero().get() != 1 {
        return Err("cell init is not PID 1".into());
    }
    for ((name, before), after) in NAMESPACES.iter().zip(host_ns).zip(namespaces()?) {
        if *before == after {
            return Err(format!("the cell did not enter a new {name} namespace"));
        }
    }
    let plan = plan::plan(spec, plan::host_kind)?;
    let proc = build_root(spec, &plan.mounts)?;
    rustix::process::chdir(&spec.root).map_err(|e| err("chdir root", e))?;
    rustix::process::pivot_root(".", ".").map_err(|e| err("pivot_root", e))?;
    rustix::mount::unmount(".", UnmountFlags::DETACH).map_err(|e| err("detach old root", e))?;
    rustix::process::chdir("/").map_err(|e| err("chdir /", e))?;
    for (at, to) in &plan.links {
        std::os::unix::fs::symlink(to, at).map_err(|e| err(&at.display().to_string(), e))?;
    }
    let base = mount_attr::RDONLY | mount_attr::NOSUID;
    setattr(Path::new("/dev"), base | mount_attr::NOEXEC, false)?;
    setattr(Path::new("/"), base | mount_attr::NODEV, false)?;
    loopback_up()?;
    let landlock = landlock(&spec.workspace)?;
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|e| err("PR_SET_DUMPABLE", e))?;
    drop_privileges()?;
    for f in filters()? {
        seccompiler::apply_filter_all_threads(&f).map_err(|e| err("seccomp", e))?;
    }
    if spec.proxy.is_some() {
        start_forwarder()?;
    }
    let (program, args) = spec.argv.split_first().ok_or("empty argv")?;
    let child = Command::new(program)
        .args(args)
        .current_dir(&spec.workspace)
        .spawn()
        .map_err(|e| err("payload", e))?;
    // "ok" means the payload is running inside every layer reported.
    let ok = CellReport {
        landlock,
        proc,
        unprotected: plan.unprotected,
        git: None,
    };
    if let Some(mut f) = report.take() {
        f.write_all(ok.encode().as_bytes())
            .map_err(|e| err("report", e))?;
    }
    reap(child.id())
}

/// Reaps every orphan of the namespace until the payload exits.
fn reap(payload: u32) -> Result<i32, String> {
    loop {
        match rustix::process::wait(rustix::process::WaitOptions::empty()) {
            Ok(Some((pid, s))) if pid.as_raw_nonzero().get().unsigned_abs() == payload => {
                return Ok(plan::exit_code(s.exit_status(), s.terminating_signal()));
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(err("wait", e)),
        }
    }
}

/// Executes the mounts of the plan under `spec.root`; returns whether `/proc` mounted.
fn build_root(spec: &CellSpec, mounts: &[Op]) -> Result<bool, String> {
    rustix::mount::mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )
    .map_err(|e| err("make mounts private", e))?;
    let mut proc = false;
    for op in mounts {
        match op {
            Op::Tmpfs { at, options } => {
                let at = target(&spec.root, at, true)?;
                let data = CString::new(*options).map_err(|e| err("tmpfs options", e))?;
                rustix::mount::mount(
                    "tmpfs",
                    &at,
                    "tmpfs",
                    MountFlags::NOSUID | MountFlags::NODEV,
                    Some(data.as_c_str()),
                )
                .map_err(|e| err(&format!("tmpfs {}", at.display()), e))?;
            }
            Op::Bind {
                src,
                at,
                dir,
                recursive,
                read_only,
            } => {
                if at == Path::new(plan::PROXY_SOCKET)
                    && !std::fs::metadata(src).is_ok_and(|m| m.file_type().is_socket())
                {
                    return Err(format!("{} is not a socket", src.display()));
                }
                let at = target(&spec.root, at, *dir)?;
                let r = if *recursive {
                    rustix::mount::mount_bind_recursive(src, &at)
                } else {
                    rustix::mount::mount_bind(src, &at)
                };
                r.map_err(|e| err(&format!("bind {}", src.display()), e))?;
                // Devices keep their source flags; everything read-only also loses suid and devices.
                if *read_only {
                    setattr(
                        &at,
                        mount_attr::RDONLY | mount_attr::NOSUID | mount_attr::NODEV,
                        *recursive,
                    )?;
                } else if *dir {
                    setattr(&at, mount_attr::NOSUID | mount_attr::NODEV, false)?;
                }
            }
            Op::Proc { at } => {
                let at = target(&spec.root, at, true)?;
                let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
                // Never fall back to the host's /proc: it shows host processes.
                proc = rustix::mount::mount("proc", &at, "proc", flags, None).is_ok();
            }
        }
    }
    Ok(proc)
}

/// The mount point of in-cell path `at` under `root`. Every component is
/// created in the cell's own tmpfs or already exists in an earlier bind;
/// links are only made after `pivot_root`, so none is followed here.
fn target(root: &Path, at: &Path, dir: bool) -> Result<PathBuf, String> {
    let path = root.join(at.strip_prefix("/").map_err(|e| err("mount target", e))?);
    let made = if dir {
        std::fs::create_dir_all(&path)
    } else {
        let parent = path.parent().unwrap_or(root);
        std::fs::create_dir_all(parent).and_then(|()| match std::fs::symlink_metadata(&path) {
            Ok(_) => Ok(()),
            Err(_) => File::create_new(&path).map(drop),
        })
    };
    made.map_err(|e| err(&format!("mount point {}", path.display()), e))?;
    Ok(path)
}

mod mount_attr {
    pub const RDONLY: u64 = 0x1;
    pub const NOSUID: u64 = 0x2;
    pub const NODEV: u64 = 0x4;
    pub const NOEXEC: u64 = 0x8;
}

/// `struct mount_attr` of mount_setattr(2).
#[repr(C)]
struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

/// Adds mount attributes, to the whole tree when `recursive` (one atomic call,
/// Linux 5.12+). Flags locked by the parent namespace are only ever added to.
fn setattr(path: &Path, set: u64, recursive: bool) -> Result<(), String> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|e| err("path", e))?;
    let attr = MountAttr {
        attr_set: set,
        attr_clr: 0,
        propagation: 0,
        userns_fd: 0,
    };
    let flags = if recursive { libc::AT_RECURSIVE } else { 0 };
    // SAFETY: `c` is NUL-terminated and `attr` is a valid `struct mount_attr`
    // of the size passed; both outlive the call, which only reads them.
    let r = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            libc::AT_FDCWD,
            c.as_ptr(),
            flags,
            &attr as *const MountAttr,
            std::mem::size_of::<MountAttr>(),
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(err(
            &format!("mount_setattr {} (Linux 5.12+)", path.display()),
            io::Error::last_os_error(),
        ))
    }
}

/// RTM_NEWLINK on ifindex 1 (`lo`, always 1 in a new net namespace) with IFF_UP.
fn loopback_up() -> Result<(), String> {
    use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketType, recv, send, socket};
    let fd =
        socket(AddressFamily::NETLINK, SocketType::RAW, None).map_err(|e| err("netlink", e))?;
    let mut msg = Vec::with_capacity(32);
    msg.extend_from_slice(&32u32.to_ne_bytes()); // nlmsg_len
    msg.extend_from_slice(&16u16.to_ne_bytes()); // RTM_NEWLINK
    msg.extend_from_slice(&(1u16 | 4).to_ne_bytes()); // NLM_F_REQUEST | NLM_F_ACK
    msg.extend_from_slice(&1u32.to_ne_bytes()); // seq
    msg.extend_from_slice(&0u32.to_ne_bytes()); // pid
    msg.extend_from_slice(&[0, 0]); // ifi_family, pad
    msg.extend_from_slice(&0u16.to_ne_bytes()); // ifi_type
    msg.extend_from_slice(&1i32.to_ne_bytes()); // ifi_index
    msg.extend_from_slice(&1u32.to_ne_bytes()); // ifi_flags = IFF_UP
    msg.extend_from_slice(&1u32.to_ne_bytes()); // ifi_change
    send(&fd, &msg, SendFlags::empty()).map_err(|e| err("netlink send", e))?;
    let mut ack = [0u8; 64];
    let (n, _) = recv(&fd, &mut ack, RecvFlags::empty()).map_err(|e| err("netlink recv", e))?;
    // NLMSG_ERROR (2) with error 0 is the ack.
    let kind = ack
        .get(4..6)
        .and_then(|b| b.try_into().ok())
        .map(u16::from_ne_bytes);
    let code = ack
        .get(16..20)
        .and_then(|b| b.try_into().ok())
        .map(i32::from_ne_bytes);
    if n >= 20 && kind == Some(2) && code == Some(0) {
        Ok(())
    } else {
        Err("could not bring up loopback in the cell".into())
    }
}

/// Second layer: reads and execution anywhere in the (already curated) root;
/// writes only in the workspace, `/tmp` and `/dev`. Missing Landlock is reported, not fatal.
fn landlock(workspace: &Path) -> Result<Landlock, String> {
    use landlock::{
        ABI, Access, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope,
        path_beneath_rules,
    };
    let abi = ABI::V5;
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .and_then(|r| r.scope(Scope::from_all(ABI::V6)))
        .and_then(|r| r.create())
        .and_then(|r| r.add_rules(path_beneath_rules(["/"], AccessFs::from_read(abi))))
        .and_then(|r| {
            r.add_rules(path_beneath_rules(
                [workspace, Path::new("/tmp"), Path::new("/dev")],
                AccessFs::from_all(abi),
            ))
        })
        .and_then(|r| r.restrict_self())
        .map_err(|e| err("landlock", e))?;
    Ok(match status.ruleset {
        RulesetStatus::FullyEnforced => Landlock::Full,
        RulesetStatus::PartiallyEnforced => Landlock::Partial,
        RulesetStatus::NotEnforced => Landlock::None,
    })
}

fn drop_privileges() -> Result<(), String> {
    use rustix::thread::{self as t, CapabilitySet, CapabilitySets};
    t::set_no_new_privs(true).map_err(|e| err("no_new_privs", e))?;
    for capability in CapabilitySet::all().iter() {
        if t::capability_is_in_bounding_set(capability).unwrap_or(false) {
            t::remove_capability_from_bounding_set(capability)
                .map_err(|e| err("bounding set", e))?;
        }
    }
    t::clear_ambient_capability_set().map_err(|e| err("ambient caps", e))?;
    let none = CapabilitySet::empty();
    t::set_capabilities(
        None,
        CapabilitySets {
            effective: none,
            permitted: none,
            inheritable: none,
        },
    )
    .map_err(|e| err("capabilities", e))
}

/// The two filters of the target architecture: the default-deny table, then
/// clone3 → ENOSYS (the most recent filter's errno wins for equal actions).
fn filters() -> Result<Vec<seccompiler::BpfProgram>, String> {
    use seccompiler::{
        SeccompAction as A, SeccompCmpArgLen as L, SeccompCmpOp as O, SeccompCondition as C,
        SeccompFilter, SeccompRule as R, TargetArch,
    };
    let (arch, target) = if cfg!(target_arch = "x86_64") {
        (Arch::X86_64, TargetArch::x86_64)
    } else if cfg!(target_arch = "aarch64") {
        (Arch::Aarch64, TargetArch::aarch64)
    } else {
        return Err("no seccomp table for this architecture".into());
    };
    let e = |e: seccompiler::BackendError| err("seccomp", e);
    let c = |arg, op, v| C::new(arg, L::Dword, op, v).map_err(e);
    let r = |conds: Vec<C>| R::new(conds).map_err(e);
    let mut rules = std::collections::BTreeMap::new();
    for (nr, _, cond) in seccomp::allowed(arch) {
        let rule = match cond {
            Cond::None => vec![],
            Cond::Ioctl => vec![r(vec![
                c(1, O::Ne, seccomp::TIOCSTI)?,
                c(1, O::Ne, seccomp::TIOCLINUX)?,
            ])?],
            Cond::Socket => seccomp::SOCKET_FAMILIES
                .iter()
                .map(|f| r(vec![c(0, O::Eq, *f)?]))
                .collect::<Result<_, _>>()?,
            Cond::Socketpair => vec![r(vec![c(0, O::Eq, seccomp::AF_UNIX)?])?],
            Cond::Setsockopt => vec![
                r(vec![c(1, O::Ne, seccomp::SOL_SOCKET)?])?,
                r(vec![c(2, O::Ne, seccomp::SO_REUSEPORT)?])?,
            ],
            Cond::Clone => vec![r(vec![
                C::new(0, L::Qword, O::MaskedEq(seccomp::CLONE_NEW_MASK), 0).map_err(e)?,
            ])?],
            Cond::Prctl => vec![r(seccomp::PRCTL_DENIED
                .iter()
                .map(|v| c(0, O::Ne, *v))
                .collect::<Result<_, _>>()?)?],
        };
        rules.insert(nr, rule);
    }
    let main = SeccompFilter::new(
        rules,
        A::Errno(libc::EPERM.unsigned_abs()),
        A::Allow,
        target,
    )
    .map_err(e)?;
    let clone3 = SeccompFilter::new(
        [(seccomp::CLONE3, vec![])].into_iter().collect(),
        A::Allow,
        A::Errno(libc::ENOSYS.unsigned_abs()),
        target,
    )
    .map_err(e)?;
    [main, clone3]
        .into_iter()
        .map(|f| f.try_into().map_err(e))
        .collect()
}

// Argument constants of the table, checked against the target's headers.
#[allow(
    clippy::unnecessary_cast,
    reason = "the libc types differ by C library (ioctl request: u64 on glibc, i32 on musl)"
)]
const _: () = assert!(
    libc::SOL_SOCKET as u64 == seccomp::SOL_SOCKET
        && libc::SO_REUSEPORT as u64 == seccomp::SO_REUSEPORT
        && libc::AF_UNIX as u64 == seccomp::AF_UNIX
        && libc::AF_INET as u64 == 2
        && libc::AF_INET6 as u64 == 10
        // The ioctl request is u64 on glibc and i32 on musl; both values are small positives.
        && libc::TIOCSTI as u64 == seccomp::TIOCSTI
        && libc::TIOCLINUX as u64 == seccomp::TIOCLINUX
        && libc::PR_SET_PDEATHSIG as u64 == 1
        && libc::PR_SET_DUMPABLE as u64 == 4
        && libc::PR_SET_PTRACER as u64 == 0x5961_6d61
        && (libc::CLONE_NEWNS
            | libc::CLONE_NEWCGROUP
            | libc::CLONE_NEWUTS
            | libc::CLONE_NEWIPC
            | libc::CLONE_NEWUSER
            | libc::CLONE_NEWPID
            | libc::CLONE_NEWNET) as u64
            == seccomp::CLONE_NEW_MASK
        && libc::SYS_clone3 == seccomp::CLONE3
);

/// `127.0.0.1:PROXY_PORT` → `PROXY_SOCKET`, on threads of PID 1 (already
/// under Landlock and seccomp). A refused or failed connection only drops that client.
fn start_forwarder() -> Result<(), String> {
    use std::net::{Shutdown, TcpListener};
    use std::os::unix::net::UnixStream;
    let listener =
        TcpListener::bind(("127.0.0.1", plan::PROXY_PORT)).map_err(|e| err("proxy listener", e))?;
    std::thread::Builder::new()
        .name("proxy-forwarder".into())
        .spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(up) = UnixStream::connect(plan::PROXY_SOCKET) else {
                    continue;
                };
                let (Ok(client2), Ok(up2)) = (client.try_clone(), up.try_clone()) else {
                    continue;
                };
                std::thread::spawn(move || {
                    io::copy(&mut &client, &mut &up).ok();
                    up.shutdown(Shutdown::Write).ok();
                });
                std::thread::spawn(move || {
                    io::copy(&mut &up2, &mut &client2).ok();
                    client2.shutdown(Shutdown::Write).ok();
                });
            }
        })
        .map(drop)
        .map_err(|e| err("forwarder thread", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_compile_for_this_arch() {
        assert_eq!(filters().unwrap().len(), 2);
    }
}
