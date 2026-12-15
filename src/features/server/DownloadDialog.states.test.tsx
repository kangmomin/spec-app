import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { emit } from "@tauri-apps/api/event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import projectsList from "../../../contract/http/projects_list.json";
import { ACCOUNT_CHANGED_EVENT, type AccountStatus, type Author, type ServerProject } from "@/lib/ipc";
import {
  accountHandlers,
  accountStatus,
  appError,
  callsOf,
  mockCommands,
  serverHandlers,
  type IpcHandler,
} from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// CT-11 받기 대화 상자의 상태 1개 계산, 로그인, 포커스 이동, 권한 변경 뒤 선택 무효화.

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    onCloseRequested: async () => () => {},
    destroy: async () => {},
  }),
}));
vi.mock("@/features/tree/DocTree", () => ({ DocTree: () => <p>가짜 문서 트리</p> }));
vi.mock("@/features/editor/DocEditor", () => ({ DocEditor: () => null }));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const DOWNLOAD = "서버에서 받기";
const projects = projectsList as ServerProject[];
const author: Author = { name: "김기획", email: "planner@example.com" };
const signedIn: AccountStatus = accountStatus({ signedIn: true, email: "user@example.com", name: "Example User" });

function renderStart(status: AccountStatus, overrides: Record<string, IpcHandler> = {}, events = false) {
  const ipc = mockCommands(
    {
      get_project: () => null,
      get_recent_projects: () => [],
      get_author: () => author,
      ...accountHandlers(status),
      ...serverHandlers(null),
      list_server_projects: () => projects,
      download_project: () => {
        throw appError("IO", "받지 못했습니다");
      },
      ...overrides,
    },
    { events },
  );
  const user = userEvent.setup();
  renderWithClient(<App />);
  return { ...ipc, user };
}

async function openDialog(user: UserEvent) {
  await user.click(await screen.findByRole("button", { name: DOWNLOAD }));
  return screen.findByRole("dialog", { name: DOWNLOAD });
}

describe("받기 대화 상자 상태 (CT-11)", () => {
  it("CT-11 계정 재조회가 실패해도 캐시된 계정으로 목록을 보이고 닫기 버튼은 1개이다", async () => {
    let fail = false;
    const { user } = renderStart(signedIn, {
      get_account_status: () => {
        if (fail) throw appError("IO", "읽지 못했습니다");
        return signedIn;
      },
    });
    let dialog = await openDialog(user);
    await within(dialog).findByRole("radio", { name: /수강 정책/ });
    await user.click(within(dialog).getByRole("button", { name: "닫기" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: DOWNLOAD })).not.toBeInTheDocument());

    fail = true;
    dialog = await openDialog(user);

    expect(await within(dialog).findByRole("radio", { name: /수강 정책/ })).toBeInTheDocument();
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(within(dialog).getAllByRole("button", { name: "닫기" })).toHaveLength(1);
    expect(within(dialog).getAllByRole("button", { name: "받기" })).toHaveLength(1);
    expect(within(dialog).getAllByRole("status")).toHaveLength(1);
  });

  it("CT-11 목록을 다 읽으면 status에 프로젝트 개수를 알린다", async () => {
    const { user } = renderStart(signedIn);

    const dialog = await openDialog(user);

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent(`프로젝트 ${projects.length}개`));
  });

  it("CT-11 로그인을 취소하면(LOGIN_CANCELLED) 오류로 보이지 않는다", async () => {
    const { user, calls } = renderStart(accountStatus(), {
      login: () => {
        throw appError("LOGIN_CANCELLED", "로그인을 취소했습니다");
      },
    });
    const dialog = await openDialog(user);

    await user.click(await within(dialog).findByRole("button", { name: "Google로 로그인" }));

    await waitFor(() => expect(callsOf(calls, "login")).toHaveLength(1));
    expect(within(dialog).queryByRole("alert")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("status")).toHaveTextContent("서버에 로그인하십시오");
  });

  it("CT-11 다른 곳에서 로그인 중이면(loginPending) 진행 중을 알리고 로그인 버튼은 aria-disabled이다", async () => {
    const { user } = renderStart(accountStatus({ loginPending: true }));

    const dialog = await openDialog(user);

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent("브라우저에서 로그인하는 중입니다"));
    expect(within(dialog).getByRole("button", { name: "Google로 로그인" })).toHaveAttribute("aria-disabled", "true");
  });

  it("CT-11 로그인에 성공하면 목록을 읽은 뒤 첫 프로젝트에 포커스한다", async () => {
    const { user } = renderStart(accountStatus(), { login: () => signedIn });
    const dialog = await openDialog(user);

    await user.click(await within(dialog).findByRole("button", { name: "Google로 로그인" }));

    const first = await within(dialog).findByRole("radio", { name: /수강 정책/ });
    await waitFor(() => expect(first).toHaveFocus());
  });

  it("CT-11 다시 시도가 성공하면 첫 프로젝트에 포커스한다", async () => {
    let fail = true;
    const { user } = renderStart(signedIn, {
      list_server_projects: () => {
        if (fail) throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
        return projects;
      },
    });
    const dialog = await openDialog(user);
    await within(dialog).findByRole("alert");
    fail = false;

    await user.click(within(dialog).getByRole("button", { name: "다시 시도" }));

    const first = await within(dialog).findByRole("radio", { name: /수강 정책/ });
    await waitFor(() => expect(first).toHaveFocus());
  });

  it("CT-11 고르지 않고 받으면 오류를 fieldset에 연결하고 첫 프로젝트에 포커스한다", async () => {
    const { user, calls } = renderStart(signedIn);
    const dialog = await openDialog(user);
    const first = await within(dialog).findByRole("radio", { name: /수강 정책/ });

    await user.click(within(dialog).getByRole("button", { name: "받기" }));

    const group = within(dialog).getByRole("group", { name: "프로젝트" });
    expect(group).toHaveAccessibleDescription("받을 프로젝트를 고르십시오");
    expect(first).toHaveFocus();
    expect(callsOf(calls, "download_project")).toHaveLength(0);
  });

  it("CT-11 FORBIDDEN 뒤 목록에서 사라진 프로젝트는 고르지 않은 것으로 본다", async () => {
    let list = projects;
    const { user, calls } = renderStart(signedIn, {
      list_server_projects: () => list,
      download_project: () => {
        list = projects.slice(1);
        throw appError("FORBIDDEN", "권한이 바뀌었습니다. 목록을 다시 여십시오");
      },
    });
    const dialog = await openDialog(user);
    await user.click(await within(dialog).findByRole("radio", { name: /수강 정책/ }));
    await user.type(within(dialog).getByRole("textbox", { name: "폴더 경로" }), "D:\\받기");
    await user.click(within(dialog).getByRole("button", { name: "받기" }));
    await waitFor(() => expect(within(dialog).queryByRole("radio", { name: /수강 정책/ })).not.toBeInTheDocument());

    await user.click(within(dialog).getByRole("button", { name: "받기" }));

    expect(callsOf(calls, "download_project")).toHaveLength(1);
    expect(within(dialog).getByRole("group", { name: "프로젝트" })).toHaveAccessibleDescription("받을 프로젝트를 고르십시오");
  });

  it("CT-11 account-changed로 로그아웃되면 열린 대화 상자가 로그인 단계를 보인다", async () => {
    let status = signedIn;
    const { user } = renderStart(signedIn, { get_account_status: () => status }, true);
    const dialog = await openDialog(user);
    await within(dialog).findByRole("radio", { name: /수강 정책/ });

    status = accountStatus();
    await act(async () => {
      await emit(ACCOUNT_CHANGED_EVENT);
    });

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent("서버에 로그인하십시오"));
    expect(within(dialog).getByRole("button", { name: "Google로 로그인" })).toBeInTheDocument();
  });
});
