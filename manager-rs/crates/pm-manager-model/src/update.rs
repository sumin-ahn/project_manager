//! 갱신 탭·어댑터 절·전체 보기의 판정과 글 (`UpdateTab.tsx`, `AdapterSection.tsx`, `AdapterMatrix.tsx`), 새 판 확인의 표시
//! (목록 행 배지, 갱신 탭 머리, 머리글의 최신 판, T-1167).
//!
//! 엔진 출력은 사람이 읽는 여러 줄 글이라 해석하지 않는다. 눈에 띄게 하는 줄 두 가지(어댑터 drift 보고, 경고)만 줄 머리로 가른다.
//! 새 판 확인은 엔진이 낸 `state` 만 읽는다(화면은 판을 견주지 않는다). 확인 못 함은 "모름" 으로 보이고 "없음" 으로 바꾸지 않는다.

use crate::api::{error_detail, AdapterFile, AdapterMatrixDocument, AdapterMode, AdapterResponse, BridgeError, CheckOutcome,
                 CommandResult, DiffLines, FeatureValue, FeatureVerdict, Reply, SlotRow, SyncSection, SyncState, UpdateCheckDocument};

/// 새 판 확인 배지와 탭 머리의 글.
pub const UPDATE_AVAILABLE: &str = "갱신 있음 ↑";
pub const NO_RELEASE: &str = "받는 곳 없음";
pub const CHECK_UNKNOWN: &str = "갱신 모름";
pub const LATEST_BADGE: &str = "최신";
pub const ABOVE_LATEST: &str = "최신보다 높음";
pub const NOT_CHECKED: &str = "확인 전";
pub const NO_RELEASE_HEAD: &str = "받는 곳 없음(개발 판 고정)";
pub const UNKNOWN_HEAD: &str = "모름";
/// 맞춤 상태 배지의 글(확정 설계 3.4절: 같음·맞출 것·`pm` 이 옛 판).
pub const SYNC_BEHIND: &str = "맞출 것";
pub const SYNC_AHEAD: &str = "pm 이 옛 판";
/// 마우스 글에 보이는 커밋 앞자리 수(엔진 안내 글의 짧은 꼴과 같다).
const SHORT_COMMIT: usize = 12;

/// 새 판 확인 한 홈의 마지막 답과 받은 시각(밀리초). 새 답으로 바꿔 넣는다 — 실패해도 앞 값을 남기지 않는다.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckEntry {
    pub reply: Result<UpdateCheckDocument, BridgeError>,
    pub at: f64,
}

/// 배지의 색.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Amber,
    Slate,
}

/// 배지 하나 — 글, 색, 마우스 글.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckBadge {
    pub text: &'static str,
    pub tone: BadgeTone,
    pub title: Option<String>,
}

/// 갱신 탭 머리의 최신 칸 — 지금 판 옆의 글, 배지, 아래 줄(확인 못 함의 까닭).
#[derive(Clone, Debug, PartialEq)]
pub struct CheckHead {
    pub latest: String,
    pub badge: Option<CheckBadge>,
    pub failure: Option<String>,
}

/// 목록 행 배지 — `newer` 는 갱신 있음, `no-release` 는 받는 곳 없음, 확인 못 함은 갱신 모름(그 행에 현황 오류 배지가 있으면
/// 내지 않는다). `same`·`older`·확인 전은 배지가 없다.
pub fn row_check_badge(check: Option<&CheckEntry>, status_failed: bool) -> Option<CheckBadge> {
    match &check?.reply {
        Ok(document) => match &document.outcome {
            CheckOutcome::Newer(latest) => Some(CheckBadge {
                text: UPDATE_AVAILABLE,
                tone: BadgeTone::Amber,
                title: Some(format!("{} ({})", latest.version, latest.commit.chars().take(SHORT_COMMIT).collect::<String>())),
            }),
            CheckOutcome::NoRelease => Some(CheckBadge { text: NO_RELEASE, tone: BadgeTone::Slate, title: None }),
            CheckOutcome::Same(_) | CheckOutcome::Older(_) => None,
        },
        Err(_) if status_failed => None,
        Err(error) => Some(CheckBadge { text: CHECK_UNKNOWN, tone: BadgeTone::Slate, title: Some(error_detail(error)) }),
    }
}

/// 목록 행의 맞춤 상태 배지 — 기록이 옛 판이면 `맞출 것`(slate), 새 판이면 `pm 이 옛 판`(amber), 같으면 없다. 마우스 글은 두 판과
/// 할 일이다(화면은 판을 견주지 않고 엔진의 `state` 만 읽는다).
pub fn row_sync_badge(sync: &SyncSection) -> Option<CheckBadge> {
    let short = |version: &crate::api::EngineVersion| format!("{} ({})", version.version, version.commit.chars().take(SHORT_COMMIT).collect::<String>());
    let (recorded, running) = (short(&sync.recorded), short(&sync.running));
    match sync.state {
        SyncState::Same => None,
        SyncState::Behind => Some(CheckBadge {
            text: SYNC_BEHIND,
            tone: BadgeTone::Slate,
            title: Some(format!("맞춘 판 {recorded} 이 이 PC 의 pm {running} 보다 옛 판이다. 다음 명령이 맞춘다")),
        }),
        SyncState::Ahead => Some(CheckBadge {
            text: SYNC_AHEAD,
            tone: BadgeTone::Amber,
            title: Some(format!("맞춘 판 {recorded} 이 이 PC 의 pm {running} 보다 새 판이다. pm update 로 올린다")),
        }),
    }
}

/// 갱신 탭 머리(`<지금 판> ↔ …`)의 최신 칸.
pub fn check_head(check: Option<&CheckEntry>) -> CheckHead {
    let Some(check) = check else {
        return CheckHead { latest: NOT_CHECKED.to_string(), badge: None, failure: None };
    };
    let document = match &check.reply {
        Err(error) => {
            return CheckHead {
                latest: UNKNOWN_HEAD.to_string(),
                badge: None,
                failure: Some(format!("최신 판을 확인하지 못했다 — {}", error.message)),
            }
        }
        Ok(document) => document,
    };
    let badge = |text: &'static str, tone: BadgeTone| Some(CheckBadge { text, tone, title: None });
    let (latest, badge) = match &document.outcome {
        CheckOutcome::NoRelease => (NO_RELEASE_HEAD.to_string(), None),
        CheckOutcome::Newer(latest) => (latest.version.clone(), badge(UPDATE_AVAILABLE, BadgeTone::Amber)),
        CheckOutcome::Same(latest) => (latest.version.clone(), badge(LATEST_BADGE, BadgeTone::Slate)),
        CheckOutcome::Older(latest) => (latest.version.clone(), badge(ABOVE_LATEST, BadgeTone::Slate)),
    };
    CheckHead { latest, badge, failure: None }
}

/// 머리글의 최신 판 글(`최신 <판>`) — 받는 곳의 최신을 읽었을 때만.
pub fn header_latest(check: Option<&CheckEntry>) -> Option<String> {
    match &check?.reply {
        Ok(UpdateCheckDocument { outcome: CheckOutcome::Same(latest) | CheckOutcome::Newer(latest) | CheckOutcome::Older(latest), .. }) => {
            Some(format!("최신 {}", latest.version))
        }
        _ => None,
    }
}

/// 강조하는 줄 머리 — 어댑터 drift 보고(`→ 어댑터 config drift`)와 경고(`⚠️`, U+26A0 U+FE0F).
pub const DRIFT_LINE_HEAD: &str = "→ 어댑터 config drift";
pub const WARNING_LINE_HEAD: &str = "\u{26a0}\u{fe0f}";

/// 진행 중인 세션 수 — 열린 기록을 쥔 행(`leased`) 가운데 그 세션이 살아 있는 행만 센다. 쉬는 행과 세션이 끝난 행은 빠진다.
pub fn busy_session_count(rows: &[SlotRow]) -> usize {
    rows.iter().filter(|row| row.state == "leased" && row.alive).count()
}

/// 엔진 출력의 한 줄과 강조 여부.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputLine {
    pub text: String,
    pub marked: bool,
}

/// 엔진 출력 한 덩이 — 표준 출력과 표준 오류를 빈 쪽을 빼고 이어 줄로 나눈다. 줄을 지우거나 요약하지 않는다.
pub fn output_lines(result: &CommandResult) -> Vec<OutputLine> {
    let text: String = [result.stdout.as_str(), result.stderr.as_str()].into_iter().filter(|part| !part.is_empty()).collect();
    text.split('\n')
        .map(|line| OutputLine {
            text: line.to_string(),
            marked: line.starts_with(DRIFT_LINE_HEAD) || line.starts_with(WARNING_LINE_HEAD),
        })
        .collect()
}

/// 어댑터 파일 상태의 이름 — 엔진 어휘를 사람 말로. null 은 "파일 없음", 표에 없는 값은 그대로 보인다.
pub fn status_label(status: Option<&str>) -> String {
    match status {
        None => "파일 없음".to_string(),
        Some("in-sync") => "최신".to_string(),
        Some("unedited") => "무편집".to_string(),
        Some("edited") => "채택자 편집".to_string(),
        Some("unrecorded") => "기록 없음".to_string(),
        Some("unchecked") => "검사 없음".to_string(),
        Some(other) => other.to_string(),
    }
}

pub fn mode_label(mode: AdapterMode) -> &'static str {
    match mode {
        AdapterMode::Managed => "managed",
        AdapterMode::Report => "인스턴스",
    }
}

pub fn verdict_label(verdict: FeatureVerdict) -> &'static str {
    match verdict {
        FeatureVerdict::Same => "같음",
        FeatureVerdict::Missing => "없음",
        FeatureVerdict::Differs => "다름",
        FeatureVerdict::Retired => "폐지됨",
    }
}

/// 기준 버전 칸 — 앞 8자.
pub fn short_rev(rev: Option<&str>) -> String {
    rev.map(|rev| rev.chars().take(8).collect()).unwrap_or_default()
}

/// 거리 칸 — 최신과 다른 기능 수.
pub fn distance_text(distance: i64) -> String {
    format!("최신과 {distance}개 다름")
}

/// 편집 줄 수 — 둘 다 숫자일 때만 뜻이 있다(판정 없는 행은 두 칸이 null 이다).
pub fn edited_lines(lines: &DiffLines) -> String {
    match (lines.added, lines.removed) {
        (Some(added), Some(removed)) => format!(" · 편집 +{added}/-{removed}"),
        _ => String::new(),
    }
}

/// 기능 표의 값 칸 — 그쪽에 없으면 "없음", 그 밖은 값 그대로(JS `String(value)` 와 같은 글).
pub fn feature_value_text(value: Option<&FeatureValue>) -> String {
    match value {
        None => "없음".to_string(),
        Some(FeatureValue::Text(text)) => text.clone(),
        Some(FeatureValue::Flag(flag)) => flag.to_string(),
        // 소수점 아래가 0 인 소수는 JS 처럼 정수 꼴로 쓴다(5.0 → "5").
        Some(FeatureValue::Number(number)) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e21 => format!("{float:.0}"),
            _ => number.to_string(),
        },
    }
}

/// 차이 칸 — 빈 글은 "차이 없음". 설치 기준을 찾지 못한 null 은 차이 없음과 가른다(React 화면은 둘을 같게 보인다).
pub fn baseline_diff_text(diff: Option<&str>) -> String {
    match diff {
        None => "설치 기준을 찾지 못해 비교하지 못했습니다".to_string(),
        Some("") => "차이 없음".to_string(),
        Some(text) => text.to_string(),
    }
}

pub fn latest_diff_text(diff: &str) -> String {
    if diff.is_empty() { "차이 없음".to_string() } else { diff.to_string() }
}

/// [수용] 산출 칸의 글 — 오류는 표준 오류(없으면 메시지), rc 0 은 표준 출력, 그 밖은 표준 오류. 빈 글이면 칸을 두지 않는다.
pub fn accept_outcome(reply: &Result<CommandResult, BridgeError>) -> Option<String> {
    let text = match reply {
        Err(error) if error.stderr.is_empty() => error.message.clone(),
        Err(error) => error.stderr.clone(),
        Ok(result) if result.rc == 0 => result.stdout.clone(),
        Ok(result) => result.stderr.clone(),
    };
    (!text.is_empty()).then_some(text)
}

/// 전체 보기 머리의 프로젝트 이름 — 경로의 마지막 부분(`\` 도 나눔표로 본다). 부분이 없으면 경로 그대로.
pub fn project_name(path: &str) -> String {
    path.replace('\\', "/").split('/').filter(|part| !part.is_empty()).last().map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

/// 전체 보기의 행 — 판정을 읽은 프로젝트들의 파일 경로 합집합, 글 순서.
pub fn matrix_files(matrix: &AdapterMatrixDocument) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for (_, reply) in matrix.entries() {
        if let Reply::Ok(document) = reply {
            for file in &document.files {
                if !files.iter().any(|seen| seen == file.path()) {
                    files.push(file.path().to_string());
                }
            }
        }
    }
    files.sort();
    files
}

/// 전체 보기 칸 하나 — 그 프로젝트에 없는 파일은 "없음", 채널 없는 파일은 "검사 없음", 그 밖은 거리.
pub fn cell_text(document: &AdapterResponse, file: &str) -> String {
    match document.files.iter().find(|entry| entry.path() == file) {
        None => "없음".to_string(),
        Some(AdapterFile::Instance(_)) => "검사 없음".to_string(),
        Some(AdapterFile::Channel(entry)) => entry.distance.to_string(),
    }
}
