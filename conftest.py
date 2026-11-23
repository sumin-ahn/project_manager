"""루트 conftest — pytest 임시 루트를 프로젝트 안으로 선언한다.

`.project_manager/.local/tmp` 는 per-clone 스크래치(`.project_manager/.gitignore` 의
`.local/`)라 임시물이 저장소를 더럽히지 않는다. 프로젝트 밖(`/tmp` 등)을 쓰지 않으므로
위치가 판정에 영향을 주지 않는다는 이 저장소의 계약이 회귀에서도 성립한다.

선언은 **모듈 로드 시점** 이다 — 컨트롤러와 xdist 워커가 각자 이 파일을 import 하므로 env
상속에 기대지 않고, `Path(__file__).parent` 라 조상 훑기도 없다.

임시 폴더 환경값(`tempfile.gettempdir()`)이 이미 어떤 PM 홈의 `.project_manager/.local/tmp` 아래면
그 경로를 임시 루트로 쓴다. 위임 읽기 역할은 작업 트리를 쓰지 못하고 쓰기 자리를 그 환경값으로만
받는다 — 저장소 임시 루트로 가면 쓰기가 거부된다. 그 밖(`/tmp` 등)이면 저장소 임시 루트다.

`pytest_configure` 에서 `config.option.basetemp` 를 재설정하지 않는다. 그 훅은 워커
프로세스에서도 돌고 `TempPathFactory.getbasetemp` 는 주어진 basetemp 를 `rm_rf` 한 뒤 다시
만들기 때문에, 워커들이 xdist 가 준 개별 경로 대신 공유 루트를 서로 지운다(실측
`FileNotFoundError` 1517건). `PYTEST_DEBUG_TEMPROOT` 는 basetemp 가 아니라 temproot 만
정해 그 경로를 타지 않는다.
"""
from __future__ import annotations

import os
import tempfile
from pathlib import Path

_PROJECT_TEMP_PARTS = (".project_manager", ".local", "tmp")
PYTEST_TEMP_ROOT = Path(__file__).resolve().parent.joinpath(*_PROJECT_TEMP_PARTS)


def _is_under_project_temp(path: Path) -> bool:
    """경로 안에 `.project_manager/.local/tmp` 가 연속한 부분으로 있는가."""
    parts = path.parts
    width = len(_PROJECT_TEMP_PARTS)
    return any(
        parts[index:index + width] == _PROJECT_TEMP_PARTS
        for index in range(len(parts) - width + 1)
    )


_ENVIRONMENT_TEMP = Path(tempfile.gettempdir()).resolve()
TEMP_ROOT = _ENVIRONMENT_TEMP if _is_under_project_temp(_ENVIRONMENT_TEMP) else PYTEST_TEMP_ROOT

# pytest 는 temproot 아래 `pytest-of-<user>` 를 `parents=False` 로 만든다 — temproot 자체는
# 선언한 쪽이 세운다.
TEMP_ROOT.mkdir(parents=True, exist_ok=True)
os.environ["PYTEST_DEBUG_TEMPROOT"] = str(TEMP_ROOT)
