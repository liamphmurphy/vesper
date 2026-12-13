//! Seccomp-BPF denylist for turn processes (Linux guest only).
//!
//! `exec_start` children already run with `PR_SET_NO_NEW_PRIVS`. This adds
//! a filter on top so a turn, even as root inside the guest, cannot reach
//! the kernel surfaces that have no business in a coding turn: module and
//! kexec loading, `reboot`, clock changes, `bpf`, `perf_event_open`,
//! `userfaultfd`, the kernel keyring, handle-based file opens and the like.
//!
//! The program is a hand-built classic BPF denylist (libc only). It is built
//! once, before `fork`, by [`seccomp_program`]; the `pre_exec` closure only
//! calls [`install`], which allocates nothing and so stays async-signal-safe.
//!
//! Deliberately NOT denied (turn processes legitimately need them):
//! `mount`, `umount2`, `setns`, `unshare` and `pivot_root`. The guest kernel
//! enables namespaces for "dockerd, bubblewrap, codex sandbox"
//! (`deploy/microvm/kernel.fragment.config`), and Codex's own `bwrap`
//! sandbox (`rust/crates/vesper-harness/src/codex/mod.rs`, the
//! non-`container_sandbox` branch) runs inside a turn and needs
//! `unshare`/`clone(CLONE_NEW*)`, `mount` and `pivot_root`. Nix's build
//! sandbox needs the same set. dockerd and containerd are started by the
//! agent itself (`docker/dockerd.rs`), not through this exec path, so they
//! are unaffected either way.

use std::io;

const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
#[cfg(target_arch = "x86_64")]
const BPF_JSET: u16 = 0x40;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

/// `AUDIT_ARCH_*` for the arch this binary is built for.
#[cfg(target_arch = "x86_64")]
pub const AUDIT_ARCH_NATIVE: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
pub const AUDIT_ARCH_NATIVE: u32 = 0xC000_00B7;

pub const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
pub const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
pub const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
/// What a denied syscall returns.
pub const RET_EPERM: u32 = SECCOMP_RET_ERRNO | (libc::EPERM as u32 & 0xffff);

/// `offsetof(struct seccomp_data, nr)` and `arch`.
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;

/// The x32 ABI marks its syscall numbers with this bit (x86_64 only).
#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// `kexec_file_load`'s number. The `libc` crate omits `SYS_kexec_file_load`
/// for aarch64 musl (the guest's real target) while defining it for aarch64
/// glibc, so a glibc-only build hides the gap. The values are the kernel's
/// (`arch/x86/entry/syscalls/syscall_64.tbl`, `include/uapi/asm-generic/unistd.h`).
#[cfg(target_arch = "x86_64")]
const SYS_KEXEC_FILE_LOAD: libc::c_long = 320;
#[cfg(target_arch = "aarch64")]
const SYS_KEXEC_FILE_LOAD: libc::c_long = 294;

/// Syscalls refused with `EPERM`, for the arch this binary is built for.
pub fn denied_syscalls() -> Vec<u32> {
    // The SYS_* values are non-negative `c_long`s; they fit in u32.
    #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
    let mut nrs: Vec<libc::c_long> = vec![
        libc::SYS_kexec_load,
        SYS_KEXEC_FILE_LOAD,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_reboot,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_open_by_handle_at,
        libc::SYS_name_to_handle_at,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_acct,
        libc::SYS_settimeofday,
        libc::SYS_clock_settime,
        libc::SYS_clock_adjtime,
        libc::SYS_adjtimex,
        libc::SYS_lookup_dcookie,
        libc::SYS_quotactl,
    ];
    // iopl/ioperm exist only on x86.
    #[cfg(target_arch = "x86_64")]
    nrs.extend([libc::SYS_iopl, libc::SYS_ioperm]);
    nrs.into_iter()
        .filter_map(|n| u32::try_from(n).ok())
        .collect()
}

/// Builds the filter for `arch` (the value the kernel reports in
/// `seccomp_data.arch`; production passes [`AUDIT_ARCH_NATIVE`]).
///
/// Layout: arch check first, then (x86_64) the x32 check, then one
/// `JEQ` per denied syscall, `RET ALLOW`, `RET ERRNO(EPERM)`.
///
/// A foreign arch is `KILL_PROCESS`ed. Syscall numbers differ per ABI, so a
/// denylist written for the native ABI says nothing about a compat ABI
/// (32-bit ARM/x86 where the kernel has `CONFIG_COMPAT`): allowing it would
/// bypass every rule, so it must not be allowed. `ERRNO` would also be
/// safe, but a turn that somehow runs a foreign-ABI binary should fail
/// loudly instead of limping along on EPERMs, and no legitimate guest
/// binary is foreign (the rootfs is built for the native arch only).
pub fn seccomp_program(arch: u32) -> Vec<libc::sock_filter> {
    let denied = denied_syscalls();
    let mut p = Vec::with_capacity(denied.len() + 10);

    p.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARCH));
    // arch == expected: skip the kill.
    p.push(jump(BPF_JMP | BPF_JEQ | BPF_K, arch, 1, 0));
    p.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
    p.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_NR));

    // x32 shares AUDIT_ARCH_X86_64 but uses its own syscall table; the
    // denylist below would not match those numbers, so refuse them all.
    #[cfg(target_arch = "x86_64")]
    {
        p.push(jump(BPF_JMP | BPF_JSET | BPF_K, X32_SYSCALL_BIT, 0, 1));
        p.push(stmt(BPF_RET | BPF_K, RET_EPERM));
    }

    let n = denied.len();
    for (i, nr) in denied.into_iter().enumerate() {
        // On match, skip the remaining JEQs and RET ALLOW to hit RET ERRNO.
        let remaining = n - 1 - i;
        let jt = u8::try_from(remaining + 1).unwrap_or(u8::MAX);
        p.push(jump(BPF_JMP | BPF_JEQ | BPF_K, nr, jt, 0));
    }
    p.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    p.push(stmt(BPF_RET | BPF_K, RET_EPERM));
    p
}

/// Installs `prog` on the calling thread (and its future children).
/// Requires `PR_SET_NO_NEW_PRIVS` to be set first (or `CAP_SYS_ADMIN`).
///
/// Async-signal-safe: no allocation, only the `prctl` syscall and a
/// stack-built `sock_fprog` pointing into `prog`.
pub fn install(prog: &[libc::sock_filter]) -> io::Result<()> {
    let Ok(len) = u16::try_from(prog.len()) else {
        return Err(io::Error::from_raw_os_error(libc::E2BIG));
    };
    let fprog = libc::sock_fprog {
        len,
        filter: prog.as_ptr().cast_mut(),
    };
    // SAFETY: `fprog` and the program it points to outlive the call; the
    // kernel copies the program during prctl.
    let rc = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER as libc::c_ulong,
            &fprog as *const libc::sock_fprog,
            0,
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::os::unix::process::CommandExt;

    /// Minimal classic-BPF interpreter for the instructions used here.
    fn run(prog: &[libc::sock_filter], arch: u32, nr: u32) -> u32 {
        let (mut acc, mut pc) = (0u32, 0usize);
        loop {
            let i = prog[pc];
            pc += 1;
            match i.code {
                c if c == BPF_LD | BPF_W | BPF_ABS => {
                    acc = match i.k {
                        OFF_NR => nr,
                        OFF_ARCH => arch,
                        k => panic!("unexpected load offset {k}"),
                    };
                }
                c if c == BPF_JMP | BPF_JEQ | BPF_K => {
                    pc += usize::from(if acc == i.k { i.jt } else { i.jf });
                }
                #[cfg(target_arch = "x86_64")]
                c if c == BPF_JMP | BPF_JSET | BPF_K => {
                    pc += usize::from(if acc & i.k != 0 { i.jt } else { i.jf });
                }
                c if c == BPF_RET | BPF_K => return i.k,
                c => panic!("unexpected opcode {c:#x}"),
            }
        }
    }

    #[test]
    fn arch_check_is_first_and_last_is_errno_after_allow() {
        let p = seccomp_program(AUDIT_ARCH_NATIVE);
        assert_eq!(p[0].code, BPF_LD | BPF_W | BPF_ABS);
        assert_eq!(p[0].k, OFF_ARCH);
        assert_eq!(p[1].code, BPF_JMP | BPF_JEQ | BPF_K);
        assert_eq!(p[1].k, AUDIT_ARCH_NATIVE);
        assert_eq!(p[2].k, SECCOMP_RET_KILL_PROCESS);
        let n = p.len();
        assert_eq!(p[n - 2].code, BPF_RET | BPF_K);
        assert_eq!(p[n - 2].k, SECCOMP_RET_ALLOW);
        assert_eq!(p[n - 1].k, RET_EPERM);
    }

    #[test]
    fn every_denied_syscall_is_present_and_returns_eperm() {
        let denied = denied_syscalls();
        let unique: HashSet<_> = denied.iter().copied().collect();
        assert_eq!(unique.len(), denied.len(), "duplicate syscall numbers");
        let p = seccomp_program(AUDIT_ARCH_NATIVE);
        for nr in &denied {
            assert!(
                p.iter()
                    .any(|i| i.code == BPF_JMP | BPF_JEQ | BPF_K && i.k == *nr),
                "syscall {nr} missing"
            );
            assert_eq!(run(&p, AUDIT_ARCH_NATIVE, *nr), RET_EPERM, "nr {nr}");
        }
        for nr in [
            libc::SYS_kexec_load,
            libc::SYS_init_module,
            libc::SYS_reboot,
            libc::SYS_bpf,
            libc::SYS_acct,
            libc::SYS_keyctl,
        ] {
            assert!(denied.contains(&(nr as u32)));
        }
    }

    /// glibc's `libc` defines the constant musl's lacks; they must agree.
    #[cfg(target_env = "gnu")]
    #[test]
    fn kexec_file_load_matches_libc() {
        assert_eq!(SYS_KEXEC_FILE_LOAD, libc::SYS_kexec_file_load);
        assert!(denied_syscalls().contains(&(SYS_KEXEC_FILE_LOAD as u32)));
    }

    #[test]
    fn common_and_namespace_syscalls_are_allowed() {
        let p = seccomp_program(AUDIT_ARCH_NATIVE);
        for nr in [
            libc::SYS_getpid,
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_execve,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_setns,
            libc::SYS_unshare,
            libc::SYS_pivot_root,
            libc::SYS_clone,
        ] {
            assert_eq!(
                run(&p, AUDIT_ARCH_NATIVE, nr as u32),
                SECCOMP_RET_ALLOW,
                "nr {nr}"
            );
        }
    }

    #[test]
    fn foreign_arch_is_killed_even_for_allowed_numbers() {
        let p = seccomp_program(AUDIT_ARCH_NATIVE);
        // AUDIT_ARCH_ARM (32-bit) and AUDIT_ARCH_I386.
        for arch in [0x4000_0028u32, 0x4000_0003] {
            for nr in [libc::SYS_getpid as u32, libc::SYS_bpf as u32] {
                assert_eq!(run(&p, arch, nr), SECCOMP_RET_KILL_PROCESS);
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn x32_abi_is_refused() {
        let p = seccomp_program(AUDIT_ARCH_NATIVE);
        assert!(
            p.iter()
                .any(|i| i.code == BPF_JMP | BPF_JSET | BPF_K && i.k == X32_SYSCALL_BIT)
        );
        for nr in [X32_SYSCALL_BIT, X32_SYSCALL_BIT | libc::SYS_getpid as u32] {
            assert_eq!(run(&p, AUDIT_ARCH_NATIVE, nr), RET_EPERM);
        }
    }

    fn errno() -> i32 {
        io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    /// Forks; the child sets NO_NEW_PRIVS, installs the filter and probes
    /// syscalls, reporting through its exit code. The test process itself
    /// never gets the filter. Async-signal-safe work only in the child.
    #[test]
    fn filter_denies_in_forked_child() {
        const SKIP: i32 = 20;
        let prog = seccomp_program(AUDIT_ARCH_NATIVE);
        // SAFETY: the child only makes raw syscalls (no allocation, no
        // locks) and leaves via _exit.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            // SAFETY: as above; every call here is a plain syscall.
            let code = unsafe {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    10
                } else if let Err(e) = install(&prog) {
                    match e.raw_os_error() {
                        Some(libc::EINVAL | libc::EACCES | libc::EPERM | libc::ENOSYS) => SKIP,
                        _ => 11,
                    }
                } else if libc::syscall(libc::SYS_acct, std::ptr::null::<libc::c_char>()) != -1
                    || errno() != libc::EPERM
                {
                    13
                } else if libc::syscall(libc::SYS_keyctl, 0x7fff_ffffu32) != -1
                    || errno() != libc::EPERM
                {
                    12
                } else if libc::syscall(libc::SYS_getpid) <= 0 {
                    14
                } else {
                    0
                }
            };
            // SAFETY: _exit is async-signal-safe and never returns.
            unsafe { libc::_exit(code) };
        }
        let mut status = 0;
        // SAFETY: waiting on our own child.
        let r = unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(r, pid);
        assert!(libc::WIFEXITED(status), "child died: status {status:#x}");
        match libc::WEXITSTATUS(status) {
            0 => {}
            SKIP => eprintln!("note: seccomp unavailable in this sandbox; skipping"),
            c => panic!("child reported failure code {c}"),
        }
    }

    /// A real command through the same `pre_exec` shape as `configure_child`.
    #[test]
    fn real_command_runs_under_filter() {
        let prog = seccomp_program(AUDIT_ARCH_NATIVE);
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "true"]);
        // SAFETY: only prctl syscalls run in the child; `prog` is moved in.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                install(&prog)
            });
        }
        match cmd.status() {
            Ok(st) => assert!(st.success(), "sh failed under filter: {st:?}"),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::EINVAL | libc::EACCES | libc::EPERM | libc::ENOSYS)
                ) =>
            {
                eprintln!("note: seccomp unavailable in this sandbox ({e}); skipping");
            }
            Err(e) => panic!("spawn failed: {e}"),
        }
    }
}
