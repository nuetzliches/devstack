//! Linux: what the POSIX backend needs from the OS, read from `/proc`, and
//! cgroup v2 where it is delegated (spike (a), ADR-0009); the machine's
//! memory and CPU time.

use crate::{ProcError, Result, Usage};
use std::collections::HashMap;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ machine

pub(crate) fn memory_total() -> Option<u64> {
    meminfo("MemTotal:")
}

pub(crate) fn memory_available() -> Option<u64> {
    meminfo("MemAvailable:")
}

fn meminfo(key: &str) -> Option<u64> {
    kb_field(&fs::read_to_string("/proc/meminfo").ok()?, key)
}

/// A `<key> <n> kB` line of `/proc` (meminfo, smaps_rollup), in bytes.
fn kb_field(text: &str, key: &str) -> Option<u64> {
    let kb: u64 = text
        .lines()
        .find_map(|l| l.strip_prefix(key))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kb * 1024)
}

/// `(idle, total)` in clock ticks, from the first line of `/proc/stat`.
pub(crate) fn cpu_times() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let v: Vec<u64> = text
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    // user nice system idle iowait irq softirq steal ...
    let idle = v.get(3)? + v.get(4).copied().unwrap_or(0);
    Some((idle, v.iter().take(8).sum()))
}

// ---------------------------------------------------------------- processes

/// Start time of a process in clock ticks since boot (/proc/<pid>/stat field 22).
pub(crate) fn start_time(pid: i32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// (pid, process group, state) of every process; `None` when `/proc`
/// cannot be read.
fn processes() -> Option<Vec<(i32, i32, char)>> {
    let mut out = Vec::new();
    let dir = fs::read_dir("/proc").ok()?;
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let mut f = stat[close + 2..].split_whitespace();
        let state = f.next().and_then(|s| s.chars().next()).unwrap_or('?');
        let _ppid = f.next();
        let Some(pgrp) = f.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        out.push((pid, pgrp, state));
    }
    Some(out)
}

/// Live (no zombie) members of a process group, from a scan of `/proc`;
/// `None` when it cannot be read.
pub(crate) fn group(pgid: i32) -> Option<Vec<i32>> {
    Some(
        processes()?
            .into_iter()
            .filter(|&(_, g, s)| g == pgid && s != 'Z')
            .map(|(p, _, _)| p)
            .collect(),
    )
}

/// The process exists and is no zombie.
fn live(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rfind(')')
            .and_then(|i| stat[i + 1..].split_whitespace().next())
            .is_some_and(|state| state != "Z")
    })
}

/// CPU time (user plus kernel, microseconds) and memory (bytes) of one
/// process; zero for what cannot be read.
pub(crate) fn process_usage(pid: u32) -> (u64, u64) {
    (proc_cpu_us(pid), proc_memory(pid))
}

/// How long a process's exact proportional set stands for it (#636): the
/// kernel walks every mapping of the process for `smaps_rollup`, about 12 ms
/// for a .NET service of 0.9 GB, against a few microseconds for `statm`.
const PSS_EVERY: Duration = Duration::from_secs(30);

/// The last exact reading of a process: when, and how much of its resident
/// set it shares with others (resident less proportional set).
struct Exact {
    /// The process's start time: a reused pid is another process.
    start: u64,
    at: Instant,
    shared: u64,
}

static EXACT: LazyLock<Mutex<HashMap<u32, Exact>>> = LazyLock::new(Mutex::default);

/// Its proportional set ([`proc_pss`]), read exactly at most every
/// [`PSS_EVERY`]; in between its resident set less the part it shared at
/// the last reading. What a process shares (the runtime's pages) stays
/// about the same while what it owns grows, and that counts fully in both.
fn proc_memory(pid: u32) -> u64 {
    let rss = proc_rss(pid);
    let start = start_time(pid as i32).unwrap_or(0);
    let mut exact = EXACT.lock().unwrap_or_else(|e| e.into_inner());
    memory(&mut exact, pid, start, rss, Instant::now(), || {
        proc_pss(pid)
    })
}

fn memory(
    exact: &mut HashMap<u32, Exact>,
    pid: u32,
    start: u64,
    rss: u64,
    now: Instant,
    pss: impl FnOnce() -> Option<u64>,
) -> u64 {
    if let Some(e) = exact.get(&pid)
        && e.start == start
        && now.duration_since(e.at) < PSS_EVERY
    {
        return rss.saturating_sub(e.shared);
    }
    // Who was not read for two periods is gone, or no longer measured.
    exact.retain(|_, e| now.duration_since(e.at) < 2 * PSS_EVERY);
    match pss() {
        Some(pss) => {
            let shared = rss.saturating_sub(pss);
            exact.insert(
                pid,
                Exact {
                    start,
                    at: now,
                    shared,
                },
            );
            pss
        }
        None => {
            exact.remove(&pid);
            rss
        }
    }
}

/// Its proportional set: each page it shares with others counted by its
/// share, so a tree's sum counts the .NET runtime's pages once, not with
/// every process (as the resident set does). `None` where the kernel does
/// not let us read it (another user's process): then the resident set.
fn proc_pss(pid: u32) -> Option<u64> {
    kb_field(
        &fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?,
        "Pss:",
    )
}

/// `inactive_file` of a cgroup's `memory.stat`, in bytes.
fn inactive_file(memory_stat: &str) -> Option<u64> {
    memory_stat
        .lines()
        .find_map(|l| l.strip_prefix("inactive_file "))?
        .trim()
        .parse()
        .ok()
}

fn proc_cpu_us(pid: u32) -> u64 {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return 0;
    };
    // After the command name: state is field 3, utime 14, stime 15.
    let Some(rest) = stat.rfind(')').map(|i| &stat[i + 2..]) else {
        return 0;
    };
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: u64 = [11, 12]
        .iter()
        .filter_map(|&i| f.get(i).and_then(|v| v.parse::<u64>().ok()))
        .sum();
    // SAFETY: plain libc call.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    ticks * 1_000_000 / hz
}

fn proc_rss(pid: u32) -> u64 {
    let pages: u64 = fs::read_to_string(format!("/proc/{pid}/statm"))
        .ok()
        .and_then(|s| s.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    // SAFETY: plain libc call.
    pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64
}

/// Make the death of the parent deliver `signal` to this process
/// (`PR_SET_PDEATHSIG`). It fires when the *thread* that forked this process
/// ends, which is why every shim is forked by one long-lived thread
/// (`posix::spawn_from_keeper`).
pub(crate) fn arm_parent_death(_ppid: i32, signal: libc::c_int) {
    // SAFETY: plain syscall.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, signal);
    }
}

// ------------------------------------------------------------------ cgroups

/// A cgroup v2 that holds a tree (or the build job) where the daemon's
/// cgroup is delegated: exact membership, and one write kills every member.
pub(crate) struct Cgroup(PathBuf);

impl Cgroup {
    /// Create the cgroup `dir`.
    pub(crate) fn create(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir).map_err(|e| ProcError::Os {
            what: format!("create cgroup {}", dir.display()),
            source: e,
        })?;
        Ok(Self(dir))
    }

    /// A cgroup made before: a record's, or the one the shim is told to join.
    pub(crate) fn at(dir: &Path) -> Option<Self> {
        Some(Self(dir.to_path_buf()))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Live members; `None` when they cannot be read.
    pub(crate) fn members(&self) -> Option<Vec<i32>> {
        Some(
            fs::read_to_string(self.0.join("cgroup.procs"))
                .ok()?
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .filter(|&p| live(p))
                .collect(),
        )
    }

    /// Every process `cgroup.procs` lists; empty when it cannot be read.
    pub(crate) fn listed(&self) -> Vec<u32> {
        fs::read_to_string(self.0.join("cgroup.procs"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    pub(crate) fn kill(&self) {
        // cgroup.kill (Linux 5.14+) SIGKILLs every process in the cgroup and below.
        let _ = fs::write(self.0.join("cgroup.kill"), "1");
    }

    pub(crate) fn remove(&self) {
        let _ = fs::remove_dir(&self.0);
    }

    /// Move a process into the cgroup.
    pub(crate) fn join(&self, pid: u32) -> std::io::Result<()> {
        fs::write(self.0.join("cgroup.procs"), pid.to_string())
    }

    /// Have the process `cmd` starts join the cgroup before it runs anything.
    pub(crate) fn join_on_exec(&self, cmd: &mut Command) -> Result<()> {
        let procs =
            std::ffi::CString::new(self.0.join("cgroup.procs").to_string_lossy().into_owned())
                .map_err(|_| ProcError::Other("cgroup path contains NUL".into()))?;
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(move || join_cgroup(&procs));
        }
        Ok(())
    }

    /// Usage from the cgroup (`cpu.stat`, `memory.current`), else summed
    /// over the processes.
    pub(crate) fn usage(&self, pids: &[u32]) -> Usage {
        let read = |name: &str| fs::read_to_string(self.0.join(name)).ok();
        let cpu_us = read("cpu.stat").and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("usage_usec "))
                .and_then(|v| v.trim().parse().ok())
        });
        // Without the file cache the kernel may drop at once, as `docker
        // stats` counts a container.
        let memory = read("memory.current")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|m| {
                m.saturating_sub(
                    read("memory.stat")
                        .and_then(|s| inactive_file(&s))
                        .unwrap_or(0),
                )
            });
        let summed = || crate::posix::summed_usage(pids);
        Usage {
            cpu_us: cpu_us.unwrap_or_else(|| summed().cpu_us),
            memory: memory.unwrap_or_else(|| summed().memory),
            processes: pids.len() as u32,
        }
    }
}

fn join_cgroup(procs: &std::ffi::CStr) -> std::io::Result<()> {
    // Allocation-free: write our pid with raw syscalls.
    let mut buf = [0u8; 16];
    // SAFETY: getpid is async-signal-safe.
    let mut n = unsafe { libc::getpid() } as u32;
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // SAFETY: valid NUL-terminated path, valid buffer.
    unsafe {
        let fd = libc::open(procs.as_ptr(), libc::O_WRONLY);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let w = libc::write(fd, buf[i..].as_ptr() as *const _, buf.len() - i);
        libc::close(fd);
        if w < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_counts_its_share_of_what_it_shares() {
        let rollup = "55e0-7ffd ---p 00000000 00:00 0 [rollup]\nRss:  4096 kB\nPss:  1536 kB\nPss_Anon:  1024 kB\n";
        assert_eq!(kb_field(rollup, "Pss:"), Some(1536 * 1024), "not Pss_Anon");
        let me = std::process::id();
        let (pss, rss) = (proc_pss(me).unwrap(), proc_rss(me));
        assert!(pss > 0 && pss <= rss, "pss {pss}, rss {rss}");
        // Read again: the process lives, its pages change by a few.
        let used = process_usage(me).1;
        assert!(used.abs_diff(pss) < pss / 4, "used {used}, pss {pss}");
    }

    #[test]
    fn the_exact_figure_is_read_every_period_and_estimated_between() {
        const MB: u64 = 1 << 20;
        let mut exact = HashMap::new();
        let t0 = Instant::now();
        let reads = std::cell::Cell::new(0);
        fn counted(reads: &std::cell::Cell<u32>, v: u64) -> impl FnOnce() -> Option<u64> + '_ {
            move || {
                reads.set(reads.get() + 1);
                Some(v)
            }
        }
        let pss = |v| counted(&reads, v);
        // First sample: exact. 900 MB resident, 700 MB its own share.
        assert_eq!(
            memory(&mut exact, 7, 100, 900 * MB, t0, pss(700 * MB)),
            700 * MB
        );
        // It grows by 1.1 GB of its own: the 200 MB it shares stay.
        let t1 = t0 + Duration::from_secs(10);
        assert_eq!(memory(&mut exact, 7, 100, 2000 * MB, t1, pss(0)), 1800 * MB);
        assert_eq!(reads.get(), 1, "not read again within the period");
        // After the period: exact again.
        let t2 = t0 + PSS_EVERY;
        assert_eq!(
            memory(&mut exact, 7, 100, 2000 * MB, t2, pss(1750 * MB)),
            1750 * MB
        );
        assert_eq!(reads.get(), 2);
        // The pid reused by another process: exact, not the old estimate.
        let t3 = t2 + Duration::from_secs(1);
        assert_eq!(
            memory(&mut exact, 7, 555, 50 * MB, t3, pss(40 * MB)),
            40 * MB
        );
        assert_eq!(reads.get(), 3);
    }

    #[test]
    fn a_process_that_cannot_be_read_exactly_counts_its_resident_set() {
        let mut exact = HashMap::new();
        let t0 = Instant::now();
        assert_eq!(memory(&mut exact, 7, 1, 500, t0, || None), 500);
        assert!(exact.is_empty());
        // Every sample tries again: the estimate needs an exact reading.
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(memory(&mut exact, 7, 1, 500, t1, || Some(300)), 300);
    }

    #[test]
    fn processes_no_longer_measured_are_forgotten() {
        let mut exact = HashMap::new();
        let t0 = Instant::now();
        memory(&mut exact, 1, 1, 10, t0, || Some(5));
        let later = t0 + 2 * PSS_EVERY;
        memory(&mut exact, 2, 1, 10, later, || Some(5));
        assert!(!exact.contains_key(&1) && exact.contains_key(&2));
    }

    #[test]
    fn a_cgroup_does_not_count_the_cache_it_can_drop() {
        let stat = "anon 1000\nfile 9000\nactive_file 3000\ninactive_file 6000\n";
        assert_eq!(inactive_file(stat), Some(6000));
        assert_eq!(inactive_file("anon 1\n"), None);
    }
}
