//! 프리픽스 명령의 순수 규칙. 새 번호, 프리픽스 인자, 목록 줄, 거절 글을 만든다. 글 속의 번호는 `rename_rules` 가 고친다.

use crate::ticket_rules::{fold_key, ticket_id_number, ticket_prefix, validate_prefix};
use std::collections::BTreeSet;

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
    /// 지난 번호. 마지막에 쓴 것이 뒤다.
    pub formerly: Vec<String>,
}

/// (옛 번호, 새 번호).
pub type IdMap = Vec<(String, String)>;

/// 번호의 글. `digits` 는 숫자의 최소 자릿수다.
pub fn format_ticket_id(prefix: Option<&str>, num: u64, digits: usize) -> String {
    match prefix.filter(|p| !p.is_empty()) {
        Some(prefix) => format!("T-{prefix}-{num:0digits$}"),
        None => format!("T-{num:0digits$}"),
    }
}

/// 번호 마디의 자릿수.
pub fn ticket_id_digits(id: &str) -> usize {
    id.rsplit_once('-').map_or(0, |(_, digits)| digits.chars().count())
}

/// 처음 쓰는 프리픽스의 자릿수.
pub const FIRST_DIGITS: usize = 4;

/// 그 프리픽스의 다음 번호. 지난 번호도 센다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextNumber {
    /// 티켓에 적힌 표기. 프리픽스가 없는 번호면 None.
    pub written: Option<String>,
    pub number: u64,
    /// 마지막 번호의 자릿수(처음이면 4).
    pub digits: usize,
    /// 쓴 적이 있는가.
    pub used: bool,
}

impl NextNumber {
    pub fn id(&self) -> String {
        format_ticket_id(self.written.as_deref(), self.number, self.digits)
    }
}

/// 만든 차례. 같은 날이면 지금 번호의 차례다.
fn in_order<'a>(picked: &[&'a PrefixTicket]) -> Vec<&'a PrefixTicket> {
    let mut ordered = picked.to_vec();
    ordered.sort_by(|a, b| (&a.created, a.num, &a.id).cmp(&(&b.created, b.num, &b.id)));
    ordered
}

/// 고른 티켓의 새 번호. 받는 프리픽스로 전에 쓰던 번호가 있으면 그 번호, 없으면 다음 번호다. 이미 그 프리픽스인 것은 넣지 않는다. 전에 쓰던 번호가
/// 지금 다른 티켓의 것이면(번호를 맞바꾼 것) 다음 번호를 준다.
pub fn numbers_in(picked: &[&PrefixTicket], every: &[PrefixTicket], next: &NextNumber) -> IdMap {
    let into = fold_key(next.written.as_deref());
    let receiving = |id: &str| fold_key(ticket_prefix(id).as_deref()) == into;
    let number = |id: &str| ticket_id_number(id).ok().flatten();
    let other_has = |ticket: &PrefixTicket, id: &str| {
        let same = |other: &str| receiving(other) && number(other) == number(id);
        every.iter().any(|other| other.id != ticket.id && (same(&other.id) || other.formerly.iter().any(|name| same(name))))
    };
    let mut following = next.number;
    let mut map = IdMap::new();
    for ticket in in_order(picked).into_iter().filter(|ticket| !receiving(&ticket.id)) {
        let own = ticket.formerly.iter().rev().find(|id| receiving(id)).filter(|id| !other_has(ticket, id));
        let new = match own.and_then(|id| Some((number(id)?, ticket_id_digits(id)))) {
            Some((number, digits)) => format_ticket_id(next.written.as_deref(), number, digits),
            None => {
                let given = format_ticket_id(next.written.as_deref(), following, next.digits);
                following = following.saturating_add(1);
                given
            }
        };
        map.push((ticket.id.clone(), new));
    }
    map
}

/// 번호를 둔 채 글자만 바꾼다. 대소문자만 다른 두 프리픽스가 섞여 같은 번호가 둘이면 하나만 두고 나머지는 `following` 과 그 밖의 번호 뒤로 간다.
pub fn relabeled(picked: &[&PrefixTicket], into: Option<&str>, following: u64) -> IdMap {
    let last = picked.iter().map(|ticket| ticket.num).max().unwrap_or(0);
    let mut following = following.max(last.saturating_add(1));
    // 이미 그 표기인 것은 그대로 둔다. 바꾸면 비는 번호를 다른 티켓이 받는다.
    let stays = |ticket: &PrefixTicket| ticket.prefix.as_deref() == into;
    let mut given: BTreeSet<u64> = picked.iter().filter(|ticket| stays(ticket)).map(|ticket| ticket.num).collect();
    let mut map = IdMap::new();
    let mut ordered: Vec<&PrefixTicket> = picked.iter().copied().filter(|ticket| !stays(ticket)).collect();
    ordered.sort_by(|a, b| (a.num, &a.created, &a.id).cmp(&(b.num, &b.created, &b.id)));
    for ticket in ordered {
        let number = if given.insert(ticket.num) { ticket.num } else { following };
        following = following.saturating_add(u64::from(number == following));
        map.push((ticket.id.clone(), format_ticket_id(into, number, ticket_id_digits(&ticket.id))));
    }
    map
}

/// `_parse_prefix_arg` — 예약어 `none`(대소문자 무관)은 무접두(None).
pub fn parse_prefix_arg(raw: &str) -> Option<String> {
    (!PREFIX_RESERVED.contains(&raw.to_lowercase().as_str())).then(|| raw.to_string())
}

/// `_validate_dst_prefix` — 대상 접두 형식 위반 글. 무접두는 늘 받는다.
pub fn validate_dst_prefix(raw: &str, parsed: Option<&str>) -> Option<String> {
    parsed.and_then(|_| validate_prefix(raw))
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

    fn ticket(id: &str, created: &str, formerly: &[&str]) -> PrefixTicket {
        let num = ticket_id_number(id).unwrap().unwrap();
        PrefixTicket { id: id.into(), num, prefix: ticket_prefix(id), created: created.into(), formerly: formerly.iter().map(|name| name.to_string()).collect() }
    }

    fn next(written: Option<&str>, number: u64, digits: usize) -> NextNumber {
        NextNumber { written: written.map(str::to_string), number, digits, used: true }
    }

    fn shown(map: &IdMap) -> String {
        map.iter().map(|(old, new)| format!("{old}={new}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_number_is_written_with_its_digits() {
        assert_eq!(format_ticket_id(Some("foo"), 5, 3), "T-foo-005");
        assert_eq!(format_ticket_id(None, 5, FIRST_DIGITS), "T-0005");
        assert_eq!(format_ticket_id(Some(""), 12345, FIRST_DIGITS), "T-12345");
        assert_eq!((ticket_id_digits("T-foo-012"), ticket_id_digits("T-0012")), (3, 4));
        assert_eq!((parse_prefix_arg("NONE"), parse_prefix_arg("foo").as_deref()), (None, Some("foo")));
    }

    /// 전에 쓰던 번호, 만든 차례, 이미 그 프리픽스인 것, 마지막 번호의 자릿수.
    #[test]
    fn the_receiving_prefix_gives_the_numbers() {
        let every = [
            ticket("T-0009", "2026-01-03", &[]),
            ticket("T-0008", "2026-01-03", &[]),
            ticket("T-0010", "2026-01-02", &["T-pay-003", "T-ops-001", "T-PAY-0005", "T-0011"]),
            ticket("T-pay-012", "2026-01-01", &[]),
        ];
        let picked: Vec<&PrefixTicket> = every.iter().collect();
        assert_eq!(shown(&numbers_in(&picked, &every, &next(Some("pay"), 13, 3))), "T-0010=T-pay-0005 T-0008=T-pay-013 T-0009=T-pay-014");
        assert_eq!(shown(&numbers_in(&picked, &every, &next(None, 12, 4))), "T-pay-012=T-0012");
    }

    /// 전에 쓰던 번호를 지금 다른 티켓이 쓰거나 그 티켓도 쓴 적이 있으면 다음 번호다.
    #[test]
    fn a_former_number_that_another_ticket_had_is_not_given() {
        for other in [ticket("T-pay-0003", "x", &[]), ticket("T-0002", "x", &["T-Pay-3"])] {
            let every = [ticket("T-0001", "x", &["T-pay-003"]), other];
            assert_eq!(shown(&numbers_in(&[&every[0]], &every, &next(Some("pay"), 4, 3))), "T-0001=T-pay-004");
        }
    }

    #[test]
    fn only_the_letters_change_in_an_unused_prefix() {
        let every = [ticket("T-pya-012", "2", &[]), ticket("T-pya-0001", "1", &[])];
        let picked: Vec<&PrefixTicket> = every.iter().collect();
        assert_eq!(shown(&relabeled(&picked, Some("pay"), 1)), "T-pya-0001=T-pay-0001 T-pya-012=T-pay-012");
        assert_eq!(shown(&relabeled(&picked, None, 1)), "T-pya-0001=T-0001 T-pya-012=T-012");
        // 대소문자가 섞인 것을 하나로. 지난 번호까지 센 다음 번호를 쓴다.
        let mixed = [ticket("T-PAY-001", "1", &[]), ticket("T-pay-001", "2", &[]), ticket("T-pay-002", "3", &[])];
        assert_eq!(shown(&relabeled(&mixed.iter().collect::<Vec<_>>(), Some("pay"), 9)), "T-PAY-001=T-pay-009");
    }
}
