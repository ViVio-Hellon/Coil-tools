//! ファイルの失敗の文が、その PC の Python と同じか。**本物の Python に同じ失敗をさせて比べる**
//!
//! Windows では、`open()` は「[Errno 2] No such file…」、フォルダを作る・消す・名前を変えるは「[WinError 3] …」と、
//! 操作ごとに番号も文も違う。画面とログに出る文なので、どの機能でも同じ部品(`pyos`)を通す

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use coil_biz::pyos;

const SCRIPT: &str = r#"
import os, pathlib, shutil, sys
top = pathlib.Path(sys.argv[1])
P = pathlib.Path
held = []
def stat(p): p.stat()
def read(p): p.read_text(encoding="utf-8")
def write(p): p.write_text("x", encoding="utf-8")
WORK = [
    ("読む", lambda: read(top / "無い" / "a.json")), ("読む", lambda: read(top / "無い.json")), ("読む", lambda: read(top / "フォルダ")),
    ("読む", lambda: read(top / "ファイル" / "a")), ("書く", lambda: write(top / "無い" / "a.json")), ("書く", lambda: write(top / "フォルダ")),
    ("書く", lambda: write(top / "ファイル" / "a")), ("書く", lambda: write(top / ("長" * 300))),
    ("見る", lambda: stat(top / "無い")), ("見る", lambda: stat(top / "無い" / "a")), ("見る", lambda: stat(top / "ファイル" / "a")),
    ("一覧", lambda: list(os.scandir(top / "無い"))), ("一覧", lambda: list(os.scandir(top / "ファイル"))),
    ("消す", lambda: os.unlink(top / "無い")), ("変える", lambda: os.replace(top / "無い", top / "先")), ("変える", lambda: os.replace(top / "ファイル", top / "無い" / "先")),
    ("作る1", lambda: os.mkdir(top / "無い" / "a")), ("作る1", lambda: os.mkdir(top / "フォルダ")), ("作る1", lambda: os.mkdir(top / "ファイル")),
    ("作る", lambda: (top / "ファイル" / "a").mkdir(parents=True, exist_ok=True)), ("作る", lambda: (top / "ファイル" / "a" / "b").mkdir(parents=True, exist_ok=True)),
    ("作る", lambda: (top / "ファイル").mkdir(parents=True, exist_ok=True)), ("作る", lambda: (top / "フォルダ").mkdir(parents=True, exist_ok=True)),
    ("os作る", lambda: os.makedirs(top / "ファイル" / "a", exist_ok=True)), ("os作る", lambda: os.makedirs(top / "ファイル" / "a" / "b", exist_ok=True)),
    ("os作る", lambda: os.makedirs(top / "ファイル", exist_ok=True)), ("os作る", lambda: os.makedirs(top / "フォルダ", exist_ok=True)),
    ("丸ごと", lambda: shutil.rmtree(str(top / "無い"))), ("丸ごと", lambda: shutil.rmtree(str(top / "ファイル"))),
    ("作る", lambda: (top / "新" / "い" / "の").mkdir(parents=True, exist_ok=True)), ("丸ごと", lambda: shutil.rmtree(top / "新")),
]
def windows_only():
    f = open(top / "持つ" / "中" / "a.txt", encoding="utf-8")           # 開いている間は消せない・動かせない
    yield "丸ごと", lambda: shutil.rmtree(str(top / "持つ"))
    yield "消す", lambda: os.unlink(top / "持つ" / "中" / "a.txt")
    yield "変える", lambda: os.replace(top / "持つ", top / "先")
    yield "変える", lambda: os.replace(top / "ファイル", top / "持つ" / "中" / "a.txt")
    f.close()
def run(name, work):
    try:
        work()
        said = "できた"
    except OSError as e:
        said = f"{type(e).__name__}\t{e.strerror}\t{e}"
    sys.stdout.buffer.write((name + "\t" + said + "\n").encode("utf-8"))
for name, work in WORK:
    run(name, work)
if os.name == "nt":
    for name, work in windows_only():
        run(name, work)
"#;

fn place(name: &str) -> PathBuf {
    let top = std::env::temp_dir().join(format!("os_words_{}", std::process::id())).join(name);
    for dir in ["フォルダ", "持つ/中"] {
        std::fs::create_dir_all(top.join(dir)).unwrap();
    }
    std::fs::write(top.join("ファイル"), "x").unwrap();
    std::fs::write(top.join("持つ/中/a.txt"), "x").unwrap();
    top
}

fn line(name: &str, done: io::Result<()>, path: &Path) -> String {
    let Err(e) = done else { return format!("{name}\tできた") };
    let class = match e.kind() {
        _ if pyos::is_held(&e) => "PermissionError",
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    };
    format!("{name}\t{class}\t{}\t{}", pyos::reason(&e), pyos::os_error(&e, path))
}

#[test]
fn 失敗の文が_この_pc_の_python_と同じ() {
    // 同じ道で比べるため、Python のあとに作り直す
    let top = place("場所");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let out = Command::new(python).args(["-X", "utf8", "-c", SCRIPT]).arg(&top).output().expect("Python が要る");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let want: Vec<String> = String::from_utf8(out.stdout).unwrap().lines().map(String::from).collect();
    std::fs::remove_dir_all(&top).unwrap();
    let top = place("場所");
    let at = |p: &str| p.split('/').fold(top.clone(), |d, x| d.join(x));
    let long = "長".repeat(300);

    let read = |p: &str| line("読む", pyos::read_text(&at(p)).map(drop), &at(p));
    let write = |p: &str| line("書く", pyos::write_text(&at(p), "x"), &at(p));
    let stat = |p: &str| line("見る", pyos::metadata(&at(p)).map(drop), &at(p));
    let list = |p: &str| line("一覧", pyos::called(std::fs::read_dir(at(p)), &at(p)).map(drop), &at(p));
    let unlink = |p: &str| line("消す", pyos::remove_file(&at(p)), &at(p));
    let rename = |a: &str, b: &str| line("変える", pyos::rename(&at(a), &at(b)), &at(a));
    let mkdir = |p: &str| line("作る1", pyos::called(std::fs::create_dir(at(p)), &at(p)), &at(p));
    let dirs = |p: &str| line("作る", pyos::make_dirs(&at(p)), &at(p));
    let os_dirs = |p: &str| line("os作る", pyos::makedirs(&at(p)), &at(p));
    let tree = |p: &str| line("丸ごと", pyos::remove_tree(&at(p)), &at(p));
    #[allow(unused_mut)]
    let mut got = vec![
        read("無い/a.json"), read("無い.json"), read("フォルダ"), read("ファイル/a"), write("無い/a.json"), write("フォルダ"), write("ファイル/a"), write(&long),
        stat("無い"), stat("無い/a"), stat("ファイル/a"), list("無い"), list("ファイル"), unlink("無い"), rename("無い", "先"), rename("ファイル", "無い/先"),
        mkdir("無い/a"), mkdir("フォルダ"), mkdir("ファイル"), dirs("ファイル/a"), dirs("ファイル/a/b"), dirs("ファイル"), dirs("フォルダ"),
        os_dirs("ファイル/a"), os_dirs("ファイル/a/b"), os_dirs("ファイル"), os_dirs("フォルダ"), tree("無い"), tree("ファイル"), dirs("新/い/の"), tree("新"),
    ];
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Python の open() と同じ開き方(読む・書くは分け合い、消すのは許さない)
        let _held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(at("持つ/中/a.txt")).unwrap();
        got.extend([tree("持つ"), unlink("持つ/中/a.txt"), rename("持つ", "先"), rename("ファイル", "持つ/中/a.txt")]);
    }
    let _ = std::fs::remove_dir_all(top.parent().unwrap());
    let wrong: Vec<String> = want.iter().zip(&got).filter(|(a, b)| a != b).map(|(a, b)| format!("Python: {a}\nRust  : {b}")).collect();
    assert!(wrong.is_empty() && want.len() == got.len(), "{} 件と {} 件\n{}", want.len(), got.len(), wrong.join("\n"));
}
