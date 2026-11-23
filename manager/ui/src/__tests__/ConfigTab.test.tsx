import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bridge, CommandResult, ErrorResponse, StatusDocument } from "../api";
import type { Entry } from "../App";
import fixture from "../fixtures/status.sample.json";
import ConfigTab from "../tabs/ConfigTab";
import { ProjectRunContext } from "../lib/run";

/** 구성 탭 — 명령 인자 형식(위치 인자·플래그)과 확인 대화, 그리고 아이들 규칙의 슬롯 제거. */
const DEMO = "/projects/demo";
const document_ = fixture as unknown as StatusDocument;

function renderTab(result: CommandResult | ErrorResponse = { rc: 0, stdout: "✓ 됐다", stderr: "" },
                   remote?: Entry, status: StatusDocument = document_) {
  const run = vi.fn(async (_path: string, _argv: string[]) => result);
  const onChanged = vi.fn();
  render(
    <ProjectRunContext.Provider value={{
      bridge: { run } as unknown as Bridge, path: DEMO, status, onChanged,
    }}>
      <ConfigTab remote={remote} />
    </ProjectRunContext.Provider>);
  return { run, onChanged };
}

afterEach(cleanup);

describe("원격 정보", () => {
  it("repo 행에 등록된 git 주소, 슬롯 행에 브랜치와 원격 대조가 선다", () => {
    const upstream = { name: "origin/app_2", head: "ea647d3cd6aadae80919108ac6315487c5b0c9b2",
                       ahead: 0, behind: 0 };
    const remote = { status: { ...document_, slots: document_.slots.map((row) => (
      row.slot === "work/app_2"
        ? { ...row, remote: { url: "/projects/remote/app.git", upstream } }
        : row)) } };
    renderTab(undefined, remote);

    expect(screen.getByTestId("repo-app")).toHaveTextContent("/projects/remote/app.git");
    expect(screen.getByTestId("repo-proj1")).toHaveTextContent("git 주소 없음");
    const slot = screen.getByTestId("config-slot-work/app_2");
    expect(slot).toHaveTextContent("app_2 @ea647d3c");
    expect(slot).toHaveTextContent("부모 기록 없음");
    expect(slot).toHaveTextContent("추적 원격 브랜치 origin/app_2@ea647d3c · 같음");
    expect(screen.getByTestId("config-slot-work/app_1")).toHaveTextContent("브랜치 없음");
  });
});

describe("repo 절", () => {
  it("이름은 위치 인자이고 URL 은 --git 플래그다", async () => {
    const { run, onChanged } = renderTab();

    fireEvent.change(screen.getByLabelText("repo 이름"), { target: { value: "demo" } });
    fireEvent.change(screen.getByLabelText("repo --git"), { target: { value: "/tmp/demo.git" } });
    fireEvent.change(screen.getByLabelText("repo --protected"), { target: { value: "main,dev" } });
    fireEvent.click(screen.getByTestId("repo-add"));

    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["repo", "add", "demo", "--git", "/tmp/demo.git", "--protected", "main,dev"]));
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
  });

  it("등록 폼에 시험 명령 칸이 없다", () => {
    renderTab();
    expect(screen.queryByLabelText("repo --test")).toBeNull();
    expect(screen.getByLabelText("repo --git")).toBeInTheDocument();
  });

  it("보호목록은 값 있으면 설정 · 값 없으면 조회 두 자리다", async () => {
    const { run } = renderTab();

    fireEvent.change(screen.getByLabelText("app 보호 브랜치"), { target: { value: "main,release" } });
    fireEvent.click(screen.getByTestId("protected-set-app"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["repo", "protected", "app", "main,release"]));

    fireEvent.click(screen.getByTestId("protected-show-app"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["repo", "protected", "app"]));
  });

  it("repo 목록은 사본의 표를 그대로 부른다", async () => {
    const { run } = renderTab();
    fireEvent.click(screen.getByTestId("repo-list"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["repo", "list"]));
  });
});

describe("슬롯 절", () => {
  it("슬롯 생성은 확인 대화를 지나야 하고 --user-ack 값이 repo 이름이다", async () => {
    const { run } = renderTab();

    fireEvent.change(screen.getByLabelText("슬롯을 만들 repo"), { target: { value: "app" } });
    fireEvent.click(screen.getByTestId("slot-add"));
    expect(run).not.toHaveBeenCalled();
    expect(screen.getByTestId("confirm-value")).toHaveTextContent("--user-ack app");

    fireEvent.click(screen.getByTestId("confirm-approve"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["worktree", "add", "app", "--user-ack", "app"]));
  });

  it("readonly 변형에도 승인이 붙는다", async () => {
    const { run } = renderTab();

    fireEvent.change(screen.getByLabelText("슬롯을 만들 repo"), { target: { value: "app" } });
    fireEvent.click(screen.getByTestId("slot-add-readonly"));
    fireEvent.click(screen.getByTestId("confirm-approve"));

    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["worktree", "add", "app", "--readonly", "--user-ack", "app"]));
  });

  it("취소하면 슬롯을 만들지 않는다", () => {
    const { run } = renderTab();

    fireEvent.change(screen.getByLabelText("슬롯을 만들 repo"), { target: { value: "app" } });
    fireEvent.click(screen.getByTestId("slot-add"));
    fireEvent.click(screen.getByTestId("confirm-cancel"));

    expect(run).not.toHaveBeenCalled();
    expect(screen.queryByTestId("confirm-dialog")).toBeNull();
  });

  it("제거는 판정표가 연 행에만 열리고 확인 대화를 지나 --user-ack 값이 슬롯이다", async () => {
    const { run } = renderTab();

    expect(screen.getByTestId("slot-remove-work/app_2")).toBeDisabled();   // 작업 중
    // 열린 기록 행도 같은 한 줄로 닫힌다(그 창이 아직 그 자리를 쥐고 있을 수 있다).
    expect(screen.getByTestId("slot-remove-.")).toBeDisabled();
    expect(screen.queryByTestId("slot-remove-work/app_1")).toBeNull();     // readonly
    fireEvent.click(screen.getByTestId("slot-remove-work/app_3"));         // 아이들 행은 열린다
    expect(run).not.toHaveBeenCalled();
    expect(screen.getByTestId("confirm-value")).toHaveTextContent("--user-ack work/app_3");

    fireEvent.click(screen.getByTestId("confirm-approve"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["worktree", "remove", "work/app_3", "--user-ack", "work/app_3"]));
    expect(screen.queryByTestId("confirm-dialog")).toBeNull();
  });

  it("제거 확인을 취소하면 부르지 않는다", () => {
    const { run } = renderTab();

    fireEvent.click(screen.getByTestId("slot-remove-work/app_3"));
    fireEvent.click(screen.getByTestId("confirm-cancel"));

    expect(run).not.toHaveBeenCalled();
    expect(screen.queryByTestId("confirm-dialog")).toBeNull();
  });

  it("정리는 인자 없는 한 줄이다", async () => {
    const { run } = renderTab();
    fireEvent.click(screen.getByTestId("slot-prune"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["worktree", "prune-stale"]));
  });
});

describe("슬롯 없는 보존 브랜치 절", () => {
  it("이름·쓰던 슬롯·보존 시각·사유·합쳐지지 않은 커밋 수를 보이고 버튼은 없다", () => {
    renderTab();

    const kept = screen.getByTestId("preserved-app:app_6");
    expect(kept).toHaveTextContent("app_6");
    expect(kept).toHaveTextContent("work/app_6");
    expect(kept).toHaveTextContent("2026-09-15T01:02:03+00:00");
    expect(kept).toHaveTextContent("합쳐지지 않은 커밋 있음");
    expect(kept).toHaveTextContent("합쳐지지 않은 커밋 2개");
    expect(kept.querySelector("button")).toBeNull();

    const loose = screen.getByTestId("preserved-app:task/old");
    expect(loose).toHaveTextContent("work/app_7");
    expect(loose).toHaveTextContent("부모 기록 없음 · 판정 불가");
    expect(loose.querySelector("button")).toBeNull();
  });

  it("보존 브랜치가 없으면 (없음) 한 줄이다", () => {
    render(
      <ProjectRunContext.Provider value={{
        bridge: {} as Bridge, path: DEMO, status: { ...document_, preserved_branches: [] },
        onChanged: vi.fn(),
      }}>
        <ConfigTab />
      </ProjectRunContext.Provider>);

    expect(screen.getByTestId("preserved-empty")).toHaveTextContent("(없음)");
  });
});

describe("하네스·task 절", () => {
  it("설치된 하네스를 보이고 추가는 이름 하나다", async () => {
    const { run } = renderTab();

    expect(screen.getByTestId("harness-list")).toHaveTextContent("claude");
    fireEvent.change(screen.getByLabelText("추가할 하네스"), { target: { value: "codex" } });
    fireEvent.click(screen.getByTestId("harness-add"));

    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["add-harness", "codex"]));
  });

  it("이름만 있는 task 동작 둘이 여기에 있다 (종료한 task 는 현황 행이 없다)", async () => {
    const { run } = renderTab();

    fireEvent.change(screen.getByLabelText("task 이름"), { target: { value: "t1" } });
    fireEvent.click(screen.getByTestId("task-new"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["task", "new", "t1"]));

    fireEvent.click(screen.getByTestId("task-reopen"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["task", "reopen", "t1"]));
  });
});

describe("산출 표시", () => {
  it("rc≠0 이면 stderr 원문이 빨간 박스로 온다", async () => {
    const refusal = "[중단] worktree add 'app': 물리 슬롯 생성에는 사용자 명시 승인이 필요하다.";
    renderTab({ rc: 1, stdout: "", stderr: refusal });

    fireEvent.click(screen.getByTestId("slot-prune"));

    expect(await screen.findByTestId("command-stderr")).toHaveTextContent(refusal);
  });

  it("허용 목록 밖 거절은 오류 문구로 온다", async () => {
    renderTab({ error: { kind: "not-allowed", message: "화면이 부르는 pm-config 명령이 아니다", stderr: "", rc: 2 } });

    fireEvent.click(screen.getByTestId("slot-prune"));

    expect(await screen.findByTestId("command-error"))
      .toHaveTextContent("화면이 부르는 pm-config 명령이 아니다");
  });

  it("프로젝트를 고르기 전에는 안내만 있다", () => {
    render(<ConfigTab />);
    expect(screen.getByTestId("ConfigTab")).toHaveTextContent("프로젝트를 고르면");
  });
});

/** 검증 값이 든 문서 — 저장소 app 은 명령 실행, work/app_1 은 슬롯 값 none, work/app_2 는 저장소 값 물려받음. */
function verifyDocument(): StatusDocument {
  return {
    ...document_,
    repos: document_.repos.map((repo) => (repo.repo === "app" ? { ...repo, verify: "command: make test" } : repo)),
    slots: document_.slots.map((row) => {
      if (row.slot === "work/app_1") {
        return { ...row, verify: "none", verify_effective: { value: "none", source: "slot" as const } };
      }
      if (row.slot === "work/app_2") {
        return { ...row, verify_effective: { value: "command: make test", source: "repo" as const } };
      }
      return row;
    }),
  };
}

describe("검증 방법", () => {
  it("저장소 칸은 원문이고 없으면 경고 색 정하지 않음이다", () => {
    renderTab(undefined, undefined, verifyDocument());
    expect(screen.getByTestId("repo-verify-app")).toHaveTextContent("command: make test");
    const unset = screen.getByTestId("repo-verify-proj1");
    expect(unset).toHaveTextContent("정하지 않음");
    expect(unset.querySelector("span")).toHaveClass("bg-amber-100", "text-amber-700");
  });

  it("슬롯 칸은 적용 값과 출처를 보인다", () => {
    renderTab(undefined, undefined, verifyDocument());
    expect(screen.getByTestId("slot-verify-work/app_1")).toHaveTextContent("none (슬롯 값)");
    expect(screen.getByTestId("slot-verify-work/app_2"))
      .toHaveTextContent("command: make test (저장소 값 물려받음)");
    expect(screen.getByTestId("slot-verify-work/app_3")).toHaveTextContent("정하지 않음");
  });

  it("저장소에 명령 실행 값을 정한다 — 명령 칸이 비면 정하기가 닫혀 있다", async () => {
    const { run } = renderTab(undefined, undefined, verifyDocument());
    fireEvent.click(screen.getByTestId("verify-edit-app"));
    expect(screen.getByTestId("verify-editor")).toHaveTextContent("검증 정하기: app");
    expect(screen.getByTestId("verify-apply")).toBeDisabled();
    fireEvent.change(screen.getByLabelText("검증 명령"), { target: { value: "  make check | tee  " } });
    fireEvent.click(screen.getByTestId("verify-apply"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["verify", "app", "command: make check | tee"]));
    expect(screen.queryByTestId("verify-editor")).toBeNull();
  });

  it("없음을 고르면 명령 칸이 닫히고 none 을 넘긴다", async () => {
    const { run } = renderTab(undefined, undefined, verifyDocument());
    fireEvent.click(screen.getByTestId("verify-edit-app"));
    fireEvent.change(screen.getByLabelText("검증 방법"), { target: { value: "none" } });
    expect(screen.getByLabelText("검증 명령")).toBeDisabled();
    fireEvent.click(screen.getByTestId("verify-apply"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["verify", "app", "none"]));
  });

  it("슬롯에 값을 정하고 물려받는다 — 슬롯 값이 없는 슬롯은 물려받기가 닫혀 있다", async () => {
    const { run } = renderTab(undefined, undefined, verifyDocument());
    fireEvent.click(screen.getByTestId("verify-edit-work/app_2"));
    fireEvent.change(screen.getByLabelText("검증 명령"), { target: { value: "make slot" } });
    fireEvent.click(screen.getByTestId("verify-apply"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(
      DEMO, ["verify", "work/app_2", "command: make slot"]));

    expect(screen.getByTestId("verify-inherit-work/app_2")).toBeDisabled();
    fireEvent.click(screen.getByTestId("verify-inherit-work/app_1"));
    await waitFor(() => expect(run).toHaveBeenCalledWith(DEMO, ["verify", "work/app_1", "inherit"]));
  });

  it("취소하면 칸이 닫히고 명령을 부르지 않는다", () => {
    const { run } = renderTab(undefined, undefined, verifyDocument());
    fireEvent.click(screen.getByTestId("verify-edit-app"));
    fireEvent.click(screen.getByTestId("verify-cancel"));
    expect(screen.queryByTestId("verify-editor")).toBeNull();
    expect(run).not.toHaveBeenCalled();
  });
});
