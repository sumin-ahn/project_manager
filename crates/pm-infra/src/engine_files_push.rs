//! 엔진이 맞춘 프로젝트 파일을 PM 홈에 올리기(`pm update`, 자동 맞추기, `pm config add-harness`, `pm config upstream`).
//!
//! 넣을 파일은 이번에 바꾼 것만이 아니라 설치 기록에서 구한다. 그래서 앞에서 올리지 못한 것도 다음에 함께 올라간다.

use crate::board_git;
use crate::ctx::Ctx;
use crate::install_receipt::{load_install_receipt, INSTALL_RECEIPT_RELPATH};
use crate::fs::is_absent;
use crate::record_push::{changed_paths, committed_text, push_record, Place, Planned};
use pm_core::adapter_judgment::content_sha256;
use pm_core::engine_pin::ENGINE_PIN_RELPATH;
use pm_core::exit::{EngineError, PmError};
use pm_core::manifest_rules::MANIFEST_SELF_REL;
use pm_core::shipped_record::{parse_shipped, ShippedEntry};
use pm_pycompat::pyjson::loads;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// 올린 결과. `Ok` 는 출력 끝에 붙일 글(올렸으면 빈 글, 커밋이 끝인 홈이면 그 까닭), `Err` 는 올리지 못한 까닭이다.
pub type Pushed = Result<String, String>;

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 엔진이 관리하는 파일 가운데 git 에 보이는 변경을 커밋해 올린다. 맞춘 파일은 올리지 못해도 그대로 둔다.
pub fn push_engine_files(ctx: &Ctx, written: &[String], message: &str) -> Result<Pushed, PmError> {
    let split = board_git::enabled(&ctx.home, ctx.env)?;
    let (board, home): (Vec<PathBuf>, Vec<PathBuf>) = engine_paths(ctx, written)?.into_iter().partition(|path| split && path.starts_with(&ctx.home.board_root));
    // board 를 뗀 홈은 티켓 양식을 board 저장소에 둔다.
    match push_changed(ctx, Place::Board, &board, message)? {
        Ok(_) => push_changed(ctx, Place::Home, &home, message),
        stopped => Ok(stopped),
    }
}

fn push_changed(ctx: &Ctx, place: Place, paths: &[PathBuf], message: &str) -> Result<Pushed, PmError> {
    let changed = changed_paths(ctx, place, Some(paths))?;
    if changed.is_empty() {
        return Ok(Ok(String::new()));
    }
    let recorded = push_record(ctx, place, &mut |edits| {
        changed.iter().try_for_each(|path| edits.include(path))?;
        Ok(Planned::Go { message: message.to_string(), done: () })
    });
    match recorded {
        Ok(recorded) => Ok(Ok(recorded.expect("멈추지 않는 plan 이다").note)),
        Err(PmError::Reject(why)) => Ok(Err(why)),
        Err(error) => Err(error),
    }
}

/// 이번에 쓴 것(`written`), 기록 셋, 설치 기록의 엔진 소유 파일, 기록한 내용 그대로인 하네스 설정, 커밋된 기록에는 있으나 출하에서 빠져
/// 지운 파일. 출하에서 빠졌지만 사용자가 고쳐 남긴 파일과 사용자가 고친 진입 문서, 하네스 설정은 들지 않는다.
fn engine_paths(ctx: &Ctx, written: &[String]) -> Result<Vec<PathBuf>, PmError> {
    let root = &ctx.home.root;
    let at = |rel: &str| rel.split('/').fold(root.clone(), |path, part| path.join(part));
    let mut paths: BTreeSet<PathBuf> = written.iter().map(|rel| at(rel)).collect();
    paths.extend([INSTALL_RECEIPT_RELPATH, ENGINE_PIN_RELPATH, MANIFEST_SELF_REL].map(at));
    // 1.x 이전이 올리지 못한 것(v2.1.0 에서 다리와 함께 지운다).
    paths.extend(crate::bridge_home::unsent_move(ctx)?);
    let shipped = load_install_receipt(root, ctx.out).map_err(engine)?.map(|receipt| receipt.shipped).unwrap_or_default();
    for (rel, entry) in &shipped {
        let ours = match entry {
            ShippedEntry::EngineOwned { .. } => true,
            ShippedEntry::EntryDocument { .. } => false,
            ShippedEntry::AdapterConfig { sha256, .. } => match std::fs::read(at(rel)) {
                Ok(bytes) => content_sha256(&bytes) == *sha256,
                Err(error) if is_absent(&error) => false,
                Err(error) => return Err(engine(crate::fs::FsError::io(error, &at(rel)))),
            },
        };
        if ours {
            paths.insert(at(rel));
        }
    }
    let committed = match committed_text(ctx, Place::Home, &at(INSTALL_RECEIPT_RELPATH))? {
        Some(text) => loads(&text)
            .map_err(|error| error.to_string())
            .and_then(|document| parse_shipped(&document))
            .map_err(|reason| engine(EngineError::new("값 오류", format!("커밋된 {INSTALL_RECEIPT_RELPATH} 를 읽지 못했다: {reason}"))))?,
        None => Default::default(),
    };
    for (rel, entry) in committed {
        if matches!(entry, ShippedEntry::EngineOwned { .. }) && !shipped.contains_key(&rel) && std::fs::symlink_metadata(at(&rel)).is_err_and(|error| is_absent(&error)) {
            paths.insert(at(&rel));
        }
    }
    Ok(paths.into_iter().collect())
}
