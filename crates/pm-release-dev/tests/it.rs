//! 이 저장소의 릴리즈 명령(AT-010). 이 저장소의 실제 파일 여섯을 임시 저장소로 옮기고, `gh`, `pm`, `curl` 은 가짜다. 네트워크와 실제 원격을 쓰지 않는다.

mod fakes;

use fakes::Lab;

const V: &str = "v9.8.7";

/// 실제 파일의 판 값 다섯 자리와 변경 기록이 바뀌고, 두 번째에는 아무것도 바뀌지 않는다. 줄 끝은 그대로다.
#[test]
fn the_second_prepare_changes_nothing() {
    for newline in ["\n", "\r\n"] {
        let lab = Lab::new("prepare", newline);
        lab.unreleased("### Added\n\n- 새 명령 `gate` 를 더했다.\n");
        lab.commit();
        let (code, out, err) = lab.run(&["prepare", V]);
        assert_eq!(code, 0, "{out}{err}");
        let mut changed = lab.changed();
        changed.sort();
        assert_eq!(
            changed,
            [
                ".project_manager/engine.manifest",
                "CHANGELOG.md",
                "crates/pm-core/src/lib.rs",
                "templates/claude_code/.project_manager/engine.manifest",
                "templates/codex/.project_manager/engine.manifest",
                "templates/opencode/.project_manager/engine.manifest",
            ]
        );
        assert!(lab.read("crates/pm-core/src/lib.rs").contains(&format!("pub const ENGINE_REV: &str = \"{V}\";")));
        for manifest in changed.iter().filter(|file| file.ends_with("engine.manifest")) {
            assert!(lab.read(manifest).starts_with(&format!("# pm-retired-path: ../[중단] 이 상류는 pm {V} 이다.")), "{manifest}");
        }
        for file in &changed {
            let text = lab.read(file);
            assert_eq!(text.matches('\n').count(), text.matches(newline).count(), "{file}");
        }
        let log = lab.read("CHANGELOG.md").replace("\r\n", "\n");
        assert!(log.contains("## [Unreleased]\n\n## [9.8.7] - 20"), "{}", &log[..600]);
        lab.commit();
        assert_eq!(lab.run(&["prepare", V]).0, 0);
        assert_eq!(lab.changed(), Vec::<String>::new());
    }
}

/// 까닭은 모두 모이고, 하나라도 있으면 파일이 그대로다.
#[test]
fn nothing_is_written_with_a_reason() {
    let lab = Lab::new("reasons", "\n");
    lab.state("gh.rc", "1");
    let (code, _, err) = lab.run(&["prepare", V]);
    assert!(code == 1 && err.contains("gh auth login") && err.contains("`[Unreleased]` 가 비었다") && err.contains("changelog material"), "{err}");
    lab.state("gh.rc", "0");
    lab.unreleased("- 첫 줄\n- T-1194 의 seam 을 delegate 로\n");
    lab.commit();
    let (code, _, err) = lab.run(&["prepare", V]);
    let line = lab.read("CHANGELOG.md").lines().position(|line| line.contains("T-1194")).unwrap() + 3;
    assert!(code == 1 && err.contains(&format!("CHANGELOG.md {line}번째 줄에 채택자가 모르는 말이 있다: T-1194, seam")) && !err.contains("gate"), "{line} {err}");
    assert_eq!(lab.changed(), Vec::<String>::new());
    assert_eq!(lab.calls("pm"), Vec::<String>::new(), "까닭이 있으면 PM 홈도 바꾸지 않는다");
    lab.unreleased("- 고친 줄\n");
    lab.write("crates/pm-core/src/lib.rs", "pub fn nothing() {}\n");
    lab.commit();
    assert!(lab.run(&["prepare", V]).2.contains("crates/pm-core/src/lib.rs 에서 판 값의 자리를 찾지 못했다"));
    for args in [&["prepare"][..], &["prepare", "9.8.7"], &["prepare", "v9.8"], &["prepare", V, "--check"], &["publish", V, "-x"], &[]] {
        assert_eq!(lab.run(args).0, 2, "{args:?}");
    }
}

/// PM 홈이 2.x 면 후보의 `pm` 을 먼저 쓴다. 이미 이 커밋이면 받지 않는다. 1.x 면 `pm` 을 부르지 않는다.
#[test]
fn the_pm_home_uses_the_candidate_first() {
    let lab = Lab::new("candidate", "\n");
    lab.unreleased("- 고친 줄\n");
    lab.commit();
    assert_eq!(lab.run(&["prepare", V]).0, 0);
    assert_eq!(lab.calls("pm"), Vec::<String>::new());
    assert!(lab.run(&["after", V]).1.contains("PM 홈이 1.x 라 올리지 않았다"));
    assert_eq!(lab.calls("pm"), Vec::<String>::new());

    lab.second_generation();
    lab.state("pm.out", "pm v9.8.6 (0000000000000000000000000000000000000000)");
    assert_eq!(lab.run(&["prepare", V]).0, 0);
    let calls: Vec<String> = lab.calls("pm").iter().map(|line| line.replace('\\', "/")).collect();
    assert_eq!(calls, ["--version".to_string(), format!("update --from {}", lab.repo.display()).replace('\\', "/")]);
    lab.state("pm.out", &format!("pm v9.8.6 ({})", lab.head()));
    assert_eq!(lab.run(&["prepare", V]).0, 0);
    assert_eq!(lab.calls("pm").len(), 3);
}

/// `--check` 는 공개할 글을 만들고, 없으면 1, 이 커밋의 것이면 0, 알 수 없으면 2 다.
#[test]
fn check_tells_missing_from_unknown() {
    let lab = Lab::new("check", "\n");
    lab.unreleased("- 고친 줄\n");
    lab.commit();
    assert_eq!(lab.run(&["prepare", V]).0, 0);
    lab.commit();
    lab.state("curl.rc", "22");
    lab.state("curl.err", "curl: (22) The requested URL returned error: 404");
    let (code, out, err) = lab.run(&["publish", V, "--check"]);
    assert_eq!(code, 1, "{out}{err}");
    let notes = std::fs::read_to_string(lab.home.join(".project_manager/.local/tmp/release-v9.8.7.md")).unwrap();
    assert!(out.contains("공개할 글 .project_manager/.local/tmp/release-v9.8.7.md (") && out.contains("자)"), "{out}");
    assert!(notes.contains("v9.8.7 태그로 clone한다") && notes.ends_with("- 고친 줄\n") && notes.contains("## [9.8.7] - "), "{notes}");
    assert!(lab.calls("curl")[0].ends_with("/releases/download/v9.8.7/VERSION"), "{:?}", lab.calls("curl"));
    for (code, error) in [("22", "curl: (22) The requested URL returned error: 500"), ("6", "curl: (6) Could not resolve host")] {
        lab.state("curl.rc", code);
        lab.state("curl.err", error);
        let (code, _, err) = lab.run(&["publish", V, "--check"]);
        assert!(code == 2 && err.contains(error), "{err}");
    }
    lab.state("curl.rc", "0");
    lab.state("curl.out", "pm v9.8.7 (0000000000000000000000000000000000000000)\n");
    assert_eq!(lab.run(&["publish", V, "--check"]).0, 2, "다른 커밋의 공개");
    lab.state("curl.out", &format!("pm v9.8.7 ({})\n", lab.head()));
    assert_eq!(lab.run(&["publish", V, "--check"]).0, 0);
    assert_eq!(lab.calls("gh").len(), 1, "`--check` 는 `gh` 를 부르지 않는다: {:?}", lab.calls("gh"));
    assert_eq!(lab.changed(), Vec::<String>::new());
}

/// 2.0.0 은 1.11.0 의 태그가 원격에 있어야 공개를 묻는다.
#[test]
fn the_bridge_release_comes_first() {
    let lab = Lab::new("bridge", "\n");
    lab.unreleased("- 고친 줄\n");
    lab.commit();
    assert_eq!(lab.run(&["prepare", "v2.0.0"]).0, 0);
    lab.state("curl.rc", "37");
    let (code, _, err) = lab.run(&["publish", "v2.0.0", "--check"]);
    assert!(code == 2 && err.contains("1.11.0 의 태그를 먼저 올린다"), "{err}");
    lab.git(&["tag", "v1.11.0"]);
    lab.git(&["push", "-q", "origin", "v1.11.0"]);
    assert_eq!(lab.run(&["publish", "v2.0.0", "--check"]).0, 1);
}

/// 공개는 글을 넣고 초안을 풀고, 받는 곳에서 이 커밋을 본 뒤에만 0 이다. `after` 는 공개한 판으로 올린 뒤 설정을 본다.
#[test]
fn publish_and_after() {
    let lab = Lab::new("publish", "\n");
    lab.unreleased("- 고친 줄\n");
    lab.commit();
    lab.run(&["prepare", V]);
    lab.commit();
    lab.state("curl.rc", "37");
    let (code, _, err) = lab.run(&["publish", V]);
    assert!(code == 1 && err.contains("받는 곳에서 찾지 못했다"), "{err}");
    let notes = lab.home.join(".project_manager/.local/tmp/release-v9.8.7.md").display().to_string();
    assert_eq!(lab.calls("gh").last().unwrap(), &format!("release edit v9.8.7 --notes-file {notes} --draft=false"));
    lab.state("curl.rc", "0");
    lab.state("curl.out", &format!("pm v9.8.7 ({})", lab.head()));
    assert_eq!(lab.run(&["publish", V]).0, 0);
    lab.state("gh.rc", "4");
    assert!(lab.run(&["publish", V]).2.contains("이 종료 4 로 끝났다"));

    lab.second_generation();
    lab.state("pm.out", "pm v9.8.6 (0000000000000000000000000000000000000000)");
    assert_eq!(lab.run(&["after", V]).0, 0);
    let calls = lab.calls("pm");
    assert!(calls[1].starts_with("config upstream set https://github.com/") && calls[1].ends_with("/releases"), "{calls:?}");
    assert_eq!(calls[2..], ["update --to v9.8.7", "config sync-adapter-config --check"]);
    lab.state("pm.out", &format!("pm v9.8.7 ({})", lab.head()));
    assert_eq!(lab.run(&["after", V]).0, 0);
    assert_eq!(lab.calls("pm")[4..], ["--version", "config sync-adapter-config --check"]);
    lab.state("pm-config.rc", "1");
    assert_eq!(lab.run(&["after", V]).0, 1);
}
