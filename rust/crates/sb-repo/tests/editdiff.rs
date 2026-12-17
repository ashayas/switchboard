use sb_repo::diff::*;
use serde_json::json;
fn kinds(ls: &[DiffLine]) -> String {
    ls.iter().map(|l| l.kind as char).collect()
}
#[test]
fn edit_diff_from_old_and_new_string() {
    let d = claude_edit_diff(
        "Edit",
        &json!({"file_path":"/towel/guide.txt","old_string":"Don't Panic\nThe answer is 41\nMostly harmless","new_string":"Don't Panic\nThe answer is 42\nMostly harmless"}),
    );
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].path, "/towel/guide.txt");
    assert_eq!((d[0].added, d[0].deleted), (1, 1));
    assert_eq!(kinds(&d[0].lines), " -+ ");
    let l = &d[0].lines[2];
    assert_eq!(l.text, "The answer is 42");
    assert_eq!((l.old, l.new), (0, 0));
}
#[test]
fn edit_diff_drops_far_context() {
    let old = (1..=20).map(|i| format!("mouse {i}\n")).collect::<String>();
    let new = old.replacen("mouse 10\n", "dolphin 10\n", 1);
    let d = claude_edit_diff(
        "Edit",
        &json!({"file_path":"/earth","old_string":old,"new_string":new}),
    );
    assert_eq!(kinds(&d[0].lines), "@   -+   @");
}
#[test]
fn multi_edit_diff_keeps_each_edit() {
    let d = claude_edit_diff(
        "MultiEdit",
        &json!({"file_path":"/heart-of-gold/drive.go","edits":[{"old_string":"probability: 1","new_string":"probability: infinite"},{"old_string":"tea: false\ncrew: 2","new_string":"tea: true\ncrew: 2\nrobot: marvin"}]}),
    );
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].added, d[0].deleted), (3, 2));
    assert_eq!(kinds(&d[0].lines), "@-+@-+ +");
    assert_eq!(d[0].lines[3].text, "Edit 2 of 2");
}
#[test]
fn write_diff_is_all_added() {
    let d = claude_edit_diff(
        "Write",
        &json!({"file_path":"/magrathea/fjords.go","content":"package magrathea\n\nconst Coast = \"Norway\"\n"}),
    );
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].added, d[0].deleted), (3, 0));
    assert_eq!(kinds(&d[0].lines), "+++");
    assert_eq!(d[0].lines[2].new, 3);
    assert_eq!(d[0].lines[2].text, "const Coast = \"Norway\"");
}
#[test]
fn write_result_patch_gives_positions() {
    let d = claude_patch_diff(
        &json!({"filePath":"/magrathea/fjords.go","structuredPatch":[{"oldStart":41,"oldLines":2,"newStart":41,"newLines":2,"lines":[" // Slartibartfast","-const Fjords = 41","+const Fjords = 42"]}]}),
    );
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].added, d[0].deleted), (1, 1));
    assert_eq!(kinds(&d[0].lines), "@ -+");
    assert_eq!(d[0].lines[3].new, 42);
    assert!(claude_patch_diff(&json!({"filePath":"/x","structuredPatch":[]})).is_empty());
}
#[test]
fn inline_diff_clips_at_twenty() {
    let content = (1..=8000)
        .map(|i| format!("entry {i}: Mostly harmless.\n"))
        .collect::<String>();
    let d = claude_edit_diff(
        "Write",
        &json!({"file_path":"/guide/entries.txt","content":content}),
    );
    assert_eq!(d[0].added, 8000);
    let (ls, more) = inline_lines(&d);
    assert_eq!(ls.len(), 20);
    assert!(more);
    let (ls, more) = inline_lines(&claude_edit_diff(
        "Edit",
        &json!({"file_path":"/x","old_string":"41","new_string":"42"}),
    ));
    assert_eq!(ls.len(), 2);
    assert!(!more);
}
#[test]
fn codex_unified_diff() {
    let d = codex_change_diffs(&[
        json!({"path":"/vogon/poetry.md","kind":{"type":"update"},"diff":"@@ -3,2 +3,2 @@\n Oh freddled gruntbuggly,\n-Thy micturations\n+Thy micturations are to me\n"}),
        json!({"path":"/vogon/new.md","kind":{"type":"add"},"diff":"a\nb\n"}),
    ]);
    assert_eq!(d.len(), 2);
    assert_eq!((d[0].added, d[0].deleted), (1, 1));
    assert_eq!(kinds(&d[0].lines), "@ -+");
    assert_eq!(d[0].lines[3].new, 4);
    assert_eq!(d[1].added, 2);
    assert_eq!(kinds(&d[1].lines), "++");
    let (ls, _) = inline_lines(&d);
    assert_eq!(ls[0].kind, b'@');
    assert_eq!(ls[0].text, "/vogon/poetry.md");
}
#[test]
fn gemini_diff_block() {
    let d = gemini_diffs(
        &json!({"content":[{"type":"diff","path":"/towel.txt","oldText":"bring a towel\n","newText":"always bring a towel\n"}]}),
    );
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].added, d[0].deleted), (1, 1));
    assert_eq!(d[0].lines[1].new, 1);
}
