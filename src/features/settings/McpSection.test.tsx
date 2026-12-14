import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { McpStatus } from "@/lib/ipc";
import { appError, callsOf, mockCommands, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { McpSection } from "./McpSection";

const WARNING =
  "이 PC의 다른 프로그램이 이 주소로 문서를 읽고, 바꾸고, 삭제하고, 변경을 기록할 수 있습니다. 연결 키는 없습니다.";
const RANGE_MESSAGE = "포트는 1024~65535 사이의 숫자입니다";

function status(patch: Partial<McpStatus> = {}): McpStatus {
  const port = patch.port ?? 47600;
  return { enabled: false, running: false, port, url: `http://127.0.0.1:${port}/mcp`, error: null, ...patch };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

async function renderSection(initial: McpStatus, setEnabled?: IpcHandler) {
  const ipc = mockCommands({
    get_mcp_status: () => initial,
    set_mcp_enabled: setEnabled ?? (() => initial),
  });
  const user = userEvent.setup();
  renderWithClient(<McpSection />);
  const toggle = await screen.findByRole("checkbox", { name: "AI 연결 사용" });
  return { ...ipc, user, toggle };
}

describe("McpSection", () => {
  it("꺼져 있으면 스위치가 꺼짐이고 상태 문구 꺼짐을 표시한다", async () => {
    const { toggle } = await renderSection(status());

    expect(toggle).not.toBeChecked();
    expect(screen.getByText("꺼짐")).toHaveAttribute("role", "status");
  });

  it("스위치를 켜면 set_mcp_enabled(enabled true, 저장된 포트)를 호출하고 실행 중 주소를 표시한다", async () => {
    const { user, toggle, calls } = await renderSection(status(), ({ enabled }) =>
      status({ enabled: enabled as boolean, running: enabled as boolean }),
    );

    await user.click(toggle);

    expect(await screen.findByText("실행 중: http://127.0.0.1:47600/mcp")).toHaveAttribute("role", "status");
    expect(callsOf(calls, "set_mcp_enabled").map((c) => c.args)).toEqual([{ enabled: true, port: null }]);
    expect(toggle).toBeChecked();
  });

  it("호출 중에는 스위치를 비활성으로 두고 다시 눌러도 호출하지 않는다", async () => {
    const gate = deferred<McpStatus>();
    const { user, toggle, calls } = await renderSection(status(), () => gate.promise);

    await user.click(toggle);
    await waitFor(() => expect(toggle).toHaveAttribute("aria-disabled", "true"));
    await user.click(toggle);
    expect(callsOf(calls, "set_mcp_enabled")).toHaveLength(1);

    gate.resolve(status({ enabled: true, running: true }));
    await waitFor(() => expect(toggle).not.toHaveAttribute("aria-disabled"));
    expect(toggle).toBeChecked();
  });

  it("포트를 쓸 수 없으면 오류 문구를 표시하고, 새 포트를 적용하면 그 포트로 다시 시도한다", async () => {
    const failed = status({ enabled: true, error: "포트 47600을 사용할 수 없습니다" });
    const { user, calls } = await renderSection(failed, ({ enabled, port }) =>
      status({ enabled: enabled as boolean, running: true, port: port as number }),
    );

    expect(screen.getByText("포트 47600을 사용할 수 없습니다")).toHaveAttribute("role", "status");
    const portInput = screen.getByRole("textbox", { name: "포트" });
    expect(portInput).toHaveValue("47600");

    await user.clear(portInput);
    await user.type(portInput, "47601");
    await user.click(screen.getByRole("button", { name: "적용" }));

    expect(await screen.findByText("실행 중: http://127.0.0.1:47601/mcp")).toBeInTheDocument();
    expect(callsOf(calls, "set_mcp_enabled").map((c) => c.args)).toEqual([{ enabled: true, port: 47601 }]);
    expect(screen.queryByText("포트 47600을 사용할 수 없습니다")).not.toBeInTheDocument();
  });

  it("새 포트를 저장했지만 서버를 시작하지 못하면 적용했습니다를 표시하지 않고 오류 문구를 표시한다", async () => {
    const { user } = await renderSection(status({ enabled: true, running: true }), ({ enabled, port }) =>
      status({ enabled: enabled as boolean, port: port as number, error: `포트 ${port as number}을 사용할 수 없습니다` }),
    );
    const portInput = screen.getByRole("textbox", { name: "포트" });

    await user.clear(portInput);
    await user.type(portInput, "47601");
    await user.click(screen.getByRole("button", { name: "적용" }));

    expect(await screen.findByText("포트 47601을 사용할 수 없습니다")).toHaveAttribute("role", "status");
    expect(screen.queryByText("적용했습니다")).not.toBeInTheDocument();
  });

  it("끄기가 실패하면 오류를 표시하고 서버 상태를 다시 읽는다", async () => {
    let current = status({ enabled: true, running: true });
    const { calls } = mockCommands({
      get_mcp_status: () => current,
      set_mcp_enabled: () => {
        // Why: Rust는 설정 저장에 실패해도 서버를 먼저 멈춘다.
        current = status({ enabled: true, running: false });
        throw appError("IO", "설정을 저장하지 못했습니다");
      },
    });
    const user = userEvent.setup();
    renderWithClient(<McpSection />);
    await screen.findByText("실행 중: http://127.0.0.1:47600/mcp");

    await user.click(screen.getByRole("checkbox", { name: "AI 연결 사용" }));

    expect(await screen.findByText("켜져 있지만 실행 중이 아닙니다")).toHaveAttribute("role", "status");
    expect(screen.getByRole("alert")).toHaveTextContent("설정을 저장하지 못했습니다");
    expect(callsOf(calls, "get_mcp_status")).toHaveLength(2);
  });

  it("범위 밖이거나 숫자가 아닌 포트는 호출하지 않고 입력란에 오류를 연결한다", async () => {
    const { user, calls } = await renderSection(status());
    const portInput = screen.getByRole("textbox", { name: "포트" });

    for (const value of ["80", "65536", "abc"]) {
      await user.clear(portInput);
      await user.type(portInput, value);
      await user.click(screen.getByRole("button", { name: "적용" }));

      expect(portInput).toHaveAttribute("aria-invalid", "true");
      expect(portInput).toHaveAccessibleDescription(RANGE_MESSAGE);
    }
    expect(callsOf(calls, "set_mcp_enabled")).toHaveLength(0);

    await user.type(portInput, "1");
    expect(portInput).not.toHaveAttribute("aria-invalid");
  });

  it("복사 버튼은 Claude Code 등록 명령과 설정 JSON을 클립보드에 쓰고 복사했습니다를 알린다", async () => {
    const { user } = await renderSection(status({ enabled: true, running: true }));

    const command = screen.getByRole("group", { name: "Claude Code 등록 명령" });
    await user.click(within(command).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(
      "claude mcp add --transport http spec-app http://127.0.0.1:47600/mcp",
    );
    expect(within(command).getByRole("status")).toHaveTextContent("복사했습니다");

    const json = screen.getByRole("group", { name: "설정 JSON" });
    await user.click(within(json).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(
      '{"mcpServers":{"spec-app":{"type":"http","url":"http://127.0.0.1:47600/mcp"}}}',
    );
    expect(within(json).getByRole("status")).toHaveTextContent("복사했습니다");
  });

  it("경고 문구는 꺼져 있을 때와 실행 중일 때 모두 표시하고 스위치의 설명으로 연결한다", async () => {
    const { user, toggle } = await renderSection(status(), () => status({ enabled: true, running: true }));
    expect(screen.getByText(WARNING)).toBeInTheDocument();
    expect(toggle).toHaveAccessibleDescription(WARNING);

    await user.click(toggle);
    await screen.findByText("실행 중: http://127.0.0.1:47600/mcp");
    expect(screen.getByText(WARNING)).toBeInTheDocument();
  });
});
