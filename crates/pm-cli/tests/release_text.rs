//! 릴리즈 판 값 시험(T-1180) — 엔진 판과 CHANGELOG 첫 판 머리가 같다. manifest 첫 줄의 판은 `pm-infra` `update_manifest` 시험이, 태그는
//! 릴리즈 워크플로가 본다.

#[test]
fn engine_rev_matches_latest_changelog_release() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../CHANGELOG.md");
    let text = std::fs::read_to_string(path).unwrap();
    let released = text.lines().filter_map(|line| line.strip_prefix("## [")).filter_map(|rest| rest.split_once("] - ")).map(|(version, _)| version).next();
    assert_eq!(Some(pm_core::ENGINE_REV), released.map(|version| format!("v{version}")).as_deref(), "ENGINE_REV(왼쪽)와 CHANGELOG 첫 판 머리(오른쪽)");
}
