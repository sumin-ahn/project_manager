//! 실제 실행 파일 `pm --home <홈> update`·`pm --home <홈> config update` 시험(R6-06 설계 7장·10장·16장): 실행 파일 안 출하본으로 빈 홈을
//! 채우고(git 홈, 설치 기록, 판별 자기 행 하나의 manifest, local.conf) 두 번째 실행은 조용함, 두 자리의 결과가 같음, 없는 인자 일곱은 2,
//! `--changes` 와 `--dry-run` 함께, 막는 조건(링크 자리, 설치 기록 없음, 홈 manifest 없음, 뿌리 manifest 꼴, git 아닌 홈, 그리기 실패)은
//! 홈 트리를 바이트로 그대로 두고 1, R7-03 이 넘긴 카드 모델(local.conf 위임 모델을 바꾼 뒤 갱신하면 카드 model 줄이 그 값). 홈은 시험
//! 폴더 안의 임시 홈이고 언제나 `--home` 을 준다. 홈 폴더 환경 변수도 그 안으로 돌린다. 하네스를 띄우지 않는다.

use crate::common;

#[cfg(unix)]
use common::git;
use common::update_home::{write, UpdateHome, CARD, CLAUDE_NOT_ON_PATH, CONF, MANIFEST, RECEIPT, ROLE};
use pm_core::install_rules::SESSION_REOPEN_NOTICE;

/// 끝 대 끝(설계 16장 `update_cli`).
#[test]
fn update_fills_refuses_and_follows_conf() {
    let home = UpdateHome::new("update-cli", CONF);
    // 없는 인자 여섯과 `--finish` 와 함께 못 쓰는 `--from` 은 두 자리 모두 2, 아무것도 쓰지 않는다.
    for bad in [&["--from", "x"][..], &["--target", "x"], &["--into", "x"], &["--all-targets"], &["--paths", "x"], &["--count-only"], &["--log"]] {
        for prefix in [&["update", "--finish"][..], &["config", "update", "--finish"]] {
            let run = home.pm(&[prefix, bad].concat());
            assert_eq!((run.code, run.out.as_str()), (2, ""), "{prefix:?} {bad:?}");
        }
    }
    // `--changes` 는 `--dry-run` 과 함께여도 차이만 낸다(R6-07: 머리 줄 앞에 릴리즈 안내 줄, 시험 홈은 개발 판).
    let changes = home.pm(&["update", "--changes", "--dry-run"]);
    assert_eq!(changes.code, 0, "{}", changes.err);
    let count = changes.out.lines().filter(|line| line.starts_with("  [")).count();
    let head = format!("릴리즈 안내: (받을 곳 없음 — 개발 판)\n출하본 차이(홈 ↔ 이 실행 파일의 출하본): {count}개\n  [");
    assert!(count > 0 && changes.out.starts_with(&head), "{}", changes.out);
    assert!(changes.out.contains(&format!("  [update] {MANIFEST}\n")), "{}", changes.out);

    // 첫 실행은 채우고, 두 번째는 조용하다.
    let first = home.pm(&["update", "--finish"]);
    assert_eq!((first.code, first.err.as_str()), (0, CLAUDE_NOT_ON_PATH), "{}", first.out);
    assert!(first.out.ends_with(&format!("✓ {count} 파일 동기화\n{SESSION_REOPEN_NOTICE}\n맞춘 파일을 커밋했다 (원격이 없어 커밋까지)\n")), "{}", first.out);
    assert!(first.out.contains(&format!("  [render] {}\n", CARD)) && first.out.contains(&format!("  [new] {}\n", ROLE)), "{}", first.out);
    home.commit();
    let second = home.pm(&["config", "update", "--finish"]);
    let unchanged = format!("{}최신 — 변경 없음.\n", home.install_lines(&["update", "--finish"]));
    assert_eq!((second.code, second.out.as_str(), second.err.as_str()), (0, unchanged.as_str(), CLAUDE_NOT_ON_PATH));

    // 두 자리가 같은 결과: 같은 준비의 두 홈.
    let other = UpdateHome::new("update-cli-config", CONF);
    other.pm(&["config", "update", "--finish"]);
    other.commit();
    for target in [&home, &other] {
        write(&target.path(ROLE), b"edit\n");
    }
    let root_run = home.pm(&["update", "--finish"]);
    let config_run = other.pm(&["config", "update", "--finish"]);
    // 설치본 판정 줄의 시험 폴더 경로만 홈마다 다르다.
    let config_out = config_run.out.replace(&other.tmp.0.display().to_string(), &home.tmp.0.display().to_string());
    assert_eq!((root_run.code, root_run.out.clone(), root_run.err.clone()), (config_run.code, config_out, config_run.err));
    assert!(root_run.out.contains(&format!("  백업: {ROLE} → .pm_import_backups/")), "{}", root_run.out);
    // 압축 한도 기록(R7-05)의 `applied_at` 은 실행한 초라 두 홈이 다를 수 있다 — 그 파일은 있음만 보고 나머지 트리를 맞댄다.
    let record = ".project_manager/.local/ctx-budget.json";
    let without_record = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| path != record).collect::<Vec<_>>();
    assert!(home.path(record).is_file() && other.path(record).is_file());
    assert_eq!(without_record(home.snapshot()), without_record(other.snapshot()));
    home.commit();

    // R7-03 넘김: local.conf 의 위임 모델을 바꾸면 다음 갱신이 카드를 그 값으로 다시 그린다(두 번 갱신, 각각 그 값).
    for model in ["opus", "sonnet"] {
        write(&home.path(".project_manager/local.conf"), format!("{CONF}delegate.developer.harness=claude\ndelegate.developer.model={model}\n").as_bytes());
        let run = home.pm(&["update", "--finish"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.out.contains(&format!("  [render] {}\n", CARD)), "{}", run.out);
        assert!(home.read(CARD).lines().any(|line| line == format!("model: \"{model}\"")), "{model}: {}", home.read(CARD));
    }
    home.commit();

    // 막는 조건 — 모두 쓰기 전이고 홈 트리 바이트가 그대로다.
    #[cfg(unix)]
    {
        let outside = home.tmp.0.join("outside.md");
        std::fs::write(&outside, "밖\n").unwrap();
        std::fs::remove_file(home.path(ROLE)).unwrap();
        std::os::unix::fs::symlink(&outside, home.path(ROLE)).unwrap();
        home.refused(&["update", "--finish"], "[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:\n    dst 위치가 symlink 입니다: ");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "밖\n");
        std::fs::remove_file(home.path(ROLE)).unwrap();
        git(&home.tmp, &home.home, &["checkout", "--", ROLE]);
    }
    let conf = home.read(".project_manager/local.conf");
    write(&home.path(".project_manager/local.conf"), format!("{CONF}delegate.developer.model=\n").as_bytes());
    home.refused(&["update", "--finish"], "[중단] 갱신을 마치지 못했습니다: ");
    write(&home.path(".project_manager/local.conf"), conf.as_bytes());
    let manifest = home.read(MANIFEST);
    write(&home.path(MANIFEST), b".project_manager/engine.manifest\n.claude/agents    @render\n");
    home.refused(&["update", "--finish"], "[중단] 홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않아 이 실행 파일의 출하본으로 맞출 수 없다: ");
    std::fs::remove_file(home.path(MANIFEST)).unwrap();
    home.refused(&["update", "--finish"], "[중단] 홈에 .project_manager/engine.manifest 가 없어 설치된 하네스별 판을 알 수 없다: ");
    write(&home.path(MANIFEST), manifest.as_bytes());
    let receipt = home.read(RECEIPT);
    std::fs::remove_file(home.path(RECEIPT)).unwrap();
    home.refused(&["update", "--finish"], "[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: ");
    home.refused(&["update", "--finish", "--dry-run"], "[중단] 홈에 .project_manager/install.json 이 없어 ");
    // 등록되지 않은 이름이 섞인 기록: 그 하네스를 뺀 것으로 보고 엔진 파일을 지우지 않는다. 미리보기도 같은 줄로 멈춘다.
    let misspelled = receipt.replace("\"claude\"", "\"claude\",\n    \"codx\"");
    assert_ne!(misspelled, receipt);
    write(&home.path(RECEIPT), misspelled.as_bytes());
    let line = format!(
        "[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: codx. {} 의 `harnesses` 를 고친 뒤 같은 명령을 다시 실행한다 (쓸 수 있는 이름: claude, opencode, codex, agy)\n",
        pm_infra::paths::display(&home.path(RECEIPT))
    );
    for args in [&["update", "--finish"][..], &["config", "update", "--finish"], &["update", "--finish", "--dry-run"]] {
        home.refused(args, &line);
    }
    let changes = home.pm(&["update", "--changes"]);
    assert_eq!((changes.code, changes.out.as_str(), changes.err.as_str()), (1, "릴리즈 안내: (받을 곳 없음 — 개발 판)\n", line.as_str()));
    write(&home.path(RECEIPT), receipt.as_bytes());
    let dot_git = home.home.join(".git");
    std::fs::rename(&dot_git, home.tmp.0.join("moved.git")).unwrap();
    home.refused(&["update", "--finish"], "[중단] PM 홈이 git 저장소가 아닙니다: ");
    std::fs::rename(home.tmp.0.join("moved.git"), &dot_git).unwrap();
    let healed = home.pm(&["update", "--finish"]);
    assert_eq!((healed.code, healed.out.as_str()), (0, unchanged.as_str()), "{}", healed.err);
}
