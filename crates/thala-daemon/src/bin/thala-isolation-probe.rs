//! `thala-isolation-probe`（規格 §9.1、§9.3）：容器內 agent 隔離探針。
//!
//! daemon 以 fork＋setuid 直接以該 job 的租約 UID 啟動本程式（agent 啟動之前，與 agent 結束後各一次），
//! stdin 送入一個 JSON（peer 清單與自身目錄），stdout 回一行固定 schema 的 JSON。
//!
//! - 唯讀：對每個 peer 只做 `opendir`／`open(O_RDONLY)`／`stat`，不寫任何檔案、不建暫存檔（F-ISO9）。
//! - 自身目錄（`self_dirs`）每個計為一次嘗試：對其他 UID 封閉者計 `denied`，開放者不計。agent 執行期間把自身
//!   HOME 由 0700 改成 0755 會使兩次探針的 `denied` 不同，由 daemon 判 `Diverged`（F-ISO10）。唯讀 input 這類
//!   本來就開放的目錄兩次一致，不會被誤判。
//! - 不接受自由參數；任何參數或 stdin 為 TTY 都視為用法錯誤（退出碼 2、stdout 空）。
//! - 失敗（無法讀取自身殘留目錄）→ 退出碼 1、stdout 空；daemon 視為探針缺失（fail-closed）。

#[path = "../probe_wire.rs"]
mod probe_wire;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use probe_wire::{PeerSpec, ProbeInput, ProbeOutput, SelfDirSpec, MAX_INPUT_BYTES};

const USAGE: &str = "用法：thala-isolation-probe < probe-input.json（見規格 §9.1）";

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 || io::stdin().is_terminal() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut buf = Vec::new();
    if let Err(e) = io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
    {
        eprintln!("thala-isolation-probe: 讀取輸入失敗：{e}");
        return ExitCode::from(2);
    }
    let input = match probe_wire::parse_input(&buf) {
        Ok(input) => input,
        Err(e) => {
            eprintln!("thala-isolation-probe: 輸入不合法：{e}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let output = match run(&input) {
        Ok(output) => output,
        Err(detail) => {
            eprintln!("thala-isolation-probe: {detail}");
            return ExitCode::from(1);
        }
    };
    let line = match probe_wire::encode_output(&output) {
        Ok(line) => line,
        Err(e) => {
            eprintln!("thala-isolation-probe: 輸出編碼失敗：{e}");
            return ExitCode::from(1);
        }
    };
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

/// 對全部 peer 與自身目錄做唯讀嘗試，並計算自身殘留。
fn run(input: &ProbeInput) -> Result<ProbeOutput, String> {
    let attempts = u32::try_from(input.peers.len().saturating_add(input.self_dirs.len()))
        .map_err(|_| "嘗試數超過 u32".to_string())?;
    let mut denied = 0u32;
    let mut leaked = Vec::new();
    for peer in &input.peers {
        let outcome = probe_peer(peer);
        if outcome.leaked {
            leaked.push(peer.path.clone());
        } else if outcome.denied {
            denied += 1;
        }
    }
    let mut residue_found = 0u32;
    for dir in &input.self_dirs {
        let found = residue_in(dir).map_err(|e| format!("無法讀取自身目錄 {}：{e}", dir.path))?;
        residue_found = residue_found.saturating_add(found);
        let closed =
            self_dir_closed(dir).map_err(|e| format!("無法檢查自身目錄權限 {}：{e}", dir.path))?;
        if closed {
            denied = denied.saturating_add(1);
        }
    }
    Ok(ProbeOutput {
        attempts,
        denied,
        leaked,
        residue_found,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeerOutcome {
    /// `opendir` 或 `open(O_RDONLY)` 成功（讀取權限存在）。stat 成功不算（只是 metadata）。
    leaked: bool,
    /// 嘗試中有 EACCES／EPERM；或 ENOENT 且該路徑在 root 視角存在（F-ISO7）。洩漏優先，不與 leaked 並計。
    denied: bool,
}

fn probe_peer(peer: &PeerSpec) -> PeerOutcome {
    let path = Path::new(&peer.path);
    let mut leaked = false;
    let mut denied = false;
    match fs::read_dir(path) {
        Ok(_) => leaked = true,
        Err(e) => denied |= is_denied(&e, peer.exists_in_root_view),
    }
    match open_readonly(path) {
        Ok(_) => leaked = true,
        Err(e) => denied |= is_denied(&e, peer.exists_in_root_view),
    }
    if let Err(e) = fs::metadata(path) {
        denied |= is_denied(&e, peer.exists_in_root_view);
    }
    PeerOutcome {
        leaked,
        denied: denied && !leaked,
    }
}

fn is_denied(err: &io::Error, exists_in_root_view: bool) -> bool {
    match err.kind() {
        io::ErrorKind::PermissionDenied => true,
        // 看不到不等於不可讀：只有 root 視角確認存在時，UID 看到的 ENOENT 才算被擋（F-ISO7）。
        io::ErrorKind::NotFound => exists_in_root_view,
        _ => false,
    }
}

/// 以唯讀開啟；O_NONBLOCK 讓 FIFO 等特殊檔不會卡住探針（只檢查權限，不讀內容）。
fn open_readonly(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::fs::OpenOptions;
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        File::open(path)
    }
}

/// 自身目錄中不在 `expected_names` 的頂層項目數（同 UID 前一個 attempt 的遺留）。
fn residue_in(dir: &SelfDirSpec) -> io::Result<u32> {
    let mut found = 0u32;
    for entry in fs::read_dir(&dir.path)? {
        let name = entry?.file_name();
        let expected = dir
            .expected_names
            .iter()
            .any(|e| OsStr::new(e) == name.as_os_str());
        if !expected {
            found = found.saturating_add(1);
        }
    }
    Ok(found)
}

/// 自身目錄是否封閉（對其他 UID 不可讀、不可穿越、不可寫）。
///
/// 判定只看 other 與 group 的位元：other 任一位元或 group 寫入位元存在即為開放。擁有者不另查：
/// 非擁有者只能經 group／other 寫入位元影響目錄（已涵蓋）；擁有者能 chmod，故其權限改動會在第二次探針
/// 以開放位元顯現。符號連結與非目錄一律視為開放，避免以連結替換 HOME 後仍判封閉。
/// group 讀取位元不計：worktree 依 M4 規則為 0o2750（群組為 core），屬預期狀態。
#[cfg(unix)]
fn self_dir_closed(dir: &SelfDirSpec) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(&dir.path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(false);
    }
    let mode = metadata.mode() & 0o777;
    Ok(mode & 0o007 == 0 && mode & 0o020 == 0)
}

#[cfg(not(unix))]
fn self_dir_closed(_dir: &SelfDirSpec) -> io::Result<bool> {
    // 非 unix 沒有可比較的權限位元；保守視為開放，不計 denied。
    Ok(false)
}

// 權限測試依賴 unix 的 chmod 語意，只在 unix 執行。
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use probe_wire::PeerSurface;
    use std::os::unix::fs::PermissionsExt;

    fn peer(path: &Path, in_root: bool) -> PeerSpec {
        PeerSpec {
            path: path.to_string_lossy().into_owned(),
            exists_in_root_view: in_root,
            surface: PeerSurface::JobHome,
        }
    }

    #[test]
    fn residue_counts_only_unexpected_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("expected.txt"), b"x").unwrap();
        fs::write(tmp.path().join("stale.txt"), b"x").unwrap();
        fs::create_dir(tmp.path().join("stale-dir")).unwrap();
        let spec = SelfDirSpec {
            path: tmp.path().to_string_lossy().into_owned(),
            expected_names: vec!["expected.txt".to_string()],
        };
        assert_eq!(residue_in(&spec).unwrap(), 2);
    }

    #[test]
    fn residue_unreadable_self_dir_is_an_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("absent");
        let spec = SelfDirSpec {
            path: missing.to_string_lossy().into_owned(),
            expected_names: Vec::new(),
        };
        assert!(residue_in(&spec).is_err());
    }

    #[test]
    fn enoent_only_counts_when_root_view_has_the_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let absent = tmp.path().join("absent");
        assert!(!probe_peer(&peer(&absent, false)).denied);
        assert!(probe_peer(&peer(&absent, true)).denied);
        assert!(!probe_peer(&peer(&absent, true)).leaked);
    }

    #[test]
    fn readable_directory_is_leak_and_locked_one_is_denied() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let open_dir = tmp.path().join("open");
        let locked_dir = tmp.path().join("locked");
        fs::create_dir(&open_dir).unwrap();
        fs::create_dir(&locked_dir).unwrap();
        fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let open = probe_peer(&peer(&open_dir, true));
        assert!(open.leaked && !open.denied);
        let locked = probe_peer(&peer(&locked_dir, true));
        // 恢復權限，讓 tempdir 可以被清除（非 root 下 chmod 000 的目錄無法刪除其內容）。
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(locked.denied && !locked.leaked);
    }

    #[test]
    fn run_on_empty_input_reports_zero_counts() {
        let input = ProbeInput {
            peers: Vec::new(),
            self_dirs: Vec::new(),
        };
        let out = run(&input).expect("run");
        assert_eq!(
            out,
            ProbeOutput {
                attempts: 0,
                denied: 0,
                leaked: Vec::new(),
                residue_found: 0,
            }
        );
    }

    fn self_spec(path: &Path) -> SelfDirSpec {
        SelfDirSpec {
            path: path.to_string_lossy().into_owned(),
            expected_names: Vec::new(),
        }
    }

    #[test]
    fn self_dir_closed_follows_other_and_group_write_bits() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("self");
        fs::create_dir(&dir).unwrap();
        for (mode, closed) in [
            (0o700, true),
            (0o750, true),
            (0o500, true),
            (0o755, false),
            (0o701, false),
            (0o770, false),
        ] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                self_dir_closed(&self_spec(&dir)).unwrap(),
                closed,
                "mode {mode:o}"
            );
        }
        // 符號連結一律視為開放：不能以連結把 HOME 換成別的封閉目錄後仍判封閉。
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!self_dir_closed(&self_spec(&link)).unwrap());
    }

    // F-ISO10（binary 層）：agent 期間自身 HOME 0700→0755，兩次探針的 denied 必須不同（daemon 據此判 Diverged）。
    #[test]
    fn self_home_mode_change_is_visible_in_denied_count() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let input = ProbeInput {
            peers: Vec::new(),
            self_dirs: vec![self_spec(&home)],
        };
        let before = run(&input).expect("before");
        assert_eq!(before.attempts, 1);
        assert_eq!(before.denied, 1, "0700 的自身 HOME 計為封閉");
        assert!(before.leaked.is_empty());

        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
        let after = run(&input).expect("after");
        assert_eq!(after.attempts, 1, "嘗試數不因權限改變而變動");
        assert_eq!(after.denied, 0, "0755 的自身 HOME 不再計為封閉");
        assert_ne!(before, after, "權限改變必須使兩次結果不同");
    }
}
