//! `cluster new|show` 명령 시험 (Python `tests/test_board_cluster.py`, `test_round_budget.py` 의 묶음 몫).
//!
//! 홈은 board git(원격 있음)과 채운 템플릿, task `t1` 이 대여한 제품 슬롯 `work/code_1`(브랜치 main)이다.
use crate::common;

use common::{load, s, seq, Home, Run};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const TASK: &str = "t1";
const FILLED_TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <한 줄 제목>\nstatus: open\ncreated: YYYY-MM-DD\ncreated_by: null\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: n/a\ncluster: null\ntags: []\n---\n\n# T-NNNN — 채운 제목\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";

fn ok(run: &Run) {
    assert_eq!(run.code, 0, "{run:?}");
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

/// board git 홈 + 채운 템플릿 + 제품 슬롯 `work/code_1`.
fn env(tag: &str) -> (Home, PathBuf) {
    let home = Home::board_git(tag, Some("alice"), true);
    std::fs::write(home.tickets().join("_template.md"), FILLED_TEMPLATE).unwrap();
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "template"]);
    let slot = home.product_slot("code", 1, TASK);
    (home, slot)
}

/// 분리 구성 — PM 홈도 git(main)이고 같은 task 의 슬롯이 둘이다(`--task` 만으로는 정해지지 않는다).
fn split_env(tag: &str) -> (Home, PathBuf, PathBuf) {
    let (home, first) = env(tag);
    let second = home.product_slot("code", 2, TASK);
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(home.root.join("home.txt"), "home\n").unwrap();
    home.git(&home.root, &["add", "--", "home.txt"]);
    home.git(&home.root, &["commit", "-qm", "home seed"]);
    (home, first, second)
}

/// `new <제목> --task t1` 로 발행하고 ID 를 돌려준다(슬롯이 둘이면 `--repo code --slot 1`).
fn issue(home: &Home, title: &str) -> String {
    let before = ids(home);
    let mut run = home.pm(&["new", title, "--task", TASK, "--touches", "none"]);
    if run.code != 0 {
        run = home.pm(&["new", title, "--task", TASK, "--touches", "none", "--repo", "code", "--slot", "1"]);
    }
    ok(&run);
    ids(home).into_iter().find(|id| !before.contains(id)).expect("새 티켓")
}

fn ids(home: &Home) -> Vec<String> {
    let mut found = Vec::new();
    for status in ["open", "claimed", "blocked", "done", "discarded", "draft"] {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { continue };
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if name.starts_with("T-") {
                found.push(name[..6].to_string());
            }
        }
    }
    found.sort();
    found
}

fn ticket_path(home: &Home, tid: &str) -> PathBuf {
    ["open", "claimed", "blocked", "done", "discarded", "draft"]
        .iter()
        .find_map(|status| home.find(tid, status))
        .unwrap_or_else(|| panic!("{tid} 없음"))
}

fn ticket_cluster(home: &Home, tid: &str) -> Option<Value> {
    load(&ticket_path(home, tid)).0.get("cluster").cloned()
}

/// 묶음 기록 경로(구분자는 OS 것 — 엔진 글과 같은 꼴).
fn record_path(home: &Home, id: &str) -> PathBuf {
    home.root.join(".project_manager").join("board").join("tickets").join("clusters").join(format!("{id}.md"))
}

fn branch_exists(home: &Home, tree: &Path, branch: &str) -> bool {
    common::git_run(&home.tmp, tree, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).code == 0
}

/// 읽기 명령 첫 줄(대상 저장소 줄)을 뗀 표준 출력.
fn body_of(run: &Run) -> &str {
    let (first, rest) = run.out.split_once('\n').unwrap_or(("", ""));
    assert!(first.starts_with("대상 저장소: "), "{run:?}");
    rest
}

fn tracked(home: &Home) -> String {
    home.git(&home.board_root, &["ls-tree", "-r", "--name-only", "HEAD"])
}

/// 티켓 파일 전부의 바이트(거절 앞뒤 비교).
fn ticket_bytes(home: &Home) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for status in ["open", "claimed", "blocked", "done", "discarded", "draft", "clusters"] {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            found.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

/// 상태가 정해진 조사 문서.
fn spike(home: &Home, name: &str, status: &str) {
    let path = home.root.join(format!(".project_manager/wiki/raw/spikes/{name}.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("---\nstatus: {status}\n---\n\n## 결론\n\n글\n")).unwrap();
}

#[test]
fn cluster_new_writes_record_branch_and_membership() {
    let (home, slot) = env("cl-new");
    let first = issue(&home, "첫 멤버");
    let second = issue(&home, "둘째 멤버");
    let tickets = format!("{first},{second}");
    let new = ["cluster", "new", "cluster", "--tickets", &tickets, "--spike", "raw/spikes/design.md", "--task", TASK];
    let branches = || home.git(&slot, &["branch", "--list", "task/cluster"]);
    let refused = |want: &str| {
        let run = home.pm(&new);
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.contains(want), "{run:?}");
        assert!(home.cluster("C-cluster").is_none() && branches().is_empty(), "묶음 기록과 브랜치가 생기지 않는다");
    };
    refused("raw/spikes/design.md 이라는 조사가 없다");
    spike(&home, "design", "draft");
    refused("design 은 확정한 조사가 아니다. 사용자가 확인하면: `pm spike seal design --user-ack design`");
    spike(&home, "design", "sealed (2026-12-24)");
    let run = home.pm(&new);
    ok(&run);
    let record = home.cluster("C-cluster").expect("묶음 기록");
    assert_eq!(record.get("id"), Some(&s("C-cluster")));
    assert_eq!(record.get("tickets"), Some(&seq(&[&first, &second])));
    assert_eq!(record.get("branch"), Some(&s("task/cluster")));
    assert_eq!(record.get("base_branch"), Some(&s("main")));
    assert_eq!(record.get("spike"), Some(&s("raw/spikes/design.md")));
    assert_eq!(record.get("status"), Some(&s("open")));
    assert!(record.get("replans").is_none());
    assert!(record.get("budget").is_none());
    assert!(branch_exists(&home, &slot, "task/cluster"));
    assert_eq!(home.git(&slot, &["rev-parse", "task/cluster"]), home.git(&slot, &["rev-parse", "main"]));
    assert_eq!(home.git(&slot, &["config", "--get", "branch.task/cluster.pm-parent"]).trim(), "main");
    for tid in [&first, &second] {
        assert_eq!(ticket_cluster(&home, tid), Some(s("C-cluster")));
    }
    let committed = home.git(&home.board_root, &["show", "--stat", "--name-only", "--format=", "HEAD"]);
    assert!(committed.contains("tickets/clusters/C-cluster.md"), "{committed}");
    assert!(run.out.starts_with("created C-cluster ("), "{run:?}");
    assert!(run.out.contains("  통합 브랜치 task/cluster — 생성됨 (기점 main · 부모 기록 · "), "{run:?}");
    assert!(run.out.contains("  설계 spike: raw/spikes/design.md\n"), "{run:?}");
}

#[test]
fn cluster_new_puts_the_branch_in_the_declared_code_tree() {
    let (home, first_slot, second_slot) = split_env("cl-split");
    let tid = issue(&home, "분리 형상 멤버");
    ok(&home.pm(&["cluster", "new", "split", "--tickets", &tid, "--task", TASK, "--repo", "code", "--slot", "1"]));
    let record = home.cluster("C-split").unwrap();
    assert_eq!(record.get("branch"), Some(&s("task/split")));
    assert_eq!(record.get("base_branch"), Some(&s("main")));
    assert!(branch_exists(&home, &first_slot, "task/split"));
    assert!(!branch_exists(&home, &home.root, "task/split"));
    assert!(!branch_exists(&home, &second_slot, "task/split"));
}

#[test]
fn cluster_new_refuses_when_the_code_tree_is_not_declared() {
    let (home, slot, _second) = split_env("cl-undeclared");
    let tid = issue(&home, "미선언 트리");
    let run = home.pm(&["cluster", "new", "bare", "--tickets", &tid]);
    code(&run, 1);
    assert!(run.err.contains("코드 트리를 명시로 받는다") && run.err.contains("--repo") && run.err.contains("--task"), "{run:?}");
    assert!(!record_path(&home, "C-bare").exists());
    assert!(!branch_exists(&home, &home.root, "task/bare") && !branch_exists(&home, &slot, "task/bare"));
    assert_eq!(ticket_cluster(&home, &tid), Some(s(&format!("C-{tid}"))));
}

#[test]
fn cluster_new_absorbs_the_auto_size_one_records() {
    let (home, _slot) = env("cl-absorb");
    let first = issue(&home, "흡수 대상");
    let second = issue(&home, "흡수 대상 둘");
    assert!(record_path(&home, &format!("C-{first}")).is_file());
    ok(&home.pm(&["cluster", "new", "absorb", "--tickets", &format!("{first},{second}"), "--task", TASK]));
    assert!(!record_path(&home, &format!("C-{first}")).exists() && !record_path(&home, &format!("C-{second}")).exists());
    assert_eq!(home.cluster("C-absorb").unwrap().get("tickets"), Some(&seq(&[&first, &second])));
    let files = tracked(&home);
    assert!(!files.contains(&format!("tickets/clusters/C-{first}.md")) && files.contains("tickets/clusters/C-absorb.md"), "{files}");
}

#[test]
fn cluster_new_refuses_unknown_member_without_writing() {
    let (home, slot) = env("cl-unknown");
    let known = issue(&home, "실재");
    let run = home.pm(&["cluster", "new", "ghost", "--tickets", &format!("{known},T-9999"), "--task", TASK]);
    code(&run, 2);
    assert!(run.err.contains("[중단] ticket not found: T-9999"), "{run:?}");
    assert!(!record_path(&home, "C-ghost").exists());
    assert_eq!(ticket_cluster(&home, &known), Some(s(&format!("C-{known}"))));
    assert!(!branch_exists(&home, &slot, "task/ghost"));
}

/// 다른 묶음의 멤버는 옮겨 담고, 비게 된 기록은 지운다. 잡은 티켓은 먼저 놓으라고 한다.
#[test]
fn cluster_new_takes_members_of_another_cluster() {
    let (home, _slot) = env("cl-thief");
    let [first, second, third] = ["하나", "둘", "셋"].map(|title| issue(&home, title));
    let both = format!("{first},{second}");
    ok(&home.pm(&["cluster", "new", "owner", "--tickets", &both, "--task", TASK]));
    let run = home.pm(&["cluster", "new", "thief", "--tickets", &format!("{first},{third}"), "--task", TASK]);
    ok(&run);
    assert!(run.out.contains(&format!("  묶음 C-owner 에서 뺌: {first} (남은 멤버 {second})\n")), "{run:?}");
    assert_eq!((ticket_cluster(&home, &first), ticket_cluster(&home, &second)), (Some(s("C-thief")), Some(s("C-owner"))));
    assert_eq!(common::load(&record_path(&home, "C-owner")).0.get("tickets"), Some(&common::seq(&[&second])));
    let run = home.pm(&["cluster", "new", "last", "--tickets", &second, "--task", TASK]);
    ok(&run);
    assert!(run.out.contains(&format!("  묶음 C-owner 에서 뺌: {second} (남은 멤버가 없어 묶음을 지운다. 브랜치 task/owner 은 남는다)\n")) && !record_path(&home, "C-owner").exists(), "{run:?}");

    ok(&home.pm(&["claim", &first, "--task", TASK]));
    let run = home.pm(&["cluster", "new", "again", "--tickets", &first, "--task", TASK]);
    code(&run, 1);
    assert!(run.err.contains(&format!("[중단] {first} 는 묶음 C-thief 의 멤버다. 잡은 티켓이다. 먼저 놓는다: `pm board unclaim {first} --task {TASK}`")), "{run:?}");
    assert_eq!((ticket_cluster(&home, &first), record_path(&home, "C-again").exists()), (Some(s("C-thief")), false));
}

#[test]
fn cluster_new_rejects_bad_input_before_any_write() {
    let (home, _slot) = env("cl-bad-input");
    let run = home.pm(&["cluster", "new", "bad name", "--tickets", "T-0001", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.contains("형식 위반"), "{run:?}");
    let run = home.pm(&["cluster", "new", "dup", "--tickets", "", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.contains("필수"), "{run:?}");
    let run = home.pm(&["cluster", "new", "dup", "--tickets", " , ", "--task", TASK]);
    code(&run, 1);
    assert_eq!(run.err, "[중단] `--tickets` 에 유효한 티켓 ID 가 없다\n");
    let run = home.pm(&["cluster", "new", "dup", "--tickets", "nope", "--task", TASK]);
    code(&run, 1);
    assert_eq!(run.err, "[중단] 티켓 ID 형식이 아니다: 'nope'\n");
    assert!(!home.tickets().join("clusters").join("C-dup.md").exists());
}

#[test]
fn cluster_new_refuses_a_name_git_cannot_branch() {
    let (home, slot) = env("cl-refname");
    let tid = issue(&home, "금칙 이름");
    for name in ["foo..bar", "foo.lock", "foo."] {
        let run = home.pm(&["cluster", "new", name, "--tickets", &tid, "--task", TASK]);
        code(&run, 1);
        assert!(run.err.contains("git 브랜치 이름 금칙"), "{run:?}");
        assert!(!record_path(&home, &format!("C-{name}")).exists());
        assert!(!branch_exists(&home, &slot, &format!("task/{name}")));
    }
    assert_eq!(ticket_cluster(&home, &tid), Some(s(&format!("C-{tid}"))));
}

#[test]
fn cluster_new_refuses_an_existing_records() {
    let (home, _slot) = env("cl-once");
    let tid = issue(&home, "한 번");
    ok(&home.pm(&["cluster", "new", "once", "--tickets", &tid, "--task", TASK]));
    let run = home.pm(&["cluster", "new", "once", "--tickets", &tid, "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] 이미 있는 묶음 기록: "), "{run:?}");
}

#[test]
fn cluster_new_separates_internal_overlap_from_outside_overlap() {
    let (home, _slot) = env("cl-overlap");
    let first = issue(&home, "겹침 멤버");
    let second = issue(&home, "겹침 멤버 둘");
    let outsider = issue(&home, "묶음 밖");
    for tid in [&first, &second, &outsider] {
        let path = ticket_path(&home, tid);
        let (mut fm, body) = load(&path);
        common::set(&mut fm, "touches", seq(&[".project_manager/tools/board.py"]));
        common::dump(&path, &fm, &body);
    }
    let run = home.pm(&["cluster", "new", "overlap", "--tickets", &format!("{first},{second}"), "--task", TASK]);
    ok(&run);
    assert!(run.err.contains("클러스터 내부 겹침") && run.err.contains(&first) && run.err.contains(&second), "{run:?}");
    let outside: Vec<&str> = run.err.lines().filter(|line| line.contains("건 겹침")).collect();
    assert!(!outside.is_empty() && outside[0].contains(&outsider), "{run:?}");
}

#[test]
fn new_keeps_its_own_records_while_a_declared_cluster_is_active() {
    let (home, _slot) = env("cl-live");
    let seed = issue(&home, "묶음 씨앗");
    ok(&home.pm(&["cluster", "new", "live", "--tickets", &seed, "--task", TASK]));
    let issued = issue(&home, "합류 아님");
    assert_eq!(ticket_cluster(&home, &issued), Some(s(&format!("C-{issued}"))));
    assert_eq!(home.cluster("C-live").unwrap().get("tickets"), Some(&seq(&[&seed])));
    assert_eq!(home.cluster(&format!("C-{issued}")).unwrap().get("base_branch"), Some(&s("main")));
}

/// 선언된 묶음에 귀속된 티켓의 reopen 은 묶음 기록을 손대지 않는다.
#[test]
fn reopen_keeps_declared_cluster_and_does_not_touch_records() {
    let (home, _slot) = env("cl-reopen");
    let first = issue(&home, "되여는 멤버");
    let second = issue(&home, "곁 멤버");
    ok(&home.pm(&["cluster", "new", "declared", "--tickets", &format!("{first},{second}"), "--task", TASK]));
    let path = ticket_path(&home, &first);
    let done = home.tickets().join("done").join(path.file_name().unwrap());
    let (mut fm, body) = load(&path);
    common::set(&mut fm, "status", s("done"));
    common::dump(&done, &fm, &body);
    std::fs::remove_file(&path).unwrap();
    home.set_cluster_status("C-declared", "closed");
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "declared record"]);
    let before = std::fs::read(record_path(&home, "C-declared")).unwrap();
    let run = home.pm(&["reopen", &first, "--reason", "묶음 재작업"]);
    ok(&run);
    assert_eq!(ticket_cluster(&home, &first), Some(s("C-declared")));
    assert_eq!(std::fs::read(record_path(&home, "C-declared")).unwrap(), before);
    assert!(!record_path(&home, &format!("C-{first}")).exists());
    let head = home.git(&home.board_root, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(!head.contains("tickets/clusters/"), "{head}");
}

/// draft 멤버의 귀속은 승격 자리에서 일어나고 묶음 기록은 그대로다.
#[test]
fn draft_defers_attribution_until_promote() {
    let (home, _slot) = env("cl-draft");
    let stub = FILLED_TEMPLATE.replace("## 목표\n채웠다.", "## 목표\n무엇을 만들 / 바꿀 / 검증할지 1~3 문장.");
    std::fs::write(home.tickets().join("_template.md"), stub).unwrap();
    let tid = issue(&home, "미충전");
    let draft = home.find(&tid, "draft").expect("draft");
    let (fm, _) = load(&draft);
    common::dump(&draft, &fm, &format!("\n# {tid} — 미충전\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n"));
    let run = home.pm(&["cluster", "new", "draft-bound", "--tickets", &tid, "--task", TASK]);
    ok(&run);
    assert!(run.err.contains("draft 멤버 1건"), "{run:?}");
    let recorded = std::fs::read(record_path(&home, "C-draft-bound")).unwrap();
    ok(&home.pm(&["promote", &tid]));
    assert_eq!(ticket_cluster(&home, &tid), Some(s("C-draft-bound")));
    assert_eq!(std::fs::read(record_path(&home, "C-draft-bound")).unwrap(), recorded);
}

/// Python `test_fresh_adopter_e2e.py::test_new_promote_claim_complete_four_step_lifecycle` 의 앞 세 단계를 한 흐름으로 — 미충전 본문은
/// `draft` 로 가고 `open` 에는 없다, 승격은 `open` 으로 옮기고 초안을 남기지 않는다, claim 은 `claimed` 에 정확히 하나를 두고 `open`
/// 원본을 지운다. 그 멤버의 연결 없는 직접 complete 는 거절되고 티켓은 `claimed` 에 남는다(완료 진입은 묶음 종결 하나이고, 그 넷째
/// 단계는 `finish_close.rs::close_runs_every_step_and_leaves_no_hand_work` 가 본다).
#[test]
fn new_promote_claim_then_direct_complete_is_refused() {
    let (home, _slot) = env("cl-fourstep");
    let stub = FILLED_TEMPLATE.replace("## 목표\n채웠다.", "## 목표\n무엇을 만들 / 바꿀 / 검증할지 1~3 문장.");
    std::fs::write(home.tickets().join("_template.md"), stub).unwrap();
    let in_status = |tid: &str, status: &str| -> usize {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { return 0 };
        entries.filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(&format!("{tid}-"))).count()
    };
    let tid = issue(&home, "네 단계");
    assert_eq!((in_status(&tid, "draft"), in_status(&tid, "open")), (1, 0));
    let draft = home.find(&tid, "draft").unwrap();
    let (fm, _) = load(&draft);
    common::dump(&draft, &fm, &format!("\n# {tid} — 네 단계\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n"));
    ok(&home.pm(&["cluster", "new", "four-step", "--tickets", &tid, "--task", TASK]));
    ok(&home.pm(&["promote", &tid]));
    assert_eq!((in_status(&tid, "draft"), in_status(&tid, "open")), (0, 1));
    ok(&home.pm(&["claim", &tid, "--task", TASK]));
    assert_eq!((in_status(&tid, "open"), in_status(&tid, "claimed")), (0, 1));
    let claimed = home.find(&tid, "claimed").unwrap();
    std::fs::write(&claimed, std::fs::read_to_string(&claimed).unwrap().replace("- [ ] ", "- [x] ")).unwrap();
    let direct = home.pm(&["complete", &tid, "--tests-pass", "--allow-missing-log", "--allow-untested"]);
    assert_ne!(direct.code, 0, "{direct:?}");
    assert!(direct.err.contains("direct complete"), "{direct:?}");
    assert_eq!((in_status(&tid, "claimed"), in_status(&tid, "done")), (1, 0));
}

#[test]
fn cluster_show_renders_the_declared_values() {
    let (home, _slot) = env("cl-show");
    let tid = issue(&home, "조회 멤버");
    spike(&home, "x", "sealed");
    ok(&home.pm(&["cluster", "new", "view", "--tickets", &tid, "--spike", "raw/spikes/x.md", "--task", TASK]));
    let run = home.pm(&["cluster", "show", "view"]);
    ok(&run);
    assert_eq!(
        body_of(&run),
        format!(
            "-- C-view (open · 멤버 1) --\n  base_branch: main\n  branch: task/view\n  spike: raw/spikes/x.md\n  {tid}  open  조회 멤버\n"
        )
    );
}

#[test]
fn cluster_show_reports_a_missing_records() {
    let (home, _slot) = env("cl-show-missing");
    let run = home.pm(&["cluster", "show", "nope"]);
    code(&run, 2);
    assert_eq!(run.err, "cluster not found: C-nope\n");
}

#[test]
fn cluster_show_without_records_is_not_found() {
    let (home, _slot) = env("cl-show-none");
    let tid = issue(&home, "옛 티켓");
    std::fs::remove_file(record_path(&home, &format!("C-{tid}"))).unwrap();
    let run = home.pm(&["cluster", "show", &tid]);
    code(&run, 2);
    assert_eq!((body_of(&run), run.err.as_str()), ("", format!("cluster not found: C-{tid}\n").as_str()));
    let run = home.pm(&["cluster", "show", "T-9999"]);
    code(&run, 2);
    assert_eq!(run.err, "cluster not found: C-T-9999\n");
}

/// 멤버 티켓이 없으면 `(부재)` 줄이다.
#[test]
fn cluster_show_marks_absent_members() {
    let (home, _slot) = env("cl-show-absent");
    let tid = issue(&home, "부재 멤버");
    ok(&home.pm(&["cluster", "new", "gone", "--tickets", &tid, "--task", TASK]));
    std::fs::remove_file(ticket_path(&home, &tid)).unwrap();
    let run = home.pm(&["cluster", "show", "C-gone"]);
    ok(&run);
    assert!(run.out.ends_with(&format!("  {tid}  (부재)\n")), "{run:?}");
}

/// 1.x 가 적은 `budget` 은 읽지 않는다. 고쳐 쓸 때 모르는 칸을 그대로 두는 것은 `board_cmd_parity` 의 묶음 기록 줄이 본다.
#[test]
fn an_old_budget_is_not_read() {
    let (home, _slot) = env("cl-show-budget");
    let tid = issue(&home, "옛 예산");
    ok(&home.pm(&["cluster", "new", "budget", "--tickets", &tid, "--task", TASK]));
    let path = record_path(&home, "C-budget");
    let (mut fm, body) = load(&path);
    common::set(&mut fm, "budget", seq(&["architect"]));
    common::dump(&path, &fm, &body);
    let run = home.pm(&["cluster", "show", "budget"]);
    ok(&run);
    assert!(run.out.contains("C-budget (open · 멤버 1)") && !run.out.contains("architect"), "{run:?}");
}

#[test]
fn t0929_selected_tree_new_and_cluster_anchor() {
    let (home, first_slot, second_slot) = split_env("cl-t0929");
    home.git(&second_slot, &["checkout", "-qb", "task/selected-base"]);
    let before = ids(&home);
    ok(&home.pm(&["new", "선택 발행", "--task", TASK, "--touches", "none", "--repo", "code", "--slot", "2"]));
    let tid = ids(&home).into_iter().find(|id| !before.contains(id)).unwrap();
    ok(&home.pm(&["cluster", "new", "selected", "--tickets", &tid, "--task", TASK, "--repo", "code", "--slot", "2"]));
    let record = home.cluster("C-selected").unwrap();
    assert_eq!(record.get("base_branch"), Some(&s("task/selected-base")));
    assert_eq!(record.get("branch"), Some(&s("task/selected")));
    assert!(branch_exists(&home, &second_slot, "task/selected") && !branch_exists(&home, &first_slot, "task/selected"));
}

/// 묶음 브랜치가 이미 있으면 그 부모 기록이 기준 브랜치다(카드 경로와 task 브랜치 경로).
#[test]
fn cluster_new_base_branch_is_the_bundle_parent() {
    for (index, existing) in [false, true].into_iter().enumerate() {
        let (home, slot, _second) = split_env(&format!("cl-basis-{index}"));
        let tid = issue(&home, "기준 기록");
        if existing {
            home.git(&slot, &["branch", "task/basis", "main"]);
            home.git(&slot, &["config", "branch.task/basis.pm-parent", "main"]);
            let fork = home.git(&slot, &["rev-parse", "main"]);
            home.git(&slot, &["config", "branch.task/basis.pm-fork", fork.trim()]);
        }
        let run = home.pm(&["cluster", "new", "basis", "--tickets", &tid, "--task", TASK, "--repo", "code", "--slot", "1"]);
        ok(&run);
        let record = home.cluster("C-basis").unwrap();
        assert_eq!(record.get("branch"), Some(&s("task/basis")));
        assert_eq!(record.get("base_branch"), Some(&s("main")));
        assert_eq!(home.git(&slot, &["config", "--get", "branch.task/basis.pm-parent"]).trim(), "main");
        if existing {
            assert!(run.out.contains("  통합 브랜치 task/basis — 이미 있음 ("), "{run:?}");
        }
    }
}

#[test]
fn cluster_new_refuses_an_existing_bundle_branch_without_parent_record() {
    let (home, slot, _second) = split_env("cl-orphan");
    let tid = issue(&home, "부모 기록 없음");
    home.git(&slot, &["checkout", "-qb", "task/orphan"]);
    let before = ticket_bytes(&home);
    let run = home.pm(&["cluster", "new", "orphan", "--tickets", &tid, "--task", TASK, "--repo", "code", "--slot", "1"]);
    code(&run, 1);
    assert!(run.err.contains("branch.task/orphan.pm-parent"), "{run:?}");
    assert!(home.cluster("C-orphan").is_none());
    assert_eq!(ticket_bytes(&home), before);
}

/// 고른 트리를 정하지 못하면(모호, 분리 HEAD, readonly) 첫 쓰기 앞에서 멈춘다.
#[test]
fn t0929_selected_tree_failure_before_writes() {
    for failure in ["ambiguous", "detached", "readonly"] {
        let (home, _first, second) = split_env(&format!("cl-fail-{failure}"));
        let tid = issue(&home, "기존 발행");
        let mut args = vec!["cluster", "new", "refused", "--tickets", tid.as_str(), "--task", TASK, "--repo", "code", "--slot", "2"];
        match failure {
            "ambiguous" => args.truncate(7),
            "detached" => {
                home.git(&second, &["checkout", "-q", "--detach"]);
            }
            _ => home.write_leases(r#"{"leases": [{"slot": "work/code_1", "repo": "code", "session": "t1", "state": "leased", "role": "work"}, {"slot": "work/code_2", "repo": "code", "session": "t1", "state": "leased", "role": "readonly"}], "tasks": [{"name": "t1"}]}"#),
        }
        let before = ticket_bytes(&home);
        let run = home.pm(&args);
        code(&run, 1);
        assert!(run.err.starts_with("[중단] "), "{failure}: {run:?}");
        assert_eq!(ticket_bytes(&home), before, "{failure}");
        assert!(!branch_exists(&home, &second, "task/refused"), "{failure}");
    }
}

/// D1 — `git branch` 가 실패하면(같은 이름 아래 브랜치가 이미 있어 ref 를 만들 수 없음) 묶음 기록을 쓰기 전에 거절한다.
#[test]
fn new_stops_before_writes_when_the_branch_cannot_be_created() {
    let (home, slot) = env("cl-d1");
    let tid = issue(&home, "브랜치 실패");
    home.git(&slot, &["branch", "task/blocked/inner", "main"]);
    let before = ticket_bytes(&home);
    let run = home.pm(&["cluster", "new", "blocked", "--tickets", &tid, "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] 통합 브랜치 task/blocked 를 만들지 못했다(기점 main · "), "{run:?}");
    assert!(run.err.ends_with(". 아무것도 쓰지 않았다.\n"), "{run:?}");
    assert_eq!(ticket_bytes(&home), before);
    assert!(home.cluster("C-blocked").is_none());
}

/// 지목 트리가 분리 HEAD 면 기준 브랜치를 정하지 못해 첫 쓰기 앞에서 멈춘다.
#[test]
fn new_stops_on_a_detached_tree() {
    let (home, slot) = env("cl-detached");
    let tid = issue(&home, "분리 HEAD");
    home.git(&slot, &["checkout", "-q", "--detach"]);
    let run = home.pm(&["cluster", "new", "detached", "--tickets", &tid, "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] "), "{run:?}");
    assert!(home.cluster("C-detached").is_none());
}

/// 부모 기록이 반쪽(이름만 있고 기점 없음)이면 엔진 오류다.
#[test]
fn new_with_half_parent_record_is_an_engine_error() {
    let (home, slot) = env("cl-half-parent");
    let tid = issue(&home, "반쪽 부모");
    home.git(&slot, &["branch", "task/half", "main"]);
    home.git(&slot, &["config", "branch.task/half.pm-parent", "main"]);
    let run = home.pm(&["cluster", "new", "half", "--tickets", &tid, "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(home.cluster("C-half").is_none());
}

// ── 인자 표면(Python `test_round_budget.py`) ────────────────────────────

#[test]
fn cluster_replan_is_not_a_parser_surface() {
    let (home, _slot) = env("cl-replan");
    code(&home.pm(&["cluster", "replan", "x"]), 2);
}

#[test]
fn cluster_help_exposes_only_new_and_show() {
    let (home, _slot) = env("cl-help");
    let run = home.pm(&["cluster", "--help"]);
    ok(&run);
    assert!(run.out.contains("new") && run.out.contains("show") && !run.out.contains("replan"), "{run:?}");
}

/// `board lint --blocking` 표준 출력 가운데 묶음 종류 줄(`[cluster-…]`).
fn cluster_lint_lines(run: &Run) -> Vec<String> {
    run.out.lines().filter(|line| line.trim_start().trim_start_matches('✗').trim_start().starts_with("[cluster-")).map(str::to_string).collect()
}

/// Python `test_lint_reports_member_and_duplicate_as_advisory` — 묶음 기록이 board 에 없는 티켓을 가리키면 멤버 부재, 다른 묶음
/// 기록이 같은 티켓을 담으면 중복 귀속. 두 종류 다 권고라 `--blocking` 에서 차단 표시(`✗`)가 붙지 않는다.
#[test]
fn lint_reports_member_and_duplicate_as_advisory() {
    let (home, _slot) = env("cl-lint-advisory");
    let first = issue(&home, "관측 멤버");
    ok(&home.pm(&["cluster", "new", "obs", "--tickets", &first, "--task", TASK]));
    let path = record_path(&home, "C-obs");
    let (mut fm, body) = load(&path);
    common::set(&mut fm, "tickets", seq(&[&first, "T-9998"]));
    common::dump(&path, &fm, &body);
    let (mut shadow, shadow_body) = load(&path);
    common::set(&mut shadow, "id", s("C-shadow"));
    common::set(&mut shadow, "tickets", seq(&[&first]));
    common::set(&mut shadow, "branch", s("task/shadow"));
    common::dump(&record_path(&home, "C-shadow"), &shadow, &shadow_body);
    let run = home.pm(&["lint", "--blocking"]);
    let lines = cluster_lint_lines(&run);
    let kinds: std::collections::BTreeSet<&str> =
        lines.iter().map(|line| line.trim_start().trim_start_matches('[').split(']').next().unwrap()).collect();
    assert_eq!(kinds, [pm_core::ticket_lint::KIND_CLUSTER_DUPLICATE, pm_core::ticket_lint::KIND_CLUSTER_MEMBER].into_iter().collect(), "{run:?}");
    for kind in &kinds {
        assert!(pm_core::lint_report::is_advisory(kind), "{kind}");
    }
    assert!(lines.iter().all(|line| line.starts_with("    [")), "권고 줄은 차단 표시 없이 들여 쓴다: {lines:?}");
    assert!(lines.contains(&format!("    [cluster-duplicate] {first}: 중복 귀속: C-obs, C-shadow — 티켓은 한 묶음에만 속한다")), "{lines:?}");
    assert!(lines.iter().any(|line| line.starts_with("    [cluster-member-missing] C-obs: 멤버 티켓 부재: T-9998")), "{lines:?}");
}

/// Python `test_lint_clusters_reads_only_the_records` — lint 는 묶음 기록 파일만 읽는다. 코드 트리에서 통합 브랜치를 지워도
/// 멤버 부재만 나오고 통합 브랜치를 말하는 줄은 없다.
#[test]
fn lint_clusters_reads_only_the_records() {
    let (home, first_slot, _second) = split_env("cl-lint-records");
    let first = issue(&home, "기록만 읽는다");
    ok(&home.pm(&["cluster", "new", "record", "--tickets", &first, "--task", TASK, "--repo", "code", "--slot", "1"]));
    assert!(branch_exists(&home, &first_slot, "task/record"));
    home.git(&first_slot, &["checkout", "-q", "main"]);
    home.git(&first_slot, &["branch", "-D", "task/record"]);
    let path = record_path(&home, "C-record");
    let (mut fm, body) = load(&path);
    common::set(&mut fm, "tickets", seq(&[&first, "T-9998"]));
    common::dump(&path, &fm, &body);
    let run = home.pm(&["lint", "--blocking"]);
    let lines = cluster_lint_lines(&run);
    assert_eq!(lines.len(), 1, "{run:?}");
    assert!(lines[0].starts_with("    [cluster-member-missing] C-record: 멤버 티켓 부재: T-9998"), "{lines:?}");
    assert!(!run.out.contains("통합 브랜치") && !run.err.contains("통합 브랜치"), "{run:?}");
}

/// 혼자 든 묶음에서도 일하는 중인 티켓은 데려가지 않는다. 그 세션의 제출이 막힌다.
#[test]
fn cluster_new_leaves_a_working_member_of_a_named_cluster() {
    use crate::session_support::{CLUSTER, TASK};
    let lab = crate::board_edit::lab("cl-working");
    lab.pm(None, &["board", "unclaim", "T-0002", "--task", TASK]).ok();
    lab.pm(None, &["board", "edit", "T-0002", "--cluster", "none"]).ok();
    lab.assigned("developer", "T-0001");
    let before = (crate::board_edit::state(&lab), crate::board_edit::ticket(&lab, "T-0001"));
    let run = lab.pm(None, &["board", "cluster", "new", "both", "--tickets", "T-0001,T-0003", "--task", TASK]).run.unwrap();
    assert!(run.code == 1 && run.err.contains(&format!("T-0001 는 묶음 {CLUSTER} 의 멤버다. ")) && run.err.contains("developer 가 일하는 중이다"), "{run:?}");
    assert_eq!((crate::board_edit::state(&lab), crate::board_edit::ticket(&lab, "T-0001")), before);
}
