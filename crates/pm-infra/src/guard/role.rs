//! 역할 세션의 쓰기와 명령 판정, 고치는 중인 파일의 표시 (ADR-0116, ADR-0117).
//!
//! 허용 목록으로 판정한다. 표에 없는 자리와 명령은 막힌다. 거절 글은 모델이 할 일을 담으므로 멈춤 지시를 덧붙이지 않는다.

use super::Guard;
use crate::ctx::Ctx;
use crate::fs::is_dir;
use crate::git::BOARD_GIT_TIMEOUT;
use crate::git_scope::scope_relpath;
use crate::doc_page_store::module_docs;
use crate::paths::{architecture_file, domain_dir, rel_to_repo, resolve_lenient, slot_path, test_copies_dir, ticket_tmp_dir, tickets_dir, wiki_dir, work_dir};
use crate::pool_store::{edit_records, Records};
use crate::verification::resolve;
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::{Judgment, Verdict};
use pm_core::home::Home;
use pm_core::doc_pages::path_matches_covers;
use pm_core::module_rules::{holders, ModuleDoc};
use pm_core::session_rules::{asker_name, command_access, named_in, parse_session_name, hidden_round_named, CommandAccess, SessionRole, PM_NAME};
use crate::session_board::{copy_users, hidden_rounds, reviewed_developer_rounds};
use pm_core::shell_read::ShellParseResult;
use pm_pycompat::pyjson::JValue;
use pm_core::verify_rules::VerifyValue;
use pm_core::worktree_records::{SessionRow, Work};
use std::path::{Path, PathBuf};

/// 쓰기 대상이 있는 자리.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// 슬롯의 파일. `key` 는 슬롯 뿌리 기준 상대 경로(`/` 구분, 링크를 푼 것)다.
    Slot { slot: String, key: String },
    Round { ticket: String, file: String },
    /// 슬롯의 시험 사본에 든 파일.
    TestCopy { slot: String },
    /// PM 홈의 그 밖의 파일(홈 기준 상대 경로).
    Home(String),
    Outside,
}

/// 절대 경로의 자리.
pub fn place_in(home: &Home, target: &Path) -> Result<Place, EngineError> {
    if let Some(rel) = scope_relpath(&work_dir(home), target)? {
        if let Some((name, key)) = rel.split_once('/') {
            return Ok(Place::Slot { slot: format!("work/{name}"), key: key.to_string() });
        }
    }
    if let Some(rel) = scope_relpath(&test_copies_dir(home), target)? {
        return Ok(Place::TestCopy { slot: format!("work/{}", rel.split('/').next().unwrap_or_default()) });
    }
    if let Some(rel) = scope_relpath(&tickets_dir(home).join("rounds"), target)? {
        if let Some((ticket, file)) = rel.split_once('/').filter(|(_, file)| !file.contains('/')) {
            return Ok(Place::Round { ticket: ticket.to_string(), file: file.to_string() });
        }
    }
    Ok(scope_relpath(&home.root, target)?.map_or(Place::Outside, Place::Home))
}

pub(crate) fn place_of(guard: &Guard, target: &Path) -> Result<Place, EngineError> {
    let absolute = super::absolute_text(guard.ctx, guard.site, &super::display_text(target))?;
    place_in(&guard.ctx.home, &absolute)
}

/// 기록에 있는 세션 이름은 등록할 때 읽힌 것이다. 손으로 고쳐 읽을 수 없으면 가장 좁은 역할로 본다.
fn role_of(row: &SessionRow) -> SessionRole {
    parse_session_name(&row.name).map_or(SessionRole::Researcher, |name| name.role)
}

const ASK_PM: &str = "고쳐야 하면 `pm session send pm '<부탁>'` 로 넘긴다";

/// 이 파일을 맡은 모듈의 세션에게 부탁하라는 글. 그 세션이 이 task 에 없으면 PM 에게 보낸다.
fn ask_module(records: &Records, row: &SessionRow, doc: &ModuleDoc) -> String {
    let names = if doc.qa { vec![SessionRole::Qa.as_str().to_string()] } else { vec![format!("developer-{}", doc.name), format!("developer-{}-hard", doc.name)] };
    let to = names.into_iter().find(|name| *name != row.name && records.named(&row.task, name).is_some()).unwrap_or_else(|| PM_NAME.to_string());
    format!("이 파일은 {} 모듈의 것이다. `pm session send {to} '<부탁>'` 로 부탁한다", doc.name)
}

/// 물음에 답하는 앞 대화가 고치거나 시키지 못하는 까닭. 앞 대화가 아니면 None 이다.
fn answer_only(row: &SessionRow) -> Option<String> {
    asker_name(&row.name).map(|asker| format!("앞 대화는 답만 한다. 고치거나 시킬 것은 답에 적는다: `pm session send {asker} '<답>'`"))
}

/// 역할 세션이 이 자리에 쓸 수 없는 까닭. 통과면 None. 이미 이 세션이 고치는 중인 파일은 다시 판정하지 않는다. 맡은 범위 밖의 파일이면 모듈 문서를
/// 읽어, 어느 문서에도 없는 공용 파일만 지나게 한다.
pub fn write_refusal(home: &Home, records: &Records, row: &SessionRow, place: &Place) -> Result<Option<String>, EngineError> {
    if let Some(reason) = answer_only(row) {
        return Ok(Some(reason));
    }
    Ok(match place {
        Place::Outside => None,
        Place::Round { ticket, file } => {
            let round = format!("{ticket}/{file}");
            let mine = row.work.iter().any(|work| work.round.as_deref() == Some(round.as_str()));
            let open: Vec<String> = row.work.iter().filter_map(|work| work.round.as_deref()).map(|round| rel_to_repo(home, &tickets_dir(home).join("rounds").join(round)).replace('\\', "/")).collect();
            let open = if open.is_empty() { String::new() } else { format!("\n맡은 라운드: {}", open.join(", ")) };
            (!mine).then(|| format!("라운드 {round} 는 {} 가 맡은 것이 아니거나 이미 낸 것이다. {ASK_PM}{open}", row.name))
        }
        Place::TestCopy { slot } => {
            let reviewing = |work: &Work| work.role == SessionRole::CodeReviewer.as_str() && work.slot.as_deref() == Some(slot);
            if !row.work.iter().any(reviewing) {
                return Ok(Some(format!("시험 사본은 리뷰와 커밋할 때의 시험이 쓴다. {slot} 의 파일을 고친다")));
            }
            let user = copy_users(records).into_iter().find(|(used, _)| used == slot).filter(|(_, id)| *id != row.id).and_then(|(_, id)| records.by_id(id));
            user.map(|user| format!("시험 사본은 먼저 맡은 {} 가 쓰는 중이다. 그 리뷰가 끝나면 쓸 수 있다. 읽는 것은 된다", user.name))
        }
        Place::Home(rel) => {
            let marked = mark_on(records, None, rel) == Some(row.id);
            let in_tmp = |ticket: &String| rel.strip_prefix(&rel_to_repo(home, &ticket_tmp_dir(home, ticket)).replace('\\', "/")).is_some_and(|rest| rest.starts_with('/'));
            let allowed = row.work.iter().filter_map(|work| work.ticket.as_ref()).any(in_tmp) || !row.work.is_empty() && is_home_doc(home, rel) && (marked || may_edit_doc(home, row, rel)?);
            (!allowed).then(|| format!("PM 홈의 {rel} 는 {} 가 고칠 수 없다. {ASK_PM}", row.name))
        }
        Place::Slot { slot, .. } if !matches!(role_of(row), SessionRole::Developer | SessionRole::Qa) => {
            Some(format!("{} 는 {slot} 의 파일을 고치지 않는다. 고칠 점은 맡은 라운드에 적는다. {ASK_PM}", row.name))
        }
        Place::Slot { slot, .. } if !row.work.iter().any(|work| work.slot.as_deref() == Some(slot)) => Some(format!(
            "{slot} 에 맡은 일이 없어 고칠 수 없다. 사용자가 시킨 일이면 시킨 내용을 그대로 넘긴다:\n  pm session send pm '사용자 요청: <시킨 내용>'\n그리고 사용자에게 \"PM 이 맡기면 시작한다\" 고 알린다."
        )),
        Place::Slot { slot, key } => outside_module(home, records, row, slot, key)?,
    })
}

/// PM 이 파일로 고치지 않는 자리의 글. 라운드와 log 는 명령이 적고, 티켓은 명령이 만들고 옮긴다. 있는 티켓의 글은 고칠 수 있다.
pub(crate) fn pm_write_refusal(home: &Home, place: &Place, task: &str) -> Result<Option<String>, EngineError> {
    let rel = match place {
        Place::Round { ticket, file } => return Ok(Some(format!("라운드 {ticket}/{file} 는 맡은 세션이 쓴다. PM 은 `pm session assign <역할> {ticket} '<글>'` 로 맡긴다"))),
        Place::Home(rel) => rel,
        _ => return Ok(None),
    };
    let inside = |folder: &Path| rel.strip_prefix(&rel_to_repo(home, folder).replace('\\', "/")).is_some_and(|rest| rest.starts_with('/'));
    if inside(&wiki_dir(home).join("log")) {
        return Ok(Some(format!("기록(log)은 손으로 고치지 않는다. 적을 것은 `pm log add fix '<제목>' --task {task} '<글>'` 로 더한다. `fix` 는 일의 종류를 적는 영어 낱말이다")));
    }
    if inside(&tickets_dir(home).join("clusters")) && !crate::fs::exists(&home.root.join(rel))? {
        return Ok(Some(format!("묶음 기록은 손으로 만들지 않는다. `pm board cluster new <묶음 이름> --tickets <티켓> --task {task}` 로 만든다")));
    }
    if inside(&tickets_dir(home)) && !crate::fs::exists(&home.root.join(rel))? {
        return Ok(Some(format!("티켓 파일은 손으로 만들지 않는다. `pm board new '<제목>' --task {task}` 으로 만들고, 나온 파일의 글을 고친다")));
    }
    Ok(None)
}

/// 맡은 범위 밖의 슬롯 파일인 까닭.
fn outside_module(home: &Home, records: &Records, row: &SessionRow, slot: &str, key: &str) -> Result<Option<String>, EngineError> {
    let qa = role_of(row) == SessionRole::Qa;
    let module = parse_session_name(&row.name).ok().and_then(|name| name.module);
    let covered = row.work.iter().any(|work| work.slot.as_deref() == Some(slot) && path_matches_covers(key, &work.covers));
    if (!qa && module.is_none()) || covered || mark_on(records, Some(slot), key) == Some(row.id) {
        return Ok(None);
    }
    let Some(repo) = records.lease(slot).map(|lease| lease.repo.as_str()) else { return Ok(None) };
    let found = module_docs(home)?;
    if let Some(problem) = found.unread.iter().find(|problem| problem.concerns(repo)) {
        return Ok(Some(format!("모듈 문서를 읽을 수 없어 {key} 가 누구의 파일인지 모른다. {problem}. 고쳐 달라고 한다: `pm session send pm '<부탁>'`")));
    }
    let others = holders(&found.docs, repo, key).into_iter().find(|doc| if qa { !doc.qa } else { module.as_deref() != Some(&doc.name) });
    Ok(match others {
        Some(doc) => Some(ask_module(records, row, doc)),
        None if qa && !holders(&found.docs, repo, key).iter().any(|doc| doc.qa) => Some(format!("이 파일은 QA 의 몫이 아니다. {ASK_PM}")),
        None => None,
    })
}

/// 이 PC 에만 두는 파일인가. 커밋하지 않는다.
pub fn is_local(home: &Home, rel: &str) -> bool {
    rel.starts_with(&format!("{}/", rel_to_repo(home, &home.local_dir).replace('\\', "/")))
}

/// 표시하고 제출할 때 커밋하는 PM 홈의 문서인가. 티켓과 기록(`log/`)은 엔진이 저마다 커밋한다.
pub fn is_home_doc(home: &Home, rel: &str) -> bool {
    let under = |folder: &Path| rel.strip_prefix(&rel_to_repo(home, folder).replace('\\', "/")).is_some_and(|rest| rest.starts_with('/'));
    let wiki = wiki_dir(home);
    rel.ends_with(".md") && under(&wiki) && !under(&wiki.join("log")) && !under(&tickets_dir(home))
}

/// 이 역할이 고칠 수 있는 PM 홈 문서인가.
pub fn may_edit_doc(home: &Home, row: &SessionRow, rel: &str) -> Result<bool, EngineError> {
    let place = |path: &Path| rel_to_repo(home, path).replace('\\', "/");
    let wiki = wiki_dir(home);
    let in_domain = rel.starts_with(&format!("{}/", place(&domain_dir(home))));
    let mine = |mine: &dyn Fn(&ModuleDoc) -> bool| Ok::<bool, EngineError>(in_domain && module_docs(home)?.docs.iter().any(|doc| doc.path == rel && mine(doc)));
    Ok(match role_of(row) {
        SessionRole::Pm => true,
        SessionRole::Architect => {
            in_domain || [architecture_file(home), wiki.join("testing.local.md")].iter().any(|path| place(path) == rel) || rel.starts_with(&format!("{}/", place(&wiki.join("raw/spikes"))))
        }
        SessionRole::Developer => match parse_session_name(&row.name).ok().and_then(|name| name.module) {
            None => in_domain,
            Some(module) => mine(&|doc| doc.name == module)?,
        },
        SessionRole::Qa => mine(&|doc| doc.qa)?,
        SessionRole::CodeReviewer => rel == place(&reviewer_notes(home)),
        SessionRole::Researcher => false,
    })
}

/// 이 프로젝트에서 리뷰할 때 보는 것을 적는 문서.
pub fn reviewer_notes(home: &Home) -> PathBuf {
    wiki_dir(home).join("roles/code-reviewer.local.md")
}

/// 다른 세션이 고치는 중인 파일의 거절 글. 프로젝트의 세션에게는 task 의 세션을 `이름@task` 로 적는다.
pub fn editing_refusal(records: &Records, me: &SessionRow, key: &str, holder: u64) -> String {
    let (name, ticket) = match records.by_id(holder) {
        Some(row) => (if me.project_wide() && !row.project_wide() { named_in(&row.name, &row.task) } else { row.name.clone() }, row.work.first().map(|work| work.target().to_string()).filter(|target| !target.is_empty())),
        None => (format!("등록 번호 {holder}"), None),
    };
    let ticket = ticket.map(|ticket| format!(" ({ticket})")).unwrap_or_default();
    let mine = me.work.first().map(|work| format!("{} 에서 ", work.target())).unwrap_or_default();
    format!(
        "{key} 는 {name} 가 고치는 중이다{ticket}. 다른 파일부터 하거나 물어본다:\n  pm session send {name} '{mine}{key} 를 고쳐야 한다. 언제 커밋하나'"
    )
}

/// 표시할 파일. `slot` 이 None 이면 PM 홈의 문서다. `seen` 은 판정할 때 본 다른 세션의 표시다(그 파일에 변경이 남지 않아 지나간 것).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTarget {
    pub slot: Option<String>,
    pub key: String,
    pub seen: Option<u64>,
}

fn mark_on(records: &Records, slot: Option<&str>, key: &str) -> Option<u64> {
    let marks = match slot {
        Some(slot) => &records.leases.iter().find(|lease| lease.slot == slot)?.editing,
        None => &records.home_editing,
    };
    marks.iter().find(|(path, _)| path == key).map(|(_, id)| *id)
}

/// 판정을 지난 파일들에 세션 `id` 의 표시를 한 번에 적는다. 잠금 안에서 다시 읽어, 지금 표시가 자기 것이거나 `seen` 과 같을 때만 적는다.
/// 판정 뒤에 다른 세션의 표시가 생긴 파일이 하나라도 있으면 아무것도 적지 않고 (파일, 그 세션)을 돌려준다.
pub fn mark_editing(home: &Home, id: u64, targets: &[EditTarget]) -> Result<Result<(), (String, u64)>, PmError> {
    edit_records(home, |records| {
        for target in targets {
            if let Some(now) = mark_on(records, target.slot.as_deref(), &target.key).filter(|now| *now != id && Some(*now) != target.seen) {
                return Ok(Err((target.key.clone(), now)));
            }
        }
        for target in targets {
            let marks = match &target.slot {
                Some(slot) => match records.leases.iter_mut().find(|lease| lease.slot == *slot) {
                    Some(lease) => &mut lease.editing,
                    None => continue,
                },
                None => &mut records.home_editing,
            };
            match marks.iter_mut().find(|(path, _)| *path == target.key) {
                Some((_, holder)) => *holder = id,
                None => marks.push((target.key.clone(), id)),
            }
        }
        Ok(Ok(()))
    })
}

/// 그 파일에 커밋하지 않은 변경이 있는가. 안쪽 저장소의 파일은 그 저장소에 묻는다(있는 가장 가까운 폴더에서 부른다).
fn has_changes(ctx: &Ctx, path: &Path) -> Result<bool, EngineError> {
    let mut folder = path.parent().unwrap_or(path);
    while !is_dir(folder)? {
        match folder.parent() {
            Some(parent) => folder = parent,
            None => break,
        }
    }
    let Some(rel) = scope_relpath(folder, path)? else { return Ok(false) };
    let args = ["--literal-pathspecs", "status", "--porcelain", "-z", "--untracked-files=all", "--", &rel];
    let output = ctx.git.run(folder, &args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if output.code != 0 {
        return Err(EngineError::new("명령 실패", format!("git status 종료 {}: {}", output.code, output.stderr.trim())));
    }
    Ok(!output.stdout.is_empty())
}

/// 등록된 세션 `row` 가 이 파일을 고쳐도 되는지 표시로 본다. 다른 세션의 표시는 그 파일에 변경이 남았을 때만 막는다.
pub fn edit_target(ctx: &Ctx, records: &Records, row: &SessionRow, slot: Option<&str>, key: &str) -> Result<Result<EditTarget, String>, EngineError> {
    let seen = mark_on(records, slot, key).filter(|holder| *holder != row.id);
    if let Some(holder) = seen.filter(|holder| records.by_id(*holder).is_some()) {
        let root = slot.map_or_else(|| Ok(ctx.home.root.clone()), |slot| resolve_lenient(&slot_path(&ctx.home, slot)))?;
        if has_changes(ctx, &root.join(key))? {
            return Ok(Err(editing_refusal(records, row, key, holder)));
        }
    }
    Ok(Ok(EditTarget { slot: slot.map(str::to_string), key: key.to_string(), seen }))
}

/// 역할 세션이 부를 수 없는 `pm` 명령의 거절 글. `pm` 의 진입과 검사 훅이 함께 부른다.
pub fn command_refusal(row: &SessionRow, args: &[String]) -> Option<String> {
    if row.is_pm() {
        return None;
    }
    match command_access(args) {
        CommandAccess::Allowed => None,
        CommandAccess::QaOnly if role_of(row) == SessionRole::Qa => None,
        _ => answer_only(row).or_else(|| Some(format!("이 명령은 PM 의 일이다 ({} 세션에서 부를 수 없다). `pm session send pm '<부탁>'` 로 부탁한다", row.name))),
    }
}

/// 도구 입력에서 경로를 받는 칸. 글을 쓰는 칸은 보지 않는다.
const PATH_KEYS: [&str; 6] = ["file_path", "path", "notebook_path", "pattern", "glob", "include"];
const COMMAND_KEY: &str = "command";
/// 셸 명령에서 낱말을 나누는 글자.
const WORD_BREAKS: [char; 15] = ['\'', '"', '`', ';', '&', '|', '<', '>', '(', ')', '=', ':', ',', '{', '}'];

/// 판정을 내지 않은 리뷰가 구현 라운드를 열려는 도구 호출의 거절 글. 셸 명령은 낱말마다 본다. 이름이 맞을 때만 단계를 git 으로 묻는다.
pub fn hidden_round_refusal(ctx: &Ctx, row: &SessionRow, tool_input: &JValue) -> Result<Option<String>, PmError> {
    let rounds = reviewed_developer_rounds(ctx, row)?;
    if rounds.is_empty() {
        return Ok(None);
    }
    let text = |key: &str| tool_input.get(key).and_then(JValue::as_str);
    let words = text(COMMAND_KEY).unwrap_or_default().split(|character: char| character.is_whitespace() || WORD_BREAKS.contains(&character));
    let paths: Vec<String> = PATH_KEYS.into_iter().filter_map(text).chain(words).filter(|text| !text.is_empty()).map(str::to_string).collect();
    if hidden_round_named(&paths, &rounds).is_none() {
        return Ok(None);
    }
    let hidden = hidden_rounds(ctx, row)?;
    Ok(hidden_round_named(&paths, &hidden).map(|(ticket, file)| {
        format!("구현 라운드 {ticket}/{file} 는 판정을 낸 뒤에 연다. 변경만 보고 판정과 지적을 라운드에 적은 뒤 `pm session submit` 으로 낸다. 그 출력에 구현 라운드가 이어서 나온다")
    }))
}

/// 역할 판정의 거부. 멈춤 지시를 붙이지 않은 글 그대로다.
pub(crate) fn role_denial(reason: String) -> Judgment {
    Judgment { verdict: Verdict::Deny, case: None, reason }
}

impl Guard<'_> {
    /// 역할 세션의 셸 명령 — 막을 `pm` 명령이나, Reviewer 가 글자 그대로 부른 저장소 검증 명령.
    pub(crate) fn role_command_denial(&self, row: &SessionRow, parsed: &ShellParseResult, command: &str) -> Result<Option<Judgment>, EngineError> {
        let refused = parsed
            .engine_invocations
            .iter()
            .filter(|call| call.target_repo_certain)
            .find_map(|call| command_refusal(row, call.argv.get(1..).unwrap_or(&[])));
        if let Some(reason) = refused {
            return Ok(Some(role_denial(reason)));
        }
        if role_of(row) != SessionRole::CodeReviewer {
            return Ok(None);
        }
        for slot in row.work.iter().filter_map(|work| work.slot.as_deref()) {
            let Some(lease) = crate::pool_store::read_records(&self.ctx.home)?.leases.into_iter().find(|lease| lease.slot == slot) else { continue };
            let resolved = resolve(self.ctx, &lease.repo, Some(slot)).map_err(super::slot_op_engine)?;
            if matches!(&resolved.value, Some(VerifyValue::Command(verify)) if verify.trim() == command.trim()) {
                return Ok(Some(role_denial(
                    "저장소의 검증 명령은 리뷰에서 다시 돌리지 않는다. 기록된 결과를 본다: `pm board regression check`".to_string(),
                )));
            }
        }
        Ok(None)
    }
}
