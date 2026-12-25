//! 접두(prefix) 명령의 순수 규칙 (Python `cli/board_prefix.py` 와 `app/areas_registry.py` 의 글·맵 몫).
//!
//! rename·merge 맵, 충돌 판정, 접두 인자 해석, 목록 줄, 거절 글을 만든다. 글 속의 번호는 `rename_rules` 가 고친다.

use crate::exit::EngineError;
use crate::ticket_rules::{fold_key, ticket_id_number, ticket_prefix, validate_prefix};

/// 무접두 네임스페이스의 표기(`_NO_PREFIX_LABEL`).
pub const NO_PREFIX_LABEL: &str = "none";
/// 접두 인자의 예약어(`_PREFIX_RESERVED`, 대소문자 무관).
const PREFIX_RESERVED: [&str; 1] = ["none"];
/// 충돌 안내에 싣는 견본 수.
pub const SAMPLE_LIMIT: usize = 5;

/// 접두 스캔이 모은 티켓 하나(`_scan_prefix_tickets` 의 레코드에서 경로·상태를 뺀 몫).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixTicket {
    pub id: String,
    pub num: u64,
    pub prefix: Option<String>,
    pub created: String,
}

/// 옛 ID → 새 ID. Python dict 처럼 삽입 순서를 지키고 같은 키는 값만 바꾼다.
pub type IdMap = Vec<(String, String)>;

/// `id_map[old] = new`.
pub fn map_insert(map: &mut IdMap, old: &str, new: String) {
    match map.iter_mut().find(|(key, _)| key == old) {
        Some((_, value)) => *value = new,
        None => map.push((old.to_string(), new)),
    }
}

/// `id_map.get(old)`.
pub fn map_get<'a>(map: &'a IdMap, old: &str) -> Option<&'a str> {
    map.iter().find(|(key, _)| key == old).map(|(_, value)| value.as_str())
}

/// `_format_ticket_id` — 접두가 있으면 `T-<p>-NNN`(최소 3자리), 없거나 빈 글이면 `T-NNNN`(최소 4자리).
pub fn format_ticket_id(prefix: Option<&str>, num: u64) -> String {
    match prefix.filter(|p| !p.is_empty()) {
        Some(prefix) => format!("T-{prefix}-{num:03}"),
        None => format!("T-{num:04}"),
    }
}

/// `_parse_prefix_arg` — 예약어 `none`(대소문자 무관)은 무접두(None).
pub fn parse_prefix_arg(raw: &str) -> Option<String> {
    (!PREFIX_RESERVED.contains(&raw.to_lowercase().as_str())).then(|| raw.to_string())
}

/// `_validate_dst_prefix` — 대상 접두 형식 위반 글. 무접두는 늘 받는다.
pub fn validate_dst_prefix(raw: &str, parsed: Option<&str>) -> Option<String> {
    parsed.and_then(|_| validate_prefix(raw))
}

/// `_rename_map` — 원본 접두(대소문자 접어 비교)의 티켓을 대상 접두로, 번호는 그대로.
pub fn rename_map(src: Option<&str>, dst: Option<&str>, tickets: &[PrefixTicket]) -> IdMap {
    let src_key = fold_key(src);
    let mut map = IdMap::new();
    for ticket in tickets.iter().filter(|t| fold_key(t.prefix.as_deref()) == src_key) {
        let new_id = format_ticket_id(dst, ticket.num);
        if new_id != ticket.id {
            map_insert(&mut map, &ticket.id, new_id);
        }
    }
    map
}

/// 원본 접두의 접은 값 → 목록 자리(Python dict 내포: 같은 값은 뒤 자리).
fn source_index(sources: &[Option<String>]) -> Vec<(Option<String>, usize)> {
    let mut index: Vec<(Option<String>, usize)> = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        let key = fold_key(source.as_deref());
        match index.iter_mut().find(|(k, _)| *k == key) {
            Some((_, slot)) => *slot = i,
            None => index.push((key, i)),
        }
    }
    index
}

fn source_position(index: &[(Option<String>, usize)], prefix: Option<&str>) -> Option<usize> {
    let key = fold_key(prefix);
    index.iter().find(|(k, _)| *k == key).map(|(_, i)| *i)
}

/// `_merge_append_map` — 원본 티켓을 `(created, 원본 자리, 번호)` 순으로 대상 최대 번호 뒤에 다시 매긴다.
pub fn merge_append_map(sources: &[Option<String>], into: Option<&str>, tickets: &[PrefixTicket]) -> IdMap {
    let index = source_index(sources);
    let start = tickets.iter().filter(|t| t.prefix.as_deref() == into).map(|t| t.num).max().unwrap_or(0);
    let mut ordered: Vec<(&PrefixTicket, usize)> = tickets
        .iter()
        .filter_map(|t| source_position(&index, t.prefix.as_deref()).map(|position| (t, position)))
        .collect();
    ordered.sort_by(|(a, ai), (b, bi)| (&a.created, ai, a.num).cmp(&(&b.created, bi, b.num)));
    let mut map = IdMap::new();
    for (offset, (ticket, _)) in ordered.iter().enumerate() {
        // Python `enumerate(start=start + 1)` — 큰 정수로 이어진다. u64 끝에서는 같은 끝 값에 머문다(티켓 수만큼 남지 않는 경우는 없다).
        let new_id = format_ticket_id(into, start.saturating_add(offset as u64 + 1));
        if new_id != ticket.id {
            map_insert(&mut map, &ticket.id, new_id);
        }
    }
    map
}

/// `_merge_reorder_map` — 대상과 원본 전체를 `(created, 묶음, 번호)` 순으로 1부터 다시 매긴다(대상 묶음이 먼저).
pub fn merge_reorder_map(sources: &[Option<String>], into: Option<&str>, tickets: &[PrefixTicket]) -> IdMap {
    let index = source_index(sources);
    let mut involved: Vec<(&PrefixTicket, i64)> = tickets
        .iter()
        .filter_map(|t| {
            if t.prefix.as_deref() == into {
                Some((t, -1))
            } else {
                source_position(&index, t.prefix.as_deref()).map(|position| (t, position as i64))
            }
        })
        .collect();
    involved.sort_by(|(a, ag), (b, bg)| (&a.created, ag, a.num).cmp(&(&b.created, bg, b.num)));
    let mut map = IdMap::new();
    for (offset, (ticket, _)) in involved.iter().enumerate() {
        let new_id = format_ticket_id(into, offset as u64 + 1);
        if new_id != ticket.id {
            map_insert(&mut map, &ticket.id, new_id);
        }
    }
    map
}

/// `_collision_key` — `(접은 접두, 번호)`, 번호를 못 읽으면 ID 글 그대로.
#[derive(PartialEq, Eq)]
enum CollisionKey {
    Number(Option<String>, u64),
    Raw(String),
}

fn collision_key(tid: &str) -> Result<CollisionKey, EngineError> {
    Ok(match ticket_id_number(tid)? {
        Some(num) => CollisionKey::Number(fold_key(ticket_prefix(tid).as_deref()), num),
        None => CollisionKey::Raw(tid.to_string()),
    })
}

/// `_detect_collisions` — 맵을 적용한 뒤 같은 논리 ID 로 떨어지는 최종 ID 들(정렬, 중복 없음).
pub fn detect_collisions(id_map: &IdMap, all_ids: &[String]) -> Result<Vec<String>, EngineError> {
    let mut unique: Vec<&String> = all_ids.iter().collect();
    unique.sort();
    unique.dedup();
    let mut seen: Vec<(CollisionKey, Vec<String>)> = Vec::new();
    for current in unique {
        let final_id = map_get(id_map, current).unwrap_or(current).to_string();
        let key = collision_key(&final_id)?;
        match seen.iter_mut().find(|(k, _)| *k == key) {
            Some((_, finals)) => finals.push(final_id),
            None => seen.push((key, vec![final_id])),
        }
    }
    let mut duplicates: Vec<String> = seen.into_iter().filter(|(_, finals)| finals.len() > 1).flat_map(|(_, f)| f).collect();
    duplicates.sort();
    duplicates.dedup();
    Ok(duplicates)
}

/// 접두 버킷 하나 — 접두(None 은 무접두)와 `(번호, 발행 ID)` 목록.
pub type PrefixBucket = (Option<String>, Vec<(u64, String)>);

/// `cmd_prefix_list` 의 줄 — 무접두 먼저, 그다음 접두 이름 순. 버킷이 없으면 `(no tickets)`.
pub fn prefix_list_lines(buckets: &[PrefixBucket]) -> Vec<String> {
    if buckets.is_empty() {
        return vec!["(no tickets)".to_string()];
    }
    let mut ordered: Vec<&PrefixBucket> = buckets.iter().collect();
    ordered.sort_by(|(a, _), (b, _)| (a.is_some(), a.as_deref().unwrap_or("")).cmp(&(b.is_some(), b.as_deref().unwrap_or(""))));
    let mut lines = vec![format!("  {:<16}{:>6}  범위(min ~ max)", "prefix", "count")];
    for (prefix, entries) in ordered {
        let mut entries = entries.clone();
        entries.sort();
        let (low, high) = (&entries[0].1, &entries[entries.len() - 1].1);
        let label = prefix.as_deref().unwrap_or(NO_PREFIX_LABEL);
        let range = if low == high { low.clone() } else { format!("{low} ~ {high}") };
        lines.push(format!("  {label:<16}{:>6}  {range}", entries.len()));
    }
    lines
}

/// 견본 — 앞 다섯을 `, ` 로 잇고 더 있으면 ` …`.
pub fn sample_with_ellipsis(items: &[String]) -> String {
    let mut sample = items.iter().take(SAMPLE_LIMIT).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > SAMPLE_LIMIT {
        sample.push_str(" …");
    }
    sample
}

/// `_UNREADABLE_SCAN_BLOCK` — ID 를 다시 매기는 명령의 못 읽은 티켓 거절.
pub fn unreadable_scan_block(op: &str, count: usize, sample: &str) -> String {
    format!(
        "[중단] {op}: 읽지 못한 티켓 {count}건이 있어 ID 유일성을 판정할 수 없다 — {sample}\n  · 못 본 ID 는 곧 clobber 다 — 유일성 검사와 번호 이어붙이기(`start=max(...)`)가 그 ID 를 모른 채 전진해 다른 티켓을 그 위에 덮어쓴다.\n  · 위 경고의 frontmatter 오류를 고친 뒤 다시 실행하라. 조회 명령(`list`·`prefix list`·`lint`)은 그 티켓만 빼고 계속 동작한다."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> IdMap {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn format_and_parse() {
        assert_eq!(format_ticket_id(Some("abc"), 7), "T-abc-007");
        assert_eq!(format_ticket_id(None, 7), "T-0007");
        assert_eq!(format_ticket_id(Some(""), 12345), "T-12345");
        assert_eq!(parse_prefix_arg("NONE"), None);
        assert_eq!(parse_prefix_arg("abc").as_deref(), Some("abc"));
    }

    fn t(id: &str, num: u64, prefix: Option<&str>, created: &str) -> PrefixTicket {
        PrefixTicket { id: id.into(), num, prefix: prefix.map(str::to_string), created: created.into() }
    }

    fn ids(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn src(items: &[&str]) -> Vec<Option<String>> {
        items.iter().map(|s| Some(s.to_string())).collect()
    }

    // Python `test_board_prefix_cli.py` 순수 함수 시험(이름 그대로).
    #[test]
    fn format_ticket_id_none_is_four_digit() {
        assert_eq!(format_ticket_id(None, 5), "T-0005");
    }

    #[test]
    fn format_ticket_id_prefix_is_three_digit() {
        assert_eq!(format_ticket_id(Some("foo"), 5), "T-foo-005");
    }

    #[test]
    fn parse_prefix_arg_none_reserved() {
        assert_eq!(parse_prefix_arg("none"), None);
        assert_eq!(parse_prefix_arg("foo").as_deref(), Some("foo"));
    }

    #[test]
    fn rename_map_preserves_number() {
        let tickets = [t("T-foo-001", 1, Some("foo"), "2026-01-01"), t("T-foo-012", 12, Some("foo"), "2026-01-02"), t("T-0009", 9, None, "2026-01-03")];
        assert_eq!(rename_map(Some("foo"), Some("bar"), &tickets), map(&[("T-foo-001", "T-bar-001"), ("T-foo-012", "T-bar-012")]));
    }

    #[test]
    fn rename_map_to_none_reformats_width() {
        assert_eq!(rename_map(Some("foo"), None, &[t("T-foo-007", 7, Some("foo"), "x")]), map(&[("T-foo-007", "T-0007")]));
    }

    #[test]
    fn rename_map_none_to_prefix() {
        assert_eq!(rename_map(None, Some("foo"), &[t("T-0007", 7, None, "x")]), map(&[("T-0007", "T-foo-007")]));
    }

    #[test]
    fn merge_append_map_appends_after_target_max_in_created_order() {
        let tickets = [
            t("T-0001", 1, None, "2026-01-01"),
            t("T-0002", 2, None, "2026-01-02"),
            t("T-foo-001", 1, Some("foo"), "2026-06-10"),
            t("T-foo-002", 2, Some("foo"), "2026-06-05"),
        ];
        assert_eq!(merge_append_map(&src(&["foo"]), None, &tickets), map(&[("T-foo-002", "T-0003"), ("T-foo-001", "T-0004")]));
    }

    #[test]
    fn merge_append_tiebreak_preserves_existing_order() {
        let tickets = [t("T-0005", 5, None, "2026-01-01"), t("T-foo-002", 2, Some("foo"), "2026-06-01"), t("T-foo-001", 1, Some("foo"), "2026-06-01")];
        assert_eq!(merge_append_map(&src(&["foo"]), None, &tickets), map(&[("T-foo-001", "T-0006"), ("T-foo-002", "T-0007")]));
    }

    #[test]
    fn merge_append_multi_source_interleaves_by_created() {
        let tickets = [
            t("T-0001", 1, None, "2026-01-01"),
            t("T-a-001", 1, Some("a"), "2026-06-03"),
            t("T-b-001", 1, Some("b"), "2026-06-01"),
            t("T-a-002", 2, Some("a"), "2026-06-05"),
        ];
        assert_eq!(
            merge_append_map(&src(&["a", "b"]), None, &tickets),
            map(&[("T-b-001", "T-0002"), ("T-a-001", "T-0003"), ("T-a-002", "T-0004")])
        );
    }

    #[test]
    fn merge_reorder_map_renumbers_all_from_one() {
        let tickets = [t("T-0009", 9, None, "2026-06-04"), t("T-foo-001", 1, Some("foo"), "2026-06-01"), t("T-foo-002", 2, Some("foo"), "2026-06-08")];
        assert_eq!(
            merge_reorder_map(&src(&["foo"]), None, &tickets),
            map(&[("T-foo-001", "T-0001"), ("T-0009", "T-0002"), ("T-foo-002", "T-0003")])
        );
    }

    #[test]
    fn detect_collisions_flags_duplicate_final_id() {
        assert_eq!(detect_collisions(&map(&[("T-foo-003", "T-bar-003")]), &ids(&["T-foo-003", "T-bar-003"])).unwrap(), ids(&["T-bar-003"]));
    }

    #[test]
    fn detect_collisions_none_when_unique() {
        let id_map = map(&[("T-foo-001", "T-bar-001"), ("T-foo-002", "T-bar-002")]);
        assert!(detect_collisions(&id_map, &ids(&["T-foo-001", "T-foo-002"])).unwrap().is_empty());
    }

    #[test]
    fn detect_collisions_normalizes_zero_pad_width() {
        assert_eq!(detect_collisions(&map(&[("T-foo-001", "T-001")]), &ids(&["T-foo-001", "T-0001"])).unwrap(), ids(&["T-0001", "T-001"]));
    }

    /// `_collision_key` 는 비공개라 그 유일한 쓰는 곳 `detect_collisions` 로 본다 — 폭 무관 같은 키, 번호 못 읽는 ID 는 글 그대로.
    #[test]
    fn collision_key_normalizes_prefix_and_number() {
        assert!(collision_key("T-001").unwrap() == collision_key("T-0001").unwrap());
        assert!(collision_key("T-foo-007").unwrap() == CollisionKey::Number(Some("foo".into()), 7));
        assert!(collision_key("garbage").unwrap() == CollisionKey::Raw("garbage".into()));
    }

    #[test]
    fn collision_key_folds_prefix_case() {
        assert!(collision_key("T-AAA-001").unwrap() == collision_key("T-aaa-001").unwrap());
        assert!(collision_key("T-AAA-001").unwrap() == CollisionKey::Number(Some("aaa".into()), 1));
        assert!(collision_key("T-AB-001").unwrap() != collision_key("T-ABC-001").unwrap());
    }
}
