//! `pm update` 시험의 공통 틀(R6-06) — 실행 파일 안 출하본으로 채울 git 홈. 설치가 깐 진입 문서·어댑터 설정(출하본 그대로), 설치 기록,
//! 판별 자기 행 하나의 manifest, local.conf 를 둔다. `pm` 은 언제나 `--home <홈>` 이고 홈 폴더 환경 변수도 시험 폴더 안이다.

use super::{git, hermetic, Run, Tmp};
use pm_core::adapter_judgment::content_sha256;
use pm_core::install_rules::{Weight, HARNESS_TEMPLATE_DIRS, INSTANCE_OWNED_ADAPTER_FILES};
use pm_core::shipped_record::{apply_receipt_patch, entry_kind, new_receipt_document, render_install_receipt, EntryKind, ReceiptPatch, ShippedEntry};
use pm_core::ENGINE_REV;
use pm_infra::shipped::template_files;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const ROLE: &str = ".project_manager/wiki/pm_role.md";
pub const RECEIPT: &str = ".project_manager/install.json";
pub const MANIFEST: &str = ".project_manager/engine.manifest";
pub const CONF: &str = "project.name=Acme\nproject.tagline=한 줄\nproject.date=2026-12-10\n";
pub const CARD: &str = ".claude/agents/developer.md";
/// 시험 PATH 에 하네스가 없을 때 갱신의 하네스 설정 반영(R7-05)이 표준 오류에 내는 알림(claude 홈).
pub const CLAUDE_NOT_ON_PATH: &str =
    "사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): claude. 실행 파일을 설치한 뒤 `pm config apply` 를 다시 실행하십시오.\n";

pub struct UpdateHome {
    pub tmp: Tmp,
    pub home: PathBuf,
}

/// 하네스의 판 폴더 이름(`claude` → `claude_code`).
/// 기록을 올린 명령이 이 PC 에 남기는 것(저장소 잠금, 임시 폴더의 자리, 시각이 든 상황판).
const LEFT_BY_RECORDS: [&str; 3] = [".project_manager/.local/home-git.lock", ".project_manager/.local/tmp", ".project_manager/wiki/board.md"];

pub fn template_dir_of(harness: &str) -> &'static str {
    HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).expect("등록 하네스").1[0]
}

/// 홈 상대 `/` 경로를 마디마다 이은 경로.
pub fn rel_path(home: &Path, rel: &str) -> PathBuf {
    let mut path = home.to_path_buf();
    path.extend(rel.split('/'));
    path
}

pub fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

impl UpdateHome {
    /// claude 홈(설치가 깐 `CLAUDE.md`·`.claude/settings.json`).
    pub fn new(tag: &str, conf: &str) -> UpdateHome {
        UpdateHome::build(tag, conf, "claude", &[], "")
    }

    /// `host` 하네스 홈 — 설치가 깐 인스턴스 소유 파일(진입 문서·어댑터 설정, 출하본 그대로)과 그 기록 항목, 설치 기록 하네스(`host` 와
    /// `added`), 판별 자기 행과 `manifest_tail`(추가 하네스 구획 등)의 manifest, local.conf 를 둔 git 홈. 첫 `pm update` 가 출하본으로 채운다.
    pub fn build(tag: &str, conf: &str, host: &'static str, added: &[&'static str], manifest_tail: &str) -> UpdateHome {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        let template_dir = template_dir_of(host);
        let harnesses: Vec<&'static str> = std::iter::once(host).chain(added.iter().copied()).collect();
        let mut set: Vec<(String, ShippedEntry)> = Vec::new();
        for harness in &harnesses {
            let owned = INSTANCE_OWNED_ADAPTER_FILES.iter().find(|(name, _)| name == harness).expect("등록 하네스").1;
            for (rel, file) in template_files(template_dir_of(harness), Weight::Full).unwrap() {
                if !owned.contains(&rel.as_str()) || set.iter().any(|(done, _)| *done == rel) {
                    continue;
                }
                write(&rel_path(&home, &rel), file.bytes);
                let digest = content_sha256(file.bytes);
                let entry = match entry_kind(&rel) {
                    EntryKind::AdapterConfig => ShippedEntry::AdapterConfig { sha256: digest.clone(), template: file.key.into(), template_sha256: digest, version: ENGINE_REV.into() },
                    _ => ShippedEntry::EntryDocument { template: file.key.into(), template_sha256: digest, version: ENGINE_REV.into() },
                };
                set.push((rel, entry));
            }
        }
        let mut document = new_receipt_document();
        apply_receipt_patch(&mut document, &ReceiptPatch { harnesses: Some(harnesses), set, remove: Vec::new() }).unwrap();
        write(&rel_path(&home, RECEIPT), render_install_receipt(&document).as_bytes());
        let self_row = format!(".project_manager/engine.manifest    @source=templates/{template_dir}/.project_manager/engine.manifest\n{manifest_tail}");
        write(&rel_path(&home, MANIFEST), self_row.as_bytes());
        write(&rel_path(&home, ".project_manager/local.conf"), conf.as_bytes());
        write(&home.join(".gitignore"), b"/.project_manager/.local/\n/.project_manager/install.json\n");
        crate::common::write_engine_pin(&home);
        git(&tmp, &home, &["init", "-q"]);
        git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let made = UpdateHome { tmp, home };
        made.commit();
        made
    }

    pub fn commit(&self) {
        git(&self.tmp, &self.home, &["add", "-A"]);
        git(&self.tmp, &self.home, &["commit", "-q", "--allow-empty", "-m", "x"]);
    }

    /// `pm --home <홈> <args…>` 명령(띄우지 않음).
    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(&self.home).args(args).current_dir(&self.home);
        cmd
    }

    /// `args` 가 설치본을 판정하는 `pm update` 꼴이면 그 줄(`--check`·`--changes` 는 판정하지 않는다).
    pub fn install_lines(&self, args: &[&str]) -> String {
        let update = args.first() == Some(&"update") || args.starts_with(&["config", "update"]);
        match (update && !args.contains(&"--check") && !args.contains(&"--changes"), args.contains(&"--dry-run")) {
            (false, _) => String::new(),
            (true, false) => crate::common::kept_install_line(&self.tmp.0),
            (true, true) => crate::common::dry_kept_install_line(&self.tmp.0),
        }
    }

    pub fn pm(&self, args: &[&str]) -> Run {
        let output = self.command(args).output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        rel_path(&self.home, rel)
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap()
    }

    /// 홈 트리 바이트(`.git`·갱신 잠금과 기록이 남기는 것 제외, 링크는 표지).
    pub fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if rel == ".git" || LEFT_BY_RECORDS.contains(&rel.as_str()) || rel.ends_with("update.lock") {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    found.push((rel, b"<link>".to_vec()));
                } else if meta.is_dir() {
                    found.push((rel, b"<dir>".to_vec()));
                    walk(base, &path, found);
                } else {
                    // 큰 파일(1MiB 초과)은 길이와 sha256 표식으로 둔다 — 같음 판정은 그대로이고 실패 글이 수 GB 로 불지 않는다.
                    let bytes = std::fs::read(&path).unwrap();
                    let kept = if bytes.len() <= 1 << 20 { bytes } else { format!("<file {} bytes sha256 {}>", bytes.len(), pm_core::sha256::sha256_hex(&bytes)).into_bytes() };
                    found.push((rel, kept));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.home, &self.home, &mut found);
        found.sort();
        found
    }

    /// 막는 조건 — 1, 표준 출력 없음(`pm update` 는 설치본 판정 줄만), 표준 오류가 `head` 로 시작, 홈 트리 바이트 그대로.
    pub fn refused(&self, args: &[&str], head: &str) {
        let before = self.snapshot();
        let run = self.pm(args);
        assert_eq!((run.code, run.out.as_str()), (1, self.install_lines(args).as_str()), "{args:?} {}", run.err);
        assert!(run.err.starts_with(head), "{args:?}: {}", run.err);
        assert_eq!(self.snapshot(), before, "{args:?}: 막는 조건에서 홈을 바꿨다");
    }
}

