//! 접두 스캔과 접두 출처 셋(등록부 접두 칸, 발행 티켓 ID 의 접두, 대여 기록 `tasks[].prefix`), 새 접두 승인 확인
//! (Python `app/areas_registry.py` 의 접두 몫).
//!
//! Python 은 출처 셋을 프로세스 캐시에 둔다. Rust 는 캐시를 두지 않고 판정마다 새로 읽는다(3단계 설계 P12). 같은 명령 안에서
//! 판정과 승인 안내는 한 번 읽은 목록을 함께 쓴다.

use crate::pool_store::read_tasks;
use crate::fs::{is_absent, read_text, FsError};
use crate::out::Out;
use crate::paths::{areas_file, display, leases_file, rel_to_repo, tickets_dir};
use crate::ticket_store::{issued_id_from, load_ticket_soft, sorted_glob};
use pm_core::areas_rules::{parse_areas_text, row_get};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::rename_rules::former_names;
use pm_core::prefix_rules::{sample_with_ellipsis, unreadable_scan_block, PrefixTicket, NO_PREFIX_LABEL};
use pm_core::ticket_rules::{fold_key, ticket_id_number, ticket_prefix, validate_prefix, ACTIVE_STATUS_DIRS, STATUS_DIRS};
use pm_core::shell_render::shlex_quote;
use pm_pycompat::pyfmt::{py_repr_str, py_str};
use pm_pycompat::pyjson::{loads, py_truthy, JValue, JsonErrorKind};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// 출처 이름(Python 글 그대로, 정렬하면 이 순서다).
const SOURCE_AREAS: &str = "areas.md";
const SOURCE_TASKS: &str = "task 기록";
const SOURCE_TICKETS: &str = "기발행 티켓";
/// 잠금 안 다시 확인의 표면 꼬리.
const REVALIDATE_SURFACE_SUFFIX: &str = " (락 안 fresh 재검증)";

/// 스캔한 티켓 하나 — 접두 규칙의 레코드와 파일 경로.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedTicket {
    pub ticket: PrefixTicket,
    pub path: PathBuf,
    pub formerly: Vec<String>,
    pub claimed_by: String,
}

impl ScannedTicket {
    /// 끝나지 않은 티켓인가.
    pub fn is_active(&self) -> bool {
        let status = self.path.parent().and_then(|folder| folder.file_name()).map(|name| name.to_string_lossy());
        status.is_some_and(|status| ACTIVE_STATUS_DIRS.contains(&status.as_ref()))
    }
}

/// `_scan_prefix_tickets(home, skipped)` — 상태 폴더의 이름 순 `T-*.md`. 못 읽은 파일은 경고 한 줄 뒤 둘째 목록에
/// 싣는다. 발행 ID 나 번호를 정하지 못한 파일은 건너뛴다.
pub fn scan_prefix_tickets(home: &Home, out: &Out) -> Result<(Vec<ScannedTicket>, Vec<PathBuf>), EngineError> {
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    let dirs = STATUS_DIRS.iter().map(|status| tickets_dir(home).join(status));
    for dir in dirs {
        for path in sorted_glob(&dir, "T-*.md")? {
            let Some((fm, _)) = load_ticket_soft(home, &path, out) else {
                skipped.push(path);
                continue;
            };
            let Some(id) = issued_id_from(&path, Some(&fm))? else { continue };
            let Some(num) = ticket_id_number(&id)? else { continue };
            let text = |key: &str| fm.get(key).filter(|value| value.truthy()).map(py_str).unwrap_or_default();
            let (created, claimed_by) = (text("created"), text("claimed_by"));
            let prefix = ticket_prefix(&id);
            let formerly = match former_names(&fm) {
                Ok(names) => names,
                Err(why) => {
                    out.err_line(&format!("{}: {why}", rel_to_repo(home, &path)));
                    skipped.push(path);
                    continue;
                }
            };
            found.push(ScannedTicket { ticket: PrefixTicket { id, num, prefix, created }, path, formerly, claimed_by });
        }
    }
    Ok((found, skipped))
}

/// 못 읽은 티켓 경로 견본(앞 다섯, 더 있으면 ` …`).
fn skipped_sample(home: &Home, skipped: &[PathBuf]) -> String {
    let shown: Vec<String> = skipped.iter().map(|path| rel_to_repo(home, path)).collect();
    sample_with_ellipsis(&shown)
}

/// `_prefix_scan(home, op)` — ID 를 다시 매기는 명령의 스캔. 못 읽은 티켓이 하나라도 있으면 거절(종료 코드 1).
pub fn prefix_scan(home: &Home, out: &Out, op: &str) -> Result<Vec<ScannedTicket>, PmError> {
    let (tickets, skipped) = scan_prefix_tickets(home, out)?;
    if skipped.is_empty() {
        return Ok(tickets);
    }
    Err(PmError::Reject(unreadable_scan_block(op, skipped.len(), &skipped_sample(home, &skipped))))
}

/// 접두 출처를 믿을 수 없다 — 거절 글의 원인(`Unreadable`)이거나 엔진 오류.
#[derive(Debug)]
pub enum PrefixSourceError {
    Unreadable(String),
    Engine(EngineError),
}

impl From<EngineError> for PrefixSourceError {
    fn from(error: EngineError) -> Self {
        PrefixSourceError::Engine(error)
    }
}

/// 접두와 그 출처들 — `(소문자, 원표기)` 순.
pub type PrefixInventory = Vec<(String, Vec<&'static str>)>;

fn inventory_from(by_prefix: Vec<(String, BTreeSet<&'static str>)>) -> PrefixInventory {
    let mut inventory: PrefixInventory =
        by_prefix.into_iter().map(|(prefix, sources)| (prefix, sources.into_iter().collect())).collect();
    inventory.sort_by(|(a, _), (b, _)| (a.to_lowercase(), a).cmp(&(b.to_lowercase(), b)));
    inventory
}

fn add_source(by_prefix: &mut Vec<(String, BTreeSet<&'static str>)>, prefix: &str, source: &'static str) {
    match by_prefix.iter_mut().find(|(existing, _)| existing == prefix) {
        Some((_, sources)) => {
            sources.insert(source);
        }
        None => by_prefix.push((prefix.to_string(), BTreeSet::from([source]))),
    }
}

/// 등록부 접두 칸 — 없으면 빈 집합, 읽기 실패는 원인 글.
fn area_prefixes(home: &Home) -> Result<BTreeSet<String>, PrefixSourceError> {
    let path = areas_file(home)?;
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(BTreeSet::new()),
        Err(error) => return Err(PrefixSourceError::Unreadable(format!("prefix 소스를 읽을 수 없음: {error}"))),
    };
    let (_, rows) = parse_areas_text(&text);
    Ok(rows.iter().filter_map(|row| row_get(row, "prefix")).filter(|p| !p.is_empty()).map(str::to_string).collect())
}

/// 대여 기록 `tasks[].prefix` — 파일이 있을 때만 엄격히 읽는다(Python 글 여섯).
fn task_prefixes(home: &Home) -> Result<BTreeSet<String>, PrefixSourceError> {
    let path = leases_file(home);
    let unreadable = |detail: String| PrefixSourceError::Unreadable(format!("task 기록 파일 {}를 읽을 수 없음: {detail}", display(&path)));
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(BTreeSet::new()),
        Err(error) => return Err(unreadable(error.to_string())),
    };
    let data = match loads(&text) {
        Ok(data) => data,
        Err(error) if error.kind == JsonErrorKind::Invalid => return Err(unreadable(error.message)),
        // Python 은 읽는 글(깊은 겹침, 짝 없는 대리 코드) — Rust 판만 읽지 못한다.
        Err(error) => return Err(EngineError::new("대여 기록", format!("대여 기록을 읽지 못했다: {}: {error}", display(&path))).into()),
    };
    let reject = |text: String| PrefixSourceError::Unreadable(text);
    let JValue::Obj(top) = &data else { return Err(reject("task 기록 최상위 값이 object가 아님".into())) };
    let tasks = match top.iter().find(|(key, _)| key == "tasks").map(|(_, value)| value) {
        None => return Ok(BTreeSet::new()),
        Some(JValue::Arr(tasks)) => tasks,
        Some(_) => return Err(reject("task 기록의 tasks 값이 list가 아님".into())),
    };
    let mut prefixes = BTreeSet::new();
    for (index, task) in tasks.iter().enumerate() {
        if !matches!(task, JValue::Obj(_)) || !task.get("name").is_some_and(py_truthy) {
            return Err(reject(format!("task 기록 tasks[{index}]가 유효한 task object가 아님")));
        }
        let prefix = match task.get("prefix") {
            None | Some(JValue::Null) => continue,
            Some(JValue::Str(prefix)) if prefix.is_empty() => continue,
            Some(JValue::Str(prefix)) => prefix,
            Some(_) => return Err(reject(format!("task 기록 tasks[{index}].prefix가 문자열/null이 아님"))),
        };
        if let Some(reason) = validate_prefix(prefix) {
            return Err(reject(format!("task 기록 tasks[{index}].prefix 손상: {reason}")));
        }
        prefixes.insert(prefix.clone());
    }
    Ok(prefixes)
}

/// `_cheap_prefix_inventory` — 등록부와 task 기록 두 출처.
fn cheap_inventory(home: &Home) -> Result<Vec<(String, BTreeSet<&'static str>)>, PrefixSourceError> {
    let areas = area_prefixes(home)?;
    let tasks = task_prefixes(home)?;
    let mut by_prefix = Vec::new();
    for (source, prefixes) in [(SOURCE_AREAS, areas), (SOURCE_TASKS, tasks)] {
        for prefix in prefixes {
            add_source(&mut by_prefix, &prefix, source);
        }
    }
    Ok(by_prefix)
}

/// `_known_prefix_inventory` — 발행 티켓을 먼저 스캔하고(못 읽은 티켓이 있으면 원인 글) 값싼 두 출처를 더한다.
pub fn known_prefixes(home: &Home, out: &Out) -> Result<PrefixInventory, PrefixSourceError> {
    Ok(inventory(home, out)?.0)
}

/// 접두 목록과, 다른 PC 가 바꿔 이제 쓰지 않는 접두의 (옛 접두, 지금 접두). 옛 접두는 지난 번호와 이 PC 의 task 행에만 남아 있고 목록에
/// 들지 않는다. 들면 그 task 의 새 티켓이 옛 접두를 되살린다.
fn inventory(home: &Home, out: &Out) -> Result<(PrefixInventory, Vec<(String, Option<String>)>), PrefixSourceError> {
    let (tickets, skipped) = scan_prefix_tickets(home, out)?;
    if !skipped.is_empty() {
        return Err(PrefixSourceError::Unreadable(format!(
            "읽지 못한 티켓 {}건({}) 때문에 기발행 prefix를 확정할 수 없음(누락 판정은 신규 ID clobber 위험)",
            skipped.len(),
            skipped_sample(home, &skipped)
        )));
    }
    let mut by_prefix = cheap_inventory(home)?;
    for prefix in tickets.iter().filter_map(|t| t.ticket.prefix.as_deref()).filter(|p| !p.is_empty()) {
        add_source(&mut by_prefix, prefix, SOURCE_TICKETS);
    }
    let mut moved = Vec::new();
    by_prefix.retain(|(prefix, sources)| {
        let was = |former: &String| fold_key(ticket_prefix(former).as_deref()) == fold_key(Some(prefix));
        let now = tickets.iter().find(|ticket| ticket.formerly.iter().any(was)).filter(|_| sources.iter().eq([&SOURCE_TASKS]));
        moved.extend(now.map(|ticket| (prefix.clone(), ticket.ticket.prefix.clone())));
        now.is_none()
    });
    Ok((inventory_from(by_prefix), moved))
}

/// 대소문자 접어 같은 후보 — `(소문자, 원표기)` 순.
fn fold_matches<'a>(inventory: &'a PrefixInventory, prefix: &str) -> Vec<&'a str> {
    let fold = prefix.to_lowercase();
    let mut matches: Vec<&str> = inventory.iter().map(|(p, _)| p.as_str()).filter(|p| p.to_lowercase() == fold).collect();
    matches.sort_by(|a, b| (a.to_lowercase(), a).cmp(&(b.to_lowercase(), b)));
    matches
}

/// `_print_prefix_case_conflict` 의 글.
fn case_conflict(prefix: &str, matches: &[&str], inventory: &PrefixInventory, surface: &str, inventory_error: Option<&str>) -> String {
    let variants: Vec<String> = matches
        .iter()
        .map(|candidate| {
            let sources = inventory.iter().find(|(p, _)| p == candidate).map(|(_, s)| s.join(", ")).unwrap_or_else(|| "소스 미상".into());
            format!("{} ← {sources}", py_repr_str(candidate))
        })
        .collect();
    let incomplete = inventory_error
        .map(|error| {
            format!(
                "\n  진단 보존: 티켓 inventory 오류({error})로 3소스 출처를 모두 확정하지 못했지만, 위 값싼 소스 출처만으로도 case 충돌은 확정적이다."
            )
        })
        .unwrap_or_default();
    format!(
        "[중단] {surface}: prefix {}의 case 변형이 2개 이상 존재해 canonical을 결정할 수 없다 — {}.{incomplete}\n  해결 방법: 하나의 canonical case를 고른 뒤 areas.md·task 기록을 그 case로 맞추고, 기발행 티켓은 `pm board prefix rename/merge`로 같은 case에 일치시킨 다음 재실행하라. 임의 변형 선택은 새 ID 네임스페이스를 분할하므로 수행하지 않는다.",
        py_repr_str(prefix),
        variants.join("; ")
    )
}

/// 판정 결과 — 정본 표기, 새 접두인가, 판정에 쓴 출처 목록(승인 안내가 다시 쓴다).
struct Snapshot {
    canonical: String,
    is_new: bool,
    inventory: PrefixInventory,
    /// 이 접두가 다른 PC 에서 바뀐 것이면 고칠 명령.
    moved: Option<String>,
}

fn snapshot(home: &Home, out: &Out, prefix: &str, surface: &str) -> Result<Snapshot, PmError> {
    let (inventory, moved) = match self::inventory(home, out) {
        Ok(found) => found,
        Err(PrefixSourceError::Engine(error)) => return Err(error.into()),
        Err(PrefixSourceError::Unreadable(cause)) => {
            // 값싼 두 출처만으로 대소문자 충돌이 확정되면 그 출처를 함께 보인다(값싼 출처도 못 읽으면 빈 목록).
            let fallback = match cheap_inventory(home) {
                Ok(by_prefix) => inventory_from(by_prefix),
                Err(PrefixSourceError::Unreadable(_)) => Vec::new(),
                Err(PrefixSourceError::Engine(error)) => return Err(error.into()),
            };
            let matches = fold_matches(&fallback, prefix);
            if matches.len() > 1 {
                return Err(PmError::Reject(case_conflict(prefix, &matches, &fallback, surface, Some(&cause))));
            }
            return Err(PmError::Reject(format!(
                "[중단] {surface}: prefix 3소스 합집합을 신뢰할 수 없다 — {cause}. 소스 손상을 고친 뒤 다시 실행하라."
            )));
        }
    };
    let matches = fold_matches(&inventory, prefix);
    match matches[..] {
        [] => {
            let now = moved.into_iter().find(|(old, _)| fold_key(Some(old)) == fold_key(Some(prefix)));
            let moved = match now {
                None => None,
                Some((old, now)) => {
                    let shown = now.as_deref().unwrap_or(NO_PREFIX_LABEL);
                    let tasks = read_tasks(home).map_err(EngineError::from)?;
                    let fixes = tasks.iter().filter(|task| task.prefix.as_ref() == Some(&old)).map(|task| {
                        format!("`pm config task prefix {} {shown}`", shlex_quote(&task.name))
                    });
                    Some(format!("\n  접두 {old} 는 {shown} 로 바뀌었다. 이 PC 의 task 를 맞춘다: {}", fixes.collect::<Vec<_>>().join(", ")))
                }
            };
            Ok(Snapshot { canonical: prefix.to_string(), is_new: true, inventory, moved })
        }
        [only] => Ok(Snapshot { canonical: only.to_string(), is_new: false, inventory, moved: None }),
        _ => Err(PmError::Reject(case_conflict(prefix, &matches, &inventory, surface, None))),
    }
}

/// `_prefix_target_snapshot` — `(정본, 새 접두인가)`. 대소문자 변형이 둘 이상이거나 출처를 믿을 수 없으면 거절.
pub fn prefix_target_snapshot(home: &Home, out: &Out, target: &str, surface: &str) -> Result<(String, bool), PmError> {
    let found = snapshot(home, out, target, surface)?;
    Ok((found.canonical, found.is_new))
}

/// `require_prefix_user_ack` — 있는 접두는 정본 표기, 새 접두는 `--user-ack` 가 대상과 정확히 같을 때만 그 값(감사 줄을 표준 출력에).
pub fn require_prefix_user_ack(home: &Home, out: &Out, prefix: &str, user_ack: Option<&str>, surface: &str) -> Result<String, PmError> {
    let found = snapshot(home, out, prefix, surface)?;
    if !found.is_new {
        return Ok(found.canonical);
    }
    let shown = py_repr_str(prefix);
    if user_ack == Some(prefix) {
        out.line(&format!("[승인 감사] {surface}: 사용자 승인 토큰이 새 prefix {shown} 값에 연결됨."));
        return Ok(prefix.to_string());
    }
    let names: Vec<&str> = found.inventory.iter().map(|(p, _)| p.as_str()).collect();
    let categories = if names.is_empty() { "(없음)".to_string() } else { names.join(", ") };
    let mismatch = user_ack.map(|value| format!(" 제공된 값 {}은 대상에 연결되지 않았다.", py_repr_str(value))).unwrap_or_default();
    Err(PmError::Reject(format!(
        "[중단] {surface}: 새 prefix {shown} 신설에는 사용자 명시 승인이 필요하다.{mismatch}\n  1순위: 사용자에게 새 카테고리 {shown} 승인을 요청하라.\n  현재 카테고리(areas ∪ 티켓 ∪ task): {categories}\n  정상 등록 경로: areas.md prefix 칼럼 또는 `pm config task prefix`로 먼저 등록한다. 두 경로도 신규 라벨이면 최초 1회 사용자 승인을 지나야 한다.\n  부차 수단: 승인한 사용자만 원 명령에 `--user-ack {prefix}`를 대상값 그대로 붙여 실행하라(세션 자동 부착 금지).{}",
        found.moved.unwrap_or_default()
    )))
}

/// `revalidate_prefix_user_ack` — 잠금 안에서 출처를 새로 읽어 같은 판정을 하고 앞의 정본과 같을 때만 통과. 새 판정이 거절이면
/// 그 글 다음에 달라짐 글을 하나 더 낸다(Python 과 같다).
pub fn revalidate_prefix_user_ack(
    home: &Home,
    out: &Out,
    prefix: &str,
    user_ack: Option<&str>,
    expected: &str,
    surface: &str,
) -> Result<String, PmError> {
    let fresh = match require_prefix_user_ack(home, out, prefix, user_ack, &format!("{surface}{REVALIDATE_SURFACE_SUFFIX}")) {
        Ok(fresh) if fresh == expected => return Ok(fresh),
        Ok(fresh) => py_repr_str(&fresh),
        Err(PmError::Reject(text)) => {
            out.err_line(&text);
            "None".to_string()
        }
        Err(error) => return Err(error),
    };
    Err(PmError::Reject(format!(
        "[중단] {surface}: prefix canonical 판정이 선판정 {}에서 fresh snapshot {fresh}로 달라졌다 — 동시 세션이 prefix 소스를 변경했을 수 있어 쓰기 0으로 중단한다. 현황을 정리·재확인한 뒤 원 명령을 다시 실행하라.",
        py_repr_str(expected)
    )))
}
