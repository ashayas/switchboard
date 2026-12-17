//! `switchboard-hostd` binary, ported from `cmd/switchboard-hostd/main.go`.
//!
//! Usage: `switchboard-hostd version | connect DIR | daemon DIR`

use std::env;
use std::path::Path;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: switchboard-hostd version | connect DIR | daemon DIR");
        process::exit(2);
    }

    let err = match args[1].as_str() {
        "version" => {
            println!("{}", sb_hostd::self_build());
            return;
        }
        cmd @ ("connect" | "daemon") => {
            if args.len() < 3 {
                eprintln!("usage: switchboard-hostd {cmd} DIR");
                process::exit(2);
            }
            let dir = Path::new(&args[2]);
            if cmd == "connect" {
                let exe = env::current_exe().unwrap_or_default();
                sb_hostd::connect(dir, &exe).err().map(|e| e.to_string())
            } else {
                let build = sb_hostd::self_build();
                sb_hostd::daemon(dir, &build).err().map(|e| e.to_string())
            }
        }
        other => Some(format!(
            "unknown command {}",
            sb_hostd::gojson::go_quote(other)
        )),
    };

    if let Some(msg) = err {
        eprintln!("switchboard-hostd: {msg}");
        process::exit(1);
    }
}
