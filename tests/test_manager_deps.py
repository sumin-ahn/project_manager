"""창 의존 확인과 `--smoke` — 진입점을 격리 서브프로세스로 실제 실행해 잰다 (T-0910·T-0914).

웹뷰가 없으면 설치 명령을 찍고 rc 3 이다(대체 렌더러로 갈아타지 않는다). Linux 는 배포판 계열
(`/etc/os-release` 의 `ID`·`ID_LIKE`)마다 한 줄이고, pywebview 자신이 없는 개발 트리는 시스템 패키지
줄 대신 릴리즈 묶음과 개발용 설치 한 줄을 알린다(T-1067). `--smoke` 는
창을 열어 화면과 브리지를 한 번 확인하고 닫는다 — Linux headless 는 `Gtk.init_check` 가 False 라
`xvfb-run -a` 아래에서만 통과한다.

Windows 분기(T-0914·AT-001)는 import 가 아니라 **WebView2 런타임의 레지스트리 키**로 갈린다.
`winreg` 는 Windows 에만 있으므로 이 상자에서는 레지스트리를 읽는 자리를 매개변수로 갈아 끼워
판정 자체를 실제로 돌린다(가짜 모듈 주입 아님). 실제 Windows 실측은 QEMU VM 몫이다.
"""
from __future__ import annotations

import importlib.util
import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
DIST_INDEX = REPO / "manager" / "ui" / "dist" / "index.html"

_webview_installed = importlib.util.find_spec("webview") is not None
_needs_webview = pytest.mark.skipif(not _webview_installed, reason="pywebview 미설치")


def _run_manager(*argv: str, extra_path: Path | None = None,
                 launcher: list[str] | None = None) -> subprocess.CompletedProcess:
    """`python3 -m manager` 를 격리 서브프로세스로 실행한다."""
    search_path = str(REPO) if extra_path is None else os.pathsep.join(
        [str(extra_path), str(REPO)])
    return subprocess.run(
        [*(launcher or []), sys.executable, "-m", "manager", *argv],
        cwd=str(REPO), capture_output=True, text=True, encoding="utf-8", errors="replace",
        env={**os.environ, "PYTHONPATH": search_path}, timeout=120)


def test_version_needs_no_window():
    completed = _run_manager("--version")

    assert completed.returncode == 0, completed.stderr
    assert completed.stdout.startswith("pm-manager v")


GI_IMPORT_FAILURE = 'raise ImportError("gi typelib 없음")\n'
# PyGObject 는 있는 상자 — 프로그램 이름 정하기(`GLib.set_prgname`)만 통과시킨다.
GI_REPOSITORY_WITH_GLIB = (
    "class GLib:\n"
    "    @staticmethod\n"
    "    def set_prgname(name):\n"
    "        pass\n")
# pywebview 가 없는 상자 — 실제 부재와 같은 예외(이름 `webview`)를 낸다.
WEBVIEW_ABSENT = 'raise ModuleNotFoundError("No module named \'webview\'", name="webview")\n'
APT_LINE = "  sudo apt install -y python3-gi gir1.2-gtk-3.0 gir1.2-webkit2-4.1"
DNF_LINE = "  sudo dnf install -y python3-gobject gtk3 webkit2gtk4.1 gobject-introspection"


def _stub_folder(root: Path, files: dict[str, str]) -> Path:
    for relative, text in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


@pytest.mark.skipif(sys.platform != "linux", reason="GTK 웹킷 안내는 Linux 분기")
def test_a_missing_gtk_webkit_prints_the_install_line_of_this_family_and_stops(tmp_path):
    """실 진입점 + 실 import 실패로 잰다 — `gi` 를 못 여는 상자를 PYTHONPATH 로 재현한다."""
    from manager import deps

    stub = _stub_folder(tmp_path / "stub", {"gi.py": GI_IMPORT_FAILURE})

    completed = _run_manager("--smoke", "--registry", str(tmp_path / "projects.json"),
                             extra_path=stub)

    assert completed.returncode == 3, completed.stdout + completed.stderr
    lines = completed.stdout.strip().splitlines()
    head, *install_lines = deps.linux_install_lines()
    assert lines[0].startswith("[중단] 창을 열 웹뷰가 없다 (webview.platforms.gtk: gi typelib 없음). ")
    assert lines[0].endswith(head)
    assert lines[1:] == install_lines
    assert not (tmp_path / "projects.json").exists(), "멈춘 실행이 등록부를 만들었다"


@pytest.mark.parametrize(("os_release", "family"), [
    ({"ID": "ubuntu", "ID_LIKE": "debian"}, "debian"),
    ({"ID": "debian"}, "debian"),
    ({"ID": "fedora"}, "fedora"),
    ({"ID": "linuxmint", "ID_LIKE": "ubuntu debian"}, "debian"),
    ({"ID": "rocky", "ID_LIKE": "rhel centos fedora"}, "fedora"),
    ({"ID": "arch"}, None),
    ({"ID": "opensuse-tumbleweed", "ID_LIKE": "opensuse suse"}, None),
])
def test_the_distribution_family_comes_from_id_and_id_like(os_release, family):
    from manager import deps

    assert deps.linux_family(os_release) == family


@pytest.mark.parametrize(("os_release", "command"), [
    ({"ID": "ubuntu", "ID_LIKE": "debian"}, APT_LINE),
    ({"ID": "fedora"}, DNF_LINE),
])
def test_a_known_family_gets_one_install_line_that_does_not_ask(os_release, command):
    """`-y` 가 없으면 표준 입력이 닫힌 실행에서 apt·dnf 가 묻고 rc 1 로 끝난다."""
    from manager import deps

    assert deps.linux_install_lines(os_release) == (
        "아래 한 줄로 설치한 뒤 다시 실행하라:", command)


def test_an_unknown_family_gets_what_is_needed_and_both_lines_as_examples():
    from manager import deps

    head, *examples = deps.linux_install_lines({"ID": "arch"})

    assert "PyGObject" in head and "GTK 3" in head and "WebKitGTK 4.1" in head
    assert head.endswith("다른 배포판의 예:")
    assert examples == [APT_LINE, DNF_LINE]


def test_a_missing_os_release_is_not_turned_into_a_guess(monkeypatch):
    """os-release 를 못 읽으면 그 `OSError` 가 그대로 올라온다(모르는 계열로 바꾸지 않는다)."""
    from manager import deps

    def absent():
        raise OSError(2, "Unable to read files /etc/os-release, /usr/lib/os-release")

    monkeypatch.setattr(platform, "freedesktop_os_release", absent)

    with pytest.raises(OSError, match="os-release"):
        deps.linux_install_lines()


@pytest.mark.skipif(sys.platform != "linux", reason="pywebview 부재 안내는 Linux 분기")
def test_a_development_tree_without_pywebview_says_so_instead_of_system_packages(tmp_path):
    """PyGObject 는 있고 pywebview 만 없는 폴더(개발 트리) — 실 진입점으로 잰다."""
    from manager import REPO_ROOT, build

    stub = _stub_folder(tmp_path / "stub", {
        "gi/__init__.py": "",
        "gi/repository/__init__.py": GI_REPOSITORY_WITH_GLIB,
        "webview.py": WEBVIEW_ABSENT,
    })

    completed = _run_manager("--smoke", "--registry", str(tmp_path / "projects.json"),
                             extra_path=stub)

    assert completed.returncode == 3, completed.stdout + completed.stderr
    lines = completed.stdout.strip().splitlines()
    assert len(lines) == 3, lines
    assert lines[0].startswith("[중단] pywebview 가 없다 ")
    assert f"이 폴더({REPO_ROOT})" in lines[0]
    assert build.asset_filename(system="Linux", machine=platform.machine()) in lines[1]
    assert lines[2].startswith("  python3 -m venv --system-site-packages .venv && ")
    assert "sudo apt" not in completed.stdout and "sudo dnf" not in completed.stdout
    assert not (tmp_path / "projects.json").exists(), "멈춘 실행이 등록부를 만들었다"


@pytest.mark.skipif(sys.platform != "linux", reason="pywebview 부재 안내는 Linux 분기")
def test_a_missing_pygobject_is_reported_before_a_missing_pywebview(tmp_path):
    """둘 다 없으면 PyGObject(시스템 패키지) 안내가 먼저다 — 프로그램 이름 정하기가 먼저 `gi` 를 연다."""
    from manager import deps

    stub = _stub_folder(tmp_path / "stub", {"gi.py": GI_IMPORT_FAILURE, "webview.py": WEBVIEW_ABSENT})

    completed = _run_manager("--smoke", "--registry", str(tmp_path / "projects.json"),
                             extra_path=stub)

    assert completed.returncode == 3, completed.stdout + completed.stderr
    lines = completed.stdout.strip().splitlines()
    assert lines[0].startswith("[중단] 창을 열 웹뷰가 없다 (webview.platforms.gtk: gi typelib 없음). ")
    assert lines[1:] == list(deps.linux_install_lines()[1:])
    assert "pywebview 가 없다" not in completed.stdout


@pytest.mark.skipif(sys.platform == "darwin", reason="이 상자에 macOS 웹뷰가 실제로 있다")
def test_the_macos_branch_names_the_missing_binding():
    from manager import deps

    message, rc = deps.missing_renderer_message(system="Darwin")

    assert message is not None
    assert "pip install" in message
    assert rc == deps.MISSING_RENDERER_RC


def _absent_key(_hive: str, _subkey: str) -> str:
    """레지스트리에 그 키가 없는 상자 — `winreg.OpenKey` 가 내는 그 예외 그대로."""
    raise FileNotFoundError(2, "지정된 파일을 찾을 수 없습니다")


def test_a_missing_webview2_runtime_prints_the_download_line_and_stops():
    """Windows 도 같은 계약이다 — 안내 두 줄 + rc 3, 대체 렌더러 0."""
    from manager import deps

    message, rc = deps.missing_renderer_message(
        system="Windows", read_registry_version=_absent_key)

    assert message is not None
    lines = message.splitlines()
    assert len(lines) == 3, lines
    assert "https://developer.microsoft.com/microsoft-edge/webview2/" in lines[1]
    assert "winget install" in lines[2]
    assert deps.MISSING_RENDERER_RC == 3
    assert rc == deps.MISSING_RENDERER_RC


@pytest.mark.parametrize("installed_at", range(3))
def test_an_installed_runtime_passes_from_any_of_the_three_registry_places(installed_at):
    """시스템(64비트·32비트 뷰)·사용자 어느 자리에 설치돼도 통과한다."""
    from manager import deps

    places = deps.WEBVIEW2_REGISTRY_LOCATIONS
    assert len(places) == 3, places

    def read(hive: str, subkey: str) -> str:
        if (hive, subkey) == places[installed_at]:
            return "142.0.3595.94"
        raise FileNotFoundError(2, "지정된 파일을 찾을 수 없습니다")

    assert deps.missing_renderer_message(system="Windows", read_registry_version=read) == (None, 0)


def test_the_uninstalled_marker_version_is_not_an_installed_runtime():
    """런타임을 지우면 키는 남고 값만 `0.0.0.0` 이 된다 — 설치로 세지 않는다."""
    from manager import deps

    message, rc = deps.missing_renderer_message(
        system="Windows",
        read_registry_version=lambda hive, subkey: deps.WEBVIEW2_UNINSTALLED_VERSION)

    assert message is not None
    assert rc == deps.MISSING_RENDERER_RC


def test_every_registry_place_is_looked_at_before_the_absence_is_declared():
    from manager import deps

    looked_at: list[tuple[str, str]] = []

    def read(hive: str, subkey: str) -> str:
        looked_at.append((hive, subkey))
        raise FileNotFoundError(2, "지정된 파일을 찾을 수 없습니다")

    deps.missing_renderer_message(system="Windows", read_registry_version=read)

    assert looked_at == list(deps.WEBVIEW2_REGISTRY_LOCATIONS)
    hives = {hive for hive, _ in looked_at}
    assert hives == {"HKEY_LOCAL_MACHINE", "HKEY_CURRENT_USER"}
    assert any("WOW6432Node" in subkey for _, subkey in looked_at), "64비트 뷰만 본다"


def test_the_windows_branch_reads_the_registry_and_not_an_import():
    """import 로 갈리면 WebView2 는 항상 '있음' 이 된다(백엔드 모듈은 런타임과 무관하다)."""
    from manager import deps

    source = Path(deps.__file__).read_text(encoding="utf-8")
    windows_branch = source[source.index("def missing_webview2_message"):
                            source.index("def missing_renderer_message")]

    assert "import_module" not in windows_branch
    assert deps.WEBVIEW2_VERSION_VALUE == "pv"


@_needs_webview
def test_smoke_stops_when_the_screen_bundle_is_missing(tmp_path, monkeypatch):
    from manager import smoke, window

    monkeypatch.setattr(window, "dist_index", lambda: tmp_path / "dist" / "index.html")

    assert smoke.run(registry_file=tmp_path / "projects.json") == 1


@pytest.mark.integration
@_needs_webview
@pytest.mark.skipif(not DIST_INDEX.is_file(), reason="`npm run build` 산출(dist) 없음")
@pytest.mark.skipif(sys.platform == "linux" and shutil.which("xvfb-run") is None,
                    reason="headless Linux 는 xvfb-run 필요")
def test_smoke_opens_the_window_and_answers(tmp_path, monkeypatch):
    # 창을 여는 GTK·mesa·dconf 는 XDG 캐시·데이터 폴더에 쓴다. 실제 홈 대신 시험 폴더를 준다.
    for name in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        monkeypatch.setenv(name, str(tmp_path / name.lower()))
    # 라이브러리(GTK·WebKit)가 스스로 하는 말은 stderr 로 간다. 그 자리를 늘 채워 두려고 파이썬
    # import 시간 기록(stderr)을 켠다.
    monkeypatch.setenv("PYTHONPROFILEIMPORTTIME", "1")
    registry_file = tmp_path / "projects.json"
    stderr_file = tmp_path / "stderr.txt"
    # xvfb-run 은 명령의 stderr 를 stdout 에 합친다. stderr 를 파일($0)로 돌려 두 흐름을 가른다.
    launcher = (["xvfb-run", "-a", "sh", "-c", 'exec "$@" 2>"$0"', str(stderr_file)]
                if sys.platform == "linux" else [])

    completed = _run_manager("--smoke", "--registry", str(registry_file), launcher=launcher)

    library_output = stderr_file.read_text(encoding="utf-8", errors="replace") if launcher else ""
    assert completed.returncode == 0, completed.stdout + completed.stderr + library_output
    lines = completed.stdout.strip().splitlines()
    # 정상 경로에서 **앱이** 하는 말은 둘이다 — 서버가 뜬 주소 한 줄(브라우저 손님의 진입점)과
    # smoke 결과 한 줄. 그 밖의 문장은 더하지 않는다. 앱은 이 둘을 stdout 에 쓴다.
    assert len(lines) == 2, lines
    assert lines[0].startswith("관리자 주소: http://127.0.0.1:")
    assert lines[1].startswith("smoke ok")
    # --smoke 는 독 아이콘용 파일을 쓰지 않는다(등록은 창 실행만 한다).
    assert not (tmp_path / "xdg_data_home" / "applications").exists()
