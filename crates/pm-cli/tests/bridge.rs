//! 다리(R9-02, N4) — v1 홈의 `pm update` 가 PC 설치 뒤에 도는 다리를 v1.11.0 고정 홈 자료(`fixtures/bridge_v111`, PM 홈 꼴 홈에서 고른
//! 파일)로 본다: 항목별 전후 트리·종료 코드, 다시 돌리기, 거절(R1 판, R2 커밋 안 된 변경과 1.11 이 넘긴 목록, R3 쓸 자리), v1 홈에 준 다른
//! 인자, 다른 PC 의 클론 단계, 1.11 넘어가기가 `.local` 에 남긴 것, 진입 스크립트 처리와 맞춤 갈래의 채움 본문 지우기. 하네스는 PATH 에 두지
//! 않는다(설정 반영은 알림만). 시험 홈은 시험 설치본(시험이 띄우는 `pm` 의 hard link)을 두고 시작해 PC 설치가 "그대로, 같은 판" 이다. PC
//! 설치를 보는 T01 과 설치 폴더 쓰기 0 을 보는 T10 만 설치본 없이 시작한다.

use crate::common::update_home::{rel_path, write, UpdateHome, CONF};
use crate::common::{git, hermetic, isolated_install, kept_install_line, today_utc, Run, Tmp};
use pm_core::bridge_rules::{entry_stub_bytes, v111_table, v1_stop_guide, v1_stop_tail, ENTRY_STUB_SCRIPTS, V1_ENGINE_INIT_REL};
use pm_core::engine_pin::{render_pin, EnginePin};
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

const TOOLS: &str = ".project_manager/tools";
const PIN: &str = ".project_manager/engine.pin";
const RECEIPT: &str = ".project_manager/install.json";
const BASELINE: &str = ".project_manager/adapter_baseline.json";
const README: &str = ".project_manager/hooks/README.md";
const CONF_REL: &str = ".project_manager/local.conf";
const MANIFEST: &str = ".project_manager/engine.manifest";
const LOCAL: &str = ".project_manager/.local";
const DIRTY_LIST: &str = ".project_manager/.local/v1-dirty.json";
const UPDATED: &str = ".project_manager/.local/v1-updated.json";
const HOOK_DIR: &str = ".project_manager/.local/repo-hooks/code";
const COMMON_DIR: &str = ".project_manager/.local/repo-hooks/common";
const CACHE_DIR: &str = ".project_manager/.local/upstream-cache";
const HOME_HOOK: &str = ".git/hooks/pre-push";
const SIDE_FILES: [&str; 3] = ["engine-root", "gate-contract", "protected"];
const ENTRY_SCRIPTS: [&str; 4] = ["pm-config.cmd", "pm-config.sh", "pm-update.cmd", "pm-update.sh"];
const CLAUDE_LINE_OLD: &str = "python3 .project_manager/tools/board.py list --status open";
const CLAUDE_LINE_NEW: &str = "pm board list --status open";
const RERUN: &str = "  다시 돌리기: pm update";
const PENDING: &str = "[중단] 다리가 끝나지 않았다. 인자 없이 pm update 로 먼저 마친다";
pub(crate) const STUB_REMOVED: &str = "[맞춤] 다리가 비워 둔 진입 스크립트를 지웠다: pm-config.cmd, pm-update.cmd\n";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("bridge_v111")
}

/// 고정 자료의 행(저장 이름, 홈 경로, 실행 비트).
fn fixture_rows() -> Vec<(String, String, bool)> {
    std::fs::read_to_string(fixture_dir().join("files.tsv"))
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            (cells[0].to_string(), cells[1].to_string(), cells[2] == "1")
        })
        .collect()
}

/// 홈에 두지 않고 clone 마다 따로 있는 자리(추적 안 됨).
fn is_clone_local(rel: &str) -> bool {
    rel == CONF_REL || rel.starts_with(".project_manager/.local/") || rel.starts_with(".git/")
}

/// 자료 파일 하나를 `home` 에 풀어 쓴다(`@HOME@`·`@UPSTREAM@` 을 바꾼다).
fn put_fixture(home: &Path, upstream: &Path, name: &str, rel: &str, executable: bool) {
    let text = std::fs::read_to_string(fixture_dir().join(name)).unwrap();
    let text = text.replace("@HOME@", &home.display().to_string()).replace("@UPSTREAM@", &upstream.display().to_string());
    let path = rel_path(home, rel);
    write(&path, text.as_bytes());
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = executable;
}

/// clone 마다 있는 자리(local.conf, `.local` 훅 폴더, 홈 훅)와 bare 저장소·옛 사본 폴더를 둔다.
fn put_clone_local(tmp: &Tmp, home: &Path) {
    let upstream = tmp.0.join("upstream");
    for (name, rel, executable) in fixture_rows().into_iter().filter(|(_, rel, _)| is_clone_local(rel)) {
        put_fixture(home, &upstream, &name, &rel, executable);
    }
    let bare = home.join(".repos").join("code.git");
    git(tmp, home, &["init", "--bare", "-q", &bare.display().to_string()]);
    write(&home.join(".repos").join(".gitignore"), b"*\n");
    git(tmp, home, &["config", "--file", &bare.join("config").display().to_string(), "core.hooksPath", &rel_path(home, HOOK_DIR).display().to_string()]);
    write(&rel_path(home, &format!("{CACHE_DIR}/x")), b"x\n");
}

/// v1.11.0 홈이 커밋하는 파일.
pub(crate) fn put_v111_files(tmp: &Tmp, home: &Path) {
    for (name, rel, executable) in fixture_rows().into_iter().filter(|(_, rel, _)| !is_clone_local(rel)) {
        put_fixture(home, &tmp.0.join("upstream"), &name, &rel, executable);
    }
}

/// v1.11.0 홈(커밋함, 시험 설치본 있음).
pub(crate) fn v111_home(tag: &str) -> UpdateHome {
    let tmp = Tmp::new(tag);
    let home = tmp.0.join("home");
    put_v111_files(&tmp, &home);
    git(&tmp, &home, &["init", "-q"]);
    git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    put_clone_local(&tmp, &home);
    let made = UpdateHome { tmp, home };
    made.commit();
    made
}

fn exists(home: &UpdateHome, rel: &str) -> bool {
    std::fs::symlink_metadata(home.path(rel)).is_ok()
}

pub(crate) fn status(home: &UpdateHome) -> String {
    git(&home.tmp, &home.home, &["status", "--porcelain"])
}

fn receipt(home: &UpdateHome) -> JValue {
    loads(&home.read(RECEIPT)).unwrap()
}

fn shipped_entry<'a>(document: &'a JValue, rel: &str) -> Option<&'a JValue> {
    document.get("shipped").and_then(|shipped| shipped.get(rel))
}

fn field<'a>(entry: &'a JValue, name: &str) -> &'a str {
    entry.get(name).and_then(JValue::as_str).unwrap()
}

pub(crate) fn backup(home: &UpdateHome, rel: &str) -> PathBuf {
    rel_path(&home.home, &format!(".pm_import_backups/{}/{rel}", today_utc()))
}

/// 홈 트리 바이트에서 시험 뿌리 절대경로를 표지로 바꾼 것(다른 홈과 견준다). 하네스 설정 반영 기록은 적용 시각을 담아 뺀다.
#[cfg(unix)] // 쓰는 시험(T07)이 Unix 전용이라 Windows 에서 쓰이지 않는다.
fn normalized(home: &UpdateHome) -> Vec<(String, Vec<u8>)> {
    let shown = home.tmp.0.display().to_string();
    home.snapshot()
        .into_iter()
        .filter(|(rel, _)| rel != pm_infra::ctx_budget::CTX_BUDGET_RELPATH )
        .map(|(rel, bytes)| match String::from_utf8(bytes) {
            Ok(text) => (rel, text.replace(&shown, "@TMP@").into_bytes()),
            Err(error) => (rel, error.into_bytes()),
        })
        .collect()
}

/// 두 트리가 같은가 — 다르면 다른 경로만 적는다(바이트 전체를 적지 않는다).
pub(crate) fn assert_same_tree(left: &[(String, Vec<u8>)], right: &[(String, Vec<u8>)], what: &str) {
    let differ: Vec<&str> = left
        .iter()
        .filter(|(rel, bytes)| right.iter().find(|(other, _)| other == rel).is_none_or(|(_, other)| other != bytes))
        .map(|(rel, _)| rel.as_str())
        .chain(right.iter().filter(|(rel, _)| !left.iter().any(|(other, _)| other == rel)).map(|(rel, _)| rel.as_str()))
        .collect();
    assert!(differ.is_empty(), "{what}: 다른 경로 {differ:?}");
}

/// 1.11 넘어가기가 `.local` 에 남기는 자리(받은 1.11 폴더와 그 안의 읽기 전용 pack, 끝난 pm 임시 폴더, 목록 파일).
fn put_handover_leftovers(home: &UpdateHome) {
    write(&home.path(&format!("{LOCAL}/pm-v1.11.0/.git/objects/pack/p.pack")), b"pack");
    let pack = home.path(&format!("{LOCAL}/pm-v1.11.0/.git/objects/pack/p.pack"));
    let mut permissions = std::fs::metadata(&pack).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&pack, permissions).unwrap();
    write(&home.path(&format!("{LOCAL}/pm-v2-old/pm")), b"old");
    write(&home.path(DIRTY_LIST), br#"{"dirty": []}"#);
}

/// `.local` 바로 아래에 1.11 넘어가기가 남긴 이름(받은 1.11 폴더, `pm-v2-*`, 목록 파일).
fn handover_leftovers(home: &UpdateHome) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(home.path(LOCAL))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name == "pm-v1.11.0" || name.starts_with("pm-v2-") || name == "v1-dirty.json")
        .collect();
    names.sort();
    names
}

/// 다리를 마친 홈의 진입 스크립트 — Unix 는 넷 모두 없음, Windows 는 `.sh` 없음과 채움 본문 `.cmd` 둘.
fn assert_entry_scripts_settled(home: &UpdateHome) {
    for name in ENTRY_SCRIPTS {
        if cfg!(windows) && name.ends_with(".cmd") {
            assert_eq!(std::fs::read(home.path(name)).unwrap(), entry_stub_bytes(), "{name}: 채움 본문");
        } else {
            assert!(!exists(home, name), "{name}");
        }
    }
}

/// 다리를 마친 홈의 끝 상태(T01 의 판정, T07 이 다시 쓴다). `out` 은 다리를 끝낸 실행의 표준 출력이다.
fn assert_bridged(home: &UpdateHome, out: &str, before: &dyn Fn(&str) -> Vec<u8>) {
    let identity = pm_cli::engine_identity();
    assert!(!exists(home, TOOLS) && !exists(home, README) && !exists(home, ".project_manager/hooks") && !exists(home, BASELINE));
    let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    assert_eq!(home.read(PIN), render_pin(&pin));
    assert_eq!(home.read(PIN).lines().count(), 3, "판 고정은 줄 셋");
    assert!(!exists(home, ".project_manager/bin"));
    assert_entry_scripts_settled(home);
    assert_eq!(handover_leftovers(home), Vec::<String>::new());
    assert!(out.contains(&format!("\n  - 이 PC 의 pm: {}\n", isolated_install(&home.tmp.0).display())) && !out.contains(".project_manager/bin"), "{out}");
    let document = receipt(home);
    assert_eq!(document.get("schema"), Some(&JValue::Int(3)));
    assert!(document.get("instance_owned_templates").is_none());
    // v1.11.0 바이트 그대로인 옛 어댑터 파일은 출하에서 빠져 지워지고 기록에서도 빠진다.
    for rel in [".claude/ctx_statusline.py", ".claude/ctx_statusline.sh", ".claude/ctx_stop_hook.sh", ".claude/delegate_channel_guard_hook.sh"] {
        assert!(!exists(home, rel) && shipped_entry(&document, rel).is_none(), "{rel}");
    }
    let settings = pm_infra::shipped::file("templates/claude_code/.claude/settings.json").unwrap();
    assert_eq!(std::fs::read(home.path(".claude/settings.json")).unwrap(), settings.bytes);
    assert_eq!(std::fs::read(backup(home, ".claude/settings.json")).unwrap(), before(".claude/settings.json"));
    let hooks = pm_infra::shipped::file("templates/codex/.codex/hooks.json").unwrap();
    assert_eq!(std::fs::read(home.path(".codex/hooks.json")).unwrap(), hooks.bytes);
    let claude = home.read("CLAUDE.md");
    assert!(claude.contains(CLAUDE_LINE_NEW) && !claude.contains(CLAUDE_LINE_OLD), "{claude}");
    assert_eq!(std::fs::read(backup(home, "CLAUDE.md")).unwrap(), before("CLAUDE.md"));
    let conf = home.read(CONF_REL);
    assert!(!conf.contains("runtime.py") && !conf.contains("upstream."), "{conf}");
    assert_eq!(std::fs::read(backup(home, CONF_REL)).unwrap(), before(CONF_REL));
    assert!(home.read(HOME_HOOK).contains("hook git home-pre-push"));
    let engine_home = pm_infra::paths::home_at(&home.home, None, None).unwrap();
    let installed = isolated_install(&home.tmp.0);
    for artifact in pm_infra::git_hooks::protected_hook_artifacts(&engine_home, "code", &installed).unwrap() {
        assert_eq!(std::fs::read(&artifact.path).unwrap(), artifact.bytes);
    }
    assert!(SIDE_FILES.iter().all(|name| !exists(home, &format!("{HOOK_DIR}/{name}"))));
    assert!(!exists(home, COMMON_DIR) && !exists(home, CACHE_DIR));
}

/// 고정 자료의 바이트(clone 마다 있는 자리는 그 홈 경로로 푼 것).
fn fixture_bytes(home: &UpdateHome) -> impl Fn(&str) -> Vec<u8> + '_ {
    move |rel: &str| {
        let (name, _, _) = fixture_rows().into_iter().find(|(_, known, _)| known == rel).unwrap();
        let text = std::fs::read_to_string(fixture_dir().join(name)).unwrap();
        text.replace("@HOME@", &home.home.display().to_string()).replace("@UPSTREAM@", &home.tmp.0.join("upstream").display().to_string()).into_bytes()
    }
}

/// 다리를 마친 v1.11 홈(커밋함). Windows 에서 다리가 비워 둔 `.cmd` 는 커밋 전에 다음 pm 명령이 지운 꼴로 둔다(Unix 는 없다).
fn bridged_home(tag: &str) -> UpdateHome {
    let home = v111_home(tag);
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    commit_without_stubs(&home);
    home
}

/// 다른 PC 가 커밋한 채움 본문을 지우면 그 지움도 커밋한다.
#[test]
fn a_committed_entry_stub_leaves_git_too() {
    let home = bridged_home("bridge-stub-commit");
    put_stubs(&home);
    home.commit();
    let run = home.pm(&["board", "list"]);
    assert_eq!((run.code, run.err.as_str()), (0, STUB_REMOVED), "{}", run.out);
    assert_eq!(status(&home), "");
}

/// 채움 본문 `.cmd` 가 있으면 지우고 커밋한다.
fn commit_without_stubs(home: &UpdateHome) {
    for name in ENTRY_STUB_SCRIPTS {
        if exists(home, name) {
            std::fs::remove_file(home.path(name)).unwrap();
        }
    }
    home.commit();
}

/// T01: 설치본 없는 1.11 홈 `pm update` — PC 설치, 다리(홈 단계·클론 단계·안내), 1.11 넘어가기가 남긴 것 지우기.
#[test]
fn full_bridge_from_v111() {
    let home = v111_home("bridge-full");
    std::fs::remove_file(isolated_install(&home.tmp.0)).unwrap();
    put_handover_leftovers(&home);
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let identity = pm_cli::engine_identity();
    let lines: Vec<&str> = run.out.lines().collect();
    assert!(lines[0].starts_with("✓ 설치본: ") && lines[1].starts_with(&format!("다리: v1.11 홈을 {} 로 올린다: ", identity.short())), "{}", run.out);
    for line in ["⚠️ 옮기지 못한 자리 32곳(손으로 고친다. <…> 는 채울 값이다):", "    AGENTS.md:47 pm-handoff. 대신 `pm handoff --task <task> '<글>'`\n", "    CLAUDE.md:135 pm_log.py migrate. 이제 쓰지 않는다. 줄을 뺀다\n", "    AGENTS.md:74, 144 pm_handoff.py. 대신 `pm handoff`\n", "    AGENTS.md:182 .project_manager/wiki/pm_playbook.md. 이전이 지운 파일이다. 대신 `.project_manager/wiki/pm_role.md`\n", "/hooks", "  [클론] 보호 훅 다시 씀: code", "  [클론] PM 홈 pre-push 훅 다시 씀"] {
        assert!(run.out.contains(line), "{line}: {}", run.out);
    }
    assert!(run.out.contains(&format!("✓ 다리 끝: {}", identity.short())), "{}", run.out);
    assert!(!run.out.contains("사용자가 고친 엔진 소유 파일"), "v1.11.0 기준값이 없으면 N1 이다: {}", run.out);
    assert_bridged(&home, &run.out, &fixture_bytes(&home));
    assert_eq!(status(&home), "", "옮긴 것은 모두 커밋돼 있다");
    assert_eq!(std::fs::read(isolated_install(&home.tmp.0)).unwrap(), std::fs::read(env!("CARGO_BIN_EXE_pm")).unwrap());
    let bare = home.home.join(".repos").join("code.git");
    let wired = git(&home.tmp, &home.home, &["config", "--file", &bare.join("config").display().to_string(), "core.hooksPath"]);
    assert_eq!(wired.trim(), rel_path(&home.home, HOOK_DIR).display().to_string());
}

/// T02: 다리를 마치고 커밋한 홈에서 `pm update --finish` 는 아무것도 바꾸지 않는다(백업도 없다).
#[test]
fn finish_after_bridge_writes_nothing() {
    let home = bridged_home("bridge-again");
    let before = home.snapshot();
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.out.contains("[클론]") && !run.out.contains("다리"), "{}", run.out);
    assert_same_tree(&home.snapshot(), &before, "다리 뒤 update --finish");
    assert_eq!(status(&home), "");
}

/// 거절 — 1, 표준 출력은 PC 설치 줄만, 표준 오류 글, 홈 트리 그대로, 판 고정 없음.
/// R1 을 지난 거절의 표준 출력 — PC 설치 줄과 다리 시작 줄.
fn started(home: &UpdateHome) -> String {
    format!("{}다리: v1.11 홈을 {} 로 올린다: {}\n", kept_install_line(&home.tmp.0), pm_cli::engine_identity().short(), pm_infra::paths::display(&home.home))
}

fn refused(home: &UpdateHome, args: &[&str], stdout: &str, check: &dyn Fn(&str)) {
    let before = home.snapshot();
    let run = home.pm(args);
    assert_eq!((run.code, run.out.as_str()), (1, stdout), "{args:?}: {}", run.err);
    check(&run.err);
    assert_same_tree(&home.snapshot(), &before, "거절에서 홈을 바꿨다");
    assert!(!exists(home, PIN));
}

/// T03: R1 — 1.11 이 아닌 엔진 판과 표지 파일 없음(1.8.0~1.8.3 꼴)은 첫 쓰기 전에 멈춤 줄과 같은 두 명령 안내 한 줄로 거절한다.
#[test]
fn refuses_non_v111_engine() {
    let home = v111_home("bridge-old");
    let init = home.read(V1_ENGINE_INIT_REL);
    write(&home.path(V1_ENGINE_INIT_REL), init.replace("ENGINE_REV = \"v1.11.0\"", "ENGINE_REV = \"v1.10.0\"").as_bytes());
    home.commit();
    let kept = kept_install_line(&home.tmp.0);
    refused(&home, &["update"], &kept, &|err| assert_eq!(err, format!("{}\n", v1_stop_guide(Some("v1.10.0")))));
    std::fs::remove_file(home.path(V1_ENGINE_INIT_REL)).unwrap();
    home.commit();
    refused(&home, &["update"], &kept, &|err| assert_eq!(err, format!("{}\n", v1_stop_guide(None))));
}

/// T04: 목록 없는 R2 — 다리 대상(CLAUDE.md, manifest)의 커밋 안 된 변경과 엔진 사본 폴더의 새 파일은 거절, 엔진 사본 폴더의 추적 파일 수정은
/// 거절 목록에 없다. 끝 줄은 다시 돌리기.
#[test]
fn refuses_uncommitted_changes() {
    let home = v111_home("bridge-dirty");
    let claude = home.read("CLAUDE.md");
    write(&home.path("CLAUDE.md"), format!("{claude}\n사용자 줄\n").as_bytes());
    write(&home.path(".project_manager/tools/mine.py"), b"x = 1\n");
    let manifest = home.read(MANIFEST);
    write(&home.path(MANIFEST), format!("{manifest}# 사용자 줄\n").as_bytes());
    write(&home.path(".project_manager/tools/board.py"), "# 1.11 갱신이 덮어쓴 추적 파일\n".as_bytes());
    let expected = format!(
        "[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(3개). 커밋하거나 치운 뒤 다시 돌린다:\n  - {MANIFEST}\n  - .project_manager/tools/mine.py\n  - CLAUDE.md\n{RERUN}\n"
    );
    refused(&home, &["update"], &started(&home), &|err| assert_eq!(err, expected));
}

/// `pm update --v1-dirty <목록 파일>` 로 다리를 부른다(1.11 같은 실행 넘어가기 꼴).
/// 목록 파일을 쓴 뒤의 홈 트리도 돌려준다(거절이면 그대로여야 한다).
fn listed_update(home: &UpdateHome, list: &str) -> (Vec<(String, Vec<u8>)>, Run) {
    write(&home.path(DIRTY_LIST), list.as_bytes());
    let before = home.snapshot();
    (before, home.pm(&["update", "--v1-dirty", &home.path(DIRTY_LIST).display().to_string()]))
}

/// T05: 목록 R2 — 목록에 든 경로만 본다(목록 밖 상태 경로는 무시). 목록이 비면 다리가 돈다. 목록의 엔진 사본 폴더 경로는 거절한다. 꼴 틀린
/// 목록과 없는 목록은 엔진 오류이고 홈 그대로다. v1 홈이 아닌 홈의 `--v1-dirty` 는 거절이다.
#[test]
fn listed_dirty_paths_are_the_only_r2_input() {
    let home = v111_home("bridge-listed");
    let claude = home.read("CLAUDE.md");
    write(&home.path("CLAUDE.md"), format!("{claude}\n사용자 줄\n").as_bytes());
    let settings = home.read(".claude/settings.json");
    write(&home.path(".claude/settings.json"), settings.replacen('{', "{\n", 1).as_bytes());
    let (before, run) = listed_update(&home, r#"{"dirty": ["CLAUDE.md"]}"#);
    assert_eq!((run.code, run.out.as_str()), (1, started(&home).as_str()), "{}", run.err);
    assert_eq!(run.err, format!("[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개). 커밋하거나 치운 뒤 다시 돌린다:\n  - CLAUDE.md\n{RERUN}\n"));
    // 갱신이 바꾼 파일의 기록 하나만 남는다.
    let after: Vec<_> = home.snapshot().into_iter().filter(|(rel, _)| rel != UPDATED).collect();
    assert_same_tree(&after, &before, "목록 거절");
    assert!(home.read(UPDATED).contains(".claude/settings.json") && !home.read(UPDATED).contains("CLAUDE.md"), "{}", home.read(UPDATED));
    for bad in ["{broken", r#"["CLAUDE.md"]"#, r#"{"dirty": [1]}"#] {
        let (before, run) = listed_update(&home, bad);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{bad}: {}", run.err);
        assert_eq!(
            run.err,
            format!("[엔진 오류] 값 오류: 변경 목록 파일 꼴이 틀렸다(dirty 문자열 배열이 든 객체여야 한다): {}\n", pm_infra::paths::display(&home.path(DIRTY_LIST))),
            "{bad}"
        );
        assert_same_tree(&home.snapshot(), &before, bad);
    }
    let missing = home.path(".project_manager/.local/none.json").display().to_string();
    let run = home.pm(&["update", "--v1-dirty", &missing]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
    // 오류 글의 경로 표기는 OS 마다 다르다(Windows 는 역슬래시가 겹쳐 보인다). 없는 목록 파일 이름이 드러나는지만 본다.
    assert!(run.err.starts_with("[엔진 오류] ") && run.err.contains("none.json"), "{}", run.err);
    let (_, run) = listed_update(&home, r#"{"dirty": [".project_manager/tools/mine.py"]}"#);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("\n  - .project_manager/tools/mine.py\n"), "{}", run.err);
    let (_, run) = listed_update(&home, r#"{"dirty": [], "made_by": "1.11"}"#);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(home.read("CLAUDE.md").ends_with("사용자 줄\n") && !exists(&home, DIRTY_LIST), "목록 파일은 클론 단계가 지운다");

    let v2 = UpdateHome::new("bridge-listed-v2", CONF);
    write(&v2.path(DIRTY_LIST), br#"{"dirty": []}"#);
    let before = v2.snapshot();
    let run = v2.pm(&["update", "--v1-dirty", &v2.path(DIRTY_LIST).display().to_string()]);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", "[중단] --v1-dirty 는 v1 홈의 다리에서만 쓴다\n"));
    assert_eq!(v2.snapshot(), before);
}

/// 사람이 `CLAUDE.md` 를 고치던 홈을 1.11 의 갱신이 바꾼 뒤 넘겨 거절된 모습. 갱신은 설정과 manifest 를 바꾸고, 파일 하나를 지우고, 엔진 폴더에 새 폴더를 더했다.
fn refused_after_v111_update(tag: &str) -> UpdateHome {
    let home = v111_home(tag);
    write(&home.path("CLAUDE.md"), format!("{}\n사용자 줄\n", home.read("CLAUDE.md")).as_bytes());
    write(&home.path(".claude/settings.json"), home.read(".claude/settings.json").replacen('{', "{\n", 1).as_bytes());
    write(&home.path(MANIFEST), format!("{}# 1.11 의 줄\n", home.read(MANIFEST)).as_bytes());
    std::fs::remove_file(home.path(".claude/ctx_statusline.sh")).unwrap();
    write(&home.path(".project_manager/tools/extra/new.py"), b"# 1.11\n");
    let (_, run) = listed_update(&home, r#"{"dirty": ["CLAUDE.md"]}"#);
    assert_eq!(run.err, format!("[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개). 커밋하거나 치운 뒤 다시 돌린다:\n  - CLAUDE.md\n{RERUN}\n"));
    home
}

fn commit_claude(home: &UpdateHome) {
    git(&home.tmp, &home.home, &["add", "CLAUDE.md"]);
    git(&home.tmp, &home.home, &["commit", "-q", "-m", "mine"]);
}

/// 지금 바뀐 파일을 모두 담은 목록. 1.11 의 갱신을 다시 부르면 앞의 갱신이 바꾼 것까지 넘긴다.
fn every_dirty(home: &UpdateHome) -> String {
    let status = git(&home.tmp, &home.home, &["-c", "core.quotePath=false", "status", "--porcelain", "-uall"]);
    let rels: Vec<String> = status.lines().map(|line| pm_pycompat::pyjson::dumps_str(&line[3..])).collect();
    format!("{{\"dirty\": [{}]}}", rels.join(", "))
}

/// 거절된 뒤 보인 파일만 커밋하면 이어진다. `pm update` 를 부르든 1.11 의 갱신을 다시 부르든 같다. 끝나면 모두 커밋돼 있고 기록이 남지 않는다.
#[test]
fn a_refused_move_continues_after_the_commit() {
    for (tag, again) in [("bridge-refused", false), ("bridge-refused-v111", true)] {
        let home = refused_after_v111_update(tag);
        commit_claude(&home);
        let run = if again { listed_update(&home, &every_dirty(&home)).1 } else { home.pm(&["update"]) };
        assert_eq!(run.code, 0, "{tag}\n{}\n{}", run.out, run.err);
        assert!(!exists(&home, UPDATED) && !exists(&home, ".project_manager/tools"), "{}", run.out);
        assert!(home.read("CLAUDE.md").ends_with("\n사용자 줄\n"));
        commit_without_stubs(&home);
        assert_eq!(status(&home), "");
    }
}

/// 거절과 다시 부르기 사이에 사람이 고친 파일은 갱신이 바꾼 것이어도 막고, 그 이름만 말한다. 갱신이 지운 자리에 둔 파일과 갱신이 더한 폴더에 넣은 파일도 같다.
#[test]
fn a_file_changed_after_the_refusal_still_stops() {
    let edits: [(&str, &str); 3] = [(".claude/settings.json", ".claude/settings.json"), (".claude/ctx_statusline.sh", ".claude/ctx_statusline.sh"), (".project_manager/tools/extra/mine.py", ".project_manager/tools/extra/")];
    for (index, (rel, folded)) in edits.into_iter().enumerate() {
        for again in [false, true] {
            let home = refused_after_v111_update(&format!("bridge-refused-edit{index}{again}"));
            commit_claude(&home);
            let mine = if exists(&home, rel) { format!("{}\n", home.read(rel)) } else { "# 사람의 글\n".to_string() };
            write(&home.path(rel), mine.as_bytes());
            let before = git(&home.tmp, &home.home, &["rev-parse", "HEAD"]);
            let run = if again { listed_update(&home, &every_dirty(&home)).1 } else { home.pm(&["update"]) };
            let named = if again { rel } else { folded };
            assert_eq!(run.err, format!("[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개). 커밋하거나 치운 뒤 다시 돌린다:\n  - {named}\n{RERUN}\n"), "{rel} {again}");
            assert_eq!((home.read(rel), git(&home.tmp, &home.home, &["rev-parse", "HEAD"])), (mine, before));
        }
    }
    // 기록을 읽을 수 없으면 까닭과 할 일을 말한다.
    let home = refused_after_v111_update("bridge-refused-broken");
    write(&home.path(UPDATED), b"{broken");
    let run = home.pm(&["update"]);
    assert!(run.code == 1 && run.err.contains("v1-updated.json") && run.err.contains("이 파일을 지우고 다시 부른다"), "{}", run.err);
}

/// T06: 인스턴스 소유 파일이 링크면 R6-02 쓸 자리 거절이고 아무것도 쓰지 않는다.
#[cfg(unix)]
#[test]
fn refuses_linked_instance_file() {
    let home = v111_home("bridge-link");
    let outside = home.tmp.0.join("outside.md");
    std::fs::rename(home.path("CLAUDE.md"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, home.path("CLAUDE.md")).unwrap();
    home.commit();
    refused(&home, &["update"], &started(&home), &|err| {
        assert!(err.starts_with("[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:"), "{err}");
        assert!(err.contains("dst 위치가 symlink 입니다") && err.contains("CLAUDE.md") && err.ends_with(&format!("\n{RERUN}\n")), "{err}");
    });
}

/// T07: 끝 단계에서 멈춘 다리(훅 폴더 쓰기 권한 없음)는 판 고정·표지 파일을 남기고 진입 스크립트는 이미 처리했다. 권한을 되돌린 뒤
/// `pm update` 가 이어 가 멈추지 않은 다리와 같은 끝 상태가 된다(홈 경로만 다르다).
#[cfg(unix)]
#[test]
fn stopped_bridge_resumes_with_update() {
    use std::os::unix::fs::PermissionsExt;
    let home = v111_home("bridge-stop");
    let hooks = home.path(".project_manager/hooks");
    std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = home.pm(&["update"]);
    std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.ends_with(&format!("\n{RERUN}\n")), "{}", run.err);
    assert!(exists(&home, PIN) && exists(&home, V1_ENGINE_INIT_REL), "기록을 쓴 뒤 엔진 사본을 지우기 전에 멈췄다");
    assert_entry_scripts_settled(&home);
    let resumed = home.pm(&["update"]);
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.out, resumed.err);
    assert!(resumed.out.lines().nth(1).is_some_and(|line| line.starts_with("다리: 멈춘 자리에서 이어 간다: ")), "{}", resumed.out);
    assert_bridged(&home, &resumed.out, &fixture_bytes(&home));
    let reference = v111_home("bridge-stop-ref");
    assert_eq!(reference.pm(&["update"]).code, 0);
    assert_same_tree(&normalized(&home), &normalized(&reference), "이어 간 끝 상태");
}

/// 다른 PC: 다리 전 PC1 의 clone(옛 사본 폴더에 무시 파일), clone 마다 있는 자리를 그 PC 경로로 둔다.
fn other_pc(pc1: &UpdateHome) -> UpdateHome {
    let pc2 = pc1.tmp.0.join("pc2");
    git(&pc1.tmp, &pc1.tmp.0, &["clone", "-q", &pc1.home.display().to_string(), &pc2.display().to_string()]);
    put_clone_local(&pc1.tmp, &pc2);
    write(&rel_path(&pc2, ".project_manager/tools/pm_engine/__pycache__/x.pyc"), b"\x00pyc");
    UpdateHome { tmp: Tmp::new("bridge-pc2-own"), home: pc2 }
}

/// PC1 다리·커밋 뒤 PC2 가 pull 한다.
pub(crate) fn pulled_pc2(tag: &str) -> (UpdateHome, UpdateHome) {
    let pc1 = v111_home(tag);
    let pc2 = other_pc(&pc1);
    assert_eq!(pc1.pm(&["update"]).code, 0);
    commit_without_stubs(&pc1);
    git(&pc1.tmp, &pc2.home, &["pull", "-q", "--ff-only", "origin", "main"]);
    (pc1, pc2)
}

/// T08: 다른 PC 는 pull 뒤 `pm update --finish` 가 클론 단계를 돈다. 두 번째는 클론 줄이 없다.
#[test]
fn other_pc_clone_stage() {
    let (pc1, pc2) = pulled_pc2("bridge-pc");
    assert!(exists(&pc2, TOOLS), "pull 은 무시 파일이 든 폴더를 남긴다");
    let first = pc2.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}\n{}", first.out, first.err);
    assert!(first.out.contains("  [클론] local.conf 지움 runtime.py, upstream.path, upstream.rev (백업: "), "{}", first.out);
    let conf = pc2.read(CONF_REL);
    assert!(!conf.contains("runtime.py") && !conf.contains("upstream."), "{conf}");
    assert!(backup(&pc2, CONF_REL).is_file());
    assert!(pc2.read(HOME_HOOK).contains("hook git home-pre-push"));
    assert!(SIDE_FILES.iter().all(|name| !exists(&pc2, &format!("{HOOK_DIR}/{name}"))));
    assert!(!exists(&pc2, COMMON_DIR) && !exists(&pc2, CACHE_DIR) && !exists(&pc2, TOOLS));
    let second = pc2.pm(&["update", "--finish"]);
    assert_eq!(second.code, 0, "{}", second.err);
    assert!(!second.out.contains("[클론]"), "{}", second.out);
    drop(pc1);
}

/// T08: 다른 PC 의 엔진 사본 폴더에 추적 안 되고 무시되지 않는 파일이 있으면 폴더를 두고 그 경로를 알린다. 그 파일을 치우면 다음
/// `pm update` 가 폴더를 지운다.
#[test]
fn other_pc_keeps_untracked_engine_copy_file() {
    const NOTES: &str = ".project_manager/tools/my_notes.txt";
    let (pc1, pc2) = pulled_pc2("bridge-pc-notes");
    write(&pc2.path(NOTES), b"mine\n");
    assert!(status(&pc2).contains(&format!("?? {TOOLS}/")), "무시되지 않는 파일은 git status 에 보인다: {}", status(&pc2));
    let first = pc2.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}\n{}", first.out, first.err);
    assert!(first.out.contains(&format!("    - {NOTES}\n")), "{}", first.out);
    assert!(!first.out.contains(&format!("[클론] 지움: {}", rel_path(&pc2.home, TOOLS).display())), "{}", first.out);
    assert_eq!(pc2.read(NOTES), "mine\n");
    assert!(exists(&pc2, ".project_manager/tools/pm_engine/__pycache__/x.pyc"));
    std::fs::remove_file(pc2.path(NOTES)).unwrap();
    let second = pc2.pm(&["update", "--finish"]);
    assert_eq!(second.code, 0, "{}", second.err);
    assert!(second.out.contains(&format!("  [클론] 지움: {}", rel_path(&pc2.home, TOOLS).display())), "{}", second.out);
    assert!(!exists(&pc2, TOOLS));
    drop(pc1);
}

/// T08: 다리도 R6-06 도 쓰지 않는 씨앗 파일(`wiki/status.md`, `wiki/log/current.md`)의 커밋 안 된 변경은 거절하지 않고 그대로 둔다.
#[test]
fn uncommitted_seed_files_do_not_block() {
    const SEEDS: [&str; 2] = [".project_manager/wiki/status.md", ".project_manager/wiki/log/current.md"];
    let home = v111_home("bridge-seed");
    for rel in SEEDS {
        write(&home.path(rel), b"# committed\n");
    }
    home.commit();
    for rel in SEEDS {
        write(&home.path(rel), b"# committed\nuncommitted line\n");
    }
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    for rel in SEEDS {
        assert_eq!(home.read(rel), "# committed\nuncommitted line\n", "{rel}");
    }
}

/// T08: 다른 PC 에서 읽기 명령과 미리보기는 클론 단계를 돌지 않는다(local.conf·옆 파일 그대로).
#[test]
fn other_pc_read_commands_do_not_write() {
    let (pc1, pc2) = pulled_pc2("bridge-pc-read");
    let conf = pc2.read(CONF_REL);
    let side = pc2.read(&format!("{HOOK_DIR}/engine-root"));
    for args in [&["board", "list"][..], &["update", "--finish", "--dry-run"]] {
        let run = pc2.pm(args);
        assert_eq!(run.code, 0, "{args:?}: {}\n{}", run.out, run.err);
        assert!(!run.out.contains("[클론]"), "{}", run.out);
    }
    assert_eq!(pc2.read(CONF_REL), conf);
    assert_eq!(pc2.read(&format!("{HOOK_DIR}/engine-root")), side);
    assert!(exists(&pc2, COMMON_DIR) && exists(&pc2, TOOLS));
    drop(pc1);
}

/// T08: 사용자가 고친 설정 — report 는 Python 줄까지 바꾸고(백업) 기록은 바꾼 뒤 해시·v1.11.0 틀, managed 는 v2 출하본(백업).
#[test]
fn edited_configs() {
    let home = v111_home("bridge-edited");
    let settings = home.read(".claude/settings.json");
    let edited = settings.replace("\"Bash(./pm-config.sh manager)\"", "\"Bash(./pm-config.sh manager)\",\n      \"Bash(python3 .project_manager/tools/board.py *)\"");
    assert_ne!(edited, settings);
    write(&home.path(".claude/settings.json"), edited.as_bytes());
    let hooks = home.read(".codex/hooks.json");
    write(&home.path(".codex/hooks.json"), hooks.replacen("\"timeout\": 30", "\"timeout\": 31", 1).as_bytes());
    home.commit();
    let before_settings = std::fs::read(home.path(".claude/settings.json")).unwrap();
    let before_hooks = std::fs::read(home.path(".codex/hooks.json")).unwrap();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let after = home.read(".claude/settings.json");
    assert!(after.contains("\"Bash(pm board *)\"") && !after.contains("tools/board.py"), "{after}");
    for name in ["ctx", "git-check"] {
        assert!(after.contains(&format!("--home \\\"${{CLAUDE_PROJECT_DIR}}\\\" hook claude {name}\"")), "{name}");
    }
    assert!(after.contains("\"pm hook claude statusline\""), "{after}");
    assert!(run.out.contains("    .claude/settings.json:"), "{}", run.out);
    let entry = shipped_entry(&receipt(&home), ".claude/settings.json").cloned().unwrap();
    assert_eq!(field(&entry, "sha256"), pm_core::adapter_judgment::content_sha256(after.as_bytes()));
    assert_eq!(field(&entry, "template_sha256"), v111_table().template_sha256("templates/claude_code/.claude/settings.json").unwrap());
    assert_eq!(field(&entry, "version"), "v1.11.0");
    assert_eq!(std::fs::read(backup(&home, ".claude/settings.json")).unwrap(), before_settings);
    assert_eq!(std::fs::read(home.path(".codex/hooks.json")).unwrap(), pm_infra::shipped::file("templates/codex/.codex/hooks.json").unwrap().bytes);
    assert_eq!(std::fs::read(backup(&home, ".codex/hooks.json")).unwrap(), before_hooks);
}

/// T08: 설치 기록이 없는 홈은 어댑터 모양으로 하네스를 정하고(등록 차례) 인스턴스 기록을 만든다. 기록에 등록되지 않은 이름이 있으면 그
/// 하네스를 뺀 기록을 만들지 않고 첫 쓰기 전에 멈춘다.
#[test]
fn missing_receipt_infers_harnesses() {
    let home = v111_home("bridge-noreceipt");
    let recorded = home.read(RECEIPT);
    write(&home.path(RECEIPT), recorded.replace("\"codex\"\n", "\"codx\"\n").as_bytes());
    home.commit();
    refused(&home, &["update"], &started(&home), &|err| {
        assert!(err.starts_with("[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: codx. ") && err.ends_with(&format!("\n{RERUN}\n")), "{err}")
    });
    std::fs::remove_file(home.path(RECEIPT)).unwrap();
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let document = receipt(&home);
    let harnesses: Vec<&str> = match document.get("harnesses") {
        Some(JValue::Arr(items)) => items.iter().filter_map(JValue::as_str).collect(),
        other => panic!("{other:?}"),
    };
    assert_eq!(harnesses, ["claude", "opencode", "codex"]);
    for rel in ["CLAUDE.md", "AGENTS.md", ".claude/settings.json", ".codex/hooks.json"] {
        assert!(shipped_entry(&document, rel).is_some(), "{rel}");
    }
}

/// T08: `hooks/lint_*.py` 가 있으면 `hooks/README.md` 를 두고 알린다.
#[test]
fn lint_hook_keeps_readme() {
    let home = v111_home("bridge-lint");
    write(&home.path(".project_manager/hooks/lint_x.py"), b"def check(): pass\n");
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(exists(&home, README) && exists(&home, ".project_manager/hooks/lint_x.py"));
    assert!(run.out.contains("lint_x.py") && run.out.contains("lint-hook-removed"), "{}", run.out);
}

/// T08: manifest 자기 행에 원본 표시가 없으면 첫 하네스 판의 manifest 로 고친다.
#[test]
fn manifest_self_row_without_source() {
    let home = v111_home("bridge-selfrow");
    let manifest = home.read(MANIFEST);
    let row = ".project_manager/engine.manifest    @source=templates/claude_code/.project_manager/engine.manifest";
    assert!(manifest.contains(row));
    write(&home.path(MANIFEST), manifest.replace(row, ".project_manager/engine.manifest").as_bytes());
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("  [고침] .project_manager/engine.manifest 자기 행"), "{}", run.out);
    assert!(home.read(MANIFEST).lines().any(|line| line == row));
}

/// 홈 갱신 잠금을 쥔다(풀 때까지 다른 `pm` 이 기다린다).
fn hold_update_lock(home: &UpdateHome) -> std::fs::File {
    let lock_path = home.path(".project_manager/.local/update.lock");
    if !lock_path.exists() {
        write(&lock_path, b"");
    }
    let lock = std::fs::OpenOptions::new().read(true).write(true).open(&lock_path).unwrap();
    lock.lock().unwrap();
    lock
}

/// T09: 갱신 잠금을 다른 프로세스가 쥔 동안 SIGINT 는 130 이고 표준 오류 끝 두 줄이 멈춘 글과 다시 돌리기다. 홈은 그대로다.
#[cfg(unix)]
#[test]
fn interrupt_while_waiting_for_lock() {
    use std::io::Read;
    const SIGNAL_DELAY: std::time::Duration = std::time::Duration::from_secs(1);
    let home = v111_home("bridge-sigint");
    let lock = hold_update_lock(&home);
    let before = home.snapshot();
    let mut child = home.command(&["update"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(SIGNAL_DELAY);
    assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let status = child.wait().unwrap();
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    lock.unlock().unwrap();
    assert_eq!((status.code(), out.as_str()), (Some(130), kept_install_line(&home.tmp.0).as_str()), "{err}");
    assert!(err.ends_with(&format!("[중단] Ctrl+C 로 멈췄다\n{RERUN}\n")), "{err}");
    assert_same_tree(&home.snapshot(), &before, "Ctrl+C");
}

/// T10: v1 홈(다리 전, 다리 중간)에 준 `--dry-run`·`--to`·`--from`·`--finish` 는 쓰기 0 으로 거절한다(설치 폴더에도 쓰지 않는다).
#[test]
fn v1_home_refuses_other_arguments() {
    let home = v111_home("bridge-pending");
    let install = isolated_install(&home.tmp.0);
    std::fs::remove_file(&install).unwrap();
    let identity = pm_cli::engine_identity();
    let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    for pending in [false, true] {
        if pending {
            write(&home.path(PIN), render_pin(&pin).as_bytes());
        }
        for args in [&["update", "--dry-run"][..], &["update", "--to", "v9.9.9"], &["update", "--from", "elsewhere"], &["update", "--finish"]] {
            let before = home.snapshot();
            let run = home.pm(args);
            assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", format!("{PENDING}\n").as_str()), "{pending} {args:?}");
            assert_same_tree(&home.snapshot(), &before, "v1 홈 거절");
        }
    }
    assert!(!install.parent().unwrap().exists() || std::fs::read_dir(install.parent().unwrap()).unwrap().next().is_none(), "설치 폴더에 쓰지 않는다");
}

/// F-002: 다리 중간 홈(v1 엔진 표지와 맞춘 판 기록이 함께 있음)에서 기록이 이 pm 보다 옛 판이면 맞춤 갈래 명령(`board list`)은 맞추지
/// 않고 다리 안내 한 줄로 멈춘다 — 표준 출력 0바이트, 기록과 홈 트리 그대로.
#[test]
fn pending_bridge_stops_sync_branch_without_syncing() {
    let home = v111_home("bridge-pending-sync");
    let identity = pm_cli::engine_identity();
    let pin = EnginePin { version: "v0.0.1".into(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    write(&home.path(PIN), render_pin(&pin).as_bytes());
    let before = home.snapshot();
    let run = home.pm(&["board", "list"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
    assert_eq!(run.err, format!("{PENDING}\n"));
    assert_same_tree(&home.snapshot(), &before, "다리 중간 맞춤 갈래");
}

/// T11: `pm bridge` 는 없는 하위 명령이다.
#[test]
fn bridge_subcommand_is_gone() {
    let home = UpdateHome::new("bridge-v2", CONF);
    let before = home.snapshot();
    let run = home.pm(&["bridge"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{}", run.err);
    assert_eq!(home.snapshot(), before);
}

/// T12: 1.11 이 받은 pm(`.local/pm-v2-run/pm`)으로 돈 다리는 그 폴더를 남기고 1.11 넘어가기가 남긴 다른 것(받은 1.11 폴더와 읽기 전용
/// pack, 끝난 pm 임시 폴더, 목록 파일)을 지운다.
#[test]
fn bridge_from_received_pm_keeps_its_own_folder() {
    let home = v111_home("bridge-received");
    put_handover_leftovers(&home);
    let received = home.path(&format!("{LOCAL}/pm-v2-run/{}", pm_core::engine_pin::binary_name(pm_core::platform::Os::CURRENT)));
    std::fs::create_dir_all(received.parent().unwrap()).unwrap();
    std::fs::hard_link(env!("CARGO_BIN_EXE_pm"), &received).unwrap();
    let output = hermetic(&received.display().to_string(), &home.tmp).arg("--home").arg(&home.home).arg("update").current_dir(&home.home).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.status.code(), Some(0), "{out}\n{err}");
    assert_eq!(handover_leftovers(&home), ["pm-v2-run"]);
    let shown = |name: &str| format!("  [클론] 지움: {}\n", home.path(&format!("{LOCAL}/{name}")).display());
    let lines = format!("{}{}{}", shown("pm-v1.11.0"), shown("pm-v2-old"), shown("v1-dirty.json"));
    assert!(out.contains(&lines) && !out.contains(&shown("pm-v2-run")), "{out}");
}

/// 채움 본문 `.cmd` 둘을 둔다(`pm-update.cmd` 는 CRLF, `pm-config.cmd` 는 줄 끝 속성 없는 저장소를 받은 PC 처럼 LF).
fn put_stubs(home: &UpdateHome) {
    let stub = entry_stub_bytes();
    write(&home.path("pm-update.cmd"), &stub);
    write(&home.path("pm-config.cmd"), String::from_utf8(stub).unwrap().replace("\r\n", "\n").as_bytes());
}

/// T13: 다리 끝 홈의 채움 본문은 다음 맞춤 갈래 명령(`board list`)이 지운다 — 표준 오류 한 줄, 표준 출력은 채움 없는 홈과 같은
/// 바이트. 다른 본문 `.cmd` 는 남는다. `update --finish` 와 훅 갈래 명령은 지우지 않는다. 다른 실행이 홈 갱신 잠금을 쥔 동안에는 지우지 않고
/// 기다린 뒤 지운다.
#[test]
fn next_sync_command_removes_entry_stubs() {
    let home = bridged_home("bridge-stubs");
    let plain = home.pm(&["board", "list"]);
    assert_eq!((plain.code, plain.err.as_str()), (0, ""), "{}", plain.out);
    put_stubs(&home);
    let run = home.pm(&["board", "list"]);
    assert_eq!((run.code, run.err.as_str(), run.out.as_str()), (0, STUB_REMOVED, plain.out.as_str()));
    assert!(ENTRY_STUB_SCRIPTS.iter().all(|name| !exists(&home, name)));

    write(&home.path("pm-update.cmd"), b"@echo off\r\npm %*\r\n");
    let run = home.pm(&["board", "list"]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
    assert!(exists(&home, "pm-update.cmd"), "채움이 아닌 본문은 남는다");
    std::fs::remove_file(home.path("pm-update.cmd")).unwrap();

    put_stubs(&home);
    for args in [&["update", "--finish"][..], &["hook", "claude", "statusline"]] {
        let run = home.pm(args);
        assert!(!run.err.contains("[맞춤] 다리가 비워 둔"), "{args:?}: {}", run.err);
        assert!(ENTRY_STUB_SCRIPTS.iter().all(|name| exists(&home, name)), "{args:?} 는 채움을 지우지 않는다");
    }

    const WAIT: std::time::Duration = std::time::Duration::from_secs(1);
    let lock = hold_update_lock(&home);
    let child = home.command(&["board", "list"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(WAIT);
    assert!(ENTRY_STUB_SCRIPTS.iter().all(|name| exists(&home, name)), "다른 실행이 잠금을 쥔 동안에는 지우지 않는다");
    lock.unlock().unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!((output.status.code(), String::from_utf8_lossy(&output.stderr).as_ref()), (Some(0), STUB_REMOVED));
    assert!(ENTRY_STUB_SCRIPTS.iter().all(|name| !exists(&home, name)));
}

/// T14: 멈춤 줄 넷(뿌리 manifest, 템플릿 셋)의 첫 줄이 R1 글의 명령 부분(`v1_stop_tail`)을 그대로 담는다.
#[test]
fn stop_lines_carry_the_r1_commands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let tail = v1_stop_tail();
    for rel in [MANIFEST, "templates/claude_code/.project_manager/engine.manifest", "templates/codex/.project_manager/engine.manifest", "templates/opencode/.project_manager/engine.manifest"] {
        let text = std::fs::read_to_string(rel_path(&root, rel)).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.contains(&format!(" 이다. {tail} -> .")), "{rel}: {first}");
    }
}

/// T08: 다른 PC 의 local.conf 구표기 키 — 옮김(남은 % → 쓴 %, 공통 한도 → 하네스 셋)과 지움. 정수 아닌 % 값은 쓰기 전에 거절.
#[test]
fn other_pc_legacy_conf_keys() {
    let legacy = "ctx_nudge_pct=30\nctx_window_tokens=200000\nsession=s\npy=python3\nupstream_rev=abc\n";
    let home = UpdateHome::new("bridge-conf", &format!("{CONF}{legacy}"));
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("  [클론] local.conf 지움 "), "{}", run.out);
    let conf = home.read(CONF_REL);
    assert_eq!(
        conf,
        format!("{CONF}ctx.checkpoint_at_pct=70\nharness.claude.ctx_window_tokens=200000\nharness.codex.ctx_window_tokens=200000\nharness.opencode.ctx_window_tokens=200000\n")
    );
    let home = UpdateHome::new("bridge-conf-bad", &format!("{CONF}ctx_nudge_pct=abc\n"));
    let before = home.read(CONF_REL);
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("[중단] local.conf ctx_nudge_pct 값이 정수가 아니다('abc')"), "{}", run.err);
    assert_eq!(home.read(CONF_REL), before);
}
