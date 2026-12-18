//! 임시 폴더 지우기의 1차 판정·2차 지우기(T-1164, `pm_infra::temp_clean`)와 링크를 따라가지 않는 지우기(`install_files::remove_dest_entry`).
//!
//! 시험 홈은 시스템 임시 폴더 아래에 만들고 버려질 때 지운다. 홈 밖 폴더(`outside`)에 파일을 두고, 거절·링크 갈래마다 그 파일이 그대로
//! 있음을 단언한다. 폴더 링크는 Unix 심볼릭 링크, Windows 디렉터리 정션(`mklink /J`, 개발자 모드 없이 된다)이다. Python 판에 없는
//! 명령이라 옮긴 시험은 없다.

use pm_core::exit::PmError;
use pm_core::home::Home;
use pm_core::temp_clean_rules::{refusal_text, TempArgRefusal};
use pm_infra::install_files::{remove_dest_entry, DestError, DestRoot};
use pm_infra::paths::{display_typed, home_at, resolve_lenient};
use pm_infra::temp_clean::{apply, plan, Cleaned};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 자리 — `home`(PM 홈 꼴, 임시 폴더 있음)과 `outside`(홈 밖, `victim.txt` 있음). 버려질 때 지운다.
struct Site {
    base: PathBuf,
    home: PathBuf,
    outside: PathBuf,
}

impl Site {
    fn new(tag: &str) -> Site {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let made = std::env::temp_dir().join(format!("pm-tempclean-{tag}-{}-{n}", std::process::id()));
        if made.exists() {
            std::fs::remove_dir_all(&made).unwrap();
        }
        std::fs::create_dir_all(&made).unwrap();
        let base = resolve_lenient(&plain_path(made.canonicalize().unwrap())).unwrap();
        let home = base.join("home");
        std::fs::create_dir_all(temp_of(&home)).unwrap();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), "keep").unwrap();
        Site { base, home, outside }
    }

    fn tmp(&self) -> PathBuf {
        temp_of(&self.home)
    }

    fn engine_home(&self) -> Home {
        home_at(&self.home, None, None).unwrap()
    }

    fn victim(&self) -> PathBuf {
        self.outside.join("victim.txt")
    }

    fn assert_outside_kept(&self) {
        assert_eq!(std::fs::read_to_string(self.victim()).unwrap(), "keep");
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        // 지우기 실패는 시험 결과가 아니다(다음 실행의 `new` 가 같은 이름을 지운다).
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// Windows `canonicalize` 의 `\\?\D:\…` 꼴을 `D:\…` 꼴로 되돌린다.
fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

fn temp_of(root: &Path) -> PathBuf {
    root.join(".project_manager").join(".local").join("tmp")
}

/// 폴더 링크 — Unix 심볼릭 링크, Windows 디렉터리 정션.
fn dir_link(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let made = std::process::Command::new(cmd).args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

/// 1차·2차를 차례로 돌려 인자마다 (결과, 표시 경로) 를 모은다.
fn clean(home: &Home, cwd: &Path, args: &[PathBuf]) -> Result<Vec<(Cleaned, String)>, PmError> {
    let planned = plan(home, cwd, args)?;
    let mut seen = Vec::new();
    apply(&planned, &mut |cleaned, shown| seen.push((cleaned, shown.to_string())))?;
    Ok(seen)
}

fn shown(path: &Path) -> String {
    display_typed(path)
}

/// 거절 글. 거절이 아니면 멈춘다.
fn refused(result: Result<Vec<(Cleaned, String)>, PmError>) -> String {
    match result {
        Err(PmError::Reject(text)) => text,
        other => panic!("거절이 아니다: {other:?}"),
    }
}

/// T2 — 홈 임시 폴더의 파일, 폴더(안에 밖을 가리키는 링크와 밖 파일의 하드 링크), 끝 링크를 지운다. 링크는 그 항목만 지우고 밖은 남는다.
/// 임시 폴더 자체는 남는다.
#[test]
fn removes_files_folders_and_links_inside_home_temp() {
    let site = Site::new("inside");
    let tmp = site.tmp();
    std::fs::write(tmp.join("a.txt"), "x").unwrap();
    std::fs::create_dir_all(tmp.join("d").join("sub")).unwrap();
    std::fs::write(tmp.join("d").join("sub").join("inner.txt"), "x").unwrap();
    dir_link(&tmp.join("d").join("out"), &site.outside);
    std::fs::hard_link(site.victim(), tmp.join("d").join("hard.txt")).unwrap();
    dir_link(&tmp.join("ln"), &site.outside);
    let args = [tmp.join("a.txt"), tmp.join("d"), tmp.join("ln")];
    let seen = clean(&site.engine_home(), &site.base, &args).unwrap();
    let expected: Vec<(Cleaned, String)> = args.iter().map(|arg| (Cleaned::Removed, shown(arg))).collect();
    assert_eq!(seen, expected);
    for arg in &args {
        assert!(std::fs::symlink_metadata(arg).is_err(), "{}", arg.display());
    }
    assert!(tmp.is_dir());
    site.assert_outside_kept();
    assert_eq!(std::fs::read_dir(&site.outside).unwrap().count(), 1);
}

/// T3 — 섞인 인자(안 1개, 밖 1개, 홈 안 다른 자리 1개)는 아무것도 지우지 않고 밖 인자마다 거절 줄을 낸다.
#[test]
fn mixed_arguments_remove_nothing() {
    let site = Site::new("mixed");
    let inside = site.tmp().join("a.txt");
    std::fs::write(&inside, "x").unwrap();
    let wiki = site.home.join(".project_manager").join("wiki").join("page.md");
    std::fs::create_dir_all(wiki.parent().unwrap()).unwrap();
    std::fs::write(&wiki, "x").unwrap();
    let args = [inside.clone(), site.victim(), wiki.clone()];
    let text = refused(clean(&site.engine_home(), &site.base, &args));
    assert_eq!(text, refusal_text(&[(TempArgRefusal::Outside, shown(&site.victim())), (TempArgRefusal::Outside, shown(&wiki))]));
    assert!(inside.is_file() && wiki.is_file());
    site.assert_outside_kept();
}

/// T4 — 임시 폴더 자체, 임시 폴더·`.local`·`.project_manager` 가 밖을 가리키는 링크, 임시 폴더 안 중간 링크, `..`, 빈 인자는 사유별로
/// 거절하고 밖 파일은 남는다.
#[test]
fn refuses_temp_root_links_parent_parts_and_empty() {
    let site = Site::new("refuse");
    let tmp = site.tmp();
    let home = site.engine_home();
    for arg in [tmp.clone(), PathBuf::from(format!("{}/", tmp.display())), tmp.join(".")] {
        let text = refused(clean(&home, &site.base, &[arg.clone()]));
        assert_eq!(text, refusal_text(&[(TempArgRefusal::TempRoot, shown(&arg))]), "{}", arg.display());
    }
    dir_link(&tmp.join("ln"), &site.outside);
    let through = tmp.join("ln").join("victim.txt");
    assert_eq!(refused(clean(&home, &site.base, &[through.clone()])), refusal_text(&[(TempArgRefusal::Link, shown(&through))]));
    for arg in [tmp.join("..").join("wiki"), tmp.join("a").join("..").join("b")] {
        assert_eq!(refused(clean(&home, &site.base, &[arg.clone()])), refusal_text(&[(TempArgRefusal::ParentPart, shown(&arg))]));
    }
    let empty = PathBuf::new();
    assert_eq!(refused(clean(&home, &site.base, &[empty])), refusal_text(&[(TempArgRefusal::EmptyPath, shown(&site.base.join("")))]));
    site.assert_outside_kept();

    // 세 마디 가운데 하나가 링크인 홈 셋(사설 도구 M3 첫 행 꼴). 밖 폴더에 같은 이름의 파일을 둔다.
    for (tag, linked) in [("tmp", 3), ("local", 2), ("pm", 1)] {
        let other = Site::new(&format!("refuse-{tag}"));
        let parts = [".project_manager", ".local", "tmp"];
        let real_parent = parts[..linked - 1].iter().fold(other.home.clone(), |path, part| path.join(part));
        let link = real_parent.join(parts[linked - 1]);
        std::fs::remove_dir_all(&link).unwrap();
        let target = parts[linked..].iter().fold(other.outside.clone(), |path, part| path.join(part));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("victim.txt"), "keep").unwrap();
        dir_link(&link, &other.outside);
        let arg = other.tmp().join("victim.txt");
        let text = refused(clean(&other.engine_home(), &other.base, &[arg.clone()]));
        assert_eq!(text, refusal_text(&[(TempArgRefusal::Link, shown(&arg))]), "{tag}");
        assert_eq!(std::fs::read_to_string(target.join("victim.txt")).unwrap(), "keep", "{tag}");
        other.assert_outside_kept();
    }
}

/// T5 — 슬롯(`work/code_1`, `.git` 파일)의 임시 폴더는 지운다. `.git` 없는 `work/plain`, 다른 홈, 슬롯 안 다른 자리의 세 마디는 임시 폴더
/// 밖이다. 홈 임시 폴더 안에 만든 시험 홈의 임시 폴더는 첫 자리(홈)로 지운다.
#[test]
fn slot_temp_is_cleanable_and_other_places_are_outside() {
    let site = Site::new("slots");
    let work = site.home.join("work");
    let slot = work.join("code_1");
    std::fs::create_dir_all(temp_of(&slot)).unwrap();
    std::fs::write(slot.join(".git"), "gitdir: x\n").unwrap();
    std::fs::write(temp_of(&slot).join("s.txt"), "x").unwrap();
    let plain = work.join("plain");
    std::fs::create_dir_all(temp_of(&plain)).unwrap();
    std::fs::write(temp_of(&plain).join("p.txt"), "x").unwrap();
    let nested = slot.join("sub");
    std::fs::create_dir_all(temp_of(&nested)).unwrap();
    std::fs::write(temp_of(&nested).join("n.txt"), "x").unwrap();
    let other = Site::new("slots-other");
    std::fs::write(other.tmp().join("o.txt"), "x").unwrap();
    let test_home = site.tmp().join("test-home");
    std::fs::create_dir_all(temp_of(&test_home)).unwrap();
    std::fs::write(temp_of(&test_home).join("t.txt"), "x").unwrap();
    let home = site.engine_home();

    let outside = [temp_of(&plain).join("p.txt"), other.tmp().join("o.txt"), temp_of(&nested).join("n.txt")];
    for arg in &outside {
        assert_eq!(refused(clean(&home, &site.base, &[arg.clone()])), refusal_text(&[(TempArgRefusal::Outside, shown(arg))]));
        assert!(arg.is_file(), "{}", arg.display());
    }
    let inside = [temp_of(&slot).join("s.txt"), temp_of(&test_home).join("t.txt")];
    let seen = clean(&home, &site.base, &inside).unwrap();
    assert_eq!(seen, inside.iter().map(|arg| (Cleaned::Removed, shown(arg))).collect::<Vec<_>>());
    assert!(inside.iter().all(|arg| !arg.exists()));
    assert!(temp_of(&slot).is_dir() && temp_of(&test_home).is_dir());

    // 홈을 가리키는 링크 경로로 쓴 인자는 앞부분을 풀어 홈과 같으면 지우고, 표시는 쓴 경로다.
    #[cfg(unix)]
    {
        let alias = site.base.join("home-alias");
        std::os::unix::fs::symlink(&site.home, &alias).unwrap();
        std::fs::write(site.tmp().join("via.txt"), "x").unwrap();
        let arg = temp_of(&alias).join("via.txt");
        assert_eq!(clean(&home, &site.base, &[arg.clone()]).unwrap(), vec![(Cleaned::Removed, shown(&arg))]);
        assert!(!site.tmp().join("via.txt").exists());
    }
    site.assert_outside_kept();
}

/// T6 — 없는 경로와 중간 마디가 파일인 경로는 없음이다. 같은 인자 두 번은 지움과 없음이다. 상대 경로는 실행 폴더에 잇는다.
#[test]
fn absent_paths_and_repeated_argument() {
    let site = Site::new("absent");
    let tmp = site.tmp();
    std::fs::write(tmp.join("f.txt"), "x").unwrap();
    std::fs::write(tmp.join("twice.txt"), "x").unwrap();
    let home = site.engine_home();
    let args = [tmp.join("missing"), tmp.join("f.txt").join("x"), tmp.join("no").join("such")];
    let seen = clean(&home, &site.base, &args).unwrap();
    assert_eq!(seen, args.iter().map(|arg| (Cleaned::Absent, shown(arg))).collect::<Vec<_>>());
    assert!(tmp.join("f.txt").is_file());
    let relative = PathBuf::from("twice.txt");
    let seen = clean(&home, &tmp, &[relative.clone(), relative.clone()]).unwrap();
    let typed = shown(&tmp.join(&relative));
    assert_eq!(seen, vec![(Cleaned::Removed, typed.clone()), (Cleaned::Absent, typed)]);
    assert!(!tmp.join("twice.txt").exists());
}

/// T7 — `remove_dest_entry`: 폴더 트리는 트리째(안의 링크는 링크만), 끝 링크는 그 항목만 지우고 참, 없음은 거짓, 사이 링크는 `Unsafe` 다.
/// Windows 에서는 링크가 정션이다(끝 정션은 그 항목만, 사이 정션은 `Unsafe`).
#[test]
fn remove_dest_entry_never_follows_links() {
    let site = Site::new("entry");
    let tmp = site.tmp();
    std::fs::create_dir_all(tmp.join("tree").join("deep")).unwrap();
    std::fs::write(tmp.join("tree").join("deep").join("f.txt"), "x").unwrap();
    dir_link(&tmp.join("tree").join("deep").join("out"), &site.outside);
    dir_link(&tmp.join("leaf"), &site.outside);
    dir_link(&tmp.join("mid"), &site.outside);
    let root = DestRoot::pin(&site.home).unwrap();
    let rel = |name: &str| Path::new(".project_manager").join(".local").join("tmp").join(name);

    assert!(remove_dest_entry(&root, &rel("tree")).unwrap());
    assert!(!tmp.join("tree").exists());
    assert!(remove_dest_entry(&root, &rel("leaf")).unwrap());
    assert!(std::fs::symlink_metadata(tmp.join("leaf")).is_err());
    assert!(!remove_dest_entry(&root, &rel("missing")).unwrap());
    assert!(!remove_dest_entry(&root, &rel("missing").join("below")).unwrap());
    match remove_dest_entry(&root, &rel("mid").join("victim.txt")) {
        Err(DestError::Unsafe(_)) => {}
        other => panic!("사이 링크가 거절되지 않았다: {other:?}"),
    }
    site.assert_outside_kept();
    assert_eq!(std::fs::read_dir(&site.outside).unwrap().count(), 1);
}

/// 1차와 2차 사이에 임시 폴더가 밖을 가리키는 링크로 바뀌면 2차는 엔진 오류로 멈추고 밖의 같은 이름 파일은 남는다.
#[test]
fn temp_swapped_to_link_after_plan_removes_nothing_outside() {
    let site = Site::new("swap");
    let tmp = site.tmp();
    std::fs::write(tmp.join("victim.txt"), "inside").unwrap();
    let home = site.engine_home();
    let planned = plan(&home, &site.base, &[tmp.join("victim.txt")]).unwrap();
    std::fs::rename(&tmp, site.home.join(".project_manager").join(".local").join("tmp-moved")).unwrap();
    dir_link(&tmp, &site.outside);
    let mut seen = Vec::new();
    match apply(&planned, &mut |cleaned, shown| seen.push((cleaned, shown.to_string()))) {
        Err(PmError::Engine(error)) => assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}"),
        other => panic!("엔진 오류가 아니다: {other:?}"),
    }
    assert!(seen.is_empty());
    site.assert_outside_kept();
}

/// F-002 — `work/evil` 이 홈 밖 폴더(`.git` 파일 있음)를 가리키는 링크(Windows 는 정션)면 슬롯이 아니다: 그 폴더 임시 폴더 안 인자는
/// `임시 폴더 밖` 거절이고 파일이 남는다. 실제 폴더인 슬롯 `work/code_1` 의 임시 폴더는 그대로 지운다.
#[test]
fn linked_slot_entry_is_outside() {
    let site = Site::new("linked-slot");
    let fake = site.outside.join("fake");
    std::fs::create_dir_all(temp_of(&fake)).unwrap();
    std::fs::write(fake.join(".git"), "gitdir: x\n").unwrap();
    let kept = temp_of(&fake).join("v.txt");
    std::fs::write(&kept, "keep").unwrap();
    let work = site.home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    dir_link(&work.join("evil"), &fake);
    let slot = work.join("code_1");
    std::fs::create_dir_all(temp_of(&slot)).unwrap();
    std::fs::write(slot.join(".git"), "gitdir: x\n").unwrap();
    let removable = temp_of(&slot).join("s.txt");
    std::fs::write(&removable, "x").unwrap();
    let home = site.engine_home();

    for arg in [kept.clone(), temp_of(&work.join("evil")).join("v.txt")] {
        assert_eq!(refused(clean(&home, &site.base, &[arg.clone()])), refusal_text(&[(TempArgRefusal::Outside, shown(&arg))]));
    }
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "keep");
    assert_eq!(clean(&home, &site.base, &[removable.clone()]).unwrap(), vec![(Cleaned::Removed, shown(&removable))]);
    assert!(!removable.exists());
    site.assert_outside_kept();
}
