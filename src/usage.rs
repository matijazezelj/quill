//! Memory and CPU time of a process, for the `gm` popup.

/// What a process holds and has used since it started.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Bytes: the physical footprint on macOS (what Activity Monitor shows),
    /// the resident set on Linux.
    pub memory: u64,
    /// Seconds of CPU, user and system.
    pub cpu: f64,
}

impl std::ops::Add for Usage {
    type Output = Usage;
    fn add(self, other: Usage) -> Usage {
        Usage {
            memory: self.memory + other.memory,
            cpu: self.cpu + other.cpu,
        }
    }
}

/// The processes together; ones that have gone count for nothing.
pub fn total(pids: &[u32]) -> Usage {
    pids.iter()
        .filter_map(|&pid| of(pid))
        .fold(Usage::default(), |a, b| a + b)
}

/// "512 MB · 3% cpu": what the processes hold now and how busy they were
/// between two looks `seconds` apart. One core fully used is 100%.
pub fn label(before: Usage, after: Usage, seconds: f64) -> String {
    let percent = if seconds > 0.0 {
        ((after.cpu - before.cpu).max(0.0) / seconds * 100.0).round()
    } else {
        0.0
    };
    format!("{} · {percent}% cpu", megabytes(after.memory))
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round())
    }
}

#[cfg(target_os = "macos")]
pub fn of(pid: u32) -> Option<Usage> {
    use std::ffi::{c_int, c_void};

    /// `struct rusage_info_v0` of <sys/resource.h>.
    #[repr(C)]
    #[derive(Default)]
    struct RusageInfoV0 {
        uuid: [u8; 16],
        user_time: u64,
        system_time: u64,
        pkg_idle_wkups: u64,
        interrupt_wkups: u64,
        pageins: u64,
        wired_size: u64,
        resident_size: u64,
        phys_footprint: u64,
        proc_start_abstime: u64,
        proc_exit_abstime: u64,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
    }
    const RUSAGE_INFO_V0: c_int = 0;

    let mut info = RusageInfoV0::default();
    let mut timebase = Timebase::default();
    // SAFETY: both calls fill a struct of the size their flavor and type name,
    // and report failure (a process that has gone, or isn't ours) by their result.
    let ok = unsafe {
        proc_pid_rusage(
            pid as c_int,
            RUSAGE_INFO_V0,
            (&raw mut info).cast::<c_void>(),
        ) == 0
            && mach_timebase_info(&raw mut timebase) == 0
    };
    if !ok || timebase.denom == 0 {
        return None;
    }
    // The times are in Mach ticks, which aren't nanoseconds on Apple silicon.
    let ticks = (info.user_time + info.system_time) as f64;
    Some(Usage {
        memory: info.phys_footprint,
        cpu: ticks * f64::from(timebase.numer) / f64::from(timebase.denom) / 1e9,
    })
}

#[cfg(target_os = "linux")]
pub fn of(pid: u32) -> Option<Usage> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    Some(Usage {
        memory: resident_bytes(&status)?,
        cpu: cpu_seconds(&stat)?,
    })
}

/// Every process started by `pid`, directly or through another. WebKitGTK's
/// web and network processes are quill's children, behind a sandbox launcher
/// when there is one.
#[cfg(target_os = "linux")]
pub fn descendants(pid: u32) -> Vec<u32> {
    let mut parents = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(child) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(parent) = std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| parent_of(&stat))
        {
            parents.push((child, parent));
        }
    }
    descendants_in(pid, &parents)
}

/// The descendants of `pid` among (process, its parent) pairs.
#[cfg(any(target_os = "linux", test))]
fn descendants_in(pid: u32, parents: &[(u32, u32)]) -> Vec<u32> {
    let mut found = vec![pid];
    let mut next = 0;
    while next < found.len() {
        for &(child, parent) in parents {
            if parent == found[next] && !found.contains(&child) {
                found.push(child);
            }
        }
        next += 1;
    }
    found.remove(0);
    found
}

/// The fields of /proc/<pid>/stat after the command, which may itself hold
/// spaces and brackets: state is the first.
#[cfg(any(target_os = "linux", test))]
fn stat_fields(stat: &str) -> Option<Vec<&str>> {
    Some(stat.rsplit_once(')')?.1.split_whitespace().collect())
}

#[cfg(any(target_os = "linux", test))]
fn parent_of(stat: &str) -> Option<u32> {
    stat_fields(stat)?.get(1)?.parse().ok()
}

/// utime and stime, in the kernel's clock ticks: 100 a second on every Linux
/// (USER_HZ), whatever the kernel's own tick is.
#[cfg(any(target_os = "linux", test))]
fn cpu_seconds(stat: &str) -> Option<f64> {
    let fields = stat_fields(stat)?;
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    Some(ticks as f64 / 100.0)
}

/// VmRSS of /proc/<pid>/status; a kernel thread has none.
#[cfg(any(target_os = "linux", test))]
fn resident_bytes(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kb: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kb * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_footprint() {
        let usage = of(std::process::id()).unwrap();
        assert!(usage.memory > 1024 * 1024);
        assert!(usage.cpu >= 0.0 && usage.cpu < 3600.0);
        assert_eq!(of(u32::MAX / 2), None);
    }

    #[test]
    fn labels() {
        let mb = 1024 * 1024;
        let before = Usage {
            memory: 500 * mb,
            cpu: 10.0,
        };
        let after = Usage {
            memory: 512 * mb,
            cpu: 10.25,
        };
        assert_eq!(label(before, after, 0.5), "512 MB · 50% cpu");
        assert_eq!(label(after, after, 0.5), "512 MB · 0% cpu");
        // A process that went away between the looks.
        assert_eq!(label(after, Usage::default(), 0.5), "0 MB · 0% cpu");
        let big = Usage {
            memory: 1536 * mb,
            cpu: 0.0,
        };
        assert_eq!(label(big, big, 0.0), "1.5 GB · 0% cpu");
        assert_eq!(total(&[]), Usage::default());
    }

    #[test]
    fn proc_files() {
        let stat = "4242 (Web Content) x) S 100 4242 4242 0 -1 4194560 900 0 0 0 150 50 0 0 20 0 9 0 1 2 3";
        assert_eq!(parent_of(stat), Some(100));
        assert_eq!(cpu_seconds(stat), Some(2.0));
        assert_eq!(cpu_seconds("garbage"), None);
        let status =
            "Name:\tWebKitWebProces\nVmPeak:\t  999 kB\nVmRSS:\t  204800 kB\nThreads:\t9\n";
        assert_eq!(resident_bytes(status), Some(204800 * 1024));
        assert_eq!(resident_bytes("Name:\tkthreadd\n"), None);
    }

    #[test]
    fn descendants_through_a_launcher() {
        let parents = [(2, 1), (3, 2), (4, 3), (5, 1), (9, 8)];
        assert_eq!(descendants_in(1, &parents), vec![2, 5, 3, 4]);
        assert_eq!(descendants_in(9, &parents), Vec::<u32>::new());
    }
}
