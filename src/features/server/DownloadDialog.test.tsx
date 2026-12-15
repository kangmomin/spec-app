import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import projectsList from "../../../contract/http/projects_list.json";
import type { AccountStatus, Author, ProjectInfo, ServerProject } from "@/lib/ipc";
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

// CT-11 받기 대화 상자(시작 화면). 주 화면의 기능 폴더는 가짜로 바꾼다.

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
const SIGN_IN = "서버에 로그인하십시오";
const EMPTY = "프로젝트를 올리거나 초대를 기다리십시오";
const DOWNLOADING = "받는 중입니다";
const PARTIAL = "일부 문서";
// [Assumption] Plan에 문구가 없는 항목. 목록 항목은 radio, 받기 버튼은 "받기", 역할 글자는 소유자·관리자·편집자·열람자.
const SUBMIT = "받기";
const OWNER_LABEL = "소유자";

const projects = projectsList as ServerProject[];
const author: Author = { name: "김기획", email: "planner@example.com" };
const signedIn: AccountStatus = accountStatus({ signedIn: true, email: "user@example.com", name: "Example User" });
const received: ProjectInfo = { path: "D:\\받은 프로젝트", name: "수강 정책", prefix: "SP", docsRoot: "docs" };

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function renderStart(status: AccountStatus, overrides: Record<string, IpcHandler> = {}) {
  let current: ProjectInfo | null = null;
  const ipc = mockCommands({
    get_project: () => current,
    get_recent_projects: () => [],
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => author,
    ...accountHandlers(status),
    ...serverHandlers(null),
    list_server_projects: () => projects,
    download_project: ({ path }) => {
      current = { ...received, path: path as string };
      return current;
    },
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  return { ...ipc, user };
}

async function openDialog(user: UserEvent) {
  await user.click(await screen.findByRole("button", { name: DOWNLOAD }));
  return screen.findByRole("dialog", { name: DOWNLOAD });
}

async function chooseAndSubmit(user: UserEvent, dialog: HTMLElement, path: string) {
  await user.click(await within(dialog).findByRole("radio", { name: /수강 정책/ }));
  const field = within(dialog).getByRole("textbox", { name: "폴더 경로" });
  await user.clear(field);
  await user.type(field, path);
  await user.click(within(dialog).getByRole("button", { name: SUBMIT }));
}

describe("받기 대화 상자 (CT-11)", () => {
  it("CT-11 로그인하지 않았으면 '서버에 로그인하십시오'와 Google로 로그인을 보이고 누르면 login을 부른다", async () => {
    const { user, calls } = renderStart(accountStatus());

    const dialog = await openDialog(user);

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent(SIGN_IN));
    await user.click(within(dialog).getByRole("button", { name: "Google로 로그인" }));
    await waitFor(() => expect(callsOf(calls, "login")).toHaveLength(1));
    expect(callsOf(calls, "list_server_projects")).toHaveLength(0);
  });

  it("CT-11 목록이 비면 '프로젝트를 올리거나 초대를 기다리십시오'를 표시한다", async () => {
    const { user } = renderStart(signedIn, { list_server_projects: () => [] });

    const dialog = await openDialog(user);

    expect(await within(dialog).findByText(EMPTY)).toBeInTheDocument();
  });

  it("CT-11 목록을 읽지 못하면 alert와 다시 시도를 보이고 다시 시도하면 다시 읽는다", async () => {
    let fail = true;
    const { user, calls } = renderStart(signedIn, {
      list_server_projects: () => {
        if (fail) throw appError("SERVER_UNREACHABLE", "서버에 연결할 수 없습니다");
        return projects;
      },
    });

    const dialog = await openDialog(user);
    expect(await within(dialog).findByRole("alert")).toBeInTheDocument();
    fail = false;
    await user.click(within(dialog).getByRole("button", { name: "다시 시도" }));

    expect(await within(dialog).findByRole("radio", { name: /수강 정책/ })).toBeInTheDocument();
    expect(callsOf(calls, "list_server_projects").length).toBeGreaterThanOrEqual(2);
  });

  it("CT-11 목록에 이름과 역할을 보이고 role이 null이면 '일부 문서'로 보인다", async () => {
    const { user } = renderStart(signedIn);

    const dialog = await openDialog(user);

    const full = await within(dialog).findByRole("radio", { name: /수강 정책/ });
    expect(full).toHaveAccessibleName(expect.stringContaining(OWNER_LABEL));
    expect(within(dialog).getByRole("radio", { name: /결제 문서/ })).toHaveAccessibleName(
      expect.stringContaining(PARTIAL),
    );
  });

  it("CT-11 빈 폴더가 아니면(PATH_NOT_EMPTY) 폴더 입력란이 aria-invalid이다", async () => {
    const { user } = renderStart(signedIn, {
      download_project: () => {
        throw appError("PATH_NOT_EMPTY", "빈 폴더를 선택하십시오");
      },
    });

    const dialog = await openDialog(user);
    await chooseAndSubmit(user, dialog, "D:\\차 있는 폴더");

    const field = within(dialog).getByRole("textbox", { name: "폴더 경로" });
    await waitFor(() => expect(field).toHaveAttribute("aria-invalid", "true"));
    expect(field).toHaveAccessibleDescription(expect.stringContaining("빈 폴더를 선택하십시오"));
  });

  it("CT-11 받는 중에는 '받는 중입니다'(Esc·닫기 막음, 버튼 aria-disabled), 성공하면 받은 프로젝트를 열고 main에 포커스한다", async () => {
    const download = deferred<ProjectInfo>();
    const { user, calls } = renderStart(signedIn, { download_project: () => download.promise });

    const dialog = await openDialog(user);
    await chooseAndSubmit(user, dialog, received.path);

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent(DOWNLOADING));
    for (const button of within(dialog).getAllByRole("button")) {
      expect(button).toHaveAttribute("aria-disabled", "true");
    }
    await user.keyboard("{Escape}");
    expect(screen.getByRole("dialog", { name: DOWNLOAD })).toBeInTheDocument();
    expect(callsOf(calls, "download_project")).toEqual([
      { cmd: "download_project", args: { projectId: projects[0].id, path: received.path } },
    ]);

    await act(async () => {
      download.resolve(received);
    });

    expect(await screen.findByText("가짜 문서 트리")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("main")).toHaveFocus());
  });
});
