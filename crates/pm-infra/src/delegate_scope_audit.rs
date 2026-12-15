//! 위임 전후 범위 감시와 병렬 위임 touches 겹침 (Python `app/delegate_scope_audit.py`).
//!
//! 실행 전에 같은 세션이 claim 중인 다른 티켓과의 touches 겹침을 알리고(`claimed_touch_overlaps`), 하네스를 띄우기 직전 작업 트리
//! 상태를 잡고(`begin_scope_audit`), 끝난 뒤 바뀐 경로를 네 판정(커밋, 범위 밖, 겹친 파일 변경, 어댑터 편집)으로 알린다
//! (`report_scope_audit`). 감시는 막지 않는다(경고만, 종료 코드 불변). 경고는 계산한 차례대로 곧바로 쓰므로 뒤 계산이 실패해도 앞
//! 경고는 남는다. 겹침과 사후 판정은 같은 좌표 규칙(이 workspace 의 저장소 상대 경로) 하나를 쓴다.
//!
//! Python 판과 다르게 가는 곳: 겹침 계산의 꼴 불명 touches 와 계산 실패는 경고 뒤 계속하지 않고 오류다(D15), touches 의 뿌리 엔진 경로를
//! `templates/<하네스>/` 로 넓히지 않는다(D12), 어댑터 폴더 목록은 컴파일된 표라 "판정 못 함" 갈래가 없다.

use crate::ctx::Ctx;
use crate::delegate_scope_git::{capture_worktree_state, committed_paths, out_of_scope_changes, resolve_workspace_root, ticket_touches};
use crate::paths::{home_at, resolve_lenient, tickets_dir};
use crate::repo_coordinates::{canonicalize_path_notation, normalize_repo_path_in, RepoCoordError};
use crate::ticket_store::{find_ticket_exact, load_ticket_soft, sorted_glob};
use pm_core::delegate_run_rules::WRITE_ROLES;
use pm_core::delegate_scope_rules::{changed_status_paths, format_warning, head_moved, DelegateScopeError, WorktreeState};
use pm_core::exit::EngineError;
use pm_core::install_rules::adapter_directories;
use pm_core::ticket_rules::{normalized_touches, touch_notation, touch_paths_overlap};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const TOUCH_OVERLAP_HEADER: &str = "=== ⚠ 병렬 위임 touches 겹침 ===";
const TOUCH_OVERLAP_PRESCRIPTION: &str = "  · 같은 트리 동시 편집은 WIP 를 덮을 수 있다 — 차단하지 않으며 PM 이 판정한다.\n  · 해결 방법: 순차 실행 또는 `pm-config worktree add <repo>` 로 슬롯 분리";
/// 진단 목록 표시 상한 — 넘치면 남은 건수를 붙인다.
const TOUCH_OVERLAP_DISPLAY_LIMIT: usize = 8;
const CLAIMED_STATUS: &str = "claimed";
const ADAPTER_WARNING_HEAD: [&str; 6] = [
    "=== ⚠ 역할 공통 금지 위반: 어댑터 편집 ===",
    "어댑터 디렉토리 수정이 감지되었습니다. 이는 ticket touches 포함 여부와 무관한 역할 공통 금지 위반입니다.",
    "차단하지 않으며 PM이 정당한 어댑터 작업으로 수용할지 격리/복원할지 판정해야 합니다.",
    "  · gitignored 산출물(.project_manager/.local 등)은 git status 입력에 없어 판정 대상이 아닙니다.",
    "  · 위임 시간창 기준이라 다른 터미널/도구가 만든 변경도 섞일 수 있습니다.",
    "  · 판정 범위는 이 git repo(toplevel) 안입니다 — 그 밖/중첩 repo 안의 변경은 보이지 않습니다.",
];

/// 같은 세션이 claim 중인 다른 티켓 하나와의 touches 겹침.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketTouchOverlap {
    /// 상대 티켓 id.
    pub ticket: String,
    /// 두 티켓이 함께 가진 claim 주체(같은 세션의 근거).
    pub claimed_by: String,
    /// 상대 티켓의 원래 선언(board 에서 그대로 찾히는 표기).
    pub declarations: Vec<String>,
    /// 이 workspace 좌표로 접은 공유 경로(좁은 쪽).
    pub paths: Vec<String>,
}

/// 처음 나온 차례를 지키며 겹침을 뺀다(Python `dict.fromkeys`).
fn unique_in_order<T: PartialEq + Clone>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut kept: Vec<T> = Vec::new();
    for item in items {
        if !kept.contains(&item) {
            kept.push(item);
        }
    }
    kept
}

/// `_folded_touch_pairs` — touches 를 `(원 선언, 이 workspace 좌표)` 쌍으로. 이 workspace 로 풀리지 않는 선언(다른 슬롯·홈 밖)은
/// 항목째 조용히 뺀다. 대여 기록을 읽지 못한 실패는 오류다.
fn folded_touch_pairs(items: &[String], pm_root: &Path, workspace: &Path) -> Result<Vec<(String, String)>, EngineError> {
    let mut pairs = Vec::new();
    for item in items {
        let normalized = match normalize_repo_path_in(item, pm_root, workspace) {
            Ok(normalized) => normalized,
            Err(RepoCoordError::Coordinate(_)) => continue,
            Err(RepoCoordError::Engine(error)) => return Err(error),
        };
        if let Some(value) = touch_notation(&canonicalize_path_notation(normalized.as_str())) {
            if value != "." {
                pairs.push((item.clone(), value));
            }
        }
    }
    Ok(unique_in_order(pairs))
}

/// `_touch_notations` — 머리말 touches 를 정규화한 쌍으로. 꼴을 알 수 없으면(글 하나, 목록 안 글 아닌 값, 그 밖) 판정을 미루지 않고
/// 오류다(D15).
fn touch_notations(ticket: &str, raw: Option<&Value>, pm_root: &Path, workspace: &Path) -> Result<Vec<(String, String)>, EngineError> {
    let raw = raw.unwrap_or(&Value::Null);
    let Some(items) = normalized_touches(raw) else {
        return Err(DelegateScopeError::new(format!(
            "병렬 위임 touches 겹침을 판정할 수 없다 — {ticket} 의 touches 꼴이 글 목록이 아니다({})",
            raw.type_name()
        ))
        .into());
    };
    folded_touch_pairs(&items, pm_root, workspace)
}

/// 머리말 글 칸(`str(fm.get(key) or "").strip()`).
fn fm_text(fm: &Value, key: &str) -> String {
    py_strip(&fm.get(key).filter(|value| value.truthy()).map(py_str).unwrap_or_default()).to_string()
}

/// `_narrower_touch_path` — 겹치는 두 선언이 실제로 함께 가진 경로(좁은 쪽).
fn narrower_touch_path(left: &str, right: &str) -> String {
    if right.starts_with(&format!("{left}/")) { right.to_string() } else { left.to_string() }
}

/// `claimed_touch_overlaps(ticket, pm_root=, workspace=)` — 대상 티켓과 같은 `claimed_by` 의 다른 claimed 티켓마다 겹치는 touches. 대상이
/// 없거나 머리말을 읽지 못하면(경고 뒤) 겹침 없음, 대상이 claim 되지 않았으면 touches 를 보지 않는다. 손상 머리말의 상대 티켓은 경고
/// 뒤 건너뛴다.
pub fn claimed_touch_overlaps(ctx: &Ctx, ticket: &str, pm_root: &Path, workspace: &Path) -> Result<Vec<TicketTouchOverlap>, EngineError> {
    let home = home_at(&resolve_lenient(pm_root)?, None, None)?;
    let Some((_, target_path)) = find_ticket_exact(&home, ticket)? else { return Ok(Vec::new()) };
    let Some((target_fm, _)) = load_ticket_soft(&home, &target_path, ctx.out) else { return Ok(Vec::new()) };
    let claimed_by = fm_text(&target_fm, "claimed_by");
    if claimed_by.is_empty() {
        return Ok(Vec::new());
    }
    let target_pairs = touch_notations(ticket, target_fm.get("touches"), pm_root, workspace)?;
    if target_pairs.is_empty() {
        return Ok(Vec::new());
    }
    let mut overlaps = Vec::new();
    for path in sorted_glob(&tickets_dir(&home).join(CLAIMED_STATUS), "*.md")? {
        let Some((other_fm, _)) = load_ticket_soft(&home, &path, ctx.out) else { continue };
        let other_id = fm_text(&other_fm, "id");
        if other_id.is_empty() || other_id == ticket || fm_text(&other_fm, "claimed_by") != claimed_by {
            continue;
        }
        let other_pairs = touch_notations(&other_id, other_fm.get("touches"), pm_root, workspace)?;
        let mut declarations = Vec::new();
        let mut shared = Vec::new();
        for (other_raw, other_folded) in &other_pairs {
            for (_, target_folded) in &target_pairs {
                if touch_paths_overlap(other_folded, target_folded) {
                    declarations.push(other_raw.clone());
                    shared.push(narrower_touch_path(other_folded, target_folded));
                }
            }
        }
        if !shared.is_empty() {
            overlaps.push(TicketTouchOverlap {
                ticket: other_id,
                claimed_by: claimed_by.clone(),
                declarations: unique_in_order(declarations),
                paths: unique_in_order(shared),
            });
        }
    }
    Ok(overlaps)
}

/// `_format_overlap_items` — 진단 목록 한 줄(상한을 넘으면 남은 건수).
fn format_overlap_items(items: &[String]) -> String {
    let head = items.iter().take(TOUCH_OVERLAP_DISPLAY_LIMIT).cloned().collect::<Vec<_>>().join(", ");
    match items.len().checked_sub(TOUCH_OVERLAP_DISPLAY_LIMIT) {
        Some(remainder) if remainder > 0 => format!("{head} … 외 {remainder}건"),
        _ => head,
    }
}

/// `format_touch_overlap_warning` — 겹침을 실행 전 경고 한 덩어리로. 겹침이 없으면 None.
pub fn format_touch_overlap_warning(ticket: &str, overlaps: &[TicketTouchOverlap]) -> Option<String> {
    let first = overlaps.first()?;
    let mut lines = vec![
        TOUCH_OVERLAP_HEADER.to_string(),
        format!("경고: 병렬 위임 touches 겹침 — 같은 세션({})이 claim 중인 ticket 과 {ticket} 의 범위가 겹칩니다.", first.claimed_by),
    ];
    lines.extend(overlaps.iter().take(TOUCH_OVERLAP_DISPLAY_LIMIT).map(|overlap| {
        format!(
            "  - {}({}) ∩ {ticket}: {}",
            overlap.ticket,
            format_overlap_items(&overlap.declarations),
            format_overlap_items(&overlap.paths)
        )
    }));
    if let Some(hidden) = overlaps.len().checked_sub(TOUCH_OVERLAP_DISPLAY_LIMIT).filter(|hidden| *hidden > 0) {
        lines.push(format!("  - … 외 {hidden}건의 ticket 이 더 겹칩니다"));
    }
    lines.push(TOUCH_OVERLAP_PRESCRIPTION.to_string());
    Some(lines.join("\n"))
}

/// `overlap_touch_paths` — 모든 겹침 경로의 합집합(정렬) — 끝난 뒤 "겹친 파일이 실제로 바뀌었나" 판정 입력.
pub fn overlap_touch_paths(overlaps: &[TicketTouchOverlap]) -> Vec<String> {
    let paths: BTreeSet<&String> = overlaps.iter().flat_map(|overlap| overlap.paths.iter()).collect();
    paths.into_iter().cloned().collect()
}

/// `format_changed_overlap_warning` — 겹친 파일이 실제로 바뀌었으면 한 줄. 없으면 None.
pub fn format_changed_overlap_warning(paths: &[String]) -> Option<String> {
    (!paths.is_empty()).then(|| format!("경고: 겹친 파일 변경됨 — 다른 dev 산출 공존 여부를 확인하라: {}", format_overlap_items(paths)))
}

/// 위임 전체 단위(primary·새로 다시·대체 하네스 시도 포함)의 범위 판정 입력.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeAudit {
    pub touches: Vec<String>,
    pub before: WorktreeState,
    /// git 최상위(`--cwd` 가 아래 폴더여도 판정 기준은 뿌리).
    pub workspace: PathBuf,
    /// `--cwd` 대여 기록에서 푼 board·설정 소유 PM 홈.
    pub pm_root: PathBuf,
    /// 실행 전에 알린 겹침 경로(부르는 쪽이 싣는다).
    pub overlap_paths: Vec<String>,
}

/// `begin_scope_audit(home, ticket, cwd, pm_root=)` — 하네스를 띄우기 직전의 작업 트리 상태와 티켓 touches. 티켓이 없으면 touches 가
/// 비어 허용 0 이다. 뿌리 풀이·상태 잡기·touches 읽기의 실패는 오류로 올라와 하네스 실행 전에 위임을 끝낸다.
pub fn begin_scope_audit(ctx: &Ctx, ticket: Option<&str>, cwd: &Path, pm_root: &Path) -> Result<ScopeAudit, EngineError> {
    let workspace = resolve_workspace_root(ctx.git, cwd)?;
    let before = capture_worktree_state(ctx.git, &workspace)?;
    let touches = match ticket {
        Some(ticket) => ticket_touches(&ctx.home, ticket, ctx.out)?,
        None => Vec::new(),
    };
    Ok(ScopeAudit { touches, before, workspace, pm_root: pm_root.to_path_buf(), overlap_paths: Vec::new() })
}

/// `_format_adapter_edit_warning` — 등록 어댑터 폴더 아래 바뀐 경로의 경고 덩어리. 없으면 None.
fn format_adapter_edit_warning(paths: &[String]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = ADAPTER_WARNING_HEAD.iter().map(|line| line.to_string()).collect();
    lines.extend(paths.iter().map(|path| format!("  - {path}")));
    Some(lines.join("\n"))
}

/// 등록 어댑터 폴더(또는 그 아래) 경로인가.
fn under_adapter_directory(path: &str) -> bool {
    adapter_directories().iter().any(|root| path == *root || path.starts_with(&format!("{}/", root.trim_end_matches('/'))))
}

/// `report_scope_audit(audit, role)` — 끝난 뒤(모든 시도 뒤 한 번) 바뀐 경로를 네 판정으로 알린다. 경고는 표준 오류에 계산한 차례대로
/// 곧바로 쓴다(커밋 → 범위 밖 → 겹친 파일 변경 → 어댑터 편집). 바뀐 경로(상태 비교 ∪ 커밋 경로)는 한 번만 계산해 세 판정이 함께 쓴다.
pub fn report_scope_audit(ctx: &Ctx, audit: &ScopeAudit, role: &str) -> Result<(), EngineError> {
    let after = capture_worktree_state(ctx.git, &audit.workspace)?;
    if head_moved(&audit.before, &after) {
        let shown = |head: &str| if head.is_empty() { "(없음)".to_string() } else { head.to_string() };
        ctx.out.err_line(&format!(
            "경고: 위임 중 커밋이 발생했습니다(위임 역할은 commit 금지) — HEAD {} → {}. 커밋된 변경도 범위 판정에 합산합니다.",
            shown(&audit.before.head),
            shown(&after.head)
        ));
    }
    let mut changed_once: Option<Vec<String>> = None;
    let mut changed = || -> Result<Vec<String>, EngineError> {
        let mut paths: BTreeSet<String> = changed_status_paths(&audit.before, &after).into_iter().collect();
        paths.extend(committed_paths(ctx.git, &audit.before, &after, &audit.workspace)?);
        let paths: Vec<String> = paths.into_iter().collect();
        changed_once = Some(paths.clone());
        Ok(paths)
    };
    let mut warn_dropped = |item: &str, reason: &str| {
        ctx.out.err_line(&format!("경고: touches 항목 '{item}' 을 이 workspace 좌표로 해소하지 못해 범위 판정에서 뺍니다({reason})."));
    };
    let outside = out_of_scope_changes(&audit.touches, role, &audit.pm_root, &audit.workspace, &mut warn_dropped, &mut changed)?;
    let warning = format_warning(&outside);
    if !warning.is_empty() {
        ctx.out.err_line(&warning);
    }
    let changed = changed_once.unwrap_or_default();
    if !audit.overlap_paths.is_empty() && WRITE_ROLES.contains(&role) {
        let touched: Vec<String> = changed
            .iter()
            .filter(|path| audit.overlap_paths.iter().any(|root| touch_paths_overlap(path, root)))
            .cloned()
            .collect();
        if let Some(line) = format_changed_overlap_warning(&touched) {
            ctx.out.err_line(&line);
        }
    }
    let adapter_paths: Vec<String> = changed.into_iter().filter(|path| under_adapter_directory(path)).collect();
    if let Some(block) = format_adapter_edit_warning(&adapter_paths) {
        ctx.out.err_line(&block);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env, sh, Memory, PlainDir};
    use crate::env::Env;
    use crate::git::RealGit;
    use crate::out::Out;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;

    const TARGET: &str = "T-9701";
    const SESSION: &str = "dev@example.invalid/main";
    const OTHER_SESSION: &str = "other@example.invalid/main";

    /// PM 홈(git) + `work/demo_1` 작업 폴더(git worktree) + 대여 기록 + 티켓들. Python `_overlap_workspace` 와 같은 꼴.
    struct OverlapHome {
        dir: PlainDir,
        env: Env,
        out: Out,
        err: Memory,
    }

    impl OverlapHome {
        fn new(layout: &str, tickets: &[(&str, &str, Option<&str>, &str)]) -> OverlapHome {
            let dir = PlainDir::new();
            let env = hermetic_env(dir.path());
            let home = dir.path().join("pm_home");
            std::fs::create_dir_all(home.join(".project_manager")).unwrap();
            sh(&env, &home, &["init", "-q"]);
            std::fs::write(home.join(".project_manager/.gitignore"), ".local/\n").unwrap();
            std::fs::write(home.join("seed.txt"), "seed\n").unwrap();
            sh(&env, &home, &["add", "-A"]);
            sh(&env, &home, &["commit", "-qm", "seed"]);
            sh(&env, &home, &["worktree", "add", "-q", "-b", "overlap-slot", "work/demo_1"]);
            for (id, status, claimed_by, touches) in tickets {
                let folder = home.join(".project_manager").join(layout).join("tickets").join(status);
                std::fs::create_dir_all(&folder).unwrap();
                let claim = claimed_by.map(|who| format!("claimed_by: {who}\n")).unwrap_or_default();
                std::fs::write(folder.join(format!("{id}-overlap.md")), format!("---\nid: {id}\nstatus: {status}\n{claim}{touches}---\n\n# {id}\n"))
                    .unwrap();
            }
            let leases = home.join(".project_manager/.local/worktree-leases.json");
            std::fs::create_dir_all(leases.parent().unwrap()).unwrap();
            std::fs::write(leases, r#"{"leases": [{"slot": "work/demo_1", "repo": "demo", "state": "leased", "verify": "none"}]}"#).unwrap();
            let (out, err) = captured();
            OverlapHome { dir, env, out, err }
        }

        fn home(&self) -> PathBuf {
            self.dir.path().join("pm_home")
        }

        fn workspace(&self) -> PathBuf {
            self.home().join("work/demo_1")
        }

        fn overlaps(&self, ticket: &str) -> Result<Vec<TicketTouchOverlap>, EngineError> {
            let git = RealGit::new(&self.env).unwrap();
            let ctx = Ctx {
                home: home_at(&self.home(), None, None).unwrap(),
                cwd: &self.dir.path().to_path_buf(),
                env: &self.env,
                git: &git,
                out: &self.out,
                clock: &FIXED_CLOCK,
            };
            claimed_touch_overlaps(&ctx, ticket, &self.home(), &self.workspace())
        }
    }

    fn list(items: &[&str]) -> String {
        format!("touches:\n{}", items.iter().map(|item| format!("- {item}\n")).collect::<String>())
    }

    fn overlap(ticket: &str, declarations: &[&str], paths: &[&str]) -> TicketTouchOverlap {
        TicketTouchOverlap {
            ticket: ticket.into(),
            claimed_by: SESSION.into(),
            declarations: declarations.iter().map(|d| d.to_string()).collect(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        }
    }

    /// `test_same_session_claimed_overlap_warns_and_does_not_block`·`test_disjoint_claimed_tickets_have_no_warning`·
    /// `test_other_session_claim_is_excluded`·`test_slot_only_claimed_by_is_the_same_session`.
    #[test]
    fn same_session_claimed_overlap_is_found_and_others_are_not() {
        let h = OverlapHome::new(
            "wiki",
            &[
                (TARGET, "claimed", Some(SESSION), &list(&["src/a.py", "src/b.py"])),
                ("T-9702", "claimed", Some(SESSION), &list(&["src/a.py"])),
                ("T-9703", "claimed", Some(SESSION), &list(&["docs/x.md"])),
                ("T-9704", "claimed", Some(OTHER_SESSION), &list(&["src/b.py"])),
                ("T-9705", "open", Some(SESSION), &list(&["src/b.py"])),
            ],
        );
        let found = h.overlaps(TARGET).unwrap();
        assert_eq!(found, [overlap("T-9702", &["src/a.py"], &["src/a.py"])]);
        let warning = format_touch_overlap_warning(TARGET, &found).unwrap();
        assert_eq!(
            warning,
            format!(
                "{TOUCH_OVERLAP_HEADER}\n경고: 병렬 위임 touches 겹침 — 같은 세션({SESSION})이 claim 중인 ticket 과 {TARGET} 의 범위가 겹칩니다.\n  - T-9702(src/a.py) ∩ {TARGET}: src/a.py\n{TOUCH_OVERLAP_PRESCRIPTION}"
            )
        );
        // 슬롯만 적힌 claimed_by 도 같은 값이면 같은 세션이다.
        let slot = OverlapHome::new(
            "wiki",
            &[(TARGET, "claimed", Some("work/demo_1"), &list(&["x.py"])), ("T-9702", "claimed", Some("work/demo_1"), &list(&["x.py"]))],
        );
        assert_eq!(slot.overlaps(TARGET).unwrap().len(), 1);
        // 대상이 claim 되지 않았으면 겹침이 없다(touches 를 보지 않는다).
        let unclaimed = OverlapHome::new("wiki", &[(TARGET, "open", None, "touches: 5\n"), ("T-9702", "claimed", Some(SESSION), &list(&["x.py"]))]);
        assert!(unclaimed.overlaps(TARGET).unwrap().is_empty());
        assert!(h.overlaps("T-9999").unwrap().is_empty());
    }

    /// `test_directory_prefix_overlap_is_detected_both_ways`·`test_mixed_slot_prefix_and_bare_notation_overlaps`·
    /// `test_windows_separator_touch_notation_is_normalized`·`test_other_slot_declaration_is_not_a_false_overlap`·
    /// `test_board_git_split_layout_is_read`.
    #[test]
    fn overlap_folds_prefixes_separators_and_slots_into_one_coordinate() {
        let h = OverlapHome::new(
            "board",
            &[
                (TARGET, "claimed", Some(SESSION), &list(&["work/demo_1/src", "lib/one.py", "'docs\\guide.md'"])),
                ("T-9702", "claimed", Some(SESSION), &list(&["src/deep/file.py"])),
                ("T-9703", "claimed", Some(SESSION), &list(&["lib"])),
                ("T-9704", "claimed", Some(SESSION), &list(&["work/demo_1/docs/guide.md"])),
                ("T-9705", "claimed", Some(SESSION), &list(&["work/other_2/src"])),
            ],
        );
        let found = h.overlaps(TARGET).unwrap();
        assert_eq!(
            found,
            [
                overlap("T-9702", &["src/deep/file.py"], &["src/deep/file.py"]),
                overlap("T-9703", &["lib"], &["lib/one.py"]),
                overlap("T-9704", &["work/demo_1/docs/guide.md"], &["docs/guide.md"]),
            ]
        );
        assert_eq!(overlap_touch_paths(&found), ["docs/guide.md", "lib/one.py", "src/deep/file.py"]);
    }

    /// D15(`test_scalar_touches_ticket_is_skipped_without_blocking`·`test_scalar_touches_on_target_holds_judgment`·
    /// `test_scalar_touches_frontmatter_is_format_unknown`·`test_overlap_calculation_failure_is_loud_but_nonblocking` 를 바꿔 옮김):
    /// 꼴 불명 touches 는 건너뛰지 않고 오류다. 손상 머리말 티켓은 경고 뒤 건너뛴다.
    #[test]
    fn malformed_touches_is_an_error() {
        let other = OverlapHome::new(
            "wiki",
            &[(TARGET, "claimed", Some(SESSION), &list(&["x.py"])), ("T-9702", "claimed", Some(SESSION), "touches: x.py\n")],
        );
        let error = other.overlaps(TARGET).unwrap_err();
        assert_eq!(error.kind, "DelegateScopeError");
        assert_eq!(error.detail, "병렬 위임 touches 겹침을 판정할 수 없다 — T-9702 의 touches 꼴이 글 목록이 아니다(str)");
        let target = OverlapHome::new("wiki", &[(TARGET, "claimed", Some(SESSION), "touches:\n- x.py\n- 3\n")]);
        assert!(target.overlaps(TARGET).unwrap_err().detail.ends_with("T-9701 의 touches 꼴이 글 목록이 아니다(list)"));
        let broken = OverlapHome::new("wiki", &[(TARGET, "claimed", Some(SESSION), &list(&["x.py"])), ("T-9702", "claimed", Some(SESSION), "a: [\n")]);
        assert!(broken.overlaps(TARGET).unwrap().is_empty());
        assert!(broken.err.text().starts_with("경고: 티켓을 읽지 못해 건너뜁니다 — "), "{}", broken.err.text());
    }

    /// `test_overlap_warning_caps_ticket_and_path_lists`·`test_changed_overlap_line_caps_paths`·
    /// `test_overlap_paths_union_is_sorted_and_deduplicated`.
    #[test]
    fn overlap_lists_are_capped_and_the_union_is_sorted() {
        let paths: Vec<String> = (0..10).map(|i| format!("p{i}.py")).collect();
        let many: Vec<TicketTouchOverlap> = (0..10)
            .map(|i| TicketTouchOverlap { ticket: format!("T-{i}"), claimed_by: SESSION.into(), declarations: paths.clone(), paths: paths.clone() })
            .collect();
        let warning = format_touch_overlap_warning(TARGET, &many).unwrap();
        assert!(warning.contains("p7.py … 외 2건) ∩ T-9701: p0.py"), "{warning}");
        assert!(warning.contains("  - … 외 2건의 ticket 이 더 겹칩니다"));
        assert_eq!(warning.lines().filter(|line| line.starts_with("  - T-")).count(), 8);
        assert!(format_changed_overlap_warning(&paths).unwrap().ends_with("p7.py … 외 2건"));
        assert_eq!(format_changed_overlap_warning(&[]), None);
        assert_eq!(format_touch_overlap_warning(TARGET, &[]), None);
        let union = overlap_touch_paths(&[overlap("A", &[], &["b", "a"]), overlap("B", &[], &["a", "c"])]);
        assert_eq!(union, ["a", "b", "c"]);
    }

    /// 감시 시작과 보고 — 네 판정이 차례대로 나오고 종료에 영향이 없다.
    struct AuditRepo {
        repo: crate::delegate_scope_git::tests::Repo,
        out: Out,
        err: Memory,
    }

    impl AuditRepo {
        fn new() -> AuditRepo {
            let repo = crate::delegate_scope_git::tests::Repo::new();
            repo.commit("seed.txt", "seed\n");
            let (out, err) = captured();
            AuditRepo { repo, out, err }
        }

        fn run(&self, git: &dyn crate::git::GitRunner, body: impl FnOnce(&Ctx)) {
            let ctx = Ctx {
                home: home_at(self.repo.root(), None, None).unwrap(),
                cwd: self.repo.root(),
                env: &self.repo.env,
                git,
                out: &self.out,
                clock: &FIXED_CLOCK,
            };
            body(&ctx);
        }

        fn audit(&self, touches: &[&str], overlap_paths: &[&str]) -> ScopeAudit {
            let git = self.repo.git();
            let mut audit = None;
            self.run(&git, |ctx| audit = Some(begin_scope_audit(ctx, None, &self.repo.workspace(), self.repo.root()).unwrap()));
            let mut audit = audit.unwrap();
            audit.touches = touches.iter().map(|t| t.to_string()).collect();
            audit.overlap_paths = overlap_paths.iter().map(|p| p.to_string()).collect();
            audit
        }

        fn report(&self, audit: &ScopeAudit, role: &str) -> Result<(), EngineError> {
            let git = self.repo.git();
            let mut outcome = Ok(());
            self.run(&git, |ctx| outcome = report_scope_audit(ctx, audit, role));
            outcome
        }
    }

    /// `test_commit_during_delegation_is_loud_and_audited`·`test_out_of_scope_change_warns_loud_and_does_not_block`·
    /// `test_changed_overlap_path_is_reported_after_delegation`·`test_adapter_edit_warns_even_when_ticket_touches_allow_it`.
    #[test]
    fn report_warns_commit_scope_overlap_and_adapter_in_order() {
        let a = AuditRepo::new();
        let audit = a.audit(&["x.py", ".codex"], &["x.py"]);
        a.repo.write("x.py", "x\n");
        a.repo.write(".codex/a.md", "a\n");
        a.repo.commit("y.py", "y\n");
        a.report(&audit, "developer").unwrap();
        let text = a.err.text();
        let commit = text.find("경고: 위임 중 커밋이 발생했습니다(위임 역할은 commit 금지) — HEAD ").unwrap();
        let scope = text.find("=== ⚠ 위임 범위 밖 변경 ===").unwrap();
        let changed = text.find("경고: 겹친 파일 변경됨 — 다른 dev 산출 공존 여부를 확인하라: x.py").unwrap();
        let adapter = text.find("=== ⚠ 역할 공통 금지 위반: 어댑터 편집 ===\n").unwrap();
        assert!(commit < scope && scope < changed && changed < adapter, "{text}");
        assert!(text.contains("  - y.py\n") && !text.contains("  - x.py\n"), "{text}");
        assert!(text.ends_with("  - .codex/a.md\n"), "{text}");
    }

    /// `test_ticket_omitted_treats_every_change_as_out_of_scope`·`test_ticket_omitted_runs_both_policy_checks_for_adapter_edit`·
    /// `test_read_only_role_write_is_warned`·`test_untouched_overlap_path_has_no_after_line`·`test_in_scope_only_change_has_no_warning`·
    /// `test_adapter_check_does_not_match_sibling_prefix`·`test_adapter_check_consumes_every_derived_registry_root`.
    #[test]
    fn report_without_ticket_flags_everything_and_read_roles_get_no_overlap_line() {
        let a = AuditRepo::new();
        let audit = a.audit(&[], &["z.py"]);
        for root in adapter_directories() {
            a.repo.write(&format!("{root}/f.md"), "f\n");
        }
        a.repo.write(".codexbak/f.md", "f\n");
        a.report(&audit, "code-reviewer").unwrap();
        let text = a.err.text();
        assert!(text.contains("=== ⚠ 위임 범위 밖 변경 ==="));
        assert!(!text.contains("겹친 파일 변경됨"));
        let adapter_block = &text[text.find("=== ⚠ 역할 공통 금지 위반").unwrap()..];
        for root in adapter_directories() {
            assert!(adapter_block.contains(&format!("  - {root}/f.md\n")), "{root}");
        }
        assert!(!adapter_block.contains(".codexbak"));
        // 범위 안 변경만이면 경고가 없다.
        let quiet = AuditRepo::new();
        let audit = quiet.audit(&["src"], &["z.py"]);
        quiet.repo.write("src/ok.py", "x\n");
        quiet.report(&audit, "developer").unwrap();
        assert_eq!(quiet.err.text(), "");
    }

    /// `test_out_of_scope_warning_survives_overlap_check_failure`(D9 의 뜻): 범위 밖 경고를 쓴 뒤 바뀐 경로 계산이 아닌 단계가 실패해도
    /// 앞 경고는 남는다 — 커밋 경로 계산(`diff-tree`)이 실패하면 경고 없이 오류다(앞 커밋 경고만 남음).
    #[test]
    fn earlier_warnings_survive_a_later_failure() {
        let a = AuditRepo::new();
        let audit = a.audit(&[], &[]);
        a.repo.commit("y.py", "y\n");
        let real = a.repo.git();
        let fail = |args: &[&str]| (args[0] == "diff-tree").then_some(128);
        let git = crate::delegate_scope_git::tests::FaultyGit { inner: &real, fail: &fail, calls: std::cell::RefCell::new(Vec::new()) };
        let mut outcome = Ok(());
        a.run(&git, |ctx| outcome = report_scope_audit(ctx, &audit, "developer"));
        let error = outcome.unwrap_err();
        assert!(error.detail.starts_with("git diff-tree 실패(rc=128)"), "{}", error.detail);
        assert!(a.err.text().starts_with("경고: 위임 중 커밋이 발생했습니다"), "{}", a.err.text());
        assert!(!a.err.text().contains("위임 범위 밖 변경"));
    }

    /// D12: touches 의 뿌리 엔진 경로를 `templates/<하네스>/` 로 넓히지 않는다 — 템플릿 사본 변경은 범위 밖이다.
    #[test]
    fn template_paths_are_not_added() {
        let a = AuditRepo::new();
        a.repo.write("templates/codex/.project_manager/tools/keep.txt", "k\n");
        let audit = a.audit(&[".project_manager/tools/board.py"], &[]);
        a.repo.write(".project_manager/tools/board.py", "b\n");
        a.repo.write("templates/codex/.project_manager/tools/board.py", "b\n");
        a.report(&audit, "developer").unwrap();
        let text = a.err.text();
        assert!(text.contains("  - templates/codex/.project_manager/tools/board.py"), "{text}");
        assert!(!text.contains("  - .project_manager/tools/board.py"), "{text}");
    }

    /// 감시 시작: 뿌리는 git 최상위, 티켓 touches 를 읽고, 저장소 밖은 오류다.
    #[test]
    fn begin_reads_the_top_level_and_ticket_touches() {
        let a = AuditRepo::new();
        let nested = a.repo.workspace().join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        let git = a.repo.git();
        a.run(&git, |ctx| {
            let audit = begin_scope_audit(ctx, None, &nested, Path::new("/pm")).unwrap();
            assert_eq!(audit.workspace, resolve_lenient(&a.repo.workspace()).unwrap());
            assert_eq!(audit.pm_root, Path::new("/pm"));
            assert!(audit.touches.is_empty() && audit.overlap_paths.is_empty());
            let outside = a.repo.root().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            assert_eq!(begin_scope_audit(ctx, None, &outside, Path::new("/pm")).unwrap_err().kind, "DelegateScopeError");
            assert!(begin_scope_audit(ctx, Some("T-0001*"), &nested, Path::new("/pm")).unwrap_err().detail.starts_with("ticket id 형식 거부"));
        });
    }

    /// 빠진 touches 항목은 경고 한 줄 뒤 범위 판정에서 뺀다(`test_other_slot_touch_item_is_dropped_loudly_not_fatal`).
    #[test]
    fn dropped_touch_item_is_announced() {
        let a = AuditRepo::new();
        let audit = a.audit(&["work/other_2/src", "work/demo_1/src"], &[]);
        a.repo.write("src/in.py", "i\n");
        a.report(&audit, "developer").unwrap();
        assert_eq!(
            a.err.text(),
            "경고: touches 항목 'work/other_2/src' 을 이 workspace 좌표로 해소하지 못해 범위 판정에서 뺍니다(touches slot 불일치: 선언='work/other_2', 검증 workspace='work/demo_1').\n"
        );
    }
}
