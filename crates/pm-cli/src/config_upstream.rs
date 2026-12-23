//! `pm config upstream show | set <값>` — 개발 checkout 경로와 릴리즈 받는 곳 보기·정하기 (Python `cli/config_upstream.cmd_upstream`,
//! R6-07 설계 11.1절).
//!
//! `show`: 첫 줄은 Python 셋 가운데 하나(local.conf 없음·미등록·`<값>  (<url|path>)`, local.conf 는 엄격 읽기 PD2), 둘째 줄은 판 고정의
//! 받는 곳(`release:`, D7). `set`: local.conf 없음 → 형태 안전 검증 → 줄 나눔·제어 문자 → URL 이면 받는 곳 꼴(7.2절)과 고정 판의
//! `SHA256SUMS` 받기(자산 셋이 한 줄씩) 뒤 판 고정 `release=` 만 바꿔 올린다(D4), 경로면 홈 뿌리 기준 폴더·git checkout 확인(D5) 뒤 local.conf
//! `upstream.path` 를 쓴다. 막는 조건은 모두 쓰기 전에 보고 거절은 `[중단] upstream 값 거부 (기록 안 함) — <사유>` 와 1 이다. 보호 검사
//! 계약 다시 설치는 하지 않는다(7단계, D6). `ls-remote` 도달성 확인은 옮기지 않는다(U1-A).

use crate::record::record;
use pm_core::engine_pin::{render_pin, EnginePin, ENGINE_PIN_RELPATH};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::platform::Os;
use pm_core::release_rules::{asset_url, sums_entry, validate_release_base, SumsError, RELEASE_ASSETS, SUMS_NAME};
use pm_core::upstream_rules::{classify_upstream, validate_upstream_value, UpstreamKind};
use pm_infra::ctx::Ctx;
use pm_infra::engine_fetch::{download_bytes, FetchError, DOWNLOAD_TIMEOUT};
use pm_infra::engine_pin_store::read_pin;
use pm_infra::install_conf::write_conf_keys;
use pm_infra::paths::display;
use pm_infra::process::InterruptGuard;
use pm_infra::record_push::{Place, Planned};
use pm_infra::stores::local_config_file;
use pm_infra::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_pycompat::pyfmt::py_repr_str;
use std::path::{Path, PathBuf};

/// local.conf 의 개발 checkout 키.
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// 거절 줄의 머리.
const REFUSED_HEAD: &str = "[중단] upstream 값 거부 (기록 안 함) — ";

/// `pm config upstream show`.
pub(crate) fn show(ctx: &Ctx) -> Result<Exit, PmError> {
    let pin = read_pin(&ctx.home.root)?;
    ctx.out.line(&upstream_line(&ctx.home.local_conf)?);
    ctx.out.line(&release_line(&pin));
    Ok(Exit::Success)
}

/// 첫 줄 — local.conf 없음, 미등록, 또는 값과 갈래.
fn upstream_line(local_conf: &Path) -> Result<String, PmError> {
    if !local_conf.is_file() {
        return Ok(format!("upstream: (local.conf 없음 — {})", display(local_conf)));
    }
    let values = local_config_file(local_conf).map_err(|error| PmError::Engine(EngineError::from(error)))?;
    let value = values.iter().rev().find(|(key, _)| key == UPSTREAM_PATH_KEY).map_or("", |(_, value)| value.trim());
    if value.is_empty() {
        return Ok("upstream: (미등록) — `pm config upstream set <url|path>` 로 설정하라.".to_string());
    }
    Ok(format!("upstream: {value}  ({})", classify_upstream(value).name()))
}

/// 둘째 줄 — 판 고정의 받는 곳.
fn release_line(pin: &EnginePin) -> String {
    if pin.release.is_empty() {
        "release: (없음 — 개발 판 고정. 다른 PC 는 이 판을 받지 못한다)".to_string()
    } else {
        format!("release: {}", pin.release)
    }
}

/// `pm config upstream set <값>` — Ctrl+C 처리기는 받기(curl)에 건다. 깃발이 서면 어느 갈래로 끝나든 130.
pub(crate) fn set(ctx: &Ctx, value: &str) -> Result<Exit, PmError> {
    if !ctx.home.local_conf.is_file() {
        ctx.out.err_line(&format!("[중단] local.conf 없음 ({}) — 먼저 `pm config init` 으로 셋업하라.", display(&ctx.home.local_conf)));
        return Ok(Exit::Rejected);
    }
    if let Err(reason) = validate_upstream_value(value).and_then(|()| refuse_control_characters(value)) {
        return Ok(refuse(ctx, &reason));
    }
    match classify_upstream(value) {
        UpstreamKind::Url => crate::delegate_sub::interruptible(ctx, |guard| set_release(ctx, value, guard)),
        UpstreamKind::Path => set_checkout(ctx, value),
    }
}

/// 줄 나눔·제어 문자(유니코드 줄 구분 포함) — local.conf 한 줄에 쓰는 값이 다른 줄·키를 만들지 않게 쓰기 전에 거절한다.
fn refuse_control_characters(value: &str) -> Result<(), String> {
    const LINE_SEPARATORS: [char; 2] = ['\u{2028}', '\u{2029}'];
    if value.chars().any(|character| character.is_control() || LINE_SEPARATORS.contains(&character)) {
        return Err(format!("upstream 값에 줄 나눔·제어 문자가 있다: {}", py_repr_str(value)));
    }
    Ok(())
}

fn refuse(ctx: &Ctx, reason: &str) -> Exit {
    ctx.out.err_line(&format!("{REFUSED_HEAD}{reason}"));
    Exit::Rejected
}

/// URL — 받는 곳 꼴 → 고정 판의 `SHA256SUMS`(OS 임시 폴더) → 자산 셋이 한 줄씩 → 판 고정 `release=` 만 쓴다.
fn set_release(ctx: &Ctx, value: &str, guard: &InterruptGuard) -> Result<Exit, PmError> {
    let base = match validate_release_base(value) {
        Ok(base) => base,
        Err(reason) => return Ok(refuse(ctx, &reason)),
    };
    let pin = read_pin(&ctx.home.root)?;
    let url = asset_url(&base, Some(&pin.version), SUMS_NAME);
    let fetched = |detail: String| format!("{base} 에서 고정 판 {} 의 SHA256SUMS 를 받지 못했다({detail})", pin.version);
    let bytes = match download_bytes(ctx.env, ctx.cwd, &url, DOWNLOAD_TIMEOUT, Some(guard))? {
        Ok(bytes) => bytes,
        Err(FetchError::Interrupted) => return Ok(Exit::Interrupted),
        Err(FetchError::Failed { code, .. }) => return Ok(refuse(ctx, &fetched(format!("curl 종료 코드 {code}")))),
        Err(FetchError::NoCurl) => return Ok(refuse(ctx, &fetched("curl 을 찾지 못했다".to_string()))),
        Err(FetchError::TimedOut) => return Ok(refuse(ctx, &fetched(format!("{}초 안에 끝나지 않았다", DOWNLOAD_TIMEOUT.as_secs())))),
        Err(FetchError::Launch(text)) => return Err(EngineError::new("OS 오류", format!("curl 을 띄우지 못했다: {text}")).into()),
        Err(FetchError::OptionLike(text)) => return Err(EngineError::new("값 오류", format!("받기 인자가 옵션 꼴이다: {text}")).into()),
    };
    let text = String::from_utf8_lossy(&bytes);
    for asset in RELEASE_ASSETS {
        let problem = match sums_entry(&text, asset) {
            Ok(_) => continue,
            Err(SumsError::Absent(_)) => format!("{asset} 줄이 없다"),
            Err(SumsError::Repeated(_)) => format!("{asset} 줄이 둘 이상이다"),
            Err(SumsError::Malformed(line)) => format!("꼴이 틀렸다({line}째 줄)"),
        };
        return Ok(refuse(ctx, &format!("{base} 에서 고정 판 {} 의 SHA256SUMS {problem}", pin.version)));
    }
    record(ctx, Place::Home, &mut |ctx, edits| {
        // 확인한 SHA256SUMS 는 앞에서 읽은 판의 것이다.
        if read_pin(&ctx.home.root)?.version != pin.version {
            return Ok(Planned::Stop(refuse(ctx, "그 사이 다른 PC 가 고정 판을 바꿨다. 바뀐 것은 없다. 같은 명령을 다시 부른다")));
        }
        let pin = read_pin(&ctx.home.root)?;
        let path = ENGINE_PIN_RELPATH.split('/').fold(ctx.home.root.clone(), |path, part| path.join(part));
        edits.write(&path, render_pin(&EnginePin { release: base.clone(), ..pin }).into_bytes())?;
        Ok(Planned::Go { message: format!("config upstream {base}"), done: format!("✓ 릴리즈 받는 곳 설정: {base} — pm update 가 이 주소에서 받는다") })
    })
}

/// 경로 — `~` 를 푼 값(글에 쓴다)을 홈 뿌리 기준으로 확인(폴더 → git checkout) 뒤 local.conf `upstream.path` 를 쓴다.
fn set_checkout(ctx: &Ctx, value: &str) -> Result<Exit, PmError> {
    let expanded = match expanduser_text(Os::CURRENT, ctx.env, &SystemPasswd, value)? {
        Expansion::Path(path) => path,
        Expansion::NoHome => return Ok(refuse(ctx, &format!("홈 폴더를 정하지 못해 '~' 를 풀지 못했다: {value}"))),
    };
    let shown = display(&PathBuf::from_iter(Path::new(&expanded).components()));
    let checkout = ctx.home.root.join(&expanded);
    if !checkout.is_dir() {
        return Ok(refuse(ctx, &format!("경로 upstream 이 디렉토리가 아니거나 존재하지 않음: {shown}")));
    }
    let output = ctx.git.run(&checkout, &["rev-parse", "--is-inside-work-tree"], &[], None).map_err(EngineError::from)?;
    if output.code != 0 {
        return Ok(refuse(ctx, &format!("경로 upstream 이 git checkout 이 아님: {shown} (`git rev-parse --is-inside-work-tree` 실패).")));
    }
    write_conf_keys(&ctx.home.local_conf, &[(UPSTREAM_PATH_KEY, Some(value))])?;
    ctx.out.line(&format!("✓ upstream 설정: {value}  (path) — `pm update` 가 --from 생략 시 이 값을 쓴다."));
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 줄 나눔(`\n`·`\r`·`\x0b`·`\x0c`·`\x85`·U+2028)과 그 밖 제어 문자는 거절, 보통 글자(한글·빈칸)는 받는다.
    #[test]
    fn control_characters_are_refused_before_writing() {
        for bad in ["a\nb=c", "a\rb", "a\x0bb", "a\x0cb", "a\u{85}b", "a\u{2028}b", "a\u{2029}b", "a\tb", "a\x1bb", "a\x7fb"] {
            assert!(refuse_control_characters(bad).unwrap_err().starts_with("upstream 값에 줄 나눔·제어 문자가 있다: "), "{bad:?}");
        }
        for good in ["../up", "/tmp/폴더 이름", "C:\\up"] {
            assert_eq!(refuse_control_characters(good), Ok(()));
        }
    }
}
