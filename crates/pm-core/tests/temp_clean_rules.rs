//! 임시 폴더 지우기의 순수 판정(T-1164, `pm_core::temp_clean_rules`) — 세 마디 자리, Windows 대소문자와 별칭 마디, 거절 글 바이트.
//!
//! Python 판에 없는 명령이라 옮긴 시험은 없다. 파일 시스템 판정은 pm-infra `temp_clean`, 명령 표면은 pm-cli `clean_tmp_process` 가 본다.

use pm_core::platform::Os;
use pm_core::temp_clean_rules::*;
use std::ffi::OsStr;

fn names<'a>(parts: &[&'a str]) -> Vec<&'a OsStr> {
    parts.iter().map(|part| OsStr::new(*part)).collect()
}

/// 세 마디가 잇달아 나오는 자리만 앞에서부터 잡는다(없음, 하나, 둘). 세 마디 일부만 있거나 차례가 다르면 자리가 아니다.
#[test]
fn temp_part_starts_finds_each_consecutive_run() {
    assert_eq!(temp_part_starts(&names(&["home", ".project_manager", "wiki"]), Os::Other), Vec::<usize>::new());
    assert_eq!(temp_part_starts(&names(&[".local", "tmp"]), Os::Other), Vec::<usize>::new());
    assert_eq!(temp_part_starts(&names(&[".project_manager", "tmp", ".local", "x"]), Os::Other), Vec::<usize>::new());
    assert_eq!(temp_part_starts(&names(&["home", ".project_manager", ".local", "tmp", "x"]), Os::Other), vec![1]);
    assert_eq!(temp_part_starts(&names(&["home", ".project_manager", ".local", "tmp"]), Os::Other), vec![1]);
    let nested = names(&["h", ".project_manager", ".local", "tmp", "t", ".project_manager", ".local", "tmp", "x"]);
    assert_eq!(temp_part_starts(&nested, Os::Other), vec![1, 5]);
    assert_eq!(TEMP_DIR_PARTS, [".project_manager", ".local", "tmp"]);
}

/// Windows 는 ASCII 대소문자를 가리지 않고, 다른 OS 는 대소문자만 다른 세 마디를 인정하지 않는다.
#[test]
fn temp_part_starts_folds_case_only_on_windows() {
    let upper = names(&["h", ".PROJECT_MANAGER", ".Local", "TMP", "x"]);
    assert_eq!(temp_part_starts(&upper, Os::Windows), vec![1]);
    assert_eq!(temp_part_starts(&upper, Os::Other), Vec::<usize>::new());
}

/// Windows 에서 다른 이름으로 풀리는 마디(끝 `.`·공백, `:`)는 Windows 에서만 참이다. 보통 이름과 가운데 점은 거짓이다.
#[test]
fn windows_alias_names_are_flagged_only_on_windows() {
    for alias in ["...", "x.", "x ", "a:b", "tmp."] {
        assert!(is_windows_alias_name(OsStr::new(alias), Os::Windows), "{alias}");
        assert!(!is_windows_alias_name(OsStr::new(alias), Os::Other), "{alias}");
    }
    for plain in ["tmp", "a.txt", ".local", "a b"] {
        assert!(!is_windows_alias_name(OsStr::new(plain), Os::Windows), "{plain}");
    }
}

/// 사유 글 6개와 거절 글 바이트(인자 차례의 `거절:` 줄과 끝 `[중단]` 줄, `\n` 으로 이음, 끝 줄바꿈 없음).
#[test]
fn refusal_text_lists_reasons_and_footer() {
    let reasons = [
        (TempArgRefusal::EmptyPath, "빈 경로"),
        (TempArgRefusal::ParentPart, "'..' 마디"),
        (TempArgRefusal::WindowsName, "Windows 에서 다른 이름으로 풀리는 마디(끝 '.'·공백, ':')"),
        (TempArgRefusal::Outside, "임시 폴더 밖"),
        (TempArgRefusal::TempRoot, "임시 폴더 자체"),
        (TempArgRefusal::Link, "링크를 거침"),
    ];
    for (refusal, text) in reasons {
        assert_eq!(refusal.reason(), text);
    }
    let text = refusal_text(&[(TempArgRefusal::Outside, "/x/a".to_string()), (TempArgRefusal::Link, "/h/b".to_string())]);
    assert_eq!(
        text,
        "거절: 임시 폴더 밖: /x/a\n거절: 링크를 거침: /h/b\n\
         [중단] 거절한 경로가 있어 아무것도 지우지 않았습니다. 지울 수 있는 곳은 PM 홈과 그 슬롯의 .project_manager/.local/tmp/ 아래입니다."
    );
}
