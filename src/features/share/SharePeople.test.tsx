import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { Member, Role } from "@/lib/ipc";
import { renderWithClient } from "@/test/render";
import { SharePeople } from "./SharePeople";
import { ShareError, type ServerManifest, type ShareApi } from "./types";

const PROJECT = { type: "project" as const, path: "" };
const FOLDER = { type: "folder" as const, path: "결제" };
const DOC = { type: "doc" as const, path: "결제/환불.md" };

function member(id: string, email: string, role: Role, patch: Partial<Member> = {}): Member {
  return { id, email, name: null, role, target: PROJECT, pending: false, isMe: false, ...patch };
}

const owner = member("1", "owner@example.com", "owner", { name: "Owner", isMe: true });
const folderEditor = member("2", "lee@example.com", "editor", { target: FOLDER });
const pendingViewer = member("3", "wait@example.com", "viewer", { pending: true, target: DOC });

const manifest: ServerManifest = {
  head: "h",
  config: { docsRoot: "docs" },
  entries: [
    { path: "docs", kind: "dir" },
    { path: "docs/결제", kind: "dir" },
    { path: "docs/결제/환불.md", kind: "doc", docId: "PAY-1" },
  ],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

type Setup = {
  myRole?: "owner" | "admin";
  members?: Member[];
  api?: Partial<ShareApi>;
};

function renderPeople({ myRole = "owner", members = [owner, folderEditor], api: overrides = {} }: Setup = {}) {
  const api = {
    listMembers: vi.fn(async () => members),
    invite: vi.fn(async () => members),
    remove: vi.fn(async () => members),
    listTargets: vi.fn(async () => manifest),
    listLinks: vi.fn(async () => []),
    createLink: vi.fn(async () => {
      throw new ShareError("UNAVAILABLE", "not used");
    }),
    revokeLink: vi.fn(async () => []),
    listKeys: vi.fn(async () => []),
    createKey: vi.fn(async () => {
      throw new ShareError("UNAVAILABLE", "not used");
    }),
    revokeKey: vi.fn(async () => []),
    ...overrides,
  };
  const onMyAccessChanged = vi.fn();
  const user = userEvent.setup();
  renderWithClient(<SharePeople api={api} myRole={myRole} onMyAccessChanged={onMyAccessChanged} queryScope="p1" />);
  return { api, onMyAccessChanged, user };
}

function rowOf(text: string): HTMLElement {
  const row = screen.getByText(text).closest<HTMLElement>("tr");
  if (!row) throw new Error(`행을 찾지 못했습니다: ${text}`);
  return row;
}

function isInactive(el: HTMLElement): boolean {
  return el.hasAttribute("disabled") || el.getAttribute("aria-disabled") === "true" || el.hasAttribute("data-disabled");
}

async function optionsOf(user: UserEvent, combobox: HTMLElement): Promise<string[]> {
  await user.click(combobox);
  const options = await screen.findAllByRole("option");
  const labels = options.map((o) => o.textContent?.trim() ?? "");
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("option")).not.toBeInTheDocument());
  return labels;
}

async function choose(user: UserEvent, combobox: HTMLElement, label: string) {
  await user.click(combobox);
  await user.click(await screen.findByRole("option", { name: label }));
  await waitFor(() => expect(combobox).toHaveTextContent(label));
}

const targetSelect = () => screen.getByRole("combobox", { name: "대상" });
const roleSelect = () => screen.getByRole("combobox", { name: "역할" });
const emailField = () => screen.getByRole("textbox", { name: "이메일" });
const statusRegion = () => within(screen.getByRole("region", { name: "사람" })).getByRole("status");
const alertRegion = () => within(screen.getByRole("region", { name: "사람" })).getByRole("alert");

async function ready() {
  await screen.findByText("lee@example.com");
  await waitFor(() => expect(statusRegion()).not.toHaveTextContent("대상 목록을 읽는 중입니다"));
}

describe("SharePeople 초대 대상 (CT-02)", () => {
  it("CT-02 대상을 고르고 초대하면 invite(email, role, target)을 부른다", async () => {
    const invited = member("9", "new@example.com", "viewer", { pending: true, target: FOLDER });
    const { api, user } = renderPeople({ api: { invite: vi.fn(async () => [owner, folderEditor, invited]) } });
    await ready();

    await choose(user, targetSelect(), "폴더: 결제");
    await choose(user, roleSelect(), "열람자");
    await user.type(emailField(), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(api.invite).toHaveBeenCalledTimes(1));
    expect(api.invite).toHaveBeenCalledWith("new@example.com", "viewer", FOLDER);
    expect(await screen.findByText("new@example.com")).toBeInTheDocument();
    expect(statusRegion()).toHaveTextContent("초대했습니다");
    expect(emailField()).toHaveValue("");
  });

  it("CT-02 대상을 폴더·문서로 바꾸면 허용 밖 역할(관리자)은 편집자로 돌아가고 선택지가 줄어든다", async () => {
    const { user } = renderPeople();
    await ready();

    expect(await optionsOf(user, roleSelect())).toEqual(["관리자", "편집자", "열람자"]);
    await choose(user, roleSelect(), "관리자");
    await choose(user, targetSelect(), "문서: 결제/환불");

    expect(roleSelect()).toHaveTextContent("편집자");
    expect(await optionsOf(user, roleSelect())).toEqual(["편집자", "열람자"]);
  });

  it("CT-02 대상을 읽는 중이면 프로젝트 전체만 보이고 status로 알린다", async () => {
    const targets = deferred<ServerManifest>();
    const { user } = renderPeople({ api: { listTargets: () => targets.promise } });
    await screen.findByText("lee@example.com");

    expect(statusRegion()).toHaveTextContent("대상 목록을 읽는 중입니다");
    expect(await optionsOf(user, targetSelect())).toEqual(["프로젝트 전체"]);

    await act(async () => targets.resolve(manifest));
    await waitFor(() => expect(statusRegion()).not.toHaveTextContent("대상 목록을 읽는 중입니다"));
    expect(await optionsOf(user, targetSelect())).toEqual(["프로젝트 전체", "폴더: 결제", "문서: 결제/환불"]);
  });

  it("CT-02 대상을 읽지 못하면 프로젝트 전체만 보이고 alert와 다시 시도를 보이며 다시 시도하면 다시 읽는다", async () => {
    let fail = true;
    const listTargets = vi.fn(async () => {
      if (fail) throw new ShareError("SERVER_UNREACHABLE", "offline");
      return manifest;
    });
    const { user } = renderPeople({ api: { listTargets } });
    await screen.findByText("lee@example.com");

    await waitFor(() => expect(alertRegion()).toHaveTextContent("폴더·문서 목록을 읽지 못했습니다"));
    expect(await optionsOf(user, targetSelect())).toEqual(["프로젝트 전체"]);

    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(listTargets).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(alertRegion()).not.toHaveTextContent("폴더·문서 목록을 읽지 못했습니다"));
    expect(await optionsOf(user, targetSelect())).toContain("폴더: 결제");
  });

  it("CT-02 초대 대상이 없다는 응답(NOT_FOUND)이면 대상·목록을 다시 읽고 사라진 대상은 프로젝트 전체로 돌린다", async () => {
    let current = manifest;
    const listTargets = vi.fn(async () => current);
    const { api, user } = renderPeople({
      api: {
        listTargets,
        invite: vi.fn(async () => {
          current = { ...manifest, entries: [{ path: "docs", kind: "dir" }] };
          throw new ShareError("NOT_FOUND", "not found");
        }),
      },
    });
    await ready();

    await choose(user, targetSelect(), "폴더: 결제");
    await user.type(emailField(), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("대상을 찾을 수 없습니다. 목록을 다시 읽었습니다"));
    await waitFor(() => expect(listTargets).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(api.listMembers).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(targetSelect()).toHaveTextContent("프로젝트 전체"));
  });
});

describe("SharePeople 목록과 행 (CT-02)", () => {
  it("CT-02 목록을 읽는 중이면 사람 절의 status로 알린다", async () => {
    renderPeople({ api: { listMembers: () => new Promise<Member[]>(() => {}) } });

    await waitFor(() => expect(statusRegion()).toHaveTextContent("사람 목록을 읽는 중입니다"));
  });

  it("CT-02 행마다 사람(나), 역할, 대상, 초대 대기를 보인다", async () => {
    renderPeople({ members: [owner, folderEditor, pendingViewer] });
    await screen.findByText("lee@example.com");

    const me = rowOf("(나)");
    expect(me).toHaveTextContent("Owner");
    expect(me).toHaveTextContent("소유자");
    expect(me).toHaveTextContent("프로젝트 전체");
    expect(rowOf("lee@example.com")).toHaveTextContent("폴더: 결제");
    expect(rowOf("lee@example.com")).not.toHaveTextContent("초대 대기");
    const waiting = rowOf("wait@example.com");
    expect(waiting).toHaveTextContent("문서: 결제/환불");
    expect(within(waiting).getByText("초대 대기")).toBeInTheDocument();
  });

  it("CT-02 folder 행의 역할을 바꾸면 invite(그 행의 email, 역할, 그 행의 target)을 부른다", async () => {
    const changed = [owner, { ...folderEditor, role: "viewer" as const }];
    const { api, user, onMyAccessChanged } = renderPeople({ api: { invite: vi.fn(async () => changed) } });
    await ready();

    const select = within(rowOf("lee@example.com")).getByRole("combobox");
    expect(await optionsOf(user, select)).toEqual(["편집자", "열람자"]);
    await choose(user, select, "열람자");

    await waitFor(() => expect(api.invite).toHaveBeenCalledWith("lee@example.com", "viewer", FOLDER));
    await waitFor(() => expect(statusRegion()).toHaveTextContent("lee@example.com의 역할을 열람자(으)로 바꿨습니다"));
    expect(onMyAccessChanged).not.toHaveBeenCalled();
  });

  it("CT-02 마지막으로 제거할 수 있는 행을 제거하면 이메일 칸으로 포커스를 옮긴다", async () => {
    const { api, user } = renderPeople({ api: { remove: vi.fn(async () => [owner]) } });
    await ready();

    await user.click(within(rowOf("lee@example.com")).getByRole("button", { name: "제거" }));

    expect(api.remove).toHaveBeenCalledWith("2");
    await waitFor(() => expect(screen.queryByText("lee@example.com")).not.toBeInTheDocument());
    await waitFor(() => expect(emailField()).toHaveFocus());
  });

  it("CT-02 admin이 보면 다른 관리자의 folder 행은 역할·제거가 비활성이고 이유를 aria-describedby로 알린다", async () => {
    const me = member("5", "me@example.com", "admin", { isMe: true });
    const otherAdmin = member("6", "boss@example.com", "admin");
    const otherAdminFolder = member("7", "boss@example.com", "viewer", { target: FOLDER });
    renderPeople({ myRole: "admin", members: [owner, me, otherAdmin, otherAdminFolder, folderEditor] });
    await screen.findByText("lee@example.com");

    const row = screen
      .getAllByText("boss@example.com")
      .map((el) => el.closest<HTMLElement>("tr")!)
      .find((r) => r.textContent?.includes("폴더: 결제"))!;
    const select = within(row).getByRole("combobox");
    const remove = within(row).getByRole("button", { name: "제거" });
    expect(isInactive(select)).toBe(true);
    expect(isInactive(remove)).toBe(true);
    expect(select).toHaveAccessibleDescription(expect.stringContaining("관리자는 소유자만 바꿀 수 있습니다"));
    expect(remove).toHaveAccessibleDescription(expect.stringContaining("관리자는 소유자만 바꿀 수 있습니다"));
    expect(isInactive(within(rowOf("lee@example.com")).getByRole("button", { name: "제거" }))).toBe(false);
  });

  it("CT-02 내 행을 바꾸면 onMyAccessChanged를 부른다", async () => {
    const mine = member("8", "me@example.com", "editor", { isMe: true, target: FOLDER });
    const { user, onMyAccessChanged } = renderPeople({
      members: [owner, mine],
      api: { invite: vi.fn(async () => [owner, { ...mine, role: "viewer" as const }]) },
    });
    await screen.findByText("me@example.com");

    await choose(user, within(rowOf("me@example.com")).getByRole("combobox"), "열람자");

    await waitFor(() => expect(onMyAccessChanged).toHaveBeenCalledTimes(1));
  });
});

describe("SharePeople 오류 (CT-02)", () => {
  it("CT-02 초대 INVALID_INPUT이면 이메일 칸이 aria-invalid이고 표 문구로 알린다", async () => {
    const { user } = renderPeople({
      api: {
        invite: vi.fn(async () => {
          throw new ShareError("INVALID_INPUT", "server text");
        }),
      },
    });
    await ready();

    await user.type(emailField(), "nope");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(emailField()).toHaveAttribute("aria-invalid", "true"));
    expect(emailField()).toHaveAccessibleDescription(expect.stringContaining("이메일 형식이 올바르지 않습니다"));
    expect(alertRegion()).not.toHaveTextContent("server text");

    await user.type(emailField(), "x");
    expect(emailField()).not.toHaveAttribute("aria-invalid");
  });

  it("CT-02 초대 FORBIDDEN이면 onMyAccessChanged를 부르고 목록을 다시 읽는다", async () => {
    const { api, user, onMyAccessChanged } = renderPeople({
      api: {
        invite: vi.fn(async () => {
          throw new ShareError("FORBIDDEN", "no");
        }),
      },
    });
    await ready();

    await user.type(emailField(), "boss@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("관리자·소유자의 권한은 소유자만 바꿀 수 있습니다"));
    expect(onMyAccessChanged).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(api.listMembers).toHaveBeenCalledTimes(2));
    expect(emailField()).not.toHaveAttribute("aria-invalid");
  });

  it("CT-02 제거 FORBIDDEN이면 권한 문구를 보이고 onMyAccessChanged·다시 읽기를 한다", async () => {
    const { api, user, onMyAccessChanged } = renderPeople({
      api: {
        remove: vi.fn(async () => {
          throw new ShareError("FORBIDDEN", "no");
        }),
      },
    });
    await ready();

    await user.click(within(rowOf("lee@example.com")).getByRole("button", { name: "제거" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("이 작업을 할 권한이 없습니다"));
    expect(onMyAccessChanged).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(api.listMembers).toHaveBeenCalledTimes(2));
  });

  it("CT-02 행 변경 NOT_FOUND이면 '이미 바뀐 항목' 문구를 보이고 목록을 다시 읽는다", async () => {
    const { api, user, onMyAccessChanged } = renderPeople({
      api: {
        invite: vi.fn(async () => {
          throw new ShareError("NOT_FOUND", "gone");
        }),
      },
    });
    await ready();

    await user.click(within(rowOf("lee@example.com")).getByRole("combobox"));
    await user.click(await screen.findByRole("option", { name: "열람자" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("이미 바뀐 항목입니다. 목록을 다시 읽었습니다"));
    await waitFor(() => expect(api.listMembers).toHaveBeenCalledTimes(2));
    expect(api.listTargets).toHaveBeenCalledTimes(1);
    expect(onMyAccessChanged).not.toHaveBeenCalled();
  });

  it.each([
    ["OWNER_REQUIRED", "소유자는 바꿀 수 없습니다"],
    ["RATE_LIMITED", "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오"],
    ["UNAVAILABLE", "서버에 연결할 수 없습니다"],
    ["NOT_SIGNED_IN", "서버 로그인이 끝났습니다. 다시 로그인하십시오"],
    ["WHATEVER", "작업하지 못했습니다"],
  ])("CT-02 제거 %s → '%s'", async (code, text) => {
    const { user } = renderPeople({
      api: {
        remove: vi.fn(async () => {
          throw new ShareError(code, "server text");
        }),
      },
    });
    await ready();

    await user.click(within(rowOf("lee@example.com")).getByRole("button", { name: "제거" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent(text));
    expect(screen.getByText("lee@example.com")).toBeInTheDocument();
  });
});

describe("SharePeople 경합과 접근성", () => {
  it("오류 뒤 다시 읽기가 늦게 끝나도 뒤이은 변경 결과를 덮지 않는다", async () => {
    const stale = deferred<Member[]>();
    const invited = member("9", "new@example.com", "viewer");
    const listMembers = vi.fn().mockResolvedValueOnce([owner, folderEditor]).mockReturnValueOnce(stale.promise);
    const { api, user } = renderPeople({
      api: {
        listMembers,
        remove: vi.fn(async () => {
          throw new ShareError("FORBIDDEN", "no");
        }),
        invite: vi.fn(async () => [owner, folderEditor, invited]),
      },
    });
    await ready();

    await user.click(within(rowOf("lee@example.com")).getByRole("button", { name: "제거" }));
    await waitFor(() => expect(listMembers).toHaveBeenCalledTimes(2));
    await user.type(emailField(), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));
    await waitFor(() => expect(api.invite).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("new@example.com")).toBeInTheDocument();

    await act(async () => stale.resolve([owner, folderEditor]));
    await waitBriefly();

    expect(screen.getByText("new@example.com")).toBeInTheDocument();
  });

  it("내 역할이 낮아져 고른 역할이 허용 밖이면 편집자로 보낸다", async () => {
    const api = {
      listMembers: vi.fn(async () => [owner, folderEditor]),
      invite: vi.fn(async () => [owner, folderEditor]),
      remove: vi.fn(async () => [owner, folderEditor]),
      listTargets: vi.fn(async () => manifest),
      listLinks: vi.fn(async () => []),
      createLink: vi.fn(async () => {
        throw new ShareError("UNAVAILABLE", "not used");
      }),
      revokeLink: vi.fn(async () => []),
    listKeys: vi.fn(async () => []),
    createKey: vi.fn(async () => {
      throw new ShareError("UNAVAILABLE", "not used");
    }),
    revokeKey: vi.fn(async () => []),
    };
    const user = userEvent.setup();
    const view = (role: "owner" | "admin") => (
      <SharePeople api={api} myRole={role} onMyAccessChanged={() => {}} queryScope="p1" />
    );
    const { rerender } = renderWithClient(view("owner"));
    await ready();
    await choose(user, roleSelect(), "관리자");

    rerender(view("admin"));
    expect(roleSelect()).toHaveTextContent("편집자");
    await user.type(emailField(), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(api.invite).toHaveBeenCalledWith("new@example.com", "editor", PROJECT));
  });

  it("잠긴 행의 역할 선택은 포커스를 받고 이유를 알리며 값을 바꾸지 않는다", async () => {
    const me = member("5", "me@example.com", "admin", { isMe: true });
    const otherAdmin = member("6", "boss@example.com", "admin");
    const { api, user } = renderPeople({ myRole: "admin", members: [owner, me, otherAdmin, folderEditor] });
    await ready();

    const select = within(rowOf("boss@example.com")).getByRole("combobox");
    expect(select).not.toHaveAttribute("disabled");
    expect(select).toHaveAttribute("aria-disabled", "true");
    expect(select).toHaveAccessibleDescription("관리자는 소유자만 바꿀 수 있습니다");
    select.focus();
    expect(select).toHaveFocus();

    await user.click(select);
    const option = screen.queryByRole("option", { name: "편집자" });
    if (option) await user.click(option);
    await waitBriefly();
    expect(api.invite).not.toHaveBeenCalled();
    expect(select).toHaveTextContent("관리자");
  });

  it("작업 중이면 행 역할 선택이 aria-disabled이고 바꾸어도 보내지 않는다", async () => {
    const pending = deferred<Member[]>();
    const invite = vi.fn(() => pending.promise);
    const { user } = renderPeople({ api: { invite } });
    await ready();

    await user.type(emailField(), "new@example.com");
    await user.click(screen.getByRole("button", { name: "초대" }));
    const select = within(rowOf("lee@example.com")).getByRole("combobox");
    await waitFor(() => expect(select).toHaveAttribute("aria-disabled", "true"));

    await user.click(select);
    const option = screen.queryByRole("option", { name: "열람자" });
    if (option) await user.click(option);
    await waitBriefly();
    expect(invite).toHaveBeenCalledTimes(1);

    await act(async () => pending.resolve([owner, folderEditor]));
    await waitFor(() => expect(select).not.toHaveAttribute("aria-disabled"));
  });

  it("소유자 행의 역할 칸에 바꿀 수 없는 이유를 화면 읽기 프로그램용으로 둔다", async () => {
    renderPeople();
    await ready();

    const reason = within(rowOf("(나)")).getByText("소유자는 바꿀 수 없습니다");
    expect(reason).toHaveClass("sr-only");
  });

  it("표 이름은 사람 절 제목이고 사람 칸은 행 머리글이다", async () => {
    renderPeople();
    await ready();

    const table = screen.getByRole("table", { name: "사람" });
    expect(within(table).getByRole("rowheader", { name: /lee@example\.com/ })).toBeInTheDocument();
  });

  it("대상 선택은 도움말을 설명으로 가진다", async () => {
    renderPeople();
    await ready();

    expect(targetSelect()).toHaveAccessibleDescription("초대할 때 권한을 줄 범위입니다.");
  });
});

async function waitBriefly() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
}
