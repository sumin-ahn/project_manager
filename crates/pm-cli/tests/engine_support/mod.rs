//! 실행 파일 받기·교체 시험의 도우미(R6-07 설계 19장) — 가짜 `pm`(예제 `fake_pm.rs` 를 이 시험 프로세스가 `rustc` 로 한 번 컴파일하고
//! 정체 꼬리를 붙인다), `file://` 릴리즈 거울, 받는 곳을 기록하는 curl 감싸개(Unix). 네트워크를 쓰지 않는다: 받는 곳은 언제나 임시
//! 폴더의 `file://` 거울이고, 감싸개는 `file://` 밖 주소를 띄우지 않고 7(연결 실패)로 끝난다.
#![allow(dead_code)]

use pm_core::engine_pin::EngineIdentity;
use pm_core::release_rules::{release_asset, SUMS_NAME};
use pm_core::sha256::sha256_hex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const FAKE_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/fake_pm.rs");
const EDITION: &str = "2021";
const TAIL_MARK: &str = "\n#pm-fake-identity=";

fn rustc() -> OsString {
    if let Some(rustc) = std::env::var_os("RUSTC") {
        return rustc;
    }
    if let Some(cargo) = std::env::var_os("CARGO") {
        let sibling = Path::new(&cargo).with_file_name(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        if sibling.is_file() {
            return sibling.into_os_string();
        }
    }
    OsString::from("rustc")
}

/// 꼬리 없는 가짜 `pm` 바이트(이 프로세스에서 한 번 컴파일).
pub fn fake_pm_base() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fake-pm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "fake_pm.exe" } else { "fake_pm" });
        let output = Command::new(rustc()).args(["--edition", EDITION, "--crate-name", "fake_pm", "-o"]).arg(&exe).arg(FAKE_SOURCE).output().unwrap();
        assert!(output.status.success(), "가짜 pm 컴파일 실패: {}", String::from_utf8_lossy(&output.stderr));
        let bytes = std::fs::read(&exe).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        bytes
    })
}

/// 정체 꼬리를 붙인 가짜 `pm`.
pub fn fake_pm(identity: &EngineIdentity) -> Vec<u8> {
    let mut bytes = fake_pm_base().to_vec();
    bytes.extend(format!("{TAIL_MARK}{} {}\n", identity.version, identity.commit).as_bytes());
    bytes
}

pub fn identity(version: &str, commit_digit: char) -> EngineIdentity {
    EngineIdentity { version: version.into(), commit: commit_digit.to_string().repeat(40) }
}

/// 이 시험이 띄우는 `pm` 의 정체.
pub fn running() -> EngineIdentity {
    pm_cli::engine_identity()
}

/// 이 OS·아키텍처의 자산 이름.
pub fn asset() -> &'static str {
    release_asset(std::env::consts::OS, std::env::consts::ARCH).expect("시험은 자산이 있는 대상에서 돈다")
}

/// `file://` 주소(Windows 는 `file:///C:/…`).
pub fn file_url(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) {
        format!("file:///{}", text.replace('\\', "/"))
    } else {
        format!("file://{text}")
    }
}

/// `<root>/download/<판>/` 꼴의 릴리즈 거울.
pub struct Mirror {
    pub root: PathBuf,
}

impl Mirror {
    pub fn new(root: PathBuf) -> Mirror {
        std::fs::create_dir_all(&root).unwrap();
        Mirror { root }
    }

    pub fn url(&self) -> String {
        file_url(&self.root)
    }

    fn folder(&self, version: Option<&str>) -> PathBuf {
        match version {
            Some(version) => self.root.join("download").join(version),
            None => self.root.join("latest").join("download"),
        }
    }

    /// 자산과 그 sha256 으로 만든 `SHA256SUMS`(sha256sum 꼴). `version` 이 None 이면 최신 자리.
    pub fn publish(&self, version: Option<&str>, assets: &[(&str, &[u8])]) {
        let sums: String = assets.iter().map(|(name, bytes)| format!("{}  {name}\n", sha256_hex(bytes))).collect();
        self.publish_with_sums(version, assets, &sums);
    }

    /// 최신 자리에 자산과 `SHA256SUMS`, 그 정체의 `VERSION`(`pm update` 는 최신의 정체를 `VERSION` 으로 먼저 정한다).
    pub fn publish_latest(&self, identity: &EngineIdentity, assets: &[(&str, &[u8])]) {
        self.publish(None, assets);
        std::fs::write(self.folder(None).join(pm_core::release_rules::VERSION_NAME), format!("{}\n", identity.version_line())).unwrap();
    }

    pub fn publish_with_sums(&self, version: Option<&str>, assets: &[(&str, &[u8])], sums: &str) {
        let folder = self.folder(version);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        for (name, bytes) in assets {
            std::fs::write(folder.join(name), bytes).unwrap();
        }
        std::fs::write(folder.join(SUMS_NAME), sums).unwrap();
    }
}

/// 이 프로세스 PATH 에서 이름을 찾는다.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
}

/// curl 감싸개(Unix): 인자를 `log` 에 한 줄로 적고, 마지막 인자가 `file://` 주소일 때만 실제 curl 로 넘긴다. 그 밖은 7.
/// `pause` 가 참이면 넘기기 전에 오래 기다린다(받는 중 Ctrl+C 시험).
#[cfg(unix)]
pub fn curl_wrapper(dir: &Path, log: &Path, pause: bool) {
    let real = which("curl").expect("시험 PC 에 curl 이 있다");
    std::fs::create_dir_all(dir).unwrap();
    let wait = if pause { "sleep 30\n" } else { "" };
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{wait}for last in \"$@\"; do :; done\ncase $last in\n  file://*) exec '{}' \"$@\" ;;\n  *) exit 7 ;;\nesac\n",
        log.display(),
        real.display()
    );
    crate::common::fake_exec::write_executable(&dir.join("curl"), body);
}

/// 받는 곳을 바꾸는 curl 감싸개(Unix): 인자를 `log` 에 한 줄로 적고, 마지막 인자(주소)가 `from` 으로 시작하면 그 머리를 `to`(`file://`
/// 거울)로 바꿔 실제 curl 로 넘긴다. `file://` 주소는 그대로 넘기고, 그 밖은 띄우지 않고 7 이다(네트워크 0). 기록은 바꾸기 전 주소다.
#[cfg(unix)]
pub fn curl_redirect_wrapper(dir: &Path, log: &Path, from: &str, to: &str) {
    let real = which("curl").expect("시험 PC 에 curl 이 있다");
    std::fs::create_dir_all(dir).unwrap();
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nfor last in \"$@\"; do :; done\ncase $last in\n  '{from}'*) url='{to}'\"${{last#'{from}'}}\" ;;\n  file://*) url=$last ;;\n  *) exit 7 ;;\nesac\n\
         n=$#; i=0\nfor a in \"$@\"; do\n  i=$((i+1))\n  if [ $i -eq 1 ]; then set --; fi\n  if [ $i -eq $n ]; then set -- \"$@\" \"$url\"; else set -- \"$@\" \"$a\"; fi\ndone\nexec '{real}' \"$@\"\n",
        log = log.display(),
        real = real.display()
    );
    crate::common::fake_exec::write_executable(&dir.join("curl"), body);
}

/// 시험 설치 폴더와 `first` 를 앞에 둔 PATH 글 — 나머지는 실제 하네스가 든 폴더를 뺀 이 프로세스 PATH 다(R7-05 뒤 설치·갱신이 하네스
/// 설정 반영의 조회로 PATH 의 하네스를 띄운다). 시험 설치 폴더는 `first` 가 든 시험 뿌리(격리 사용자 홈을 가진 위 폴더)의 것이다.
pub fn path_with(first: &Path) -> OsString {
    let root = first.ancestors().find(|dir| dir.join(crate::common::ISOLATED_USER_HOME).is_dir()).expect("시험 뿌리 아래 폴더다");
    let head = [crate::common::isolated_install_dir(root), first.to_path_buf()];
    std::env::join_paths(head.into_iter().chain(crate::common::harness_free_path())).unwrap()
}
