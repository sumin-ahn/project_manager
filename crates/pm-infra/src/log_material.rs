//! 릴리즈 노트의 재료(`pm log material`).
//!
//! 문안은 사람이 쓰고 이 모듈은 재료만 낸다: 코드 체크아웃의 rev 커밋 시각 뒤에 완료된 done 티켓의 목표·결정·완료 조건 원문, 분류
//! 후보, 채택자 영향 줄 인용. board 는 읽기만 한다. 완료 티켓 하나라도 필수 값(완료 시각·id·제목·근거 절)이 없거나 읽지 못하면 그
//! 경로를 적고 멈춘다(건너뛴 재료와 원래 없는 재료를 가르지 못하게 되므로).

use crate::clock::days_from_civil;
use crate::ctx::Ctx;
use crate::paths::{display, resolve_lenient, tickets_dir};
use crate::ticket_store::{load_ticket, sorted_glob};
use crate::worktree_pool::{slot_worktree_at, SlotOpError};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::markdown_text::section_text;
use pm_pycompat::pyfmt::{py_repr, py_repr_str, py_rstrip, py_splitlines, py_str, py_strip};
use pm_pycompat::pyyaml::{DateTime, Value};
use std::path::{Path, PathBuf};

/// 코드 체크아웃 좌표를 담은 설정 키(엔진 갱신이 쓰는 그 키).
pub const UPSTREAM_KEY: &str = "upstream.path";
/// 재료로 싣는 본문 절.
pub const MATERIAL_SECTIONS: [&str; 3] = ["## 목표", "## 결정", "## 완료 조건"];
/// 분류 후보 신호(선언 차례).
pub const CATEGORY_SIGNALS: [(&str, &[&str]); 4] = [
    ("Added", &["신설", "추가", "도입"]),
    ("Changed", &["교체", "변경", "개편", "전환"]),
    ("Removed", &["폐지", "제거", "삭제"]),
    ("Fixed", &["결함", "버그", "오류", "회귀"]),
];
/// 채택자 영향 줄 신호.
pub const ADOPTER_SIGNALS: [&str; 7] = ["채택자", "마이그레이션", "기본값", "호환", "폐지", "출하", "업그레이드"];
/// 인용 상한.
pub const ADOPTER_QUOTE_MAX: usize = 5;
const DONE_DIR: &str = "done";
const TICKET_GLOB: &str = "T-*.md";
const EMPTY_MARK: &str = "(없음)";
const CATEGORY_JOIN: &str = " · ";
const QUOTE_LEAD: [char; 4] = ['-', '*', '+', ' '];

/// 완료 티켓 하나의 재료 블록.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Material {
    pub ticket: String,
    pub title: String,
    /// `completed_at` 의 Python `str()`.
    pub completed_at: String,
    pub categories: Vec<&'static str>,
    pub adopter_quotes: Vec<String>,
    pub sections: Vec<(&'static str, String)>,
}

/// `home.local_dir.parent.parent` — 소유 PM 홈 뿌리(풀지 않은 값).
fn owner_root(home: &Home) -> PathBuf {
    home.local_dir.parent().and_then(Path::parent).map_or_else(|| home.local_dir.clone(), Path::to_path_buf)
}

/// `code_checkout(home, conf)` — rev 를 풀 코드 체크아웃. 빈 값·폴더 아님은 거절, 대여 슬롯이면 `.git` 확인(git 0회).
pub fn code_checkout(owner: &Home, conf: &[(String, String)]) -> Result<PathBuf, PmError> {
    let pm_home = owner_root(owner);
    let raw = conf.iter().rev().find(|(key, _)| key == UPSTREAM_KEY).map_or("", |(_, value)| py_strip(value));
    if raw.is_empty() {
        return Err(PmError::Reject(format!(
            "코드 체크아웃을 해소하지 못했습니다 — {}/.project_manager/local.conf 의 `{UPSTREAM_KEY}=` 가 비어 있습니다",
            display(&pm_home)
        )));
    }
    let given = Path::new(raw);
    let path = if given.is_absolute() { given.to_path_buf() } else { pm_home.join(given) };
    let resolved = resolve_lenient(&path)?;
    if !crate::fs::is_dir(&resolved).map_err(EngineError::from)? {
        return Err(PmError::Reject(format!(
            "코드 체크아웃이 로컬 디렉터리가 아닙니다: {raw} — rev 시각은 로컬 체크아웃에서만 해소합니다(`{UPSTREAM_KEY}=` 를 코드 체크아웃 경로로 두세요)"
        )));
    }
    slot_worktree_at(&resolved).map_err(|error| match error {
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()).into(),
        SlotOpError::Pm(error) => error,
    })?;
    Ok(resolved)
}

/// `since_instant(checkout, rev)` — `--since` 의 태그·rev 를 그 커밋 시각으로.
pub fn since_instant(ctx: &Ctx, checkout: &Path, rev: &str) -> Result<RecordInstant, PmError> {
    let output = ctx.git.run(checkout, &["log", "-1", "--format=%cI", rev], &[], None).map_err(EngineError::from)?;
    if output.code != 0 {
        return Err(PmError::Reject(format!("rev 를 해소하지 못했습니다: {rev} (체크아웃 {}) — {}", display(checkout), py_strip(&output.stderr))));
    }
    let raw = py_strip(&output.stdout);
    parse_record_timestamp(raw).ok_or_else(|| {
        PmError::Reject(format!("시각을 읽지 못했습니다: rev {rev} (체크아웃 {}) → {}", display(checkout), py_repr_str(raw)))
    })
}

/// `_changelog_instant(value, source=)` — YAML 시각은 그대로(시간대 없음은 UTC), 글은 기록 시각 판독, 그 밖은 거절.
fn completion_instant(value: &Value, source: &str) -> Result<RecordInstant, PmError> {
    let parsed = match value {
        Value::DateTime(datetime) => Some(record_instant_from_yaml(datetime)),
        Value::Str(text) => parse_record_timestamp(text),
        _ => None,
    };
    parsed.ok_or_else(|| PmError::Reject(format!("시각을 읽지 못했습니다: {source} → {}", py_repr(value))))
}

/// `_changelog_required(value, field=, path=)` — `str(value or "").strip()` 이 비면 거절.
fn required(value: &Value, field: &str, path: &Path) -> Result<String, PmError> {
    let text = if value.truthy() { py_str(value) } else { String::new() };
    let text = py_strip(&text);
    if text.is_empty() {
        return Err(PmError::Reject(format!("완료 티켓의 `{field}` 가 비어 있습니다: {}", display(path))));
    }
    Ok(text.to_string())
}

/// `_changelog_section_text(body, heading, path=)` — 절 본문(줄 끝 공백을 지워 이음). 없거나 비면 거절.
fn material_section(body: &str, heading: &str, path: &Path) -> Result<String, PmError> {
    let section = section_text(body, heading, false).unwrap_or_default();
    let lines: Vec<&str> = py_splitlines(section.trim_matches('\n'), false).into_iter().map(py_rstrip).collect();
    let text = lines.join("\n").trim_matches('\n').to_string();
    if text.is_empty() {
        return Err(PmError::Reject(format!("완료 티켓의 `{heading}` 절이 없거나 비어 있습니다: {}", display(path))));
    }
    Ok(text)
}

/// `_changelog_categories(text)`.
fn categories(text: &str) -> Vec<&'static str> {
    CATEGORY_SIGNALS.iter().filter(|(_, signals)| signals.iter().any(|signal| text.contains(signal))).map(|(label, _)| *label).collect()
}

/// `_changelog_adopter_quotes(text)` — 앞 `-*+ ` 와 공백을 뗀 줄 가운데 신호가 든 것(상한까지).
fn adopter_quotes(text: &str) -> Vec<String> {
    let mut quotes = Vec::new();
    for line in py_splitlines(text, false) {
        let stripped = py_strip(py_strip(line).trim_start_matches(QUOTE_LEAD));
        if stripped.is_empty() {
            continue;
        }
        if ADOPTER_SIGNALS.iter().any(|signal| stripped.contains(signal)) {
            quotes.push(stripped.to_string());
        }
        if quotes.len() >= ADOPTER_QUOTE_MAX {
            break;
        }
    }
    quotes
}

fn field<'a>(fm: &'a Value, key: &str) -> &'a Value {
    const NULL: &Value = &Value::Null;
    fm.get(key).unwrap_or(NULL)
}

/// `materials_since(home, since=)` — `since` 뒤에 완료된 done 티켓의 재료(완료 시각, 티켓 차례). 완료 티켓 읽기 실패(머리말
/// YAML 오류 포함)는 엔진 오류다.
pub fn materials_since(owner: &Home, since: RecordInstant) -> Result<Vec<Material>, PmError> {
    let mut materials: Vec<(RecordInstant, Material)> = Vec::new();
    for path in sorted_glob(&tickets_dir(owner).join(DONE_DIR), TICKET_GLOB)? {
        let (fm, body) = load_ticket(&path).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
        let completed_value = field(&fm, "completed_at");
        let completed = completion_instant(completed_value, &format!("완료 티켓 `completed_at`: {}", display(&path)))?;
        if completed <= since {
            continue;
        }
        let mut sections = Vec::new();
        for heading in MATERIAL_SECTIONS {
            let label = py_strip(heading.trim_start_matches("## "));
            sections.push((label, material_section(&body, heading, &path)?));
        }
        let joined = sections.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("\n");
        let material = Material {
            ticket: required(field(&fm, "id"), "id", &path)?,
            title: required(field(&fm, "title"), "title", &path)?,
            completed_at: py_str(completed_value),
            categories: categories(&joined),
            adopter_quotes: adopter_quotes(&joined),
            sections,
        };
        materials.push((completed, material));
    }
    materials.sort_by(|a, b| (a.0, &a.1.ticket).cmp(&(b.0, &b.1.ticket)));
    Ok(materials.into_iter().map(|(_, material)| material).collect())
}

/// `render_materials(materials)` — 재료가 없으면 빈 글.
pub fn render_materials(materials: &[Material]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for material in materials {
        lines.push(format!("## {} — {}", material.ticket, material.title));
        lines.push(format!("- 완료: {}", material.completed_at));
        let categories = if material.categories.is_empty() { EMPTY_MARK.to_string() } else { material.categories.join(CATEGORY_JOIN) };
        lines.push(format!("- 분류 후보: {categories}"));
        if material.adopter_quotes.is_empty() {
            lines.push(format!("- 채택자 영향 인용: {EMPTY_MARK}"));
        } else {
            lines.push("- 채택자 영향 인용:".into());
            lines.extend(material.adopter_quotes.iter().map(|quote| format!("  - {quote}")));
        }
        for (label, text) in &material.sections {
            lines.push(format!("- 근거 · {label}:"));
            lines.extend(py_splitlines(text, false).into_iter().map(|line| if line.is_empty() { String::new() } else { format!("  {line}") }));
        }
        lines.push(String::new());
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.join("\n") + "\n"
}

// ── 완료 시각 읽기 ──

/// UTC 마이크로초. 순서가 시각 순서다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordInstant(i64);

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
const MAX_FRACTION_DIGITS: usize = 6;

fn digits(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn instant(year: i32, month: u32, day: u32, clock: (u32, u32, u32), micro: u32, offset_minutes: i32) -> RecordInstant {
    let (hour, minute, second) = clock;
    let days = days_from_civil(i64::from(year), month, day);
    let seconds = days * SECONDS_PER_DAY + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second) - i64::from(offset_minutes) * 60;
    RecordInstant(seconds * MICROS_PER_SECOND + i64::from(micro))
}

/// `±HH:MM` 의 분(없으면 0, `Z` 도 0). 그 밖의 꼴은 None.
fn offset_minutes(text: &str) -> Option<i32> {
    if text.is_empty() || text == "Z" {
        return Some(0);
    }
    let (sign, rest) = match text.as_bytes().first() {
        Some(b'+') => (1, &text[1..]),
        Some(b'-') => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let (hours, minutes) = (digits(hours)?, digits(minutes)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * i32::try_from(hours * 60 + minutes).ok()?)
}

/// 기록 시각 글 → 시각. 받는 꼴은 엔진이 쓰는 꼴과 git `%cI` 다: `YYYY-MM-DDTHH:MM:SS[.f{1..6}]` 뒤 `Z`·`±HH:MM`·없음(없음은
/// UTC). 그 밖(날짜만, 주 표기, 소수 7자리, `+0900`, `+09`, 쉼표 소수)은 None.
fn parse_record_timestamp(text: &str) -> Option<RecordInstant> {
    if !text.is_ascii() || text.len() < 19 {
        return None;
    }
    let (date, rest) = text.split_at(10);
    let date_parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = date_parts.as_slice() else { return None };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (year, month, day) = (i32::try_from(digits(year)?).ok()?, digits(month)?, digits(day)?);
    if year < 1 || !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let rest = rest.strip_prefix('T')?;
    if rest.len() < 8 {
        return None;
    }
    let (clock, rest) = rest.split_at(8);
    let clock_parts: Vec<&str> = clock.split(':').collect();
    let [hour, minute, second] = clock_parts.as_slice() else { return None };
    if hour.len() != 2 || minute.len() != 2 || second.len() != 2 {
        return None;
    }
    let (hour, minute, second) = (digits(hour)?, digits(minute)?, digits(second)?);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let (micro, zone) = match rest.strip_prefix('.') {
        Some(fraction_and_zone) => {
            let width = fraction_and_zone.bytes().take_while(u8::is_ascii_digit).count();
            if width == 0 || width > MAX_FRACTION_DIGITS {
                return None;
            }
            let (fraction, zone) = fraction_and_zone.split_at(width);
            let scale = 10u32.pow(u32::try_from(MAX_FRACTION_DIGITS - width).ok()?);
            (digits(fraction)? * scale, zone)
        }
        None => (0, rest),
    };
    let offset = offset_minutes(zone)?;
    Some(instant(year, month, day, (hour, minute, second), micro, offset))
}

/// YAML 시각 값(`completed_at` 이 따옴표 없는 시각일 때) → 시각. 시간대 없음은 UTC 로 읽는다.
fn record_instant_from_yaml(value: &DateTime) -> RecordInstant {
    instant(
        value.year,
        value.month,
        value.day,
        (value.hour, value.minute, value.second),
        value.microsecond,
        value.tz_offset_minutes.unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const GOOD_BODY: &str = "\n# 제목\n\n## 목표\n새 명령 신설과 옛 옵션 폐지.\n- 채택자는 마이그레이션이 필요 없다\n\n## 결정\n- 기본값 교체\n- 결함 고침\n\n## 완료 조건 (Definition of Done)\n- [ ] 출하\n";

    fn make_home() -> (TempDir, Home) {
        let dir = TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager/board/tickets/done")).unwrap();
        let home = crate::paths::home_at(dir.path(), None, Some(&dir.path().join(".project_manager/board"))).unwrap();
        (dir, home)
    }

    fn done(home: &Home, id: &str, completed: &str, title: &str, body: &str) -> PathBuf {
        let path = tickets_dir(home).join("done").join(format!("{id}-t.md"));
        std::fs::write(&path, format!("---\nid: {id}\ntitle: {title}\nstatus: done\ncompleted_at: {completed}\n---\n{body}")).unwrap();
        path
    }

    fn at(text: &str) -> RecordInstant {
        parse_record_timestamp(text).unwrap()
    }

    fn refusal(result: Result<Vec<Material>, PmError>) -> String {
        match result {
            Err(PmError::Reject(text)) => text,
            other => panic!("거절이 아님: {other:?}"),
        }
    }

    /// `test_material_block_carries_id_title_instant_and_source_sections`·`…lists_category_candidates_without_deciding`·
    /// `…quotes_adopter_impact_lines` — 블록 한 덩이(Python 렌더와 같은 바이트).
    #[test]
    fn material_block_bytes() {
        let (_dir, home) = make_home();
        done(&home, "T-0004", "'2026-12-10T10:00:00+00:00'", "넷째", GOOD_BODY);
        let materials = materials_since(&home, at("2026-01-01T00:00:00+00:00")).unwrap();
        assert_eq!(
            render_materials(&materials),
            "## T-0004 — 넷째\n- 완료: 2026-12-10T10:00:00+00:00\n- 분류 후보: Added · Changed · Removed · Fixed\n- 채택자 영향 인용:\n  - 새 명령 신설과 옛 옵션 폐지.\n  - 채택자는 마이그레이션이 필요 없다\n  - 기본값 교체\n  - [ ] 출하\n- 근거 · 목표:\n  새 명령 신설과 옛 옵션 폐지.\n  - 채택자는 마이그레이션이 필요 없다\n- 근거 · 결정:\n  - 기본값 교체\n  - 결함 고침\n- 근거 · 완료 조건:\n  - [ ] 출하\n\n"
        );
    }

    /// `test_material_block_marks_absent_fields_instead_of_omitting_them` — 후보·인용이 없으면 `(없음)`, 빈 줄은 빈 줄.
    #[test]
    fn absent_fields_are_marked() {
        let (_dir, home) = make_home();
        done(&home, "T-0001", "2026-12-09T10:00:00Z", "'둘째: 티켓'", "\n## 목표\n있음\n\n둘째 문단  \n## 결정\n정함\n## 완료 조건\n- x\n");
        let rendered = render_materials(&materials_since(&home, at("2026-01-01T00:00:00Z")).unwrap());
        assert_eq!(
            rendered,
            "## T-0001 — 둘째: 티켓\n- 완료: 2026-12-09 10:00:00+00:00\n- 분류 후보: (없음)\n- 채택자 영향 인용: (없음)\n- 근거 · 목표:\n  있음\n\n  둘째 문단\n- 근거 · 결정:\n  정함\n- 근거 · 완료 조건:\n  - x\n\n"
        );
        assert_eq!(render_materials(&[]), "");
    }

    /// `test_material_selects_only_completions_after_the_rev_instant`·`…excludes_a_completion_at_the_rev_instant_itself`·
    /// `…orders_blocks_by_completion_instant`·`…is_empty_and_successful_when_no_ticket_completed_in_the_span`.
    #[test]
    fn span_boundary_and_order() {
        let (_dir, home) = make_home();
        done(&home, "T-0004", "'2026-12-10T10:00:00+00:00'", "넷", GOOD_BODY);
        done(&home, "T-0001", "2026-12-09T10:00:00Z", "하나", GOOD_BODY);
        done(&home, "T-0006", "'2025-12-09T10:00:00+00:00'", "여섯", GOOD_BODY);
        done(&home, "T-0002", "'2026-12-10T19:00:00+09:00'", "둘", GOOD_BODY);
        let ids = |since: &str| materials_since(&home, at(since)).unwrap().into_iter().map(|material| material.ticket).collect::<Vec<_>>();
        assert_eq!(ids("2026-01-01T00:00:00Z"), ["T-0001", "T-0002", "T-0004"]);
        assert_eq!(ids("2026-12-09T10:00:00Z"), ["T-0002", "T-0004"]);
        assert_eq!(ids("2026-12-10T10:00:00Z"), Vec::<String>::new());
        assert_eq!(ids("2027-01-01T00:00:00Z"), Vec::<String>::new());
    }

    /// `test_material_refuses_a_done_ticket_without_a_readable_completion`(D11 꼴 포함)·`…without_a_title`·`…missing_a_source_section`·
    /// `…that_cannot_be_parsed` — 그 경로를 적고 멈춘다.
    #[test]
    fn refusals_name_the_path() {
        let since = at("2026-01-01T00:00:00Z");
        let cases = [
            ("'not a time'", "x", GOOD_BODY, "시각을 읽지 못했습니다: 완료 티켓 `completed_at`: {P} → 'not a time'"),
            ("2026-12-10", "x", GOOD_BODY, "시각을 읽지 못했습니다: 완료 티켓 `completed_at`: {P} → datetime.date(2026, 12, 10)"),
            ("'2026-12-10T10:00:00+0900'", "x", GOOD_BODY, "시각을 읽지 못했습니다: 완료 티켓 `completed_at`: {P} → '2026-12-10T10:00:00+0900'"),
            ("'2026-12-10T10:00:00+00:00'", "''", GOOD_BODY, "완료 티켓의 `title` 가 비어 있습니다: {P}"),
            ("'2026-12-10T10:00:00+00:00'", "x", "\n## 목표\n있음\n\n## 완료 조건\n- x\n", "완료 티켓의 `## 결정` 절이 없거나 비어 있습니다: {P}"),
            ("'2026-12-10T10:00:00+00:00'", "x", "\n## 목표\n\n## 결정\nd\n## 완료 조건\n- x\n", "완료 티켓의 `## 목표` 절이 없거나 비어 있습니다: {P}"),
        ];
        for (completed, title, body, expected) in cases {
            let (_dir, home) = make_home();
            let path = done(&home, "T-0004", completed, title, body);
            assert_eq!(refusal(materials_since(&home, since)), expected.replace("{P}", &display(&path)));
        }
        let (_dir, home) = make_home();
        std::fs::write(tickets_dir(&home).join("done/T-0007-t.md"), "---\nid: [\n---\n").unwrap();
        match materials_since(&home, since) {
            Err(PmError::Engine(error)) => assert_eq!(error.kind, "YAML 오류", "{error:?}"),
            other => panic!("엔진 오류가 아님: {other:?}"),
        }
        let (_dir, home) = make_home();
        std::fs::write(tickets_dir(&home).join("done/T-0008-t.md"), "---\ntitle: x\ncompleted_at: '2026-12-10T10:00:00Z'\n---\n".to_string() + GOOD_BODY).unwrap();
        assert!(refusal(materials_since(&home, since)).starts_with("완료 티켓의 `id` 가 비어 있습니다: "));
    }

    /// `upstream.path` 빈 값·폴더 아님(E09·E10·E11), 상대 경로는 소유 홈 기준.
    #[test]
    fn checkout_refusals() {
        let (dir, home) = make_home();
        let conf = |value: &str| vec![(UPSTREAM_KEY.to_string(), value.to_string())];
        let text = |result: Result<PathBuf, PmError>| match result {
            Err(PmError::Reject(text)) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            text(code_checkout(&home, &conf("  "))),
            format!("코드 체크아웃을 해소하지 못했습니다 — {}/.project_manager/local.conf 의 `upstream.path=` 가 비어 있습니다", display(dir.path()))
        );
        assert_eq!(text(code_checkout(&home, &[])), text(code_checkout(&home, &conf(""))));
        assert!(text(code_checkout(&home, &conf("relative/none"))).starts_with("코드 체크아웃이 로컬 디렉터리가 아닙니다: relative/none — "));
        std::fs::create_dir_all(dir.path().join("code")).unwrap();
        assert_eq!(code_checkout(&home, &conf("code")).unwrap(), resolve_lenient(&dir.path().join("code")).unwrap());
    }

    /// 받는 꼴은 엔진이 쓰는 꼴과 git `%cI` 뿐이고, `+09:00` 은 UTC 로 옮겨 순서를 정한다.
    #[test]
    fn record_timestamp_accepts_engine_and_git_forms_only() {
        let base = parse_record_timestamp("2026-12-10T10:00:00+00:00").unwrap();
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00Z"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T19:00:00+09:00"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T05:30:00-04:30"), Some(base));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00.5+00:00"), Some(RecordInstant(base.0 + 500_000)));
        assert_eq!(parse_record_timestamp("2026-12-10T10:00:00.123456Z"), Some(RecordInstant(base.0 + 123_456)));
        assert!(parse_record_timestamp("2026-12-10T10:00:00.000001Z").unwrap() > base);
        assert!(parse_record_timestamp("2026-12-10T10:00:00+09:00").unwrap() < base);
        assert_eq!(parse_record_timestamp("1970-01-01T00:00:01Z"), Some(RecordInstant(1_000_000)));
        for rejected in [
            "2026-12-10", "2026-W50-4", "2026-12-10T10:00:00.1234567+00:00", "2026-12-10T10:00:00+0900", "2026-12-10T10:00:00+09",
            "2026-12-10T10:00:00,5", "2026-12-10 10:00:00", "2026-02-30T10:00:00", "2026-12-10T24:00:00", "2026-12-10T10:00",
            "2026-12-10T10:00:00+24:00", "", "garbage", "２026-12-10T10:00:00", "2026-12-10T10:00:00.", "2026-12-10T10:00:00Zx",
        ] {
            assert_eq!(parse_record_timestamp(rejected), None, "{rejected}");
        }
        assert!(parse_record_timestamp("2024-02-29T00:00:00").is_some() && parse_record_timestamp("2025-02-29T00:00:00").is_none());
        let yaml = DateTime {
            year: 2026, month: 12, day: 10, hour: 19, minute: 0, second: 0, microsecond: 0, tz_offset_minutes: Some(540),
        };
        assert_eq!(record_instant_from_yaml(&yaml), base);
        assert_eq!(record_instant_from_yaml(&DateTime { hour: 10, tz_offset_minutes: None, ..yaml }), base);
    }
}
