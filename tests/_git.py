"""실 git 픽스처 공용 함수(사용자 전역 설정과의 분리, git 이 훅을 부르는 모양)."""
from __future__ import annotations

import os
from collections.abc import Mapping
from pathlib import Path


def commit_env(base: Mapping[str, str] | None = None) -> dict[str, str]:
    """commit 작성자/커미터 identity를 결정적으로 고정한 환경을 반환한다."""
    env = dict(os.environ if base is None else base)
    env.update({
        "GIT_AUTHOR_NAME": "t",
        "GIT_AUTHOR_EMAIL": "t@x.invalid",
        "GIT_COMMITTER_NAME": "t",
        "GIT_COMMITTER_EMAIL": "t@x.invalid",
    })
    return env


def git_hook_path(hook: Path) -> str:
    """git 이 훅을 부를 때 넘기는 경로 문자열 `<core.hooksPath 값>/<훅 이름>`.

    git 은 훅 폴더 값 뒤에 `/` 와 훅 이름을 붙인다. Windows 에서는 훅 폴더 값이 역슬래시 경로라
    마지막 구분자만 `/` 다. 엔진 훅은 `$0` 의 마지막 `/` 앞을 자기 폴더로 보므로, 훅을 직접 부르는
    시험도 이 모양으로 부른다.
    """
    return f"{hook.parent}/{hook.name}"
