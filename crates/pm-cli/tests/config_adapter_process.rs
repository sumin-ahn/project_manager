//! 실제 실행 파일 `pm --home <홈> config sync-adapter-config …`·`config status --json --with-adapters` 시험(R6-03 설계 8장·14.3절): 인자,
//! 종료 코드, 표준 출력·오류 바이트, 쓰는 파일(목록·검사·현황은 0), 받아들이기와 기록, 세트 받아들이기, 기록 쓰기 실패. 홈은 시험 폴더 안의
//! 임시 홈이고 홈 폴더 환경 변수도 그 안으로 돌린다(사용자 하네스 설정을 읽지 않는다). 하네스를 띄우지 않는다.

use crate::common;

use common::{git, hermetic, Run, Tmp};
use pm_core::adapter_judgment::content_sha256;
use pm_core::hook_set_rules::hook_binary_rel;
use pm_core::platform::Os;
use pm_core::install_rules::Weight;
use pm_core::ENGINE_REV;
use pm_infra::shipped::template_files;
use std::path::{Path, PathBuf};

const HOME_GITIGNORE: &str = "/.project_manager/.local/\n";

struct AdapterHome {
    tmp: Tmp,
    home: PathBuf,
}

impl AdapterHome {
    /// 하네스의 소유 파일(채널 설정과 진입 문서)을 출하본 그대로 깐 git 홈과 설치 기록.
    fn new(tag: &str, harnesses: &[(&str, &str)], shipped: &str) -> AdapterHome {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
        common::write_engine_pin(&home);
        for (harness, template_dir) in harnesses {
            let owned: &[&str] = match *harness {
                "codex" => &[".codex/hooks.json", ".codex/config.toml", "AGENTS.md"],
                "claude" => &[".claude/settings.json", "CLAUDE.md"],
                _ => &[".opencode/opencode.jsonc", "AGENTS.md"],
            };
            for (rel, file) in template_files(template_dir, Weight::Full).unwrap() {
                if owned.contains(&rel.as_str()) {
                    write(&home.join(&rel), file.bytes);
                }
            }
        }
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        // 설정이 부르는 홈 실행 파일 자리(R7-09 훅 세트 검사).
        write(&home.join(hook_binary_rel(Os::CURRENT)), b"binary");
        let names: Vec<String> = harnesses.iter().map(|(name, _)| format!("\"{name}\"")).collect();
        write(&home.join(".project_manager/install.json"), format!("{{\"harnesses\": [{}], \"shipped\": {shipped}}}\n", names.join(", ")).as_bytes());
        write(&home.join(".gitignore"), HOME_GITIGNORE.as_bytes());
        git(&tmp, &home, &["init", "-q"]);
        git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&tmp, &home, &["add", "-A"]);
        git(&tmp, &home, &["commit", "-q", "-m", "home"]);
        AdapterHome { tmp, home }
    }

    fn pm(&self, args: &[&str]) -> Run {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(&self.home).args(args).current_dir(&self.home);
        let output = cmd.output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
    }

    fn sync(&self, args: &[&str]) -> Run {
        let mut full = vec!["config", "sync-adapter-config"];
        full.extend(args);
        self.pm(&full)
    }

    fn path(&self, rel: &str) -> PathBuf {
        let mut path = self.home.clone();
        path.extend(rel.split('/'));
        path
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap()
    }

    /// 홈 파일 바이트(`.git`·잠금 파일 제외).
    fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if rel == ".git" || rel.ends_with(".lock") {
                    continue;
                }
                if path.is_dir() {
                    walk(base, &path, found);
                } else {
                    found.push((rel, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.home, &self.home, &mut found);
        found.sort();
        found
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

const CODEX: [(&str, &str); 1] = [("codex", "codex")];

fn hooks_entry(sha: &str) -> String {
    format!(r#""hooks.json-entry": 0, ".codex/hooks.json": {{"sha256": "{sha}", "template": "templates/codex/.codex/hooks.json", "template_sha256": "old", "version": "v1.9.0"}}"#)
        .replace(r#""hooks.json-entry": 0, "#, "")
}

fn config_entry(sha: &str) -> String {
    format!(r#"".codex/config.toml": {{"sha256": "{sha}", "template": "templates/codex/.codex/config.toml", "template_sha256": "old", "version": "v1.9.0"}}"#)
}

/// 목록·검사·현황은 아무 파일도 쓰지 않는다. 인자 오용은 2(`--from`, 두 갈래, `--with-adapters` 만). 현황 `--with-adapters` 는 기계 JSON 한 줄과
/// `harnesses`·`adapters`·`missing_for_latest` 를 낸다. `test_from_without_json_is_usage_error`, `test_with_adapters_source_unresolved_errors`
/// (바꿔 옮김: `--from` 없음, 기록 없는 홈은 `[중단]`).
#[test]
fn read_only_commands_write_nothing() {
    let home = AdapterHome::new("adapter-read", &CODEX, "{}");
    let before = home.snapshot();
    let list = home.sync(&[]);
    assert_eq!((list.code, list.err.as_str()), (0, ""));
    assert!(list.out.starts_with(&format!("# 어댑터 config 판정 (소스: pm {ENGINE_REV})\n")), "{}", list.out);
    assert_eq!(home.sync(&["--list"]).out, list.out);
    let check = home.sync(&["--check"]);
    assert_eq!(check.code, 0, "{}", check.err);
    assert!(!check.out.contains("버전 요약은 기준 기록별 수명"), "{}", check.out);
    let status = home.pm(&["config", "status", "--json", "--with-adapters"]);
    assert_eq!((status.code, status.err.as_str()), (0, ""));
    assert!(status.out.ends_with('\n') && status.out.matches('\n').count() == 1);
    assert!(status.out.contains("\"harnesses\": [\"codex\"], \"conf\": {") && status.out.contains("\"missing_for_latest\": []"), "{}", status.out);
    assert!(status.out.contains(&format!("\"adapters\": {{\"source\": \"pm {ENGINE_REV}\", \"files\": [{{\"path\": \".codex/config.toml\"")), "{}", status.out);
    assert_eq!(home.snapshot(), before, "읽기 명령이 파일을 썼다");
    for args in [&["--from", "x"][..], &["--list", "--check"], &["--accept-all", "--accept", ".codex/hooks.json"]] {
        let run = home.sync(args);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{args:?}");
    }
    let usage = home.pm(&["config", "status", "--with-adapters"]);
    assert_eq!((usage.code, usage.out.as_str()), (2, ""));
    assert_eq!(usage.err, "[중단] --with-adapters 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm-config status --json --with-adapters` 로 다시 실행하라.\n");
    assert_eq!(usage.err.len(), 172);
    assert_eq!(home.pm(&["config", "status", "--json", "--from", "x"]).code, 2);
    std::fs::remove_file(home.path(".project_manager/install.json")).unwrap();
    let missing = home.pm(&["config", "status", "--json", "--with-adapters"]);
    assert_eq!((missing.code, missing.out.as_str()), (1, ""));
    assert!(missing.err.starts_with("[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: "), "{}", missing.err);
    let plain = home.pm(&["config", "status", "--json"]);
    assert!(plain.out.contains("\"harnesses\": null"), "{}", plain.out);
}

/// `test_with_adapters_keeps_a_deleted_managed_file_as_a_null_status_row`(옮김) — 지운 managed 파일은 `status: null` 행으로 남는다.
/// `test_with_adapters_feature_table_and_distance`, `test_with_adapters_diffs_against_baseline_rev_and_latest`(바꿔 옮김: 기준 diff 는 기록 출하본이
/// 지금과 같을 때만).
#[test]
fn status_rows_for_deleted_and_edited_configs() {
    let template = template_files("codex", Weight::Full).unwrap().into_iter().find(|(rel, _)| rel == ".codex/config.toml").unwrap().1;
    let shipped = format!(
        "{{\".codex/config.toml\": {{\"sha256\": \"x\", \"template\": \"{}\", \"template_sha256\": \"{}\", \"version\": \"v1.9.0\"}}}}",
        template.key,
        content_sha256(template.bytes)
    );
    let home = AdapterHome::new("adapter-status", &CODEX, &shipped);
    std::fs::remove_file(home.path(".codex/hooks.json")).unwrap();
    let edited = format!("{}sandbox_mode = \"danger-full-access\"\n", std::str::from_utf8(template.bytes).unwrap().replace("sandbox_mode", "# sandbox_mode"));
    write(&home.path(".codex/config.toml"), edited.as_bytes());
    let run = home.pm(&["config", "status", "--json", "--with-adapters"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains(r#"{"path": ".codex/hooks.json", "harness": "codex", "mode": "managed", "status": null, "template_rev": null, "diff_lines": {"added": null, "removed": null}, "diff_vs_baseline": null, "diff_vs_latest": "", "features": [], "distance": 0}"#), "{}", run.out);
    assert!(run.out.contains(r#""status": "edited", "template_rev": "v1.9.0", "diff_lines": {"added": "#), "{}", run.out);
    assert!(run.out.contains(r#""diff_vs_baseline": "--- .codex/config.toml@v1.9.0\n+++ .codex/config.toml\n"#), "{}", run.out);
    // 끝에 더한 줄은 `[sandbox_workspace_write]` 표 안이라 맨 위 `sandbox_mode` 는 빠진 것으로 본다(Python 과 같다).
    assert!(run.out.contains(r#"{"name": "sandbox_mode", "project": null, "latest": "workspace-write", "verdict": "missing"}"#), "{}", run.out);
    assert!(run.out.contains(r#""distance": 1}"#), "{}", run.out);
    assert!(run.out.contains(r#"{"path": "AGENTS.md", "ownership": "instance", "status": "unchecked"}"#), "{}", run.out);
}

/// `test_accept_all_excludes_adopter_edits_and_says_so`, `test_accept_all_prints_targets_before_touching_them`,
/// `test_accept_all_excludes_unrecorded_because_edits_cannot_be_judged`, `test_accept_all_reports_no_candidates_when_already_in_sync`(옮김),
/// `test_accept_all_accepts_the_set_through_the_same_check`(바꿔 옮김: 훅 세트 검사 없음) — 세트는 편집분·기록 없음을 알리고 빼며, 대상을 먼저
/// 보인 뒤 받아들이고 기록은 끝에 한 번 쓴다.
#[test]
fn accept_all_selects_unedited_files() {
    let home = AdapterHome::new("adapter-set", &CODEX, "{}");
    let none = home.sync(&["--accept-all"]);
    assert_eq!((none.code, none.out.as_str()), (0, "어댑터 config 세트 수용 대상 없음 (전부 상류와 동일).\n"));
    write(&home.path(".codex/hooks.json"), b"{}\n");
    write(&home.path(".codex/config.toml"), b"# edited\n");
    let excluded = home.sync(&["--accept-all"]);
    assert_eq!(excluded.code, 1);
    assert_eq!(
        excluded.out,
        "→ 세트 수용 제외(기록이 없어 편집 여부 판정 불가): .codex/config.toml · codex · report — 받으려면 `pm-config sync-adapter-config --accept .codex/config.toml`\n\
         → 세트 수용 제외(기록이 없어 편집 여부 판정 불가): .codex/hooks.json · codex · managed — 받으려면 `pm-config sync-adapter-config --accept .codex/hooks.json`\n\
         어댑터 config 세트 수용 대상 없음 (편집분 제외 후 남은 대상 없음).\n"
    );
    let shipped = format!("{{{}, {}}}", hooks_entry(&content_sha256(b"{}\n")), config_entry("other"));
    write(&home.path(".project_manager/install.json"), format!("{{\"harnesses\": [\"codex\"], \"shipped\": {shipped}}}\n").as_bytes());
    let run = home.sync(&["--accept-all"]);
    assert_eq!(run.code, 1, "{}", run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    assert_eq!(lines[0], "→ 세트 수용 제외(채택자 편집분): .codex/config.toml · codex · report — 받으려면 `pm-config sync-adapter-config --accept .codex/config.toml`");
    assert_eq!(lines[1], format!("# 세트 수용 대상 1건 (소스: pm {ENGINE_REV})"));
    assert_eq!(lines[2], "  - .codex/hooks.json · codex · managed · 무편집 — 다음 동기가 자동 갱신");
    let (head, tail) = lines[3].split_once(".pm_import_backups/").unwrap();
    assert_eq!((head, &tail[10..]), ("✓ 어댑터 config 수용: .codex/hooks.json (백업 ", "/.codex/hooks.json)"));
    assert_eq!(*lines.last().unwrap(), "# 세트 수용 결과: 1/1 수용 · 1 편집분 제외");
    let record = home.read(".project_manager/install.json");
    assert!(record.contains(&format!("\"version\": \"{ENGINE_REV}\"")) && record.contains("\"schema\": 3") && record.contains("\"sha256\": \"other\""), "{record}");
    assert_eq!(home.read(".codex/config.toml"), "# edited\n");
    let check = home.sync(&["--check"]);
    assert_eq!(check.code, 0, "{}", check.err);
}

/// `test_accept_of_absent_config_reports_channel_error_not_order_refusal`(바꿔 옮김), `test_adapter_config_accept_reports_record_failure_instead_of_success`
/// (바꿔 옮김: 기록 쓰기 실패는 rc 1 과 글, 설정은 이미 출하본, 기록 그대로, D17).
#[cfg(unix)]
#[test]
fn accept_reports_record_failure() {
    use std::os::unix::fs::PermissionsExt;
    let home = AdapterHome::new("adapter-record", &CODEX, "{}");
    let absent = home.sync(&["--accept", ".codex/nope.json"]);
    assert_eq!((absent.code, absent.err.as_str()), (1, "오류: 어댑터 config 채널 대상이 아니다: .codex/nope.json (대상: .codex/config.toml, .codex/hooks.json)\n"));
    write(&home.path(".codex/hooks.json"), b"{}\n");
    let record_before = home.read(".project_manager/install.json");
    let pm_dir = home.path(".project_manager");
    std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let blocked = std::fs::write(pm_dir.join("probe"), b"").is_err();
    let run = home.sync(&["--accept", ".codex/hooks.json"]);
    std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(blocked, "권한이 쓰기를 막지 않는 환경이다(root 등)");
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    let lines: Vec<&str> = run.err.lines().collect();
    assert!(lines[0].starts_with("오류: 어댑터 config 는 출하본으로 바꿨지만 설치 기록을 쓰지 못했다 (.codex/hooks.json: PermissionError: "), "{}", run.err);
    assert_eq!(lines[1], "  → 기록 파일 경로 권한을 고친 뒤 다시 실행하라(파일 내용은 이미 상류 값이다).");
    assert!(lines[2].starts_with("  백업: .pm_import_backups/") && lines[2].ends_with("/.codex/hooks.json"), "{}", run.err);
    assert_eq!(home.read(".project_manager/install.json"), record_before);
    assert_ne!(home.read(".codex/hooks.json"), "{}\n");
    assert!(!std::fs::read_dir(&pm_dir).unwrap().flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp")));
    let check = home.sync(&["--check"]);
    assert_eq!(check.code, 0, "출하본과 같은 managed 는 기록이 없어도 수렴이다(D7): {}", check.err);
}
