//! Reads the machine's memory and its processes. On macOS: the pressure level
//! (`kern.memorystatus_vm_pressure_level`), the page counts (`host_statistics64`), swap
//! (`vm.swapusage`), and per process its parent, start time, and user (`proc_pidinfo`), and for
//! the user's own its program, arguments (`KERN_PROCARGS2`), working folder, footprint, and CPU
//! time (`proc_pid_rusage`). Elsewhere it isn't supported yet. A debug build reads a `Reading`
//! fixture from the file `TRUBBISH_TEST_PROCESSES` names instead, for tests.

use std::path::Path;

use super::{Proc, Reading};
use crate::Result;

pub const UNSUPPORTED: &str = "Trubbish reads memory only on macOS so far";

/// The fixture a debug build reads instead of the machine.
fn fixture() -> Option<std::path::PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os("TRUBBISH_TEST_PROCESSES").map(std::path::PathBuf::from)
}

/// Whether a test's fixture stands for the machine.
pub fn faked() -> bool {
    fixture().is_some()
}

fn read_fixture(path: &Path) -> Result<Reading> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("can't read {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("{} isn't a reading: {error}", path.display()))
}

/// Reads the machine, keeping what doesn't change while a process runs (its program, arguments,
/// and folder, and an app's bundle ID) from one reading to the next; the folder of a process
/// launchd holds is read again each time, as a rename changes it.
#[derive(Default)]
pub struct Machine {
    #[cfg(target_os = "macos")]
    known: std::collections::HashMap<(u32, i64), mac::Known>,
    #[cfg(target_os = "macos")]
    bundles: std::collections::HashMap<std::path::PathBuf, Option<String>>,
    fixture_bundles: std::collections::BTreeMap<std::path::PathBuf, String>,
}

impl Machine {
    pub fn read(&mut self) -> Result<Reading> {
        if let Some(path) = fixture() {
            let mut reading = read_fixture(&path)?;
            mark_gone(&mut reading.processes);
            self.fixture_bundles = reading.bundle_ids.clone();
            return Ok(reading);
        }
        #[cfg(target_os = "macos")]
        {
            let mut reading = mac::read(&mut self.known);
            mark_gone(&mut reading.processes);
            Ok(reading)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(UNSUPPORTED.into())
        }
    }

    /// The bundle ID of the app at `bundle`, such as `com.google.Chrome`.
    pub fn bundle_id(&mut self, bundle: &Path) -> Option<String> {
        if faked() {
            return self.fixture_bundles.get(bundle).cloned();
        }
        #[cfg(target_os = "macos")]
        {
            self.bundles
                .entry(bundle.to_owned())
                .or_insert_with(|| mac::bundle_id(bundle))
                .clone()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
}

/// The processes now, for a stop's checks: the machine's, or the fixture's.
pub fn processes() -> Result<Vec<Proc>> {
    if let Some(path) = fixture() {
        let mut procs = read_fixture(&path)?.processes;
        mark_gone(&mut procs);
        return Ok(procs);
    }
    #[cfg(target_os = "macos")]
    {
        let mut procs = mac::read(&mut Default::default()).processes;
        mark_gone(&mut procs);
        Ok(procs)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(UNSUPPORTED.into())
    }
}

/// Marks each process of the user's that launchd holds whose working folder
/// (`Proc::cwd_deleted`), or its script's folder (`Proc::script_folder_missing`), no longer
/// exists, from the disk now: a deleted folder can come back by name, so it is never kept from one
/// reading to the next.
fn mark_gone(procs: &mut [Proc]) {
    let missing = |path: &Path| {
        path.is_absolute()
            && std::fs::symlink_metadata(path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    for proc in procs.iter_mut().filter(|proc| proc.mine && proc.ppid <= 1) {
        proc.cwd_deleted = proc.cwd.as_deref().is_some_and(missing);
        proc.script_folder_missing = super::groups::script_path(proc)
            .as_deref()
            .and_then(Path::parent)
            .is_some_and(missing);
    }
}

/// `pid` as `kill` takes it, if it names one process: 0 names the caller's process group, and an
/// ID above `i32::MAX` would turn negative, -1 naming every process the user may signal.
pub fn pid_t(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|&pid| pid > 0)
}

/// When process `pid` started, seconds since 1970, if it runs; for a fixture, its start there
/// while a process of that ID really runs, so a test's stand-in ends when it is signalled.
pub fn started(pid: u32) -> Option<i64> {
    started_in(fixture().as_deref(), pid)
}

fn started_in(fixture: Option<&Path>, pid: u32) -> Option<i64> {
    let named = pid_t(pid)?;
    if let Some(path) = fixture {
        let reading = read_fixture(path).ok()?;
        let found = reading.processes.into_iter().find(|proc| proc.pid == pid)?;
        // SAFETY: signal 0 only asks whether the process exists.
        let exists = unsafe { libc::kill(named, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        return exists.then_some(found.start);
    }
    #[cfg(target_os = "macos")]
    {
        mac::started(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The pressure level now.
pub fn pressure() -> Option<crate::page_types::Pressure> {
    if let Some(path) = fixture() {
        return read_fixture(&path).ok().map(|reading| reading.pressure);
    }
    #[cfg(target_os = "macos")]
    {
        Some(mac::pressure())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::{HashMap, HashSet};
    use std::ffi::{CString, c_int, c_void};
    use std::mem::{MaybeUninit, size_of};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use eevee_os::spawn::Spawn;

    use super::super::{CpuTicks, Proc, Reading};
    use crate::disk::processes::mac::{path, pidinfo, pids, text};
    use crate::page_types::Pressure;

    /// What stays the same while a process runs.
    #[derive(Clone)]
    pub struct Known {
        name: String,
        exe: Option<PathBuf>,
        cwd: Option<PathBuf>,
        args: Vec<String>,
    }

    pub fn read(known: &mut HashMap<(u32, i64), Known>) -> Reading {
        let me = unsafe { libc::getuid() };
        let mut seen = HashSet::new();
        let processes = pids()
            .into_iter()
            .filter_map(|pid| {
                let Some(info) =
                    pidinfo::<libc::proc_bsdinfo>(pid as c_int, libc::PROC_PIDTBSDINFO)
                else {
                    // Another user's, which the kernel describes only in short: the system's.
                    let short: libc::proc_bsdshortinfo =
                        pidinfo(pid as c_int, libc::PROC_PIDT_SHORTBSDINFO)?;
                    return Some(Proc {
                        pid,
                        ppid: short.pbsi_ppid,
                        mine: false,
                        name: text(&short.pbsi_comm).unwrap_or_default(),
                        ..Proc::default()
                    });
                };
                let start = info.pbi_start_tvsec as i64;
                let name = text(&info.pbi_name)
                    .filter(|name| !name.is_empty())
                    .or_else(|| text(&info.pbi_comm))
                    .unwrap_or_default();
                let mine = info.pbi_uid == me;
                let mut proc = Proc {
                    pid,
                    ppid: info.pbi_ppid,
                    start,
                    mine,
                    name: name.clone(),
                    ..Proc::default()
                };
                if !mine {
                    return Some(proc);
                }
                seen.insert((pid, start));
                let held = info.pbi_ppid <= 1;
                let known = known.entry((pid, start)).or_insert_with(|| Known {
                    name,
                    exe: exe(pid),
                    cwd: (!held).then(|| cwd(pid)).flatten(),
                    args: args(pid),
                });
                // What launchd holds `mark_gone` judges by its working folder, so that is read
                // again every time. macOS gives the path from the folder's vnode as it is now: a
                // folder renamed (`mv ml ml-old`) reads at its new name, and a deleted one keeps
                // its last name, which no longer exists. Cached, a renamed folder would read as
                // deleted. Unreadable, it is None, which `mark_gone` never counts as deleted.
                if held {
                    known.cwd = cwd(pid);
                }
                proc.name = known.name.clone();
                proc.exe = known.exe.clone();
                proc.cwd = known.cwd.clone();
                proc.args = known.args.clone();
                if let Some(usage) = rusage(pid) {
                    proc.footprint = usage.ri_phys_footprint;
                    proc.cpu_ns = nanoseconds(usage.ri_user_time + usage.ri_system_time);
                }
                Some(proc)
            })
            .collect();
        known.retain(|key, _| seen.contains(key));
        let (total, used, compressed) = memory();
        let (swap_used, swap_total) = swap();
        Reading {
            pressure: pressure(),
            total,
            used,
            compressed,
            swap_used,
            swap_total,
            processes,
            bundle_ids: Default::default(),
            cpu: cpu(),
        }
    }

    /// The host's port, taken once and kept, as `mach_host_self` gives a new reference each call.
    #[allow(deprecated)]
    fn host() -> libc::mach_port_t {
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        // SAFETY: mach_host_self takes nothing.
        *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
    }

    /// The Mac's CPU tick counters, summed over its cores (`host_processor_info`'s
    /// `PROCESSOR_CPU_LOAD_INFO`); None if the call fails.
    #[allow(deprecated)]
    pub fn cpu() -> Option<CpuTicks> {
        let host = host();
        let mut cores: libc::natural_t = 0;
        let mut info: libc::processor_info_array_t = std::ptr::null_mut();
        let mut count: libc::mach_msg_type_number_t = 0;
        // SAFETY: on success the kernel maps an array of `count` integers at `info`, which is
        // deallocated below.
        let got = unsafe {
            libc::host_processor_info(
                host,
                libc::PROCESSOR_CPU_LOAD_INFO,
                &mut cores,
                &mut info,
                &mut count,
            )
        };
        if got != libc::KERN_SUCCESS || info.is_null() {
            return None;
        }
        let states = libc::CPU_STATE_MAX as usize;
        let length = (count as usize).min(cores as usize * states);
        // SAFETY: the kernel gave `count` integers at `info`; `length` is at most that.
        let ticks = unsafe { std::slice::from_raw_parts(info.cast::<u32>(), length) };
        let (mut busy, mut total) = (0u64, 0u64);
        for core in ticks.chunks_exact(states) {
            let at = |state: c_int| u64::from(core[state as usize]);
            let used =
                at(libc::CPU_STATE_USER) + at(libc::CPU_STATE_SYSTEM) + at(libc::CPU_STATE_NICE);
            busy += used;
            total += used + at(libc::CPU_STATE_IDLE);
        }
        // SAFETY: the array the kernel mapped, of `count` integers, freed once.
        unsafe {
            libc::vm_deallocate(
                libc::mach_task_self(),
                info as libc::vm_address_t,
                count as libc::vm_size_t * size_of::<libc::integer_t>(),
            )
        };
        (cores > 0 && total > 0).then_some(CpuTicks { busy, total, cores })
    }

    pub fn started(pid: u32) -> Option<i64> {
        let info: libc::proc_bsdinfo = pidinfo(pid as c_int, libc::PROC_PIDTBSDINFO)?;
        Some(info.pbi_start_tvsec as i64)
    }

    /// The folder `pid` works in, its path now (`PROC_PIDVNODEPATHINFO`).
    fn cwd(pid: u32) -> Option<PathBuf> {
        pidinfo::<libc::proc_vnodepathinfo>(pid as c_int, libc::PROC_PIDVNODEPATHINFO)
            .and_then(|paths| path(&paths.pvi_cdir.vip_path))
    }

    fn exe(pid: u32) -> Option<PathBuf> {
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer holds the size given.
        let got = unsafe {
            libc::proc_pidpath(
                pid as c_int,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len() as u32,
            )
        };
        (got > 0).then(|| {
            buffer.truncate(got as usize);
            PathBuf::from(std::ffi::OsStr::from_bytes(&buffer))
        })
    }

    /// The arguments `pid` started with, from `KERN_PROCARGS2`: its argument count, its
    /// program's path, padding, then each argument, NUL-terminated.
    fn args(pid: u32) -> Vec<String> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as c_int];
        let mut buffer = vec![0u8; 256 << 10];
        let mut size = buffer.len();
        // SAFETY: the kernel writes at most `size` bytes into the buffer.
        let got = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if got != 0 || size < 4 {
            return Vec::new();
        }
        buffer.truncate(size);
        let count = i32::from_ne_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]).max(0);
        let mut rest = &buffer[4..];
        // The program's path, then NULs.
        let Some(end) = rest.iter().position(|&byte| byte == 0) else {
            return Vec::new();
        };
        rest = &rest[end..];
        let start = rest
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(rest.len());
        rest = &rest[start..];
        rest.split(|&byte| byte == 0)
            .take(count as usize)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect()
    }

    fn rusage(pid: u32) -> Option<libc::rusage_info_v4> {
        let mut usage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: the kernel fills a rusage_info_v4 for RUSAGE_INFO_V4.
        let got = unsafe {
            libc::proc_pid_rusage(
                pid as c_int,
                libc::RUSAGE_INFO_V4,
                usage.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        // SAFETY: zeroed, then filled on success.
        (got == 0).then(|| unsafe { usage.assume_init() })
    }

    /// Mach time units in nanoseconds (125/3 on Apple silicon, 1/1 on Intel).
    #[allow(deprecated)]
    fn nanoseconds(ticks: u64) -> u64 {
        static BASE: OnceLock<(u64, u64)> = OnceLock::new();
        let (numer, denom) = *BASE.get_or_init(|| {
            let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
            // SAFETY: the kernel fills info.
            unsafe { libc::mach_timebase_info(&mut info) };
            if info.denom == 0 {
                (1, 1)
            } else {
                (u64::from(info.numer), u64::from(info.denom))
            }
        });
        (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
    }

    fn sysctl<T>(name: &str) -> Option<T> {
        let name = CString::new(name).ok()?;
        let mut value = MaybeUninit::<T>::zeroed();
        let mut size = size_of::<T>();
        // SAFETY: the kernel writes at most `size` bytes into value.
        let got = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: zeroed, then filled.
        (got == 0).then(|| unsafe { value.assume_init() })
    }

    pub fn pressure() -> Pressure {
        match sysctl::<c_int>("kern.memorystatus_vm_pressure_level") {
            Some(4) => Pressure::Critical,
            Some(2) => Pressure::Warning,
            _ => Pressure::Normal,
        }
    }

    /// The Mac's memory, what is used as Activity Monitor's Memory Used counts it (app memory,
    /// wired, and compressed), and compressed; bytes.
    #[allow(deprecated)]
    fn memory() -> (u64, u64, u64) {
        let total = sysctl::<u64>("hw.memsize").unwrap_or(0);
        let host = host();
        let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = (size_of::<libc::vm_statistics64>() / size_of::<libc::integer_t>())
            as libc::mach_msg_type_number_t;
        // SAFETY: the kernel writes at most `count` integers into stats.
        let got = unsafe {
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                stats.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if got != libc::KERN_SUCCESS {
            return (total, 0, 0);
        }
        // SAFETY: zeroed, then filled.
        let stats = unsafe { stats.assume_init() };
        // SAFETY: sysconf takes nothing else.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
        let app =
            u64::from(stats.internal_page_count).saturating_sub(u64::from(stats.purgeable_count));
        let wired = u64::from(stats.wire_count);
        let compressed = u64::from(stats.compressor_page_count);
        (total, (app + wired + compressed) * page, compressed * page)
    }

    fn swap() -> (u64, u64) {
        sysctl::<libc::xsw_usage>("vm.swapusage")
            .map(|usage| (usage.xsu_used, usage.xsu_total))
            .unwrap_or((0, 0))
    }

    /// `CFBundleIdentifier` from the app's Info.plist, which may be binary, so `plutil` reads it.
    pub fn bundle_id(bundle: &Path) -> Option<String> {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
            .arg(bundle.join("Contents/Info.plist"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn_locked()
            .and_then(std::process::Child::wait_with_output)
            .ok()?;
        let id = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        (output.status.success() && !id.is_empty()).then_some(id)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A job launchd holds, a real `sleep` its shell left behind, reads at its working
        /// folder's new name once that is renamed, and at its last name once it is deleted.
        #[test]
        fn what_launchd_holds_reads_its_working_folder_as_it_is_now() {
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path().canonicalize().unwrap();
            let (ml, renamed) = (root.join("ml"), root.join("ml-old"));
            std::fs::create_dir(&ml).unwrap();
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "sleep 60 </dev/null >/dev/null 2>&1 & echo $!"])
                .current_dir(&ml)
                .output_locked()
                .unwrap();
            let pid: u32 = String::from_utf8(out.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            struct Ends(u32);
            impl Drop for Ends {
                fn drop(&mut self) {
                    // SAFETY: signals only the `sleep` this test started.
                    unsafe { libc::kill(self.0 as libc::pid_t, libc::SIGKILL) };
                }
            }
            let _ends = Ends(pid);
            let mut known = HashMap::new();
            let mut job = || {
                let mut procs = read(&mut known).processes;
                super::super::mark_gone(&mut procs);
                procs.into_iter().find(|proc| proc.pid == pid).unwrap()
            };
            let first = job();
            assert_eq!((first.ppid, first.cwd.as_deref()), (1, Some(&*ml)));
            assert!(!first.cwd_deleted, "{first:?}");
            std::fs::rename(&ml, &renamed).unwrap();
            let moved = job();
            assert_eq!(moved.cwd.as_deref(), Some(&*renamed));
            assert!(!moved.cwd_deleted, "{moved:?}");
            std::fs::remove_dir(&renamed).unwrap();
            let deleted = job();
            assert_eq!(deleted.cwd.as_deref(), Some(&*renamed));
            assert!(deleted.cwd_deleted, "{deleted:?}");
        }

        /// This test's own process, with its arguments, footprint, and CPU time; and the Mac's
        /// memory.
        #[test]
        fn it_reads_this_process_and_the_macs_memory() {
            let reading = read(&mut HashMap::new());
            let me = (reading.processes.iter())
                .find(|proc| proc.pid == std::process::id())
                .expect("this process is listed");
            assert!(me.mine && me.start > 0 && me.ppid > 0, "{me:?}");
            assert!(me.footprint > 0 && me.cpu_ns > 0, "{me:?}");
            assert!(
                !me.args.is_empty() && me.exe.is_some() && me.cwd.is_some(),
                "{me:?}"
            );
            assert_eq!(started(me.pid), Some(me.start));
            assert!(reading.total > 0 && reading.used > 0 && reading.used <= reading.total);
            assert!(reading.processes.iter().any(|proc| !proc.mine));
            let cpu = reading.cpu.expect("the Mac's CPU counters");
            assert!(
                cpu.cores > 0 && cpu.total > 0 && cpu.busy <= cpu.total,
                "{cpu:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_id_kill_cant_name_as_one_process_never_runs() {
        assert_eq!(pid_t(0), None);
        assert_eq!(pid_t(u32::MAX), None);
        assert_eq!(pid_t(i32::MAX as u32 + 1), None);
        assert_eq!(pid_t(42), Some(42));
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("processes.json");
        std::fs::write(
            &file,
            r#"{"processes":[{"pid":4294967295,"ppid":1,"start":5},{"pid":0,"start":6}]}"#,
        )
        .unwrap();
        assert_eq!(started_in(Some(&file), 4_294_967_295), None);
        assert_eq!(started_in(Some(&file), 0), None);
    }
    #[test]
    fn a_process_launchd_holds_is_gone_once_its_folder_or_its_scripts_folder_is_deleted() {
        use crate::memory::groups::tests::proc;
        let folder = tempfile::tempdir().unwrap();
        let here = folder.path().join("work");
        std::fs::create_dir(&here).unwrap();
        let here = here.to_str().unwrap();
        let script = format!("{here}/stand-in");
        let mut procs = vec![
            proc(10, 1, &["/bin/sleep", "600"], here),
            proc(11, 1, &["/bin/sh", &script, "store"], "/"),
            // A login daemon working in `/`, and a shell given a command, not a script.
            proc(12, 1, &["/usr/local/bin/syncd"], "/"),
            proc(13, 1, &["/bin/sh", "-c", "sleep 600"], "/"),
            // Not launchd's: a terminal's shell still holds it.
            proc(14, 20, &["/bin/sleep", "600"], here),
        ];
        mark_gone(&mut procs);
        let gone = |procs: &[Proc]| {
            (procs.iter())
                .map(|proc| (proc.pid, proc.cwd_deleted, proc.script_folder_missing))
                .filter(|&(_, cwd, script)| cwd || script)
                .collect::<Vec<_>>()
        };
        assert_eq!(gone(&procs), [], "{procs:?}");
        std::fs::remove_dir(here).unwrap();
        mark_gone(&mut procs);
        // 10 works in the deleted folder; 11 works in `/`, only its script's folder deleted.
        assert_eq!(gone(&procs), [(10, true, false), (11, false, true)]);
    }

    /// `mv ml ml-old` while a job launchd holds runs there: macOS reports its working folder at
    /// the new name (the `mac` test below), so the folder isn't deleted. A script named by a path
    /// relative to it is found there too; one named by its old absolute path reads as missing,
    /// the weaker evidence, which leaves a busy job Check first (`verdict::judge`).
    #[test]
    fn a_renamed_working_folder_is_not_deleted() {
        use crate::memory::groups::tests::proc;
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("ml");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("train.py"), "").unwrap();
        let script = old.join("train.py");
        let (old, script) = (old.to_str().unwrap(), script.to_str().unwrap());
        let mut procs = vec![
            proc(10, 1, &["/usr/bin/python3", "train.py"], old),
            proc(11, 1, &["/usr/bin/python3", script], old),
        ];
        mark_gone(&mut procs);
        let new = folder.path().join("ml-old");
        std::fs::rename(old, &new).unwrap();
        for proc in &mut procs {
            proc.cwd = Some(new.clone());
        }
        mark_gone(&mut procs);
        let marks: Vec<_> = (procs.iter())
            .map(|proc| (proc.pid, proc.cwd_deleted, proc.script_folder_missing))
            .collect();
        assert_eq!(marks, [(10, false, false), (11, false, true)]);
    }

    /// A server launchd holds, given a preload module by package path (`node -r dotenv/config`),
    /// its folder and its script present: the module isn't its script.
    #[test]
    fn an_options_value_is_not_the_script() {
        use crate::memory::groups::tests::proc;
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("server.js"), "").unwrap();
        let app = app.to_str().unwrap();
        let server = format!("{app}/server.js");
        let mut procs = vec![
            proc(
                80,
                1,
                &["/opt/homebrew/bin/node", "-r", "dotenv/config", &server],
                app,
            ),
            proc(81, 1, &["node", "--import", "tsx/esm", "server.js"], app),
            proc(
                82,
                1,
                &["python3", "-W", "ignore::x/y", "-X", "dev/z", &server],
                app,
            ),
            proc(83, 1, &["ruby", "-I", "lib/x", "-r", "a/b", &server], app),
            proc(84, 1, &["node", "--require=dotenv/config", &server], app),
        ];
        mark_gone(&mut procs);
        assert!(
            (procs.iter()).all(|proc| !proc.cwd_deleted && !proc.script_folder_missing),
            "{procs:?}"
        );
    }
}
