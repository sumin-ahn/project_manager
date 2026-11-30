"""창을 열 수 있는지 — 운영체제 웹뷰 의존 확인.

Linux·macOS 의 확인은 **실제로 쓸 백엔드 모듈을 import 해 보는 것** 하나다(pywebview 가 기동
때 하는 것과 같은 import). Windows 는 import 로 갈리지 않는다 — WebView2 백엔드 모듈은 런타임
설치 여부와 무관하게 import 되고, 실제로 없는 것은 시스템에 설치되는 **Evergreen 런타임**이라
EdgeUpdate 가 남기는 레지스트리 키로 본다.

어느 쪽이든 없으면 사람이 그대로 실행할 설치 명령을 찍고 rc 3 으로 멈춘다 — 대체 렌더러로
갈아타는 경로는 두지 않는다. Linux 의 설치 명령은 배포판 계열(`/etc/os-release` 의 `ID`·`ID_LIKE`)
마다 한 줄이고, 묻지 않고 깔리도록 `-y` 가 붙는다(표준 입력이 닫힌 실행에서도 같은 줄이 돈다).

Linux 에서 없는 것이 pywebview 자신이면(`ModuleNotFoundError`, 이름 `webview`) 시스템 패키지 문제가
아니다. 릴리즈 소스 묶음은 pywebview 를 `manager/_vendor/` 에 함께 실으므로 이 경우는 그것이 없는
폴더(git clone 같은 개발 트리)다 — 시스템 패키지 줄 대신 릴리즈 묶음과 개발용 설치 한 줄을 알린다.
PyGObject 가 없으면 그 판정이 먼저다(프로그램 이름을 정하는 `gi` import 가 백엔드 import 보다 앞선다).

Linux 는 백엔드 모듈이 있어도 창을 붙일 화면을 열지 못할 수 있다(변수가 빈 세션 · 살아 있지
않은 X 서버 · 끊긴 소켓 — 이 경우는 라이브러리가 예외 없이 프로세스를 끝내므로 여기서 미리
걸러야 한다). 그 판정은 `Gtk.init_check()` 로 하고 문장도 그 결과까지만 말한다(원인은 관측하지
않는다) — rc 1(화면 산출물 없음과 같은 값 · 설치 문제가 아니다).

Linux 는 백엔드 import 가 GTK 를 처음 초기화하므로 그 바로 앞에서 프로그램 이름을 정한다
(창 이름이 그 값이 된다. 초기화 뒤에 정하면 창 이름 일부가 옛 이름으로 남는다).
"""
from __future__ import annotations

import importlib
import platform

from . import REPO_ROOT, desktop_entry

MISSING_RENDERER_RC = 3
NO_DISPLAY_RC = 1
LINUX_BACKEND_MODULE = "webview.platforms.gtk"
MACOS_BACKEND_MODULE = "webview.platforms.cocoa"
# 배포판 계열마다 설치 명령 한 줄. 계열은 os-release 의 `ID` 와 `ID_LIKE` 낱말로 가른다.
LINUX_INSTALL_COMMANDS = {
    "debian": "sudo apt install -y python3-gi gir1.2-gtk-3.0 gir1.2-webkit2-4.1",
    "fedora": "sudo dnf install -y python3-gobject gtk3 webkit2gtk4.1 gobject-introspection",
}
LINUX_FAMILY_IDS = {"debian": ("debian", "ubuntu"), "fedora": ("fedora",)}
LINUX_KNOWN_FAMILY_HEAD = "아래 한 줄로 설치한 뒤 다시 실행하라:"
LINUX_UNKNOWN_FAMILY_HEAD = (
    "이 배포판의 설치 명령을 모른다. PyGObject, GTK 3, WebKitGTK 4.1 과 그 GObject introspection"
    " 자료를 이 배포판의 패키지로 설치한 뒤 다시 실행하라. 다른 배포판의 예:")
# pywebview 가 없는 개발 트리 — 셋째 줄은 그 폴더에서 그대로 실행할 수 있는 한 줄이다.
PYWEBVIEW_MODULE = "webview"
DEVELOPMENT_SETUP_LINE = (
    "  python3 -m venv --system-site-packages .venv && .venv/bin/python -m pip install"
    " -r manager/requirements.txt && .venv/bin/python -m manager")
MACOS_INSTALL_LINES = (
    "  python3 -m pip install --upgrade pywebview",
    "  (macOS 웹뷰는 내장이다 — 빠진 것은 pyobjc 쪽 바인딩이다)",
)
# WebView2 Evergreen 런타임의 설치 표시 — EdgeUpdate 가 이 제품 GUID 키의 `pv` 에 버전을 쓴다.
# EdgeUpdate 자체가 32비트라 64비트 Windows 의 시스템 설치는 WOW6432Node 쪽에 남고, 사용자
# 단위 설치는 HKCU 에 남는다. 세 자리를 다 보고 나서 한 번 판정한다.
WEBVIEW2_CLIENT_GUID = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
WEBVIEW2_VERSION_VALUE = "pv"
WEBVIEW2_REGISTRY_LOCATIONS = (
    ("HKEY_LOCAL_MACHINE", rf"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
    ("HKEY_LOCAL_MACHINE", rf"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
    ("HKEY_CURRENT_USER", rf"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
)
# 런타임을 지우면 키는 남고 값만 이 버전이 된다(설치 아님).
WEBVIEW2_UNINSTALLED_VERSION = "0.0.0.0"
WINDOWS_INSTALL_LINES = (
    "  다운로드: https://developer.microsoft.com/microsoft-edge/webview2/ (Evergreen 런타임)",
    "  또는:     winget install --id Microsoft.EdgeWebView2Runtime",
)


def _registry_version(hive: str, subkey: str) -> str:
    """레지스트리 한 자리의 WebView2 버전 문자열. 키·값이 없으면 `OSError` 로 올라온다."""
    import winreg  # Windows 에만 있는 표준 모듈이다 (Windows 분기에서만 부른다).

    with winreg.OpenKey(getattr(winreg, hive), subkey) as key:
        value, _ = winreg.QueryValueEx(key, WEBVIEW2_VERSION_VALUE)
    return str(value)


def missing_webview2_message(read_registry_version=None) -> str | None:
    """Windows 분기 — WebView2 런타임이 없으면 안내 문구, 있으면 None.

    `read_registry_version` 은 레지스트리를 읽는 자리를 갈아 끼우는 매개변수다(Windows 아닌
    상자의 회귀가 이 판정을 실제로 돌리는 유일한 길 · `winreg` 는 거기 없다).
    """
    read_registry_version = (
        _registry_version if read_registry_version is None else read_registry_version)
    for hive, subkey in WEBVIEW2_REGISTRY_LOCATIONS:
        try:
            version = read_registry_version(hive, subkey).strip()
        except OSError:
            continue  # 이 자리에 키가 없을 뿐이다 — 부재 판정은 세 자리를 다 본 뒤에 한 번 한다.
        if version and version != WEBVIEW2_UNINSTALLED_VERSION:
            return None
    return "\n".join([
        "[중단] 창을 열 WebView2 런타임이 없다 "
        f"(EdgeUpdate 클라이언트 키 {WEBVIEW2_CLIENT_GUID} 부재). 아래 중 하나로 설치하라:",
        *WINDOWS_INSTALL_LINES,
    ])


def linux_family(os_release: dict[str, str] | None = None) -> str | None:
    """배포판 계열 — `LINUX_INSTALL_COMMANDS` 의 키, 모르는 계열이면 None.

    `os_release` 를 주지 않으면 `platform.freedesktop_os_release()` 를 읽는다. 그 파일이 없으면
    `OSError` 가 그대로 올라온다(이미 창을 못 여는 실패 경로이고, 무엇이 없는지 예외가 말한다).
    """
    if os_release is None:
        os_release = platform.freedesktop_os_release()
    names = [os_release.get("ID", ""), *os_release.get("ID_LIKE", "").split()]
    for family, ids in LINUX_FAMILY_IDS.items():
        if any(name in ids for name in names):
            return family
    return None


def linux_install_lines(os_release: dict[str, str] | None = None) -> tuple[str, ...]:
    """Linux 안내의 (머리 줄 끝 문장, 할 일 줄…) — 아는 계열은 그 한 줄, 모르는 계열은 두 계열의 예."""
    family = linux_family(os_release)
    if family is not None:
        return (LINUX_KNOWN_FAMILY_HEAD, f"  {LINUX_INSTALL_COMMANDS[family]}")
    return (LINUX_UNKNOWN_FAMILY_HEAD,
            *(f"  {command}" for command in LINUX_INSTALL_COMMANDS.values()))


def _missing_pywebview_message(module_name: str, exc: ModuleNotFoundError) -> str:
    """개발 트리 안내 세 줄 — 묶음 이름은 빌드 규칙(`build.asset_filename`) 한 곳에서 읽는다."""
    from .build import asset_filename  # 이 분기에서만 쓴다(빌드 규칙 모듈은 상수와 함수뿐이다).

    archive = asset_filename(system="Linux", machine=platform.machine())
    return "\n".join([
        f"[중단] pywebview 가 없다 ({module_name}: {exc}). 이 폴더({REPO_ROOT})는 pywebview 를"
        " 함께 실은 릴리즈 압축 파일을 푼 폴더가 아니다.",
        f"  쓰려면 릴리즈의 {archive} 를 받아 풀고 그 안의 pm-manager.sh 를 실행하라."
        " 이 폴더에서 개발하려면 아래 한 줄을 실행하라:",
        DEVELOPMENT_SETUP_LINE,
    ])


def _linux_has_display() -> bool:
    """`Gtk.init_check()` — 붙일 화면이 있으면 True (백엔드 모듈 import 뒤에만 부른다)."""
    from gi.repository import Gtk  # LINUX_BACKEND_MODULE import 가 이미 버전을 정해 두었다.

    ok, _ = Gtk.init_check([])
    return ok


def missing_renderer_message(*, system: str | None = None,
                             read_registry_version=None) -> tuple[str | None, int]:
    """웹뷰를 못 쓰거나 창을 붙일 화면이 없으면 (안내 문구, rc), 정상이면 (None, 0)."""
    system = platform.system() if system is None else system
    if system == "Windows":
        message = missing_webview2_message(read_registry_version)
        return (message, MISSING_RENDERER_RC) if message is not None else (None, 0)
    if system == "Linux":
        module_name = LINUX_BACKEND_MODULE
    elif system == "Darwin":
        module_name = MACOS_BACKEND_MODULE
    else:
        return None, 0
    try:
        if system == "Linux":
            desktop_entry.set_program_name()
        importlib.import_module(module_name)
    except (ImportError, ValueError) as exc:
        # ValueError 는 `gi.require_version` 이 없는 typelib 을 만났을 때 나온다.
        if system == "Darwin":
            head, install_lines = "아래 중 하나로 설치하라:", MACOS_INSTALL_LINES
        elif isinstance(exc, ModuleNotFoundError) and exc.name == PYWEBVIEW_MODULE:
            return _missing_pywebview_message(module_name, exc), MISSING_RENDERER_RC
        else:
            head, *install_lines = linux_install_lines()
        message = "\n".join([
            f"[중단] 창을 열 웹뷰가 없다 ({module_name}: {exc}). {head}",
            *install_lines,
        ])
        return message, MISSING_RENDERER_RC
    if system == "Linux" and not _linux_has_display():
        # 판정한 것은 `Gtk.init_check()` 의 결과 하나다 — 원인(변수가 비었다·서버가 죽었다·
        # xauth 부재)은 관측하지 않았으므로 문장에 적지 않는다.
        message = "\n".join([
            "[중단] 창을 붙일 화면을 열지 못했다 (GTK 가 화면 연결에 실패했다).",
            "  X 서버가 있는 세션에서 실행하거나, 확인만 할 때는 `xvfb-run -a` 아래에서 돌려라.",
        ])
        return message, NO_DISPLAY_RC
    return None, 0
