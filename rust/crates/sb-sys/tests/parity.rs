use sb_sys::*;
use std::{
    fs,
    time::{Duration, Instant},
};
fn root() -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "sb-cgroup-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}
#[test]
fn a_container_is_judged_by_its_cgroup_limits() {
    let p = root();
    assert!(read_cgroup_load_at(&p, CgroupSample::default(), Load::default()).is_none());
    for (k, v) in [
        ("cpu.max", "200000 100000"),
        ("memory.max", "1000"),
        ("memory.current", "950"),
        ("cpu.stat", "usage_usec 1000000"),
        (
            "memory.pressure",
            "some avg10=12.00 avg60=1.00 avg300=0.00 total=1\nfull avg10=0.00",
        ),
    ] {
        fs::write(p.join(k), v).unwrap()
    }
    let (_, mut first) = read_cgroup_load_at(&p, CgroupSample::default(), Load::default()).unwrap();
    first.at = Some(first.at.unwrap() - Duration::from_secs(1));
    fs::write(p.join("cpu.stat"), "usage_usec 2900000").unwrap();
    let (l, _) = read_cgroup_load_at(&p, first, Load::default()).unwrap();
    assert_eq!((l.cores, l.mem_free, l.pressure, l.by_cpu), (2, 5, 2, true));
    assert!(l.cpu_busy >= 90. && l.overloaded());
    fs::remove_dir_all(p).unwrap()
}
#[test]
fn a_container_with_only_a_memory_limit_keeps_the_hosts_cpu_and_ignores_page_cache() {
    let p = root();
    for (k, v) in [
        ("cpu.max", "max 100000"),
        ("memory.max", "1000"),
        ("memory.current", "950"),
        ("memory.stat", "anon 300\nfile 650\ninactive_file 600"),
        ("cpu.stat", "usage_usec 1000000"),
    ] {
        fs::write(p.join(k), v).unwrap()
    }
    let host = Load {
        load1: 3.,
        cores: 8,
        ..Default::default()
    };
    let (_, mut first) = read_cgroup_load_at(&p, CgroupSample::default(), host.clone()).unwrap();
    first.at = Some(first.at.unwrap() - Duration::from_secs(1));
    fs::write(p.join("cpu.stat"), "usage_usec 2900000").unwrap();
    let (l, _) = read_cgroup_load_at(&p, first, host).unwrap();
    assert_eq!((l.cores, l.by_cpu, l.load1, l.mem_free), (8, false, 3., 65));
    assert!(!l.overloaded());
    fs::remove_dir_all(p).unwrap()
}
#[test]
fn a_container_using_all_of_a_fractional_cpu_limit_is_overloaded() {
    let p = root();
    fs::write(p.join("cpu.max"), "150000 100000").unwrap();
    fs::write(p.join("cpu.stat"), "usage_usec 15000000").unwrap();
    let (l, _) = read_cgroup_load_at(
        &p,
        CgroupSample {
            at: Some(Instant::now() - Duration::from_secs(10)),
            ..Default::default()
        },
        Load::default(),
    )
    .unwrap();
    assert!(l.cpu_busy >= 95. && l.overloaded());
    fs::remove_dir_all(p).unwrap()
}
#[test]
fn linux_load_comes_from_proc() {
    let s=parse_proc_load(8,"17.42 12.00 6.50 3/1024 4242\n","MemTotal: 16000000 kB\nMemFree: 500000 kB\nMemAvailable: 1600000 kB\nSwapTotal: 2097152 kB\nSwapFree: 1048576 kB\n");
    assert_eq!((s.load1, s.load5, s.load15, s.cores), (17.42, 12., 6.5, 8));
    assert_eq!((s.mem_free, s.swap.as_str()), (10, "1024.00M"));
    assert!(s.overloaded())
}
#[test]
fn windows_judges_overload_by_how_busy_the_cpu_is() {
    let load = |cpu_busy| Load {
        cores: 16,
        mem_free: 40,
        by_cpu: true,
        cpu_busy,
        ..Default::default()
    };
    let (b, m, c) = (load(97.), load(85.), load(42.));
    assert!(b.overloaded() && !m.overloaded() && !c.overloaded());
    assert!(!b.calm() && !m.calm() && c.calm());
    assert!(b.to_string().starts_with("CPU 97% busy on 16 cores"))
}
#[test]
fn the_dispatcher_hears_once_when_the_machine_is_overloaded_and_again_when_it_recovers() {
    let p=parse_procs("1 0 0.0 1000 /sbin/launchd\n100 1 2.0 200000 /Users/arthur/.local/bin/claude\n110 100 300.5 3000000 /usr/local/go/pkg/tool/darwin_arm64/compile\n111 110 50.0 100000 /usr/local/go/pkg/tool/darwin_arm64/link\n200 1 90.0 500000 /Applications/Chrome.app/Contents/MacOS/Chrome");
    assert_eq!(
        tree_usage(&p, 100),
        Usage {
            cpu: 352.5,
            rss: 3300000,
            top: "compile".into()
        }
    );
    let load = |load1, mem_free, pressure| Load {
        load1,
        cores: 12,
        mem_free,
        pressure,
        ..Default::default()
    };
    let (b, t, c, k) = (
        load(40., 30, 0),
        load(4., 9, 0),
        load(6., 40, 2),
        load(6., 40, 4),
    );
    let mut w = LoadWatch::default();
    for (s, want) in [
        (&b, ""),
        (&b, "The machine is overloaded"),
        (&b, ""),
        (&t, ""),
        (&c, ""),
        (&c, "The machine has recovered"),
        (&c, ""),
        (&t, ""),
        (&k, "The machine is overloaded"),
    ] {
        let got = w.step(s);
        assert_eq!(got.is_empty(), want.is_empty());
        assert!(got.contains(want));
    }
}
#[cfg(unix)]
#[test]
fn a_command_started_in_a_terminal_sees_one() {
    use std::io::{Read, Write};
    let env = std::env::vars()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>();
    let mut t = start_terminal(
        &[
            "sh",
            "-c",
            "test -t 0 && test -t 1 && echo terminal; read line; echo \"got $line\"",
        ],
        "",
        &env,
    )
    .unwrap();
    t.write_all(b"hello\r").unwrap();
    let reader = t.file.try_clone().unwrap();
    let h = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut r = reader;
        loop {
            let mut b = [0; 1024];
            match r.read(&mut b) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&b[..n]),
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => panic!("{e}"),
            }
        }
        String::from_utf8(out).unwrap().replace('\r', "")
    });
    assert!(t.wait().unwrap().success());
    let out = h.join().unwrap();
    assert!(
        out.contains("terminal\n") && out.contains("got hello"),
        "{out}"
    );
}

#[test]
fn sysctl_load_parses_macos_format() {
    let s = parse_sysctl_load(
        10,
        "{ 2.50 1.75 1.25 }\n",
        "42\n",
        "2\n",
        "total = 2048.00M  used = 512.00M  free = 1536.00M  (encrypted)\n",
    );
    assert_eq!((s.load1, s.load5, s.load15, s.cores), (2.5, 1.75, 1.25, 10));
    assert_eq!((s.mem_free, s.pressure, s.swap.as_str()), (42, 2, "512.00M"));
    assert!(s.to_string().contains("memory pressure warning"));
    assert!(s.to_string().contains("512.00M of swap used"));
}
