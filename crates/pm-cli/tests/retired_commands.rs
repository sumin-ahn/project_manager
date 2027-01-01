//! 없앤 명령, 설정 키, 환경 변수의 이름이 1.x 이전 코드 밖에 남지 않았는지 본다(T-1200).

use crate::common::{git_run, Tmp};
use std::path::Path;

/// 옛 위임, 추가 리뷰, 난이도의 명령만 쓰던 이름.
const NAMES: [&str; 11] =
    ["pm delegate", "pm additional-reviewer", "delegate-channel", "delegate.enabled", "delegate.timeout", "additional_reviewer.", "--weight", "PM_DELEGATE_TASK", "board tier", "tier-signals", "contradiction-lint"];
/// 옛 이름을 적어야 하는 자리. 1.x 홈을 옮기는 코드와 그 표, 시험, 자료, 그리고 바뀐 기록이다.
const ALLOWED: [&str; 8] = [
    ":(exclude)CHANGELOG.md",
    // 옛 꼴로 부른 것에 새 명령을 보이는 코드와 그 시험.
    ":(exclude)crates/pm-cli/src/old_forms.rs",
    ":(exclude)tools/bridge/*",
    ":(exclude)crates/pm-core/src/bridge*",
    ":(exclude)crates/pm-infra/src/bridge*",
    ":(exclude)crates/pm-cli/tests/bridge*",
    ":(exclude)crates/pm-cli/tests/fixtures/bridge_v111/*",
    ":(exclude)crates/pm-cli/tests/retired_commands.rs",
];

/// 추적하는 글에서 찾는다.
#[test]
fn old_names_live_only_in_the_move() {
    let tmp = Tmp::new("retired-names");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
    let find = |names: &[&str], places: &[&str]| {
        let mut args = vec!["grep", "-nIF"];
        names.iter().for_each(|name| args.extend(["-e", name]));
        args.push("--");
        let run = git_run(&tmp, root, &[&args, places].concat());
        assert!([0, 1].contains(&run.code) && run.err.is_empty(), "{run:?}");
        run.out
    };
    let found = find(&NAMES, &[&["."], &ALLOWED[..]].concat());
    assert!(found.is_empty(), "없앤 이름이 남았다:\n{found}");
    // 찾기가 듣는지 본다. 이전의 대응표에는 옛 이름이 있다.
    assert!(!find(&["pm_delegate"], &["crates/pm-core/src/bridge_command_map.tsv"]).is_empty());
}
