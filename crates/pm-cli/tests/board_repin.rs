//! `pm board verified-at-repin` 명령 시험(R5-02 설계 8장 재핀 차례·9.4절·다른 동작 21·22).
//!
//! Python `test_domain_freshness.py` 의 CLI 시험(1353·1373·1394·1468·1504)과 측정 V01~V08·V11·V13 꼴의 출력 바이트다. 홈 뿌리가
//! git 저장소이고 소유 저장소는 `self` 다. 출력 경로는 홈 기준 `/` 경로(`as_posix`)다.

use crate::common;
use crate::logadr_support;

use logadr_support::*;

const ARCH: &str = ".project_manager/wiki/architecture.md";
const STATUS: &str = ".project_manager/wiki/status.md";
const ALPHA: &str = ".project_manager/wiki/domain/alpha.md";
const ARCH_TEXT: &str = "---\ntitle: architecture\ntype: architecture\nverified_at: deadbeef\n---\n\n# A\n";
const STATUS_TEXT: &str = "---\ntitle: status\ntype: status\n---\n\n# S\n";
const ALPHA_TEXT: &str = "---\ntitle: 알파\ntype: concept\ncovers:\n  - src/**\nupdated: 2026-12-01\n---\n\n# 알파\n\n본문\n";

/// 현재-진실 문서 둘과 domain 페이지 하나(측정 `pages` 꼴)를 커밋한 홈과 HEAD.
fn home(tag: &str) -> (LHome, String) {
    let h = LHome::new(tag);
    h.write(ARCH, ARCH_TEXT);
    h.write(STATUS, STATUS_TEXT);
    h.write(ALPHA, ALPHA_TEXT);
    h.write(".project_manager/wiki/domain/nocov.md", "---\ntitle: 커버 없음\ntype: concept\n---\n");
    h.write("src/a.py", "x = 1\n");
    let head = h.git_init();
    (h, head)
}

/// 측정 V02·V03 — 문서마다 상태 줄과 요약, 다시 돌리면 `same` 과 0개.
#[test]
fn repin_self_updates_then_same() {
    let (h, head) = home("repin-self");
    let run = h.ok(&["board", "verified-at-repin", "--repo", "self"]);
    let line = |state: &str, path: &str| format!("{state}: {path} → repo=self, verified_at={head}\n");
    assert_eq!(
        run.out,
        format!("{}{}{}3개 문서 재핀 (소유 repo=self, verified_at={head}).\n", line("updated", ARCH), line("updated", STATUS), line("updated", ALPHA))
    );
    assert_eq!(run.err, "");
    assert_eq!(h.read(STATUS), format!("---\ntitle: status\ntype: status\nrepo: self\nverified_at: \"{head}\"\n---\n\n# S\n"));
    assert_eq!(h.read(ARCH), format!("---\ntitle: architecture\ntype: architecture\nverified_at: \"{head}\"\nrepo: self\n---\n\n# A\n"));
    let again = h.ok(&["board", "verified-at-repin", "--repo", "self"]);
    assert_eq!(again.out, format!("{}{}{}0개 문서 재핀 (소유 repo=self, verified_at={head}).\n", line("same", ARCH), line("same", STATUS), line("same", ALPHA)));
}

/// `test_repin_cli_dry_run_writes_nothing` — 미리보기 접두, 쓰기 0.
#[test]
fn repin_cli_dry_run_writes_nothing() {
    let (h, head) = home("repin-dry");
    let before = h.tree();
    let run = h.ok(&["board", "verified-at-repin", "--repo", "self", "--sha", &head, "--dry-run"]);
    assert!(run.out.starts_with(&format!("[dry-run] updated: {ARCH} → repo=self, verified_at={head}\n")), "{}", run.out);
    assert!(run.out.ends_with(&format!("[dry-run] 3개 문서 재핀 (소유 repo=self, verified_at={head}).\n")), "{}", run.out);
    assert_eq!(h.tree(), before);
}

/// 짧은 `--sha` 는 full OID 로 풀어 쓴다.
#[test]
fn short_sha_is_resolved_to_full_oid() {
    let (h, head) = home("repin-short");
    let run = h.ok(&["board", "verified-at-repin", "--repo", "self", "--sha", &head[..8], "--page", ALPHA]);
    assert_eq!(run.out, format!("updated: {ALPHA} → repo=self, verified_at={head}\n1개 문서 재핀 (소유 repo=self, verified_at={head}).\n"));
}

/// `test_repin_cli_invalid_sha_fails_loud_without_writing` — 측정 V04·V13(`HEAD` 도 16진 꼴이 아니라 거절).
#[test]
fn repin_cli_invalid_sha_fails_loud_without_writing() {
    let (h, _) = home("repin-badsha");
    let before = h.tree();
    for sha in ["definitely-not-a-sha", "deadbeef", "HEAD"] {
        let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--sha", sha]);
        assert_eq!((run.code, run.out.as_str()), (1, ""));
        assert_eq!(run.err, format!("verified-at-repin: --sha {sha} 가 self repo의 HEAD 선조 commit으로 검증되지 않는다 — 기록 중단.\n"));
    }
    assert_eq!(h.tree(), before);
}

/// 측정 V05·V06·V08 — `--page` 선택과 선택 오류(오류 상태 줄은 표준 오류, 요약 rc 1).
#[test]
fn page_selection_and_selection_errors() {
    let (h, head) = home("repin-page");
    let run = h.ok(&["board", "verified-at-repin", "--repo", "self", "--page", ALPHA, "--dry-run"]);
    assert_eq!(run.out, format!("[dry-run] updated: {ALPHA} → repo=self, verified_at={head}\n[dry-run] 1개 문서 재핀 (소유 repo=self, verified_at={head}).\n"));
    let before = h.tree();
    let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--page", "nosuch.md"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert_eq!(
        run.err,
        format!("error:enumeration:--page 'nosuch.md': 문서가 존재하지 않음: nosuch.md → repo=self, verified_at={head}\nverified-at-repin: 전 대상 검증 실패 — 무변경·재핀 중단: nosuch.md(error:enumeration:--page 'nosuch.md': 문서가 존재하지 않음)\n")
    );
    let nocov = ".project_manager/wiki/domain/nocov.md";
    let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--page", nocov]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with(&format!("error:enumeration:--page '{nocov}': covers 보유·비-draft domain 문서가 아님: {nocov} → ")), "{}", run.err);
    assert_eq!(h.tree(), before);
}

/// `test_repin_validation_failure_is_nonzero_and_changes_nothing` — 한 문서가 머리말이 없으면 앞 문서도 쓰지 않는다.
#[test]
fn repin_validation_failure_is_nonzero_and_changes_nothing() {
    let (h, head) = home("repin-valid");
    h.write(STATUS, "frontmatter 없음\n");
    let before = h.tree();
    let run = h.run(&["board", "verified-at-repin", "--repo", "self"]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.out,
        format!("not-written:validation-failed: {ARCH} → repo=self, verified_at={head}\nnot-written:validation-failed: {ALPHA} → repo=self, verified_at={head}\n")
    );
    assert!(run.err.contains(&format!("verified-at-repin: 전 대상 검증 실패 — 무변경·재핀 중단: {STATUS}(error:")), "{}", run.err);
    assert_eq!(h.tree(), before);
}

/// 측정 V11 — 여러 줄 `repo` 값은 교체 불가 오류, 전부 쓰지 않음.
#[test]
fn multiline_freshness_value_aborts_all() {
    let (h, head) = home("repin-v11");
    h.write(".project_manager/wiki/domain/gamma.md", "---\ntitle: 감마\ncovers: [src/**]\nrepo: >\n  self\nupdated: 2026-12-01\n---\n본문\n");
    let before = h.tree();
    let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--sha", &head]);
    assert_eq!(run.code, 1);
    let gamma = ".project_manager/wiki/domain/gamma.md";
    let state = format!("error:yaml:다중행/복합 freshness 값 안전 교체 불가(변환값 repo='self self', verified_at='{head}')");
    assert!(run.err.starts_with(&format!("{state}: {gamma} → repo=self, verified_at={head}\n")), "{}", run.err);
    assert!(run.err.ends_with(&format!("verified-at-repin: 전 대상 검증 실패 — 무변경·재핀 중단: {gamma}({state})\n")), "{}", run.err);
    assert_eq!(h.tree(), before);
}

/// `test_repin_cli_write_failure_is_nonzero_and_names_changed_files` 바꿔 옮김 — 둘째 문서의 임시 이름 자리에 폴더를 두어 그 쓰기만
/// 실패시킨다. 앞 문서는 바뀌고 실패 문서는 원래 바이트, 뒤 문서는 쓰지 않는다.
#[test]
fn repin_cli_write_failure_is_nonzero_and_names_changed_files() {
    let (h, head) = home("repin-write");
    h.write(&format!(".project_manager/wiki/.status.md.{}.tmp/x", std::process::id()), "");
    let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--sha", &head]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.out,
        format!("updated: {ARCH} → repo=self, verified_at={head}\nnot-written:write-failed: {ALPHA} → repo=self, verified_at={head}\n")
    );
    assert!(run.err.starts_with("error:write:"), "{}", run.err);
    assert!(run.err.ends_with(&format!("verified-at-repin: 쓰기 실패({STATUS}) — 이미 변경된 파일: {ARCH}\n")), "{}", run.err);
    assert!(h.read(ARCH).contains(&format!("\nverified_at: \"{head}\"\n")));
    assert_eq!((h.read(STATUS), h.read(ALPHA)), (STATUS_TEXT.to_string(), ALPHA_TEXT.to_string()));
}

/// `test_repin_cli_unexpandable_upstream_user_fails_before_writing` 바꿔 옮김 — unix 의 없는 사용자 `~`(Windows 흉내는 옮기지 않음).
#[cfg(unix)]
#[test]
fn repin_cli_unexpandable_upstream_user_fails_before_writing() {
    let (h, _) = home("repin-tilde");
    h.write(".project_manager/local.conf", "upstream.path=~codex_user_that_must_not_exist_0470/owner\n");
    let before = h.tree();
    let run = h.run(&["board", "verified-at-repin", "--repo", "upstream"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("verified-at-repin: 소유 repo 미해소 — ") && run.err.contains("경로 해소 실패"), "{}", run.err);
    assert_eq!(h.tree(), before);
}

/// HEAD 가 없는 저장소(커밋 0)는 rc 1 `HEAD 조회 실패`.
#[test]
fn head_lookup_failure_is_rc1() {
    let h = LHome::new("repin-nohead");
    h.write(ARCH, ARCH_TEXT);
    common::git(&h.tmp, &h.root, &["init", "-q"]);
    common::git(&h.tmp, &h.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let run = h.run(&["board", "verified-at-repin", "--repo", "self"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(run.err, "verified-at-repin: self repo HEAD 조회 실패 — 기준 sha 미정.\n");
}

/// 다른 동작 22 — git 을 찾지 못하면 엔진 오류(rc 1 글이 아님), 쓰기 0.
#[test]
fn git_missing_is_engine_error() {
    let (h, _) = home("repin-nogit");
    let before = h.tree();
    let empty = h.tmp.0.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let run = h.run_env(&["board", "verified-at-repin", "--repo", "self"], &[("PATH", empty.to_str().unwrap())]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert_eq!(h.tree(), before);
}

/// 다른 동작 21 — `--page` 고리 링크는 엔진 오류, 쓰기 0.
#[cfg(unix)]
#[test]
fn page_symlink_loop_is_engine_error() {
    let (h, _) = home("repin-loop");
    let domain = h.path(".project_manager/wiki/domain");
    std::os::unix::fs::symlink(domain.join("loop-b.md"), domain.join("loop-a.md")).unwrap();
    std::os::unix::fs::symlink(domain.join("loop-a.md"), domain.join("loop-b.md")).unwrap();
    let run = h.run(&["board", "verified-at-repin", "--repo", "self", "--page", ".project_manager/wiki/domain/loop-a.md"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] RuntimeError: Symlink loop from '"), "{run:?}");
}

/// 인자: `--repo` 필수·고정 값, `--page` 되풀이(해석 오류 2).
#[test]
fn repin_usage_errors_are_clap_errors() {
    let h = LHome::new("repin-usage");
    for args in [&["board", "verified-at-repin"][..], &["board", "verified-at-repin", "--repo", "other"]] {
        assert_usage_error(&h.run(args));
    }
}
