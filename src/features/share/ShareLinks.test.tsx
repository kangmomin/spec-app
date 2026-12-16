import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import linkCreated from "../../../contract/http/link_created.json";
import linksCase from "../../../contract/http/links.json";
import { renderWithClient } from "@/test/render";
import { ShareLinks } from "./ShareLinks";
import { ShareError, type CreatedLink, type ServerManifest, type ShareApi, type ShareLink } from "./types";

const links = linksCase as ShareLink[];
const created = linkCreated as CreatedLink;

const manifest: ServerManifest = {
  head: "h",
  config: { docsRoot: "docs" },
  entries: [
    { path: "docs", kind: "dir" },
    { path: "docs/결제", kind: "dir" },
    { path: "docs/결제/환불.md", kind: "doc", docId: "PAY-1" },
  ],
};

const expiredLink: ShareLink = {
  id: "3",
  target: { type: "doc", path: "결제/환불.md" },
  createdAt: "2026-11-01T03:00:00Z",
  expiresAt: "2026-11-08T03:00:00Z",
  expired: true,
};

const EMAIL_MESSAGES = ["이메일 형식이 올바르지 않습니다", "관리자·소유자의 권한은 소유자만 바꿀 수 있습니다"];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function renderLinks(overrides: Partial<ShareApi> = {}, list: ShareLink[] = links) {
  const api = {
    listMembers: vi.fn(async () => []),
    invite: vi.fn(async () => []),
    remove: vi.fn(async () => []),
    listTargets: vi.fn(async () => manifest),
    listLinks: vi.fn(async () => list),
    createLink: vi.fn(async () => created),
    revokeLink: vi.fn(async () => list),
    listKeys: vi.fn(async () => []),
    createKey: vi.fn(async () => {
      throw new ShareError("UNAVAILABLE", "not used");
    }),
    revokeKey: vi.fn(async () => []),
    ...overrides,
  };
  const onMyAccessChanged = vi.fn();
  const user = userEvent.setup();
  renderWithClient(<ShareLinks api={api} queryScope="p1" onMyAccessChanged={onMyAccessChanged} />);
  return { api, user, onMyAccessChanged };
}

const region = () => screen.getByRole("region", { name: "공유 링크" });
// Why: 만든 URL 칸(group)에도 복사 결과 status가 있다. 절의 status는 그 밖의 것이다.
function statusRegion(): HTMLElement {
  const found = within(region())
    .getAllByRole("status")
    .find((el) => !el.closest("[role='group']"));
  if (!found) throw new Error("절의 status를 찾지 못했습니다");
  return found;
}
const alertRegion = () => within(region()).getByRole("alert");
const targetSelect = () => screen.getByRole("combobox", { name: "링크 대상" });
const expirySelect = () => screen.getByRole("combobox", { name: "만료" });
const createButton = () => screen.getByRole("button", { name: "링크 만들기" });
const urlField = () => screen.queryByRole("textbox", { name: "링크 주소" });

function rowOf(text: string): HTMLElement {
  const row = within(screen.getByRole("table")).getByText(text).closest<HTMLElement>("tr");
  if (!row) throw new Error(`행을 찾지 못했습니다: ${text}`);
  return row;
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

async function ready() {
  await screen.findByRole("table");
  await waitFor(() => expect(targetSelect()).toHaveTextContent("폴더: 결제"));
}

describe("ShareLinks 만들기", () => {
  it("대상에는 폴더·문서만 있고 프로젝트 전체가 없다", async () => {
    const { user } = renderLinks();
    await ready();

    expect(await optionsOf(user, targetSelect())).toEqual(["폴더: 결제", "문서: 결제/환불"]);
  });

  it("만료는 7일이 기본이고 7일·30일·만료 없음을 고른다", async () => {
    const { user } = renderLinks();
    await ready();

    expect(expirySelect()).toHaveTextContent("7일");
    expect(await optionsOf(user, expirySelect())).toEqual(["7일", "30일", "만료 없음"]);
  });

  it("만들면 createLink(target, expires)를 부르고 URL을 1번 보이고 그 칸으로 포커스한다", async () => {
    const { api, user } = renderLinks();
    await ready();

    await choose(user, targetSelect(), "문서: 결제/환불");
    await choose(user, expirySelect(), "만료 없음");
    await user.click(createButton());

    await waitFor(() => expect(api.createLink).toHaveBeenCalledWith({ type: "doc", path: "결제/환불.md" }, "never"));
    const field = await screen.findByRole("textbox", { name: "링크 주소" });
    expect(field).toHaveValue(created.url);
    await waitFor(() => expect(field).toHaveFocus());
    expect(statusRegion()).toHaveTextContent("링크를 만들었습니다. 지금만 복사할 수 있습니다");
  });

  it("만든 링크를 목록 끝에 더하고 기본 만료 7d로 보낸다", async () => {
    const { api, user } = renderLinks({}, [links[1]]);
    await ready();

    await user.click(createButton());

    await waitFor(() => expect(api.createLink).toHaveBeenCalledWith({ type: "folder", path: "결제" }, "7d"));
    await waitFor(() => expect(within(screen.getByRole("table")).getAllByRole("row")).toHaveLength(3));
    const rows = within(screen.getByRole("table")).getAllByRole("row");
    expect(rows[2]).toHaveTextContent("폴더: 결제");
  });

  it("복사를 누르면 URL을 클립보드에 쓰고, 실패하면 실패 문구를 보인다", async () => {
    const { user } = renderLinks();
    await ready();
    await user.click(createButton());
    const group = (await screen.findByRole("group", { name: "링크 주소" })) as HTMLElement;

    await user.click(within(group).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(created.url);
    expect(within(group).getByRole("status")).toHaveTextContent("복사했습니다");

    vi.spyOn(navigator.clipboard, "writeText").mockRejectedValueOnce(new Error("denied"));
    await user.click(within(group).getByRole("button", { name: "복사" }));
    await waitFor(() => expect(within(group).getByRole("status")).toHaveTextContent("복사하지 못했습니다"));
  });

  it("다음 링크를 만들기 시작하면 앞 URL이 사라진다", async () => {
    const second = deferred<CreatedLink>();
    const createLink = vi.fn().mockResolvedValueOnce(created).mockReturnValueOnce(second.promise);
    const { user } = renderLinks({ createLink });
    await ready();

    await user.click(createButton());
    await screen.findByRole("textbox", { name: "링크 주소" });
    await user.click(createButton());

    await waitFor(() => expect(urlField()).not.toBeInTheDocument());
    expect(statusRegion()).toHaveTextContent("링크를 만드는 중입니다");
    await act(async () => {
      second.resolve({ ...created, link: { ...created.link, id: "9" }, url: "https://spec.example.com/s/second" });
    });
    expect(await screen.findByRole("textbox", { name: "링크 주소" })).toHaveValue("https://spec.example.com/s/second");
  });

  it("만드는 중에는 버튼이 aria-disabled이고 다시 눌러도 보내지 않는다", async () => {
    const pending = deferred<CreatedLink>();
    const { api, user } = renderLinks({ createLink: vi.fn(() => pending.promise) });
    await ready();

    await user.click(createButton());
    await waitFor(() => expect(createButton()).toHaveAttribute("aria-disabled", "true"));
    await user.click(createButton());
    expect(api.createLink).toHaveBeenCalledTimes(1);
    await act(async () => pending.resolve(created));
  });

  it("고를 수 있는 폴더·문서가 없으면 알리고 만들지 않는다", async () => {
    const empty: ServerManifest = { head: "h", config: { docsRoot: "docs" }, entries: [{ path: "docs", kind: "dir" }] };
    const { api, user } = renderLinks({ listTargets: vi.fn(async () => empty) });
    await screen.findByRole("table");

    expect(await screen.findByText("링크를 만들 수 있는 폴더·문서가 없습니다")).toBeInTheDocument();
    expect(createButton()).toHaveAttribute("aria-disabled", "true");
    await user.click(createButton());
    expect(api.createLink).not.toHaveBeenCalled();
  });
});

describe("ShareLinks 목록", () => {
  it("대상·읽기·만료(날짜, 만료 없음, 만료됨)를 보인다", async () => {
    renderLinks({}, [...links, expiredLink]);
    await ready();

    const folder = rowOf("폴더: 결제");
    expect(folder).toHaveTextContent("읽기");
    expect(folder).toHaveTextContent("2026-12-23");
    expect(rowOf("문서: 회원/로그인")).toHaveTextContent("만료 없음");
    expect(rowOf("문서: 결제/환불")).toHaveTextContent("만료됨");
  });

  it("목록이 비었으면 만든 링크가 없다고 알린다", async () => {
    renderLinks({}, []);

    expect(await screen.findByText("만든 링크가 없습니다")).toBeInTheDocument();
  });

  it("읽는 중이면 status로 알리고, 읽지 못하면 alert와 다시 시도를 보이고 성공하면 제목으로 포커스한다", async () => {
    let fail = true;
    const read = deferred<ShareLink[]>();
    const listLinks = vi.fn(() => {
      if (fail) return read.promise;
      return Promise.resolve(links);
    });
    const { user } = renderLinks({ listLinks });

    await waitFor(() => expect(statusRegion()).toHaveTextContent("링크 목록을 읽는 중입니다"));
    await act(async () => read.reject(new ShareError("SERVER_UNREACHABLE", "x")));
    await waitFor(() => expect(alertRegion()).toHaveTextContent("링크 목록을 읽지 못했습니다. 서버에 연결할 수 없습니다"));

    fail = false;
    const retry = within(region()).getByRole("button", { name: "다시 시도" });
    expect(retry).toHaveAccessibleDescription(expect.stringContaining("링크 목록을 읽지 못했습니다"));
    await user.click(retry);

    await waitFor(() => expect(screen.getByRole("heading", { name: "공유 링크" })).toHaveFocus());
    expect(rowOf("폴더: 결제")).toBeInTheDocument();
  });
});

describe("ShareLinks 취소", () => {
  it("취소하면 revokeLink(id) 결과로 목록을 바꾸고 다음 취소 버튼으로, 없으면 링크 만들기로 포커스한다", async () => {
    let rows = [...links];
    const revokeLink = vi.fn(async (id: string) => {
      rows = rows.filter((l) => l.id !== id);
      return rows;
    });
    const { user } = renderLinks({ revokeLink });
    await ready();

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));
    expect(revokeLink).toHaveBeenCalledWith("1");
    await waitFor(() => expect(within(rowOf("문서: 회원/로그인")).getByRole("button", { name: "취소" })).toHaveFocus());
    expect(statusRegion()).toHaveTextContent("폴더: 결제 링크를 취소했습니다");

    await user.click(within(rowOf("문서: 회원/로그인")).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(createButton()).toHaveFocus());
    expect(await screen.findByText("만든 링크가 없습니다")).toBeInTheDocument();
  });

  it("취소 버튼은 행의 대상을 설명으로 갖는다", async () => {
    renderLinks();
    await ready();

    expect(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" })).toHaveAccessibleDescription("폴더: 결제");
  });

  it("방금 만든 링크를 취소하면 URL이 사라진다", async () => {
    const { user } = renderLinks({ revokeLink: vi.fn(async () => [links[1]]) }, [links[1]]);
    await ready();
    await user.click(createButton());
    await screen.findByRole("textbox", { name: "링크 주소" });

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(urlField()).not.toBeInTheDocument());
  });

  it("다른 링크를 취소하면 방금 만든 URL은 남는다", async () => {
    const { user } = renderLinks({ revokeLink: vi.fn(async () => [created.link]) }, [links[1]]);
    await ready();
    await user.click(createButton());
    await screen.findByRole("textbox", { name: "링크 주소" });

    await user.click(within(rowOf("문서: 회원/로그인")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(statusRegion()).toHaveTextContent("링크를 취소했습니다"));
    expect(urlField()).toHaveValue(created.url);
  });
});

describe("ShareLinks 오류 문구", () => {
  it.each([
    ["QUOTA", "링크가 너무 많습니다. 쓰지 않는 링크를 취소하십시오"],
    ["INVALID_INPUT", "링크를 만들 수 없는 대상입니다"],
    ["NOT_FOUND", "대상을 찾을 수 없습니다. 목록을 다시 읽었습니다"],
    ["FORBIDDEN", "링크는 소유자만 관리할 수 있습니다"],
    ["RATE_LIMITED", "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오"],
    ["SERVER_UNREACHABLE", "서버에 연결할 수 없습니다"],
  ])("만들기 %s → %s (이메일 문구 없음)", async (code, message) => {
    const { user } = renderLinks({
      createLink: vi.fn(async () => {
        throw new ShareError(code, "server text");
      }),
    });
    await ready();

    await user.click(createButton());

    await waitFor(() => expect(alertRegion()).toHaveTextContent(message));
    for (const text of EMAIL_MESSAGES) expect(alertRegion()).not.toHaveTextContent(text);
    expect(urlField()).not.toBeInTheDocument();
  });

  it("만들기 NOT_FOUND이면 대상 목록을 다시 읽는다", async () => {
    const { api, user } = renderLinks({
      createLink: vi.fn(async () => {
        throw new ShareError("NOT_FOUND", "x");
      }),
    });
    await ready();
    expect(api.listTargets).toHaveBeenCalledTimes(1);

    await user.click(createButton());

    await waitFor(() => expect(api.listTargets).toHaveBeenCalledTimes(2));
  });

  it("취소 NOT_FOUND이면 이미 취소된 링크라고 알리고 목록을 다시 읽는다", async () => {
    const { api, user } = renderLinks({
      revokeLink: vi.fn(async () => {
        throw new ShareError("NOT_FOUND", "x");
      }),
    });
    await ready();
    expect(api.listLinks).toHaveBeenCalledTimes(1);

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("이미 취소된 링크입니다. 목록을 다시 읽었습니다"));
    await waitFor(() => expect(api.listLinks).toHaveBeenCalledTimes(2));
  });

  it("FORBIDDEN이면 내 권한이 바뀌었을 수 있다고 알린다", async () => {
    const { onMyAccessChanged, user } = renderLinks({
      revokeLink: vi.fn(async () => {
        throw new ShareError("FORBIDDEN", "x");
      }),
    });
    await ready();

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(alertRegion()).toHaveTextContent("링크는 소유자만 관리할 수 있습니다"));
    expect(onMyAccessChanged).toHaveBeenCalledTimes(1);
  });

  it("상태·오류 영역은 처음부터 그려 둔다", async () => {
    renderLinks();
    await ready();

    expect(alertRegion()).toBeEmptyDOMElement();
    expect(statusRegion()).toBeInTheDocument();
  });
});

describe("ShareLinks 취소 NOT_FOUND 뒤", () => {
  it("다시 읽은 목록에서 다음 취소 버튼으로 포커스한다", async () => {
    const listLinks = vi.fn().mockResolvedValueOnce(links).mockResolvedValue([links[1]]);
    const { user } = renderLinks({
      listLinks,
      revokeLink: vi.fn(async () => {
        throw new ShareError("NOT_FOUND", "x");
      }),
    });
    await ready();

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(within(rowOf("문서: 회원/로그인")).getByRole("button", { name: "취소" })).toHaveFocus());
    expect(within(screen.getByRole("table")).queryByText("폴더: 결제")).not.toBeInTheDocument();
  });

  it("방금 만든 링크면 URL이 사라지고, 다음 행이 없으면 링크 만들기로 포커스한다", async () => {
    const listLinks = vi.fn().mockResolvedValueOnce([links[1]]).mockResolvedValue([links[1]]);
    const { user } = renderLinks({
      listLinks,
      revokeLink: vi.fn(async () => {
        throw new ShareError("NOT_FOUND", "x");
      }),
    });
    await ready();
    await user.click(createButton());
    await screen.findByRole("textbox", { name: "링크 주소" });

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(urlField()).not.toBeInTheDocument());
    await waitFor(() => expect(createButton()).toHaveFocus());
  });
});

describe("ShareLinks 늦은 다시 읽기", () => {
  it("오류 뒤 다시 읽기가 끝나기 전에 취소가 성공하면, 늦게 끝난 옛 목록이 결과를 덮지 않는다", async () => {
    const stale = deferred<ShareLink[]>();
    const listLinks = vi.fn().mockResolvedValueOnce(links).mockReturnValueOnce(stale.promise);
    const revokeLink = vi
      .fn()
      .mockRejectedValueOnce(new ShareError("NOT_FOUND", "x"))
      .mockResolvedValueOnce([links[0]]);
    const { user } = renderLinks({ listLinks, revokeLink });
    await ready();

    await user.click(within(rowOf("폴더: 결제")).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(listLinks).toHaveBeenCalledTimes(2));
    await user.click(within(rowOf("문서: 회원/로그인")).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(within(screen.getByRole("table")).queryByText("문서: 회원/로그인")).not.toBeInTheDocument());

    await act(async () => stale.resolve(links));

    expect(within(screen.getByRole("table")).queryByText("문서: 회원/로그인")).not.toBeInTheDocument();
    expect(rowOf("폴더: 결제")).toBeInTheDocument();
  });
});

