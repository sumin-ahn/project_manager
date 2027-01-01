//! 세션 명령이 board 에서 읽는 것 — 티켓 하나의 머리말, 글, 라운드 (ADR-0116).
//!
//! 읽지 못한 티켓은 오류로 멈추지 않고 까닭 글을 돌려준다. 부르는 쪽이 티켓마다의 까닭을 모아 한 번에 낸다.

use crate::ctx::Ctx;
use crate::doc_affected::{touched_files, work_touches};
use crate::finish_store::touches_of;
use crate::freshness_lint::DocCtx;
use crate::fs::{listed_names, read_text_keep_newlines};
use crate::paths::{rel_to_repo, tickets_dir, wiki_dir};
use crate::pool_store::{read_records, Records};
use crate::record_push::{committed_text, Place};
use crate::stores::{load_rounds, rounds_dir, RoundsLoadError};
use crate::ticket_access::ticket_ownership;
use crate::ticket_store::{find_ticket_exact, load_error, load_ticket};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::design_rules::{design_gap, design_state, is_design_review, DesignGap, DESIGN_INVALID, DESIGN_REQUIRED};
use pm_core::exit::{EngineError, PmError};
use pm_core::review::refused_marker_present;
use pm_core::review_state::{last_reviews, parse_pm_review_accepted, repeated_findings, review_engine_error, review_resolution_input_problem, ReviewAccepted};
use pm_core::round_rules::{parse_round_filename, Round};
use pm_core::session_rules::{parse_session_name, review_stage, submit_records, ReviewStage, SessionRole};
use pm_core::worktree_records::{SessionRow, Work};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// 설계를 고치자는 지적의 분류.
const DESIGN_FINDING: &str = "design-proposal";
/// 끝난 티켓의 상태.
const DONE: &str = "done";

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
pub(crate) fn front_text(front: &Value, key: &str) -> Option<String> {
    front.get(key).filter(|value| value.truthy()).map(|value| py_strip(&py_str(value)).to_string()).filter(|text| !text.is_empty())
}

/// 티켓 파일의 머리말과 본문. 읽을 수 없으면 까닭이다. 어디서 읽어도 같은 글이라 한 티켓의 까닭이 두 번 나오지 않는다.
pub(crate) fn read_ticket(ctx: &Ctx, path: &Path) -> Result<(Value, String), String> {
    match load_ticket(path) {
        Ok(read @ (Value::Map(_), _)) => Ok(read),
        Ok(_) => Err(format!("{} 의 머리말을 읽을 수 없다. `pm board lint` 로 본다", shown(ctx, path))),
        Err(error) => Err(format!("{} 를 읽을 수 없다. {}", shown(ctx, path), load_error(error).detail)),
    }
}

impl TicketFacts {
    /// 티켓을 읽는다. 없거나 읽을 수 없으면 까닭이다.
    pub fn load(ctx: &Ctx, id: &str) -> Result<Result<TicketFacts, String>, EngineError> {
        let Some((status, path)) = find_ticket_exact(&ctx.home, id)? else {
            return Ok(Err(format!("{id} 티켓이 없다. `pm board list` 로 번호를 본다")));
        };
        let front = match read_ticket(ctx, &path) {
            Ok((front, _)) => front,
            Err(problem) => return Ok(Err(problem)),
        };
        let text = read_text_keep_newlines(&path)?;
        let rounds = match load_rounds(&tickets_dir(&ctx.home), id) {
            Ok(rounds) => rounds,
            Err(RoundsLoadError::Rounds(error)) => return Ok(Err(format!("{id} 의 라운드를 읽을 수 없다. {error}"))),
            Err(RoundsLoadError::Engine(error)) => return Err(error),
        };
        TicketFacts::from_parts(id, status, path, front, text, rounds).map(Ok)
    }

    /// 읽은 것으로 만든다.
    pub fn from_parts(id: &str, status: String, path: PathBuf, front: Value, text: String, rounds: Vec<Round>) -> Result<TicketFacts, EngineError> {
        Ok(TicketFacts {
            id: id.to_string(),
            status,
            path,
            title: front_text(&front, "title").unwrap_or_default(),
            tier: front_text(&front, "tier"),
            cluster: ticket_cluster(id, Some(&front))?,
            text,
            rounds,
            front,
        })
    }

    /// 마지막 리뷰들을 커밋된 글로 본다. 판정까지만 올린 리뷰의 작업 파일에 적힌 기록 줄은 리뷰하는 세션이 고칠 수 있어 믿지 않는다.
    pub fn trust_committed_verdicts(&mut self, ctx: &Ctx) -> Result<(), PmError> {
        let last: Vec<u64> = last_reviews(&self.rounds).iter().map(|round| round.ordinal).collect();
        for round in self.rounds.iter_mut().filter(|round| last.contains(&round.ordinal)) {
            let path = round_path(ctx, &format!("{}/{}", self.id, round.file_name));
            if let Some(text) = committed_text(ctx, Place::Board, &path)?.filter(|text| review_stage(&submit_records(text)) == ReviewStage::Verdict) {
                round.text = text;
            }
        }
        Ok(())
    }

    /// 파일 없이 만든 티켓.
    #[cfg(test)]
    pub(crate) fn in_memory(id: &str, status: &str, text: String, rounds: Vec<Round>) -> TicketFacts {
        let (front, _) = pm_core::ticket_rules::parse_ticket_text(&text, id).unwrap();
        TicketFacts::from_parts(id, status.to_string(), PathBuf::new(), front, text, rounds).unwrap()
    }

    /// 머리말의 `touches`.
    pub fn touches(&self) -> Result<Vec<String>, EngineError> {
        touches_of(&self.path, &self.front)
    }

    /// 머리말. 있는 칸이 매핑인 것은 읽을 때 보았다.
    pub fn front(&self) -> &Value {
        &self.front
    }

    /// 제출한 라운드들. 판정만 내고 대조를 내지 않은 리뷰는 들지 않는다.
    pub fn submitted_rounds(&self) -> Vec<Round> {
        self.rounds.iter().filter(|round| review_stage(&submit_records(&round.text)) == ReviewStage::Done).cloned().collect()
    }

    /// 구현 앞에 남은 설계의 일. 안쪽 `Err` 는 머리말이나 리뷰의 판정을 읽을 수 없는 까닭이다.
    pub fn design_gap(&self) -> Result<Result<Option<DesignGap>, String>, EngineError> {
        let design = self.front.get("design").unwrap_or(&Value::Null);
        let state = design_state(design);
        if state == DESIGN_INVALID {
            return Ok(Err(format!("{} 의 design 값 {:?} 를 읽을 수 없다. 고치기: `pm board edit {} --design required`(설계가 필요 없으면 n/a)", self.id, py_str(design), self.id)));
        }
        let design_of = |found: ReviewAccepted| -> Vec<(u64, bool)> {
            found.accepted.iter().zip(&found.seen).map(|((finding, _), seen)| (*seen, finding.design_change || finding.classification == DESIGN_FINDING)).collect()
        };
        let mut accepted = match parse_pm_review_accepted(&self.text, &self.settled_rounds()) {
            _ if self.last_submitted(SessionRole::CodeReviewer.as_str()).is_none() => Vec::new(),
            Ok(found) => design_of(found),
            Err(error) if error.json_too_deep => return Err(review_engine_error(error)),
            Err(error) => return Ok(Err(format!("{} 의 판정을 읽을 수 없다({}). {}을 고친 뒤 맡긴다", self.id, error.message, error.unreadable_place()))),
        };
        // 두 번 이어 풀리지 않은 지적은 어떤 것이든 설계로 되돌린다.
        if !accepted.is_empty() {
            accepted.extend(self.repeated()?.into_iter().map(|(_, ordinal)| (ordinal, true)));
        }
        let gap = design_gap(state == DESIGN_REQUIRED, &self.submitted_rounds(), &accepted);
        // 구현을 이미 냈으면 그 앞의 설계 리뷰는 구현을 막지 않는다. 종결은 `cluster_next` 가 막는다.
        let unsent = || self.unsent_design_review().filter(|_| self.reviews_design(u64::MAX)).and_then(|_| self.last_submitted(SessionRole::Architect.as_str())).map(|design| DesignGap::NotReviewed { design: design.ordinal });
        Ok(Ok(gap.or_else(unsent)))
    }

    fn repeated(&self) -> Result<Vec<(String, u64)>, EngineError> {
        repeated_findings(&self.text, &self.settled_rounds(), None).map_err(review_engine_error)
    }

    /// 순번 `review` 에서 두 번 이어 풀리지 않은 것이 된 지적들.
    pub fn repeated_at(&self, review: u64) -> Result<Vec<String>, EngineError> {
        Ok(self.repeated()?.into_iter().filter(|(_, ordinal)| *ordinal == review).map(|(id, _)| id).collect())
    }

    /// 순번 `ordinal` 의 리뷰가 설계를 보는 것인가. 내지 않은 라운드는 세지 않는다.
    pub fn reviews_design(&self, ordinal: u64) -> bool {
        is_design_review(&self.submitted_rounds(), ordinal)
    }

    /// 리뷰 라운드 `review`(파일 이름)가 볼 설계 라운드. 구현을 보는 리뷰면 None 이다.
    pub fn reviewed_design(&self, review: &str) -> Option<&Round> {
        let (before, _) = parse_round_filename(review)?;
        let designs = self.rounds.iter().filter(|round| round.role == SessionRole::Architect.as_str() && round.ordinal < before && !submit_records(&round.text).is_empty());
        designs.max_by_key(|round| round.ordinal).filter(|_| self.reviews_design(before))
    }

    /// 아직 리뷰하지 않은 설계 라운드. 뒤에 낸 리뷰가 없는 마지막 것이다. 낸 리뷰가 있어도 글을 적고 내지 않은 리뷰가 있으면 끝나지 않은 것이다.
    pub fn design_to_review(&self) -> Option<&Round> {
        let reviewed = self.last_submitted(SessionRole::CodeReviewer.as_str()).map_or(0, |review| review.ordinal);
        self.last_submitted(SessionRole::Architect.as_str()).filter(|design| design.ordinal > reviewed || self.unsent_design_review().is_some())
    }

    /// `name` 의 리뷰 라운드 `review` 가 볼 제출된 구현 라운드. 앞의 끝난 리뷰보다 뒤이고 이 리뷰보다 앞이다. 다른 세션이 같은 변경을 먼저 본 것은 세지
    /// 않는다. 없으면 한 번으로 끝나는 리뷰다. 설계를 보는 리뷰에는 없다.
    pub fn rounds_to_compare(&self, review: &str, name: &str) -> Vec<&Round> {
        let before = parse_round_filename(review).map_or(u64::MAX, |(ordinal, _)| ordinal);
        if self.reviews_design(before) {
            return Vec::new();
        }
        let (reviewer, developer) = (SessionRole::CodeReviewer.as_str(), SessionRole::Developer.as_str());
        let developed: Vec<&Round> = self.rounds.iter().filter(|round| round.role == developer && round.ordinal < before && !submit_records(&round.text).is_empty()).collect();
        let finished = self.rounds.iter().filter(|round| round.role == reviewer && round.ordinal < before && review_stage(&submit_records(&round.text)) == ReviewStage::Done);
        let settled = finished.filter(|round| submitted_as(round, name) || developed.iter().any(|later| later.ordinal > round.ordinal));
        let after = settled.map(|round| round.ordinal).max().unwrap_or(0);
        developed.into_iter().filter(|round| round.ordinal > after).collect()
    }

    /// 상태, 글, 라운드가 같은가. 내지 않은 리뷰의 글은 다른 세션이 쓰는 중일 수 있어 보지 않는다.
    pub fn same(&self, other: &TicketFacts) -> bool {
        let writing = |round: &Round| round.role == SessionRole::CodeReviewer.as_str() && submit_records(&round.text).is_empty();
        let same_round = |(one, other): (&Round, &Round)| one == other || (one.file_name == other.file_name && writing(one) && writing(other));
        (&self.path, &self.text, self.rounds.len()) == (&other.path, &other.text, other.rounds.len()) && self.rounds.iter().zip(&other.rounds).all(same_round)
    }

    /// 이 task 가 맡길 수 없는 티켓인 까닭. 초안과 열린 티켓은 맡길 때 올리고 잡는다.
    pub fn assign_problem(&self, ctx: &Ctx, task: &str) -> Result<Option<String>, PmError> {
        match self.status.as_str() {
            "claimed" => {}
            "draft" | "open" => return Ok(None),
            "blocked" => return Ok(Some(format!("{} 는 막아 둔 티켓이다. `pm board unblock {}` 뒤에 맡긴다", self.id, self.id))),
            status => return Ok(Some(format!("{} 는 끝난 티켓이다 ({status}). 다시 맡기려면 `pm board reopen {} --reason '<사유>'` 뒤에 맡긴다", self.id, self.id))),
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

    /// `name` 의 세션이 이어 쓸, 다 내지 않은 마지막 라운드. 새 파일을 열지 않는다. 그 뒤에 설계, 구현, 리뷰를 냈으면 차례가 어긋나므로 이어 쓰지 않는다.
    /// 리뷰는 다른 세션이 뒤에 낸 리뷰를 보지 않고, 다른 세션의 열린 일이 쥔 라운드(`taken`)와 다른 세션이 판정까지 낸 라운드를 이어 쓰지 않는다. 글을 적은
    /// 리뷰는 뒤에 설계나 구현을 냈어도 이어 쓴다. 적은 지적이 남아 있기 때문이다.
    /// 자기가 판정까지 낸 것이 있으면 그것이 먼저고, 글을 적은 것이 빈 양식보다 먼저다.
    pub fn open_round(&self, role: &str, name: &str, taken: &[&str]) -> Option<&Round> {
        let reviewer = SessionRole::CodeReviewer.as_str();
        let stage = |round: &Round| review_stage(&submit_records(&round.text));
        let mine = |round: &Round| {
            role != reviewer || (!taken.contains(&format!("{}/{}", self.id, round.file_name).as_str()) && !refused_marker_present(&round.text) && (stage(round) == ReviewStage::Open || submitted_as(round, name)))
        };
        let open = self.rounds.iter().filter(|round| round.role == role && stage(round) != ReviewStage::Done && mine(round)).max_by_key(|round| (submitted_as(round, name), !round.pending, round.ordinal))?;
        let ordered = [SessionRole::Architect, SessionRole::Developer, SessionRole::CodeReviewer].map(SessionRole::as_str);
        let passes = |later: &Round| if role == reviewer && later.role == reviewer { submitted_as(later, name) } else if role == reviewer && !open.pending { false } else { later.role == role || (ordered.contains(&role) && ordered.contains(&later.role.as_str())) };
        let passed = self.rounds.iter().any(|later| later.ordinal > open.ordinal && stage(later) == ReviewStage::Done && passes(later));
        (!passed).then_some(open)
    }

    /// 글을 적었으나 내지 않은 구현 라운드. 빈 양식과, 그 뒤에 설계나 구현이나 리뷰를 낸 것은 세지 않는다.
    pub fn unsent_development(&self) -> Option<&Round> {
        let sent = [SessionRole::Architect, SessionRole::Developer, SessionRole::CodeReviewer].iter().filter_map(|role| self.last_submitted(role.as_str())).map(|round| round.ordinal).max();
        let left = |round: &&Round| round.role == SessionRole::Developer.as_str() && !round.pending && sent.is_none_or(|sent| round.ordinal > sent);
        self.rounds.iter().filter(left).max_by_key(|round| round.ordinal)
    }

    /// 글을 적고 다 내지 않은 리뷰인가. 판정까지만 낸 것도 든다. 1.x 의 엔진이 거부한 것은 `open_round` 가 이어 쓰지 않아 빠진다.
    fn is_unsent_review(round: &Round) -> bool {
        round.role == SessionRole::CodeReviewer.as_str() && !round.pending && review_stage(&submit_records(&round.text)) != ReviewStage::Done
    }

    /// 다 내지 않은 리뷰와 빈 양식을 뺀 라운드들. 그 지적은 아직 정할 것이 아니다.
    pub fn settled_rounds(&self) -> Vec<Round> {
        self.rounds.iter().filter(|round| round.role != SessionRole::CodeReviewer.as_str() || review_stage(&submit_records(&round.text)) == ReviewStage::Done).cloned().collect()
    }

    /// 글을 적고 다 내지 않은 마지막 리뷰 라운드와, 맡기면 그 라운드를 이어 쓸 세션의 이름. 쓰던 세션은 이미 없을 수 있어, 같은 변경의 리뷰를 내지 않은 첫
    /// 이름을 고른다. 한 이름이 같은 변경을 두 번 내면 앞의 지적이 다음 리뷰의 확인에서 빠진다. 판정까지 낸 것은 낸 이름만 이어 쓴다. 끝난 티켓에서는 뒤에 구현을 낸 옛 라운드를 세지 않는다.
    pub fn unsent_review(&self) -> Option<(&Round, String)> {
        let reviewer = SessionRole::CodeReviewer.as_str();
        let works: Vec<u64> = self.submitted_rounds().iter().filter(|round| [SessionRole::Architect, SessionRole::Developer].iter().any(|role| role.as_str() == round.role)).map(|round| round.ordinal).collect();
        let work = works.iter().copied().max().unwrap_or(0);
        let mut left: Vec<&Round> = self.rounds.iter().filter(|round| Self::is_unsent_review(round) && (self.status != DONE || round.ordinal > work)).collect();
        left.sort_by_key(|round| std::cmp::Reverse(round.ordinal));
        let names = || (1..=self.rounds.len() + 1).map(|number| if number == 1 { reviewer.to_string() } else { format!("{reviewer}#{number}") });
        let reviewed = |round: &Round, name: &str| {
            let same_change = |other: &&Round| !works.iter().any(|work| (other.ordinal.min(round.ordinal)..other.ordinal.max(round.ordinal)).contains(work));
            self.rounds.iter().filter(|other| other.role == reviewer && other.ordinal != round.ordinal).filter(same_change).any(|other| submitted_as(other, name))
        };
        left.into_iter().find_map(|round| {
            let by = submit_records(&round.text).pop().map(|record| record.by);
            let name = by.into_iter().chain(names().filter(|name| !reviewed(round, name))).find(|name| self.open_round(reviewer, name, &[]).is_some_and(|open| open.ordinal == round.ordinal))?;
            Some((round, name))
        })
    }

    /// 앞서 한 리뷰에 할 일이 남았는가. 다 내지 않은 리뷰나 풀리지 않은 지적이다.
    pub fn review_left(&self) -> Result<bool, EngineError> {
        Ok(self.unsent_review().is_some() || (self.last_submitted(SessionRole::CodeReviewer.as_str()).is_some() && review_resolution_input_problem(&self.text, &self.settled_rounds())?.is_some()))
    }

    /// 그것이 설계를 보는 리뷰일 때.
    pub fn unsent_design_review(&self) -> Option<(&Round, String)> {
        self.unsent_review().filter(|(round, _)| self.reviews_design(round.ordinal))
    }
}

/// `name` 의 세션이 낸 라운드인가.
fn submitted_as(round: &Round, name: &str) -> bool {
    submit_records(&round.text).iter().any(|record| record.by == name)
}

/// 티켓의 `touches` 가 드는 슬롯의 파일들과, 파일로 풀지 못한 touch 의 (글, 까닭).
pub fn ticket_files(ctx: &Ctx, ticket: &TicketFacts, repo: &str, tree: &Path) -> Result<(Vec<String>, Vec<(String, String)>), EngineError> {
    let docs = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    let touches = work_touches(&docs, &ticket.touches()?)?;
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
            compares |= TicketFacts::load(ctx, ticket)?.map_or(true, |facts| !facts.rounds_to_compare(round_file(round), &row.name).is_empty());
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

/// 한 task 가 맡긴 열린 일. 프로젝트의 세션이 맡은 것도 든다.
pub fn open_work<'r>(records: &'r Records, task: &'r str) -> impl Iterator<Item = (&'r SessionRow, &'r Work)> {
    records.sessions.iter().flat_map(|row| row.work.iter().map(move |work| (row, work))).filter(move |(row, work)| records.work_task(row, work) == Some(task))
}

/// 구현의 리뷰가 열린 슬롯과 그 시험 사본을 쓰는 세션. 먼저 맡은 세션이다.
pub fn copy_users(records: &Records) -> Vec<(String, u64)> {
    let mut reviews: Vec<(u64, &str, u64)> = records
        .sessions
        .iter()
        .flat_map(|row| row.work.iter().filter(|work| work.role == SessionRole::CodeReviewer.as_str() && work.cluster.is_some()).filter_map(|work| Some((work.message, work.slot.as_deref()?, row.id))))
        .collect();
    reviews.sort_unstable();
    let mut found: Vec<(String, u64)> = Vec::new();
    for (_, slot, id) in reviews {
        if !found.iter().any(|(known, _)| known == slot) {
            found.push((slot.to_string(), id));
        }
    }
    found
}

/// 리뷰마다의 대상과 맡긴 task(`C-coupon (main), C-rate (billing)`). 슬롯을 돌려주어 맡긴 task 를 모르면 대상만이다.
pub fn review_names(records: &Records, row: &SessionRow, works: &[Work]) -> String {
    let mut names: Vec<String> = Vec::new();
    for work in works {
        let name = match records.work_task(row, work) {
            Some(task) => format!("{} ({task})", work.target()),
            None => work.target().to_string(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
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

/// 이 일들의 `work_summary` 가 함께 쓸 감춘 구현 라운드. 티켓의 리뷰가 없으면 읽지 않는다.
pub fn hidden_for(ctx: &Ctx, row: &SessionRow, works: &[Work]) -> Result<Vec<(String, String)>, PmError> {
    if works.iter().any(|work| work.ticket.is_some() && work.role == SessionRole::CodeReviewer.as_str()) { hidden_rounds(ctx, row) } else { Ok(Vec::new()) }
}

/// 맡은 일 하나의 요약 — 대상과 슬롯, 티켓 파일, 앞 라운드, 고치던 파일, 이미 한 커밋. 파일의 내용은 싣지 않는다. 판정을 내지 않은 리뷰면 구현 라운드는 수만
/// 적는다. `hidden` 은 `hidden_for` 다.
pub fn work_summary(ctx: &Ctx, records: &Records, row: &SessionRow, work: &Work, hidden: &[(String, String)]) -> Result<Vec<String>, PmError> {
    let slot = work.slot.as_deref().map(|slot| format!(", 슬롯 {slot}")).unwrap_or_default();
    let task = records.work_task(row, work).filter(|_| row.project_wide()).map(|task| format!(", task {task}")).unwrap_or_default();
    let mut lines = vec![format!("  {} {}{slot}{task}", work.target(), SessionRole::work_label(&work.role))];
    if let Some(ticket) = &work.ticket {
        let hidden = if work.role == SessionRole::CodeReviewer.as_str() { hidden } else { &[] };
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
