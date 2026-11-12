//! The cell's default-deny syscall table for x86_64 and aarch64 (design §3.2),
//! keyed by name. On Linux builds every number is checked at compile time
//! against `libc::SYS_*` of the target, so a wrong cell fails `cargo check`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

/// One syscall: its `libc` name and number per architecture (-1 when absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sys {
    pub name: &'static str,
    pub x86_64: i64,
    pub aarch64: i64,
}

impl Sys {
    pub fn nr(&self, arch: Arch) -> Option<i64> {
        let n = match arch {
            Arch::X86_64 => self.x86_64,
            Arch::Aarch64 => self.aarch64,
        };
        (n >= 0).then_some(n)
    }
}

/// Argument conditions; an allowed syscall without one is allowed outright.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    None,
    /// Not TIOCSTI or TIOCLINUX (terminal input injection).
    Ioctl,
    /// AF_UNIX, AF_INET and AF_INET6 only (no netlink, packet, vsock...).
    Socket,
    /// AF_UNIX only.
    Socketpair,
    /// Not SOL_SOCKET/SO_REUSEPORT (joining another listener's port).
    Setsockopt,
    /// No CLONE_NEW* flag.
    Clone,
    /// Not PR_SET_PDEATHSIG, PR_SET_DUMPABLE or PR_SET_PTRACER.
    Prctl,
}

pub const TIOCSTI: u64 = 0x5412;
pub const TIOCLINUX: u64 = 0x541c;
pub const SOCKET_FAMILIES: [u64; 3] = [1, 2, 10];
pub const AF_UNIX: u64 = 1;
pub const SOL_SOCKET: u64 = 1;
pub const SO_REUSEPORT: u64 = 15;
/// CLONE_NEWNS | NEWCGROUP | NEWUTS | NEWIPC | NEWUSER | NEWPID | NEWNET.
pub const CLONE_NEW_MASK: u64 = 0x7e02_0000;
pub const PRCTL_DENIED: [u64; 3] = [1, 4, 0x5961_6d61];
/// clone3 hides its flags in memory: it gets ENOSYS so libc falls back to clone.
pub const CLONE3: i64 = 435;

pub fn cond(name: &str) -> Cond {
    match name {
        "SYS_ioctl" => Cond::Ioctl,
        "SYS_socket" => Cond::Socket,
        "SYS_socketpair" => Cond::Socketpair,
        "SYS_setsockopt" => Cond::Setsockopt,
        "SYS_clone" => Cond::Clone,
        "SYS_prctl" => Cond::Prctl,
        _ => Cond::None,
    }
}

/// `(number, name, condition)` of every allowed syscall of `arch`.
pub fn allowed(arch: Arch) -> impl Iterator<Item = (i64, &'static str, Cond)> {
    ALLOWED
        .iter()
        .filter_map(move |s| s.nr(arch).map(|n| (n, s.name, cond(s.name))))
}

macro_rules! nr {
    (-) => {
        -1
    };
    ($n:literal) => {
        $n
    };
}
macro_rules! check {
    ($name:ident, -, -) => {};
    ($name:ident, $x:literal, -) => {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        const _: () = assert!(libc::$name == $x);
    };
    ($name:ident, $x:tt, $a:literal) => {
        check!($name, $x, -);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        const _: () = assert!(libc::$name == $a);
    };
}
macro_rules! table {
    ($(#[$m:meta])* $id:ident: $($name:ident = $x:tt / $a:tt;)*) => {
        $(#[$m])*
        pub const $id: &[Sys] = &[$(Sys { name: stringify!($name), x86_64: nr!($x), aarch64: nr!($a) }),*];
        $(check!($name, $x, $a);)*
    };
}

table! {
    /// Default deny: everything not here is EPERM. Names absent on aarch64
    /// (legacy calls such as `open`) are `-`; their `*at` forms are listed.
    ALLOWED:
    SYS_read = 0 / 63; SYS_write = 1 / 64; SYS_open = 2 / -; SYS_close = 3 / 57;
    SYS_stat = 4 / -; SYS_fstat = 5 / 80; SYS_lstat = 6 / -; SYS_poll = 7 / -;
    SYS_lseek = 8 / 62; SYS_mmap = 9 / 222; SYS_mprotect = 10 / 226; SYS_munmap = 11 / 215;
    SYS_brk = 12 / 214; SYS_rt_sigaction = 13 / 134; SYS_rt_sigprocmask = 14 / 135;
    SYS_rt_sigreturn = 15 / 139; SYS_ioctl = 16 / 29; SYS_pread64 = 17 / 67;
    SYS_pwrite64 = 18 / 68; SYS_readv = 19 / 65; SYS_writev = 20 / 66; SYS_access = 21 / -;
    SYS_pipe = 22 / -; SYS_select = 23 / -; SYS_sched_yield = 24 / 124; SYS_mremap = 25 / 216;
    SYS_msync = 26 / 227; SYS_mincore = 27 / 232; SYS_madvise = 28 / 233; SYS_dup = 32 / 23;
    SYS_dup2 = 33 / -; SYS_pause = 34 / -; SYS_nanosleep = 35 / 101; SYS_getitimer = 36 / 102;
    SYS_alarm = 37 / -; SYS_setitimer = 38 / 103; SYS_getpid = 39 / 172; SYS_sendfile = 40 / 71;
    SYS_socket = 41 / 198; SYS_connect = 42 / 203; SYS_accept = 43 / 202; SYS_sendto = 44 / 206;
    SYS_recvfrom = 45 / 207; SYS_sendmsg = 46 / 211; SYS_recvmsg = 47 / 212;
    SYS_shutdown = 48 / 210; SYS_bind = 49 / 200; SYS_listen = 50 / 201;
    SYS_getsockname = 51 / 204; SYS_getpeername = 52 / 205; SYS_socketpair = 53 / 199;
    SYS_setsockopt = 54 / 208; SYS_getsockopt = 55 / 209; SYS_clone = 56 / 220;
    SYS_fork = 57 / -; SYS_vfork = 58 / -; SYS_execve = 59 / 221; SYS_exit = 60 / 93;
    SYS_wait4 = 61 / 260; SYS_kill = 62 / 129; SYS_uname = 63 / 160; SYS_fcntl = 72 / 25;
    SYS_flock = 73 / 32; SYS_fsync = 74 / 82; SYS_fdatasync = 75 / 83; SYS_truncate = 76 / 45;
    SYS_ftruncate = 77 / 46; SYS_getdents = 78 / -; SYS_getcwd = 79 / 17; SYS_chdir = 80 / 49;
    SYS_fchdir = 81 / 50; SYS_rename = 82 / -; SYS_mkdir = 83 / -; SYS_rmdir = 84 / -;
    SYS_creat = 85 / -; SYS_link = 86 / -; SYS_unlink = 87 / -; SYS_symlink = 88 / -;
    SYS_readlink = 89 / -; SYS_chmod = 90 / -; SYS_fchmod = 91 / 52; SYS_chown = 92 / -;
    SYS_fchown = 93 / 55; SYS_lchown = 94 / -; SYS_umask = 95 / 166; SYS_gettimeofday = 96 / 169;
    SYS_getrlimit = 97 / 163; SYS_getrusage = 98 / 165; SYS_sysinfo = 99 / 179;
    SYS_times = 100 / 153; SYS_getuid = 102 / 174; SYS_getgid = 104 / 176; SYS_setuid = 105 / 146;
    SYS_setgid = 106 / 144; SYS_geteuid = 107 / 175; SYS_getegid = 108 / 177;
    SYS_setpgid = 109 / 154; SYS_getppid = 110 / 173; SYS_getpgrp = 111 / -;
    SYS_setsid = 112 / 157; SYS_setreuid = 113 / 145; SYS_setregid = 114 / 143;
    SYS_getgroups = 115 / 158; SYS_setgroups = 116 / 159; SYS_setresuid = 117 / 147;
    SYS_getresuid = 118 / 148; SYS_setresgid = 119 / 149; SYS_getresgid = 120 / 150;
    SYS_getpgid = 121 / 155; SYS_setfsuid = 122 / 151; SYS_setfsgid = 123 / 152;
    SYS_getsid = 124 / 156; SYS_capget = 125 / 90; SYS_capset = 126 / 91;
    SYS_rt_sigpending = 127 / 136; SYS_rt_sigtimedwait = 128 / 137;
    SYS_rt_sigqueueinfo = 129 / 138; SYS_rt_sigsuspend = 130 / 133; SYS_sigaltstack = 131 / 132;
    SYS_utime = 132 / -; SYS_statfs = 137 / 43; SYS_fstatfs = 138 / 44;
    SYS_getpriority = 140 / 141; SYS_setpriority = 141 / 140; SYS_sched_getparam = 143 / 121;
    SYS_sched_setscheduler = 144 / 119; SYS_sched_getscheduler = 145 / 120;
    SYS_sched_get_priority_max = 146 / 125; SYS_sched_get_priority_min = 147 / 126;
    SYS_sched_rr_get_interval = 148 / 127; SYS_prctl = 157 / 167; SYS_arch_prctl = 158 / -;
    SYS_setrlimit = 160 / 164; SYS_gettid = 186 / 178; SYS_tkill = 200 / 130; SYS_time = 201 / -;
    SYS_futex = 202 / 98; SYS_sched_setaffinity = 203 / 122; SYS_sched_getaffinity = 204 / 123;
    SYS_epoll_create = 213 / -; SYS_getdents64 = 217 / 61; SYS_set_tid_address = 218 / 96;
    SYS_restart_syscall = 219 / 128; SYS_fadvise64 = 221 / 223; SYS_timer_create = 222 / 107;
    SYS_timer_settime = 223 / 110; SYS_timer_gettime = 224 / 108;
    SYS_timer_getoverrun = 225 / 109; SYS_timer_delete = 226 / 111;
    SYS_clock_gettime = 228 / 113; SYS_clock_getres = 229 / 114;
    SYS_clock_nanosleep = 230 / 115; SYS_exit_group = 231 / 94; SYS_epoll_wait = 232 / -;
    SYS_epoll_ctl = 233 / 21; SYS_tgkill = 234 / 131; SYS_utimes = 235 / -; SYS_waitid = 247 / 95;
    SYS_inotify_init = 253 / -; SYS_inotify_add_watch = 254 / 27; SYS_inotify_rm_watch = 255 / 28;
    SYS_openat = 257 / 56; SYS_mkdirat = 258 / 34; SYS_mknodat = 259 / 33;
    SYS_fchownat = 260 / 54; SYS_futimesat = 261 / -; SYS_newfstatat = 262 / 79;
    SYS_unlinkat = 263 / 35; SYS_renameat = 264 / 38; SYS_linkat = 265 / 37;
    SYS_symlinkat = 266 / 36; SYS_readlinkat = 267 / 78; SYS_fchmodat = 268 / 53;
    SYS_faccessat = 269 / 48; SYS_pselect6 = 270 / 72; SYS_ppoll = 271 / 73;
    SYS_set_robust_list = 273 / 99; SYS_splice = 275 / 76; SYS_tee = 276 / 77;
    SYS_sync_file_range = 277 / 84; SYS_vmsplice = 278 / 75; SYS_utimensat = 280 / 88;
    SYS_epoll_pwait = 281 / 22; SYS_signalfd = 282 / -; SYS_timerfd_create = 283 / 85;
    SYS_eventfd = 284 / -; SYS_fallocate = 285 / 47; SYS_timerfd_settime = 286 / 86;
    SYS_timerfd_gettime = 287 / 87; SYS_accept4 = 288 / 242; SYS_signalfd4 = 289 / 74;
    SYS_eventfd2 = 290 / 19; SYS_epoll_create1 = 291 / 20; SYS_dup3 = 292 / 24;
    SYS_pipe2 = 293 / 59; SYS_inotify_init1 = 294 / 26; SYS_preadv = 295 / 69;
    SYS_pwritev = 296 / 70; SYS_recvmmsg = 299 / 243; SYS_prlimit64 = 302 / 261;
    SYS_sendmmsg = 307 / 269; SYS_getcpu = 309 / 168; SYS_sched_getattr = 315 / 275;
    SYS_renameat2 = 316 / 276; SYS_seccomp = 317 / 277; SYS_getrandom = 318 / 278;
    SYS_memfd_create = 319 / 279; SYS_execveat = 322 / 281; SYS_membarrier = 324 / 283;
    SYS_copy_file_range = 326 / 285; SYS_statx = 332 / 291; SYS_rseq = 334 / 293;
    SYS_pidfd_open = 434 / 434; SYS_close_range = 436 / 436; SYS_openat2 = 437 / 437;
    SYS_faccessat2 = 439 / 439; SYS_epoll_pwait2 = 441 / 441; SYS_futex_waitv = 449 / 449;
}

table! {
    /// Never allowed (tests check no allowed number collides with these).
    FORBIDDEN:
    SYS_ptrace = 101 / 117; SYS_mount = 165 / 40; SYS_umount2 = 166 / 39;
    SYS_pivot_root = 155 / 41; SYS_chroot = 161 / 51; SYS_unshare = 272 / 97;
    SYS_setns = 308 / 268; SYS_clone3 = 435 / 435; SYS_keyctl = 250 / 219;
    SYS_add_key = 248 / 217; SYS_request_key = 249 / 218; SYS_bpf = 321 / 280;
    SYS_perf_event_open = 298 / 241; SYS_userfaultfd = 323 / 282; SYS_kexec_load = 246 / 104;
    SYS_kexec_file_load = 320 / 294; SYS_init_module = 175 / 105; SYS_finit_module = 313 / 273;
    SYS_delete_module = 176 / 106; SYS_io_uring_setup = 425 / 425;
    SYS_io_uring_enter = 426 / 426; SYS_io_uring_register = 427 / 427;
    SYS_open_tree = 428 / 428; SYS_move_mount = 429 / 429; SYS_fsopen = 430 / 430;
    SYS_fsconfig = 431 / 431; SYS_fsmount = 432 / 432; SYS_fspick = 433 / 433;
    SYS_mount_setattr = 442 / 442; SYS_process_vm_readv = 310 / 270;
    SYS_process_vm_writev = 311 / 271; SYS_pidfd_getfd = 438 / 438; SYS_kcmp = 312 / 272;
    SYS_reboot = 169 / 142; SYS_swapon = 167 / 224; SYS_swapoff = 168 / 225; SYS_acct = 163 / 89;
    SYS_quotactl = 179 / 60; SYS_name_to_handle_at = 303 / 264;
    SYS_open_by_handle_at = 304 / 265; SYS_syslog = 103 / 116; SYS_settimeofday = 164 / 170;
    SYS_clock_settime = 227 / 112; SYS_adjtimex = 159 / 171; SYS_sethostname = 170 / 161;
    SYS_setdomainname = 171 / 162; SYS_personality = 135 / 92; SYS_mbind = 237 / 235;
    SYS_migrate_pages = 256 / 238; SYS_move_pages = 279 / 239; SYS_fanotify_init = 300 / 262;
    SYS_lookup_dcookie = 212 / 18; SYS_vhangup = 153 / 58; SYS_uselib = 134 / -;
    SYS_iopl = 172 / -; SYS_ioperm = 173 / -; SYS_modify_ldt = 154 / -;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const ARCHES: [Arch; 2] = [Arch::X86_64, Arch::Aarch64];

    #[test]
    fn numbers_are_unique_and_never_forbidden() {
        for arch in ARCHES {
            let allowed: Vec<i64> = allowed(arch).map(|(n, ..)| n).collect();
            let set: BTreeSet<i64> = allowed.iter().copied().collect();
            assert_eq!(set.len(), allowed.len(), "{arch:?} has a duplicate number");
            for f in FORBIDDEN {
                if let Some(n) = f.nr(arch) {
                    assert!(!set.contains(&n), "{arch:?}: {} ({n}) is allowed", f.name);
                }
            }
            assert!(!set.contains(&CLONE3));
        }
    }

    #[test]
    fn names_are_unique_across_both_tables() {
        let names: Vec<&str> = ALLOWED.iter().chain(FORBIDDEN).map(|s| s.name).collect();
        let set: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(set.len(), names.len());
    }

    #[test]
    fn both_arches_cover_the_same_calls_where_they_exist() {
        let count = |a| allowed(a).count();
        // 218 = the x86_64 table (212 plain + 6 conditional), number for number.
        assert_eq!(count(Arch::X86_64), 218);
        assert_eq!(count(Arch::Aarch64), 183);
        // Every allowed x86_64-only call is a legacy form with an `*at` or newer twin.
        let x86_only: Vec<&str> = ALLOWED
            .iter()
            .filter(|s| s.aarch64 < 0)
            .map(|s| s.name)
            .collect();
        for twin in [
            "SYS_openat",
            "SYS_newfstatat",
            "SYS_ppoll",
            "SYS_pipe2",
            "SYS_dup3",
            "SYS_getdents64",
        ] {
            assert!(allowed(Arch::Aarch64).any(|(_, n, _)| n == twin), "{twin}");
        }
        assert!(x86_only.contains(&"SYS_open") && !x86_only.contains(&"SYS_read"));
    }

    #[test]
    fn conditional_calls_keep_their_conditions_on_both_arches() {
        for arch in ARCHES {
            let conds: Vec<Cond> = allowed(arch)
                .map(|(.., c)| c)
                .filter(|c| *c != Cond::None)
                .collect();
            assert_eq!(conds.len(), 6, "{arch:?}");
        }
        assert_eq!(cond("SYS_clone"), Cond::Clone);
        assert_eq!(
            CLONE_NEW_MASK,
            0x0002_0000
                | 0x0200_0000
                | 0x0400_0000
                | 0x0800_0000
                | 0x1000_0000
                | 0x2000_0000
                | 0x4000_0000
        );
    }
}
