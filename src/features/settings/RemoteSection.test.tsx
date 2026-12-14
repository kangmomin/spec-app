import type { QueryClient } from "@tanstack/react-query";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { AccessKeyInfo, RemoteScope, RemoteStatus } from "@/lib/ipc";
import { appError, callsOf, mockCommands, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { RemoteSection } from "./RemoteSection";

// 테스트용 가짜 값이다. 실제 key가 아니다.
const CONNECTION = "specapp1.ZmFrZS1jb25uZWN0aW9uLXN0cmluZy1mb3ItdGVzdHMtb25seQ";
const NAME_MESSAGE = "이름은 1~40자로 쓰세요. 줄바꿈·탭은 쓸 수 없습니다";
const LIMIT_MESSAGE = "access key는 10개까지 만들 수 있습니다. 쓰지 않는 key를 삭제하세요";
const START_FAILED = "원격 연결을 시작할 수 없습니다. 네트워크 연결을 확인하세요";
const COMMAND = `claude mcp add spec-app-remote --env SPEC_APP_CONNECT=${CONNECTION} -- <spec-app-connect.exe의 경로>`;

function status(patch: Partial<RemoteStatus> = {}): RemoteStatus {
  return { enabled: false, running: false, endpointId: null, error: null, keys: [], connections: 0, ...patch };
}

function key(patch: Partial<AccessKeyInfo> = {}): AccessKeyInfo {
  return { id: "k1", name: "노트북", scope: "read", createdAt: "2026-12-14T03:04:05Z", lastUsedAt: null, ...patch };
}

function localTime(iso: string): string {
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(new Date(iso));
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

type State = { current: RemoteStatus };

// Why: Rust RemoteState처럼 명령 결과를 상태에 반영한다. 테스트마다 바꿀 명령만 덮어쓴다.
async function renderSection(initial: RemoteStatus, overrides: (state: State) => Record<string, IpcHandler> = () => ({})) {
  const state: State = { current: initial };
  const ipc = mockCommands({
    get_remote_status: () => state.current,
    set_remote_enabled: ({ enabled }) =>
      (state.current = { ...state.current, enabled: enabled as boolean, running: enabled as boolean }),
    create_access_key: ({ name, scope }) => {
      const created = key({ id: `k${state.current.keys.length + 1}`, name: name as string, scope: scope as RemoteScope });
      state.current = { ...state.current, keys: [...state.current.keys, created] };
      return { key: created, connectionString: CONNECTION };
    },
    delete_access_key: ({ id }) => {
      state.current = { ...state.current, keys: state.current.keys.filter((k) => k.id !== id) };
      return state.current;
    },
    ...overrides(state),
  });
  const user = userEvent.setup();
  const rendered = renderWithClient(<RemoteSection />);
  const toggle = await screen.findByRole("checkbox", { name: "원격 연결 사용" });
  return { ...ipc, ...rendered, state, user, toggle };
}

async function openCreateDialog(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "access key 만들기" }));
  return screen.findByRole("dialog", { name: "access key 만들기" });
}

function serializedCaches(queryClient: QueryClient): string {
  return JSON.stringify({
    queries: queryClient.getQueryCache().getAll().map((q) => ({ key: q.queryKey, state: q.state })),
    mutations: queryClient.getMutationCache().getAll().map((m) => m.state),
  });
}

describe("RemoteSection", () => {
  it("꺼져 있으면 스위치가 꺼짐이고 상태 문구 꺼짐과 빈 목록 문구를 표시한다", async () => {
    const { toggle } = await renderSection(status());

    expect(toggle).not.toBeChecked();
    expect(screen.getByText("꺼짐")).toHaveAttribute("role", "status");
    expect(screen.getByText("만든 access key가 없습니다")).toBeInTheDocument();
  });

  it("스위치를 켜면 set_remote_enabled(true)를 호출하고 켜짐과 연결 수를 표시한다", async () => {
    const { user, toggle, calls } = await renderSection(status(), () => ({
      set_remote_enabled: ({ enabled }) => status({ enabled: enabled as boolean, running: true, connections: 2 }),
    }));

    await user.click(toggle);

    expect(await screen.findByText("켜짐 · 연결 2개")).toHaveAttribute("role", "status");
    expect(callsOf(calls, "set_remote_enabled").map((c) => c.args)).toEqual([{ enabled: true }]);
    expect(toggle).toBeChecked();
  });

  it("켰지만 시작하지 못하면 실행 중이 아니라는 상태와 오류 문구를 표시한다", async () => {
    const { user, toggle } = await renderSection(status(), () => ({
      set_remote_enabled: () => status({ enabled: true, running: false, error: START_FAILED }),
    }));

    await user.click(toggle);

    expect(await screen.findByText("켜져 있지만 실행 중이 아닙니다")).toHaveAttribute("role", "status");
    expect(screen.getByRole("alert")).toHaveTextContent(START_FAILED);
    expect(toggle).toBeChecked();
  });

  it("호출 중에는 스위치를 다시 눌러도 호출하지 않는다", async () => {
    const gate = deferred<RemoteStatus>();
    const { user, toggle, calls } = await renderSection(status(), () => ({ set_remote_enabled: () => gate.promise }));

    await user.click(toggle);
    await waitFor(() => expect(toggle).toHaveAttribute("aria-disabled", "true"));
    await user.click(toggle);
    expect(callsOf(calls, "set_remote_enabled")).toHaveLength(1);

    gate.resolve(status({ enabled: true, running: true }));
    await waitFor(() => expect(toggle).not.toHaveAttribute("aria-disabled"));
    expect(toggle).toBeChecked();
  });

  it("끄기가 실패하면 오류를 표시하고 상태를 다시 읽는다", async () => {
    const { user, toggle, calls } = await renderSection(status({ enabled: true, running: true }), (state) => ({
      set_remote_enabled: () => {
        // Why: Rust는 설정 저장에 실패해도 먼저 멈춘다.
        state.current = status({ enabled: true, running: false });
        throw appError("IO", "설정을 저장하지 못했습니다");
      },
    }));

    await user.click(toggle);

    expect(await screen.findByText("켜져 있지만 실행 중이 아닙니다")).toHaveAttribute("role", "status");
    expect(screen.getByRole("alert")).toHaveTextContent("설정을 저장하지 못했습니다");
    expect(callsOf(calls, "get_remote_status")).toHaveLength(2);
  });

  it("안내 문구는 꺼져 있을 때와 켜져 있을 때 모두 표시하고 스위치의 설명으로 연결한다", async () => {
    const { user, toggle } = await renderSection(status());
    const notices = [
      /포트 포워딩 없이/,
      /이 PC의 IP 주소와 앱의 공개 키가 iroh 운영사\(n0\)의 공개 서버에 전달됩니다/,
      /문서 내용과 access key는 암호화되어/,
      /연결 문자열을 가진 사람은 그 key의 권한으로 문서를 읽거나 바꿀 수 있습니다/,
      /access key는 프로젝트에 묶이지 않습니다\. 연결한 AI 도구는 앱이 지금 연 프로젝트에 접근합니다/,
      /전에 연결 문자열을 받은 사람 포함\)은 access key 없이도 이 PC의 IP 주소를 알 수 있습니다/,
      /Windows 방화벽이 허용을 물을 수 있습니다/,
    ];
    for (const notice of notices) expect(screen.getByText(notice)).toBeInTheDocument();
    expect(toggle).toHaveAccessibleDescription(/iroh 운영사\(n0\)/);
    expect(toggle).toHaveAccessibleDescription(/Windows 방화벽/);

    await user.click(toggle);
    await screen.findByText("켜짐 · 연결 0개");
    for (const notice of notices) expect(screen.getByText(notice)).toBeInTheDocument();
  });

  it("key 목록에 이름, 권한, 만든 날, 마지막 사용을 지역 시간으로 표시한다", async () => {
    await renderSection(
      status({
        keys: [
          key(),
          key({ id: "k2", name: "회사 PC", scope: "full", createdAt: "2026-12-10T01:00:00Z", lastUsedAt: "2026-12-13T22:30:00Z" }),
        ],
      }),
    );

    const items = within(screen.getByRole("list", { name: "access key" })).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveTextContent("노트북");
    expect(items[0]).toHaveTextContent("읽기만");
    expect(items[0]).toHaveTextContent(localTime("2026-12-14T03:04:05Z"));
    expect(items[0]).toHaveTextContent("사용한 적 없음");
    expect(items[1]).toHaveTextContent("회사 PC");
    expect(items[1]).toHaveTextContent("전체");
    expect(items[1]).toHaveTextContent(localTime("2026-12-10T01:00:00Z"));
    expect(items[1]).toHaveTextContent(localTime("2026-12-13T22:30:00Z"));
    expect(screen.queryByText(/2026-12-14T03:04:05Z/)).not.toBeInTheDocument();
    expect(within(items[1]).getByRole("button", { name: "회사 PC 삭제" })).toBeInTheDocument();
  });

  it("key를 만들면 연결 문자열을 1번만 보여 주고, 닫으면 화면·Query 캐시·console에 남지 않는다", async () => {
    const consoleSpies = (["log", "info", "warn", "error", "debug"] as const).map((m) => vi.spyOn(console, m));
    const { user, calls, queryClient } = await renderSection(status());

    const form = await openCreateDialog(user);
    expect(within(form).getByRole("radio", { name: "읽기만" })).toBeChecked();
    expect(within(form).getByRole("radio", { name: "전체" })).not.toBeChecked();
    await user.type(within(form).getByRole("textbox", { name: "이름" }), "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));

    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    const field = within(shown).getByRole("textbox", { name: "연결 문자열" });
    expect(field).toHaveValue(CONNECTION);
    expect(field).toHaveAttribute("readonly");
    await waitFor(() => expect(field).toHaveFocus());
    expect(within(shown).getByText(/닫으면 다시 볼 수 없습니다/)).toBeInTheDocument();
    expect(within(shown).getByRole("group", { name: "다른 PC의 등록 명령" })).toHaveTextContent(COMMAND);
    expect(within(shown).getByText(/README/)).toBeInTheDocument();
    expect(callsOf(calls, "create_access_key").map((c) => c.args)).toEqual([{ name: "노트북", scope: "read" }]);
    for (const el of document.querySelectorAll("[title], [aria-label], [aria-description]")) {
      expect(el.outerHTML).not.toContain(CONNECTION);
    }

    await user.click(within(shown).getByRole("button", { name: "닫기" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "access key 만들기" })).toHaveFocus();
    // Why: 만든 key는 목록을 다시 읽어서 표시한다.
    expect(await within(screen.getByRole("list", { name: "access key" })).findByText("노트북")).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(CONNECTION);
    const caches = serializedCaches(queryClient);
    expect(caches).toContain("노트북");
    expect(caches).not.toContain(CONNECTION);
    for (const spy of consoleSpies) {
      expect(JSON.stringify(spy.mock.calls)).not.toContain(CONNECTION);
      spy.mockRestore();
    }

    const again = await openCreateDialog(user);
    expect(within(again).getByRole("textbox", { name: "이름" })).toHaveValue("");
    expect(document.body.innerHTML).not.toContain(CONNECTION);
  });

  it("연결 문자열을 보여 주는 중에 절이 사라지면 화면과 Query 캐시에 남지 않는다", async () => {
    const { user, queryClient, unmount } = await renderSection(status());

    const form = await openCreateDialog(user);
    await user.type(within(form).getByRole("textbox", { name: "이름" }), "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));
    await screen.findByRole("dialog", { name: "access key를 만들었습니다" });

    unmount();

    expect(document.body.innerHTML).not.toContain(CONNECTION);
    expect(serializedCaches(queryClient)).not.toContain(CONNECTION);
  });

  it("복사 버튼은 연결 문자열과 등록 명령을 클립보드에 쓰고 복사했습니다를 알린다", async () => {
    const { user } = await renderSection(status());
    const form = await openCreateDialog(user);
    await user.type(within(form).getByRole("textbox", { name: "이름" }), "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));
    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });

    const secret = within(shown).getByRole("group", { name: "연결 문자열" });
    await user.click(within(secret).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(CONNECTION);
    expect(within(secret).getByRole("status")).toHaveTextContent("복사했습니다");

    const command = within(shown).getByRole("group", { name: "다른 PC의 등록 명령" });
    await user.click(within(command).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(COMMAND);
    expect(within(command).getByRole("status")).toHaveTextContent("복사했습니다");
  });

  it("권한에서 전체를 고르면 scope full로 만든다", async () => {
    const { user, calls } = await renderSection(status());

    const form = await openCreateDialog(user);
    await user.type(within(form).getByRole("textbox", { name: "이름" }), "회사 PC");
    await user.click(within(form).getByRole("radio", { name: "전체" }));
    expect(within(form).getByRole("radio", { name: "읽기만" })).not.toBeChecked();
    await user.click(within(form).getByRole("button", { name: "만들기" }));

    await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    expect(callsOf(calls, "create_access_key").map((c) => c.args)).toEqual([{ name: "회사 PC", scope: "full" }]);
  });

  it("이름이 비었거나 40자를 넘으면 호출하지 않고 입력란에 오류를 연결한다", async () => {
    const { user, calls } = await renderSection(status());
    const form = await openCreateDialog(user);
    const name = within(form).getByRole("textbox", { name: "이름" });

    await user.click(within(form).getByRole("button", { name: "만들기" }));
    expect(name).toHaveAttribute("aria-invalid", "true");
    expect(name).toHaveAccessibleDescription(new RegExp(NAME_MESSAGE));

    for (const value of ["   ", "가".repeat(41)]) {
      await user.clear(name);
      await user.type(name, value);
      await user.click(within(form).getByRole("button", { name: "만들기" }));
      expect(name).toHaveAttribute("aria-invalid", "true");
    }
    expect(callsOf(calls, "create_access_key")).toHaveLength(0);

    await user.clear(name);
    await user.type(name, "노트북");
    expect(name).not.toHaveAttribute("aria-invalid");
  });

  it("Rust가 NAME_INVALID를 돌려주면 그 문구를 표시하고 입력 화면에 머문다", async () => {
    const { user } = await renderSection(status(), () => ({
      create_access_key: () => {
        throw appError("NAME_INVALID", LIMIT_MESSAGE);
      },
    }));
    const form = await openCreateDialog(user);

    await user.type(within(form).getByRole("textbox", { name: "이름" }), "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));

    expect(await within(form).findByRole("alert")).toHaveTextContent(LIMIT_MESSAGE);
    expect(screen.getByRole("dialog", { name: "access key 만들기" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "연결 문자열" })).not.toBeInTheDocument();
  });

  it("만드는 중에는 만들기를 다시 눌러도 1번만 호출한다", async () => {
    const gate = deferred<unknown>();
    const { user, calls } = await renderSection(status(), () => ({ create_access_key: () => gate.promise }));
    const form = await openCreateDialog(user);

    await user.type(within(form).getByRole("textbox", { name: "이름" }), "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));
    await user.click(within(form).getByRole("button", { name: "만들기" }));
    expect(callsOf(calls, "create_access_key")).toHaveLength(1);

    gate.resolve({ key: key(), connectionString: CONNECTION });
    expect(await screen.findByRole("dialog", { name: "access key를 만들었습니다" })).toBeInTheDocument();
  });

  it("삭제는 확인 대화 상자에서 삭제를 눌러야 호출하고, 취소하면 호출하지 않는다", async () => {
    const { user, calls } = await renderSection(status({ keys: [key(), key({ id: "k2", name: "회사 PC" })] }));
    const remove = screen.getByRole("button", { name: "노트북 삭제" });

    await user.click(remove);
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    expect(confirm).toHaveTextContent("노트북");
    expect(confirm).toHaveTextContent("이미 시작한 작업 1개는 끝까지 실행될 수 있습니다");
    await user.click(within(confirm).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(callsOf(calls, "delete_access_key")).toHaveLength(0);
    expect(remove).toHaveFocus();

    await user.click(remove);
    const again = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    await user.click(within(again).getByRole("button", { name: "삭제" }));

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(callsOf(calls, "delete_access_key").map((c) => c.args)).toEqual([{ id: "k1" }]);
    const items = within(screen.getByRole("list", { name: "access key" })).getAllByRole("listitem");
    expect(items).toHaveLength(1);
    expect(items[0]).toHaveTextContent("회사 PC");
    expect(screen.getByRole("button", { name: "access key 만들기" })).toHaveFocus();
  });

  it("삭제가 실패하면 오류를 표시하고 상태를 다시 읽는다", async () => {
    const { user, calls } = await renderSection(status({ keys: [key()] }), (state) => ({
      delete_access_key: () => {
        // Why: Rust는 저장에 실패해도 메모리에서 먼저 지운다.
        state.current = { ...state.current, keys: [] };
        throw appError("IO", "설정을 저장하지 못했습니다");
      },
    }));

    await user.click(screen.getByRole("button", { name: "노트북 삭제" }));
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    await user.click(within(confirm).getByRole("button", { name: "삭제" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("설정을 저장하지 못했습니다");
    expect(await screen.findByText("만든 access key가 없습니다")).toBeInTheDocument();
    expect(callsOf(calls, "get_remote_status")).toHaveLength(2);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });
});
