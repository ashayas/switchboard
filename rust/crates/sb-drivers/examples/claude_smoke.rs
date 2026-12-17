//! End-to-end smoke test against the real `claude` CLI, in a throwaway
//! temp directory, using the user's normal CLI login:
//!
//!   cargo run -p sb-drivers --example claude_smoke [-- --model haiku]
//!
//! It starts a session with the driver's argv, sends messages, answers
//! permission prompts (allow, deny with a reason, AskUserQuestion answers,
//! always), changes mode and effort, interrupts a turn, resumes the session
//! in a new process, and replays the transcript from disk.

use sb_drivers::claude::{self, answer_response, apply, claude_args, claude_project_dir_in, control_request, local_config_dir};
use sb_drivers::session::Session;
use sb_drivers::shim::{EntryKind, Meta, Pending};
use sb_drivers::testkit::Mock;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
}

impl Proc {
    fn start(dir: &Path, args: &[String]) -> Proc {
        eprintln!("$ claude {}", args.join(" "));
        let mut child = Command::new("claude")
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start claude");
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for l in out.lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&l) {
                    if tx.send(v).is_err() {
                        return;
                    }
                }
            }
        });
        Proc { child, stdin, lines }
    }

    fn write(&mut self, v: &Value) {
        let mut b = serde_json::to_vec(v).unwrap();
        b.push(b'\n');
        self.stdin.write_all(&b).expect("write to claude");
    }
}

enum Decision {
    Allow { always: bool, answers: Option<BTreeMap<String, String>> },
    Deny(String),
}

/// Applies lines until a turn ends, answering prompts with `decide` and
/// calling `on_line` for every line (to interrupt, for instance).
fn run_turn(
    p: &mut Proc,
    a: &mut Mock,
    decide: &mut dyn FnMut(&Pending) -> Decision,
    on_line: &mut dyn FnMut(&mut Proc, &Mock, &Value),
) -> Vec<String> {
    let ends = a.turn_ends.len();
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut asked = Vec::new();
    while a.turn_ends.len() == ends {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = p.lines.recv_timeout(left).expect("claude went quiet or exited");
        let typ = line["type"].as_str().unwrap_or("").to_string();
        if typ != "stream_event" {
            eprintln!("  < {typ} {}", line["subtype"].as_str().unwrap_or(""));
        }
        let n = a.pending.len();
        apply(a, true, &line);
        for w in std::mem::take(&mut a.written) {
            p.write(&w);
        }
        while a.pending.len() > n {
            let pd = a.pending.remove(n);
            asked.push(format!("{} {}", pd.tool, pd.summary));
            let resp = match decide(&pd) {
                Decision::Allow { always, answers } => {
                    eprintln!("  > allow{} {} {}", if always { " always" } else { "" }, pd.tool, pd.summary);
                    answer_response(&pd, true, always, answers.as_ref(), "")
                }
                Decision::Deny(why) => {
                    eprintln!("  > deny {} {}: {why}", pd.tool, pd.summary);
                    answer_response(&pd, false, false, None, &why)
                }
            };
            p.write(&resp);
        }
        on_line(p, a, &line);
    }
    asked
}

fn send(p: &mut Proc, text: &str) {
    eprintln!("> user: {text}");
    p.write(&claude::user_message(text, &[]));
}

fn check(ok: bool, what: &str) {
    if ok {
        eprintln!("ok   {what}");
    } else {
        eprintln!("FAIL {what}");
        std::process::exit(1);
    }
}

fn last_reply(a: &Mock) -> String {
    a.texts(EntryKind::Assistant).last().cloned().unwrap_or_default()
}

fn main() {
    let model = std::env::args().skip_while(|a| a != "--model").nth(1).unwrap_or_else(|| "haiku".into());
    let dir: PathBuf = std::env::temp_dir().join(format!("sb-claude-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    let mut meta = Meta { id: sb_drivers::util::new_id(), mode: "default".into(), model, cwd: dir.display().to_string(), ..Default::default() };
    let extra = vec!["--strict-mcp-config".to_string()];
    let mut p = Proc::start(&dir, &claude_args(&meta, &extra));
    let mut a = Mock { state: sb_drivers::shim::State::Starting, ..Default::default() };
    let mut quiet = |_: &mut Proc, _: &Mock, _: &Value| {};

    // 1. Allow once.
    send(&mut p, "Use the Bash tool to run exactly this command and nothing else: echo allowed > a.txt\nThen reply with the word DONE.");
    let asked = run_turn(&mut p, &mut a, &mut |_| Decision::Allow { always: false, answers: None }, &mut quiet);
    check(asked.iter().any(|s| s.starts_with("Bash")), "Bash asked for permission");
    check(std::fs::read_to_string(dir.join("a.txt")).is_ok_and(|s| s.trim() == "allowed"), "allowed command ran");

    // 2. Deny with a reason.
    send(&mut p, "Use the Bash tool to run exactly: echo denied > b.txt\nIf it is refused, reply with the refusal reason verbatim and do not retry.");
    run_turn(&mut p, &mut a, &mut |_| Decision::Deny("The user says: not now, towel day".into()), &mut quiet);
    check(!dir.join("b.txt").exists(), "denied command did not run");
    check(last_reply(&a).to_lowercase().contains("towel"), "claude saw the deny reason");

    // 3. AskUserQuestion with an answer, then an edit allowed always.
    send(&mut p, "Use the AskUserQuestion tool to ask me one question: which colour I prefer, with options Red and Blue. Then use the Write tool to write just my answer to colour.txt.");
    let mut decide = |pd: &Pending| {
        if pd.tool == "AskUserQuestion" {
            let q = pd.questions.first().map(|q| q.question.clone()).unwrap_or_default();
            let mut m = BTreeMap::new();
            m.insert(q, "Blue".to_string());
            Decision::Allow { always: false, answers: Some(m) }
        } else {
            Decision::Allow { always: true, answers: None }
        }
    };
    let asked = run_turn(&mut p, &mut a, &mut decide, &mut quiet);
    check(asked.iter().any(|s| s.starts_with("AskUserQuestion")), "AskUserQuestion reached switchboard");
    check(a.entries.iter().any(|e| e.tool == "AskUserQuestion" && !e.questions.is_empty()), "question parsed into the transcript entry");
    check(std::fs::read_to_string(dir.join("colour.txt")).is_ok_and(|s| s.contains("Blue")), "answer reached claude");

    // 4. Mode and effort changes.
    p.write(&control_request(claude::set_mode_request("acceptEdits")));
    for r in claude::set_effort_requests("low") {
        p.write(&control_request(r));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while a.effort_seen != "low" && Instant::now() < deadline {
        if let Ok(line) = p.lines.recv_timeout(Duration::from_secs(5)) {
            apply(&mut a, true, &line);
        }
    }
    check(a.effort_seen == "low", "effort change applied");
    send(&mut p, "Use the Write tool to create edits.txt containing the word ok. Then reply DONE.");
    let asked = run_turn(&mut p, &mut a, &mut |_| Decision::Deny("should not ask".into()), &mut quiet);
    check(!asked.iter().any(|s| s.starts_with("Write")) && dir.join("edits.txt").exists(), "acceptEdits mode writes without asking");

    // 5. Interrupt a running turn.
    send(&mut p, "Use the Bash tool to run exactly: sleep 60");
    let mut sent = false;
    let started = Instant::now();
    let mut interrupt = |p: &mut Proc, a: &Mock, _: &Value| {
        if !sent && a.entries.last().is_some_and(|e| e.tool == "Bash" && e.text.contains("sleep")) {
            sent = true;
            eprintln!("  > interrupt");
            p.write(&control_request(claude::interrupt_request()));
        }
    };
    run_turn(&mut p, &mut a, &mut |_| Decision::Allow { always: false, answers: None }, &mut interrupt);
    check(started.elapsed() < Duration::from_secs(55), "interrupt ended the turn early");

    drop(p.stdin);
    let _ = p.child.wait();

    // 6. Resume in a new process.
    meta.launched = true;
    let mut p = Proc::start(&dir, &claude_args(&meta, &extra));
    send(&mut p, "What text did the first command you ran write into a.txt? Reply with that one word only.");
    run_turn(&mut p, &mut a, &mut |_| Decision::Deny("no tools".into()), &mut quiet);
    check(last_reply(&a).to_lowercase().contains("allowed"), "resumed session remembers");
    drop(p.stdin);
    let _ = p.child.wait();

    // 7. Replay the transcript from disk.
    let file = Path::new(&claude_project_dir_in(&local_config_dir(&[]), &meta.cwd)).join(format!("{}.jsonl", meta.id));
    let b = std::fs::read(&file).expect("transcript");
    let mut r = Mock::default();
    claude::replay(&mut r, &b);
    let users = r.texts(EntryKind::User);
    eprintln!("replayed {} entries, users {users:?}", r.entries.len());
    check(users.len() >= 6 && users[0].starts_with("Use the Bash tool"), "history replay shows the user messages");
    check(r.entries.iter().any(|e| e.tool == "Bash"), "history replay shows tools");
    check(r.state() == sb_drivers::shim::State::Ended, "replay ends Ended");
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!("all good");
}
