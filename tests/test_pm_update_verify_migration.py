"""갱신의 검증 값 옮기기 (`update_finish.migrate_verify_settings`).

옛 판 설치 모양(옛 `areas.md` 머리, local.conf `test.cmd`·`test_cmd`, 대여 행 `test_cmd`, PM 홈
pre-push 훅 rev 4, 격리 목록)을 파일로 만들고 옮기기 규칙 1~12번(9'번 포함)을 잰다. 함수 단위
시험은 임시 git 트리에서, 호출 순서(`fill_self_repo_row` 앞)와 멈춤의 rc 는 실제 설치에 `pm_config.py
update` 를 돌려 잰다. 각 경우 두 번째 옮기기는 아무것도 출력하지 않고 네 자리(areas.md·local.conf·
대여 기록·훅)를 바이트로 그대로 둔다.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from _manager_home import REPO, known_ctx_env, make_pm_home
from _win_skip import posix_filenames_supported
from pm_engine.app import update_finish
from pm_engine.domain import areas_rules, verify_rules
from pm_engine.infra import areas_store, pm_paths, pre_push_hook

_CANONICAL_HEADER = "| repo | prefix | git | verify | owner | base | protected | area_owner |"
_CANONICAL_SEPARATOR = "|---|---|---|---|---|---|---|---|"
_EMAIL = "tester@example.com"
_PM_COMMAND = "python3 -m pytest tests/ -q -n auto"


def _git(cwd: Path, *args: str) -> str:
    completed = subprocess.run(["git", *args], cwd=str(cwd), capture_output=True, text=True,
                               encoding="utf-8", errors="replace")
    assert completed.returncode == 0, completed.stderr
    return completed.stdout


@pytest.fixture
def home(tmp_path, monkeypatch) -> Path:
    """옛 한 트리 설치 모양의 git 트리 — board 폴더 없음, areas.md 는 `.project_manager/areas.md`."""
    for key in ("GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"):
        monkeypatch.setenv(key, "tester")
    for key in ("GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"):
        monkeypatch.setenv(key, _EMAIL)
    dest = tmp_path / "adopter"
    (dest / ".project_manager" / ".local").mkdir(parents=True)
    _git(dest, "init", "-q", "-b", "main")
    _git(dest, "config", "user.email", _EMAIL)
    return dest


def _areas(dest: Path) -> Path:
    return pm_paths.areas_file(pm_paths.home_at(dest))


def _conf(dest: Path) -> Path:
    return dest / ".project_manager" / "local.conf"


def _leases(dest: Path) -> Path:
    return dest / ".project_manager" / ".local" / "worktree-leases.json"


def _hook(dest: Path) -> Path:
    return dest / ".git" / "hooks" / "pre-push"


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as fh:
        fh.write(text)


def _read(path: Path) -> str:
    with path.open("r", encoding="utf-8", newline="") as fh:
        return fh.read()


def _write_leases(dest: Path, rows: list[dict]) -> None:
    _write(_leases(dest), json.dumps({"leases": rows, "tasks": []}, ensure_ascii=False, indent=2) + "\n")


def _lease_rows(dest: Path) -> dict[str, dict]:
    return {row["slot"]: row for row in json.loads(_leases(dest).read_text(encoding="utf-8"))["leases"]}


def _install_rev4_hook(dest: Path) -> None:
    hook = _hook(dest)
    hook.parent.mkdir(parents=True, exist_ok=True)
    hook.write_text(pre_push_hook._legacy_pre_push_hook_bodies(sys.executable)[3], encoding="utf-8")
    os.chmod(hook, 0o755)


def _hook_rev(dest: Path) -> list[str]:
    return [line for line in _hook(dest).read_text(encoding="utf-8").splitlines() if "pm-hook-rev" in line]


def _snapshot(dest: Path) -> dict[str, bytes | None]:
    return {name: (path.read_bytes() if path.exists() else None)
            for name, path in (("areas", _areas(dest)), ("conf", _conf(dest)),
                               ("leases", _leases(dest)), ("hook", _hook(dest)))}


def _migrate(dest: Path, capsys, *, write: bool = True) -> tuple[bool, str, str]:
    result = update_finish.migrate_verify_settings(dest, write=write)
    captured = capsys.readouterr()
    return result, captured.out, captured.err


def _assert_second_run_is_silent(dest: Path, capsys) -> None:
    before = _snapshot(dest)
    result, out, err = _migrate(dest, capsys)
    assert result is True
    assert out == "" and err == ""
    assert _snapshot(dest) == before


def _installed_notice(value: str, repos: str) -> str:
    return (f"  ⚠ 이 clone 의 local.conf 시험 명령 {value!r} 은 옛 엔진이 설치 때 써 넣은 모양이라 검증 방법으로 "
            f"옮기지 않는다. 정하지 않은 저장소: {repos}. 정하는 명령: "
            f"`pm-config verify <저장소> \"command: {value}\"` 또는 `pm-config verify <저장소> none`")


def _rows(dest: Path) -> dict[str, dict[str, str]]:
    return {row["repo"]: row for row in areas_store._parse_areas(pm_paths.home_at(dest))[1] if row.get("repo")}


# ── 1~12번: 이 PM 홈 모양 (옛 8열 머리, local.conf 값, 대여 행 14개 모양, rev 4 훅) ──────────────


_OLD_EIGHT = (
    "# Area Registry\n\n"
    "> per-repo 레지스트리: repo → prefix → git → test_cmd → owner → base → protected.\n\n"
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n"
    "| product |  | git@example.com:product.git |  |  | main |  |  |\n"
)


def _pm_home_shape(dest: Path) -> None:
    _write(_areas(dest), _OLD_EIGHT)
    _write(_conf(dest), f"runtime.py=python3\ntest.cmd={_PM_COMMAND}\n")
    _write_leases(dest, [
        {"slot": "work/product_1", "repo": "product", "test_cmd": _PM_COMMAND},
        {"slot": "work/product_2", "repo": "product", "test_cmd": None},
        {"slot": "work/product_3", "repo": "product"},
    ])
    _install_rev4_hook(dest)


def test_pm_home_shape_moves_every_old_place_once(home, capsys):
    _pm_home_shape(home)
    before = _snapshot(home)

    result, out, err = _migrate(home, capsys, write=False)
    assert result is True and err == ""
    assert _snapshot(home) == before                               # dry-run 은 쓰지 않는다
    assert out.splitlines() == [
        "[dry-run] areas.md 머리를 정식 열 순서로 옮김 예정 (test_cmd → verify)",
        _installed_notice(_PM_COMMAND, "product"),
        "[dry-run] local.conf 옛 키 지움 예정: test.cmd",
        "[dry-run] 대여 행 2개의 test_cmd 를 verify 로 옮김 예정",
        f"[dry-run] PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀 예정",
    ]

    result, out, err = _migrate(home, capsys)
    assert result is True and err == ""
    assert out.splitlines() == [
        "  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)",
        _installed_notice(_PM_COMMAND, "product"),
        "  ✓ local.conf 옛 키 지움: test.cmd",
        "  ✓ 대여 행 2개의 test_cmd 를 verify 로 옮김",
        f"  ✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀",
    ]
    text = _read(_areas(home))
    assert text.splitlines()[4:6] == [_CANONICAL_HEADER, _CANONICAL_SEPARATOR]
    assert "> per-repo 레지스트리: repo → prefix → git → test_cmd" in text   # 표 밖 줄은 그대로
    assert _rows(home)["product"]["verify"] == ""                          # 정하지 않음으로 남는다
    assert _rows(home)["product"]["git"] == "git@example.com:product.git"
    assert _conf(home).read_text(encoding="utf-8") == "runtime.py=python3\n"
    leases = _lease_rows(home)
    assert leases["work/product_1"] == {"slot": "work/product_1", "repo": "product",
                                        "verify": f"command: {_PM_COMMAND}"}
    assert leases["work/product_2"] == {"slot": "work/product_2", "repo": "product"}
    assert leases["work/product_3"] == {"slot": "work/product_3", "repo": "product"}
    assert _hook_rev(home) == [f"# pm-hook-rev: {pre_push_hook.PM_HOOK_REV}"]
    assert pre_push_hook._stale_pre_push_hook_refusal(pm_paths.home_at(home)) is None

    _assert_second_run_is_silent(home, capsys)


# ── 1번·1'번: 옮길 수 없는 값은 쓰기 전에 멈춘다 ─────────────────────────────────────────────


@pytest.mark.parametrize("key", ["test.cmd", "test_cmd"])
def test_a_local_conf_value_with_a_pipe_stops_before_any_write(home, capsys, key):
    _pm_home_shape(home)
    _write(_conf(home), f"runtime.py=python3\n{key}=pytest -q | tee log\n")
    before = _snapshot(home)

    result, out, err = _migrate(home, capsys)

    assert result is False
    assert out == ""
    assert err.startswith(f"[중단] local.conf 의 {key} 값을 저장소 검증 칸으로 옮길 수 없다 — ")
    assert "값: 'pytest -q | tee log'" in err
    assert "옮기기는 아무것도 바꾸지 않았다(엔진 파일은 이미 새 판이다)." in err
    assert _snapshot(home) == before


def test_a_lease_value_that_cannot_be_a_slot_value_raises_before_any_write(home, capsys):
    _pm_home_shape(home)
    _write_leases(home, [{"slot": "work/product_1", "repo": "product", "test_cmd": "make\nmake check"}])
    before = _snapshot(home)

    with pytest.raises(verify_rules.VerifyNotationError):
        update_finish.migrate_verify_settings(home, write=True)

    assert _snapshot(home) == before


def test_both_old_conf_keys_take_the_dotted_value_and_both_are_removed(home, capsys):
    _write(_areas(home), _OLD_EIGHT)
    _write(_conf(home), "test_cmd=old\nruntime.py=python3\ntest.cmd=new\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert _rows(home)["product"]["verify"] == "command: new"
    assert "  ✓ local.conf 옛 키 지움: test.cmd, test_cmd" in out.splitlines()
    assert _conf(home).read_text(encoding="utf-8") == "runtime.py=python3\n"
    _assert_second_run_is_silent(home, capsys)


def test_an_empty_old_conf_value_is_no_value_and_its_key_is_removed(home, capsys):
    _write(_areas(home), _OLD_EIGHT)
    _write(_conf(home), "runtime.py=python3\ntest.cmd=\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert _rows(home)["product"]["verify"] == ""
    assert out.splitlines() == [
        "  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)",
        "  ✓ local.conf 옛 키 지움: test.cmd",
    ]
    _assert_second_run_is_silent(home, capsys)


# ── 2번: 옛 머리를 정식 8열 머리로 ────────────────────────────────────────────────────────────


_OLD_SHAPES = {
    # 좁은 머리 아래 넓은 행(옛 `repo add` 가 8칸 행을 붙임)과 칸이 모자란 행.
    "narrow-with-wide-rows": (
        "| repo | prefix | git | test_cmd | owner |\n"
        "|---|---|---|---|---|\n"
        "| h3 |  |  | pytest -q | pm |\n"
        "| app |  | g:app | make app | me | main | main | bob@x |\n"
        "| lib |  | g:lib |  | me |\n",
        [_CANONICAL_HEADER, _CANONICAL_SEPARATOR,
         "| h3 |  |  | command: pytest -q | pm |  |  |  |",
         "| app |  | g:app | command: make app | me | main | main | bob@x |",
         "| lib |  | g:lib |  | me |  |  |  |"]),
    # ADR-0005 멀티 clone 판 3칸 머리 — 정식에 없는 열(`area`)은 정식 열 뒤에 남는다.
    "three-columns-with-wide-row": (
        "| prefix | area | owner |\n"
        "|---|---|---|\n"
        "| PAY | payments | alice |\n"
        "| h3 |  | g:h3 | make own | me | main |  |  |\n",
        [_CANONICAL_HEADER[:-1] + "| area |", "|---|---|---|---|---|---|---|---|---|",
         "|  | PAY |  |  | alice |  |  |  | payments |",
         "| h3 |  | g:h3 | command: make own | me | main |  |  |  |"]),
    # 옛 8열 끝에 개발 중 엔진이 `verify` 를 붙인 9열 — 이미 찬 `verify` 가 이긴다.
    "old-eight-with-trailing-verify": (
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner | verify |\n"
        "|---|---|---|---|---|---|---|---|---|\n"
        "| app |  | g:a | make old | me | main |  | a@x | command: make new |\n"
        "| lib |  | g:l | make lib | me | main |  | b@x |  |\n",
        [_CANONICAL_HEADER, _CANONICAL_SEPARATOR,
         "| app |  | g:a | command: make new | me | main |  | a@x |",
         "| lib |  | g:l | command: make lib | me | main |  | b@x |"]),
}


@pytest.mark.parametrize("shape", sorted(_OLD_SHAPES))
def test_old_headers_become_the_canonical_header(home, capsys, shape):
    text, expected = _OLD_SHAPES[shape]
    _write(_areas(home), text)

    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert out.splitlines()[0] == "  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)"
    assert _read(_areas(home)).splitlines() == expected
    _assert_second_run_is_silent(home, capsys)


def test_crlf_line_ends_survive_the_header_rewrite_and_the_key_removal(home, capsys):
    text, _expected = _OLD_SHAPES["narrow-with-wide-rows"]
    _write(_areas(home), "# Area Registry\r\n\r\n" + text.replace("\n", "\r\n"))
    _write(_conf(home), "runtime.py=python3\r\ntest.cmd=make all\r\n")

    result, _out, _err = _migrate(home, capsys)

    assert result is True
    areas = _read(_areas(home))
    assert areas.count("\n") == areas.count("\r\n") == 7
    assert "| lib |  | g:lib | command: make all | me |  |  |  |\r\n" in areas
    assert _read(_conf(home)) == "runtime.py=python3\r\n"
    _assert_second_run_is_silent(home, capsys)


def test_a_row_wider_than_the_old_columns_stops_before_writing(home, capsys):
    _write(_areas(home), "| repo | prefix | git | test_cmd | owner |\n|---|---|---|---|---|\n"
                         "| app |  | g | make | me | main |  | a@x | extra |\n")
    before = _snapshot(home)

    with pytest.raises(ValueError, match="옛 열 순서"):
        update_finish.migrate_verify_settings(home, write=True)

    assert _snapshot(home) == before


# ── 3번: 저장소 행이 없으면 자기 행 등록 ─────────────────────────────────────────────────────


@pytest.mark.parametrize("old_key", ["test_cmd", None])
def test_a_one_tree_install_without_areas_registers_its_own_row(home, capsys, old_key):
    _write(_conf(home), "runtime.py=python3\n" + (f"{old_key}=true\n" if old_key else ""))

    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert _areas(home) == home / ".project_manager" / "areas.md"
    lines = _read(_areas(home)).splitlines()
    assert lines[-3:-1] == [_CANONICAL_HEADER, _CANONICAL_SEPARATOR]
    verify = "command: true" if old_key else ""
    assert lines[-1] == f"| adopter |  | {home} | {verify} |  | main |  | {_EMAIL} |"
    assert out.splitlines()[0] == f"  ✓ areas.md 자기 행 등록: repo=adopter | git={home} | base=main"
    _assert_second_run_is_silent(home, capsys)


def test_a_table_without_repo_rows_gets_the_own_row_under_the_canonical_header(home, capsys):
    _write(_areas(home), "| prefix | area | owner |\n|---|---|---|\n| PAY | payments | alice |\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert out.splitlines()[:2] == [
        "  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)",
        f"  ✓ areas.md 자기 행 등록: repo=adopter | git={home} | base=main"]
    assert set(_rows(home)) == {"adopter"}
    assert _read(_areas(home)).splitlines()[0] == _CANONICAL_HEADER[:-1] + "| area |"
    _assert_second_run_is_silent(home, capsys)


def test_an_areas_file_without_a_table_gets_the_header_and_the_own_row_in_one_write(home, capsys):
    """표가 없는 areas.md — 표 밖 줄 뒤에 정식 머리·구분선·자기 행을 한 번에 쓴다(dry-run 과 같은 글)."""
    _write(_areas(home), "# Area Registry\n\n> 아직 등록 없음\n")
    _write(_conf(home), "runtime.py=python3\ntest.cmd=make check\n")
    before = _snapshot(home)

    dry_result, dry_out, _err = _migrate(home, capsys, write=False)
    assert dry_result is True and _snapshot(home) == before
    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert [line.replace("  ✓ ", "").replace("[dry-run] ", "").replace(" 예정", "")
            for line in dry_out.splitlines()] == [line.replace("  ✓ ", "") for line in out.splitlines()]
    assert _read(_areas(home)).splitlines() == [
        "# Area Registry", "", "> 아직 등록 없음", _CANONICAL_HEADER, _CANONICAL_SEPARATOR,
        f"| adopter |  | {home} | command: make check |  | main |  | {_EMAIL} |"]
    _assert_second_run_is_silent(home, capsys)


@pytest.mark.skipif(not posix_filenames_supported(), reason="'|' 포함 폴더 이름은 NTFS에서 만들 수 없음")
def test_a_folder_name_that_breaks_a_cell_stops_before_any_write(tmp_path, capsys):
    """자기 행이 필요한데 폴더 이름에 표를 깨는 문자가 있으면 쓰기 전에 멈춘다(`board.py init` 과 같은 판정)."""
    dest = tmp_path / "my|proj"
    (dest / ".project_manager" / ".local").mkdir(parents=True)
    _git(dest, "init", "-q", "-b", "main")
    _write(_conf(dest), "runtime.py=python3\ntest.cmd=make check\n")
    _install_rev4_hook(dest)
    before = _snapshot(dest)

    result, out, err = _migrate(dest, capsys)

    assert result is False and out == ""
    assert err.startswith("[중단] areas.md 에 등록할 자기 행 이름을 폴더 이름 'my|proj' 에서 만들 수 없다")
    assert "`board.py init --repo <repo>`" in err
    assert _snapshot(dest) == before


# ── 4~7번: 다른 clone 이 먼저 옮긴 areas.md ──────────────────────────────────────────────────


def test_another_clone_already_moved_same_value_is_silent_other_value_is_noticed(home, capsys):
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n"
                         "| app |  | g:a | command: make app | me | main |  |  |\n"
                         "| h4 |  | g:h | command: make other | me | main |  |  |\n"
                         "| lib |  | g:l |  | me | main |  |  |\n")
    _write(_conf(home), "runtime.py=python3\ntest.cmd=make app\n")

    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert out.splitlines() == [
        "  ✓ local.conf 검증 명령을 저장소 칸으로 옮김: lib",
        "  ⚠ 저장소 h4 의 검증 값 'command: make other' 이 이 clone 의 local.conf 값 'make app' 과 다르다. "
        "local.conf 값은 지운다. 이 clone 의 슬롯에서 쓰려면 "
        "`pm-config verify work/h4_<N> \"command: make app\"`",
        "  ✓ local.conf 옛 키 지움: test.cmd",
    ]
    rows = _rows(home)
    assert (rows["app"]["verify"], rows["h4"]["verify"], rows["lib"]["verify"]) == (
        "command: make app", "command: make other", "command: make app")
    assert "test.cmd" not in _conf(home).read_text(encoding="utf-8")
    _assert_second_run_is_silent(home, capsys)


def test_a_filled_old_cell_wins_without_notice_when_this_update_moves_the_header(home, capsys):
    _write(_areas(home), "| repo | prefix | git | test_cmd | owner |\n|---|---|---|---|---|\n"
                         "| h3 |  |  | pytest -q | pm |\n")
    _write(_conf(home), "runtime.py=python3\ntest.cmd=make all\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert _rows(home)["h3"]["verify"] == "command: pytest -q"
    assert "⚠" not in out and "저장소 칸으로 옮김" not in out


# ── 9'번·11번·12번 ────────────────────────────────────────────────────────────────────────────


def test_a_lease_row_with_a_verify_value_keeps_it_and_drops_the_old_field(home, capsys):
    _write_leases(home, [{"slot": "work/app_1", "repo": "app", "test_cmd": "make old",
                          "verify": "command: make new"}])

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert _lease_rows(home)["work/app_1"] == {"slot": "work/app_1", "repo": "app",
                                               "verify": "command: make new"}
    assert "  ✓ 대여 행 1개의 test_cmd 를 verify 로 옮김" in out.splitlines()
    _assert_second_run_is_silent(home, capsys)


def test_an_old_quarantine_list_with_entries_is_noticed_and_kept(home, capsys):
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    quarantine = home / ".project_manager" / "quarantine.txt"
    _write(quarantine, "# 격리 목록\n\ntests/test_a.py::test_x\ntests/test_b.py\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert out.splitlines() == [
        "  ⚠ .project_manager/quarantine.txt 에 항목 2개가 있다. "
        "격리 목록은 더 읽지 않는다. 파일은 사용자가 지운다."]
    assert quarantine.read_text(encoding="utf-8") == "# 격리 목록\n\ntests/test_a.py::test_x\ntests/test_b.py\n"


def test_a_quarantine_list_with_only_comments_is_silent(home, capsys):
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    _write(home / ".project_manager" / "quarantine.txt", "# 격리 목록\n\n")

    assert _migrate(home, capsys)[1] == ""


def test_a_hook_without_the_pm_signature_is_left_alone(home, capsys):
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    _hook(home).parent.mkdir(parents=True, exist_ok=True)
    _hook(home).write_text("#!/bin/sh\necho mine\n", encoding="utf-8")

    result, out, _err = _migrate(home, capsys)

    assert result is True and out == ""
    assert _hook(home).read_text(encoding="utf-8") == "#!/bin/sh\necho mine\n"


def test_a_non_utf8_hook_without_the_pm_signature_is_left_alone(home, capsys):
    """UTF-8 로 읽지 못하는 사용자 훅(cp949 주석)은 서명 바이트가 없으니 다시 쓰지 않는다."""
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    body = "#!/bin/sh\n# 사내 훅\nexec ./ci/prepush.sh\n".encode("cp949")
    _hook(home).parent.mkdir(parents=True, exist_ok=True)
    _hook(home).write_bytes(body)

    result, out, _err = _migrate(home, capsys)

    assert result is True and out == ""
    assert _hook(home).read_bytes() == body


def test_a_cp949_quarantine_list_is_counted_without_decoding(home, capsys):
    """UTF-8 이 아닌 격리 목록도 항목 수만 세고 갱신은 끝까지 간다(훅 다시 쓰기까지)."""
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    quarantine = home / ".project_manager" / "quarantine.txt"
    body = "# 격리 목록\ntests/test_a.py\n".encode("cp949")
    quarantine.write_bytes(body)
    _install_rev4_hook(home)

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert out.splitlines() == [
        "  ⚠ .project_manager/quarantine.txt 에 항목 1개가 있다. 격리 목록은 더 읽지 않는다. 파일은 사용자가 지운다.",
        f"  ✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀"]
    assert quarantine.read_bytes() == body


# ── 2~4번 뒤 board git 반영 ───────────────────────────────────────────────────────────────────


def test_a_separate_board_git_gets_one_migration_commit(home, tmp_path, capsys):
    remote = tmp_path / "board-remote.git"
    _git(tmp_path, "init", "-q", "--bare", str(remote))
    board = home / ".project_manager" / "board"
    (board / "tickets" / "open").mkdir(parents=True)
    (board / "tickets" / "open" / ".gitkeep").write_text("", encoding="utf-8")
    _write(board / "areas.md", _OLD_EIGHT)
    _git(board, "init", "-q", "-b", "main")
    _git(board, "remote", "add", "origin", str(remote))
    _git(board, "add", "-A")
    _git(board, "commit", "-qm", "board init")
    _git(board, "push", "-q", "-u", "origin", "main")
    _write(_conf(home), "runtime.py=python3\ntest.cmd=make all\n")
    assert _areas(home) == board / "areas.md"

    result, _out, _err = _migrate(home, capsys)

    assert result is True
    assert _git(board, "log", "--format=%s").splitlines() == ["areas 검증 값 옮기기", "board init"]
    assert _git(remote, "log", "--format=%s", "main").splitlines()[0] == "areas 검증 값 옮기기"
    assert _git(board, "status", "--porcelain") == ""
    _assert_second_run_is_silent(home, capsys)
    assert len(_git(board, "log", "--format=%s").splitlines()) == 2


# ── 옮기지 않은 파일의 칸 쓰기는 멈춘다 ───────────────────────────────────────────────────────


def test_the_header_rewriting_devices_are_gone():
    for name in ("AreasHeaderRemap",):
        assert not hasattr(areas_rules, name)
    for name in ("_areas_reading_changes", "_areas_row_cell_index"):
        assert not hasattr(areas_store, name)
    assert areas_store._areas_column_index(_CANONICAL_HEADER.strip("| ").split(" | ") + ["area"], "area") == 8
    with pytest.raises(areas_rules.AreasHeaderNotCanonical):
        areas_store._areas_column_index(["repo", "prefix", "git", "verify", "owner"], "base")


@pytest.mark.parametrize("shape", sorted(_OLD_SHAPES))
@pytest.mark.parametrize("column, value", [("verify", "command: make"), ("protected", "main"),
                                           ("area_owner", "me@x")])
def test_a_cell_write_on_a_non_canonical_header_stops_without_writing(home, shape, column, value):
    text, _expected = _OLD_SHAPES[shape]
    _write(_areas(home), text)
    before = _areas(home).read_bytes()
    from pm_engine.app import areas_registry

    with pytest.raises(areas_rules.AreasHeaderNotCanonical):
        areas_registry.areas_set_cell(pm_paths.home_at(home), "app" if "app" in text else "h3", column, value)

    assert _areas(home).read_bytes() == before


# ── 실제 설치의 갱신: 호출 자리와 rc ──────────────────────────────────────────────────────────


def _environment(tmp_path: Path) -> dict:
    return known_ctx_env({**os.environ, "PM_NONINTERACTIVE": "1"}, native_bin=tmp_path / "known-ctx-native")


def _tool(dest: Path, tool: str, *args: str, env: dict) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, str(dest / ".project_manager" / "tools" / tool), *args],
                          cwd=str(dest), capture_output=True, text=True, encoding="utf-8",
                          errors="replace", env=env)


def _update(dest: Path, env: dict) -> subprocess.CompletedProcess:
    return _tool(dest, "pm_config.py", "update", "--from", str(REPO), env=env)


_MIGRATION_LINE_MARKERS = ("areas.md 머리를", "areas.md 자기 행", "검증 명령을 저장소 칸으로",
                           "옛 키 지움", "test_cmd 를 verify", "pre-push 훅을 판")


def test_update_moves_a_narrow_header_before_filling_the_own_row(tmp_path):
    env = _environment(tmp_path)
    dest = make_pm_home(tmp_path / "h3")
    assert "test.cmd" not in _conf(dest).read_text(encoding="utf-8")          # 새 설치는 쓰지 않는다
    _write(_areas(dest), "# Area Registry\n\n| repo | prefix | git | test_cmd | owner |\n|---|---|---|---|---|\n"
                         "| h3 |  |  | pytest -q | pm |\n"
                         "| app |  | g:app | make app | me | main | main | bob@x |\n"
                         "| lib |  | g:lib |  | me |\n")
    _write(_conf(dest), _conf(dest).read_text(encoding="utf-8") + "test.cmd=make all\n")
    _write_leases(dest, [{"slot": "work/app_1", "repo": "app", "test_cmd": "make x"}])
    _install_rev4_hook(dest)

    first = _update(dest, env)

    assert first.returncode == 0, first.stdout + first.stderr
    lines = first.stdout.splitlines()
    moved = lines.index("  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)")
    filled = next(i for i, line in enumerate(lines) if line.startswith("  ✓ areas.md 자기 행 git·base 기록:"))
    assert moved < filled
    rows = _rows(dest)
    assert (rows["h3"]["git"], rows["h3"]["base"]) == (str(dest), "master")
    assert (rows["h3"]["verify"], rows["app"]["verify"], rows["lib"]["verify"]) == (
        "command: pytest -q", "command: make app", "command: make all")
    assert _hook_rev(dest) == [f"# pm-hook-rev: {pre_push_hook.PM_HOOK_REV}"]
    check = _tool(dest, "board.py", "regression", "check", "--cwd", ".", env=env)
    assert "구버전" not in check.stdout + check.stderr
    lint = _tool(dest, "board.py", "lint", "--blocking", env=env)
    assert lint.returncode == 0, lint.stdout + lint.stderr
    assert "local-conf-missing-required" not in lint.stdout + lint.stderr

    before = _snapshot(dest)
    second = _update(dest, env)

    assert second.returncode == 0, second.stdout + second.stderr
    assert not [line for line in second.stdout.splitlines()
                if any(marker in line for marker in _MIGRATION_LINE_MARKERS)]
    assert _snapshot(dest) == before


def test_update_stops_with_rc_1_on_a_pipe_value_and_finishes_after_the_fix(tmp_path):
    env = _environment(tmp_path)
    dest = make_pm_home(tmp_path / "pipe")
    _write(_areas(dest), _OLD_EIGHT.replace("product", "pipe"))
    _write(_conf(dest), _conf(dest).read_text(encoding="utf-8") + "test.cmd=make | tee log\n")
    _install_rev4_hook(dest)
    before = _snapshot(dest)

    stopped = _update(dest, env)

    assert stopped.returncode == 1
    assert "[중단] local.conf 의 test.cmd 값을 저장소 검증 칸으로 옮길 수 없다" in stopped.stderr
    assert _snapshot(dest) == before

    _write(_conf(dest), _conf(dest).read_text(encoding="utf-8").replace("make | tee log", "./check.sh"))
    fixed = _update(dest, env)

    assert fixed.returncode == 0, fixed.stdout + fixed.stderr
    assert _rows(dest)["pipe"]["verify"] == "command: ./check.sh"
    assert _hook_rev(dest) == [f"# pm-hook-rev: {pre_push_hook.PM_HOOK_REV}"]


def test_update_of_a_one_tree_install_without_a_value_leaves_the_own_row_undecided(tmp_path):
    env = _environment(tmp_path)
    dest = make_pm_home(tmp_path / "adopter")
    _areas(dest).unlink()
    _install_rev4_hook(dest)

    first = _update(dest, env)

    assert first.returncode == 0, first.stdout + first.stderr
    assert f"  ✓ areas.md 자기 행 등록: repo=adopter | git={dest} | base=master" in first.stdout.splitlines()
    assert _rows(dest)["adopter"]["verify"] == ""
    check = _tool(dest, "board.py", "regression", "check", "--cwd", ".", env=env)
    assert check.returncode == 1
    assert "검증 방법을 정하지 않았다(adopter)" in check.stdout + check.stderr


def test_a_verify_write_on_an_unmoved_header_is_refused_and_the_file_kept(tmp_path):
    env = _environment(tmp_path)
    dest = make_pm_home(tmp_path / "unmoved")
    _write(_areas(dest), "| repo | prefix | git | test_cmd | owner |\n|---|---|---|---|---|\n"
                         "| unmoved |  |  | pytest -q | pm |\n")
    before = _areas(dest).read_bytes()

    written = _tool(dest, "pm_config.py", "verify", "unmoved", "none", env=env)

    assert written.returncode == 1
    assert "AreasHeaderNotCanonical" in written.stderr
    assert _areas(dest).read_bytes() == before


# ── 옛 엔진이 설치 때 써 넣은 모양은 옮기지 않는다 ───────────────────────────────────────────────


_INSTALLED_SHAPES = ["pytest -q", "python3 -m pytest tests/ -q", "python -m pytest tests/ -q",
                     "py -m pytest tests/ -q", "python3 -m pytest tests/ -q -n auto",
                     "python -m pytest tests/ -q -n auto", "py -m pytest tests/ -q -n auto"]


@pytest.mark.parametrize("key", ["test.cmd", "test_cmd"])
@pytest.mark.parametrize("value", _INSTALLED_SHAPES)
def test_an_installed_value_is_noticed_not_moved_and_its_key_removed(home, capsys, key, value):
    _write(_areas(home), _OLD_EIGHT)
    _write(_conf(home), f"runtime.py=python3\n{key}={value}\n")

    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert out.splitlines() == ["  ✓ areas.md 머리를 정식 열 순서로 옮김 (test_cmd → verify)",
                                _installed_notice(value, "product"),
                                f"  ✓ local.conf 옛 키 지움: {key}"]
    assert _rows(home)["product"]["verify"] == ""
    assert _conf(home).read_text(encoding="utf-8") == "runtime.py=python3\n"
    _assert_second_run_is_silent(home, capsys)


@pytest.mark.parametrize("value", ["python3 -m pytest tests/ -q -x", "python3.12 -m pytest tests/ -q",
                                   "pytest", "pytest -q tests", "py -3.12 -m pytest tests/ -q -n auto",
                                   "/usr/bin/python3 -m pytest tests/ -q", "make check"])
def test_any_other_value_is_moved_as_before(home, capsys, value):
    _write(_areas(home), _OLD_EIGHT)
    _write(_conf(home), f"runtime.py=python3\ntest.cmd={value}\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert "  ✓ local.conf 검증 명령을 저장소 칸으로 옮김: product" in out.splitlines()
    assert _rows(home)["product"]["verify"] == f"command: {value}"


def test_an_installed_value_on_a_one_tree_install_registers_the_own_row_undecided(home, capsys):
    _write(_conf(home), "runtime.py=python3\ntest_cmd=pytest -q\n")

    result, out, err = _migrate(home, capsys)

    assert result is True and err == ""
    assert out.splitlines()[:2] == [f"  ✓ areas.md 자기 행 등록: repo=adopter | git={home} | base=main",
                                    _installed_notice("pytest -q", "adopter")]
    assert _rows(home)["adopter"]["verify"] == ""
    _assert_second_run_is_silent(home, capsys)


def test_an_installed_value_with_every_row_decided_names_no_repo_and_no_difference(home, capsys):
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n"
                         "| app |  | g:a | command: make app | me | main |  |  |\n")
    _write(_conf(home), "runtime.py=python3\ntest.cmd=python3 -m pytest tests/ -q\n")

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert out.splitlines() == [_installed_notice("python3 -m pytest tests/ -q", "없음"),
                                "  ✓ local.conf 옛 키 지움: test.cmd"]
    assert _rows(home)["app"]["verify"] == "command: make app"


def test_an_installed_value_on_a_separate_board_git_commits_only_the_header(home, tmp_path, capsys):
    remote = tmp_path / "board-remote.git"
    _git(tmp_path, "init", "-q", "--bare", str(remote))
    board = home / ".project_manager" / "board"
    (board / "tickets" / "open").mkdir(parents=True)
    (board / "tickets" / "open" / ".gitkeep").write_text("", encoding="utf-8")
    _write(board / "areas.md", _OLD_EIGHT)
    _git(board, "init", "-q", "-b", "main")
    _git(board, "remote", "add", "origin", str(remote))
    _git(board, "add", "-A")
    _git(board, "commit", "-qm", "board init")
    _git(board, "push", "-q", "-u", "origin", "main")
    _write(_conf(home), f"runtime.py=python3\ntest.cmd={_PM_COMMAND}\n")

    result, _out, _err = _migrate(home, capsys)

    assert result is True
    assert _rows(home)["product"]["verify"] == ""
    assert _git(board, "log", "--format=%s").splitlines() == ["areas 검증 값 옮기기", "board init"]
    _assert_second_run_is_silent(home, capsys)


def test_a_signed_non_utf8_hook_is_rewritten(home, capsys):
    """서명 바이트가 있고 UTF-8 이 아닌 훅(사용자가 cp949 주석을 더한 PM 훅)은 갱신이 현행으로 다시 쓴다."""
    _write(_areas(home), f"{_CANONICAL_HEADER}\n{_CANONICAL_SEPARATOR}\n| adopter |  |  |  |  |  |  |  |\n")
    _hook(home).parent.mkdir(parents=True, exist_ok=True)
    body = pre_push_hook._legacy_pre_push_hook_bodies(sys.executable)[3].encode("utf-8") + "# 사내 메모\n".encode("cp949")
    _hook(home).write_bytes(body)

    result, out, _err = _migrate(home, capsys)

    assert result is True
    assert f"  ✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀" in out.splitlines()
    assert _hook_rev(home) == [f"# pm-hook-rev: {pre_push_hook.PM_HOOK_REV}"]
