//! 세션 명령이 board 에서 읽는 것 — 티켓 하나의 머리말, 글, 라운드 (ADR-0116).
//!
//! 읽지 못한 티켓은 오류로 멈추지 않고 까닭 글을 돌려준다. 부르는 쪽이 티켓마다의 까닭을 모아 한 번에 낸다.

use crate::ctx::Ctx;
use crate::fs::read_text_keep_newlines;
use crate::paths::{rel_to_repo, tickets_dir};
use crate::pool_store::{read_records, Records};
use crate::stores::{load_rounds, rounds_dir, RoundsLoadError};
use crate::ticket_access::ticket_ownership;
use crate::ticket_store::{find_ticket_exact, load_ticket};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::exit::{EngineError, PmError};
use pm_core::round_rules::Round;
use pm_core::session_rules::submit_records;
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

    /// 제출한 마지막 라운드.
    pub fn last_submitted(&self, role: &str) -> Option<&Round> {
        self.rounds.iter().filter(|round| round.role == role && !submit_records(&round.text).is_empty()).max_by_key(|round| round.ordinal)
    }

    /// 제출하지 않은 마지막 라운드. 새 파일을 열지 않고 이어 쓴다.
    pub fn open_round(&self, role: &str) -> Option<&Round> {
        self.last_round(role).filter(|round| submit_records(&round.text).is_empty())
    }
}

/// `work.round`(`T-0012/02-developer.md`)의 파일.
pub fn round_path(ctx: &Ctx, round: &str) -> PathBuf {
    round.split('/').fold(rounds_dir(&tickets_dir(&ctx.home)), |path, part| path.join(part))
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
