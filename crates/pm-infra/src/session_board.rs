//! 세션 명령이 board 에서 읽는 것 — 티켓 하나의 머리말, 글, 라운드 (ADR-0116).
//!
//! 읽지 못한 티켓은 오류로 멈추지 않고 까닭 글을 돌려준다. 부르는 쪽이 티켓마다의 까닭을 모아 한 번에 낸다.

use crate::ctx::Ctx;
use crate::doc_affected::{touched_files, work_touches};
use crate::freshness_lint::DocCtx;
use crate::fs::{listed_names, read_text_keep_newlines};
use crate::paths::{rel_to_repo, tickets_dir, wiki_dir};
use crate::pool_store::{read_records, Records};
use crate::record_push::{committed_text, Place};
use crate::stores::{load_rounds, rounds_dir, RoundsLoadError};
use crate::ticket_access::ticket_ownership;
use crate::ticket_store::{find_ticket_exact, load_ticket};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::{EngineError, PmError};
use pm_core::round_rules::{parse_round_filename, Round};
use pm_core::session_rules::{parse_session_name, review_stage, submit_records, ReviewStage, SessionRole};
use pm_core::worktree_records::{SessionRow, Work};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// 티켓 하나.
#[derive(Clone, Debug)]
pub struct TicketFacts {
    pub id: String,
    pub status: String,
    pub path: PathBuf,
    pub title: String,
    pub tier: Option<String>,
    pub cluster: String,
    /// 파일의 글(줄 끝 그대로).
    pub text: String,
    pub rounds: Vec<Round>,
    front: Value,
}

/// 비지 않은 글 칸.
fn front_text(front: &Value, key: &str) -> Option<String> {
    front.get(key).filter(|value| value.truthy()).map(|value| py_strip(&py_str(value)).to_string()).filter(|text| !text.is_empty())
}

impl TicketFacts {
    /// 티켓을 읽는다. 없거나 읽을 수 없으면 까닭이다.
    pub fn load(ctx: &Ctx, id: &str) -> Result<Result<TicketFacts, String>, EngineError> {
        let Some((status, path)) = find_ticket_exact(&ctx.home, id)? else {
            return Ok(Err(format!("{id} 티켓이 없다. `pm board list` 로 번호를 본다")));
        };
        let front = match load_ticket(&path) {
            Ok((front @ Value::Map(_), _)) => front,
            Ok(_) => return Ok(Err(format!("{id} 의 머리말을 읽을 수 없다. `pm board lint` 로 본다"))),
            Err(error) => return Ok(Err(format!("{id} 를 읽을 수 없다. {}", EngineError::from(crate::ticket_store::load_error(error)).detail))),
        };
        let text = read_text_keep_newlines(&path)?;
        let rounds = match load_rounds(&tickets_dir(&ctx.home), id) {
            Ok(rounds) => rounds,
            Err(RoundsLoadError::Rounds(error)) => return Ok(Err(format!("{id} 의 라운드를 읽을 수 없다. {error}"))),
            Err(RoundsLoadError::Engine(error)) => return Err(error),
        };
        Ok(Ok(TicketFacts {
            id: id.to_string(),
            status,
            path,
            title: front_text(&front, "title").unwrap_or_default(),
            tier: front_text(&front, "tier"),
            cluster: ticket_cluster(id, Some(&front))?,
            text,
            rounds,
            front,
        }))
    }

    /// 머리말의 `touches`(글이면 하나).
    pub fn touches(&self) -> Vec<String> {
        match self.front.get("touches") {
            Some(Value::Str(touch)) => vec![touch.clone()],
            Some(Value::Seq(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
            _ => Vec::new(),
        }
    }

    /// 리뷰 라운드 `review` 가 볼 제출된 구현 라운드. 앞의 끝난 리뷰보다 뒤이고 이 리뷰보다 앞이다. 없으면 한 번으로 끝나는 리뷰다.
    pub fn rounds_to_compare(&self, review: &str) -> Vec<&Round> {
        let before = parse_round_filename(review).map_or(u64::MAX, |(ordinal, _)| ordinal);
        let reviewer = SessionRole::CodeReviewer.as_str();
        let finished = self.rounds.iter().filter(|round| round.role == reviewer && round.ordinal < before && review_stage(&submit_records(&round.text)) == ReviewStage::Done);
        let after = finished.map(|round| round.ordinal).max().unwrap_or(0);
        let developer = SessionRole::Developer.as_str();
        self.rounds.iter().filter(|round| round.role == developer && (after + 1..before).contains(&round.ordinal) && !submit_records(&round.text).is_empty()).collect()
    }

    /// 상태, 글, 라운드가 같은가.
    pub fn same(&self, other: &TicketFacts) -> bool {
        (&self.path, &self.text, &self.rounds) == (&other.path, &other.text, &other.rounds)
    }

    /// 이 task 가 잡은 티켓이 아닌 까닭. 잡은 것이면 None 이다.
    pub fn claim_problem(&self, ctx: &Ctx, task: &str) -> Result<Option<String>, PmError> {
        if self.status == "done" {
            return Ok(Some(format!("{} 는 끝난 티켓이다. 다시 맡기려면 `pm board reopen {} --reason '<사유>'` 뒤에 잡는다", self.id, self.id)));
        }
        if self.status != "claimed" {
            return Ok(Some(format!("{} 를 아직 잡지 않았다 ({}). `pm board claim {} --task {task}`", self.id, self.status, self.id)));
        }
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &self.front, Some(task), None)?;
        Ok((!verdict.ok || verdict.owner.is_none())
            .then(|| format!("{} 는 이 task 가 잡은 티켓이 아니다 ({})", self.id, verdict.owner.unwrap_or_else(|| "잡은 쪽이 적혀 있지 않음".into()))))
    }

    /// 그 역할의 마지막 라운드.
    pub fn last_round(&self, role: &str) -> Option<&Round> {
        self.rounds.iter().filter(|round| round.role == role).max_by_key(|round| round.ordinal)
    }

    /// 제출한 마지막 라운드. 판정만 내고 대조를 내지 않은 리뷰는 아직 낸 것이 아니다.
    pub fn last_submitted(&self, role: &str) -> Option<&Round> {
        self.rounds.iter().filter(|round| round.role == role && review_stage(&submit_records(&round.text)) == ReviewStage::Done).max_by_key(|round| round.ordinal)
    }

    /// 다 내지 않은 마지막 라운드. 새 파일을 열지 않고 이어 쓴다.
    pub fn open_round(&self, role: &str) -> Option<&Round> {
        self.last_round(role).filter(|round| review_stage(&submit_records(&round.text)) != ReviewStage::Done)
    }
}

/// 티켓의 `touches` 가 드는 슬롯의 파일들과, 파일로 풀지 못한 touch 의 (글, 까닭).
pub fn ticket_files(ctx: &Ctx, ticket: &TicketFacts, repo: &str, tree: &Path) -> Result<(Vec<String>, Vec<(String, String)>), EngineError> {
    let docs = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    let touches = work_touches(&docs, &ticket.touches())?;
    Ok((touched_files(&docs, &touches.paths, repo, tree)?, touches.unresolved))
}

/// `work.round`(`T-0012/02-developer.md`)의 파일.
pub fn round_path(ctx: &Ctx, round: &str) -> PathBuf {
    round.split('/').fold(rounds_dir(&tickets_dir(&ctx.home)), |path, part| path.join(part))
}

/// 라운드 파일 이름(`T-0012/02-developer.md` 의 뒤쪽).
pub fn round_file(round: &str) -> &str {
    round.rsplit('/').next().unwrap_or(round)
}

/// 커밋된 글로 본 리뷰 라운드의 단계. 작업 파일의 기록 줄은 리뷰하는 세션이 고칠 수 있어 보지 않는다.
pub fn committed_review_stage(ctx: &Ctx, round: &str) -> Result<ReviewStage, PmError> {
    let text = committed_text(ctx, Place::Board, &round_path(ctx, round))?;
    Ok(review_stage(&text.as_deref().map(submit_records).unwrap_or_default()))
}

/// 이 세션이 맡은 리뷰의 티켓에 있는 구현 라운드(티켓, 파일 이름) 전부.
pub(crate) fn reviewed_developer_rounds(ctx: &Ctx, row: &SessionRow) -> Result<Vec<(String, String)>, PmError> {
    let mut found = Vec::new();
    for ticket in row.work.iter().filter(|work| work.role == SessionRole::CodeReviewer.as_str()).filter_map(|work| work.ticket.as_ref()) {
        let folder = rounds_dir(&tickets_dir(&ctx.home)).join(ticket);
        for name in listed_names(&folder).map_err(EngineError::from)? {
            if parse_round_filename(&name).is_some_and(|(_, role)| role == SessionRole::Developer.as_str()) {
                found.push((ticket.clone(), name));
            }
        }
    }
    Ok(found)
}

/// 이 세션이 아직 볼 수 없는 구현 라운드(티켓, 파일 이름) — 맡은 리뷰가 두 번에 나눠 내는 것이고 판정을 올리지 않은 티켓의 `NN-developer.md` 전부.
/// 앞 리뷰에서 본 것도 든다.
pub fn hidden_rounds(ctx: &Ctx, row: &SessionRow) -> Result<Vec<(String, String)>, PmError> {
    let mut hidden = Vec::new();
    let rounds = reviewed_developer_rounds(ctx, row)?;
    if rounds.is_empty() {
        return Ok(hidden);
    }
    for works in row.work.chunk_by(|work, next| work.message == next.message) {
        let mut compares = false;
        for work in works.iter().filter(|work| work.role == SessionRole::CodeReviewer.as_str()) {
            let (Some(ticket), Some(round)) = (&work.ticket, &work.round) else { continue };
            // 읽을 수 없는 티켓은 볼 라운드가 있는 것으로 본다.
            compares |= TicketFacts::load(ctx, ticket)?.map_or(true, |facts| !facts.rounds_to_compare(round_file(round)).is_empty());
        }
        for work in works.iter().filter(|work| compares && work.role == SessionRole::CodeReviewer.as_str()) {
            let (Some(ticket), Some(round)) = (&work.ticket, &work.round) else { continue };
            if committed_review_stage(ctx, round)? == ReviewStage::Open {
                hidden.extend(rounds.iter().filter(|(of, _)| of == ticket).cloned());
            }
        }
    }
    Ok(hidden)
}

/// 감춘 구현 라운드를 대신하는 줄.
pub fn hidden_line(count: usize) -> String {
    format!("구현 라운드 {count}건은 판정을 낸 뒤에 보인다")
}

/// 세션에 보이는 경로. 하네스의 셸이 Git Bash 일 수도 있어 Windows 에서도 `/` 로 적는다.
pub fn shown(ctx: &Ctx, path: &Path) -> String {
    rel_to_repo(&ctx.home, path).replace('\\', "/")
}

/// 세션에 보이는 라운드 파일의 경로.
pub fn round_shown(ctx: &Ctx, round: &str) -> String {
    shown(ctx, &round_path(ctx, round))
}

/// 한 task 의 세션들이 맡은 열린 일.
pub fn open_work<'r>(records: &'r Records, task: &'r str) -> impl Iterator<Item = (&'r SessionRow, &'r Work)> {
    records.sessions.iter().filter(move |row| row.task == task).flat_map(|row| row.work.iter().map(move |work| (row, work)))
}

/// 대여 기록을 읽는다(오류는 엔진 오류).
pub fn records_of(ctx: &Ctx) -> Result<Records, PmError> {
    Ok(read_records(&ctx.home).map_err(EngineError::from)?)
}

/// 세션 이름의 역할 카드.
pub fn role_card(ctx: &Ctx, name: &str) -> PathBuf {
    let role = parse_session_name(name).map_or(SessionRole::Researcher, |name| name.role);
    wiki_dir(&ctx.home).join("roles").join(format!("{}.md", role.as_str()))
}

/// 고치던 파일을 적는 수. 넘는 것은 수로 적는다.
const SHOWN_FILES: usize = 20;
const SHORT_SHA_CHARS: usize = 7;

/// 맡은 일 하나의 요약 — 대상과 슬롯, 티켓 파일, 앞 라운드, 고치던 파일, 이미 한 커밋. 파일의 내용은 싣지 않는다. 판정을 내지 않은 리뷰면 구현 라운드는 수만
/// 적는다.
pub fn work_summary(ctx: &Ctx, records: &Records, row: &SessionRow, work: &Work) -> Result<Vec<String>, PmError> {
    let slot = work.slot.as_deref().map(|slot| format!(", 슬롯 {slot}")).unwrap_or_default();
    let mut lines = vec![format!("  {} {}{slot}", work.target(), SessionRole::work_label(&work.role))];
    if let Some(ticket) = &work.ticket {
        let hidden = if work.role == SessionRole::CodeReviewer.as_str() { hidden_rounds(ctx, row)? } else { Vec::new() };
        match TicketFacts::load(ctx, ticket)? {
            Ok(facts) => {
                lines.push(format!("  티켓 {}", shown(ctx, &facts.path)));
                let (unseen, seen): (Vec<_>, Vec<_>) = facts.rounds.iter().partition(|round| hidden.iter().any(|(of, file)| of == ticket && *file == round.file_name));
                let earlier = seen.iter().map(|round| format!("{ticket}/{}", round.file_name)).filter(|round| work.round.as_deref() != Some(round));
                lines.extend(earlier.map(|round| format!("  앞 라운드 {}", round_shown(ctx, &round))));
                if !unseen.is_empty() {
                    lines.push(format!("  {}", hidden_line(unseen.len())));
                }
            }
            Err(problem) => lines.push(format!("  {problem}")),
        }
    }
    let leases = records.leases.iter().filter(|lease| work.slot.as_deref() == Some(&lease.slot));
    let files: Vec<&str> = leases.flat_map(|lease| &lease.editing).filter(|(_, id)| *id == row.id).map(|(path, _)| path.as_str()).collect();
    if !files.is_empty() {
        let more = if files.len() > SHOWN_FILES { format!(" 외 {}개", files.len() - SHOWN_FILES) } else { String::new() };
        lines.push(format!("  고치던 파일: {}{more}", files[..files.len().min(SHOWN_FILES)].join(", ")));
    }
    if !work.commits.is_empty() {
        let shas: Vec<&str> = work.commits.iter().map(|commit| commit.sha.get(..SHORT_SHA_CHARS).unwrap_or(&commit.sha)).collect();
        lines.push(format!("  이미 한 커밋: {}", shas.join(", ")));
    }
    Ok(lines)
}
