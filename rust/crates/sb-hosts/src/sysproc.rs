//! Process plumbing for the host transports.
//!
//! Ports `host/sysproc_unix.go`, `host/sysproc_windows.go` and the parts of `sys/` that the
//! transports need (`load.go`, `loadparse.go`, `load_{darwin,linux,unix}.go`,
//! `proctable_{darwin,linux}.go`, `command_unix.go`).
//!
//! `sb-sys` is the canonical home of the `sys/` port. Load parsing/reading and process-group
//! start delegate to it through the `From` conversions below, so the wire types in
//! [`crate::types`] keep their Go-exact JSON shape. Three helpers stay local on purpose because
//! they must match Go bit-for-bit where `sb_sys` differs:
//! - [`parse_procs`] keeps rows whose command is `/` (Go `filepath.Base`), which `sb_sys` drops;
//! - [`tree_usage`] walks children in `ps` order, so ties for the busiest child resolve like Go;
//! - [`kill_tree`]/[`end_trees`] read the kernel process table (libproc on macOS, `/proc` on
//!   Linux) every round as Go does, instead of spawning `ps`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver};
use parking_lot::Mutex;

use crate::types::{Load, ProcStat, Usage};

// ---------------------------------------------------------------------------------------------
// host/sysproc_{unix,windows}.go
// ---------------------------------------------------------------------------------------------

/// Go `ownGroup`: puts the child in its own process group (Unix only).
pub fn own_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Go `shellCmd`: a command that runs `script` in this machine's shell.
pub fn shell_cmd(script: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!("/d /s /c \"{script}\""));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        cmd
    }
}

/// Go `ownedByMe`.
pub fn owned_by_me(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.uid() == unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// Go `processAlive`.
pub fn process_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        if unsafe { libc::kill(pid, 0) } == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// Go `sys.StartProcess`: starts `cmd` in its own process group, at a lower priority when `low`
/// (delegates to `sb_sys` on Unix).
pub fn start_process(cmd: &mut Command, low: bool) -> io::Result<Child> {
    #[cfg(unix)]
    {
        sb_sys::start_process(cmd, low)
    }
    #[cfg(not(unix))]
    {
        let _ = low;
        cmd.spawn()
    }
}

// ---------------------------------------------------------------------------------------------
// sys/command_unix.go: KillTree / EndTrees and the process table
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ProcEntry {
    ppid: i32,
    pgid: i32,
    zombie: bool,
}

#[cfg(target_os = "linux")]
fn process_table() -> Option<HashMap<i32, ProcEntry>> {
    let dirs = std::fs::read_dir("/proc").ok()?;
    let mut table = HashMap::new();
    for d in dirs.flatten() {
        let name = d.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        let Ok(b) = std::fs::read(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let start = b.iter().rposition(|&c| c == b')').map_or(0, |i| i + 1);
        let rest = String::from_utf8_lossy(&b[start..]);
        let f: Vec<&str> = rest.split_whitespace().collect();
        if f.len() < 3 {
            continue;
        }
        let ppid = f[1].parse().unwrap_or(0);
        let pgid = f[2].parse().unwrap_or(0);
        table.insert(
            pid,
            ProcEntry {
                ppid,
                pgid,
                zombie: f[0].starts_with('Z'),
            },
        );
    }
    Some(table)
}

#[cfg(target_os = "macos")]
fn process_table() -> Option<HashMap<i32, ProcEntry>> {
    use std::mem::{size_of, MaybeUninit};
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut pids: Vec<libc::c_int> = vec![0; n as usize + 64];
    let got = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<libc::c_int>()) as libc::c_int,
        )
    };
    if got <= 0 {
        return None;
    }
    pids.truncate(got as usize);
    let mut table = HashMap::with_capacity(pids.len());
    for pid in pids {
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let r = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if r != size {
            continue;
        }
        let info = unsafe { info.assume_init() };
        table.insert(
            pid,
            ProcEntry {
                ppid: info.pbi_ppid as i32,
                pgid: info.pbi_pgid as i32,
                zombie: info.pbi_status == libc::SZOMB,
            },
        );
    }
    Some(table)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process_table() -> Option<HashMap<i32, ProcEntry>> {
    None
}

/// Go `sys.KillTree`: ends a process, its descendants and their process groups at once.
pub fn kill_tree(pid: i32) {
    end_trees(&[pid], Duration::ZERO);
}

/// Go `sys.EndTrees`: SIGTERM to each tree, then SIGKILL to whatever is left after `grace`.
#[cfg(unix)]
pub fn end_trees(pids: &[i32], grace: Duration) {
    if pids.is_empty() {
        return;
    }
    let mut tree: HashSet<i32> = pids.iter().copied().collect();
    let own = unsafe { libc::getpgrp() };
    let mut termed: HashSet<i32> = HashSet::new();
    let deadline = Instant::now() + grace;
    loop {
        let live = live_tree(&mut tree);
        if live.is_empty() {
            return;
        }
        let sig = if Instant::now() < deadline {
            libc::SIGTERM
        } else {
            libc::SIGKILL
        };
        for (&pid, &pgid) in &live {
            if pgid <= 1 || pgid == own {
                if sig == libc::SIGKILL || !termed.contains(&-pid) {
                    termed.insert(-pid);
                    unsafe {
                        libc::kill(pid, sig);
                    }
                }
            } else if sig == libc::SIGKILL || !termed.contains(&pgid) {
                termed.insert(pgid);
                unsafe {
                    libc::kill(-pgid, sig);
                }
            }
        }
        if sig == libc::SIGKILL {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(unix))]
pub fn end_trees(pids: &[i32], _grace: Duration) {
    for pid in pids {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .output();
    }
}

#[cfg(unix)]
fn live_tree(tree: &mut HashSet<i32>) -> HashMap<i32, i32> {
    let mut live = HashMap::new();
    let Some(table) = process_table() else {
        for &pid in tree.iter() {
            if unsafe { libc::kill(pid, 0) } == 0 {
                live.insert(pid, pid);
            }
        }
        return live;
    };
    let mut grew = true;
    while grew {
        grew = false;
        for (&pid, e) in &table {
            if !tree.contains(&pid) && tree.contains(&e.ppid) {
                tree.insert(pid);
                grew = true;
            }
        }
    }
    for &pid in tree.iter() {
        if let Some(e) = table.get(&pid) {
            if !e.zombie {
                live.insert(pid, e.pgid);
            }
        }
    }
    live
}

// ---------------------------------------------------------------------------------------------
// Reaper: race-free waiting and signalling for a spawned child
// ---------------------------------------------------------------------------------------------

/// Owns a spawned [`Child`], reaps it on a background thread and only ever signals it while it
/// is known to be unreaped (so a recycled pid is never hit). Plays the role of Go's
/// `*os.Process` + `cmd.Wait()` pair.
pub struct Reaper {
    pid: u32,
    child: Mutex<Child>,
    status: Mutex<Option<Result<ExitStatus, String>>>,
    done: Receiver<()>,
}

impl Reaper {
    /// Takes ownership of `child` (its stdio handles should already be taken) and starts reaping.
    pub fn new(child: Child) -> Arc<Self> {
        let (tx, rx) = bounded::<()>(0);
        let r = Arc::new(Reaper {
            pid: child.id(),
            child: Mutex::new(child),
            status: Mutex::new(None),
            done: rx,
        });
        let w = r.clone();
        thread::Builder::new()
            .name(format!("reap-{}", r.pid))
            .spawn(move || {
                let mut nap = Duration::from_millis(1);
                loop {
                    {
                        let mut c = w.child.lock();
                        match c.try_wait() {
                            Ok(Some(st)) => {
                                *w.status.lock() = Some(Ok(st));
                                break;
                            }
                            Ok(None) => {}
                            Err(e) => {
                                *w.status.lock() = Some(Err(format!("wait: {e}")));
                                break;
                            }
                        }
                    }
                    thread::sleep(nap);
                    nap = (nap * 2).min(Duration::from_millis(25));
                }
                drop(tx);
            })
            .expect("spawn reaper thread");
        r
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// A receiver that disconnects (never yields a value) once the child has been reaped.
    pub fn done(&self) -> Receiver<()> {
        self.done.clone()
    }

    pub fn exited(&self) -> bool {
        self.status.lock().is_some()
    }

    /// Blocks until the child has been reaped and returns its status.
    pub fn wait(&self) -> Result<ExitStatus, String> {
        let _ = self.done.recv();
        self.status
            .lock()
            .clone()
            .unwrap_or_else(|| Err("wait: no status".into()))
    }

    /// The status, if the child has been reaped.
    pub fn status(&self) -> Option<Result<ExitStatus, String>> {
        self.status.lock().clone()
    }

    /// Runs `f(pid)` while the child is guaranteed not to have been reaped yet.
    /// Returns `false` without calling `f` when it already ended.
    pub fn with_live(&self, f: impl FnOnce(u32)) -> bool {
        let mut c = self.child.lock();
        match c.try_wait() {
            Ok(None) => {
                f(self.pid);
                true
            }
            _ => false,
        }
    }

    /// Sends `sig` to the child if it still runs. Returns whether the signal was delivered.
    #[cfg(unix)]
    pub fn signal(&self, sig: i32) -> bool {
        let mut ok = false;
        self.with_live(|pid| ok = unsafe { libc::kill(pid as i32, sig) } == 0);
        ok
    }

    /// Go `Process.Kill`.
    pub fn kill(&self) {
        let mut c = self.child.lock();
        if let Ok(None) = c.try_wait() {
            let _ = c.kill();
        }
    }

    /// Go `endProcess`: SIGTERM, falling back to a hard kill when the signal cannot be sent.
    pub fn end(&self) {
        #[cfg(unix)]
        {
            if !self.signal(libc::SIGTERM) {
                self.kill();
            }
        }
        #[cfg(not(unix))]
        self.kill();
    }
}

/// Exit code as Go's `ExitError.ExitCode()` reports it (-1 for a signal).
pub fn exit_code(st: &ExitStatus) -> i32 {
    st.code().unwrap_or(-1)
}

/// Go's `ExitError.Error()` text for a non-zero exit status.
pub fn exit_text(st: &ExitStatus) -> String {
    if let Some(code) = st.code() {
        return format!("exit status {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return format!("signal: {}", signal_name(sig));
        }
    }
    "exit status -1".into()
}

#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGHUP => "hangup".into(),
        libc::SIGINT => "interrupt".into(),
        libc::SIGQUIT => "quit".into(),
        libc::SIGABRT => "abort trap".into(),
        libc::SIGKILL => "killed".into(),
        libc::SIGSEGV => "segmentation fault".into(),
        libc::SIGPIPE => "broken pipe".into(),
        libc::SIGALRM => "alarm clock".into(),
        libc::SIGTERM => "terminated".into(),
        n => format!("signal {n}"),
    }
}

// ---------------------------------------------------------------------------------------------
// sys/load.go + sys/loadparse.go
// ---------------------------------------------------------------------------------------------

/// Go `filepath.Base` (Unix flavour).
fn go_base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    match t.rfind('/') {
        Some(i) => t[i + 1..].to_string(),
        None => t.to_string(),
    }
}

/// Go `sys.ParseProcs`: parses `ps -A -o pid=,ppid=,%cpu=,rss=,comm=`.
pub fn parse_procs(out: &str) -> Vec<ProcStat> {
    let mut rows = Vec::new();
    for line in out.split('\n') {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 {
            continue;
        }
        let (Ok(pid), Ok(ppid), Ok(cpu), Ok(rss)) = (
            f[0].parse::<i32>(),
            f[1].parse::<i32>(),
            f[2].parse::<f64>(),
            f[3].parse::<i64>(),
        ) else {
            continue;
        };
        let comm = go_base(f[4..].join(" ").trim_matches(|c| c == '(' || c == ')'));
        rows.push(ProcStat {
            pid,
            ppid,
            cpu,
            rss,
            comm,
        });
    }
    rows
}

/// Go `sys.TreeUsage`: CPU and memory of `root` and its descendants, plus the busiest descendant.
pub fn tree_usage(procs: &[ProcStat], root: i32) -> Usage {
    let mut kids: HashMap<i32, Vec<&ProcStat>> = HashMap::new();
    let mut me: Option<&ProcStat> = None;
    for p in procs {
        kids.entry(p.ppid).or_default().push(p);
        if p.pid == root {
            me = Some(p);
        }
    }
    let mut u = Usage::default();
    let Some(me) = me else {
        return u;
    };
    let mut top_cpu = -1.0f64;
    let mut seen = HashSet::new();
    fn walk<'a>(
        p: &'a ProcStat,
        depth: usize,
        kids: &HashMap<i32, Vec<&'a ProcStat>>,
        u: &mut Usage,
        top_cpu: &mut f64,
        seen: &mut HashSet<*const ProcStat>,
    ) {
        if !seen.insert(p as *const ProcStat) {
            return;
        }
        u.cpu += p.cpu;
        u.rss += p.rss;
        if depth > 0 && p.cpu > *top_cpu {
            *top_cpu = p.cpu;
            u.top = p.comm.clone();
        }
        if let Some(ks) = kids.get(&p.pid) {
            for k in ks {
                walk(k, depth + 1, kids, u, top_cpu, seen);
            }
        }
    }
    walk(me, 0, &kids, &mut u, &mut top_cpu, &mut seen);
    u
}

impl From<sb_sys::Load> for Load {
    fn from(l: sb_sys::Load) -> Self {
        Load {
            load1: l.load1,
            load5: l.load5,
            load15: l.load15,
            cores: l.cores as i32,
            mem_free: l.mem_free,
            pressure: l.pressure,
            swap: l.swap,
            by_cpu: l.by_cpu,
            cpu_busy: l.cpu_busy,
        }
    }
}

impl From<Load> for sb_sys::Load {
    fn from(l: Load) -> Self {
        sb_sys::Load {
            load1: l.load1,
            load5: l.load5,
            load15: l.load15,
            cores: l.cores.max(0) as usize,
            mem_free: l.mem_free,
            pressure: l.pressure,
            swap: l.swap,
            by_cpu: l.by_cpu,
            cpu_busy: l.cpu_busy,
        }
    }
}

impl From<sb_sys::Usage> for Usage {
    fn from(u: sb_sys::Usage) -> Self {
        Usage {
            cpu: u.cpu,
            rss: u.rss,
            top: u.top,
        }
    }
}

impl From<Usage> for sb_sys::Usage {
    fn from(u: Usage) -> Self {
        sb_sys::Usage {
            cpu: u.cpu,
            rss: u.rss,
            top: u.top,
        }
    }
}

impl From<sb_sys::Proc> for ProcStat {
    fn from(p: sb_sys::Proc) -> Self {
        ProcStat {
            pid: p.pid,
            ppid: p.ppid,
            cpu: p.cpu,
            rss: p.rss,
            comm: p.comm,
        }
    }
}

impl From<ProcStat> for sb_sys::Proc {
    fn from(p: ProcStat) -> Self {
        sb_sys::Proc {
            pid: p.pid,
            ppid: p.ppid,
            cpu: p.cpu,
            rss: p.rss,
            comm: p.comm,
        }
    }
}

/// Go `sys.ParseProcLoad`: `/proc/loadavg` and `/proc/meminfo` (delegates to `sb_sys`).
pub fn parse_proc_load(cores: i32, loadavg: &str, meminfo: &str) -> Load {
    sb_sys::parse_proc_load(cores.max(0) as usize, loadavg, meminfo).into()
}

/// Go `sys.ParseSysctlLoad`: macOS `sysctl -n` answers (delegates to `sb_sys`).
pub fn parse_sysctl_load(cores: i32, loadavg: &str, level: &str, pressure: &str, swap: &str) -> Load {
    sb_sys::parse_sysctl_load(cores.max(0) as usize, loadavg, level, pressure, swap).into()
}

/// Go `runtime.NumCPU`.
pub fn num_cpu() -> i32 {
    thread::available_parallelism()
        .map(|n| n.get() as i32)
        .unwrap_or(1)
}

/// Go `sys.ReadLoad` (delegates to `sb_sys`).
pub fn read_load() -> Load {
    sb_sys::read_load().into()
}

/// Go `sys.ReadProcs`: `ps -A -o pid=,ppid=,%cpu=,rss=,comm=` through [`parse_procs`].
pub fn read_procs() -> Vec<ProcStat> {
    #[cfg(unix)]
    {
        match Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,%cpu=,rss=,comm="])
            .output()
        {
            Ok(o) if o.status.success() => parse_procs(&String::from_utf8_lossy(&o.stdout)),
            _ => Vec::new(),
        }
    }
    #[cfg(not(unix))]
    {
        Vec::new()
    }
}

/// Whether `p` is a regular, executable file (Go: `!st.IsDir() && st.Mode()&0o111 != 0`).
pub(crate) fn is_executable(p: &Path) -> bool {
    let Ok(st) = std::fs::metadata(p) else {
        return false;
    };
    if st.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        st.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_procs_reads_ps_rows_and_skips_noise() {
        let out = "  PID  PPID %CPU RSS COMM\n  10 1 1.5 100 /usr/bin/zsh\n 11 10 3.0 50 (sleep)\n 12 10 0.5 70 my tool\nbad\n";
        let p = parse_procs(out);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].comm, "zsh");
        assert_eq!(p[1].comm, "sleep");
        assert_eq!(p[2].comm, "my tool");
        assert_eq!((p[1].pid, p[1].ppid, p[1].rss), (11, 10, 50));
    }

    #[test]
    fn tree_usage_sums_descendants_and_names_the_busiest() {
        let p = parse_procs("10 1 1.0 100 sh\n11 10 3.0 50 node\n12 11 5.0 25 rg\n13 1 9.0 1 other\n");
        let u = tree_usage(&p, 10);
        assert_eq!(u.cpu, 9.0);
        assert_eq!(u.rss, 175);
        assert_eq!(u.top, "rg");
        assert_eq!(tree_usage(&p, 99), Usage::default());
        assert_eq!(tree_usage(&p, 12).top, "");
    }

    #[test]
    fn load_parsers_match_go() {
        let l = parse_proc_load(
            4,
            "1.50 1.00 0.50 1/100 1",
            "MemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 2048 kB\nSwapFree: 1024 kB\n",
        );
        assert_eq!((l.cores, l.load1, l.load5, l.load15), (4, 1.5, 1.0, 0.5));
        assert_eq!(l.mem_free, 25);
        assert_eq!(l.swap, "1.00M");
        let m = parse_sysctl_load(
            8,
            "{ 2.00 1.00 1.00 }\n",
            "40\n",
            "1\n",
            "total = 1024.00M  used = 10.00M  free = 1014.00M",
        );
        assert_eq!((m.cores, m.load1, m.mem_free, m.pressure), (8, 2.0, 40, 1));
        assert_eq!(m.swap, "10.00M");
    }

    #[test]
    fn read_load_and_procs_see_this_machine() {
        let l = read_load();
        assert!(l.cores >= 1);
        let procs = read_procs();
        let me = std::process::id() as i32;
        assert!(procs.iter().any(|p| p.pid == me), "ps did not list this test");
    }

    #[cfg(unix)]
    #[test]
    fn kill_tree_ends_children_in_other_groups() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 60 & sleep 60 & wait"]);
        let child = start_process(&mut cmd, true).unwrap();
        let r = Reaper::new(child);
        thread::sleep(Duration::from_millis(200));
        let pid = r.pid() as i32;
        let kids: Vec<i32> = read_procs()
            .into_iter()
            .filter(|p| p.ppid == pid)
            .map(|p| p.pid)
            .collect();
        assert_eq!(kids.len(), 2, "children not started");
        r.with_live(|pid| kill_tree(pid as i32));
        let st = r.wait().unwrap();
        assert!(!st.success());
        thread::sleep(Duration::from_millis(100));
        for k in kids {
            assert!(!process_alive(k) || is_zombie(k), "child {k} survived");
        }
    }

    #[cfg(unix)]
    fn is_zombie(pid: i32) -> bool {
        process_table()
            .and_then(|t| t.get(&pid).copied())
            .is_none_or(|e| e.zombie)
    }

    #[test]
    fn a_reaper_never_signals_an_ended_child() {
        let child = Command::new("true").spawn().unwrap();
        let r = Reaper::new(child);
        assert!(r.wait().unwrap().success());
        assert!(!r.with_live(|_| panic!("signalled a reaped child")));
        r.kill();
        r.end();
    }

    #[test]
    fn shell_cmd_and_go_base() {
        let out = shell_cmd("echo wake").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "wake");
        assert_eq!(go_base("/a/b/"), "b");
        assert_eq!(go_base(""), ".");
        assert_eq!(go_base("///"), "/");
        assert!(process_alive(std::process::id() as i32));
    }
}
