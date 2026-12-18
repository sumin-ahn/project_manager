//! 프레임워크 임시 폴더 지우기(`pm clean-tmp`, T-1164)의 순수 판정 — 인자 마디의 임시 폴더 자리, Windows 별칭 마디, 거절 사유와 글.
//!
//! 임시 폴더는 클론(PM 홈 뿌리 또는 그 슬롯 뿌리) 아래 `.project_manager/.local/tmp/` 다. 파일 시스템을 보는 판정(클론 뿌리 맞대기,
//! 링크 확인)은 `pm_infra::temp_clean` 이 한다. 판정 함수는 OS 를 인자로 받아 Linux 에서도 Windows 갈래를 시험한다.

use crate::platform::Os;
use std::ffi::OsStr;

/// 클론 뿌리에서 임시 폴더까지의 세 마디.
pub const TEMP_DIR_PARTS: [&str; 3] = [".project_manager", ".local", "tmp"];

/// 거절 글의 끝 줄.
pub const REFUSAL_FOOTER: &str =
    "[중단] 거절한 경로가 있어 아무것도 지우지 않았습니다. 지울 수 있는 곳은 PM 홈과 그 슬롯의 .project_manager/.local/tmp/ 아래입니다.";

/// 인자 하나를 지우지 않는 사유.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempArgRefusal {
    EmptyPath,
    ParentPart,
    WindowsName,
    Outside,
    TempRoot,
    Link,
}

impl TempArgRefusal {
    /// 거절 줄의 사유 글.
    pub fn reason(self) -> &'static str {
        match self {
            TempArgRefusal::EmptyPath => "빈 경로",
            TempArgRefusal::ParentPart => "'..' 마디",
            TempArgRefusal::WindowsName => "Windows 에서 다른 이름으로 풀리는 마디(끝 '.'·공백, ':')",
            TempArgRefusal::Outside => "임시 폴더 밖",
            TempArgRefusal::TempRoot => "임시 폴더 자체",
            TempArgRefusal::Link => "링크를 거침",
        }
    }
}

/// 마디 이름이 임시 폴더 마디와 같은가. Windows 는 ASCII 대소문자를 가리지 않는다.
fn same_part(name: &OsStr, part: &str, os: Os) -> bool {
    match os {
        Os::Windows => name.eq_ignore_ascii_case(part),
        Os::Other => name == part,
    }
}

/// 이름 마디에서 세 마디가 잇달아 시작하는 자리들(앞에서부터). Windows 는 ASCII 대소문자를 가리지 않는다.
pub fn temp_part_starts(names: &[&OsStr], os: Os) -> Vec<usize> {
    let width = TEMP_DIR_PARTS.len();
    if names.len() < width {
        return Vec::new();
    }
    (0..=names.len() - width)
        .filter(|&start| TEMP_DIR_PARTS.iter().enumerate().all(|(offset, part)| same_part(names[start + offset], part, os)))
        .collect()
}

/// Windows 에서 다른 이름으로 풀리는 마디인가(끝이 `.` 이나 공백, 또는 `:` 가 든 이름. `tmp\...` 는 `tmp` 로, `a:s` 는 대체 데이터
/// 흐름으로 풀린다). 다른 OS 는 언제나 거짓이다.
pub fn is_windows_alias_name(name: &OsStr, os: Os) -> bool {
    if os != Os::Windows {
        return false;
    }
    let text = name.to_string_lossy();
    text.ends_with('.') || text.ends_with(' ') || text.contains(':')
}

/// 인자마다 `거절: <사유>: <표시 경로>` 줄과 끝 `[중단]` 줄을 `\n` 으로 이은 글(`PmError::Reject` 글).
pub fn refusal_text(refused: &[(TempArgRefusal, String)]) -> String {
    let mut lines: Vec<String> = refused.iter().map(|(refusal, shown)| format!("거절: {}: {shown}", refusal.reason())).collect();
    lines.push(REFUSAL_FOOTER.to_string());
    lines.join("\n")
}
