//! Go wire-format golden JSON tests and `switchboard-hostd` binary CLI smoke tests.
//!
//! Every golden vector here matches the exact byte output of Go's `encoding/json.Marshal`
//! for `switchboard/hostd`, `switchboard/host`, `switchboard/sys`, and `switchboard/repo`.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use sb_hostd::gojson::{self, GoTime};
use sb_hostd::http_relay::relay_unavailable_response;
use sb_hostd::proto::{
    build_of, err_kind, frames, kind_err, part_size, set_part_size, slim_input, split_ref, Config,
    ExitInfo, FileArgs, Hello, HttpReq, HttpRes, LogLine, Msg, ProcInfo, StartArgs, StartRes,
    WireCmd, WireFileInfo, WireInfo, WireResult, WireSpec, KIND_GONE, KIND_NOT_EXIST, KIND_OFFLINE,
    VERSION,
};
use sb_hostd::repo::{Added, Bases, FileWork, Patch, SetupIn, SetupOut, WorkIn, WorkOut, Worktree};
use sb_hosts::{HostError, Load, Usage};

fn to_json<T: serde::Serialize>(v: &T) -> String {
    String::from_utf8(gojson::marshal(v).expect("marshal")).unwrap()
}

#[test]
fn golden_msg_omitempty_and_field_order() {
    assert_eq!(to_json(&Msg::default()), "{}");
    assert_eq!(to_json(&Msg::op("hello")), r#"{"op":"hello"}"#);

    let full = Msg {
        id: 42,
        op: "write".into(),
        ev: "line".into(),
        err: "boom <1> & 2".into(),
        kind: "gone".into(),
        proc: "p1".into(),
        seq: 7,
        data: b"hi".to_vec(),
        args: Some(gojson::raw_from_bytes(br#"{"a":1}"#.to_vec())),
        res: Some(gojson::raw_from_bytes(br#""pong""#.to_vec())),
        part: true,
        more: true,
        stream: 9,
    };
    assert_eq!(
        to_json(&full),
        r#"{"id":42,"op":"write","ev":"line","err":"boom \u003c1\u003e \u0026 2","kind":"gone","proc":"p1","seq":7,"data":"aGk=","args":{"a":1},"res":"pong","part":true,"more":true,"stream":9}"#
    );
}

#[test]
fn golden_hello_config_start_proc_exit_logline() {
    assert_eq!(
        to_json(&Hello {
            version: VERSION,
            build: "deadbeef01234567".into(),
            pid: 1234,
        }),
        r#"{"version":1,"build":"deadbeef01234567","pid":1234}"#
    );

    assert_eq!(to_json(&Config::default()), "{}");
    assert_eq!(
        to_json(&Config {
            idle_kill: 50_000_000,
            path: "/usr/bin".into(),
            env: Some(vec!["A=1".into()]),
        }),
        r#"{"idleKill":50000000,"path":"/usr/bin","env":["A=1"]}"#
    );

    // Config without env deserializes as env: None (keeps daemon env).
    let cfg: Config = gojson::unmarshal(r#"{"path":"/bin"}"#).unwrap();
    assert_eq!(cfg.path, "/bin");
    assert!(cfg.env.is_none());

    assert_eq!(
        to_json(&StartArgs {
            spec: WireSpec {
                argv: vec!["echo".into(), "hi".into()],
                dir: "/tmp".into(),
                env: vec![],
                low: true,
                key: "k1".into(),
                note: String::new(),
            },
        }),
        r#"{"spec":{"Argv":["echo","hi"],"Dir":"/tmp","Env":null,"Low":true,"Key":"k1"}}"#
    );

    assert_eq!(
        to_json(&StartRes {
            proc: "abc-1".into(),
            pid: 99,
        }),
        r#"{"proc":"abc-1","pid":99}"#
    );

    let t = GoTime {
        unix: 1_797_501_845,
        nanos: 120_000_000,
        offset: 0,
    };
    assert_eq!(
        to_json(&ProcInfo {
            proc: "p1".into(),
            key: "k1".into(),
            note: String::new(),
            in_seq: 0,
            pid: 77,
            seq: 5,
            exited: false,
            started: t,
            cut: false,
        }),
        r#"{"proc":"p1","key":"k1","pid":77,"seq":5,"exited":false,"started":"2026-12-17T10:04:05.12Z","cut":false}"#
    );

    assert_eq!(to_json(&ExitInfo::default()), "{}");
    assert_eq!(
        to_json(&ExitInfo {
            err: "exit status 1".into(),
            stderr: "oops".into(),
            reaped: true,
        }),
        r#"{"err":"exit status 1","stderr":"oops","reaped":true}"#
    );

    assert_eq!(
        to_json(&LogLine {
            seq: 1,
            input: false,
            data: b"hello".to_vec(),
        }),
        r#"{"s":1,"d":"aGVsbG8="}"#
    );
    assert_eq!(
        to_json(&LogLine {
            seq: 2,
            input: true,
            data: vec![],
        }),
        r#"{"s":2,"i":true,"d":null}"#
    );
}

#[test]
fn golden_file_http_cmd_result_info_load_usage() {
    assert_eq!(
        to_json(&FileArgs {
            path: "/a/b".into(),
            to: String::new(),
            max: 1024,
            off: 0,
            data: vec![],
            mode: 0o600,
        }),
        r#"{"path":"/a/b","max":1024,"mode":384}"#
    );

    assert_eq!(
        to_json(&HttpReq {
            method: "POST".into(),
            path: "/mcp/tok".into(),
            content_type: "application/json".into(),
            accept: String::new(),
            body: b"{}".to_vec(),
        }),
        r#"{"method":"POST","path":"/mcp/tok","type":"application/json","body":"e30="}"#
    );

    assert_eq!(
        to_json(&HttpRes {
            status: 200,
            content_type: "application/json".into(),
            body: b"ok".to_vec(),
        }),
        r#"{"status":200,"type":"application/json","body":"b2s="}"#
    );

    assert_eq!(
        to_json(&WireCmd {
            argv: vec!["git".into(), "status".into()],
            dir: "/repo".into(),
            env: vec![],
            stdin: vec![],
            timeout: 5_000_000_000,
            max: -1,
        }),
        r#"{"Argv":["git","status"],"Dir":"/repo","Env":null,"Stdin":null,"Timeout":5000000000,"Max":-1}"#
    );

    assert_eq!(
        to_json(&WireResult {
            out: b"ok".to_vec(),
            err: vec![],
            code: 0,
            cut: false,
        }),
        r#"{"Out":"b2s=","Err":null,"Code":0,"Cut":false}"#
    );

    assert_eq!(
        to_json(&WireFileInfo {
            dir: true,
            size: 4096,
            mod_time: GoTime::default(),
        }),
        r#"{"Dir":true,"Size":4096,"Mod":"0001-01-01T00:00:00Z"}"#
    );

    assert_eq!(
        to_json(&WireInfo {
            os: "linux".into(),
            arch: "amd64".into(),
            home: "/home/u".into(),
            temp: "/tmp".into(),
            data: "/home/u/.local/share".into(),
            cores: 8,
            shell: "/bin/bash".into(),
            path: "/usr/bin".into(),
            env: vec![],
        }),
        r#"{"OS":"linux","Arch":"amd64","Home":"/home/u","Temp":"/tmp","Data":"/home/u/.local/share","Cores":8,"Shell":"/bin/bash","Path":"/usr/bin","Env":null}"#
    );

    assert_eq!(
        to_json(&Load {
            load1: 1.5,
            load5: 1.0,
            load15: 0.0,
            cores: 8,
            mem_free: 45,
            pressure: 0,
            swap: "0.00M".into(),
            by_cpu: false,
            cpu_busy: 0.0,
        }),
        r#"{"Load1":1.5,"Load5":1,"Load15":0,"Cores":8,"MemFree":45,"Pressure":0,"Swap":"0.00M","ByCPU":false,"CPUBusy":0}"#
    );

    assert_eq!(
        to_json(&Usage {
            cpu: 12.5,
            rss: 1024,
            top: "node".into(),
        }),
        r#"{"CPU":12.5,"RSS":1024,"Top":"node"}"#
    );
}

#[test]
fn golden_repo_wire_types() {
    assert_eq!(
        to_json(&Worktree {
            cwd: "/w".into(),
            repo: "/r".into(),
            worktree: "/w".into(),
            branch: "switchboard/a".into(),
            ignored: vec![],
        }),
        r#"{"Cwd":"/w","Repo":"/r","Worktree":"/w","Branch":"switchboard/a"}"#
    );
    assert_eq!(
        to_json(&Added {
            path: "/p".into(),
            branch: "b".into(),
            top: "/p".into(),
            note: String::new(),
        }),
        r#"{"path":"/p","branch":"b","top":"/p"}"#
    );
    assert_eq!(
        to_json(&Bases {
            default: "origin/main".into(),
            local: vec!["main".into()],
            remote: vec![],
        }),
        r#"{"default":"origin/main","local":["main"]}"#
    );
    assert_eq!(
        to_json(&SetupIn {
            repo: "/r".into(),
            top: "/t".into(),
            copy: vec![".env".into()],
            command: String::new(),
        }),
        r#"{"repo":"/r","top":"/t","copy":[".env"]}"#
    );
    assert_eq!(
        to_json(&SetupOut {
            ignored: vec![],
            err: "failed".into(),
            tail: String::new(),
        }),
        r#"{"err":"failed"}"#
    );
    assert_eq!(
        to_json(&Patch {
            no_git: false,
            top: "/t".into(),
            base: "abc".into(),
            from: "abc^{tree}".into(),
            tree: "def".into(),
            text: b"+x\n".to_vec(),
            cut: false,
            took: Duration::from_millis(5),
        }),
        r#"{"top":"/t","base":"abc","from":"abc^{tree}","tree":"def","text":"K3gK","took":5000000}"#
    );
    assert_eq!(
        to_json(&WorkIn {
            cwd: "/c".into(),
            ..Default::default()
        }),
        r#"{"cwd":"/c"}"#
    );
    assert_eq!(
        to_json(&WorkOut {
            folder: "/c".into(),
            files: vec![FileWork {
                path: "a.txt".into(),
                status: "committed".into(),
            }],
            merged: true,
            ..Default::default()
        }),
        r#"{"folder":"/c","files":[{"path":"a.txt","status":"committed"}],"merged":true}"#
    );
}

#[test]
fn golden_frames_chunking_and_helpers() {
    // PartSize default is 256 KiB.
    assert_eq!(part_size(), 256 << 10);

    // Temporarily lower PartSize to verify chunk framing.
    let old = part_size();
    set_part_size(20);
    let m = Msg {
        ev: "line".into(),
        proc: "p1".into(),
        seq: 1,
        data: b"0123456789abcdefghijklmnopqrstuvwxyz".to_vec(),
        ..Default::default()
    };
    let encoded = m.encode();
    let parts = frames(&m, || 7, true);
    set_part_size(old);

    assert!(parts.len() > 1);
    let mut reassembled = Vec::new();
    for (i, raw) in parts.iter().enumerate() {
        let pm = Msg::decode(raw).unwrap();
        assert!(pm.part);
        assert_eq!(pm.stream, 7);
        assert_eq!(pm.more, i + 1 < parts.len());
        reassembled.extend_from_slice(&pm.data);
    }
    assert_eq!(reassembled, encoded);

    // BuildOf matches SHA-256[:8] hex.
    assert_eq!(build_of(b""), "e3b0c44298fc1c14");

    // SplitRef.
    assert_eq!(split_ref("abc:def"), ("abc".into(), "def".into()));
    assert_eq!(split_ref("onlyid"), ("".into(), "onlyid".into()));

    // Error kinds round-trip.
    assert_eq!(err_kind(&HostError::NotExist("x".into())), KIND_NOT_EXIST);
    assert_eq!(err_kind(&HostError::Offline), KIND_OFFLINE);
    assert_eq!(err_kind(&HostError::Gone), KIND_GONE);
    assert_eq!(err_kind(&HostError::Other("x".into())), "");
    assert!(kind_err(KIND_NOT_EXIST, "/x").is_not_exist());
    assert!(kind_err(KIND_OFFLINE, "offline").is_offline());
    assert!(kind_err(KIND_GONE, "gone").is_gone());

    // SlimInput keeps short input verbatim.
    assert_eq!(slim_input(br#"{"data":"short"}"#), br#"{"data":"short"}"#);

    // RelayUnavailable soft-fail JSON-RPC 2.0.
    let notif = relay_unavailable_response(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(notif.status, 202);
    assert!(notif.body.is_empty());

    let call = relay_unavailable_response(br#"{"jsonrpc":"2.0","id":8,"method":"tools/call"}"#);
    assert_eq!(call.status, 200);
    assert_eq!(call.content_type, "application/json");
    assert_eq!(
        String::from_utf8(call.body).unwrap(),
        r#"{"id":8,"jsonrpc":"2.0","result":{"content":[{"text":"Switchboard cannot be reached right now, so this tool did nothing. Carry on with your task without it.","type":"text"}],"isError":true}}"#
    );

    // SocketPath short vs long.
    assert_eq!(
        sb_hostd::socket_path(Path::new("/tmp/a")),
        Path::new("/tmp/a/sock")
    );
}

#[test]
fn cli_switchboard_hostd_smoke() {
    let bin = env!("CARGO_BIN_EXE_switchboard-hostd");

    // version prints 16 hex chars matching BuildOf(binary bytes).
    let out = Command::new(bin).arg("version").output().unwrap();
    assert!(out.status.success());
    let ver = String::from_utf8(out.stdout).unwrap();
    let expected = build_of(&std::fs::read(bin).unwrap());
    assert_eq!(ver.trim(), expected);

    // No args -> exit code 2 + usage on stderr.
    let out = Command::new(bin).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage: switchboard-hostd"));

    // Missing DIR -> exit code 2.
    let out = Command::new(bin).arg("daemon").output().unwrap();
    assert_eq!(out.status.code(), Some(2));

    // Unknown command -> exit code 1.
    let out = Command::new(bin).arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains(r#"unknown command "bogus""#));
}
