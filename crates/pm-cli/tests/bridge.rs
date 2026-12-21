//! 다리 명령 `pm bridge`(R9-02) — v1.10.0 고정 홈 자료(`fixtures/bridge_v110`, v1.10.0 태그로 만든 PM 홈 꼴 홈에서 고른 파일)로 항목별 전후
//! 트리·종료 코드, 다시 돌리기, 거절 세 갈래, 다른 PC 의 클론 단계, 쓰는 `pm update` 의 다리 갈래를 본다. 하네스는 PATH 에 두지 않는다
//! (설정 반영은 알림만). 홈에 실행 파일을 두지 않는다(T-1181: 훅과 명령은 이 PC 의 설치본을 부른다). v1 진입 스크립트는 다리가 바꾸지
//! 않는다(N4 몫).

use crate::common::update_home::{rel_path, write, UpdateHome, CONF};
use crate::common::{git, today_utc, Tmp};
use pm_core::bridge_rules::{v110_table, V1_ENGINE_INIT_REL};
use pm_core::engine_pin::{render_pin, EnginePin};
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

const TOOLS: &str = ".project_manager/tools";
const UPDATER: &str = ".project_manager/tools/pm_update.py";
const PIN: &str = ".project_manager/engine.pin";
const RECEIPT: &str = ".project_manager/install.json";
const BASELINE: &str = ".project_manager/adapter_baseline.json";
const README: &str = ".project_manager/hooks/README.md";
const CONF_REL: &str = ".project_manager/local.conf";
const MANIFEST: &str = ".project_manager/engine.manifest";
const HOOK_DIR: &str = ".project_manager/.local/repo-hooks/code";
const COMMON_DIR: &str = ".project_manager/.local/repo-hooks/common";
const CACHE_DIR: &str = ".project_manager/.local/upstream-cache";
const HOME_HOOK: &str = ".git/hooks/pre-push";
const SIDE_FILES: [&str; 3] = ["engine-root", "gate-contract", "protected"];
const CLAUDE_LINE_OLD: &str = "python3 .project_manager/tools/board.py list --status open";
const CLAUDE_LINE_NEW: &str = "pm board list --status open";
pub(crate) const UNCHANGED_HEAD: &str = "다리: 바꿀 것 없음";
const NOT_V110: &str = "[중단] v1.10.x 홈이 아니다";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("bridge_v110")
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

/// v1.10.0 홈(커밋함). 다리 시작 상태는 `start` 가 만든다.
pub(crate) fn v110_home(tag: &str) -> UpdateHome {
    let tmp = Tmp::new(tag);
    let home = tmp.0.join("home");
    let upstream = tmp.0.join("upstream");
    for (name, rel, executable) in fixture_rows().into_iter().filter(|(_, rel, _)| !is_clone_local(rel)) {
        put_fixture(&home, &upstream, &name, &rel, executable);
    }
    git(&tmp, &home, &["init", "-q"]);
    git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    put_clone_local(&tmp, &home);
    let made = UpdateHome { tmp, home };
    made.commit();
    made
}

/// 다리 갱신기가 부르기 직전 상태 — 갱신기 자리가 바뀌었다(T-1172 시작 상태).
pub(crate) fn start(home: &UpdateHome) {
    write(&home.path(UPDATER), b"# bridge updater\n");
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
#[cfg(unix)] // 쓰는 시험(T06)이 Unix 전용이라 Windows 에서 쓰이지 않는다.
fn normalized(home: &UpdateHome) -> Vec<(String, Vec<u8>)> {
    let shown = home.tmp.0.display().to_string();
    home.snapshot()
        .into_iter()
        .filter(|(rel, _)| rel != pm_infra::ctx_budget::CTX_BUDGET_RELPATH)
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

/// 다리를 마친 홈의 끝 상태(T01 의 판정, T06 이 다시 쓴다).
fn assert_bridged(home: &UpdateHome, before: &dyn Fn(&str) -> Vec<u8>) {
    let identity = pm_cli::engine_identity();
    assert!(!exists(home, TOOLS) && !exists(home, README) && !exists(home, ".project_manager/hooks") && !exists(home, BASELINE));
    let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    assert_eq!(home.read(PIN), render_pin(&pin));
    assert!(!exists(home, ".project_manager/bin"));
    let document = receipt(home);
    assert_eq!(document.get("schema"), Some(&JValue::Int(3)));
    assert!(document.get("instance_owned_templates").is_none());
    // v1.10.0 바이트 그대로인 옛 어댑터 파일은 출하에서 빠져 지워지고 기록에서도 빠진다.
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
    for name in ["pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd"] {
        assert_eq!(std::fs::read(home.path(name)).unwrap(), before(name), "{name}: 다리는 v1 진입 스크립트를 바꾸지 않는다");
    }
    let conf = home.read(CONF_REL);
    assert!(!conf.contains("runtime.py") && !conf.contains("upstream."), "{conf}");
    assert_eq!(std::fs::read(backup(home, CONF_REL)).unwrap(), before(CONF_REL));
    assert!(home.read(HOME_HOOK).contains("hook git home-pre-push"));
    let engine_home = pm_infra::paths::home_at(&home.home, None, None).unwrap();
    let installed = crate::common::isolated_install(&home.tmp.0);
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

/// T01: v1.10.0 고정 홈 `pm bridge` — 홈 단계·클론 단계·안내.
#[test]
fn full_bridge_from_v110() {
    let home = v110_home("bridge-full");
    start(&home);
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let identity = pm_cli::engine_identity();
    assert!(run.out.starts_with(&format!("다리: v1.10 홈을 {} 로 올린다: ", identity.short())), "{}", run.out);
    for line in ["⚠️ 대응표로 옮기지 못한 줄 9개(손으로 고친다):", "    CLAUDE.md:135", "    AGENTS.md:74", "/hooks", "  [클론] 보호 훅 다시 씀: code", "  [클론] PM 홈 pre-push 훅 다시 씀"] {
        assert!(run.out.contains(line), "{line}: {}", run.out);
    }
    assert!(run.out.contains(&format!("✓ 다리 끝: {}", identity.short())), "{}", run.out);
    assert!(!run.out.contains("사용자가 고친 엔진 소유 파일"), "v1.10.0 기준값이 없으면 N1 이다: {}", run.out);
    assert_bridged(&home, &fixture_bytes(&home));
    let bare = home.home.join(".repos").join("code.git");
    let wired = git(&home.tmp, &home.home, &["config", "--file", &bare.join("config").display().to_string(), "core.hooksPath"]);
    assert_eq!(wired.trim(), rel_path(&home.home, HOOK_DIR).display().to_string());
}

/// T02: 다리를 마치고 커밋한 홈에서 다시 `pm bridge` 는 아무것도 쓰지 않는다(백업도 없다).
#[test]
fn second_bridge_writes_nothing() {
    let home = v110_home("bridge-again");
    start(&home);
    assert_eq!(home.pm(&["bridge"]).code, 0);
    home.commit();
    let before = home.snapshot();
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, format!("{UNCHANGED_HEAD} ({})\n", pm_cli::engine_identity().short()));
    assert_same_tree(&home.snapshot(), &before, "두 번째 다리");
    assert_eq!(status(&home), "");
}

/// 거절 — 1, 표준 오류 머리, 홈 트리 그대로.
fn refused(home: &UpdateHome, head: &str) -> String {
    let before = home.snapshot();
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.starts_with(head), "{}", run.err);
    assert_same_tree(&home.snapshot(), &before, "거절에서 홈을 바꿨다");
    run.err
}

/// T03: v1.10 이 아닌 엔진 판과 표지 파일 없음은 첫 쓰기 전에 거절한다.
#[test]
fn refuses_non_v110_engine() {
    let home = v110_home("bridge-old");
    let init = home.read(V1_ENGINE_INIT_REL);
    write(&home.path(V1_ENGINE_INIT_REL), init.replace("ENGINE_REV = \"v1.10.0\"", "ENGINE_REV = \"v1.9.3\"").as_bytes());
    home.commit();
    start(&home);
    let err = refused(&home, &format!("{NOT_V110}(엔진 판 v1.9.3)"));
    assert!(err.contains("  v1.10 에 머물기: git restore .project_manager/tools/pm_update.py"), "{err}");
    std::fs::remove_file(home.path(V1_ENGINE_INIT_REL)).unwrap();
    home.commit();
    refused(&home, &format!("{NOT_V110}(엔진 판 없음)"));
}

/// T04: 다리가 바꿀 파일의 커밋 안 된 변경(㉠)과 엔진 사본 폴더의 새 파일(㉢)은 거절, 시작 상태와 v1.10 전달 단계 변경(㉡)은 받는다.
#[test]
fn refuses_uncommitted_changes() {
    let home = v110_home("bridge-dirty");
    start(&home);
    let claude = home.read("CLAUDE.md");
    write(&home.path("CLAUDE.md"), format!("{claude}\n사용자 줄\n").as_bytes());
    let err = refused(&home, "[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개). 커밋하거나 치운 뒤 다시 돌린다:");
    assert!(err.contains("\n  - CLAUDE.md\n"), "{err}");
    write(&home.path("CLAUDE.md"), claude.as_bytes());
    write(&home.path(".project_manager/tools/mine.py"), b"x = 1\n");
    let err = refused(&home, "[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개).");
    assert!(err.contains("  - .project_manager/tools/mine.py"), "{err}");
    std::fs::remove_file(home.path(".project_manager/tools/mine.py")).unwrap();
    let manifest = home.read(MANIFEST);
    write(&home.path(MANIFEST), format!("{manifest}# v1.10 전달 단계가 바꾼 줄\n").as_bytes());
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
}

/// T05: 인스턴스 소유 파일이 링크면 R6-02 쓸 자리 거절이고 아무것도 쓰지 않는다.
#[cfg(unix)]
#[test]
fn refuses_linked_instance_file() {
    let home = v110_home("bridge-link");
    let outside = home.tmp.0.join("outside.md");
    std::fs::rename(home.path("CLAUDE.md"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, home.path("CLAUDE.md")).unwrap();
    home.commit();
    start(&home);
    let err = refused(&home, "[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:");
    assert!(err.contains("dst 위치가 symlink 입니다") && err.contains("CLAUDE.md"), "{err}");
}

/// T06: 끝 단계에서 멈춘 다리(훅 폴더 쓰기 권한 없음)는 판 고정·표지 파일·v2 진입 스크립트를 남기고, 권한을 되돌린 뒤 `pm update` 가
/// 이어 가 T01 과 같은 끝 상태가 된다(홈 경로만 다르다).
#[cfg(unix)]
#[test]
fn stopped_bridge_resumes_with_update() {
    use std::os::unix::fs::PermissionsExt;
    let home = v110_home("bridge-stop");
    start(&home);
    let hooks = home.path(".project_manager/hooks");
    std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = home.pm(&["bridge"]);
    std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(exists(&home, PIN) && exists(&home, V1_ENGINE_INIT_REL), "기록을 쓴 뒤 엔진 사본을 지우기 전에 멈췄다");
    assert_eq!(std::fs::read(home.path("pm-update.sh")).unwrap(), fixture_bytes(&home)("pm-update.sh"));
    let resumed = home.pm(&["update"]);
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.out, resumed.err);
    assert!(resumed.out.starts_with("다리: 멈춘 자리에서 이어 간다: "), "{}", resumed.out);
    assert_bridged(&home, &fixture_bytes(&home));
    let reference = v110_home("bridge-stop-ref");
    start(&reference);
    assert_eq!(reference.pm(&["bridge"]).code, 0);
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
    let pc1 = v110_home(tag);
    let pc2 = other_pc(&pc1);
    start(&pc1);
    assert_eq!(pc1.pm(&["bridge"]).code, 0);
    pc1.commit();
    git(&pc1.tmp, &pc2.home, &["pull", "-q", "--ff-only", "origin", "main"]);
    (pc1, pc2)
}

/// T07: 다른 PC 는 pull 뒤 `pm update --finish` 가 클론 단계를 돈다. 두 번째는 클론 줄이 없다.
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

/// T17: 다른 PC 의 엔진 사본 폴더에 추적 안 되고 무시되지 않는 파일이 있으면 폴더를 두고 그 경로를 알린다. 그 파일을 치우면 다음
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

/// T18: 다리도 R6-06 도 쓰지 않는 씨앗 파일(`wiki/status.md`, `wiki/log/current.md`)의 커밋 안 된 변경은 거절하지 않고 그대로 둔다.
#[test]
fn uncommitted_seed_files_do_not_block() {
    const SEEDS: [&str; 2] = [".project_manager/wiki/status.md", ".project_manager/wiki/log/current.md"];
    let home = v110_home("bridge-seed");
    for rel in SEEDS {
        write(&home.path(rel), b"# committed\n");
    }
    home.commit();
    start(&home);
    for rel in SEEDS {
        write(&home.path(rel), b"# committed\nuncommitted line\n");
    }
    let run = home.pm(&["bridge"]);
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

/// T09: 사용자가 고친 설정 — report 는 Python 줄까지 바꾸고(백업) 기록은 바꾼 뒤 해시·v1.10.0 틀, managed 는 v2 출하본(백업).
#[test]
fn edited_configs() {
    let home = v110_home("bridge-edited");
    let settings = home.read(".claude/settings.json");
    let edited = settings.replace("\"Bash(./pm-config.sh manager)\"", "\"Bash(./pm-config.sh manager)\",\n      \"Bash(python3 .project_manager/tools/board.py *)\"");
    assert_ne!(edited, settings);
    write(&home.path(".claude/settings.json"), edited.as_bytes());
    let hooks = home.read(".codex/hooks.json");
    write(&home.path(".codex/hooks.json"), hooks.replacen("\"timeout\": 30", "\"timeout\": 31", 1).as_bytes());
    home.commit();
    start(&home);
    let before_settings = std::fs::read(home.path(".claude/settings.json")).unwrap();
    let before_hooks = std::fs::read(home.path(".codex/hooks.json")).unwrap();
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let after = home.read(".claude/settings.json");
    assert!(after.contains("\"Bash(pm board *)\"") && !after.contains("tools/board.py"), "{after}");
    for name in ["ctx", "git-check", "delegate-channel"] {
        assert!(after.contains(&format!("--home \\\"${{CLAUDE_PROJECT_DIR}}\\\" hook claude {name}\"")), "{name}");
    }
    assert!(after.contains("\".project_manager/bin/pm --home . hook claude statusline\""));
    assert!(run.out.contains("    .claude/settings.json:"), "{}", run.out);
    let entry = shipped_entry(&receipt(&home), ".claude/settings.json").cloned().unwrap();
    assert_eq!(field(&entry, "sha256"), pm_core::adapter_judgment::content_sha256(after.as_bytes()));
    assert_eq!(field(&entry, "template_sha256"), v110_table().template_sha256("templates/claude_code/.claude/settings.json").unwrap());
    assert_eq!(field(&entry, "version"), "v1.10.0");
    assert_eq!(std::fs::read(backup(&home, ".claude/settings.json")).unwrap(), before_settings);
    assert_eq!(std::fs::read(home.path(".codex/hooks.json")).unwrap(), pm_infra::shipped::file("templates/codex/.codex/hooks.json").unwrap().bytes);
    assert_eq!(std::fs::read(backup(&home, ".codex/hooks.json")).unwrap(), before_hooks);
}

/// T10: 설치 기록이 없는 홈은 어댑터 모양으로 하네스를 정하고(등록 차례) 인스턴스 기록을 만든다.
#[test]
fn missing_receipt_infers_harnesses() {
    let home = v110_home("bridge-noreceipt");
    std::fs::remove_file(home.path(RECEIPT)).unwrap();
    home.commit();
    start(&home);
    let run = home.pm(&["bridge"]);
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

/// T11: `hooks/lint_*.py` 가 있으면 `hooks/README.md` 를 두고 알린다.
#[test]
fn lint_hook_keeps_readme() {
    let home = v110_home("bridge-lint");
    write(&home.path(".project_manager/hooks/lint_x.py"), b"def check(): pass\n");
    home.commit();
    start(&home);
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(exists(&home, README) && exists(&home, ".project_manager/hooks/lint_x.py"));
    assert!(run.out.contains("lint_x.py") && run.out.contains("lint-hook-removed"), "{}", run.out);
}

/// T12: manifest 자기 행에 원본 표시가 없으면 첫 하네스 판의 manifest 로 고친다.
#[test]
fn manifest_self_row_without_source() {
    let home = v110_home("bridge-selfrow");
    let manifest = home.read(MANIFEST);
    let row = ".project_manager/engine.manifest    @source=templates/claude_code/.project_manager/engine.manifest";
    assert!(manifest.contains(row));
    write(&home.path(MANIFEST), manifest.replace(row, ".project_manager/engine.manifest").as_bytes());
    home.commit();
    start(&home);
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("  [고침] .project_manager/engine.manifest 자기 행"), "{}", run.out);
    assert!(home.read(MANIFEST).lines().any(|line| line == row));
}

/// T13: 갱신 잠금을 다른 프로세스가 쥔 동안 SIGINT 는 130 이고 홈은 그대로다.
#[cfg(unix)]
#[test]
fn interrupt_while_waiting_for_lock() {
    use std::io::Read;
    const SIGNAL_DELAY: std::time::Duration = std::time::Duration::from_secs(1);
    let home = v110_home("bridge-sigint");
    start(&home);
    let lock_path = home.path(".project_manager/.local/update.lock");
    write(&lock_path, b"");
    let before = home.snapshot();
    let lock = std::fs::OpenOptions::new().read(true).write(true).open(&lock_path).unwrap();
    lock.lock().unwrap();
    let mut child = home.command(&["bridge"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(SIGNAL_DELAY);
    assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let status = child.wait().unwrap();
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    lock.unlock().unwrap();
    assert_eq!((status.code(), out.as_str()), (Some(130), ""), "{err}");
    assert!(err.contains("[중단] Ctrl+C 로 멈췄다"), "{err}");
    assert_same_tree(&home.snapshot(), &before, "Ctrl+C");
}

/// T14: 다리 중간 홈에서 `pm update --from`·`--to` 는 거절한다(먼저 인자 없이 마친다).
#[test]
fn pending_bridge_refuses_source_arguments() {
    let home = v110_home("bridge-pending");
    start(&home);
    let identity = pm_cli::engine_identity();
    let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    write(&home.path(PIN), render_pin(&pin).as_bytes());
    for args in [&["update", "--from", "elsewhere"][..], &["update", "--to", "v9.9.9"]] {
        let before = home.snapshot();
        let run = home.pm(args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}: {}", run.err);
        assert!(run.err.starts_with("[중단] 다리가 끝나지 않았다. 인자 없이 "), "{}", run.err);
        assert_same_tree(&home.snapshot(), &before, "다리 중간 거절");
    }
}

/// F-002: 다리 중간 홈(v1 엔진 표지와 맞춘 판 기록이 함께 있음)에서 기록이 이 pm 보다 옛 판이면 맞춤 갈래 명령(`board list`)은 맞추지
/// 않고 다리 안내 한 줄로 멈춘다 — 표준 출력 0바이트, 기록과 홈 트리 그대로.
#[test]
fn pending_bridge_stops_sync_branch_without_syncing() {
    let home = v110_home("bridge-pending-sync");
    start(&home);
    let identity = pm_cli::engine_identity();
    let pin = EnginePin { version: "v0.0.1".into(), commit: identity.commit.clone(), release: DEFAULT_RELEASE_BASE.to_string() };
    write(&home.path(PIN), render_pin(&pin).as_bytes());
    let before = home.snapshot();
    let run = home.pm(&["board", "list"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
    assert_eq!(run.err, format!("{}\n", pm_infra::bridge::bridge_pending_line()));
    assert_same_tree(&home.snapshot(), &before, "다리 중간 맞춤 갈래");
}

/// T15: v2 로 설치한 홈에서 `pm bridge` 는 바꿀 것이 없다.
#[test]
fn v2_home_has_nothing_to_bridge() {
    let home = UpdateHome::new("bridge-v2", CONF);
    // 갱신 잠금 자리(`.local/update.lock`)는 모든 `pm update` 처럼 잠금이 만든다(스냅샷은 잠금 파일을 보지 않는다).
    std::fs::create_dir_all(home.path(".project_manager/.local")).unwrap();
    let before = home.snapshot();
    let run = home.pm(&["bridge"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, format!("{UNCHANGED_HEAD} ({})\n", pm_cli::engine_identity().short()));
    assert_same_tree(&home.snapshot(), &before, "v2 홈");
}

/// T16: 다른 PC 의 local.conf 구표기 키 — 옮김(남은 % → 쓴 %, 공통 한도 → 하네스 셋)과 지움. 정수 아닌 % 값은 쓰기 전에 거절.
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
