//! 새 접두 승인 확인의 명령 몫 — Python `test_user_ack_creation_checks.py`(명령 시험)와 `test_board_concurrency.py` 의 잠금 안 다시 확인
//! 시험. 승인 확인 함수 자체의 시험은 `pm-infra/tests/prefix_registry.rs` 에 있다.
//!
//! Python 은 출처 셋 읽기 함수를 바꿔 끼워 명령마다 그 함수를 부른 횟수를 센다. Rust 시험은 실제 출처(등록부·티켓·대여 기록)를 두고
//! 명령의 종료 코드·출력·남은 파일로 본다. `board init`·`pm config task prefix` 의 매개변수(행렬 넷씩, 잠금 안 다시 확인 하나씩)는
//! R3-06(T-1119)이 더했다(아래 `InitSurface`).
//!
//! 잠금 안 다시 확인은 이 시험이 board 잠금을 쥔 채 자식 `pm` 을 띄우고, 자식이 그 잠금을 기다리기 시작한 것(Linux `/proc/locks` 의
//! 대기 줄)을 본 뒤 다른 세션의 쓰기를 흉내 내고 잠금을 놓는다. 자식의 잠금 밖 판정은 쓰기 전 상태를, 잠금 안 판정은 쓰기 뒤 상태를 본다.

use crate::common;

use common::{map, s, Home, Run};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const TASK: &str = "check-task";
const CHILD_LIMIT: Duration = Duration::from_secs(60);
const FILLED_TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\ncreated_by: null\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — 채운 제목\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";
const AREAS_HEAD: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";

/// 인라인 홈 + 채운 템플릿 + 홈 git(고쳐 쓰기의 홈 상태 읽기) + task 의 제품 슬롯 `work/code_1`.
fn home(tag: &str) -> Home {
    let home = Home::inline(tag, Some("alice"));
    std::fs::write(home.tickets().join("_template.md"), FILLED_TEMPLATE).unwrap();
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.product_slot("code", 1, TASK);
    home
}

fn seed(home: &Home, tid: &str) -> PathBuf {
    let path = home.tickets().join("open").join(format!("{tid}-seed.md"));
    common::dump(&path, &map(vec![("id", s(tid)), ("title", s("seed")), ("status", s("open")), ("created", s("2026-08-11"))]), &format!("# {tid} — seed\n"));
    path
}

fn areas(home: &Home, rows: &[(&str, &str)]) {
    let body: String = rows.iter().map(|(repo, prefix)| format!("| {repo} | {prefix} |  |  | owner |  |  |  |\n")).collect();
    home.write(".project_manager/areas.md", &format!("{AREAS_HEAD}{body}"));
}

fn commit_all(home: &Home) {
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "seed", "--allow-empty"]);
}

/// 상태 폴더와 `draft` 에 있는 티켓 파일의 머리말 ID.
fn ids(home: &Home) -> Vec<String> {
    let mut found = Vec::new();
    for status in ["open", "claimed", "blocked", "done", "draft"] {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if !path.file_name().unwrap().to_string_lossy().starts_with("T-") {
                continue;
            }
            let (fm, _) = common::load(&path);
            found.push(common::get_str(&fm, "id").unwrap());
        }
    }
    found.sort();
    found
}

fn sorted(items: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    found.sort();
    found
}

/// 승인 확인을 지나는 쓰는 명령 넷 — `new` 는 대상 접두로 발행, 고쳐 쓰기 셋은 `T-old-001` 을 대상 접두로 옮긴다(`reid` 는 `T-0036`).
#[derive(Clone, Copy, Debug)]
enum Surface {
    New,
    Rename,
    Set,
    Reid,
}

const SURFACES: [Surface; 4] = [Surface::New, Surface::Rename, Surface::Set, Surface::Reid];

impl Surface {
    /// 준비(옮길 티켓)와 명령 인자.
    fn prepare(self, home: &Home, target: &str, user_ack: Option<&str>) -> Vec<String> {
        let mut argv: Vec<String> = match self {
            Surface::New => vec!["new".into(), "check".into(), "--task".into(), TASK.into(), "--prefix".into(), target.into()],
            Surface::Rename => {
                seed(home, "T-old-001");
                vec!["prefix".into(), "rename".into(), "old".into(), target.into()]
            }
            Surface::Set => {
                seed(home, "T-old-001");
                vec!["prefix".into(), "set".into(), target.into(), "T-old-001".into()]
            }
            Surface::Reid => {
                seed(home, "T-0036");
                vec!["reid".into(), format!("T-0036=T-{target}-001")]
            }
        };
        if let Some(ack) = user_ack {
            argv.extend(["--user-ack".into(), ack.into()]);
        }
        argv
    }
}

fn run(home: &Home, argv: &[String]) -> Run {
    commit_all(home);
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    home.pm(&args)
}

/// `test_prefix_surface_matrix_calls_shared_loader` — 있는 접두(대소문자 접어 같음)는 승인 없이, 새 접두는 대상과 같은 `--user-ack` 로만
/// 통과한다. 거절은 쓰기 0 과 승인 요청 안내, 통과는 감사 줄.
#[test]
fn prefix_surface_matrix_calls_shared_loader() {
    // (이름, 등록부 접두, 대상, 승인, 종료 코드)
    let cases: [(&str, Option<&str>, &str, Option<&str>, i32); 4] = [
        ("existing-fold", Some("Known"), "known", None, 0),
        ("new-no-ack", None, "fresh", None, 1),
        ("new-bound-ack", None, "fresh", Some("fresh"), 0),
        ("new-wrong-ack", None, "fresh", Some("other"), 1),
    ];
    for surface in SURFACES {
        for (name, known, target, user_ack, expected) in cases {
            let home = home("ackmatrix");
            if let Some(prefix) = known {
                areas(&home, &[("known_repo", prefix)]);
            }
            let argv = surface.prepare(&home, target, user_ack);
            let before = ids(&home);
            let result = run(&home, &argv);
            assert_eq!(result.code, expected, "{surface:?} {name}: {result:?}");
            if expected == 0 {
                assert_ne!(ids(&home), before, "{surface:?} {name}: 통과했는데 바뀐 티켓이 없다");
            } else {
                assert_eq!(ids(&home), before, "{surface:?} {name}: 거절인데 티켓이 바뀌었다");
            }
            if known.is_none() && user_ack == Some(target) {
                assert!(result.out.contains("[승인 감사]") && result.out.contains("에 연결됨"), "{surface:?} {name}: {result:?}");
            } else if known.is_none() {
                for want in ["1순위: 사용자에게", "현재 카테고리", "부차 수단"] {
                    assert!(result.err.contains(want), "{surface:?} {name}: {want}: {result:?}");
                }
                if !matches!(surface, Surface::New) {
                    // 보인 명령을 그대로 치면 된다.
                    let typed = result.err.split("사용자가 확인했으면: `pm board ").nth(1).unwrap().split('`').next().unwrap();
                    let again = home.pm(&typed.split(' ').collect::<Vec<_>>());
                    assert!(again.code == 0 && ids(&home) != before, "{typed}: {again:?}");
                }
            } else {
                assert!(!result.out.contains("[승인 감사]"), "{surface:?} {name}: {result:?}");
            }
        }
    }
}

/// `test_cmd_new_derived_prefixes_share_canonical_check` — task 접두·단일 등록 접두에서 유도한 접두도 명시 접두와 같은 판정을 지난다.
/// 같은 표기만 있으면 그 접두로 발행하고, 다른 표기의 티켓이 있으면 쓰기 0 으로 거절한다.
#[test]
fn cmd_new_derived_prefixes_share_canonical_check() {
    for derived in ["task", "single-area"] {
        for split_case in [false, true] {
            let home = Home::inline("ackderive", Some("alice"));
            std::fs::write(home.tickets().join("_template.md"), FILLED_TEMPLATE).unwrap();
            let task = if derived == "task" {
                home.product_slot("svc", 1, "job");
                home.write_leases(r#"{"leases": [{"slot": "work/svc_1", "repo": "svc", "session": "job", "state": "leased", "role": "work"}], "tasks": [{"name": "job", "prefix": "AAA"}]}"#);
                "job"
            } else {
                areas(&home, &[("svc", "AAA")]);
                home.product_slot("code", 1, TASK);
                TASK
            };
            if split_case {
                seed(&home, "T-aaa-001");
            }
            let result = home.pm(&["new", &format!("derived-{derived}"), "--task", task, "--touches", "none"]);
            let label = format!("{derived} split={split_case}");
            if split_case {
                assert_eq!(result.code, 1, "{label}: {result:?}");
                assert_eq!(ids(&home), sorted(&["T-aaa-001"]), "{label}");
                assert!(result.err.contains("case 변형이 2개 이상"), "{label}: {}", result.err);
                assert!(result.err.contains("'AAA'") && result.err.contains("'aaa'"), "{label}: {}", result.err);
            } else {
                assert_eq!(result.code, 0, "{label}: {result:?}");
                assert_eq!(ids(&home), sorted(&["T-AAA-0001"]), "{label}");
                assert!(!result.err.contains("case 변형이 2개 이상"), "{label}: {}", result.err);
                if derived == "task" {
                    let (fm, _) = common::load(&home.at("T-AAA-0001", "open"));
                    assert!(common::get_str(&fm, "created_by").unwrap().ends_with("/job"), "{fm:?}");
                }
            }
        }
    }
}

/// `test_areas_ticket_cross_case_conflict_scans_all_sources_and_blocks_new` — 등록부에 같은 접두(`AAA`)가 있어도 티켓의 다른 표기
/// (`aaa`)를 찾아 쓰기 0 으로 막는다. Python 이 센 티켓 스캔 횟수(1)는 함수 호출 모양이라 옮기지 않는다(T3).
#[test]
fn areas_ticket_cross_case_conflict_scans_all_sources_and_blocks_new() {
    let home = home("ackcross");
    areas(&home, &[("svc", "AAA")]);
    seed(&home, "T-aaa-001");
    let result = home.pm(&["new", "check", "--task", TASK, "--touches", "none", "--prefix", "AaA", "--user-ack", "AaA"]);
    assert_eq!(result.code, 1, "{result:?}");
    assert_eq!(ids(&home), sorted(&["T-aaa-001"]));
    assert!(result.err.contains("case 변형이 2개 이상"), "{}", result.err);
    assert!(result.err.contains("'AAA' ← areas.md") && result.err.contains("'aaa' ← 기발행 티켓"), "{}", result.err);
}

/// 자식 `pm` — 실패해도 남지 않는다.
struct Spawned(Option<Child>);

impl Spawned {
    #[cfg(target_os = "linux")]
    fn id(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    fn exited(&mut self) -> bool {
        self.0.as_mut().unwrap().try_wait().unwrap().is_some()
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn(home: &Home, argv: &[String]) -> Spawned {
    spawn_under(home, "board", argv)
}

/// `pm --home <홈> <top> <argv…>` 자식(`top` 은 `board` 나 `config`).
fn spawn_under(home: &Home, top: &str, argv: &[String]) -> Spawned {
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    cmd.arg("--home").arg(&home.root).arg(top).args(argv).current_dir(&home.root).stdout(Stdio::piped()).stderr(Stdio::piped());
    Spawned(Some(cmd.spawn().unwrap()))
}

/// 끝날 때까지(상한 안에서) 기다려 종료 코드와 출력을 받는다.
fn finish(mut spawned: Spawned) -> Run {
    let started = Instant::now();
    while !spawned.exited() {
        assert!(started.elapsed() < CHILD_LIMIT, "자식 pm 이 끝나지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = spawned.0.take().unwrap().wait_with_output().unwrap();
    Run {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// board 잠금을 쥔 동안 `argv` 를 자식으로 띄우고 끝까지 돌린다(잠금을 잡지 않는 명령이어야 끝난다).
fn run_while_board_lock_held(home: &Home, argv: &[String]) -> Run {
    commit_all(home);
    let mut result = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        result = Some(finish(spawn(home, argv)));
        Ok(())
    })
    .unwrap();
    result.unwrap()
}

/// `test_relabel_dry_run_needs_no_ack_but_reports_execution_requirement` — 미리 보기는 승인 없이 잠금을 잡지 않고 끝나며, 실행하면 새
/// 접두 승인이 필요하다는 안내를 낸다(티켓 그대로).
#[test]
fn relabel_dry_run_needs_no_ack_but_reports_execution_requirement() {
    for surface in [Surface::Rename, Surface::Set, Surface::Reid] {
        let home = home("ackdry");
        let mut argv = surface.prepare(&home, "fresh", None);
        if matches!(surface, Surface::Reid) {
            seed(&home, "T-old-001");
            argv = vec!["reid".into(), "T-old-001=T-fresh-001".into()];
        }
        argv.push("--dry-run".into());
        let before = ids(&home);
        let result = run_while_board_lock_held(&home, &argv);
        assert_eq!(result.code, 0, "{surface:?}: {result:?}");
        assert_eq!(ids(&home), before, "{surface:?}");
        assert!(result.out.contains("  새 프리픽스 fresh 가 생긴다. 사용자가 확인하면 실행한다\n") && result.out.ends_with(" --user-ack fresh`\n"), "{surface:?}: {}", result.out);
    }
}

/// 옮길 티켓이 없으면 승인도 잠금도 없이 끝난다.
#[test]
fn relabel_empty_map_noop_needs_no_ack_or_lock() {
    let argvs: [&[&str]; 2] = [&["prefix", "rename", "ghost", "fresh"], &["prefix", "set", "fresh", "T-fresh-001"]];
    for argv in argvs {
        let home = home("acknoop");
        seed(&home, "T-fresh-001");
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let result = run_while_board_lock_held(&home, &argv);
        assert_eq!(result.code, 0, "{argv:?}: {result:?}");
        assert!(result.out.ends_with("바꿀 것이 없다\n"), "{argv:?}: {}", result.out);
        assert!(!result.err.contains("사용자 명시 승인"), "{argv:?}: {}", result.err);
    }
}

// ── 잠금 안 다시 확인(Linux) ───────────────────────────────────────────────

/// `/proc/locks` 에 `pid` 가 기다리는 flock 줄(`-> FLOCK`)이 있는가.
#[cfg(target_os = "linux")]
fn waiting_on_flock(pid: u32) -> bool {
    let text = std::fs::read_to_string("/proc/locks").unwrap();
    let pid = pid.to_string();
    text.lines().any(|line| line.contains("-> FLOCK") && line.split_whitespace().any(|token| token == pid))
}

/// 이 시험이 board 잠금을 쥔 채 `argv` 를 띄우고, 자식이 그 잠금을 기다리기 시작하면 `inject`(다른 세션의 쓰기)를 한 뒤 잠금을 놓는다.
#[cfg(target_os = "linux")]
fn race_inside_lock(home: &Home, argv: &[String], inject: &dyn Fn()) -> Run {
    race_inside_lock_under(home, "board", argv, inject)
}

#[cfg(target_os = "linux")]
fn race_inside_lock_under(home: &Home, top: &str, argv: &[String], inject: &dyn Fn()) -> Run {
    commit_all(home);
    let mut child = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        let mut spawned = spawn_under(home, top, argv);
        let started = Instant::now();
        while !waiting_on_flock(spawned.id()) {
            if spawned.exited() {
                panic!("자식이 잠금을 기다리기 전에 끝났다: {:?}", finish(spawned));
            }
            assert!(started.elapsed() < CHILD_LIMIT, "자식이 board 잠금을 기다리지 않는다");
            std::thread::sleep(Duration::from_millis(10));
        }
        inject();
        child = Some(spawned);
        Ok(())
    })
    .unwrap();
    finish(child.unwrap())
}

/// 다른 세션이 만든 티켓(`T-FRESH-001`) — 접두 출처 캐시를 모르는 프로세스의 쓰기.
#[cfg(target_os = "linux")]
fn concurrent_ticket(root: &std::path::Path) {
    let path = root.join(".project_manager/wiki/tickets/open/T-FRESH-001-race.md");
    common::dump(&path, &map(vec![("id", s("T-FRESH-001")), ("title", s("race")), ("status", s("open")), ("created", s("2026-08-11"))]), "# T-FRESH-001 — race\n");
}

/// `test_prefix_writes_revalidate_fresh_snapshot_inside_lock` — 잠금 밖 판정 뒤 다른 표기(`FRESH`)가 생기면 잠금 안 다시 확인이 모든
/// 쓰는 명령을 쓰기 0 으로 막는다.
#[cfg(target_os = "linux")]
#[test]
fn prefix_writes_revalidate_fresh_snapshot_inside_lock() {
    for surface in SURFACES {
        let home = home("ackrace");
        let mut argv = surface.prepare(&home, "fresh", Some("fresh"));
        if matches!(surface, Surface::Reid) {
            std::fs::remove_file(home.tickets().join("open/T-0036-seed.md")).unwrap();
            seed(&home, "T-old-001");
            argv = vec!["reid".into(), "T-old-001=T-fresh-001".into(), "--user-ack".into(), "fresh".into()];
        }
        let root = home.root.clone();
        let result = race_inside_lock(&home, &argv, &|| concurrent_ticket(&root));
        assert_eq!(result.code, 1, "{surface:?}: {result:?}");
        let want = if matches!(surface, Surface::New) { sorted(&["T-FRESH-001"]) } else { sorted(&["T-FRESH-001", "T-old-001"]) };
        assert_eq!(ids(&home), want, "{surface:?}");
        assert!(!home.pm_dir().join("areas.md").exists(), "{surface:?}");
        assert!(result.err.contains("선판정 'fresh'") && result.err.contains("fresh snapshot 'FRESH'"), "{surface:?}: {}", result.err);
        assert!(result.err.contains("쓰기 0"), "{surface:?}: {}", result.err);
    }
}

/// `test_task_derived_new_rechecks_after_concurrent_area_case_write` — task 접두 `fresh` 로 유도한 발행이 잠금 밖 판정 뒤 다른 세션이
/// 등록부에 `FRESH` 를 쓰면, 잠금 안 다시 확인이 대소문자 충돌로 쓰기 0 거절한다.
#[cfg(target_os = "linux")]
#[test]
fn task_derived_new_rechecks_after_concurrent_area_case_write() {
    let home = Home::inline("ackderiverace", Some("alice"));
    std::fs::write(home.tickets().join("_template.md"), FILLED_TEMPLATE).unwrap();
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.product_slot("svc", 1, "job");
    home.write_leases(r#"{"leases": [{"slot": "work/svc_1", "repo": "svc", "session": "job", "state": "leased", "role": "work"}], "tasks": [{"name": "job", "prefix": "fresh"}]}"#);
    let areas_path = home.pm_dir().join("areas.md");
    let argv: Vec<String> = ["new", "derived", "--task", "job"].iter().map(|s| s.to_string()).collect();
    let result = race_inside_lock(&home, &argv, &|| std::fs::write(&areas_path, format!("{AREAS_HEAD}| other | FRESH |  |  | owner |  |  |  |\n")).unwrap());
    assert_eq!(result.code, 1, "{result:?}");
    assert!(ids(&home).is_empty());
    assert!(result.err.contains("case 변형이 2개 이상") && result.err.contains("선판정 'fresh'"), "{}", result.err);
}

// ── board init·task prefix 표면(R3-06) ─────────────────────────────────────

/// 대상 접두를 받는 R3-06 쓰는 명령 둘 — `board init --prefix`(첫 행, `--area`)와 `config task prefix <task> <p>`.
#[derive(Clone, Copy, Debug)]
enum InitSurface {
    Init,
    TaskPrefix,
}

impl InitSurface {
    fn top(self) -> &'static str {
        match self {
            InitSurface::Init => "board",
            InitSurface::TaskPrefix => "config",
        }
    }

    fn argv(self, target: &str, user_ack: Option<&str>) -> Vec<String> {
        let mut argv: Vec<String> = match self {
            InitSurface::Init => vec!["init".into(), "--prefix".into(), target.into(), "--area".into(), "area".into(), "--owner".into(), "owner".into()],
            InitSurface::TaskPrefix => vec!["task".into(), "prefix".into(), TASK.into(), target.into()],
        };
        if let Some(ack) = user_ack {
            argv.extend(["--user-ack".into(), ack.into()]);
        }
        argv
    }

    /// 이 표면이 쓴 접두(init 은 등록부 행, task prefix 는 대여 기록의 task 행). 없으면 None.
    fn written(self, home: &Home) -> Option<String> {
        match self {
            InitSurface::Init => {
                let areas = std::fs::read_to_string(home.pm_dir().join("areas.md")).ok()?;
                areas.lines().find(|line| line.starts_with("| proj |")).map(|line| line.split('|').nth(2).unwrap().trim().to_string())
            }
            InitSurface::TaskPrefix => pm_infra::pool_store::find_task(&home.engine_home(), TASK).unwrap().and_then(|task| task.prefix),
        }
    }
}

const INIT_SURFACES: [InitSurface; 2] = [InitSurface::Init, InitSurface::TaskPrefix];

/// `test_prefix_surface_matrix_calls_shared_loader` 의 `init`·`task-prefix` 매개변수(4 × 2) — 있는 접두(대소문자 접어 같음, 티켓 출처)는
/// 승인 없이 정본 표기로 쓰고, 새 접두는 대상과 같은 `--user-ack` 로만 통과한다. 거절은 쓰기 0 과 승인 요청 안내.
#[test]
fn init_and_task_prefix_surface_matrix() {
    let cases: [(&str, Option<&str>, &str, Option<&str>, i32); 4] = [
        ("existing-fold", Some("Known"), "known", None, 0),
        ("new-no-ack", None, "fresh", None, 1),
        ("new-bound-ack", None, "fresh", Some("fresh"), 0),
        ("new-wrong-ack", None, "fresh", Some("other"), 1),
    ];
    for surface in INIT_SURFACES {
        for (name, known, target, user_ack, expected) in cases {
            let home = home("ackinit");
            if let Some(prefix) = known {
                seed(&home, &format!("T-{prefix}-001"));
            }
            commit_all(&home);
            let args: Vec<String> = surface.argv(target, user_ack);
            let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
            cmd.arg("--home").arg(&home.root).arg(surface.top()).args(&args).current_dir(&home.root);
            let output = cmd.output().unwrap();
            let result = Run { code: output.status.code().unwrap(), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() };
            assert_eq!(result.code, expected, "{surface:?} {name}: {result:?}");
            let want = match (expected, known) {
                (0, Some(prefix)) => Some(prefix.to_string()),
                (0, None) => Some(target.to_string()),
                _ => None,
            };
            assert_eq!(surface.written(&home), want, "{surface:?} {name}");
            if expected != 0 {
                assert_eq!(std::fs::read_to_string(home.pm_dir().join("local.conf")).unwrap(), "identity.user=alice\n", "{surface:?} {name}");
            }
            if known.is_none() && user_ack == Some(target) {
                assert!(result.out.contains("[승인 감사]") && result.out.contains("에 연결됨"), "{surface:?} {name}: {result:?}");
            } else if known.is_none() {
                for want in ["1순위: 사용자에게", "현재 카테고리", "부차 수단"] {
                    assert!(result.err.contains(want), "{surface:?} {name}: {want}: {result:?}");
                }
            } else {
                assert!(!result.out.contains("[승인 감사]"), "{surface:?} {name}: {result:?}");
            }
        }
    }
}

/// `test_prefix_writes_revalidate_fresh_snapshot_inside_lock` 의 `init`·`task-prefix` 매개변수, `test_s8c_prefix_revalidates_before_lease_write`
/// (바꿔 옮김) — 잠금 밖 판정 뒤 다른 표기(`FRESH`) 티켓이 생기면 잠금 안 다시 확인이 쓰기 0 으로 막는다(등록부·local.conf·task 접두 없음).
#[cfg(target_os = "linux")]
#[test]
fn init_and_task_prefix_revalidate_inside_lock() {
    for surface in INIT_SURFACES {
        let home = home("ackinitrace");
        let root = home.root.clone();
        let result = race_inside_lock_under(&home, surface.top(), &surface.argv("fresh", Some("fresh")), &|| concurrent_ticket(&root));
        assert_eq!(result.code, 1, "{surface:?}: {result:?}");
        assert_eq!(ids(&home), sorted(&["T-FRESH-001"]), "{surface:?}");
        assert!(!home.pm_dir().join("areas.md").exists(), "{surface:?}");
        assert_eq!(std::fs::read_to_string(home.pm_dir().join("local.conf")).unwrap(), "identity.user=alice\n", "{surface:?}");
        assert_eq!(surface.written(&home), None, "{surface:?}");
        assert!(result.err.contains("선판정 'fresh'") && result.err.contains("fresh snapshot 'FRESH'"), "{surface:?}: {}", result.err);
        assert!(result.err.contains("쓰기 0"), "{surface:?}: {}", result.err);
    }
}
