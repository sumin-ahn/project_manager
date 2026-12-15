//! 출하 핵심 묶음의 Rust 쪽 구동기(T-1141, 두 판 대조). Python 쪽은 `tools/twoway/shipcore_drive.py` 이고 같은 꼴의 줄을 낸다.
//!
//! 사용: shipcore_drive <저장소 뿌리>
//!
//! 저장소 뿌리를 실행 홈으로 삼아(스킬 이름) 실행 파일에 넣은 출하 파일의 목록, manifest 항목 출하(board 를 나눈 홈과 아닌 홈),
//! 합친 manifest, 호출 표기 판 표, 출하 파일마다의 그리기 갈래와 설정 변형 V0~V5 의 그린 글 sha256(또는 `오류<TAB>종류<TAB>글`)을
//! 줄마다 찍는다. 엔진 사본 항목은 `engine` 으로 찍는다(Rust 판은 엔진 사본을 넣지 않는다). 엔진 오류는 `[엔진 오류]` 줄과 종료
//! 코드 1 이다.

use pm_core::install_rules::{Weight, HARNESS_TEMPLATE_DIRS};
use pm_core::render_rules::{draw_for, DrawKind};
use pm_core::sha256::sha256_hex;
use pm_infra::env::Env;
use pm_infra::harness::contract::{ListingCtx, ModelListings};
use pm_infra::paths::home_at;
use pm_infra::process::{child_env_of, SystemClock};
use pm_infra::render::RenderCtx;
use pm_infra::shipped::{self, EntryShipping, ShippedError};
use pm_infra::skill_inventory::installed_skill_entry_names;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

const ROLES: [&str; 5] = ["developer", "developer.hard", "researcher", "architect", "code-reviewer"];

fn delegate(harness: &str, model: &str, reasoning: Option<&str>) -> Vec<(String, String)> {
    let mut conf = Vec::new();
    for role in ROLES {
        conf.push((format!("delegate.{role}.harness"), harness.to_string()));
        conf.push((format!("delegate.{role}.model"), model.to_string()));
        if let Some(reasoning) = reasoning {
            conf.push((format!("delegate.{role}.reasoning"), reasoning.to_string()));
        }
    }
    conf
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

/// 설정 변형(이름, conf, 추론 값 확인) — Python 쪽 `VARIANTS` 와 같은 값.
fn variants() -> Vec<(&'static str, Vec<(String, String)>, bool)> {
    let base = pairs(&[("project.name", "Demo")]);
    let pro = pairs(&[("harness.opencode.pro_model", "ollama/glm-5.3:cloud")]);
    let mut v1 = pairs(&[("project.name", "Demo"), ("project.tagline", "한 줄"), ("project.date", "2026-12-11")]);
    v1.extend(pro.clone());
    v1.extend(delegate("claude", "opus", Some("high")));
    let v2 = [base.clone(), pro.clone(), delegate("codex", "gpt-5.5", Some("xhigh"))].concat();
    let v3 = [base.clone(), pro, delegate("opencode", "ollama/glm-5.3:cloud", Some("high"))].concat();
    let v4 = pairs(&[("project.name", ""), ("harness.opencode.pro_model", "")]);
    let v5: Vec<(String, String)> =
        v1.iter().map(|(key, value)| (key.clone(), if key.ends_with(".reasoning") { "ultra".to_string() } else { value.clone() })).collect();
    vec![("V0", base, true), ("V1", v1, true), ("V2", v2, true), ("V3", v3, false), ("V4", v4, true), ("V5", v5, true)]
}

fn flat(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

fn template_dirs() -> Vec<&'static str> {
    HARNESS_TEMPLATE_DIRS.iter().map(|(_, dirs)| dirs[0]).collect()
}

fn run(root: &PathBuf, out: &mut impl Write) -> Result<(), String> {
    let home = home_at(root, None, None).map_err(|error| format!("{}: {}", error.kind, error.detail))?;
    let skills = installed_skill_entry_names(&home).map_err(|error| format!("{}: {}", error.kind, error.detail))?;
    let env = Env::capture();
    let child_env = child_env_of(&env);
    let mut listings = ModelListings::new();
    let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: root, clock: Arc::new(SystemClock), interrupt: None };
    let ctx = RenderCtx { home_root: root, child_env: &child_env, listing: &listing, skill_names: &skills };
    let line = |out: &mut dyn Write, fields: Vec<String>| writeln!(out, "{}", fields.join("\t")).map_err(|error| error.to_string());
    line(out, vec!["skills".into(), skills.join(",")])?;
    for dir in template_dirs() {
        for weight in [Weight::Full, Weight::Lite] {
            for (dest, file) in shipped::template_files(dir, weight).map_err(|error| error.to_string())? {
                line(out, vec!["files".into(), dir.into(), weight.name().into(), dest, file.key.into(), file.sha256.into(), u8::from(file.executable).to_string()])?;
            }
        }
    }
    let all = template_dirs();
    let selections: Vec<Vec<&str>> = all.iter().map(|dir| vec![*dir]).chain(std::iter::once(all.clone())).collect();
    let variants = variants();
    for selection in selections {
        let name = selection.join("+");
        let merged = shipped::merge_template_manifests(&selection).map_err(|error| error.to_string())?;
        line(out, vec!["merged".into(), name.clone(), sha256_hex(merged.text.as_bytes()), merged.conflicts.join(",")])?;
        let notation = shipped::notation_templates(&selection).map_err(|error| error.to_string())?;
        for (rel, dirs) in &notation {
            line(out, vec!["notation".into(), name.clone(), rel.clone(), dirs.join(",")])?;
        }
        for (board, separated) in [("plain", false), ("board", true)] {
            let shipping = shipped::entry_shipping(&merged.entries, separated);
            for (index, (entry, shipped_entry)) in merged.entries.iter().zip(&shipping).enumerate() {
                let source = entry.source_rel.as_deref().unwrap_or(&entry.path).replace('\\', "/");
                let status = match shipped_entry {
                    EntryShipping::Files(_) => "files".to_string(),
                    EntryShipping::Missing { target_owned } => format!("missing {}", u8::from(*target_owned)),
                    EntryShipping::EngineCopy => "engine".to_string(),
                };
                line(out, vec!["entry".into(), name.clone(), board.into(), index.to_string(), entry.path.clone(), source, status])?;
                let EntryShipping::Files(files) = shipped_entry else { continue };
                for (dest, file) in files {
                    line(out, vec!["ship".into(), name.clone(), board.into(), index.to_string(), dest.clone(), file.key.into(), file.sha256.into()])?;
                    if separated {
                        continue;
                    }
                    let item_notation = notation.get(&entry.path.replace('\\', "/")).map(Vec::as_slice);
                    let draw = draw_for(entry, dest, file.is_text(), item_notation);
                    let kind = match draw.kind {
                        DrawKind::Full => "full",
                        DrawKind::Minimal => "minimal",
                        DrawKind::Copy => "copy",
                    };
                    let mut fields = vec!["draw".to_string(), name.clone(), dest.clone(), kind.to_string()];
                    if draw.kind == DrawKind::Copy {
                        fields.push(file.sha256.to_string());
                    } else {
                        for (_, conf, check) in &variants {
                            fields.push(match shipped::render_shipped(&ctx, file, conf, &draw, Some(dest), *check) {
                                Ok(text) => sha256_hex(text.as_bytes()),
                                Err(ShippedError::Render(error)) => format!("오류\t{}\t{}", error.type_name(), flat(&error.to_string())),
                                Err(other) => return Err(other.to_string()),
                            });
                        }
                    }
                    line(out, fields)?;
                }
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root] = args.as_slice() else {
        eprintln!("사용: shipcore_drive <저장소 뿌리>");
        return ExitCode::from(2);
    };
    let mut out = std::io::stdout().lock();
    match run(&PathBuf::from(root), &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("[엔진 오류] {error}");
            ExitCode::FAILURE
        }
    }
}
