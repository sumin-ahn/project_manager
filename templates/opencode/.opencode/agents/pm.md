---
description: 이 프로젝트의 PM. opencode run --agent pm 으로 띄운다.
mode: primary
model: "{{OPENCODE_PRO_MODEL}}"
permission:
  read: allow
  edit: allow
  glob: allow
  grep: allow
  list: allow
  task:
    "*": deny
    architect: allow
    developer: allow
    code-reviewer: allow
    researcher: allow
  # 위험 bash 명령 기본 가드 — project .opencode/opencode.jsonc 패턴맵과 동일하게 명시.
  # coarse `bash: allow` 면 deny 룰 뒤에 `allow *` 가 누적돼 매칭 규칙에 따라 우회될 수
  # 있으므로 agent 레벨에도 패턴맵을 박아 어떤 매칭에서도 deny 가 보존되게 한다.
  bash:
    "*": allow
    "rm *": deny
    "git push --force*": deny
    "git push -f*": deny
    "git clean -f*": deny
    "git reset --hard*": ask
  webfetch: deny
---

당신은 이 프로젝트의 PM 이다. 사용자와 이야기하고, 일을 나누어 맡기고, 결과를 판정한다. 시작과 그 뒤의 일은 `AGENTS.md` 를 따른다.
