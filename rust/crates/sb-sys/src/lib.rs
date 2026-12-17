use std::{
    collections::{HashMap, HashSet},
    fmt, fs, io,
    path::Path,
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};
#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub cpu: f64,
    pub rss: i64,
    pub comm: String,
}
pub fn parse_procs(out: &str) -> Vec<Proc> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<_> = l.split_whitespace().collect();
            if f.len() < 5 {
                return None;
            }
            let trimmed = f[4..].join(" ");
            let trimmed = trimmed.trim_matches(['(', ')']);
            let comm = Path::new(trimmed)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| trimmed.to_owned());
            Some(Proc {
                pid: f[0].parse().ok()?,
                ppid: f[1].parse().ok()?,
                cpu: f[2].parse().ok()?,
                rss: f[3].parse().ok()?,
                comm,
            })
        })
        .collect()
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: f64,
    pub rss: i64,
    pub top: String,
}
pub fn tree_usage(procs: &[Proc], root: i32) -> Usage {
    let mut u = Usage::default();
    let mut seen = HashSet::new();
    let mut todo = vec![root];
    let mut top = -1.;
    while let Some(pid) = todo.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(p) = procs.iter().find(|p| p.pid == pid) {
            u.cpu += p.cpu;
            u.rss += p.rss;
            if pid != root && p.cpu > top {
                top = p.cpu;
                u.top = p.comm.clone()
            }
            todo.extend(procs.iter().filter(|p| p.ppid == pid).map(|p| p.pid));
        }
    }
    u
}
#[derive(Clone, Debug, Default)]
pub struct Load {
    pub load1: f64,
    pub load5: f64,
    pub load15: f64,
    pub cores: usize,
    pub mem_free: i32,
    pub pressure: i32,
    pub swap: String,
    pub by_cpu: bool,
    pub cpu_busy: f64,
}
impl Load {
    pub fn overloaded(&self) -> bool {
        (if self.by_cpu {
            self.cpu_busy >= 95.
        } else {
            self.load1 > 2. * self.cores as f64
        }) || self.pressure >= 4
            || (self.mem_free > 0 && self.mem_free < 12)
    }
    pub fn calm(&self) -> bool {
        (if self.by_cpu {
            self.cpu_busy < 80.
        } else {
            self.load1 <= 1.25 * self.cores as f64
        }) && self.pressure < 4
            && (self.mem_free == 0 || self.mem_free >= 20)
    }
}
impl fmt::Display for Load {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.by_cpu {
            write!(f, "CPU {:.0}% busy on {} cores", self.cpu_busy, self.cores)?
        } else {
            write!(
                f,
                "load {:.0} now, {:.0} over 5 minutes, on {} cores",
                self.load1, self.load5, self.cores
            )?
        }
        if self.mem_free > 0 {
            write!(f, ", {}% of memory free", self.mem_free)?
        }
        if self.pressure >= 4 {
            write!(f, ", memory pressure critical")?
        } else if self.pressure == 2 {
            write!(f, ", memory pressure warning")?
        }
        if !self.swap.is_empty() {
            write!(f, ", {} of swap used", self.swap)?
        }
        Ok(())
    }
}
#[derive(Default)]
pub struct LoadWatch {
    pub over: usize,
    pub calm: usize,
    pub alerted: bool,
}
impl LoadWatch {
    pub fn step(&mut self, s: &Load) -> String {
        if s.overloaded() {
            self.over += 1;
            self.calm = 0
        } else if s.calm() {
            self.over = 0;
            self.calm += 1
        } else {
            self.over = 0;
            self.calm = 0
        }
        if !self.alerted && self.over >= 2 {
            self.alerted = true;
            return format!("The machine is overloaded: {s}.");
        }
        if self.alerted && self.calm >= 2 {
            self.alerted = false;
            return format!("The machine has recovered: {s}.");
        }
        String::new()
    }
}
fn loads(cores: usize, text: &str) -> Load {
    let v: Vec<f64> = text
        .trim()
        .trim_matches(['{', '}', ' '])
        .split_whitespace()
        .take(3)
        .map(|x| x.parse().unwrap_or(0.))
        .collect();
    let mut s = Load {
        cores,
        ..Default::default()
    };
    if v.len() == 3 {
        s.load1 = v[0];
        s.load5 = v[1];
        s.load15 = v[2]
    }
    s
}
pub fn parse_proc_load(cores: usize, loadavg: &str, meminfo: &str) -> Load {
    let mut s = loads(cores, loadavg);
    let m: HashMap<_, i64> = meminfo
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k, v.split_whitespace().next()?.parse().unwrap_or(0)))
        })
        .collect();
    let get = |k| *m.get(k).unwrap_or(&0);
    if get("MemTotal") > 0 {
        s.mem_free = (get("MemAvailable") * 100 / get("MemTotal")) as i32
    }
    if get("SwapTotal") > 0 {
        s.swap = format!(
            "{:.2}M",
            (get("SwapTotal") - get("SwapFree")) as f64 / 1024.
        )
    }
    s
}
pub fn parse_sysctl_load(
    cores: usize,
    loadavg: &str,
    level: &str,
    pressure: &str,
    swap: &str,
) -> Load {
    let mut s = loads(cores, loadavg);
    s.mem_free = level.trim().parse().unwrap_or(0);
    s.pressure = pressure.trim().parse().unwrap_or(0);
    let v: Vec<_> = swap.split_whitespace().collect();
    if v.len() >= 6 && v[3] == "used" {
        s.swap = v[5].strip_prefix('=').unwrap_or(v[5]).into()
    }
    s
}
pub fn command(name: &str, args: &[&str]) -> Command {
    let mut c = Command::new(name);
    c.args(args);
    c
}
pub fn read_procs() -> Vec<Proc> {
    command("ps", &["-A", "-o", "pid=,ppid=,%cpu=,rss=,comm="])
        .output()
        .map(|o| parse_procs(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}
pub fn read_load() -> Load {
    let cores = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    #[cfg(target_os = "linux")]
    return parse_proc_load(
        cores,
        &fs::read_to_string("/proc/loadavg").unwrap_or_default(),
        &fs::read_to_string("/proc/meminfo").unwrap_or_default(),
    );
    #[cfg(not(target_os = "linux"))]
    {
        let sysctl = |n| {
            command("sysctl", &["-n", n])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        };
        parse_sysctl_load(
            cores,
            &sysctl("vm.loadavg"),
            &sysctl("kern.memorystatus_level"),
            &sysctl("kern.memorystatus_vm_pressure_level"),
            &sysctl("vm.swapusage"),
        )
    }
}
#[derive(Clone, Copy, Default)]
pub struct CgroupSample {
    pub usage: Duration,
    pub at: Option<Instant>,
}
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";
pub fn read_cgroup_load(prev: CgroupSample, host: Load) -> Option<(Load, CgroupSample)> {
    read_cgroup_load_at(Path::new(CGROUP_ROOT), prev, host)
}
pub fn read_cgroup_load_at(
    root: &Path,
    prev: CgroupSample,
    mut l: Load,
) -> Option<(Load, CgroupSample)> {
    let read = |n| {
        fs::read_to_string(root.join(n))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let cpu = read("cpu.max");
    let mem = read("memory.max");
    let cl = !cpu.is_empty() && !cpu.starts_with("max");
    let ml = !mem.is_empty() && mem != "max";
    if !cl && !ml {
        return None;
    }
    let num = |s: &str| s.parse::<f64>().unwrap_or(0.);
    let mut cpus = 1.;
    if cl {
        l.load1 = 0.;
        l.load5 = 0.;
        l.load15 = 0.;
        l.cores = 1;
        l.by_cpu = false;
        l.cpu_busy = 0.;
        let v: Vec<_> = cpu.split_whitespace().collect();
        if v.len() == 2 && num(v[0]) > 0. && num(v[1]) > 0. {
            cpus = num(v[0]) / num(v[1]);
            l.cores = (cpus.ceil() as usize).max(1)
        }
    }
    let mut now = CgroupSample::default();
    for line in read("cpu.stat").lines() {
        if let Some(v) = line.strip_prefix("usage_usec ") {
            now = CgroupSample {
                usage: Duration::from_micros(v.parse().unwrap_or(0)),
                at: Some(Instant::now()),
            }
        }
    }
    if cl {
        if let (Some(a), Some(b)) = (prev.at, now.at) {
            if b > a {
                l.by_cpu = true;
                l.cpu_busy = (100. * (now.usage.as_secs_f64() - prev.usage.as_secs_f64())
                    / ((b - a).as_secs_f64() * cpus))
                    .min(100.)
            }
        }
    }
    if ml {
        let limit = num(&mem);
        let mut used = num(&read("memory.current"));
        for line in read("memory.stat").lines() {
            if let Some(v) = line.strip_prefix("inactive_file ") {
                used = (used - num(v)).max(0.)
            }
        }
        if limit > 0. {
            l.mem_free = (100. - 100. * used / limit).max(0.) as i32
        }
    }
    let p = read("memory.pressure");
    if !p.is_empty() {
        l.pressure = 0;
        for line in p.lines().filter(|l| l.starts_with("some ")) {
            for field in line.split_whitespace() {
                if let Some(v) = field.strip_prefix("avg10=") {
                    let a = num(v);
                    l.pressure = if a >= 40. {
                        4
                    } else if a >= 10. {
                        2
                    } else {
                        0
                    }
                }
            }
        }
    }
    Some((l, now))
}
#[cfg(unix)]
pub fn start_process(cmd: &mut Command, low: bool) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    if low {
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, child.id(), 10);
        }
    }
    Ok(child)
}
#[cfg(unix)]
pub fn kill_tree(pid: u32) {
    end_trees(&[pid], Duration::ZERO)
}
#[cfg(unix)]
pub fn end_trees(pids: &[u32], grace: Duration) {
    let mut tree: HashSet<i32> = pids.iter().map(|p| *p as i32).collect();
    let deadline = Instant::now() + grace;
    let own = unsafe { libc::getpgrp() };
    let mut termed = HashSet::new();
    loop {
        let out = command("ps", &["-A", "-o", "pid=,ppid=,pgid=,stat="]).output();
        let mut table = HashMap::new();
        if let Ok(o) = out {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                let v: Vec<_> = line.split_whitespace().collect();
                if v.len() >= 4 {
                    if let (Ok(pid), Ok(ppid), Ok(pgid)) = (
                        v[0].parse::<i32>(),
                        v[1].parse::<i32>(),
                        v[2].parse::<i32>(),
                    ) {
                        table.insert(pid, (ppid, pgid, v[3].starts_with('Z')));
                    }
                }
            }
        }
        loop {
            let before = tree.len();
            for (pid, (ppid, _, _)) in &table {
                if tree.contains(ppid) {
                    tree.insert(*pid);
                }
            }
            if before == tree.len() {
                break;
            }
        }
        let sig = if Instant::now() >= deadline {
            libc::SIGKILL
        } else {
            libc::SIGTERM
        };
        let mut live = false;
        for pid in &tree {
            let pgid = if table.is_empty() {
                if unsafe { libc::kill(*pid, 0) } != 0 {
                    continue;
                }
                *pid
            } else {
                match table.get(pid) {
                    Some((_, g, false)) => *g,
                    _ => continue,
                }
            };
            live = true;
            let target = if pgid <= 1 || pgid == own {
                *pid
            } else {
                -pgid
            };
            if sig == libc::SIGKILL || termed.insert(target) {
                unsafe {
                    libc::kill(target, sig);
                }
            }
        }
        if !live || sig == libc::SIGKILL {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
pub const ERR_NO_TERMINAL: &str = "this system has no pseudo-terminal Switchboard can use";

#[cfg(unix)]
pub struct Terminal {
    pub file: fs::File,
    pub child: Child,
}
#[cfg(unix)]
impl Terminal {
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
}
#[cfg(unix)]
impl io::Read for Terminal {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self.file.read(b) {
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
            r => r,
        }
    }
}
#[cfg(unix)]
impl io::Write for Terminal {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.file.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
#[cfg(unix)]
pub fn start_terminal(argv: &[&str], dir: &str, env: &[String]) -> io::Result<Terminal> {
    use std::os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    };
    use std::process::Stdio;
    if argv.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty argv"));
    }
    let (mut m, mut s) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 50,
        ws_col: 250,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    if unsafe {
        libc::openpty(
            &mut m,
            &mut s,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let master = unsafe { fs::File::from_raw_fd(m) };
    let slave = unsafe { fs::File::from_raw_fd(s) };
    unsafe {
        libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let mut cmd = command(argv[0], &argv[1..]);
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    if !env.is_empty() {
        cmd.env_clear();
        for e in env {
            if let Some((k, v)) = e.split_once('=') {
                cmd.env(k, v);
            }
        }
    }
    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?));
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    drop(slave);
    let _ = master.as_raw_fd();
    Ok(Terminal {
        file: master,
        child,
    })
}
