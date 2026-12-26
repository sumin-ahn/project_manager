//! 틀린 저장소 가드와 읽기 대상 저장소 줄 시험 — Python `test_board_worktree_wrong_repo_guard.py`(30),
//! `test_board_portability.py`(4), `test_board_root_external_tools.py`(4)를 옮겼다.
//!
//! Python 은 `board.py` 의 `REPO` 를 픽스처 트리로 바꿔 `main` 을 부른다. 여기서는 실제 실행 파일을 `--home <트리>` 로 돌린다.
//! 분류 표 시험은 Python 의 모든 하위 명령 대신 이 실행 파일에 등록된 하위 명령(clap 정의)을 분류 표와 맞댄다(뒤 티켓이 하위 명령을
//! 더하면 같은 시험이 그 명령까지 본다). 판정 함수(`pm_home_worktree_wrong_repo`)의 시험은 그 함수를 직접 부른다.

use crate::common;

use common::{git, pm_in, s, Run, Tmp};
use pm_core::board_command_rules::{board_mutation_subcommand, read_pm_inputs, MUTATION_SUBCOMMANDS, READ_SUBCOMMANDS, SIDECAR_SUBCOMMANDS};
use pm_infra::paths::{display, home_at, pm_home_worktree_wrong_repo, resolve_read_board, PathError};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn make_real_board(pm_dir: &Path, split: bool) -> PathBuf {
    let base = if split { pm_dir.join("board/tickets") } else { pm_dir.join("wiki/tickets") };
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(base.join(status)).unwrap();
    }
    std::fs::write(base.join("done/T-0100-x.md"), "---\nid: T-0100\n---\n# x\n").unwrap();
    base
}

fn make_area_registry(pm_dir: &Path, split: bool) {
    let registry = if split { pm_dir.join("board/areas.md") } else { pm_dir.join("areas.md") };
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    std::fs::write(registry, "# Area Registry\n").unwrap();
    std::fs::write(pm_dir.parent().unwrap().join(".gitattributes"), ".project_manager/areas.md merge=union\n").unwrap();
}

fn make_scaffold_board(pm_dir: &Path) {
    let base = pm_dir.join("wiki/tickets");
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(base.join(status)).unwrap();
        std::fs::write(base.join(status).join(".gitkeep"), "").unwrap();
    }
    std::fs::write(base.join("README.md"), "scaffold\n").unwrap();
}

fn register_slot(pm_home: &Path, worktree: &Path, slot: Option<&str>) {
    let record = pm_home.join(".project_manager/.local/worktree-leases.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let slot = slot.map(str::to_string).unwrap_or_else(|| worktree.strip_prefix(pm_home).unwrap().to_string_lossy().replace('\\', "/"));
    std::fs::write(record, format!("{{\"leases\": [{{\"slot\": \"{slot}\", \"repo\": \"product\", \"session\": \"dev\", \"started\": \"\", \"state\": \"leased\"}}]}}\n")).unwrap();
}

fn seed_repo(tmp: &Tmp, dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(tmp, dir, &["init", "-q"]);
    git(tmp, dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(dir.join("seed.txt"), "seed\n").unwrap();
    git(tmp, dir, &["add", "-A"]);
    git(tmp, dir, &["commit", "-qm", "seed"]);
}

/// `_make_pm_home_with_worktree` — PM 홈(실 board·등록부·자기 git) + `.repos/product.git` 의 연결 작업 폴더 `work/product_1`(빈 scaffold).
fn pm_home_with_worktree(tmp: &Tmp, register: bool) -> (PathBuf, PathBuf) {
    let pm_home = tmp.0.join("project_manager");
    std::fs::create_dir_all(pm_home.join(".project_manager")).unwrap();
    common::write_engine_pin(&pm_home);
    make_real_board(&pm_home.join(".project_manager"), true);
    make_area_registry(&pm_home.join(".project_manager"), true);
    git(tmp, &pm_home, &["init", "-q"]);
    git(tmp, &pm_home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let seed = tmp.0.join("product-seed");
    seed_repo(tmp, &seed);
    let src = pm_home.join(".repos/product.git");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    git(tmp, &tmp.0, &["clone", "-q", "--bare", seed.to_str().unwrap(), src.to_str().unwrap()]);
    let worktree = pm_home.join("work").join("product_1");
    git(tmp, &src, &["worktree", "add", "-q", worktree.to_str().unwrap()]);
    make_scaffold_board(&worktree.join(".project_manager"));
    if register {
        register_slot(&pm_home, &worktree, None);
    }
    (pm_home, worktree)
}

fn fixture() -> (Tmp, PathBuf, PathBuf) {
    let tmp = Tmp::new("guard");
    let (pm_home, worktree) = pm_home_with_worktree(&tmp, true);
    (tmp, pm_home, worktree)
}

fn run_at(tmp: &Tmp, root: &Path, args: &[&str]) -> Run {
    pm_in(tmp, root, root, args, &[])
}

fn first_line(run: &Run) -> &str {
    run.out.lines().next().unwrap_or("")
}

fn worktree_anchor(worktree: &Path, pm_home: &Path, subcommand: &str) -> String {
    format!(
        "대상 저장소: {} (worktree) → PM 입력 대상 저장소: {} (PM 홈 대체 입력: {})",
        display(worktree),
        display(pm_home),
        read_pm_inputs(subcommand).unwrap()
    )
}

/// 끝난 티켓의 글은 `.project_manager` 가 있는 작업 폴더에서 불러도 PM 홈의 티켓에서 모은다.
#[test]
fn log_material_reads_the_pm_home_from_a_worktree() {
    let (tmp, pm_home, worktree) = fixture();
    let board = pm_home.join(".project_manager/board/tickets/done");
    std::fs::write(board.join("T-0100-x.md"), "---\nid: T-0100\ntitle: 끝난 일\nstatus: done\ncompleted_at: 2099-01-01T00:00:00+00:00\n---\n# x\n\n## 목표\n\n한 일\n\n## 결정\n\n정한 것\n\n## 완료 조건 (Definition of Done)\n\n- [x] 끝\n").unwrap();
    std::fs::write(pm_home.join(".project_manager/local.conf"), format!("upstream.path={}\n", display(&worktree))).unwrap();
    let output = common::pm_command(&tmp.0).arg("--home").arg(&worktree).args(["log", "material", "--since", "HEAD"]).current_dir(&worktree).output().unwrap();
    let (out, err) = (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap());
    assert!(output.status.success() && out.starts_with("## T-0100 — 끝난 일\n"), "{out}{err}");
}

/// 이 실행 파일의 `board` 아래 하위 명령 이름.
fn registered_subcommands() -> BTreeSet<String> {
    let command = pm_cli::cli::command();
    let board = command.get_subcommands().find(|sub| sub.get_name() == "board").expect("board 하위 명령");
    // 묶음 명령(`idea`·`prefix`)은 잎 이름 `<묶음> <잎>` 으로 편다(Python 분류 키와 같은 꼴).
    let mut names = BTreeSet::new();
    for sub in board.get_subcommands() {
        let leaves: Vec<String> = sub.get_subcommands().map(|leaf| format!("{} {}", sub.get_name(), leaf.get_name())).collect();
        if leaves.is_empty() {
            names.insert(sub.get_name().to_string());
        } else {
            names.extend(leaves);
        }
    }
    names
}

fn read_argv(subcommand: &str) -> Vec<&str> {
    let mut argv: Vec<&str> = subcommand.split(' ').collect();
    if ["show", "tier-signals"].contains(&subcommand) {
        argv.push("T-0100");
    }
    if subcommand == "cluster show" {
        argv.push("cluster");
    }
    argv
}

/// 이 실행 파일에 등록된 쓰는 명령의 최소 인자(Python `_MUTATION_ARGVS` 가운데 등록된 몫).
const MUTATION_ARGVS: [&[&str]; 25] = [
    &["new", "stray 유발"],
    &["promote", "T-0100"],
    &["claim", "T-0100"],
    &["complete", "T-0100"],
    &["discard", "T-0100", "merged", "--reason", "T-0101 로 병합"],
    &["reopen", "T-0100", "--reason", "오처리 복구"],
    &["block", "T-0100", "--reason", "r"],
    &["unclaim", "T-0100"],
    &["unblock", "T-0100"],
    &["tier", "T-0100", "hard"],
    &["promote-scope", "somedoc.md", "--to", "shared"],
    &["reid", "T-0100=T-0101"],
    &["idea", "new", "아이디어", "글"],
    &["idea", "promote", "0001"],
    &["idea", "kill", "0001"],
    &["prefix", "rename", "AAA", "BBB"],
    &["prefix", "strip", "AAA"],
    &["prefix", "merge", "AAA", "--into", "BBB"],
    &["prefix", "delete", "AAA"],
    &["refresh"],
    &["init"],
    &["section-add", "T-0100", "--role", "developer"],
    &["cluster", "new", "sample", "--tickets", "T-0100"],
    &["verified-at-repin", "--repo", "self", "--dry-run"],
    &["review", "resolve", "--cluster", "C-sample", "--task", "main"],
];

fn stray_tickets(worktree: &Path) -> Vec<PathBuf> {
    let open = worktree.join(".project_manager/wiki/tickets/open");
    std::fs::read_dir(open)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("T-"))
        .collect()
}

#[test]
fn every_read_subcommand_surfaces_real_worktree_anchor() {
    let (tmp, pm_home, worktree) = fixture();
    let reads: Vec<String> = registered_subcommands().into_iter().filter(|name| READ_SUBCOMMANDS.contains(&name.as_str()) && !is_pasted(name)).collect();
    assert_eq!(reads, ["cluster show", "idea list", "lint", "list", "prefix list", "show", "tier-signals"]);
    for subcommand in &reads {
        let run = run_at(&tmp, &worktree, &read_argv(subcommand));
        assert_eq!(first_line(&run), worktree_anchor(&worktree, &pm_home, subcommand), "{subcommand}: {run:?}");
    }
}

/// 낸 글을 티켓에 붙이는 읽기 명령. 대상 저장소 줄을 적지 않는다.
fn is_pasted(name: &str) -> bool {
    READ_SUBCOMMANDS.contains(&name) && name.starts_with("review ")
}

/// 작업 폴더에서 불러도 PM 홈의 티켓을 읽고, 붙일 글에 다른 줄을 섞지 않는다.
#[test]
fn review_forms_read_the_pm_home_without_an_anchor() {
    let (tmp, pm_home, worktree) = fixture();
    let spec = pm_home.join(".project_manager/board/tickets/open/T-0101-x.md");
    std::fs::write(spec, "---\nid: T-0101\nstatus: open\n---\n# x\n").unwrap();
    for name in registered_subcommands().iter().filter(|name| is_pasted(name)) {
        let argv: Vec<&str> = name.split(' ').chain(["--ticket", "T-0101"]).collect();
        let (here, there) = (run_at(&tmp, &worktree, &argv), run_at(&tmp, &pm_home, &argv));
        assert_eq!((here.code, &here.out, &here.err), (there.code, &there.out, &there.err), "{name}");
        assert!(!here.out.contains("대상 저장소") && !here.err.contains("ticket not found"), "{name}: {here:?}");
    }
}

#[test]
fn show_from_boardless_worktree_reads_single_record_owner() {
    let (tmp, pm_home, worktree) = fixture();
    assert!(!worktree.join(".project_manager/wiki/tickets/done/T-0100-x.md").exists());
    assert!(pm_home.join(".project_manager/board/tickets/done/T-0100-x.md").is_file());
    let run = run_at(&tmp, &worktree, &["show", "T-0100"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), worktree_anchor(&worktree, &pm_home, "show"));
    assert!(run.out.contains("-- T-0100 (done/) --"));
    assert!(!format!("{}{}", run.out, run.err).contains("ticket not found"));
}

#[test]
fn read_dispatch_redirects_all_pm_owned_inputs_only_during_call() {
    // Python 은 읽기 호출 안에서 홈의 입력 경로 전부가 PM 홈을 따르고 호출 뒤 원래대로인지 본다. Rust 판의 읽기 입력 대체는 해소 함수
    // 하나(`resolve_read_board`)가 내는 board 뿌리와 PM 홈이고, 대상 홈 값은 바꾸지 않는다. 그 해소 값과, 실제 읽기가 PM 홈 board 를
    // 읽고 작업 폴더에 아무것도 쓰지 않는지 본다.
    let (tmp, pm_home, worktree) = fixture();
    let home = home_at(&worktree, None, None).unwrap();
    let (board_root, owner) = resolve_read_board(&home).map_err(|error| format!("{error:?}")).unwrap();
    assert_eq!(board_root, pm_home.join(".project_manager/board"));
    assert_eq!(owner.as_deref(), Some(pm_home.as_path()));
    assert_eq!(home.board_root, worktree.join(".project_manager/wiki"), "해소가 대상 홈 값을 바꿨다");
    let before = tree_names(&worktree.join(".project_manager"));
    let run = run_at(&tmp, &worktree, &["list", "--all", "--status", "all"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("T-0100"), "{}", run.out);
    assert_eq!(tree_names(&worktree.join(".project_manager")), before, "읽기가 작업 폴더에 썼다");
}

/// 작업 폴더에서 돌린 `lint` 는 PM 홈 board·wiki 를 읽어 PM 홈의 `lint` 와 첫 줄(대상 저장소 줄) 밖 출력·종료 코드가 같고, 작업
/// 폴더에 없는 ADR 을 PM 홈 wiki 에서 찾는다(Python `test_worktree_lint_output_equals_pm_home_and_resolves_pm_wiki_targets`).
#[test]
fn worktree_lint_output_equals_pm_home_and_resolves_pm_wiki_targets() {
    let (tmp, pm_home, worktree) = fixture();
    let decisions = pm_home.join(".project_manager/wiki/decisions");
    std::fs::create_dir_all(&decisions).unwrap();
    std::fs::write(decisions.join("0001-a.md"), "---\nauthor: me/main\n---\n# a\n").unwrap();
    std::fs::write(pm_home.join(".project_manager/board/tickets/done/T-0100-x.md"), "---\nid: T-0100\n---\n# x\n\n[[ADR-0001]] 참조\n").unwrap();
    assert!(!worktree.join(".project_manager/wiki/decisions").exists());
    let home_run = run_at(&tmp, &pm_home, &["lint"]);
    let worktree_run = run_at(&tmp, &worktree, &["lint"]);
    let rest = |run: &Run| run.out.lines().skip(1).map(str::to_string).collect::<Vec<_>>();
    assert_eq!((worktree_run.code, rest(&worktree_run), worktree_run.err.as_str()), (home_run.code, rest(&home_run), home_run.err.as_str()));
    assert_eq!(first_line(&worktree_run), worktree_anchor(&worktree, &pm_home, "lint"));
    assert!(!worktree_run.out.contains("ADR-0001"), "{worktree_run:?}");
}

fn tree_names(dir: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            names.insert(path.strip_prefix(dir).unwrap().to_string_lossy().into_owned());
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
    names
}

/// `_make_unresolvable_worktree` — 공용 저장소가 `<X>/.repos/<repo>.git` 도 `<X>/.git` 도 아닌 연결 작업 폴더.
fn unresolvable_worktree(tmp: &Tmp) -> PathBuf {
    let seed = tmp.0.join("vendor-seed");
    seed_repo(tmp, &seed);
    let bare = tmp.0.join("vendor/app.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    git(tmp, &tmp.0, &["clone", "-q", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
    let target = tmp.0.join("vendor-worktree");
    git(tmp, &bare, &["worktree", "add", "-q", target.to_str().unwrap()]);
    make_scaffold_board(&target.join(".project_manager"));
    target
}

#[test]
fn unresolvable_anchor_read_line_does_not_assert_worktree_role() {
    let tmp = Tmp::new("guard");
    let target = unresolvable_worktree(&tmp);
    let run = run_at(&tmp, &target, &["show", "T-0100"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(!run.out.contains("(worktree)"));
    assert!(run.err.contains("[중단] 소유 PM 홈을 확정할 수 없습니다") && run.err.contains("PM 홈을 찾지 못했습니다"), "{}", run.err);
    assert!(!format!("{}{}", run.out, run.err).contains("ticket not found"));
}

#[test]
fn unresolvable_anchor_mutation_stops_with_guidance_not_traceback() {
    let tmp = Tmp::new("guard");
    let target = unresolvable_worktree(&tmp);
    let run = run_at(&tmp, &target, &["claim", "T-0100"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[중단] 소유 PM 홈을 확정할 수 없습니다") && run.err.contains("PM 홈을 찾지 못했습니다"), "{}", run.err);
    assert!(!run.err.contains("Traceback") && !run.err.contains("[엔진 오류]"));
    assert!(stray_tickets(&target).is_empty());
}

#[test]
fn boardless_worktree_owner_comes_from_its_own_git_declaration() {
    let tmp = Tmp::new("guard");
    let path_home = tmp.0.join("path-home");
    let git_home = tmp.0.join("git-home");
    for home in [&path_home, &git_home] {
        make_real_board(&home.join(".project_manager"), true);
        common::write_engine_pin(home);
    }
    let seed = tmp.0.join("product-seed");
    seed_repo(&tmp, &seed);
    let src = git_home.join(".repos/product.git");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    git(&tmp, &tmp.0, &["clone", "-q", "--bare", seed.to_str().unwrap(), src.to_str().unwrap()]);
    let worktree = path_home.join("work").join("product_1");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git(&tmp, &src, &["worktree", "add", "-q", worktree.to_str().unwrap()]);
    make_scaffold_board(&worktree.join(".project_manager"));
    register_slot(&path_home, &worktree, None);
    // git 홈도 같은 슬롯 이름을 자기 기록에 둔다. Python 은 그 자리에 대상 폴더로 가는 심볼릭 링크를 둔다(Unix 만 만든다 — 링크가
    // 없어도 두 홈이 같은 슬롯을 주장하는 기록은 그대로다).
    #[cfg(unix)]
    {
        let alias = git_home.join("work").join("product_1");
        std::fs::create_dir_all(alias.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&worktree, &alias).unwrap();
        assert_eq!(alias.canonicalize().unwrap(), worktree.canonicalize().unwrap());
    }
    register_slot(&git_home, &worktree, Some("work/product_1"));
    let run = run_at(&tmp, &worktree, &["show", "T-0100"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), worktree_anchor(&worktree, &git_home, "show"));
    assert!(!run.out.contains(&format!("PM 입력 대상 저장소: {}", display(&path_home))));
}

#[test]
fn read_anchor_labels_only_registered_home_as_pm_home() {
    let (tmp, pm_home, _) = fixture();
    let run = run_at(&tmp, &pm_home, &["list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), format!("대상 저장소: {} (PM 홈)", display(&pm_home)));
    // Rust 실행 파일의 홈은 `.project_manager` 가 있는 폴더여야 한다(T-1096 홈 찾기). 등록부 없는 `.project_manager` 를 가진 일반 clone 이
    // Python 픽스처(엔진 사본을 품은 일반 clone)와 같은 자리다.
    let plain = tmp.0.join("plain-clone");
    std::fs::create_dir_all(plain.join(".project_manager")).unwrap();
    common::write_engine_pin(&plain);
    git(&tmp, &plain, &["init", "-q"]);
    git(&tmp, &plain, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let run = run_at(&tmp, &plain, &["list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), format!("대상 저장소: {} (역할 미상)", display(&plain)));
}

#[test]
fn read_anchor_labels_a_fresh_home_without_tickets_as_pm_home() {
    let tmp = Tmp::new("guard");
    let fresh = tmp.0.join("fresh-home");
    make_scaffold_board(&fresh.join(".project_manager"));
    common::write_engine_pin(&fresh);
    make_area_registry(&fresh.join(".project_manager"), false);
    git(&tmp, &fresh, &["init", "-q"]);
    git(&tmp, &fresh, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let run = run_at(&tmp, &fresh, &["list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), format!("대상 저장소: {} (PM 홈)", display(&fresh)));
}

#[test]
fn read_from_slot_that_carries_committed_tickets_reads_the_owning_home() {
    let (tmp, pm_home, worktree) = fixture();
    make_real_board(&worktree.join(".project_manager"), false);
    make_area_registry(&worktree.join(".project_manager"), false);
    let run = run_at(&tmp, &worktree, &["list"]);
    assert_eq!(run.code, 0, "{run:?}");
    let expected = format!("대상 저장소: {} (worktree) → PM 입력 대상 저장소: {}", display(&worktree), display(&pm_home.canonicalize().map(common::plain_path).unwrap()));
    assert!(first_line(&run).starts_with(&expected), "{}", first_line(&run));
}

#[test]
fn mutation_dispatch_never_prints_read_anchor() {
    // Python 은 파서와 가드를 대역으로 바꿔 쓰는 명령 전수가 읽기 표시를 타지 않는지 본다. 여기서는 PM 홈(가드가 통과시키는 자리)에서
    // 등록된 쓰는 명령 전부를 돌려 표준 출력에 대상 저장소 줄이 없는지 본다.
    let (tmp, pm_home, _) = fixture();
    for argv in MUTATION_ARGVS {
        let run = run_at(&tmp, &pm_home, argv);
        assert!(!run.out.contains("대상 저장소:"), "{argv:?}: {}", run.out);
        assert!(!run.err.contains("worktree(코드 전용)"), "{argv:?}: {}", run.err);
    }
}

#[test]
fn detector_flags_registered_two_git_slot() {
    let (_tmp, pm_home, worktree) = fixture();
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&worktree, None, None).unwrap()).unwrap(), Some(pm_home.canonicalize().map(common::plain_path).unwrap()));
}

#[test]
fn detector_none_when_anchor_is_plain_checkout() {
    let tmp = Tmp::new("guard");
    let plain = tmp.0.join("plain-clone");
    std::fs::create_dir_all(&plain).unwrap();
    git(&tmp, &plain, &["init", "-q"]);
    git(&tmp, &plain, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    make_scaffold_board(&plain.join(".project_manager"));
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&plain, None, None).unwrap()).unwrap(), None);
}

#[test]
fn detector_flags_registered_slot_that_carries_committed_tickets() {
    let (_tmp, pm_home, worktree) = fixture();
    make_real_board(&worktree.join(".project_manager"), false);
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&worktree, None, None).unwrap()).unwrap(), Some(pm_home.canonicalize().map(common::plain_path).unwrap()));
}

#[test]
fn detector_none_for_markerless_tree_inside_a_pm_home() {
    let (_tmp, pm_home, worktree) = fixture();
    let nested = worktree.join(".project_manager/.local/tmp/anchor");
    make_scaffold_board(&nested.join(".project_manager"));
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&nested, None, None).unwrap()).unwrap(), None);
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&pm_home.join("vendor-tree"), None, None).unwrap()).unwrap(), None);
}

#[test]
fn detector_fails_loud_when_owning_pm_home_is_unresolvable() {
    let tmp = Tmp::new("guard");
    let source = tmp.0.join("foreign-source");
    seed_repo(&tmp, &source);
    let stray = tmp.0.join("unrelated_pm/vendor/someproj");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    make_real_board(&tmp.0.join("unrelated_pm/.project_manager"), true);
    git(&tmp, &source, &["worktree", "add", "-q", stray.to_str().unwrap()]);
    make_scaffold_board(&stray.join(".project_manager"));
    match pm_home_worktree_wrong_repo(&home_at(&stray, None, None).unwrap()) {
        Err(PathError::PmHome(error)) => assert!(error.0.contains("PM 홈을 찾지 못했습니다"), "{}", error.0),
        other => panic!("PmHomeResolutionError 가 아니다: {other:?}"),
    }
}

#[test]
fn detector_flags_single_git_slot() {
    let tmp = Tmp::new("guard");
    let pm_home = tmp.0.join("single-git-home");
    seed_repo(&tmp, &pm_home);
    make_real_board(&pm_home.join(".project_manager"), true);
    let slot = pm_home.join("work").join("product_1");
    std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
    git(&tmp, &pm_home, &["worktree", "add", "-q", slot.to_str().unwrap()]);
    make_scaffold_board(&slot.join(".project_manager"));
    register_slot(&pm_home, &slot, None);
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&slot, None, None).unwrap()).unwrap(), Some(pm_home.canonicalize().map(common::plain_path).unwrap()));
}

#[test]
fn mutation_argv_list_covers_all_mutations() {
    let covered: BTreeSet<String> = MUTATION_ARGVS
        .iter()
        .map(|argv| {
            let full: Vec<std::ffi::OsString> = ["pm", "board"].iter().chain(argv.iter()).map(|part| part.into()).collect();
            match pm_cli::cli::parse(full).unwrap().command {
                pm_cli::cli::PmCommand::Board(command) => command.name().to_string(),
                _ => panic!("board 명령이 아니다"),
            }
        })
        .collect();
    let registered_mutations: BTreeSet<String> = registered_subcommands().into_iter().filter(|name| MUTATION_SUBCOMMANDS.contains(&name.as_str())).collect();
    assert_eq!(covered, registered_mutations);
}

#[test]
fn mutation_dispatch_fails_loud_from_worktree() {
    let (tmp, pm_home, worktree) = fixture();
    for argv in MUTATION_ARGVS {
        let run = run_at(&tmp, &worktree, argv);
        assert_eq!(run.code, 1, "{argv:?}: {run:?}");
        assert!(run.err.contains("worktree") && run.err.contains(&display(&pm_home)), "{argv:?}: {}", run.err);
        assert!(stray_tickets(&worktree).is_empty(), "{argv:?}");
        assert!(!worktree.join(".project_manager/wiki/ideas").exists());
    }
}

#[test]
fn new_from_worktree_creates_no_stray_ticket() {
    // 작업 폴더에서 부른 `new` 는 가드가 거절하고(1) 티켓·대시보드가 생기지 않는다.
    let (tmp, _pm_home, worktree) = fixture();
    let run = run_at(&tmp, &worktree, &["new", "stray 유발"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(stray_tickets(&worktree).is_empty());
    assert!(!worktree.join(".project_manager/wiki/board.md").exists());
}

#[test]
fn lint_falsealarm_root_detected_but_read_paths_ungated() {
    let (tmp, pm_home, worktree) = fixture();
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&worktree, None, None).unwrap()).unwrap(), Some(pm_home));
    for name in ["lint", "list", "show"] {
        assert!(READ_SUBCOMMANDS.contains(&name) && !MUTATION_SUBCOMMANDS.contains(&name));
    }
    let run = run_at(&tmp, &worktree, &["list"]);
    assert!(!format!("{}{}", run.out, run.err).contains("worktree(코드 전용) 트리에서 실행"));
    assert_eq!(run.code, 0);
}

#[test]
fn every_subcommand_is_classified() {
    // 이 실행 파일의 등록 하위 명령은 모두 분류돼 있다. 분류 표의 나머지(뒤 티켓 몫)는 그 티켓이 등록할 때 같은 시험이 본다.
    let registered = registered_subcommands();
    assert_eq!(registered.len(), 37, "{registered:?}");
    for name in &registered {
        let classified = MUTATION_SUBCOMMANDS.contains(&name.as_str()) || READ_SUBCOMMANDS.contains(&name.as_str()) || SIDECAR_SUBCOMMANDS.contains(&name.as_str());
        assert!(classified, "미분류 하위 명령 {name}");
    }
}

#[test]
fn read_input_inventory_covers_every_read_leaf() {
    for name in READ_SUBCOMMANDS {
        assert!(read_pm_inputs(name).is_some_and(|inputs| !inputs.is_empty()), "{name}");
    }
}

#[test]
fn classification_sets_disjoint() {
    let (m, r, sc): (BTreeSet<&str>, BTreeSet<&str>, BTreeSet<&str>) =
        (MUTATION_SUBCOMMANDS.iter().copied().collect(), READ_SUBCOMMANDS.iter().copied().collect(), SIDECAR_SUBCOMMANDS.iter().copied().collect());
    assert!(m.is_disjoint(&r) && m.is_disjoint(&sc) && r.is_disjoint(&sc));
}

#[test]
fn dispatch_check_decision_matches_classification() {
    let fires = |argv: &[&str]| MUTATION_SUBCOMMANDS.contains(&board_mutation_subcommand(argv).as_str());
    for argv in [
        &["new", "t"][..], &["claim", "T-0100"], &["refresh"], &["init"],
        &["promote-scope", "f.md", "--to", "shared"], &["reid", "T-0100=T-0101"], &["idea", "new", "t", "글"], &["prefix", "rename", "AAA", "BBB"],
    ] {
        assert!(fires(argv), "{argv:?}");
    }
    // Python `_resolved_subcommand` 는 `regression` 으로 풀어 분류 밖임을 본다. Rust 의 분류 함수는 쓰는 명령이 아니면 빈 글이다.
    assert_eq!(board_mutation_subcommand(&["regression", "run"]), "");
    assert!(SIDECAR_SUBCOMMANDS.contains(&"regression"));
    for argv in [&["list"][..], &["show", "T-0100"], &["lint"], &["regression", "check"], &["live-test", "check"], &["idea", "list"], &["prefix", "list"]] {
        assert!(!fires(argv), "{argv:?}");
    }
}

#[test]
fn read_board_resolution_opens_only_read_dispatch() {
    // 작업 폴더에서 등록된 하위 명령 전부(기록 명령 `regression`·`live-test` 는 분류 밖이라 뺀다)를 돌려, PM 홈 board 로의 읽기 대체가 읽기 명령에서만 열리고(첫 줄 표시) 쓰는 명령에서는
    // 열리지 않는지(가드 거절, 표시 없음) 본다.
    let (tmp, pm_home, worktree) = fixture();
    for name in registered_subcommands().into_iter().filter(|name| !SIDECAR_SUBCOMMANDS.contains(&name.as_str()) && !is_pasted(name)) {
        let argv: Vec<&str> = if READ_SUBCOMMANDS.contains(&name.as_str()) {
            read_argv(&name)
        } else {
            MUTATION_ARGVS.iter().find(|argv| name.split(' ').eq(argv.iter().copied().take(name.split(' ').count()))).unwrap().to_vec()
        };
        let run = run_at(&tmp, &worktree, &argv);
        let opened = run.out.contains(&format!("PM 입력 대상 저장소: {}", display(&pm_home)));
        assert_eq!(opened, READ_SUBCOMMANDS.contains(&name.as_str()), "{name}: {run:?}");
    }
}

#[test]
fn pm_home_cwd_no_false_positive() {
    let tmp = Tmp::new("guard");
    let pm_home = tmp.0.join("pmhome");
    make_real_board(&pm_home.join(".project_manager"), true);
    common::write_engine_pin(&pm_home);
    seed_repo(&tmp, &pm_home);
    assert_eq!(pm_home_worktree_wrong_repo(&home_at(&pm_home, None, None).unwrap()).unwrap(), None);
    let run = run_at(&tmp, &pm_home, &["unblock", "T-0100"]);
    assert!(!run.err.contains("worktree(코드 전용)"), "{}", run.err);
    assert!(run.err.contains("cannot unblock T-0100"), "가드를 지나 명령까지 갔어야 한다: {}", run.err);
}

#[test]
fn solo_board_in_same_repo_show_is_unchanged() {
    let tmp = Tmp::new("guard");
    let solo = tmp.0.join("solo");
    make_real_board(&solo.join(".project_manager"), true);
    common::write_engine_pin(&solo);
    make_area_registry(&solo.join(".project_manager"), true);
    git(&tmp, &solo, &["init", "-q"]);
    git(&tmp, &solo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let run = run_at(&tmp, &solo, &["show", "T-0100"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(first_line(&run), format!("대상 저장소: {} (PM 홈)", display(&solo)));
    assert!(run.out.contains("-- T-0100 (done/) --"));
    assert!(!run.out.contains("PM 홈 대체 입력"));
    assert_eq!(run.err, "");
}

#[test]
fn read_fallback_does_not_weaken_following_mutation_check() {
    let (tmp, _pm_home, worktree) = fixture();
    assert_eq!(run_at(&tmp, &worktree, &["show", "T-0100"]).code, 0);
    let run = run_at(&tmp, &worktree, &["claim", "T-0100"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("worktree(코드 전용) 트리에서 실행"), "{}", run.err);
    assert!(stray_tickets(&worktree).is_empty());
}

#[test]
fn read_anchor_is_first_line_even_when_stderr_present() {
    let (tmp, pm_home, _) = fixture();
    let missing = "T-0000-DOES-NOT-EXIST";
    let run = run_at(&tmp, &pm_home, &["show", missing]);
    assert_ne!(run.code, 0);
    assert!(!run.err.trim().is_empty());
    assert!(first_line(&run).starts_with("대상 저장소: "));
    // 두 출력을 한 파일로 받아 실제 섞인 순서를 본다.
    let merged_path = tmp.0.join("merged.txt");
    let file = std::fs::File::create(&merged_path).unwrap();
    let status = common::hermetic(env!("CARGO_BIN_EXE_pm"), &tmp)
        .arg("--home").arg(&pm_home).args(["board", "show", missing])
        .current_dir(&pm_home)
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .status()
        .unwrap();
    assert!(!status.success());
    let merged = std::fs::read_to_string(&merged_path).unwrap();
    assert!(merged.lines().next().unwrap().starts_with("대상 저장소: "), "{merged}");
}

// ── test_board_portability.py ────────────────────────────────────────────

const HARD_CONTENT: &str = "결정 — 호출 발생 ✓ ✅ 🟡 🔴 — 끝";

#[test]
fn dump_load_round_trip_em_dash_and_emoji() {
    let tmp = Tmp::new("port");
    let path = tmp.0.join("T-9999-hard.md");
    let fm = common::map(vec![("id", s("T-9999")), ("title", s(HARD_CONTENT)), ("status", s("open"))]);
    let body = format!("# 본문\n{HARD_CONTENT}\n");
    common::dump(&path, &fm, &body);
    let raw = std::fs::read(&path).unwrap();
    assert!(raw.windows(HARD_CONTENT.len()).any(|window| window == HARD_CONTENT.as_bytes()));
    let (fm2, body2) = common::load(&path);
    assert_eq!(fm2.get("title"), Some(&s(HARD_CONTENT)));
    assert_eq!(body2, body);
}

#[test]
fn dump_ticket_passes_utf8_encoding_and_untranslated_newlines() {
    // Python 은 쓰기 핸들 인자(encoding·newline)를 엿본다. Rust 쓰기는 바이트를 그대로 쓰므로 결과 바이트로 본다: UTF-8, 본문의 CRLF 그대로.
    let tmp = Tmp::new("port");
    let path = tmp.0.join("T-9999-x.md");
    common::dump(&path, &common::map(vec![("id", s("T-9999"))]), "본문 한 줄\r\n둘째 줄\r\n");
    let raw = std::fs::read(&path).unwrap();
    let text = String::from_utf8(raw).expect("UTF-8 바이트");
    assert!(text.ends_with("본문 한 줄\r\n둘째 줄\r\n"), "{text:?}");
}

// ── test_board_root_external_tools.py ────────────────────────────────────

fn make_board_dir(root: &Path) {
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(root.join(".project_manager/board/tickets").join(status)).unwrap();
    }
    common::write_engine_pin(root);
}

fn tickets_dir_of(root: &Path) -> PathBuf {
    pm_infra::paths::tickets_dir(&home_at(root, None, None).unwrap())
}

#[test]
fn external_tickets_dir_legacy_is_wiki() {
    // 같은 경로 해소 함수(`tickets_dir`)를 실행 파일로도 본다: 인라인 홈에서 `show` 가 wiki 티켓을 읽는다.
    let tmp = Tmp::new("ext");
    assert_eq!(tickets_dir_of(&tmp.0), tmp.0.join(".project_manager/wiki/tickets"));
    let wiki_done = tmp.0.join(".project_manager/wiki/tickets/done");
    std::fs::create_dir_all(&wiki_done).unwrap();
    std::fs::write(wiki_done.join("T-0100-x.md"), "---\nid: T-0100\n---\n# x\n").unwrap();
    common::write_engine_pin(&tmp.0);
    assert!(run_at(&tmp, &tmp.0, &["show", "T-0100"]).out.contains("-- T-0100 (done/) --"));
}

#[test]
fn external_tickets_dir_present_is_board_tickets() {
    let tmp = Tmp::new("ext");
    make_board_dir(&tmp.0);
    assert_eq!(tickets_dir_of(&tmp.0), tmp.0.join(".project_manager/board/tickets"));
    std::fs::write(tmp.0.join(".project_manager/board/tickets/done/T-0100-x.md"), "---\nid: T-0100\n---\n# x\n").unwrap();
    assert!(run_at(&tmp, &tmp.0, &["show", "T-0100"]).out.contains("-- T-0100 (done/) --"));
}

/// PM 홈에서의 `new` 는 가드를 지나 실제로 발행한다(오탐 0).
#[test]
fn pm_home_cwd_new_proceeds_past_guard() {
    let tmp = Tmp::new("guard");
    let pm_home = tmp.0.join("pmhome");
    let pm_dir = pm_home.join(".project_manager");
    make_real_board(&pm_dir, true);
    common::write_engine_pin(&pm_home);
    std::fs::create_dir_all(pm_dir.join(".local")).unwrap();
    std::fs::write(pm_dir.join("local.conf"), "identity.user=alice\n").unwrap();
    std::fs::write(pm_dir.join("board/tickets/_template.md"), "---\nid: T-NNNN\ntitle: <제목>\ntouches: []\n---\n# T-NNNN — <제목>\n\n## 목표\n채움.\n").unwrap();
    std::fs::write(pm_dir.join(".gitignore"), ".local/\nlocal.conf\nwiki/board.md\n").unwrap();
    seed_repo(&tmp, &pm_home);
    seed_repo(&tmp, &pm_home.join("work/code_1"));
    std::fs::write(
        pm_dir.join(".local/worktree-leases.json"),
        r#"{"leases": [{"slot": "work/code_1", "repo": "code", "session": "pm-home-task", "state": "leased", "role": "work"}], "tasks": [{"name": "pm-home-task"}]}"#,
    )
    .unwrap();
    let run = run_at(&tmp, &pm_home, &["new", "정상 발행", "--task", "pm-home-task"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!run.err.contains("worktree(코드 전용) 트리에서 실행") && !run.out.contains("worktree(코드 전용) 트리에서 실행"), "{run:?}");
    let made: Vec<_> = std::fs::read_dir(pm_dir.join("board/tickets/draft"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("T-"))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
}

/// 작업 폴더의 `idea list` 는 빈 작업 폴더가 아니라 같은 PM 홈의 idea 를 읽는다(첫 줄은 대체 입력 표시).
#[test]
fn worktree_idea_list_reads_pm_home_idea_content() {
    let (tmp, pm_home, worktree) = fixture();
    let ideas = pm_home.join(".project_manager/wiki/ideas/open");
    std::fs::create_dir_all(&ideas).unwrap();
    std::fs::write(ideas.join("0001-anchor.md"), "---\nid: '0001'\ntitle: PM home idea\nstatus: open\ntags: []\n---\n# idea\n").unwrap();
    assert!(!worktree.join(".project_manager/wiki/ideas").exists());
    let run = run_at(&tmp, &worktree, &["idea", "list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("PM home idea") && !run.out.contains("(no ideas)"), "{}", run.out);
    assert!(first_line(&run).ends_with("(PM 홈 대체 입력: ideas)"), "{}", run.out);
}

/// `pm --home <root> <args…>`(board 밖 명령도).
fn pm_at(tmp: &Tmp, root: &Path, args: &[&str]) -> Run {
    let output = common::hermetic(env!("CARGO_BIN_EXE_pm"), tmp).arg("--home").arg(root).args(args).current_dir(root).output().unwrap();
    Run { code: output.status.code().unwrap(), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

/// 맞춘 판 기록 확인은 틀린 저장소 가드·소유 홈 해석 뒤, 명령이 기록을 읽고 쓰는 홈에서 돈다(R6-07 PM 판단). 기록이 없는 코드 슬롯을
/// `--home` 으로 주면 board 쓰기·`finish`·`bootstrap` 은 가드 글, board 읽기는 소유 홈의 board 를 읽고(기록은 소유 홈에서), 가드가
/// 없는 명령은 슬롯 자리의 기록 없음 글이다. 소유 홈의 기록이 새 판이면 board 읽기는 새 판 글이고 board 쓰기는 여전히 가드 글이다.
/// 홈 자신, 홈 아닌 폴더, 깨진 `.git` 포인터 자리의 글도 본다.
#[test]
fn pin_check_runs_after_the_guard_on_the_resolved_home() {
    use pm_infra::engine_pin_store::pin_path_shown;
    let (tmp, pm_home, worktree) = fixture();
    let missing = |root: &Path| format!("[중단] 맞춘 판 기록이 없다: {}. ", pin_path_shown(root));
    assert!(!worktree.join(".project_manager/engine.pin").exists());
    let refused = |run: &Run, head: &str| {
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.starts_with(head) && !run.err.contains("판 고정"), "{head}\n{run:?}");
    };
    // 코드 슬롯: 가드 글이 이긴다.
    refused(&pm_at(&tmp, &worktree, &["board", "new", "stray"]), "[중단] `pm board new` 을(를) worktree(코드 전용) 트리에서 실행했습니다");
    refused(&pm_at(&tmp, &worktree, &["finish", "--cluster", "C-rc", "--task", "t1"]), "[중단] `pm finish` 를 worktree(코드 전용) 트리에서 실행했습니다");
    refused(&pm_at(&tmp, &worktree, &["bootstrap", "--task", "t1"]), "[중단·0단계] 부트스트랩을 worktree(코드 전용) 트리에서 실행했습니다");
    // 코드 슬롯의 board 읽기는 소유 홈을 읽는다.
    let list = pm_at(&tmp, &worktree, &["board", "list"]);
    assert_eq!((list.code, first_line(&list)), (0, worktree_anchor(&worktree, &pm_home, "list").as_str()), "{list:?}");
    // 가드가 없는 명령은 슬롯 자리의 기록을 쓰므로 슬롯의 기록을 본다.
    let status = pm_at(&tmp, &worktree, &["config", "status"]);
    assert!(status.code == 1 && status.err.starts_with(&missing(&worktree)), "{status:?}");
    // 소유 홈의 기록이 새 판이면: 읽기는 새 판 글, 쓰기는 가드 글.
    let pin = pm_home.join(".project_manager/engine.pin");
    let pinned = std::fs::read_to_string(&pin).unwrap();
    let identity = pm_cli::engine_identity();
    let major: u64 = identity.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
    std::fs::write(&pin, pinned.replace(&format!("version={}", identity.version), &format!("version=v{}.0.0", major + 1))).unwrap();
    let other = pm_at(&tmp, &worktree, &["board", "list"]);
    assert_eq!(other.code, 1, "{other:?}");
    assert!(other.err.starts_with("[중단] 이 프로젝트는 pm ") && other.out.is_empty(), "{other:?}");
    refused(&pm_at(&tmp, &worktree, &["board", "new", "stray"]), "[중단] `pm board new` 을(를) worktree(코드 전용) 트리에서 실행했습니다");
    // 홈 자신: 기록이 맞으면 돌고, 없으면 홈 자리의 기록 없음 글.
    std::fs::write(&pin, &pinned).unwrap();
    assert_eq!(pm_at(&tmp, &pm_home, &["board", "list"]).code, 0);
    std::fs::remove_file(&pin).unwrap();
    let bare = pm_at(&tmp, &pm_home, &["board", "list"]);
    assert!(bare.code == 1 && bare.err.starts_with(&missing(&pm_home)) && bare.out.is_empty(), "{bare:?}");
    // 홈 아닌 폴더: 홈 찾기 글.
    let plain = tmp.0.join("plain-folder");
    std::fs::create_dir_all(&plain).unwrap();
    let outside = pm_at(&tmp, &plain, &["board", "list"]);
    assert!(outside.code == 1 && outside.err.starts_with("[중단] PM 홈이 아니다: ") && !outside.err.contains("판 고정"), "{outside:?}");
    // 깨진 `.git` 포인터: 가드를 가진 명령은 소유 홈 해석 글, 가드가 없는 명령은 그 자리의 기록 글.
    let broken = tmp.0.join("broken-pointer");
    std::fs::create_dir_all(broken.join(".project_manager")).unwrap();
    std::fs::write(broken.join(".git"), "not a pointer\n").unwrap();
    for args in [&["board", "list"][..], &["board", "new", "stray"]] {
        refused(&pm_at(&tmp, &broken, args), "[중단] 소유 PM 홈을 확정할 수 없습니다: ");
    }
    // 기록 없는 자리의 포인터를 읽지 못하면 가드가 없는 명령도 소유 홈 확정 실패다(T-1162).
    let unguarded = pm_at(&tmp, &broken, &["config", "status"]);
    assert!(unguarded.code == 1 && unguarded.err.starts_with("[중단] 소유 PM 홈을 확정할 수 없습니다: "), "{unguarded:?}");
}

/// 폴더 아래 파일 경로와 바이트(쓰기 없음 단언용).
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

/// T-1162(T-1154 리뷰 F-004) — 맞춘 판 기록이 없는 코드 작업 폴더에서 가드가 없는 명령(`config apply`)과 갱신(`update --finish`)은 v1.10.x
/// 홈의 pm update 를 안내하지 않고 소유 PM 홈 경로를 담은 중단 한 줄과 1 이다. 슬롯 트리는 그대로다.
#[test]
fn code_slot_without_pin_points_to_the_owning_home() {
    use pm_infra::engine_pin_store::pin_path_shown;
    let (tmp, pm_home, worktree) = fixture();
    assert!(!worktree.join(".project_manager/engine.pin").exists());
    let before = tree_bytes(&worktree);
    let expected = format!(
        "[중단] 맞춘 판 기록이 없다: {}. 이 폴더는 PM 홈 {} 의 코드 작업 폴더다. PM 홈에서 실행한다: cd {}\n",
        pin_path_shown(&worktree),
        display(&pm_home),
        display(&pm_home)
    );
    for args in [&["config", "apply"][..], &["update", "--finish"]] {
        let run = pm_at(&tmp, &worktree, args);
        assert_eq!((run.code, run.err.as_str(), run.out.as_str()), (1, expected.as_str(), ""), "{args:?}");
        assert!(!run.err.contains("v1.10.x"), "{args:?}");
    }
    assert_eq!(tree_bytes(&worktree), before, "슬롯에 쓴 것이 있다");
}
