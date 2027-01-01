//! プロセスまわり(OS を直に呼ぶ所はここに集める)。

/// 起動時刻(OS の値そのまま)。動いていなければ `None`。
/// 番号は使い回されるので、必ずこの値と組で本人かを確かめる
#[cfg(windows)]
pub fn started(pid: u32) -> Option<u64> {
    unsafe {
        let h = win::OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if h.is_null() {
            return None;
        }
        let (mut c, mut e, mut k, mut u, mut code) = (0u64, 0u64, 0u64, 0u64, 0u32);
        let ok = win::GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        let alive = win::GetExitCodeProcess(h, &mut code) != 0 && code == 259; // STILL_ACTIVE
        win::CloseHandle(h);
        (ok && alive).then_some(c)
    }
}

#[cfg(not(windows))]
pub fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    if fields.first() == Some(&"Z") {
        return None; // 終わったが親が片付けていない
    }
    fields.get(19)?.parse().ok()
}

/// 落とす(--stop --force で答えなかったときだけ。本人かは呼ぶ側が確かめる)
#[cfg(windows)]
pub fn kill(pid: u32) -> bool {
    unsafe {
        let h = win::OpenProcess(0x0001, 0, pid); // PROCESS_TERMINATE
        if h.is_null() {
            return false;
        }
        let ok = win::TerminateProcess(h, 1) != 0;
        win::CloseHandle(h);
        ok
    }
}

#[cfg(not(windows))]
pub fn kill(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe { kill(pid as i32, 9) == 0 }
}

/// 自分の標準入出力を、これから起こす子へ引き継がせない。
///
/// ランチャーは exe の標準出力をパイプで読む。Windows では引き継げる取っ手が子(cscript)にも
/// 渡るので、そのままだと契約の標準出力を子が握り続けてしまう
pub fn keep_std_handles_private() {
    #[cfg(windows)]
    unsafe {
        for n in [-10i32, -11, -12] {
            let h = win::GetStdHandle(n as u32);
            if !h.is_null() && h as isize != -1 {
                win::SetHandleInformation(h, 1, 0); // HANDLE_FLAG_INHERIT を外す
            }
        }
    }
}

/// 標準出力がどこにもつながっていないときだけ、呼び出し元のコンソールへ書けるようにする。
/// パイプ・ファイルにつながっているとき(ランチャー・bat)は、それをそのまま使う(契約 §10)
pub fn attach_console() {
    #[cfg(windows)]
    unsafe {
        let h = win::GetStdHandle(-11i32 as u32);
        if h.is_null() || h as isize == -1 {
            win::AttachConsole(u32::MAX); // 親のコンソール
        }
    }
}

/// 人がキーを押して答えられる窓から呼ばれたか(stop.bat の「強制終了しますか」を出してよいか)。
///
/// ランチャーなどが窓を出さずに呼んだとき、質問を出すと誰も答えられずに止まり続ける
#[cfg(windows)]
pub fn can_ask() -> bool {
    unsafe {
        win::AttachConsole(u32::MAX);
        let window = win::GetConsoleWindow();
        if window.is_null() {
            return false; // コンソールが無い・窓なしで起こされた
        }
        // ふつうのコンソールの窓が隠れている(ウィンドウ非表示で起こされた)。
        // Windows Terminal の下では別の種類の見えない窓になるので、種類も見る
        let mut name = [0u16; 64];
        let n = win::GetClassNameW(window, name.as_mut_ptr(), 64).max(0) as usize;
        if String::from_utf16_lossy(&name[..n]) == "ConsoleWindowClass" && win::IsWindowVisible(window) == 0 {
            return false;
        }
        // 標準入力が差し替えられていない(キーボードのまま)
        let input = win::GetStdHandle(-10i32 as u32);
        let mut mode = 0u32;
        input.is_null() || input as isize == -1 || win::GetConsoleMode(input, &mut mode) != 0
    }
}

#[cfg(not(windows))]
pub fn can_ask() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

/// プロセスの起動時刻を 1970年からの秒に直す(前の版が書いた錠の時刻と比べる)
#[cfg(windows)]
pub fn started_secs(pid: u32) -> Option<f64> {
    started(pid).map(|t| t as f64 / 1e7 - 11_644_473_600.0)
}
#[cfg(not(windows))]
pub fn started_secs(pid: u32) -> Option<f64> {
    let boot = std::fs::read_to_string("/proc/stat").ok()?;
    let boot: f64 = boot.lines().find_map(|l| l.strip_prefix("btime "))?.trim().parse().ok()?;
    started(pid).map(|ticks| boot + ticks as f64 / 100.0)
}

/// 前の版を動かしていた Python か(落とす前の確かめ)
#[cfg(windows)]
pub fn looks_like_python(pid: u32) -> bool {
    let mut name = [0u16; 1024];
    let mut size = name.len() as u32;
    let ok = unsafe {
        let h = win::OpenProcess(0x1000, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = win::QueryFullProcessImageNameW(h, 0, name.as_mut_ptr(), &mut size) != 0;
        win::CloseHandle(h);
        ok
    };
    let path = String::from_utf16_lossy(&name[..size as usize]).to_lowercase();
    ok && path.rsplit('\\').next().is_some_and(|n| n.starts_with("python") || n == "py.exe" || n == "pyw.exe")
}
#[cfg(not(windows))]
pub fn looks_like_python(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains("start_app.py"))
}

/// 割り当てたドライブ(共有)の上か
pub fn is_network_drive(path: &str) -> bool {
    #[cfg(windows)]
    if path.as_bytes().get(1) == Some(&b':') {
        let root: Vec<u16> = path[..2].encode_utf16().chain([92, 0]).collect();
        return unsafe { win::GetDriveTypeW(root.as_ptr()) } == 4;
    }
    let _ = path;
    false
}

/// 「Windows 10.0.19045」
#[cfg(windows)]
pub fn windows_version() -> String {
    let mut v = win::OsVersion { size: std::mem::size_of::<win::OsVersion>() as u32, major: 0, minor: 0, build: 0, platform: 0, text: [0; 128] };
    unsafe { win::RtlGetVersion(&mut v) };
    format!("Windows {}.{}.{}", v.major, v.minor, v.build)
}

/// 窓がまだ無いときの知らせ。ランチャー管理下と、押す人のいない自動の確認では出さない
pub fn notice(text: &str) {
    crate::logs::info(&format!("知らせ: {text}"));
    if crate::control::launcher() || std::env::var_os("COIL_PACKING_TOOLS_QUIET").is_some() {
        return;
    }
    #[cfg(windows)]
    unsafe {
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide(&crate::config::display_name()));
        win::MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x40);
    }
    #[cfg(not(windows))]
    crate::control::out_line(text);
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    pub type Handle = *mut c_void;

    #[repr(C)]
    pub struct OsVersion {
        pub size: u32,
        pub major: u32,
        pub minor: u32,
        pub build: u32,
        pub platform: u32,
        pub text: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        pub fn RtlGetVersion(v: *mut OsVersion) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        pub fn GetProcessTimes(h: Handle, c: *mut u64, e: *mut u64, k: *mut u64, u: *mut u64) -> i32;
        pub fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        pub fn TerminateProcess(h: Handle, code: u32) -> i32;
        pub fn CloseHandle(h: Handle) -> i32;
        pub fn GetStdHandle(n: u32) -> Handle;
        pub fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
        pub fn AttachConsole(pid: u32) -> i32;
        pub fn GetConsoleWindow() -> Handle;
        pub fn QueryFullProcessImageNameW(h: Handle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        pub fn GetDriveTypeW(root: *const u16) -> u32;
        pub fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn IsWindowVisible(w: Handle) -> i32;
        pub fn GetClassNameW(w: Handle, name: *mut u16, max: i32) -> i32;
        pub fn MessageBoxW(w: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 自分は動いていて_終わった子は居ない() {
        assert!(started(std::process::id()).is_some());
        let mut child = std::process::Command::new(if cfg!(windows) { "whoami" } else { "true" })
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        assert!(started(pid).is_none());
    }
}
