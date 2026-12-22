//! 실행 파일 안 출하 파일 (사용자 결정 U1 권고안 A 가정: 출하 파일을 실행 파일에 넣어 둔다). Python `infra/install_source.py` 의
//! `resolve_template_roots`·`_iter_source_files`, `infra/manifest_store.py` 의 `merge_manifest_sources`·`manifest_entry_shipping_inventory`·
//! `_entry_notation_templates_from_manifests` 를 체크아웃 대신 넣은 표로 한다.
//!
//! 표는 빌드 스크립트(`build.rs`, `shipped_collect`)가 만든 `OUT_DIR/shipped.rs` 다. 표 찾기는 `binary_search`·`get` 만 쓰고 내용은
//! `include_bytes!` 조각을 그대로 돌려준다. 넣은 글은 읽기 실패가 없고, 깨진 판 manifest·원본 없는 항목·모르는 자리 표시는 빌드가
//! 거절했다.

use crate::render::{render_full, RenderCtx};
use pm_core::install_rules::{lite_selection, Weight, HARNESS_TEMPLATE_DIRS};
use pm_core::manifest_rules::{
    dest_relpath_for, manifest_owner_index, merge_manifest_texts, notation_template_map, parse_manifest_text, remap_to_dest,
    source_root_rel, ManifestEntry, MergeManifestError, MergedManifest,
};
use pm_core::markdown_text::normalized_newlines;
use pm_core::render_rules::{render_minimal, Draw, DrawKind, RenderError};
use pm_core::shipped_rules::{is_engine_copy, is_under, template_dirs as registered_template_dirs, template_key, template_rel, TEMPLATE_MANIFEST_REL};
use std::collections::BTreeMap;
use std::fmt;

mod table {
    include!(concat!(env!("OUT_DIR"), "/shipped.rs"));
}

/// 넣은 출하 파일 하나 — 키(뿌리 기준 `/` 경로), 바이트, 바이트의 sha256, 실행 권한(git index mode 100755).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShippedFile {
    pub key: &'static str,
    pub bytes: &'static [u8],
    pub sha256: &'static str,
    pub executable: bool,
}

impl ShippedFile {
    /// UTF-8 글인가(Python `_is_text_source`).
    pub fn is_text(&self) -> bool {
        std::str::from_utf8(self.bytes).is_ok()
    }

    /// UTF-8 로 읽고 개행을 LF 로 바꾼 글(Python 텍스트 읽기의 범용 개행).
    pub fn text(&self) -> Result<String, ShippedError> {
        std::str::from_utf8(self.bytes).map(normalized_newlines).map_err(|_| ShippedError::NotText(self.key.to_string()))
    }
}

/// 출하 파일 읽기 실패.
#[derive(Debug)]
pub enum ShippedError {
    /// 등록 판 폴더가 아니다.
    UnknownTemplate(String),
    /// 등록 하네스가 아니다.
    UnknownHarness(String),
    /// UTF-8 글이 아닌 출하 파일을 글로 읽으려 했다.
    NotText(String),
    Merge(MergeManifestError),
    Render(RenderError),
}

impl fmt::Display for ShippedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShippedError::UnknownTemplate(name) => write!(f, "실행 파일에 넣은 판이 아니다: templates/{name}"),
            ShippedError::UnknownHarness(name) => write!(f, "등록 하네스가 아니다: {name}"),
            ShippedError::NotText(key) => write!(f, "UTF-8 글이 아닌 출하 파일이다: {key}"),
            ShippedError::Merge(error) => write!(f, "{error}"),
            ShippedError::Render(error) => write!(f, "{error}"),
        }
    }
}

impl From<RenderError> for ShippedError {
    fn from(error: RenderError) -> Self {
        ShippedError::Render(error)
    }
}

fn entry(index: usize) -> Option<ShippedFile> {
    let (key, content, executable) = *table::FILES.get(index)?;
    let (sha256, bytes) = *table::CONTENTS.get(content)?;
    Some(ShippedFile { key, bytes, sha256, executable })
}

/// 키의 출하 파일.
pub fn file(key: &str) -> Option<ShippedFile> {
    let index = table::FILES.binary_search_by(|(known, _, _)| known.as_bytes().cmp(key.as_bytes())).ok()?;
    entry(index)
}

/// 넣은 출하 파일 전부(키 바이트 차례).
pub fn files() -> impl Iterator<Item = ShippedFile> {
    (0..table::FILES.len()).filter_map(entry)
}

fn known_template(template_dir: &str) -> Result<(), ShippedError> {
    if registered_template_dirs().contains(&template_dir) {
        Ok(())
    } else {
        Err(ShippedError::UnknownTemplate(template_dir.to_string()))
    }
}

/// `resolve_template_roots(source_root, harness)` — 고른 하네스(차례 그대로)의 판 폴더 이름들.
pub fn template_dirs(harnesses: &[&str]) -> Result<Vec<&'static str>, ShippedError> {
    let mut dirs = Vec::new();
    for harness in harnesses {
        let (_, names) = HARNESS_TEMPLATE_DIRS
            .iter()
            .find(|(name, _)| name == harness)
            .ok_or_else(|| ShippedError::UnknownHarness(harness.to_string()))?;
        dirs.extend(names.iter().copied());
    }
    Ok(dirs)
}

/// `_iter_source_files(template_root, weight)` — 판의 템플릿 파일을 (내는 판 기준 경로, 출하 파일)로, 키 차례. lite 고르기를 한다.
pub fn template_files(template_dir: &str, weight: Weight) -> Result<Vec<(String, ShippedFile)>, ShippedError> {
    known_template(template_dir)?;
    let in_template: Vec<(&'static str, ShippedFile)> =
        files().filter_map(|file| template_rel(file.key, template_dir).map(|rel| (rel, file))).collect();
    let rels: Vec<&'static str> = in_template.iter().map(|(rel, _)| *rel).collect();
    Ok(lite_selection(&rels, weight)
        .into_iter()
        .filter_map(|(dest, rel)| in_template.iter().find(|(known, _)| *known == rel).map(|(_, file)| (dest, *file)))
        .collect())
}

/// 판 manifest 의 글(빌드가 판마다 있음을 확인했다).
fn template_manifest_text(template_dir: &str) -> Result<String, ShippedError> {
    known_template(template_dir)?;
    let key = template_key(template_dir, TEMPLATE_MANIFEST_REL);
    file(&key).ok_or(ShippedError::UnknownTemplate(template_dir.to_string()))?.text()
}

/// 판 manifest 항목(`read_manifest` 차례).
pub fn template_manifest(template_dir: &str) -> Result<Vec<ManifestEntry>, ShippedError> {
    Ok(parse_manifest_text(&template_manifest_text(template_dir)?))
}

/// `merge_manifest_sources` — 고른 판(차례 그대로) manifest 의 합집합.
pub fn merge_template_manifests(template_dirs: &[&str]) -> Result<MergedManifest, ShippedError> {
    let texts = template_dirs.iter().map(|dir| template_manifest_text(dir)).collect::<Result<Vec<_>, _>>()?;
    let pairs: Vec<(&str, &str)> = template_dirs.iter().copied().zip(texts.iter().map(String::as_str)).collect();
    merge_manifest_texts(&pairs).map_err(ShippedError::Merge)
}

/// `_entry_notation_templates_from_manifests` — 고른 판의 항목 경로 → 그 경로를 선언한 판 이름(선언 차례).
pub fn notation_templates(template_dirs: &[&str]) -> Result<BTreeMap<String, Vec<String>>, ShippedError> {
    let manifests = template_dirs.iter().map(|dir| template_manifest(dir)).collect::<Result<Vec<_>, _>>()?;
    let pairs: Vec<(&str, &[ManifestEntry])> = template_dirs.iter().copied().zip(manifests.iter().map(Vec::as_slice)).collect();
    Ok(notation_template_map(&pairs))
}

/// manifest 항목 하나의 출하 — (dest 경로, 출하 파일)들, 넣은 원본 없음(`@target-owned` 여부), 엔진 사본 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryShipping {
    Files(Vec<(String, ShippedFile)>),
    Missing { target_owned: bool },
    EngineCopy,
}

/// `manifest_entry_shipping_inventory` — 항목마다(manifest 차례) 원본 키 아래 출하 파일을 dest 경로로 옮기고(`@source`, board 분리
/// 자리) 그 dest 를 가장 구체적으로 소유하는 항목이 이 항목인 것만 남긴다. 원본이 엔진 사본이면 `EngineCopy` 다.
pub fn entry_shipping(manifest: &[ManifestEntry], board_separated: bool) -> Vec<EntryShipping> {
    manifest
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let source = source_root_rel(entry).replace('\\', "/");
            if is_engine_copy(&source) {
                return EntryShipping::EngineCopy;
            }
            let under: Vec<ShippedFile> = files().filter(|file| is_under(file.key, &source)).collect();
            if under.is_empty() {
                return EntryShipping::Missing { target_owned: entry.target_owned };
            }
            EntryShipping::Files(
                under
                    .into_iter()
                    .filter_map(|file| {
                        let dest = dest_relpath_for(&remap_to_dest(file.key, &source, &entry.path), board_separated);
                        (manifest_owner_index(manifest, &dest, board_separated) == Some(index)).then_some((dest, file))
                    })
                    .collect(),
            )
        })
        .collect()
}

/// 출하 파일을 그 갈래로 그린다 — 전면은 conf 값까지(`render::render_full`), 최소는 호출 표기·평탄 명령·codex 상세만, 복사는 글
/// 그대로. 오류 글의 원본 표기는 출하 파일 키다(Python 은 체크아웃 절대 경로, 설계 D1).
pub fn render_shipped(
    ctx: &RenderCtx,
    file: &ShippedFile,
    conf: &[(String, String)],
    draw: &Draw,
    card_path: Option<&str>,
    check_reasoning: bool,
) -> Result<String, ShippedError> {
    let text = file.text()?;
    Ok(match draw.kind {
        DrawKind::Full => render_full(ctx, file.key, &text, conf, draw, card_path, check_reasoning)?,
        DrawKind::Minimal => render_minimal(&text, file.key, draw, ctx.skill_names)?,
        DrawKind::Copy => text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shipped_collect::{collect, table_source, write_out, CONTENT_DIR, TABLE_FILE};
    use pm_core::handoff_text::path_is_shipping;
    use pm_core::install_rules::{ADD_HARNESS_ADAPTER, INSTANCE_OWNED_ADAPTER_FILES, LITE_SUFFIX, REGISTERED_HARNESSES};
    use pm_core::platform::Os;
    use pm_core::render_rules::{template_copy_bytes, SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR};
    use pm_core::sha256::sha256_hex;
    use pm_core::shipped_rules::{is_template_file, root_sources, template_skill_name, TEMPLATES_DIR};
    use regex::Regex;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// 공개 제품 뿌리(빌드 스크립트와 같은 자리).
    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
    }

    /// `GIT_` 변수를 지운 `git -C <뿌리> ls-files -s -z -- <조건>` 의 (mode, 경로).
    fn ls_files(pathspecs: &[String]) -> Vec<(String, String)> {
        let mut command = Command::new("git");
        command.arg("-C").arg(root()).args(["ls-files", "-s", "-z", "--"]).args(pathspecs);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout)
            .unwrap()
            .split('\0')
            .filter(|record| !record.is_empty())
            .map(|record| {
                let (head, path) = record.split_once('\t').unwrap();
                (head.split(' ').next().unwrap().to_string(), path.to_string())
            })
            .collect()
    }

    fn harness_template(harness: &str) -> &'static str {
        template_dirs(&[harness]).unwrap()[0]
    }

    fn template_rels(template_dir: &str) -> Vec<&'static str> {
        files().filter_map(|file| template_rel(file.key, template_dir)).collect()
    }

    /// 판마다 뿌리 원본 행이 내는 키 → (그 판, 행, 뿌리 파일). 실행 때 항목 출하(`entry_shipping`)로 얻는다.
    fn derived_keys() -> BTreeMap<String, (&'static str, ManifestEntry, ShippedFile)> {
        let mut derived = BTreeMap::new();
        for dir in registered_template_dirs() {
            let manifest = template_manifest(dir).unwrap();
            let roots = root_sources(&manifest);
            for (entry, shipping) in manifest.iter().zip(entry_shipping(&manifest, false)) {
                let EntryShipping::Files(shipped) = shipping else { continue };
                for (dest, source) in shipped.into_iter().filter(|(_, source)| roots.iter().any(|root| is_under(source.key, root))) {
                    derived.insert(template_key(dir, &dest), (dir, entry.clone(), source));
                }
            }
        }
        derived
    }

    /// 출하 표 = 추적 판 파일 ∪ 뿌리 원본 ∪ 뿌리 원본으로 만든 판 키(git 목록은 시험이 따로 부른다). 추적 키는 바이트가 작업 트리 파일과
    /// 같고 실행 권한이 index mode 와 같으며, 만든 키는 뿌리 파일의 판 그리기 결과와 실행 권한이다. 만든 키 자리에 추적 파일이 없고(출하
    /// 원본은 하나), 판 맨 위 README 와 엔진 사본은 없다.
    #[test]
    fn embedded_matches_working_tree() {
        let mut roots: Vec<String> = Vec::new();
        for dir in registered_template_dirs() {
            for source in root_sources(&template_manifest(dir).unwrap()) {
                if !roots.contains(&source) {
                    roots.push(source);
                }
            }
        }
        let mut specs: Vec<String> = registered_template_dirs().iter().map(|dir| format!(":(literal){TEMPLATES_DIR}/{dir}")).collect();
        specs.extend(roots.iter().map(|source| format!(":(literal){source}")));
        let tracked: BTreeMap<String, bool> = ls_files(&specs)
            .into_iter()
            .filter(|(_, key)| {
                registered_template_dirs().iter().any(|dir| template_rel(key, dir).is_some_and(is_template_file))
                    || roots.iter().any(|source| is_under(key, source))
            })
            .map(|(mode, key)| (key, mode == "100755"))
            .collect();
        let derived = derived_keys();
        assert!(!derived.is_empty() && derived.keys().all(|key| !tracked.contains_key(key)));
        let mut expected = tracked.clone();
        expected.extend(derived.iter().map(|(key, (_, _, source))| (key.clone(), source.executable)));
        let embedded: BTreeMap<String, bool> = files().map(|file| (file.key.to_string(), file.executable)).collect();
        assert_eq!(embedded, expected);
        let skills: BTreeSet<&str> = files().filter_map(|file| template_skill_name(file.key)).collect();
        let skills: Vec<String> = skills.into_iter().map(str::to_string).collect();
        for shipped in files() {
            let bytes = match derived.get(shipped.key) {
                Some((dir, entry, source)) => {
                    let dest = template_rel(shipped.key, dir).unwrap();
                    template_copy_bytes(entry, dest, source.key, dir, source.bytes, &skills).unwrap()
                }
                None => std::fs::read(root().join(shipped.key)).unwrap(),
            };
            assert_eq!(shipped.bytes, bytes.as_slice(), "{}", shipped.key);
            assert_eq!(shipped.sha256, sha256_hex(&bytes), "{}", shipped.key);
            assert_eq!(file(shipped.key), Some(shipped));
        }
        assert!(file(".gitattributes").is_some() && files().any(|file| file.key.starts_with(".claude/skills/")));
        assert!(files().all(|file| !file.key.contains("/.project_manager/tools/") && !file.key.starts_with(".project_manager/tools/")));
    }

    /// 뿌리 스킬마다 opencode 판에 같은 이름의 사람 명령이 있고, 그 밖의 명령은 없다. 명령은 뿌리 스킬 글로 만든 것이라 상세 링크가 그
    /// 스킬 자리를 가리킨다(Python `test_manifest_maps_every_command_to_root_canonical_skill`,
    /// `test_opencode_command_copy_channel_restored`).
    #[test]
    fn opencode_commands_pair_with_root_skills() {
        let skills: BTreeSet<&str> = files().filter_map(|file| file.key.strip_prefix(".claude/skills/")?.strip_suffix("/SKILL.md")).collect();
        let command = |rel: &'static str| rel.strip_prefix(".opencode/command/")?.strip_suffix(".md");
        let commands: BTreeSet<&str> = template_rels("opencode").into_iter().filter_map(command).collect();
        assert!(!skills.is_empty());
        assert_eq!(commands, skills);
        for name in commands {
            let text = file(&template_key("opencode", &format!(".opencode/command/{name}.md"))).unwrap().text().unwrap();
            assert!(text.contains(&format!("](../../.claude/skills/{name}/references/operational-details.md)")), "{name}");
        }
    }

    /// 추적하는 Python 파일은 다리 시험이 읽기만 하는 1.x 홈 자료(`crates/*/tests/fixtures/`)뿐이다.
    #[test]
    fn no_tracked_python_outside_test_fixtures() {
        let tracked = ls_files(&[":(glob)**/*.py".to_string(), ":(exclude,glob)crates/*/tests/fixtures/**".to_string()]);
        assert_eq!(tracked, Vec::<(String, String)>::new());
    }

    /// 빌드가 넣은 표·내용 파일이 시험 때 다시 돌린 모으기와 바이트가 같다.
    #[test]
    fn table_matches_collect() {
        let collected = collect(&root()).unwrap();
        let out_dir = Path::new(env!("OUT_DIR"));
        assert_eq!(table_source(&collected), std::fs::read_to_string(out_dir.join(TABLE_FILE)).unwrap());
        let scratch = crate::tempdir::TempDir::new();
        write_out(&collected, scratch.path()).unwrap();
        for sha in collected.contents.keys() {
            let built = std::fs::read(out_dir.join(CONTENT_DIR).join(sha)).unwrap();
            assert_eq!(built, std::fs::read(scratch.path().join(CONTENT_DIR).join(sha)).unwrap(), "{sha}");
        }
        assert_eq!(std::fs::read_to_string(scratch.path().join(TABLE_FILE)).unwrap(), table_source(&collected));
        assert!(collected.rerun.iter().any(|path| path.ends_with("index")));
    }

    /// 무게마다 `X.md`·`X.lite.md` 를 함께 내지 않고 lite 이름을 남기지 않는다.
    #[test]
    fn template_files_lite_and_full() {
        for dir in registered_template_dirs() {
            for weight in [Weight::Full, Weight::Lite] {
                let dests: Vec<String> = template_files(dir, weight).unwrap().into_iter().map(|(dest, _)| dest).collect();
                assert!(dests.iter().all(|dest| !dest.ends_with(LITE_SUFFIX)), "{dir} {weight:?}");
                let unique: BTreeSet<&String> = dests.iter().collect();
                assert_eq!(unique.len(), dests.len(), "{dir} {weight:?}");
            }
        }
        let lite = template_files("claude_code", Weight::Lite).unwrap();
        let (_, entry) = lite.iter().find(|(dest, _)| dest == "CLAUDE.md").unwrap();
        assert_eq!(entry.key, "templates/claude_code/CLAUDE.lite.md");
        assert!(matches!(template_files("nope", Weight::Full), Err(ShippedError::UnknownTemplate(_))));
    }

    /// 판마다 티켓 폴더 안내와 상태 폴더 자리 파일을 출하한다(Python `test_harness_templates_ship_ticket_status_scaffold`).
    #[test]
    fn every_template_ships_ticket_status_scaffold() {
        for harness in REGISTERED_HARNESSES {
            let rels = template_rels(harness_template(harness));
            let tickets = ".project_manager/wiki/tickets";
            assert!(rels.contains(&format!("{tickets}/README.md").as_str()), "{harness}");
            for status in ["open", "claimed", "blocked", "done", "discarded"] {
                assert!(rels.contains(&format!("{tickets}/{status}/.gitkeep").as_str()), "{harness} {status}");
            }
        }
    }

    /// 판 맨 위 README 는 넣지 않고 wiki 안 README 는 넣는다(Python `test_readme_set_is_derived_and_covers_all_keyword` 의 출하 판정).
    #[test]
    fn template_top_readme_is_not_embedded() {
        for dir in registered_template_dirs() {
            assert!(root().join(TEMPLATES_DIR).join(dir).join("README.md").is_file(), "{dir}");
            assert_eq!(file(&template_key(dir, "README.md")), None, "{dir}");
            assert!(file(&template_key(dir, ".project_manager/wiki/README.md")).is_some(), "{dir}");
        }
    }

    /// 등록 하네스마다 판과 뿌리 문서를 넣었다(Python `test_real_tree_every_harness_has_template_dir_and_namespace`).
    #[test]
    fn every_registered_harness_has_template_and_root_doc() {
        for (harness, _, root_doc) in ADD_HARNESS_ADAPTER {
            let dir = harness_template(harness);
            assert!(!template_rels(dir).is_empty(), "{harness}");
            assert!(file(&template_key(dir, root_doc)).is_some(), "{harness} {root_doc}");
        }
    }

    /// 인스턴스 소유 선언은 출하 파일을 가리키고 manifest 에 등재되지 않는다.
    #[test]
    fn instance_owned_files_ship_and_stay_out_of_manifest() {
        for (harness, owned) in INSTANCE_OWNED_ADAPTER_FILES {
            let dir = harness_template(harness);
            let manifest = template_manifest(dir).unwrap();
            for rel in owned {
                assert!(file(&template_key(dir, rel)).is_some(), "{harness} {rel}");
                assert!(!manifest.iter().any(|entry| is_under(rel, &entry.path)), "{harness} {rel}");
            }
        }
    }

    /// 여럿 설치에서 합쳐지는 공유 판 기준 경로 가운데 둘 이상의 판에 있고 바이트가 다른 것(manifest·AGENTS.md 는 뺀다).
    fn shared_drift(trees: &[Vec<(String, &[u8])>]) -> Vec<String> {
        const MERGED: [&str; 2] = [".project_manager/engine.manifest", "AGENTS.md"];
        let mut sources: BTreeMap<&str, Vec<&[u8]>> = BTreeMap::new();
        for tree in trees {
            for (rel, bytes) in tree {
                if !MERGED.contains(&rel.as_str()) {
                    sources.entry(rel).or_default().push(bytes);
                }
            }
        }
        sources.into_iter().filter(|(_, all)| all.len() > 1 && all[1..].iter().any(|bytes| *bytes != all[0])).map(|(rel, _)| rel.to_string()).collect()
    }

    /// 실제 판들의 공유 경로는 무게마다 바이트가 같다(Python `test_shared_imported_relpaths_are_byte_identical`).
    #[test]
    fn shared_template_files_are_byte_identical() {
        for weight in [Weight::Full, Weight::Lite] {
            let trees: Vec<Vec<(String, &[u8])>> = registered_template_dirs()
                .iter()
                .map(|dir| template_files(dir, weight).unwrap().into_iter().map(|(dest, file)| (dest, file.bytes)).collect())
                .collect();
            assert_eq!(shared_drift(&trees), Vec::<String>::new(), "{weight:?}");
        }
    }

    /// 같음·한 판 부재는 통과하고 0/1 바이트 차이와 정확히 두 판의 차이는 잡는다(Python 합성 입력 시험 둘).
    #[test]
    fn shared_drift_helper_cases() {
        let tree = |items: &[(&str, &'static [u8])]| items.iter().map(|(rel, bytes)| (rel.to_string(), *bytes)).collect::<Vec<_>>();
        let gitkeep = "tickets/.gitkeep";
        assert!(shared_drift(&[tree(&[(gitkeep, b"")]), tree(&[(gitkeep, b"")]), tree(&[(gitkeep, b"")])]).is_empty());
        assert_eq!(shared_drift(&[tree(&[(gitkeep, b"")]), tree(&[(gitkeep, b"\n")]), tree(&[(gitkeep, b"")])]), [gitkeep]);
        assert!(shared_drift(&[tree(&[(gitkeep, b"")]), tree(&[("adapter-only.txt", b"a\n")]), tree(&[(gitkeep, b"")])]).is_empty());
        let card = ".claude/skills/example/SKILL.md";
        let two = shared_drift(&[
            tree(&[("common.txt", b"same\n"), (card, b"claude\n")]),
            tree(&[("common.txt", b"same\n")]),
            tree(&[("common.txt", b"same\n"), (card, b"opencode\n")]),
        ]);
        assert_eq!(two, [card]);
        assert!(shared_drift(&[tree(&[("AGENTS.md", b"a")]), tree(&[("AGENTS.md", b"b")])]).is_empty());
    }

    /// manifest 미소유 출하 wiki 기록(인스턴스 상태 자리 파일, Python `UNOWNED_SHIPPED_WIKI_RECORDS`).
    const UNOWNED_SHIPPED_WIKI_RECORDS: [&str; 20] = [
        ".project_manager/wiki/architecture.md",
        ".project_manager/wiki/decisions/README.md",
        ".project_manager/wiki/domain/README.md",
        ".project_manager/wiki/ideas/README.md",
        ".project_manager/wiki/ideas/killed/.gitkeep",
        ".project_manager/wiki/ideas/open/.gitkeep",
        ".project_manager/wiki/ideas/promoted/.gitkeep",
        ".project_manager/wiki/log/archive/.gitkeep",
        ".project_manager/wiki/log/current.md",
        ".project_manager/wiki/pm_role.local.md",
        ".project_manager/wiki/raw/README.md",
        ".project_manager/wiki/specs/README.md",
        ".project_manager/wiki/status.md",
        ".project_manager/wiki/status_done.md",
        ".project_manager/wiki/tickets/README.md",
        ".project_manager/wiki/tickets/blocked/.gitkeep",
        ".project_manager/wiki/tickets/claimed/.gitkeep",
        ".project_manager/wiki/tickets/discarded/.gitkeep",
        ".project_manager/wiki/tickets/done/.gitkeep",
        ".project_manager/wiki/tickets/open/.gitkeep",
    ];
    const WIKI_PREFIX: &str = ".project_manager/wiki/";

    /// 판이 넣은 wiki 경로(와 덧붙인 경로) 가운데 그 판 manifest 가 소유하지 않는 것.
    fn unowned_shipped_wiki(template_dir: &str, extra: &[&str]) -> BTreeSet<String> {
        let manifest = template_manifest(template_dir).unwrap();
        template_rels(template_dir)
            .into_iter()
            .chain(extra.iter().copied())
            .filter(|rel| rel.starts_with(WIKI_PREFIX))
            .filter(|rel| !manifest.iter().any(|entry| is_under(rel, entry.path.trim_end_matches('/'))))
            .map(str::to_string)
            .collect()
    }

    /// 판 셋의 미소유 출하 wiki 합집합이 기록과 같고 판마다도 기록 안이다(Python 시험 둘).
    #[test]
    fn unowned_shipped_wiki_matches_records() {
        let records: BTreeSet<String> = UNOWNED_SHIPPED_WIKI_RECORDS.iter().map(|rel| rel.to_string()).collect();
        let mut union = BTreeSet::new();
        for dir in registered_template_dirs() {
            let unowned = unowned_shipped_wiki(dir, &[]);
            assert!(unowned.is_subset(&records), "{dir}: {:?}", unowned.difference(&records).collect::<Vec<_>>());
            union.extend(unowned);
        }
        assert_eq!(union, records);
    }

    /// 새 미등재 wiki 파일을 덧붙이면 기록 단언이 깨진다.
    #[test]
    fn unowned_wiki_helper_flags_injected_file() {
        let records: BTreeSet<String> = UNOWNED_SHIPPED_WIKI_RECORDS.iter().map(|rel| rel.to_string()).collect();
        let injected = ".project_manager/wiki/newly_shipped_note.md";
        for dir in registered_template_dirs() {
            let unowned = unowned_shipped_wiki(dir, &[injected]);
            assert!(unowned.contains(injected) && !unowned.is_subset(&records), "{dir}");
        }
    }

    /// manifest 가 선언한 wiki 경로는 그 판이 실제로 넣었다.
    #[test]
    fn manifest_wiki_entries_are_shipped_by_their_template() {
        for dir in registered_template_dirs() {
            let rels = template_rels(dir);
            let declared: Vec<String> = template_manifest(dir).unwrap().into_iter().map(|entry| entry.path).filter(|path| path.starts_with(WIKI_PREFIX)).collect();
            assert!(!declared.is_empty(), "{dir}");
            for path in declared {
                assert!(rels.iter().any(|rel| is_under(rel, path.trim_end_matches('/'))), "{dir}: {path}");
            }
        }
    }

    /// 판마다 manifest 가 등록한 경로(`@source` 없는 항목은 그 경로, 이 판 안을 원본으로 삼는 `@source` 항목은 그 원본)는 그 판이 실제로
    /// 넣었다 — 등록만 되고 출하되지 않은 경로가 없다(Python `test_manifest_shipped_paths.py::test_variant_manifest_registers_only_shipped_paths`).
    /// 엔진 사본 경로는 실행 파일이 대신하므로 뺀다. 판 안 원본 항목이 하나도 없으면 이 갈래가 아무것도 보지 않으므로 그것도 실패다.
    #[test]
    fn variant_manifest_registers_only_shipped_paths() {
        for dir in registered_template_dirs() {
            let rels = template_rels(dir);
            let in_tree = format!("{TEMPLATES_DIR}/{dir}/");
            let mut in_tree_sources = 0;
            let mut missing = Vec::new();
            for entry in template_manifest(dir).unwrap() {
                let path = match &entry.source_rel {
                    None if is_engine_copy(&entry.path) => continue,
                    None => entry.path.replace('\\', "/"),
                    Some(source) => match source.replace('\\', "/").strip_prefix(&in_tree) {
                        Some(rel) => {
                            in_tree_sources += 1;
                            rel.to_string()
                        }
                        None => continue,
                    },
                };
                if !rels.iter().any(|rel| is_under(rel, path.trim_end_matches('/'))) {
                    missing.push(path);
                }
            }
            assert!(missing.is_empty(), "{dir}: 등록만 되고 넣지 않은 경로 {missing:?}");
            assert!(in_tree_sources > 0, "{dir}: 판 안 원본 항목이 없다");
        }
    }

    fn entry_prefix(template_dir: &str) -> &'static str {
        SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR.iter().find(|(dir, _)| *dir == template_dir).unwrap().1
    }

    /// 스킬 카드 제목은 판의 진입 표기를 쓴다(claude·codex 는 `<폴더>/skills/<이름>/SKILL.md`, opencode 는 `.opencode/command/<이름>.md`).
    #[test]
    fn skill_card_headings_use_native_notation() {
        let card = Regex::new(r"\A\.[^/]+/skills/([^/]+)/SKILL\.md\z").unwrap();
        let command = Regex::new(r"\A\.opencode/command/([^/]+)\.md\z").unwrap();
        for harness in REGISTERED_HARNESSES {
            let dir = harness_template(harness);
            let pattern = if harness == "opencode" { &command } else { &card };
            let cards: Vec<(String, &'static str)> =
                template_rels(dir).into_iter().filter_map(|rel| pattern.captures(rel).map(|caps| (caps[1].to_string(), rel))).collect();
            assert!(!cards.is_empty(), "{harness}");
            for (name, rel) in cards {
                let heading = Regex::new(&format!(r"(?m)^# {}(?:\s+.*?)? —", regex::escape(&format!("{}{name}", entry_prefix(dir))))).unwrap();
                let text = file(&template_key(dir, rel)).unwrap().text().unwrap();
                assert!(heading.is_match(&text), "{dir}/{rel}");
            }
        }
    }

    /// 진입 문서가 판 표기의 시작 호출을 담았는가(틀린 접두의 같은 호출이 없어야 한다).
    fn native_entry_ok(text: &str, template_dir: &str) -> bool {
        let native = entry_prefix(template_dir);
        let wrong = if native == "$" { "/" } else { "$" };
        text.contains(&format!("`{native}pm-bootstrap")) && !text.contains(&format!("`{wrong}pm-bootstrap"))
    }

    /// 뿌리 진입 문서가 판 표기의 시작 호출을 담았고, 첫 호출의 접두를 틀린 것으로 바꾸면 판정이 깨진다.
    #[test]
    fn root_entry_docs_use_native_notation() {
        for (harness, _, root_doc) in ADD_HARNESS_ADAPTER {
            let dir = harness_template(harness);
            let text = file(&template_key(dir, root_doc)).unwrap().text().unwrap();
            assert!(native_entry_ok(&text, dir), "{harness}");
            let native = entry_prefix(dir);
            let wrong = if native == "$" { "/" } else { "$" };
            let poisoned = text.replacen(&format!("`{native}pm-bootstrap"), &format!("`{wrong}pm-bootstrap"), 1);
            assert!(!native_entry_ok(&poisoned, dir), "{harness}");
        }
    }

    /// 넣은 목록에 마크다운이 아닌 훅 설정·JS·명령 규칙 파일이 든다.
    #[test]
    fn embedded_set_includes_non_markdown_files() {
        for key in [
            "templates/codex/.codex/hooks.json",
            "templates/codex/.codex/config.toml",
            "templates/codex/.codex/rules/default.rules",
            "templates/opencode/.opencode/lib/ctx-guard-core.cjs",
            "templates/opencode/.opencode/plugins/git-check.js",
        ] {
            assert!(file(key).is_some_and(|file| file.is_text()), "{key}");
        }
    }

    /// 넣은 키 전부가 출하 경로(`handoff_text::path_is_shipping`)다(Python `test_engine_manifest_subset_of_shipping_globs`).
    #[test]
    fn every_embedded_key_is_shipping_path() {
        let outside: Vec<&str> = files().map(|file| file.key).filter(|key| !path_is_shipping(key, Os::CURRENT)).collect();
        assert_eq!(outside, Vec::<&str>::new());
    }

    /// 항목 출하: 원본 아래 키를 dest 로 옮기고(`@source`·board 분리), 가장 구체적인 항목만 갖고, 엔진 사본은 따로 낸다.
    #[test]
    fn entry_shipping_follows_manifest_ownership() {
        let manifest = template_manifest("codex").unwrap();
        for board_separated in [false, true] {
            let shipping = entry_shipping(&manifest, board_separated);
            for (entry, shipped) in manifest.iter().zip(&shipping) {
                match shipped {
                    EntryShipping::EngineCopy => assert!(entry.path.starts_with(".project_manager/tools/"), "{}", entry.path),
                    EntryShipping::Missing { .. } => panic!("출하 원본 없음: {}", entry.path),
                    EntryShipping::Files(files) => {
                        assert!(!files.is_empty() || entry.path == ".agents/skills", "{}", entry.path);
                        for (dest, _) in files {
                            assert!(is_under(dest, &entry.path) || dest.starts_with(".project_manager/board/"), "{dest}");
                        }
                    }
                }
            }
            let dests: Vec<&str> = shipping.iter().flat_map(|shipped| match shipped {
                EntryShipping::Files(files) => files.iter().map(|(dest, _)| dest.as_str()).collect::<Vec<_>>(),
                _ => Vec::new(),
            }).collect();
            let template = if board_separated { ".project_manager/board/tickets/_template.md" } else { ".project_manager/wiki/tickets/_template.md" };
            assert!(dests.contains(&template), "{board_separated}");
            let delegate = dests.iter().filter(|dest| **dest == ".agents/skills/pm-dev-delegate/SKILL.md").count();
            assert_eq!(delegate, 1);
        }
        let mut missing = manifest.clone();
        missing.push(pm_core::manifest_rules::parse_manifest_line(".x/none @target-owned").unwrap());
        assert_eq!(entry_shipping(&missing, false).last(), Some(&EntryShipping::Missing { target_owned: true }));
    }
}
