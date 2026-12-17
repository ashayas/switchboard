//! caution-demo: every caution widget Switchboard uses, as the same node trees as the Go
//! baselines (caution `cmd/goldens` + this crate's `go/sbscenes`), for pixel parity.
//!
//! ```text
//! caution-demo --list
//! caution-demo --scene sb-fx                      # windowed
//! caution-demo --scene sb-fx --shot out/          # headless 2x PNG -> out/sb-fx.png
//! caution-demo --shot out/                        # every scene, one child process each
//! options: -w 1000 -h 700 --settle 1200
//! ```
//! Then: `python3 -I crates/caution-demo/tools/pixdiff.py crates/caution-demo/baseline/goldens out/`.

mod goldens;
mod sbscenes;
mod util;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use caution::{Node, Session};

type Theme = [(&'static str, &'static str); 13];
type Metrics = Vec<(String, f64)>;

pub struct Scene {
    pub name: &'static str,
    theme: fn() -> Theme,
    build: fn(&Session) -> Node,
    metrics: Option<fn() -> Metrics>,
    /// Go goldens run `cmd/term -menubar`: menus become the in-window bar widget, which is
    /// part of the golden frame. The sb-* scenes set no menu.
    in_window_menu: bool,
}

fn square() -> Metrics {
    goldens::square_metrics().into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn compact() -> Metrics {
    caution::metrics_compact().into_iter().collect()
}

macro_rules! scenes {
    ($( $name:literal, $theme:path, $build:path, $metrics:expr, $menu:literal );* $(;)?) => {
        pub const SCENES: &[Scene] = &[
            $( Scene { name: $name, theme: $theme, build: $build, metrics: $metrics, in_window_menu: $menu } ),*
        ];
    };
}

// Order and names match caution cmd/goldens `scenes` and go/sbscenes 1:1.
scenes! {
    "controls-midnight", goldens::midnight, goldens::controls_scene, None, true;
    "controls-light", goldens::light, goldens::controls_scene, None, true;
    "table-midnight", goldens::midnight, goldens::table_scene, None, true;
    "table-light", goldens::light, goldens::table_scene, None, true;
    "tree-midnight", goldens::midnight, goldens::tree_scene, None, true;
    "tree-light", goldens::light, goldens::tree_scene, None, true;
    "layout-midnight", goldens::midnight, goldens::layout_scene, None, true;
    "layout-light", goldens::light, goldens::layout_scene, None, true;
    "text-midnight", goldens::midnight, goldens::text_scene, None, true;
    "text-light", goldens::light, goldens::text_scene, None, true;
    "richtext-midnight", goldens::midnight, goldens::rich_text_scene, None, true;
    "fonts-midnight", goldens::midnight, goldens::fonts_scene, None, true;
    "metrics-square", goldens::midnight, goldens::metrics_scene, Some(square), true;
    "sb-chrome", goldens::midnight, sbscenes::chrome_scene, None, false;
    "sb-overlay", goldens::midnight, sbscenes::overlay_scene, None, false;
    "sb-fx", goldens::midnight, sbscenes::fx_scene, None, false;
    "sb-termgrid", goldens::midnight, sbscenes::term_scene, None, false;
    "sb-compact", goldens::midnight, sbscenes::compact_scene, Some(compact), false;
}

fn find(name: &str) -> Option<&'static Scene> {
    SCENES.iter().find(|s| s.name == name)
}

/// Go goldens `mount`: theme, metrics, title, then the scene.
fn mount(sc: &'static Scene) -> impl Fn(&Session) -> Node + Send + Sync + 'static {
    move |s: &Session| {
        s.set_theme((sc.theme)());
        if let Some(m) = sc.metrics {
            s.set_metrics(m());
        }
        let prefix = if sc.name.starts_with("sb-") { "parity - " } else { "goldens - " };
        s.set_title(format!("{prefix}{}", sc.name));
        (sc.build)(s)
    }
}

struct Args {
    scene: Option<String>,
    shot: Option<PathBuf>,
    w: i32,
    h: i32,
    settle: f64,
    list: bool,
}

const USAGE: &str = "usage: caution-demo [--list] [--scene NAME] [--shot DIR] [-w 1000] [-h 700] [--settle 1200]";

fn parse() -> Result<Args, String> {
    let mut a = Args { scene: None, shot: None, w: 1000, h: 700, settle: 1200.0, list: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = |f: &str| it.next().ok_or_else(|| format!("{f} needs a value"));
        match arg.trim_start_matches('-') {
            "list" => a.list = true,
            "scene" => a.scene = Some(val(&arg)?),
            "shot" => a.shot = Some(PathBuf::from(val(&arg)?)),
            "w" => a.w = val(&arg)?.parse().map_err(|e| format!("-w: {e}"))?,
            "h" => a.h = val(&arg)?.parse().map_err(|e| format!("-h: {e}"))?,
            "settle" => a.settle = val(&arg)?.parse().map_err(|e| format!("--settle: {e}"))?,
            "help" => return Err(USAGE.into()),
            _ => return Err(format!("unknown flag {arg}\n{USAGE}")),
        }
    }
    Ok(a)
}

fn run_one(sc: &'static Scene, a: &Args, shot: Option<&Path>) -> Result<(), String> {
    let o = caution::native::Options {
        title: format!("caution-demo - {}", sc.name),
        w: a.w,
        h: a.h,
        in_window_menu: sc.in_window_menu,
        shot: shot.map(|p| p.display().to_string()).unwrap_or_default(),
        settle_ms: a.settle,
        ..Default::default()
    };
    caution::native::run(mount(sc), o).map_err(|e| format!("{}: {e}", sc.name))
}

fn main() -> ExitCode {
    let a = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if a.list {
        for s in SCENES {
            println!("{}", s.name);
        }
        return ExitCode::SUCCESS;
    }
    let res = match (&a.scene, &a.shot) {
        (Some(name), shot) => match find(name) {
            None => Err(format!("unknown scene {name:?} (see --list)")),
            Some(sc) => {
                let path = shot.as_ref().map(|d| d.join(format!("{}.png", sc.name)));
                if let Some(d) = &a.shot {
                    let _ = std::fs::create_dir_all(d);
                }
                run_one(sc, &a, path.as_deref())
            }
        },
        (None, Some(dir)) => shot_all(&a, dir),
        (None, None) => Err(USAGE.into()),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("caution-demo: {e}");
            ExitCode::FAILURE
        }
    }
}

/// One child process per scene, as Go goldens runs one `cmd/term -shot` per scene: the
/// window system is set up and torn down per run, so no state leaks between scenes.
fn shot_all(a: &Args, dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut failed = Vec::new();
    for sc in SCENES {
        let st = std::process::Command::new(&exe)
            .args(["--scene", sc.name, "--shot"])
            .arg(dir)
            .args(["-w", &a.w.to_string(), "-h", &a.h.to_string(), "--settle", &a.settle.to_string()])
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            println!("wrote {}", dir.join(format!("{}.png", sc.name)).display());
        } else {
            failed.push(sc.name);
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("{} scene(s) failed: {}", failed.len(), failed.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_table_mirrors_the_go_baselines() {
        let names: Vec<_> = SCENES.iter().map(|s| s.name).collect();
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline");
        for n in &names {
            let dir = if n.starts_with("sb-") { "sbscenes" } else { "goldens" };
            assert!(base.join(dir).join(format!("{n}.png")).exists(), "no Go baseline for {n}");
        }
        for dir in ["goldens", "sbscenes"] {
            for e in std::fs::read_dir(base.join(dir)).unwrap() {
                let f = e.unwrap().file_name().into_string().unwrap();
                let stem = f.trim_end_matches(".png");
                assert!(names.contains(&stem), "baseline {dir}/{f} has no Rust scene");
            }
        }
        assert_eq!(names.len(), 18);
    }

    #[test]
    fn all_18_scenes_mount_over_real_sdk_and_parse_in_proto() {
        use caution::Conn;
        use std::time::Instant;

        for sc in SCENES {
            let (server, client) = caution::mem_pair();
            let handle = caution::serve_conn(
                Box::new(server),
                mount(sc),
                &caution::Options::default(),
                "vw=1000&vh=700&dpr=2",
            );
            let mut proto = caution_proto::Session::new(caution_proto::Config::default());
            let now = Instant::now();
            let mut seen_mount = false;
            // Read initial messages until mount arrives (title/theme/metrics/fonts/menu may precede or accompany it).
            for _ in 0..32 {
                let raw = client.read_message().unwrap_or_else(|e| panic!("{}: read_message: {e}", sc.name));
                let msg: serde_json::Value =
                    serde_json::from_slice(&raw).unwrap_or_else(|e| panic!("{}: json: {e}", sc.name));
                proto.handle(&msg, now, &mut |_| {});
                if msg["t"] == "mount" {
                    seen_mount = true;
                    break;
                }
            }
            assert!(seen_mount, "{}: never received mount message", sc.name);
            assert!(proto.mounted, "{}: proto session did not mount", sc.name);
            assert!(proto.store.root.is_some(), "{}: proto NodeStore has no root", sc.name);
            client.close();
            handle.close();
        }
    }

    #[cfg(feature = "client")]
    #[test]
    fn native_shot_end_to_end_smoke() {
        let dir = std::env::temp_dir().join(format!("caution-demo-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Args { scene: None, shot: Some(dir.clone()), w: 1000, h: 700, settle: 100.0, list: false };
        for name in ["controls-midnight", "sb-fx"] {
            let sc = find(name).unwrap();
            let path = dir.join(format!("{name}.png"));
            run_one(sc, &a, Some(&path)).unwrap_or_else(|e| panic!("shot {name}: {e}"));
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.len() > 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n", "{name}: bad PNG header");
            let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
            let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
            assert_eq!((w, h), (2000, 1400), "{name}: expected 2x 2000x1400 PNG");
            let _ = std::fs::remove_file(&path);
        }
        let _ = std::fs::remove_dir(&dir);
    }
}
