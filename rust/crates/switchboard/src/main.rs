//! Switchboard: run claude, codex and gemini coding-agent sessions side by side.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match switchboard::flags::parse(&args) {
        Ok(o) => o,
        Err(switchboard::flags::FlagError::Help) => {
            eprint!("{}", switchboard::flags::usage(&prog_name()));
            std::process::exit(0);
        }
        Err(switchboard::flags::FlagError::Bad(msg)) => {
            eprintln!("{msg}");
            eprint!("{}", switchboard::flags::usage(&prog_name()));
            std::process::exit(2);
        }
    };
    if let Err(e) = switchboard::app::run(opts) {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

fn prog_name() -> String {
    std::env::args()
        .next()
        .and_then(|a| std::path::Path::new(&a).file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "switchboard".into())
}
