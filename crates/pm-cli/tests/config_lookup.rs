//! `pm config delegate models --harness <이름> --json` 과 `pm config status --json --with-board` 실행 파일 시험(R4-10). 모델 목록 조회기는
//! 시험이 쓰는 가짜 실행 파일(Unix `sh`, Windows `.cmd`)이고 PATH 에서 실제 하네스 폴더를 뺀다. 실제 하네스는 띄우지 않는다.

mod common;
mod slot_home;

use slot_home::{Layout, SlotHome};
use std::path::{Path, PathBuf};

const HARNESSES: [&str; 3] = ["codex", "claude", "opencode"];
const CODEX_LIST: &str = r#"{"models": [{"slug": "gpt-a"}, {"slug": "gpt-b"}]}"#;
const OPENCODE_LIST: &str = r#"{"data": [{"providerID": "p", "id": "m1", "variants": [{"id": "high"}, {"id": "low"}], "limit": {"context": 1}}, {"providerID": "p", "id": "m2", "variants": [], "limit": {"context": 2}}]}"#;

/// 실제 하네스가 든 폴더를 뺀 PATH 목록.
fn harness_free_path() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| !HARNESSES.iter().any(|name| ["", ".exe", ".cmd", ".bat", ".ps1"].iter().any(|ext| dir.join(format!("{name}{ext}")).exists())))
        .collect()
}

/// `bin` 에 가짜 조회기 하나(표준 출력 `stdout`, 종료 코드 `code`, 부른 인자를 `calls` 에 덧붙임).
fn fake_lister(bin: &Path, name: &str, stdout: &str, code: i32) {
    std::fs::create_dir_all(bin).unwrap();
    let out = bin.join(format!("{name}.out"));
    std::fs::write(&out, stdout).unwrap();
    let calls = bin.join("calls");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho \"$*\" >> '{}'\ncat '{}'\nexit {code}\n", calls.display(), out.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    std::fs::write(bin.join(format!("{name}.cmd")), format!("@echo %* >> \"{}\"\r\n@type \"{}\"\r\n@exit /b {code}\r\n", calls.display(), out.display())).unwrap();
}

fn models(home: &SlotHome, bin: &Path, harness: &str) -> common::Run {
    let joined = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(harness_free_path())).unwrap();
    let mut command = home.command(&["config", "delegate", "models", "--harness", harness, "--json"]);
    command.env("PATH", joined);
    let output = command.output().unwrap();
    common::Run {
        code: output.status.code().unwrap(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// 홈 안 파일 목록과 내용(조회가 아무것도 쓰지 않음 단언용).
fn tree_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// `test_an_alias_harness_answers_from_the_declared_table`, `test_the_response_never_carries_the_free_text_field` — 별칭 원천은 선언
/// 표로 답하고 조회기를 부르지 않는다. 응답 키는 넷이다.
#[test]
fn alias_harness_answers_from_the_table() {
    let home = SlotHome::new("models-alias", Layout::N);
    let bin = home.home.join("../fake-bin");
    let run = models(&home, &bin, "claude");
    assert_eq!((run.code, run.err.as_str()), (0, ""));
    assert_eq!(run.out, "{\"harness\": \"claude\", \"kind\": \"alias\", \"models\": [\"fable\", \"opus\", \"sonnet\"], \"variants\": null}\n");
    assert!(!run.out.contains("free_text"));
}

/// `test_live_response_carries_variants_only_for_per_model_sources`, `test_main_routes_delegate_models_to_the_lookup`(바꿔 옮김) —
/// 조회 결과가 그대로 실리고, 모델별 강도는 opencode 만 객체다. 조회기는 홈 뿌리에서 선언 인자로 불린다.
#[test]
fn live_harness_lists_models_and_variants() {
    let home = SlotHome::new("models-live", Layout::N);
    let bin = home.home.join("../fake-bin");
    fake_lister(&bin, "codex", CODEX_LIST, 0);
    fake_lister(&bin, "opencode", OPENCODE_LIST, 0);
    let codex = models(&home, &bin, "codex");
    assert_eq!(codex.code, 0, "{}", codex.err);
    assert_eq!(codex.out, "{\"harness\": \"codex\", \"kind\": \"live\", \"models\": [\"gpt-a\", \"gpt-b\"], \"variants\": null}\n");
    let opencode = models(&home, &bin, "opencode");
    assert_eq!(opencode.code, 0, "{}", opencode.err);
    assert_eq!(
        opencode.out,
        "{\"harness\": \"opencode\", \"kind\": \"live\", \"models\": [\"p/m1\", \"p/m2\"], \"variants\": {\"p/m1\": [\"high\", \"low\"], \"p/m2\": []}}\n"
    );
    let calls = std::fs::read_to_string(bin.join("calls")).unwrap();
    assert_eq!(calls.lines().map(str::trim).collect::<Vec<_>>(), ["debug models", "api GET /api/model --standalone"]);
}

/// `test_an_unsupported_harness_is_rejected_with_the_usage_return_code` — 지원 밖·대소문자 다른 이름은 2.
#[test]
fn unsupported_harness_is_a_usage_error() {
    let home = SlotHome::new("models-unsupported", Layout::N);
    let bin = home.home.join("../fake-bin");
    for name in ["Claude", "gemini"] {
        let run = models(&home, &bin, name);
        assert_eq!((run.code, run.out.as_str()), (2, ""));
        assert_eq!(run.err, format!("[중단] 미지원 harness '{name}' — 지원: claude, codex, opencode.\n"));
    }
}

/// `test_a_live_harness_without_its_binary_fails_loudly`, `test_an_empty_live_list_is_never_a_success` — 실행 파일 없음·실패·판독
/// 실패·0개는 3 과 사유 한 줄.
#[test]
fn lookup_failures_exit_3() {
    let home = SlotHome::new("models-fail", Layout::N);
    let bin = home.home.join("../fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let missing = models(&home, &bin, "codex");
    assert_eq!((missing.code, missing.out.as_str()), (3, ""));
    assert!(missing.err.starts_with("[중단] codex 모델 목록을 얻지 못했다 — codex 실행 파일 PATH 부재 — "), "{}", missing.err);
    for (stdout, code, reason) in [
        (r#"{"models": []}"#, 0, "codex debug models 출력에서 모델 0개 — 형식을 확인한다"),
        ("not json", 0, "codex debug models 출력 판독 실패 — JSON 이 아니다"),
        ("", 4, "codex debug models 실패 rc=4: "),
    ] {
        fake_lister(&bin, "codex", stdout, code);
        let run = models(&home, &bin, "codex");
        assert_eq!((run.code, run.out.as_str()), (3, ""), "{stdout}");
        assert!(run.err.starts_with(&format!("[중단] codex 모델 목록을 얻지 못했다 — {reason}")), "{}", run.err);
        assert_eq!(run.err.lines().count(), 1, "{}", run.err);
    }
}

/// `test_a_lookup_writes_nothing` — 조회는 홈에 아무것도 쓰지 않는다.
#[test]
fn lookup_writes_nothing() {
    let home = SlotHome::new("models-nowrite", Layout::N);
    let bin = home.home.join("../fake-bin");
    fake_lister(&bin, "opencode", OPENCODE_LIST, 0);
    let before = tree_bytes(&home.home);
    assert_eq!(models(&home, &bin, "opencode").code, 0);
    assert_eq!(models(&home, &bin, "claude").code, 0);
    assert_eq!(tree_bytes(&home.home), before);
}

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";

/// `test_with_board_counts_open_lint_and_check_records`, `test_with_board_keeps_emitting_json_when_lint_has_issues` — board 절은 상태
/// 폴더 다섯의 수, open 행, lint 판정, 기록 둘이고 lint 판정이 있어도 JSON 을 낸다.
#[test]
fn with_board_section() {
    let home = SlotHome::new("status-board", Layout::N);
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    home.git(&home.home, &["init", "-q", "-b", "main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
    home.ok(&["board", "init"]);
    let open = home.board().join("tickets/open");
    std::fs::create_dir_all(&open).unwrap();
    std::fs::write(open.join("T-0001-a.md"), "---\nid: T-0001\ntitle: 첫째\nstatus: open\n---\n# T-0001\n\n## 목표\nx\n").unwrap();
    std::fs::write(open.join("T-0002-b.md"), "---\nid: T-0002\nstatus: open\n---\n본문만\n").unwrap();
    let run = home.ok(&["config", "status", "--json", "--with-board"]);
    let document = pm_pycompat::pyjson::loads(run.out.trim_end()).unwrap();
    let board = document.get("board").unwrap();
    let dumped = |key: &str| pm_pycompat::pyjson::dumps(board.get(key).unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine);
    assert_eq!(dumped("counts"), r#"{"open": 2, "claimed": 0, "blocked": 0, "done": 0, "discarded": 0}"#);
    assert_eq!(dumped("open"), r#"[{"id": "T-0001", "title": "첫째", "claimed_by": null}, {"id": "T-0002", "title": null, "claimed_by": null}]"#);
    assert!(dumped("lint").contains("T-0002"), "{}", dumped("lint"));
    assert_eq!((dumped("regression"), dumped("live_test")), ("null".to_string(), "null".to_string()));
    let plain = home.ok(&["config", "status", "--json"]);
    assert!(plain.out.contains("\"board\": null"), "{}", plain.out);
}
