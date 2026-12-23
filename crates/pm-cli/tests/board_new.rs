//! 만들기 명령 — `new`·`promote`·`promote-scope` (Python `test_board_new_draft_check.py`, `test_board_promote_fill_check.py`,
//! `test_board_promote_overlap_material.py`, `test_board_claim_strict.py`·`test_board_concurrency.py` 의 `new`·`promote` 몫과 설계 9장의
//! 다른 동작).
//!
//! 실제 `pm` 실행 파일을 임시 홈에서 돌린다. 쓰기가 board 잠금 안인지는 시험이 잠금을 쥔 동안 자식 `pm` 이 파일을 쓰지 못하는지로 본다.

use crate::common;

use common::{dump, load, map, s, seq, today_utc, Home};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const TASK: &str = "t1";
const USER: &str = "alice";
/// 자식이 잠금에 막혀 있는지 보는 동안 기다리는 시간과 끝을 기다리는 상한.
const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

/// 양식을 모두 채운 티켓 본문 템플릿(발행이 draft 가 아니게).
const FILLED_TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\ncreated_by: null\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — 채운 제목\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";
/// 양식 그대로인 본문(placeholder 와 빠진 절).
const STUB_TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\nclaimed_by: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — <제목>\n\n## 목표\n무엇을 만들 / 바꿀 / 검증할지 1~3 문장.\n\n## 완료 조건 (Definition of Done)\n- [ ] 핵심 산출물 (파일, 동작)\n";

fn template(home: &Home, text: &str) {
    std::fs::write(home.tickets().join("_template.md"), text).unwrap();
}

/// 인라인 홈 + 채운 템플릿 + task 의 제품 슬롯(`work/code_1`, 브랜치 main).
fn inline_home(tag: &str) -> Home {
    let home = Home::inline(tag, Some(USER));
    template(&home, FILLED_TEMPLATE);
    home.product_slot("code", 1, TASK);
    home
}

/// board git 홈 + 템플릿 + 제품 슬롯.
fn board_home(tag: &str, text: &str) -> Home {
    let home = Home::board_git(tag, Some(USER), true);
    template(&home, text);
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "template"]);
    home.product_slot("code", 1, TASK);
    home
}

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| entries.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    found.retain(|name| name.starts_with("T-"));
    found.sort();
    found
}

fn head_files(home: &Home) -> Vec<String> {
    let out = home.git(&home.board_root, &["-c", "core.quotepath=false", "show", "--name-only", "--format=", "HEAD"]);
    out.lines().filter(|line| !line.is_empty()).map(str::to_string).collect()
}

// ── new ─────────────────────────────────────────────────────────────────

/// 인라인 홈의 발행 — open 에 쓰고, 크기 1 묶음 기록(기준 브랜치 = 슬롯 브랜치)을 만들고, 머리말을 채운다.
#[test]
fn new_inline_issues_open_ticket_with_size_one_cluster() {
    let home = inline_home("new-inline");
    let run = home.pm(&["new", "첫 티켓", "--task", TASK, "--touches", "a.py,b.py", "--tag", "x,y", "--depends", "T-0009"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let path = home.at("T-0001", "open");
    assert_eq!(path.file_name().unwrap(), "T-0001-첫-티켓.md");
    let shown = pm_infra::paths::display(path.strip_prefix(&home.root).unwrap());
    assert_eq!(
        run.out,
        format!("created T-0001 ({shown})\n  → fill in 목표 / 완료 조건 / 참고, then `pm board lint --blocking` (placeholders left in the body fail lint)\n")
    );
    assert!(run.err.contains("  ⓘ 크기 1 묶음 기록 생성: C-T-0001"), "{}", run.err);
    let (fm, body) = load(&path);
    assert_eq!(fm.get("created_by"), Some(&s(&format!("{USER}/{TASK}"))));
    assert_eq!(fm.get("created"), Some(&s(&today_utc())));
    assert_eq!(fm.get("touches"), Some(&seq(&["a.py", "b.py"])));
    assert_eq!(fm.get("depends_on"), Some(&seq(&["T-0009"])));
    assert_eq!(fm.get("tags"), Some(&seq(&["x", "y"])));
    assert_eq!((fm.get("status"), fm.get("design"), fm.get("cluster")), (Some(&s("open")), Some(&s("n/a")), Some(&s("C-T-0001"))));
    assert!(body.contains("# T-0001 — 채운 제목"), "{body}");
    let cluster = home.cluster("C-T-0001").expect("묶음 기록");
    assert_eq!(cluster.get("base_branch"), Some(&s("main")));
    assert_eq!(cluster.get("tickets"), Some(&seq(&["T-0001"])));
    // 브랜치 선언은 `cluster new` 몫이라 비어 있고 예산은 기본값이다(`test_new_creates_a_size_one_cluster_and_keeps_the_existing_stdout_lines`).
    assert_eq!(cluster.get("branch"), Some(&Value::Null));
    let budget = pm_core::cluster_rules::CLUSTER_BUDGET_DEFAULT.iter().map(|(name, count)| (s(name), Value::Int(*count))).collect();
    assert_eq!(cluster.get("budget"), Some(&Value::Map(budget)));
    assert!(home.board_md().contains("T-0001"));
}

/// 티어는 정한 값 셋만 받고, 주지 않으면 `normal` 이다.
#[test]
fn new_writes_the_tier() {
    let home = inline_home("new-tier");
    let tier = |id: &str| load(&home.at(id, "open")).0.get("tier").cloned();
    assert_eq!(home.pm(&["new", "기본", "--task", TASK]).code, 0);
    assert_eq!(home.pm(&["new", "난제", "--task", TASK, "--tier", "hard"]).code, 0);
    assert_eq!((tier("T-0001"), tier("T-0002")), (Some(s("normal")), Some(s("hard"))));
    assert_eq!(home.pm(&["new", "틀림", "--task", TASK, "--tier", "huge"]).code, 2);
    assert_eq!(names(&home.tickets().join("open")).len(), 2);
}

/// 발행 번호는 상태 폴더와 `.drafts` 파일 이름의 최대 + 1 이다(번호 사이 빈 자리는 채우지 않는다).
#[test]
fn new_numbers_after_highest_file_name() {
    let home = inline_home("new-number");
    dump(&home.tickets().join("done/T-0041-old.md"), &map(vec![("id", s("T-0041"))]), "\n");
    dump(&home.tickets().join(".drafts/T-0042-draft.md"), &map(vec![("id", s("T-0042"))]), "\n");
    let run = home.pm(&["new", "다음", "--task", TASK]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(home.find("T-0043", "open").is_some());
}

/// `--task` 없음, 위치 인자만, 설계 값 오류, 접두 형식·예약어 — 아무것도 쓰기 전에 거절(1).
#[test]
fn new_rejections_write_nothing() {
    let home = inline_home("new-reject");
    let cases: [(&[&str], &str); 5] = [
        (&["new", "x"], "[중단] new: 귀속 쓰기는 `--task <task>` 가 필요하다"),
        (&["new", "x", "--repo", "code"], "`--repo`/`--slot` 은 task 가 보유한 폴더를 고르는 위치 인자다"),
        (&["new", "x", "--task", TASK, "--design", "exempt"], "[중단] design 값 인식 불가: 'exempt'"),
        (&["new", "x", "--task", TASK, "--prefix", "a-b"], "[중단] prefix 'a-b' 형식 위반"),
        (&["new", "x", "--task", TASK, "--prefix", "NONE"], "[중단] prefix 'NONE' 은 예약어"),
    ];
    for (args, want) in cases {
        let run = home.pm(args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.err);
        assert!(run.err.contains(want), "{args:?}: {}", run.err);
    }
    assert!(names(&home.tickets().join("open")).is_empty());
    assert!(!home.tickets().join("clusters").exists());
}

/// `test_new_derives_design_from_estimate` — estimate large 는 design required, 명시값이 이긴다.
#[test]
fn new_design_follows_estimate_unless_explicit() {
    let home = inline_home("new-design");
    assert_eq!(home.pm(&["new", "큰", "--task", TASK, "--estimate", "large"]).code, 0);
    assert_eq!(home.pm(&["new", "명시", "--task", TASK, "--estimate", "large", "--design", " done "]).code, 0);
    assert_eq!(load(&home.at("T-0001", "open")).0.get("design"), Some(&s("required")));
    assert_eq!(load(&home.at("T-0002", "open")).0.get("design"), Some(&s("done")));
}

/// `--user` 는 `created_by` 의 사용자 몫을 바꾼다(`test_board_identity.py::test_cmd_new_created_by_honors_explicit_user`).
#[test]
fn cmd_new_created_by_honors_explicit_user() {
    let home = inline_home("new-user");
    assert_eq!(home.pm(&["new", "x", "--task", TASK, "--user", "bob"]).code, 0);
    assert_eq!(load(&home.at("T-0001", "open")).0.get("created_by"), Some(&s("bob/t1")));
}

/// 등록 접두가 둘 이상이고 접두를 못 정하면 multi-repo 거절(`cmd_new_guard_rejects_missing_prefix_in_multi_mode` 와 같은 가드).
#[test]
fn new_multi_repo_without_prefix_is_rejected() {
    let home = inline_home("new-multi");
    home.write(".project_manager/areas.md", "| repo | prefix |\n|---|---|\n| a | P1 |\n| b | P2 |\n");
    let run = home.pm(&["new", "x", "--task", TASK]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("multi-repo 네임스페이스 모드(등록 repo ≥2)"), "{}", run.err);
}

/// `test_new_placeholder_body_not_committed_to_board_git` — board git 에서 양식 그대로인 발행은 `.drafts/` 에 쓰고 커밋하지 않는다.
/// 첫 쓰기라도 루트 파일 보강은 커밋되어 남는 변경이 없다. 묶음 기록도 만들지 않는다.
#[test]
fn new_placeholder_body_not_committed_to_board_git() {
    let home = board_home("new-draft", STUB_TEMPLATE);
    let run = home.pm(&["new", "어떤 제목", "--task", TASK]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(names(&home.tickets().join("open")).is_empty());
    assert_eq!(names(&home.tickets().join(".drafts")), ["T-0001-어떤-제목.md"]);
    assert!(run.err.contains("  ⚠ draft — board-git 미커밋"), "{}", run.err);
    assert!(!run.err.contains("묶음 기록 생성"), "{}", run.err);
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain"]), "");
    let tracked = home.git(&home.board_root, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tracked.contains(".gitignore") && !tracked.contains(".drafts"), "{tracked}");
    assert_eq!(load(&home.tickets().join(".drafts/T-0001-어떤-제목.md")).0.get("status"), Some(&s("draft")));
}

/// `test_new_commits_only_the_created_ticket` — 커밋에는 만든 티켓과 그 묶음 기록만 실리고 무관한 변경은 그대로 남는다.
#[test]
fn new_commits_only_the_created_ticket() {
    let home = board_home("new-scope", FILLED_TEMPLATE);
    // 루트 파일을 먼저 커밋해 둔다(보강 커밋과 섞이지 않게).
    assert_eq!(home.pm(&["new", "먼저", "--task", TASK]).code, 0);
    std::fs::write(home.board_root.join("notes.md"), "무관한 미커밋\n").unwrap();
    let run = home.pm(&["new", "새 티켓", "--task", TASK]);
    assert_eq!(run.code, 0, "{}", run.err);
    let files = head_files(&home);
    assert_eq!(files.len(), 2, "{files:?} / {}", run.err);
    assert!(files.iter().any(|f| f.starts_with("tickets/open/T-0002-")) && files.iter().any(|f| f == "tickets/clusters/C-T-0002.md"), "{files:?}");
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain"]), "?? notes.md\n");
    let remote_head = home.git(&home.remote(), &["rev-parse", "refs/heads/main"]);
    assert_eq!(remote_head, home.git(&home.board_root, &["rev-parse", "HEAD"]));
}

/// 다른 동작 4 — 대여 기록이 깨졌으면 쓰기 전에 엔진 오류(Python 은 draft 를 쓰고 0).
#[test]
fn new_with_corrupt_lease_fails_before_write() {
    let home = board_home("new-lease", STUB_TEMPLATE);
    home.write_leases("{\"leases\": [");
    let run = home.pm(&["new", "x", "--task", TASK]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류]"), "{}", run.err);
    assert!(names(&home.tickets().join(".drafts")).is_empty() && names(&home.tickets().join("open")).is_empty());
}

/// 자식 `pm` — 끝을 기다리는 상한이 있고 실패해도 남지 않는다.
struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_pm(home: &Home, args: &[&str]) -> Spawned {
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    cmd.arg("--home").arg(&home.root).arg("board").args(args).current_dir(&home.root).stdout(Stdio::null()).stderr(Stdio::piped());
    Spawned(cmd.spawn().unwrap())
}

fn wait_code(spawned: &mut Spawned) -> i32 {
    let started = Instant::now();
    loop {
        if let Some(status) = spawned.0.try_wait().unwrap() {
            return status.code().unwrap();
        }
        assert!(started.elapsed() < CHILD_LIMIT, "자식 pm 이 끝나지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// board 잠금을 쥔 동안 자식이 `watched` 를 만들지 못하고 아직 끝나지 않았는지 본다. 놓은 뒤 자식의 종료 코드.
fn held_board_lock(home: &Home, args: &[&str], watched: &dyn Fn() -> bool) -> i32 {
    let engine = home.engine_home();
    let mut child = None;
    pm_infra::fs::board_lock(&engine, || {
        child = Some(spawn_pm(home, args));
        std::thread::sleep(LOCK_HOLD);
        let spawned = child.as_mut().unwrap();
        assert!(spawned.0.try_wait().unwrap().is_none(), "잠금을 쥔 동안 자식이 끝났다(잠금 밖에서 일했다)");
        assert!(!watched(), "잠금을 쥔 동안 자식이 썼다");
        Ok(())
    })
    .unwrap();
    wait_code(child.as_mut().unwrap())
}

/// ID 발행과 파일 쓰기는 board 잠금 안이다 — 시험이 잠금을 쥔 동안 `new` 는 파일을 쓰지 못한다.
#[test]
fn new_writes_inside_board_lock() {
    let home = inline_home("new-lock");
    let open = home.tickets().join("open");
    let code = held_board_lock(&home, &["new", "잠금", "--task", TASK], &|| !names(&open).is_empty());
    assert_eq!(code, 0);
    assert_eq!(names(&open), ["T-0001-잠금.md"]);
}

/// `test_concurrent_new_yields_unique_ids` — 동시에 띄운 `new` 넷이 서로 다른 ID 를 받는다.
#[test]
fn concurrent_new_yields_unique_ids() {
    let home = inline_home("new-race");
    let mut children: Vec<Spawned> = (0..4).map(|i| spawn_pm(&home, &["new", &format!("동시 {i}"), "--task", TASK])).collect();
    for child in children.iter_mut() {
        assert_eq!(wait_code(child), 0);
    }
    let found = names(&home.tickets().join("open"));
    let mut ids: Vec<String> = found.iter().map(|name| name[..6].to_string()).collect();
    ids.dedup();
    assert_eq!(ids, ["T-0001", "T-0002", "T-0003", "T-0004"], "{found:?}");
}

// ── promote ─────────────────────────────────────────────────────────────

const FILLED_BODY: &str = "\n# T-0001 — 채움\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";

fn draft(home: &Home, tid: &str, body: &str, cluster: Option<&str>, touches: Value) -> PathBuf {
    let path = home.tickets().join(".drafts").join(format!("{tid}-t.md"));
    let fm = map(vec![
        ("id", s(tid)),
        ("title", s("t")),
        ("status", s("draft")),
        ("created_by", s(&format!("{USER}/{TASK}"))),
        ("touches", touches),
        ("design", s("n/a")),
        ("cluster", cluster.map_or(Value::Null, s)),
    ]);
    dump(&path, &fm, body);
    path
}

/// 묶음 기록 `C-g7` — 제품 브랜치 main·기준 main(슬롯 저장소에 둘 다 있다).
fn bound_cluster(home: &Home, tid: &str) {
    let fm = map(vec![
        ("id", s("C-g7")),
        ("tickets", seq(&[tid])),
        ("base_branch", s("main")),
        ("branch", s("main")),
        ("spike", Value::Null),
        ("status", s("open")),
    ]);
    dump(&home.tickets().join("clusters/C-g7.md"), &fm, "\n");
}

/// `test_promote_refuses_unfilled_draft` — 양식 그대로인 draft 는 거절하고 남은 이슈를 쓴다(파일 그대로).
#[test]
fn promote_refuses_unfilled_draft() {
    let home = board_home("promote-stub", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", "\n## 목표\n무엇을 만들 / 바꿀 / 검증할지\n", None, seq(&[]));
    let before = std::fs::read(&path).unwrap();
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("promote 거부 — T-0001 에 아직 미충전 5건:\n  ✗ [placeholder] unfilled template text: '무엇을 만들 / 바꿀 / 검증할지'\n"), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// `t0930_promote_binding` — 연결 확인은 파일을 옮기기 전이다. 묶음 기록이 없으면 거절하고 draft 바이트는 그대로다.
#[test]
fn t0930_promote_binding() {
    let home = board_home("promote-bind", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", FILLED_BODY, None, seq(&[]));
    let before = std::fs::read(&path).unwrap();
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] promote 연결 검증: C-T-0001는 제품 브랜치에 연결되지 않은 묶음 기록이다."), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(names(&home.tickets().join("open")).is_empty());
}

/// 연결된 draft 의 승격 — open 으로 옮기고 board git 에 커밋하고 올린다. touches 없음 경고와 판정불능 경고는 막지 않는다.
#[test]
fn promote_moves_bound_draft_and_commits() {
    let home = board_home("promote-ok", STUB_TEMPLATE);
    let body = FILLED_BODY.replace("채웠다.\n\n## 결정", "`board.py:3` 를 본다.\n\n## 결정");
    draft(&home, "T-0001", &body, Some("C-g7"), seq(&["없는/파일.py"]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, "promoted T-0001 (board-git 승격 완료)\n");
    assert!(run.err.contains("  ⚠ [touches-missing] touches 1건이 어느 소유 트리에도 없다: 없는/파일.py"), "{}", run.err);
    assert!(run.err.contains("  ⚠ [content-unverifiable] 판정불능 — basename 단독/트리 밖 인용 1건"), "{}", run.err);
    let moved = home.at("T-0001", "open");
    assert_eq!(load(&moved).0.get("status"), Some(&s("open")));
    assert!(head_files(&home).iter().any(|f| f == "tickets/open/T-0001-t.md"));
}

/// 다른 동작 5 — 대여 기록이 깨졌으면 파일을 옮기기 전에 엔진 오류(파일 그대로).
#[test]
fn promote_with_corrupt_lease_fails_before_move() {
    let home = board_home("promote-lease", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", FILLED_BODY, Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    home.write_leases("{\"leases\": 3}");
    let before = std::fs::read(&path).unwrap();
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류]"), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// 인라인 홈의 open 티켓 승격은 옮기지 않고 커밋도 없다는 줄. 없는 티켓은 2, claimed 는 1.
#[test]
fn promote_inline_open_and_rejections() {
    let home = inline_home("promote-inline");
    assert_eq!(home.pm(&["new", "x", "--task", TASK]).code, 0);
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!((run.code, run.out.as_str()), (0, "promoted T-0001 (open/ 그대로 · board 가 홈 git 안이라 커밋 없음)\n"));
    let missing = home.pm(&["promote", "T-0099"]);
    assert_eq!((missing.code, missing.err.as_str()), (2, "ticket not found: T-0099\n"));
    home.put("T-0002", "claimed", &map(vec![("id", s("T-0002"))]), "\n");
    let claimed = home.pm(&["promote", "T-0002"]);
    assert_eq!((claimed.code, claimed.err.as_str()), (1, "cannot promote T-0002: currently in claimed/ (promote 는 open/draft 만)\n"));
}

/// 상태 이동은 board 잠금 안이다 — 시험이 잠금을 쥔 동안 promote 는 draft 를 옮기지 못한다.
#[test]
fn promote_moves_inside_board_lock() {
    let home = board_home("promote-lock", STUB_TEMPLATE);
    draft(&home, "T-0001", FILLED_BODY, Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    let open = home.tickets().join("open");
    let code = held_board_lock(&home, &["promote", "T-0001"], &|| !names(&open).is_empty());
    assert_eq!(code, 0);
    assert_eq!(names(&open), ["T-0001-t.md"]);
}

/// 발행 재료 — 자기 touches 와 다른 활성·draft 티켓의 겹침을 경로별로 센다(`test_board_promote_overlap_material.py` 의 기본 꼴).
#[test]
fn new_publish_overlap_material_lists_overlaps_and_idle_slots() {
    let home = inline_home("new-overlap");
    home.put("T-0050", "claimed", &map(vec![("id", s("T-0050")), ("touches", seq(&["src/"]))]), "\n");
    dump(&home.tickets().join(".drafts/T-0051-d.md"), &map(vec![("id", s("T-0051")), ("touches", seq(&["src/a.py"]))]), "\n");
    home.put("T-0052", "done", &map(vec![("id", s("T-0052")), ("touches", seq(&["src/a.py"]))]), "\n");
    let run = home.pm(&["new", "겹침", "--task", TASK, "--touches", "src/a.py,doc.md"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<&str> = run.err.lines().skip_while(|line| !line.starts_with("=== ⚠ 발행 touches 겹침")).collect();
    assert_eq!(
        lines,
        ["=== ⚠ 발행 touches 겹침 (다른 활성/draft 티켓) ===", "  src/a.py: 2건 겹침 (T-0050, T-0051)", "  가용(idle) 슬롯 0개 — 겹침이 곧 직렬 근거는 아니다(슬롯 분리로 병렬 가능)"]
    );
}

// ── promote-scope ───────────────────────────────────────────────────────

/// `promote-scope` — 바꾸기, 같은 값, 형식 오류, 대상 밖, 없는 파일, YAML 문법 오류(다른 동작 11: 거절 글).
#[test]
fn promote_scope_retags_decisions_only() {
    let home = inline_home("scope");
    let rel = ".project_manager/wiki/decisions/0001-x.md";
    home.write(rel, "---\nid: ADR-0001\ntitle: x\n---\n\n# x\n");
    // Python 은 풀어 낸 경로의 홈 기준 상대 경로를 OS 구분자로 낸다.
    let shown = pm_infra::paths::display(&Path::new(".project_manager").join("wiki").join("decisions").join("0001-x.md"));
    let run = home.pm(&["promote-scope", rel, "--to", " fam "]);
    assert_eq!((run.code, run.out.clone()), (0, format!("promoted scope 'shared' → 'fam' ({shown})\n")));
    assert_eq!(load(&home.root.join(rel)).0.get("family_scope"), Some(&s("fam")));
    let same = home.pm(&["promote-scope", rel, "--to", "fam"]);
    assert_eq!((same.code, same.out.clone()), (0, format!("family_scope already 'fam' — no change ({shown})\n")));
    let bad = home.pm(&["promote-scope", rel, "--to", "a b"]);
    assert_eq!((bad.code, bad.err.as_str()), (1, "invalid --to scope 'a b': `shared` 또는 repo prefix (영숫자·-·_) 여야 함.\n"));
    home.write(".project_manager/wiki/log/current.md", "x\n");
    let outside = home.pm(&["promote-scope", ".project_manager/wiki/log/current.md", "--to", "fam"]);
    assert_eq!(outside.code, 1);
    assert!(outside.err.starts_with("refusing to retag "), "{}", outside.err);
    let missing = home.pm(&["promote-scope", ".project_manager/wiki/decisions/9.md", "--to", "fam"]);
    assert_eq!(missing.code, 2);
    assert!(missing.err.starts_with("file not found: "), "{}", missing.err);
    home.write(".project_manager/wiki/decisions/0002-bad.md", "---\nid: [\n---\n");
    let yaml = home.pm(&["promote-scope", ".project_manager/wiki/decisions/0002-bad.md", "--to", "fam"]);
    assert_eq!(yaml.code, 1);
    assert!(yaml.err.starts_with("cannot retag ") && !yaml.err.contains("[엔진 오류]"), "{}", yaml.err);
}

/// `promote-scope` 의 대상 폴더는 decisions 와 specs 다(Python `test_promote_scope_accepts_file_in_specs_dir`).
#[test]
fn promote_scope_accepts_file_in_specs_dir() {
    let home = inline_home("scope-specs");
    let rel = ".project_manager/wiki/specs/s.md";
    home.write(rel, "---\ntitle: s\nfamily_scope: PAY\n---\n\n# s\n");
    let run = home.pm(&["promote-scope", rel, "--to", "shared"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.starts_with("promoted scope 'PAY' → 'shared' ("), "{}", run.out);
    assert_eq!(load(&home.root.join(rel)).0.get("family_scope"), Some(&s("shared")));
}

// ── 본문 사실 검사의 promote(test_board_promote_content_check.py) ────────

fn content_body(extra: &str, design_section: &str) -> String {
    format!(
        "# T-0001 — 실 제목\n\n## 목표\n승격 순간에 본문 사실성을 판정한다.\n\n## 인터페이스\n승격 검사가 인용과 touches 를 함께 본다.\n\n## 결정\n부재 touches 는 경고, 범위 밖 인용은 차단.\n\n{design_section}## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n## 참고\n- 형식 검사는 `_body_lint_issues` 단일 깔때기\n{extra}\n## 메모\n"
    )
}

const SUBDIR_CITATIONS: [(&str, &str); 2] =
    [(".project_manager/wiki/decisions/0001-x.md", "wiki/decisions/0001-x.md"), (".opencode/lib/guard.cjs", "lib/guard.cjs")];
const SUBDIR_ABSENT: [&str; 2] = ["wiki/definitely-missing.md", "lib/definitely-missing.cjs"];

/// Python 픽스처(`init_git_repo`)와 같이 홈도 git 저장소로 둔다 — 하위 폴더 인용의 꼬리 색인이 홈 파일 목록을 git 으로 읽는다.
fn content_home(tag: &str) -> Home {
    let home = board_home(tag, STUB_TEMPLATE);
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home
}

#[test]
fn promote_warns_but_ships_a_ticket_with_missing_touches() {
    let home = content_home("pc-touch");
    draft(&home, "T-0001", &content_body("", ""), Some("C-g7"), seq(&["tests/test_new.py"]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("touches-missing") && run.err.contains("tests/test_new.py"), "{}", run.err);
    assert!(home.find("T-0001", "open").is_some());
}

#[test]
fn promote_rejects_a_citation_beyond_the_file() {
    let home = content_home("pc-beyond");
    home.write(".project_manager/tools/board.py", "a\nb\n");
    let path = draft(&home, "T-0001", &content_body("- 근거 `.project_manager/tools/board.py:88`\n", ""), Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("citation-unresolved"), "{}", run.err);
    assert!(path.exists() && home.find("T-0001", "open").is_none());
}

#[test]
fn promote_rejects_a_subdirectory_citation_with_no_file_anywhere() {
    for cited in SUBDIR_ABSENT {
        let home = content_home("pc-absent");
        for (stored, _) in SUBDIR_CITATIONS {
            home.write(stored, "a\n");
        }
        let path = draft(&home, "T-0001", &content_body(&format!("- 근거 `{cited}:1`\n"), ""), Some("C-g7"), seq(&[]));
        bound_cluster(&home, "T-0001");
        let run = home.pm(&["promote", "T-0001"]);
        assert_eq!(run.code, 1, "{cited}");
        assert!(run.err.contains("citation-unresolved"), "{}", run.err);
        assert!(path.exists() && home.find("T-0001", "open").is_none());
    }
}

#[test]
fn promote_ships_a_subdirectory_citation_that_resolves_uniquely() {
    for (stored, cited) in SUBDIR_CITATIONS {
        let home = content_home("pc-unique");
        home.write(stored, "a\nb\nc\n");
        draft(&home, "T-0001", &content_body(&format!("- 근거 `{cited}:3`\n"), ""), Some("C-g7"), seq(&[]));
        bound_cluster(&home, "T-0001");
        let run = home.pm(&["promote", "T-0001"]);
        assert_eq!(run.code, 0, "{cited}: {}", run.err);
        assert!(home.find("T-0001", "open").is_some());
    }
}

/// `design: done` 은 점검 라운드를 돌려받기 전 거부(빈 양식도 거부) → 돌려받은 뒤 승격. 빈 양식 예약(`section-add`)은 R2-09 밖이라
/// 그 양식 글을 직접 쓴다.
#[test]
fn promote_requires_a_collected_architect_round_then_accepts() {
    let home = content_home("pc-round");
    let design = "## 설계\n- **경계 실측**: 활성 티켓 전수를 검사에 태워 오차단 수를 셌다.\n- **불변식**: 형식 검사 판정·메시지는 무변경이다.\n- **표면 상한**: 차단은 인용 부재/범위초과와 점검 라운드를 돌려받지 않은 경우 둘뿐.\n- **테스트 전략**: 양방향 픽스처로 red/green 을 고정한다.\n\n";
    let path = draft(&home, "T-0001", &content_body("", design), Some("C-g7"), seq(&[]));
    let (mut fm, text) = load(&path);
    common::set(&mut fm, "design", s("done"));
    dump(&path, &fm, &text);
    bound_cluster(&home, "T-0001");
    let first = home.pm(&["promote", "T-0001"]);
    assert_eq!(first.code, 1);
    assert!(first.err.contains("architect-review-pending"), "{}", first.err);
    let round = home.tickets().join("rounds/T-0001/01-architect.md");
    std::fs::create_dir_all(round.parent().unwrap()).unwrap();
    let header = "## 설계 (architect · 2026-01-01)";
    std::fs::write(&round, format!("{header}\n\n{}", pm_core::round_form::render_plain_role_form("architect").unwrap())).unwrap();
    assert_eq!(home.pm(&["promote", "T-0001"]).code, 1, "빈 양식 그대로인 라운드가 돌려받은 것으로 인정됐다");
    std::fs::write(&round, format!("{header}\n\n인용·touches 를 실측 대조했다.\n")).unwrap();
    let last = home.pm(&["promote", "T-0001"]);
    assert_eq!(last.code, 0, "{}", last.err);
    assert!(home.find("T-0001", "open").is_some());
}

#[test]
fn promote_succeeds_when_touches_overlap_another_active_ticket() {
    let home = content_home("pc-overlap");
    home.write(".project_manager/tools/board.py", "a\n");
    home.put("T-0002", "open", &map(vec![("id", s("T-0002")), ("title", s("x")), ("status", s("open")), ("touches", seq(&[".project_manager/tools/board.py"]))]), &content_body("", ""));
    draft(&home, "T-0001", &content_body("", ""), Some("C-g7"), seq(&[".project_manager/tools/board.py"]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
}

// ── 형식 검사의 promote(test_board_promote_fill_check.py) ─────────────────

const HALF_FILLED_BODY: &str = "# T-0001 — 실제 제목\n\n## 목표\n placeholder 검사를 절별로 강화한다(T-0366).\n\n## 인터페이스\n이 ticket 이 만들거나 바꾸는 함수·클래스·CLI·데이터 형식의 시그니처/규격.\n\n## 결정\n구현 방향에 대한 확정 사항 (어떤 방식으로 / 왜). 미정 사항은 \"열린 질문\" 으로.\n\n## 완료 조건 (Definition of Done)\n- [ ] pm board placeholder 집합 강화 + 테스트\n\n## 참고\n- [[architecture]] 관련 절\n- 관련 ADR / spec: [[xxxxx]]\n- 패턴 reference (이미 done 된 비슷한 ticket): T-XXXX\n\n## 메모\n";
const SELF_CONTAINED_BODY: &str = "# T-0001 — 실제 제목\n\n## 목표\n promote 검사를 절별 placeholder 로 강화한다.\n\n## 인터페이스\n`board._PLACEHOLDERS` 에 인터페이스/결정/참고 뼈대 문장을 추가한다.\n\n## 결정\n placeholder 집합 재사용(단일 깔때기)로 promote 검사 강화·required-section 미추가.\n\n## 완료 조건 (Definition of Done)\n- [ ] pm board placeholder 집합 강화 + 단위 테스트\n\n## 참고\n- ADR-0049 4요소 authoring flow\n- T-0196 발행 검사 재사용\n\n## 메모\n";
const SECTION_DELETED_BODY: &str = "# T-0001 — 실 제목\n\n## 목표\n실제 목표를 채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 산출물\n\n## 참고\n- [[ADR-0049]]\n\n## 메모\n";

#[test]
fn promote_rejects_half_filled_draft() {
    let home = board_home("fill-half", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", HALF_FILLED_BODY, Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    assert_eq!(home.pm(&["promote", "T-0001"]).code, 1);
    assert!(path.exists() && home.find("T-0001", "open").is_none());
}

#[test]
fn promote_accepts_self_contained_draft() {
    let home = board_home("fill-ok", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", SELF_CONTAINED_BODY, Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!path.exists() && home.find("T-0001", "open").is_some());
}

#[test]
fn promote_rejects_section_deleted_draft() {
    let home = board_home("fill-cut", STUB_TEMPLATE);
    let path = draft(&home, "T-0001", SECTION_DELETED_BODY, Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0001");
    assert_eq!(home.pm(&["promote", "T-0001"]).code, 1);
    assert!(path.exists() && home.find("T-0001", "open").is_none());
}

/// draft 구간의 라운드 폴더는 커밋되지 않고, 승격 커밋이 명세와 함께 싣는다(빈 양식 예약 `section-add` 는 R2-09 밖이라 글을 직접 쓴다).
#[test]
fn promote_commits_the_draft_rounds_with_the_spec() {
    let home = board_home("fill-round", STUB_TEMPLATE);
    draft(&home, "T-0001", SELF_CONTAINED_BODY, Some("C-g7"), seq(&[]));
    let round_rel = "tickets/rounds/T-0001/01-architect.md";
    let round = home.board_root.join(round_rel);
    std::fs::create_dir_all(round.parent().unwrap()).unwrap();
    std::fs::write(&round, format!("## 설계 (architect · 2026-01-01)\n\n{}", pm_core::round_form::render_plain_role_form("architect").unwrap())).unwrap();
    let before = home.git(&home.board_root, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(!before.contains(round_rel));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let tracked = home.git(&home.board_root, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tracked.contains(round_rel), "{tracked}");
    assert!(names(&home.tickets().join(".drafts")).is_empty());
}

// ── 겹침 재료의 명령(test_board_promote_overlap_material.py) ──────────────

const OVERLAP_HEADER: &str = "=== ⚠ 발행 touches 겹침 (다른 활성/draft 티켓) ===";
const OVERLAP_LINE_BUDGET: usize = 9;
const OVERLAP_ID_LIMIT: usize = 6;

fn seed_active(home: &Home, tid: &str, touches: &[&str]) {
    home.put(tid, "open", &map(vec![("id", s(tid)), ("title", s("x")), ("status", s("open")), ("touches", seq(touches)), ("depends_on", seq(&[]))]), SELF_CONTAINED_BODY);
}

fn lease_rows(rows: &[(&str, &str, &str, &str)]) -> String {
    let rows: Vec<String> = rows
        .iter()
        .map(|(slot, repo, session, state)| format!("{{\"slot\": \"{slot}\", \"repo\": \"{repo}\", \"branch\": null, \"session\": \"{session}\", \"started\": \"t\", \"state\": \"{state}\"}}"))
        .collect();
    format!("{{\"leases\": [{}], \"tasks\": [{{\"name\": \"{TASK}\"}}]}}", rows.join(", "))
}

fn material_block(err: &str) -> Vec<&str> {
    let lines: Vec<&str> = err.lines().filter(|line| !line.trim().is_empty()).collect();
    let at = lines.iter().position(|line| *line == OVERLAP_HEADER).expect("재료 헤더");
    lines[at..].to_vec()
}

#[test]
fn cmd_new_emits_overlap_material_on_stderr() {
    let home = board_home("ov-new", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &[".project_manager/tools/board.py"]);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", ".project_manager/tools/board.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(OVERLAP_HEADER) && run.err.contains("T-0002") && run.err.contains(".project_manager/tools/board.py"), "{}", run.err);
}

#[test]
fn cmd_promote_emits_material_and_never_blocks() {
    let home = board_home("ov-promote", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &[".project_manager/tools/board.py"]);
    draft(&home, "T-0003", SELF_CONTAINED_BODY, Some("C-g7"), seq(&[".project_manager/tools/board.py"]));
    bound_cluster(&home, "T-0003");
    let run = home.pm(&["promote", "T-0003"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(OVERLAP_HEADER) && run.err.contains("T-0002"), "{}", run.err);
}

#[test]
fn no_overlap_promote_has_no_material_header() {
    let home = board_home("ov-none", STUB_TEMPLATE);
    draft(&home, "T-0001", SELF_CONTAINED_BODY, Some("C-g7"), seq(&["unique/path/only_here.py"]));
    bound_cluster(&home, "T-0001");
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.err.contains(OVERLAP_HEADER), "{}", run.err);
}

#[test]
fn stdout_machine_channel_is_unchanged() {
    let home = board_home("ov-stdout", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &[".project_manager/tools/board.py"]);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", ".project_manager/tools/board.py"]);
    assert_eq!(run.code, 0);
    assert!(run.out.starts_with("created T-") && !run.out.contains(OVERLAP_HEADER), "{}", run.out);
}

/// 슬롯 줄은 등록 repo 이름의 idle 기록 수다(홈 폴더 이름에서 다시 유도하지 않는다).
#[test]
fn cmd_new_reports_registered_repo_idle_count_not_physical_folder_name() {
    let home = board_home("ov-canon", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &["tools/x.py"]);
    home.write_leases(&lease_rows(&[
        ("work/canonical_1", "canonical", TASK, "leased"),
        ("work/canonical_2", "canonical", "canonical_2", "idle"),
        ("work/canonical_3", "canonical", "canonical_3", "idle"),
    ]));
    home.product_slot("canonical", 1, TASK);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--repo", "canonical", "--slot", "1", "--touches", "tools/x.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("idle) 슬롯 2개"), "{}", run.err);
}

/// promote 는 `--repo` 가 없어 티켓 `created_by` 의 task 로 슬롯 repo 를 찾는다.
#[test]
fn cmd_promote_reports_registered_repo_idle_count_from_ticket_provenance() {
    let home = board_home("ov-prov", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &["tools/x.py"]);
    home.write_leases(&lease_rows(&[
        ("work/canonical_1", "canonical", TASK, "leased"),
        ("work/canonical_2", "canonical", "canonical_2", "idle"),
        ("work/canonical_3", "canonical", "canonical_3", "idle"),
    ]));
    home.product_slot("canonical", 1, TASK);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--repo", "canonical", "--slot", "1", "--touches", "tools/x.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let path = draft_path_of(&home);
    let (fm, _) = load(&path);
    assert!(fm.get("created_by").and_then(Value::as_str).unwrap().ends_with(&format!("/{TASK}")));
    let tid = fm.get("id").and_then(Value::as_str).unwrap().to_string();
    dump(&path, &fm, SELF_CONTAINED_BODY);
    bind_cluster_main(&home, &path, &tid);
    let promoted = home.pm(&["promote", &tid]);
    assert_eq!(promoted.code, 0, "{}", promoted.err);
    assert!(promoted.err.contains("idle) 슬롯 2개"), "{}", promoted.err);
}

#[test]
fn cmd_new_in_other_folder_clone_counts_idle_slots_of_the_task_repo() {
    let home = board_home("ov-clone", STUB_TEMPLATE);
    seed_active(&home, "T-0002", &["tools/x.py"]);
    home.write_leases(&lease_rows(&[("work/canonical_1", "canonical", TASK, "leased"), ("work/canonical_2", "canonical", "canonical_2", "idle")]));
    home.product_slot("canonical", 1, TASK);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", "tools/x.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(OVERLAP_HEADER) && run.err.contains("idle) 슬롯 1개"), "{}", run.err);
}

#[test]
fn cmd_new_without_task_slot_in_multi_repo_home_omits_slot_line() {
    let home = Home::board_git("ov-multi", Some(USER), true);
    template(&home, STUB_TEMPLATE);
    std::fs::write(home.board_root.join("areas.md"), "| repo | prefix |\n|---|---|\n| alpha |  |\n| beta |  |\n").unwrap();
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "seed"]);
    seed_active(&home, "T-0002", &["tools/x.py"]);
    home.write_leases(&lease_rows(&[("work/proj_1", "proj", "someone-else", "idle")]));
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", "tools/x.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(OVERLAP_HEADER) && run.err.contains("T-0002") && !run.err.contains("슬롯"), "{}", run.err);
}

#[test]
fn cmd_new_material_total_lines_stay_within_budget_with_slot_and_many_candidates() {
    let home = board_home("ov-budget", STUB_TEMPLATE);
    let own: Vec<String> = (0..12).map(|i| format!("tools/f{i}.py")).collect();
    let mut total = 0;
    for (i, path) in own.iter().enumerate() {
        for _ in 0..20 + i {
            total += 1;
            seed_active(&home, &format!("T-{}", 9000 + total), &[path]);
        }
    }
    assert!(total >= 200);
    home.write_leases(&lease_rows(&[("work/code_1", "code", TASK, "leased"), ("work/code_2", "code", "s", "idle")]));
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", &own.join(",")]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines = material_block(&run.err);
    assert!(lines.len() <= OVERLAP_LINE_BUDGET, "{lines:?}");
    assert!(run.err.contains("idle) 슬롯 1개"), "{}", run.err);
    let counts: Vec<u32> = lines
        .iter()
        .filter(|line| line.contains("건 겹침"))
        .map(|line| line.split(": ").nth(1).unwrap().split('건').next().unwrap().parse().unwrap())
        .collect();
    let mut sorted = counts.clone();
    sorted.sort();
    assert_eq!(counts, sorted);
    for line in lines.iter().filter(|line| line.contains("건 겹침")) {
        let inner = &line[line.rfind('(').unwrap() + 1..line.len() - 1];
        let inner = inner.split(" 외 ").next().unwrap();
        assert!(inner.split(", ").filter(|id| !id.is_empty()).count() <= OVERLAP_ID_LIMIT, "{line}");
    }
}

#[test]
fn legacy_no_board_git_still_emits_material() {
    let home = inline_home("ov-legacy");
    template(&home, STUB_TEMPLATE);
    seed_active(&home, "T-0002", &[".project_manager/tools/board.py"]);
    let run = home.pm(&["new", "겹침 재료", "--task", TASK, "--touches", ".project_manager/tools/board.py"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(OVERLAP_HEADER) && run.err.contains("T-0002"), "{}", run.err);
}

fn draft_path_of(home: &Home) -> PathBuf {
    let mut found: Vec<PathBuf> = std::fs::read_dir(home.tickets().join(".drafts")).unwrap().map(|e| e.unwrap().path()).collect();
    found.sort();
    found.remove(0)
}

/// 묶음 기록 `C-<티켓>`(제품 브랜치 main·기준 main)을 쓰고 티켓에 연결한다(Python `bind_product_cluster`).
fn bind_cluster_main(home: &Home, path: &Path, tid: &str) {
    let cluster = format!("C-{tid}");
    let record = map(vec![
        ("id", s(&cluster)),
        ("tickets", seq(&[tid])),
        ("base_branch", s("main")),
        ("branch", s("main")),
        ("spike", Value::Null),
        ("status", s("open")),
    ]);
    dump(&home.tickets().join(format!("clusters/{cluster}.md")), &record, "\n");
    let (mut fm, text) = load(path);
    common::set(&mut fm, "cluster", s(&cluster));
    dump(path, &fm, &text);
}

// ── draft 격리(test_board_new_draft_check.py) ─────────────────────────────

fn hook_fail(home: &Home, name: &str) {
    let hook = home.board_root.join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n");
}

fn board_head(home: &Home) -> String {
    home.git(&home.board_root, &["rev-parse", "HEAD"])
}

#[test]
fn first_draft_root_backfill_commit_failure_is_loud_and_pending() {
    let home = board_home("dc-fail", STUB_TEMPLATE);
    let before = board_head(&home);
    hook_fail(&home, "pre-commit");
    let run = home.pm(&["new", "commit 실패 draft", "--task", TASK]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(board_head(&home), before);
    let status = home.git(&home.board_root, &["status", "--porcelain", "--", ".gitattributes", ".gitignore"]);
    assert!(status.contains("A  .gitattributes") && status.contains("A  .gitignore"), "{status}");
    assert!(run.err.contains("board local commit 실패") && run.err.contains(".gitattributes") && run.err.contains(".gitignore"), "{}", run.err);
    assert!(run.err.contains("draft 격리 기록 보류: local-only/uncommitted"), "{}", run.err);
    let remote = home.git(&home.remote(), &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!remote.contains(".gitattributes") && !remote.contains(".gitignore"));
}

/// Python 은 원격 함수를 바꿔 끼워 호출 0 을 본다. Rust 는 원격에 닿으면 실패하는 pre-push 와 HEAD·원격 불변으로 본다.
#[test]
fn second_draft_with_deployed_root_rules_never_contacts_remote() {
    let home = board_home("dc-second", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "첫 번째", "--task", TASK]).code, 0);
    let before = board_head(&home);
    let remote_before = home.git(&home.remote(), &["rev-parse", "main"]);
    hook_fail(&home, "pre-push");
    let run = home.pm(&["new", "두 번째", "--task", TASK]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!((board_head(&home), home.git(&home.remote(), &["rev-parse", "main"])), (before, remote_before));
    assert_eq!(names(&home.tickets().join(".drafts")).len(), 2);
    assert!(!run.err.contains("board sync 보류"), "{}", run.err);
}

#[test]
fn union_only_board_first_draft_backfills_markdown_lf() {
    let home = board_home("dc-union", STUB_TEMPLATE);
    std::fs::write(home.board_root.join(".gitattributes"), "areas.md merge=union\n").unwrap();
    std::fs::write(home.board_root.join(".gitignore"), "tickets/.drafts/\n").unwrap();
    home.git(&home.board_root, &["add", "--", ".gitattributes", ".gitignore"]);
    home.git(&home.board_root, &["commit", "-qm", "seed legacy root rules"]);
    home.git(&home.board_root, &["push", "-q", "origin", "main"]);
    assert_eq!(home.pm(&["new", "LF backfill draft", "--task", TASK]).code, 0);
    let local = home.git(&home.board_root, &["show", "HEAD:.gitattributes"]);
    assert!(local.contains("*.md text eol=lf"), "{local}");
    assert_eq!(home.git(&home.remote(), &["show", "main:.gitattributes"]), local);
}

#[test]
fn promote_rejects_still_placeholder() {
    let home = board_home("dc-stub", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "제목", "--task", TASK]).code, 0);
    let before = board_head(&home);
    assert_eq!(home.pm(&["promote", "T-0001"]).code, 1);
    assert_eq!(board_head(&home), before);
    assert_eq!(names(&home.tickets().join(".drafts")).len(), 1);
    assert!(names(&home.tickets().join("open")).is_empty());
}

#[test]
fn promote_commits_when_body_filled() {
    let home = board_home("dc-fill", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "제목", "--task", TASK]).code, 0);
    let path = home.tickets().join(".drafts").join(&names(&home.tickets().join(".drafts"))[0]);
    let (mut fm, _) = load(&path);
    common::set(&mut fm, "cluster", s("C-g7"));
    dump(&path, &fm, SELF_CONTAINED_BODY);
    bound_cluster(&home, "T-0001");
    home.git(&home.board_root, &["add", "tickets/clusters"]);
    home.git(&home.board_root, &["commit", "-qm", "cluster new"]);
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(names(&home.tickets().join(".drafts")).is_empty() && !names(&home.tickets().join("open")).is_empty());
    let log = home.git(&home.board_root, &["log", "--oneline"]);
    assert_eq!(log.lines().count(), 5, "{log}");
    assert!(log.lines().next().unwrap().contains("promote"), "{log}");
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(home.git(&home.remote(), &["-c", "core.quotepath=false", "ls-tree", "-r", "--name-only", "main"]).contains(&format!("tickets/open/{name}")));
}

#[test]
fn promote_nonexistent_ticket_errors() {
    let home = board_home("dc-none", STUB_TEMPLATE);
    assert_eq!(home.pm(&["promote", "T-9999"]).code, 2);
}

#[test]
fn draft_not_leaked_by_unrelated_promote() {
    let home = board_home("dc-leak", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "첫 번째", "--task", TASK]).code, 0);
    assert_eq!(home.pm(&["new", "두 번째", "--task", TASK]).code, 0);
    let drafts = home.tickets().join(".drafts");
    let first = drafts.join(names(&drafts).into_iter().find(|n| n.starts_with("T-0001")).unwrap());
    let second = drafts.join(names(&drafts).into_iter().find(|n| n.starts_with("T-0002")).unwrap());
    let (mut fm, _) = load(&second);
    common::set(&mut fm, "cluster", s("C-g7"));
    dump(&second, &fm, SELF_CONTAINED_BODY);
    bound_cluster(&home, "T-0002");
    assert_eq!(home.pm(&["promote", "T-0002"]).code, 0);
    assert!(first.exists());
    let name = first.file_name().unwrap().to_string_lossy().into_owned();
    let remote = home.git(&home.remote(), &["-c", "core.quotepath=false", "ls-tree", "-r", "--name-only", "main"]);
    assert!(!remote.contains(&name), "{remote}");
    assert!(!home.git(&home.board_root, &["-c", "core.quotepath=false", "show", "--stat", "--oneline", "HEAD"]).contains(&name));
}

/// HEAD 커밋 하나가 담은 파일의 `<상태>\t<경로>` 줄(Python `_commit_file_status`).
fn head_file_status(home: &Home) -> Vec<String> {
    let out = home.git(&home.board_root, &["-c", "core.quotepath=false", "diff-tree", "--no-commit-id", "--name-status", "-r", "HEAD"]);
    out.lines().filter(|line| !line.is_empty()).map(str::to_string).collect()
}

/// 상태 폴더 하나의 `T-*` 파일 경로(이름 순).
fn files_in(home: &Home, status: &str) -> Vec<PathBuf> {
    names(&home.tickets().join(status)).into_iter().map(|name| home.tickets().join(status).join(name)).collect()
}

#[test]
fn discard_accepts_a_draft_and_commits_only_the_new_file() {
    let home = board_home("dc-discard", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "치울 draft", "--task", TASK]).code, 0);
    let draft_path = draft_path_of(&home);
    let before = board_head(&home);
    let run = home.pm(&["discard", "T-0001", "dropped", "--reason", "폐기 — 대상 아님"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!draft_path.exists());
    let discarded = files_in(&home, "discarded");
    assert_eq!(discarded.len(), 1);
    let (fm, body) = load(&discarded[0]);
    assert_eq!((fm.get("status"), fm.get("disposition"), fm.get("discarded_from")), (Some(&s("discarded")), Some(&s("dropped")), Some(&s("draft"))));
    assert!(body.contains("## Discarded"), "{body}");
    assert_ne!(board_head(&home), before);
    let name = discarded[0].file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(head_file_status(&home), [format!("A\ttickets/discarded/{name}")]);
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain"]), "");
    // 폐기한 번호는 다시 쓰지 않는다.
    assert_eq!(home.pm(&["new", "다음 draft", "--task", TASK]).code, 0);
    assert_eq!(names(&home.tickets().join(".drafts")).len(), 1);
    assert!(names(&home.tickets().join(".drafts"))[0].starts_with("T-0002-"));
}

/// 돌려받지 않은 라운드 빈 양식(developer, 2026-01-02).
const DEVELOPER_FORM: &str = "## 구현 보충 (developer · 2026-01-02)\n\n## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n";

/// 돌려받지 않은 라운드가 있어도 draft 의 discard 는 막히지 않고, 돌려받지 않은 라운드 기록에서 푼 포기 명령 한 줄만 안내한다.
/// 커밋은 discarded/ 추가만 담고 board git 에 올라 있던 라운드 파일은 바이트 그대로다.
#[test]
fn discard_of_a_draft_with_a_pending_round_passes_with_a_notice() {
    let home = board_home("dc-pending", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "라운드 딸린 draft", "--task", TASK]).code, 0);
    let round_path = home.tickets().join("rounds/T-0001/01-developer.md");
    std::fs::create_dir_all(round_path.parent().unwrap()).unwrap();
    std::fs::write(&round_path, DEVELOPER_FORM).unwrap();
    home.git(&home.board_root, &["add", "-A", "--", "tickets/rounds"]);
    home.git(&home.board_root, &["commit", "-qm", "seed pending round"]);
    let round_before = std::fs::read(&round_path).unwrap();
    let before = board_head(&home);
    let run_id = "f".repeat(32);
    let copy_root = home.tmp.0.join("delegate-cwd");
    // 마디마다 붙인다(한 글에 `/` 를 섞으면 Windows 에서 구분자가 섞인 경로가 되고, 엔진은 마디로 다시 짜 `\` 만 쓴다).
    let copy_path = [".project_manager", ".local", "delegate-ticket-copies", "C-T-0001", &run_id, "T-0001", "01-developer.md"].iter().fold(copy_root.clone(), |path, part| path.join(part));
    std::fs::create_dir_all(copy_path.parent().unwrap()).unwrap();
    std::fs::write(&copy_path, DEVELOPER_FORM).unwrap();
    let row = format!(
        "{{\"board_rel\": \"tickets/rounds/T-0001/01-developer.md\", \"cluster\": \"C-T-0001\", \"collected_at\": null, \"copy\": {}, \"ordinal\": 1, \"prepared_at\": \"2026-01-02T00:00:00+00:00\", \"role\": \"developer\", \"run_id\": \"{run_id}\", \"ticket\": \"T-0001\"}}\n",
        pm_pycompat::pyjson::dumps_str(&pm_infra::paths::display(&copy_path))
    );
    std::fs::write(home.pm_dir().join(".local/delegate-rounds.jsonl"), row).unwrap();
    let run = home.pm(&["discard", "T-0001", "dropped", "--reason", "폐기 — 라운드 돌려받지 않음"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let notices: Vec<&str> = run.err.lines().filter(|line| line.contains("round-pending")).collect();
    assert_eq!(notices.len(), 1, "{}", run.err);
    let expected = format!(
        "pm delegate ticket abandon --copy {} --cwd {} --assume-dead",
        pm_infra::paths::display(&copy_path),
        pm_infra::paths::display(&copy_root)
    );
    assert!(notices[0].contains("01-developer.md") && notices[0].contains(&expected), "{}", notices[0]);
    let discarded = files_in(&home, "discarded");
    assert_eq!(discarded.len(), 1);
    assert_ne!(board_head(&home), before);
    let name = discarded[0].file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(head_file_status(&home), [format!("A\ttickets/discarded/{name}")]);
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read(&round_path).unwrap(), round_before);
}

/// `discarded_from: draft` 의 reopen 은 `.drafts/` 로 돌아간다 — status draft, 표시 칸 지움, 삭제 커밋 하나.
#[test]
fn reopen_of_a_draft_discard_returns_to_drafts() {
    let home = board_home("dc-reopen", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "되돌릴 draft", "--task", TASK]).code, 0);
    assert_eq!(home.pm(&["discard", "T-0001", "dropped", "--reason", "일단 폐기"]).code, 0);
    let discarded_name = names(&home.tickets().join("discarded")).remove(0);
    let before = board_head(&home);
    let run = home.pm(&["reopen", "T-0001", "--reason", "다시 필요함"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(names(&home.tickets().join("discarded")).is_empty());
    assert!(names(&home.tickets().join("open")).is_empty(), "draft 출처 reopen 이 open/ 으로 갔다");
    let restored = files_in(&home, ".drafts");
    assert_eq!(restored.len(), 1);
    let (fm, body) = load(&restored[0]);
    assert_eq!(fm.get("status"), Some(&s("draft")));
    assert!(!common::has_key(&fm, "discarded_from"));
    assert!(body.contains("## Reopened"), "{body}");
    assert_ne!(board_head(&home), before);
    assert_eq!(head_file_status(&home), [format!("D\ttickets/discarded/{discarded_name}")]);
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain"]), "");
}

/// DoD 를 체크한 채운 본문(complete 까지 가는 시험용).
const DONE_BODY: &str = "# T-0002 — 실 티켓\n\n## 목표\n실제 목표.\n\n## 인터페이스\n규격.\n\n## 결정\n방향.\n\n## 완료 조건 (Definition of Done)\n- [x] 산출물\n\n## 참고\n- 참고\n\n## 메모\n";

/// draft 를 만든 뒤 무관한 티켓을 promote·claim·complete 해도 draft 는 board git 에 커밋되거나 올라가지 않는다.
#[test]
fn draft_not_leaked_by_unrelated_claim_and_complete() {
    let home = board_home("dc-leak2", STUB_TEMPLATE);
    assert_eq!(home.pm(&["new", "드래프트", "--task", TASK]).code, 0);
    assert_eq!(home.pm(&["new", "실 티켓", "--task", TASK]).code, 0);
    let drafts = home.tickets().join(".drafts");
    let draft = drafts.join(names(&drafts).into_iter().find(|n| n.starts_with("T-0001")).unwrap());
    let seed = drafts.join(names(&drafts).into_iter().find(|n| n.starts_with("T-0002")).unwrap());
    let (mut fm, _) = load(&seed);
    common::set(&mut fm, "cluster", s("C-g7"));
    dump(&seed, &fm, DONE_BODY);
    bound_cluster(&home, "T-0002");
    let promoted = home.pm(&["promote", "T-0002"]);
    assert_eq!(promoted.code, 0, "{}", promoted.err);
    let claimed = home.pm(&["claim", "T-0002", "--task", TASK]);
    assert_eq!(claimed.code, 0, "{}", claimed.err);
    home.set_cluster_status("C-g7", "closing");
    let completed = home.pm(&["complete", "T-0002", "--tests-pass", "--allow-missing-log", "--task", TASK, "--cluster-close", "C-g7"]);
    assert_eq!(completed.code, 0, "{}", completed.err);
    assert!(draft.exists(), "무관한 claim·complete 뒤 draft 가 사라졌다");
    let name = draft.file_name().unwrap().to_string_lossy().into_owned();
    let remote = home.git(&home.remote(), &["-c", "core.quotepath=false", "ls-tree", "-r", "--name-only", "main"]);
    assert!(remote.contains("tickets/done/T-0002-") && !remote.contains(&name), "{remote}");
}

/// 묶음 기록 `C-declared` — 제품 브랜치 main·기준 main 에 draft 를 연결한다(Python 은 `cluster new` 로 만든다, 4단계 명령).
fn declare_cluster(home: &Home, path: &Path, tid: &str) {
    let record = map(vec![
        ("id", s("C-declared")),
        ("tickets", seq(&[tid])),
        ("base_branch", s("main")),
        ("branch", s("main")),
        ("spike", Value::Null),
        ("status", s("open")),
    ]);
    dump(&home.tickets().join("clusters/C-declared.md"), &record, "\n");
    let (mut fm, body) = load(path);
    common::set(&mut fm, "cluster", s("C-declared"));
    dump(path, &fm, &body);
}

/// 연결 손상 여섯 가지 — 묶음 브랜치 없음, 기준 없음, 멤버 빠짐, 티켓이 다른 묶음을 가리킴, 같은 멤버의 다른 기록, 없는 기준 브랜치.
/// 어느 것이든 promote 는 거절(1)하고 draft·묶음 기록·board HEAD 가 그대로다. 손상 없는 대조군은 승격한다.
#[test]
fn t0930_promote_binding_corruption() {
    for damage in ["none", "branch", "base", "missing", "reverse", "duplicate", "absent-base"] {
        let home = board_home("dc-corrupt", STUB_TEMPLATE);
        assert_eq!(home.pm(&["new", "검증 초안", "--task", TASK]).code, 0);
        let path = draft_path_of(&home);
        let (fm, _) = load(&path);
        dump(&path, &fm, SELF_CONTAINED_BODY);
        declare_cluster(&home, &path, "T-0001");
        let record_path = home.tickets().join("clusters/C-declared.md");
        let (mut record, _) = load(&record_path);
        match damage {
            "branch" => common::set(&mut record, "branch", Value::Null),
            "base" => common::set(&mut record, "base_branch", Value::Null),
            "absent-base" => common::set(&mut record, "base_branch", s("task/absent")),
            "missing" => common::set(&mut record, "tickets", seq(&[])),
            "reverse" => {
                let (mut fm, body) = load(&path);
                common::set(&mut fm, "cluster", s("C-other"));
                dump(&path, &fm, &body);
            }
            "duplicate" => {
                let mut duplicate = record.clone();
                common::set(&mut duplicate, "id", s("C-duplicate"));
                dump(&home.tickets().join("clusters/C-duplicate.md"), &duplicate, "\n");
            }
            _ => {}
        }
        dump(&record_path, &record, "\n");
        let clusters = || -> Vec<Vec<u8>> { files_of(&home.tickets().join("clusters")).iter().map(|p| std::fs::read(p).unwrap()).collect() };
        let before = (std::fs::read(&path).unwrap(), clusters(), board_head(&home));
        let run = home.pm(&["promote", "T-0001"]);
        if damage == "none" {
            assert_eq!(run.code, 0, "{damage}: {}", run.err);
            continue;
        }
        assert_eq!(run.code, 1, "{damage}: {}", run.err);
        assert_eq!((std::fs::read(&path).unwrap(), clusters(), board_head(&home)), before, "{damage}");
    }
}

/// 폴더 안 `.md` 파일(이름 순).
fn files_of(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "md")).collect();
    found.sort();
    found
}

/// 작업 폴더가 없는 task 의 draft 발행은 연결 근거 없이 된다(`created_by` 는 그 task). 없는 저장소를 고르면 거절이고 draft 는 그대로다.
#[test]
fn t0930_promote_binding_task_draft_without_workspace() {
    let home = board_home("dc-noslot", STUB_TEMPLATE);
    let run = home.pm(&["new", "코드 없는 task 초안", "--task", "main"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let path = draft_path_of(&home);
    assert!(common::get_str(&load(&path).0, "created_by").unwrap().ends_with("/main"));
    let before = std::fs::read(&path).unwrap();
    let refused = home.pm(&["new", "코드 없는 task 초안", "--task", "main", "--repo", "missing", "--slot", "1"]);
    assert_eq!(refused.code, 1, "{refused:?}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(names(&home.tickets().join(".drafts")).len(), 1);
}

/// 인라인(홈 git) 홈 — 발행은 open 과 크기 1 묶음 기록(기준 = 슬롯 브랜치 main), promote 는 바이트를 바꾸지 않고 홈 HEAD·대여 기록도
/// 그대로다(`test_t0930_publish_revalidation_preserves_legacy_local_new` 의 단언 포함). 그 묶음은 제품 브랜치 연결이 없는 기록이다.
/// 없는 저장소를 고른 발행은 거절이다.
#[test]
fn t0930_promote_binding_legacy_local_operations() {
    let home = inline_home("dc-legacy");
    template(&home, STUB_TEMPLATE);
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.write("home.txt", "home\n");
    home.git(&home.root, &["add", "--", "home.txt"]);
    home.git(&home.root, &["commit", "-qm", "home seed"]);
    let home_head = home.git(&home.root, &["rev-parse", "HEAD"]);
    let leases = std::fs::read(home.leases_file()).unwrap();
    assert_eq!(home.pm(&["new", "로컬 발행", "--task", TASK]).code, 0);
    let path = home.at("T-0001", "open");
    let cluster_path = home.tickets().join("clusters/C-T-0001.md");
    let before = (std::fs::read(&path).unwrap(), std::fs::read(&cluster_path).unwrap());
    let (record, _) = load(&cluster_path);
    assert_eq!((record.get("base_branch"), record.get("branch")), (Some(&s("main")), Some(&Value::Null)));
    let run = home.pm(&["promote", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!((std::fs::read(&path).unwrap(), std::fs::read(&cluster_path).unwrap()), before);
    assert_eq!(home.git(&home.root, &["rev-parse", "HEAD"]), home_head);
    assert_eq!(std::fs::read(home.leases_file()).unwrap(), leases);
    let engine = home.engine_home();
    let env = common::engine_env(&home.tmp);
    let git = pm_infra::git::RealGit::new(&env).unwrap();
    let rows = pm_infra::lease_store::read_lease_rows_once(&engine).unwrap();
    let problem = pm_infra::cluster_binding::cluster_binding_problem(&git, &engine, &common::null_out(), &rows, "C-T-0001", None).unwrap();
    assert!(problem.is_some_and(|text| text.contains("cluster new")));
    let refused = home.pm(&["new", "잘못된 선택", "--task", TASK, "--repo", "missing", "--slot", "1"]);
    assert_eq!(refused.code, 1, "{refused:?}");
    assert_eq!(names(&home.tickets().join("open")).len(), 1);
}

/// 접두 셋(`test_board_claim_strict.py::test_promote_commits_only_the_promoted_ticket`) — promote 커밋에는 옮긴 open/ 경로만 실리고 묶음
/// 기록과 무관한 미커밋 작업(staged·unstaged·untracked)은 그대로다.
#[test]
fn promote_commits_only_the_promoted_ticket() {
    let home = board_home("promote-scope-commit", STUB_TEMPLATE);
    // 첫 쓰기의 루트 파일 보강 커밋을 먼저 끝낸다(Python 픽스처는 `cluster new` 가 끝내 둔 상태다).
    assert_eq!(home.pm(&["new", "먼저", "--task", TASK]).code, 0);
    let path = home.tickets().join(".drafts/T-0009-draft.md");
    let fm = map(vec![("id", s("T-0009")), ("title", s("t")), ("status", s("draft")), ("created_by", s(&format!("{USER}/{TASK}"))), ("touches", seq(&[])), ("design", s("n/a")), ("cluster", s("C-g7"))]);
    dump(&path, &fm, &SELF_CONTAINED_BODY.replace("T-0001", "T-0009"));
    bound_cluster(&home, "T-0009");
    home.git(&home.board_root, &["add", "tickets/clusters"]);
    home.git(&home.board_root, &["commit", "-qm", "cluster new"]);
    let record_before = std::fs::read(home.tickets().join("clusters/C-g7.md")).unwrap();
    std::fs::write(home.board_root.join("notes.md"), "original\n").unwrap();
    home.git(&home.board_root, &["add", "notes.md"]);
    home.git(&home.board_root, &["commit", "-qm", "notes"]);
    let staged = home.put("T-0003", "open", &map(vec![("id", s("T-0003")), ("status", s("open"))]), "\n");
    home.git(&home.board_root, &["add", "--", staged.to_str().unwrap()]);
    std::fs::write(home.board_root.join("notes.md"), "original\nunstaged edit\n").unwrap();
    home.put("T-0004", "open", &map(vec![("id", s("T-0004")), ("status", s("open"))]), "\n");
    let run = home.pm(&["promote", "T-0009"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(head_files(&home), ["tickets/open/T-0009-draft.md"]);
    assert_eq!(std::fs::read(home.tickets().join("clusters/C-g7.md")).unwrap(), record_before);
    let status = home.git(&home.board_root, &["status", "--porcelain"]);
    for line in ["A  tickets/open/T-0003-t.md", " M notes.md", "?? tickets/open/T-0004-t.md"] {
        assert!(status.lines().any(|l| l == line), "{line}: {status}");
    }
}

/// `test_board_git_sync.py::test_promote_reports_board_git_pending_when_local_commit_is_uncommitted` — board git 로컬 커밋이 실패하면
/// 승격 완료 줄 대신 기록 보류 줄을 낸다. Python 은 동기 함수를 바꿔 끼운다. 여기서는 pre-commit 훅이 커밋을 막는다.
#[test]
fn promote_reports_board_git_pending_when_local_commit_is_uncommitted() {
    let home = board_home("promote-pending", STUB_TEMPLATE);
    draft(&home, "T-0002", &SELF_CONTAINED_BODY.replace("T-0001", "T-0002"), Some("C-g7"), seq(&[]));
    bound_cluster(&home, "T-0002");
    hook_fail(&home, "pre-commit");
    let run = home.pm(&["promote", "T-0002"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.out.contains("board-git 승격 완료"), "{}", run.out);
    assert!(run.out.contains("board-git 기록 보류: local-only/uncommitted"), "{}", run.out);
}

/// `test_board_concurrency.py::test_concurrent_refresh_board_reflects_latest_state` — 동시에 띄운 `new` 넷의 대시보드 다시 쓰기가 겹쳐도
/// 마지막 board.md 가 네 티켓을 모두 담는다.
#[test]
fn concurrent_refresh_board_reflects_latest_state() {
    let home = inline_home("new-refresh-race");
    let mut children: Vec<Spawned> = (0..4).map(|i| spawn_pm(&home, &["new", &format!("동시 {i}"), "--task", TASK])).collect();
    for child in children.iter_mut() {
        assert_eq!(wait_code(child), 0);
    }
    let found = names(&home.tickets().join("open"));
    assert_eq!(found.len(), 4, "{found:?}");
    let board = home.board_md();
    assert!(board.contains("OPEN (4)"), "{board}");
    for name in &found {
        assert!(board.contains(&name[..6]), "{name}: {board}");
    }
}

// ── 발행 기준 브랜치(test_board_cluster.py 의 `t0930_publish_*`·`t0929_selected_tree_*`) ───────────

/// PM 홈 ≠ 코드 트리 — board git 홈 + 홈 자기 git(main, 코드 없음) + task `main` 이 보유한 제품 폴더 둘 `work/proj_1`·`work/proj_2`
/// (브랜치 `task/main`). Python `split_env`.
fn split_home(tag: &str) -> Home {
    let home = Home::board_git(tag, Some(USER), true);
    template(&home, FILLED_TEMPLATE);
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "template"]);
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.write("home.txt", "home\n");
    home.git(&home.root, &["add", "--", "home.txt"]);
    home.git(&home.root, &["commit", "-qm", "home seed"]);
    for number in [1, 2] {
        let slot = home.product_slot("proj", number, "main");
        home.git(&slot, &["branch", "-m", "task/main"]);
    }
    home
}

fn issued(home: &Home) -> Vec<String> {
    let mut found = names(&home.tickets().join("open"));
    found.extend(names(&home.tickets().join(".drafts")));
    found
}

fn cluster_files(home: &Home) -> Vec<String> {
    let dir = home.tickets().join("clusters");
    let mut found: Vec<String> = std::fs::read_dir(&dir).map(|e| e.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    found.sort();
    found
}

/// task 가 폴더 둘을 보유하면 위치 인자 없는 발행은 폴더를 고르지 않고 멈춘다(쓰기 0). `--repo proj --slot 1` 이면 그 폴더의 브랜치를
/// 기준으로 크기 1 묶음 기록(제품 브랜치 없음)을 쓴다. 홈 git 의 브랜치는 그대로다.
#[test]
fn t0930_publish_binding() {
    let home = split_home("pub-bind");
    let slot = home.root.join("work/proj_1");
    home.git(&slot, &["branch", "-m", "main"]);
    let before = board_head(&home);
    let refused = home.pm(&["new", "무선택", "--task", "main"]);
    assert_eq!(refused.code, 1, "{refused:?}");
    assert!(refused.err.contains("--slot"), "{}", refused.err);
    assert!(issued(&home).is_empty() && cluster_files(&home).is_empty());
    assert_eq!(board_head(&home), before);
    let run = home.pm(&["new", "명시 제품", "--task", "main", "--repo", "proj", "--slot", "1"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let record = home.cluster("C-T-0001").expect("묶음 기록");
    assert_eq!((record.get("base_branch"), record.get("branch")), (Some(&s("main")), Some(&Value::Null)));
    assert_eq!(home.git(&home.root, &["symbolic-ref", "--short", "HEAD"]), "main\n");
}

/// 고른 폴더의 git 표지가 없거나(`missing`) 깨졌거나(`broken`) 다른 최상위를 가리키면(`foreign-toplevel`) 발행은 거절이고, 대여 기록·
/// board HEAD·홈 HEAD 가 그대로다.
#[test]
fn t0930_publish_binding_rejects_parent_git() {
    for marker in ["missing", "broken", "foreign-toplevel"] {
        let home = split_home("pub-marker");
        let slot = home.root.join("work/proj_1");
        if marker == "foreign-toplevel" {
            home.git(&slot, &["config", "core.worktree", home.root.to_str().unwrap()]);
        } else {
            std::fs::remove_dir_all(slot.join(".git")).unwrap();
        }
        if marker == "broken" {
            std::fs::write(slot.join(".git"), "gitdir: missing-git-dir\n").unwrap();
        }
        let before = (std::fs::read(home.leases_file()).unwrap(), board_head(&home), home.git(&home.root, &["rev-parse", "HEAD"]));
        let run = home.pm(&["new", "잘못된 제품 marker", "--task", "main", "--repo", "proj", "--slot", "1"]);
        assert_ne!(run.code, 0, "{marker}: {run:?}");
        assert!(cluster_files(&home).is_empty() && issued(&home).is_empty(), "{marker}");
        assert_eq!((std::fs::read(home.leases_file()).unwrap(), board_head(&home), home.git(&home.root, &["rev-parse", "HEAD"])), before, "{marker}");
    }
}

/// 연결 작업 폴더(`git worktree add`, `.git` 이 파일)도 기준 브랜치를 그 폴더의 브랜치로 읽는다.
#[test]
fn t0930_publish_binding_linked_worktree() {
    let home = split_home("pub-linked");
    let slot = home.root.join("work/proj_1");
    let linked = home.root.join("work/proj_3");
    home.git(&slot, &["worktree", "add", "-q", "-b", "task/linked", linked.to_str().unwrap()]);
    home.add_lease("work/proj_3", "proj", "main", Some("leased"), Some("work"));
    assert!(linked.join(".git").is_file());
    let run = home.pm(&["new", "linked", "--task", "main", "--repo", "proj", "--slot", "3"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let record = home.cluster("C-T-0001").expect("묶음 기록");
    assert_eq!((record.get("base_branch"), record.get("branch")), (Some(&s("task/linked")), Some(&Value::Null)));
}

/// `test_t0929_selected_tree_failure_before_writes` 의 `new` 몫 — 폴더를 못 고름(위치 인자 없음), HEAD 없음, 브랜치 없음(detached),
/// 읽기 전용 대여 — 어느 것이든 묶음 기록·티켓을 쓰기 전에 거절한다.
#[test]
fn t0929_selected_tree_failure_before_writes() {
    for failure in ["ambiguous", "head", "branch", "readonly"] {
        let home = split_home("pub-tree");
        assert_eq!(home.pm(&["new", "기존 발행", "--task", "main", "--repo", "proj", "--slot", "1"]).code, 0);
        let slot = home.root.join("work/proj_2");
        let mut argv = vec!["new", "거부 발행", "--task", "main", "--repo", "proj", "--slot", "2"];
        match failure {
            "ambiguous" => argv.truncate(4),
            "head" => {
                std::fs::remove_dir_all(slot.join(".git")).unwrap();
                home.git(&slot, &["init", "-q"]);
                home.git(&slot, &["symbolic-ref", "HEAD", "refs/heads/task/main"]);
            }
            "branch" => {
                home.git(&slot, &["checkout", "-q", "--detach"]);
            }
            _ => {
                let text = std::fs::read_to_string(home.leases_file()).unwrap();
                let marker = "\"slot\": \"work/proj_2\", \"repo\": \"proj\", \"session\": \"main\", \"state\": \"leased\", \"role\": \"work\"";
                assert!(text.contains(marker), "{text}");
                std::fs::write(home.leases_file(), text.replace(marker, &marker.replace("\"work\"", "\"readonly\""))).unwrap();
            }
        }
        let tickets_before: Vec<Vec<u8>> = files_in(&home, "open").iter().map(|p| std::fs::read(p).unwrap()).collect();
        let clusters_before = cluster_files(&home);
        let run = home.pm(&argv);
        assert_ne!(run.code, 0, "{failure}: {run:?}");
        assert_eq!(files_in(&home, "open").iter().map(|p| std::fs::read(p).unwrap()).collect::<Vec<_>>(), tickets_before, "{failure}");
        assert_eq!(cluster_files(&home), clusters_before, "{failure}");
    }
}

/// 빈 `--repo` 는 위치 인자가 아니다(Python `args.repo or args.slot` 의 참 값 판정) — board git 홈의 양식 그대로 발행은 draft 다.
#[test]
fn new_draft_with_empty_repo_argument_is_not_positional() {
    let home = board_home("new-empty-repo", STUB_TEMPLATE);
    let run = home.pm(&["new", "t", "--task", TASK, "--repo", ""]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(names(&home.tickets().join(".drafts")), ["T-0001-t.md"]);
    assert!(names(&home.tickets().join("open")).is_empty());
}

/// Windows 의 드라이브 상대 경로(`C:foo`)는 홈 뿌리에 붙여도 절대 경로가 아니다 — 절대 경로로 푼 뒤 판정해 panic 없이 거절(1)한다
/// (Python `resolve()` 와 같은 결과).
#[cfg(windows)]
#[test]
fn promote_scope_drive_relative_path_is_not_a_panic() {
    let home = inline_home("scope-drive");
    let run = home.pm(&["promote-scope", "C:foo", "--to", "x"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("refusing to retag "), "{}", run.err);
}
