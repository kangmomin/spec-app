import type { QueryClient } from "@tanstack/react-query";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import keyCreated from "../../../contract/http/key_created.json";
import keysCase from "../../../contract/http/keys.json";
import { renderWithClient } from "@/test/render";
import { ShareKeys } from "./ShareKeys";
import { ShareError, type CreatedKey, type ShareApi, type ShareKey } from "./types";

const keys = keysCase as ShareKey[];
const created = keyCreated as CreatedKey;
const COMMAND = `claude mcp add --transport http spec-app ${created.mcpUrl} --header "Authorization: Bearer ${created.secret}"`;
const NAME_MESSAGE = "이름은 1~40자로 쓰십시오. 줄바꿈·탭은 쓸 수 없습니다";

const expiredKey: ShareKey = {
  id: "5",
  name: "옛 key",
  scope: "read",
  createdAt: "2026-11-01T03:00:00Z",
  expiresAt: "2026-11-08T03:00:00Z",
  expired: true,
  lastUsedAt: null,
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

function renderKeys(overrides: Partial<ShareApi> = {}, list: ShareKey[] = keys) {
  const api = {
    listMembers: vi.fn(async () => []),
    invite: vi.fn(async () => []),
    remove: vi.fn(async () => []),
    listTargets: vi.fn(async () => ({ head: "h", config: { docsRoot: "docs" }, entries: [] })),
    listLinks: vi.fn(async () => []),
    createLink: vi.fn(async () => {
      throw new ShareError("UNAVAILABLE", "not used");
    }),
    revokeLink: vi.fn(async () => []),
    listKeys: vi.fn(async () => list),
    createKey: vi.fn(async () => created),
    revokeKey: vi.fn(async () => list),
    ...overrides,
  };
  const onMyAccessChanged = vi.fn();
  const user = userEvent.setup();
  const rendered = renderWithClient(<ShareKeys api={api} queryScope="p1" onMyAccessChanged={onMyAccessChanged} />);
  return { api, user, onMyAccessChanged, ...rendered };
}

const region = () => screen.getByRole("region", { name: "access key (AI 도구)" });
const statusRegion = () => within(region()).getByRole("status");
const alertRegion = () => within(region()).getByRole("alert");
const createButton = () => screen.getByRole("button", { name: "key 만들기" });

function rowOf(text: string): HTMLElement {
  const row = within(screen.getByRole("table")).getByText(text).closest<HTMLElement>("tr");
  if (!row) throw new Error(`행을 찾지 못했습니다: ${text}`);
  return row;
}

const deleteOf = (name: string) => within(rowOf(name)).getByRole("button", { name: "삭제" });

async function openForm(user: ReturnType<typeof userEvent.setup>) {
  await screen.findByRole("table");
  await user.click(createButton());
  return screen.findByRole("dialog", { name: "access key 만들기" });
}

async function submitName(user: ReturnType<typeof userEvent.setup>, form: HTMLElement, name: string) {
  await user.type(within(form).getByRole("textbox", { name: "이름" }), name);
  await user.click(within(form).getByRole("button", { name: "만들기" }));
}

function serializedCaches(queryClient: QueryClient): string {
  return JSON.stringify(queryClient.getQueryCache().getAll().map((q) => ({ key: q.queryKey, state: q.state })));
}

describe("ShareKeys 절", () => {
  it("제목과 설명을 보이고 설정의 원격 연결 key와 다르다고 알린다", async () => {
    renderKeys();

    expect(await screen.findByRole("heading", { level: 3, name: "access key (AI 도구)" })).toBeInTheDocument();
    expect(
      within(region()).getByText("AI 도구가 이 프로젝트의 문서를 서버에서 읽고 고칠 때 씁니다. 설정의 원격 연결 key와 다릅니다"),
    ).toBeInTheDocument();
  });

  it("목록은 이름·권한·만료·마지막 사용을 보이고 만료된 key는 만료됨이다", async () => {
    renderKeys({}, [...keys, expiredKey]);
    await screen.findByRole("table");

    const review = rowOf("검토용");
    expect(review).toHaveTextContent("읽기만");
    expect(review).toHaveTextContent("만료 없음");
    expect(review).toHaveTextContent("2026-12-16");
    const laptop = rowOf("내 노트북 Claude");
    expect(laptop).toHaveTextContent("전체");
    expect(laptop).toHaveTextContent("2027-01-16");
    expect(laptop).toHaveTextContent("사용 기록 없음");
    expect(rowOf("옛 key")).toHaveTextContent("만료됨");
  });

  it("목록이 비었으면 만든 access key가 없다고 알린다", async () => {
    renderKeys({}, []);

    expect(await screen.findByText("만든 access key가 없습니다")).toBeInTheDocument();
  });

  it("읽는 중이면 status로 알리고, 읽지 못하면 alert와 다시 시도를 보이고 성공하면 제목으로 포커스한다", async () => {
    let fail = true;
    const read = deferred<ShareKey[]>();
    const listKeys = vi.fn(() => (fail ? read.promise : Promise.resolve(keys)));
    const { user } = renderKeys({ listKeys });

    await waitFor(() => expect(statusRegion()).toHaveTextContent("access key 목록을 읽는 중입니다"));
    await act(async () => read.reject(new ShareError("SERVER_UNREACHABLE", "x")));
    await waitFor(() =>
      expect(alertRegion()).toHaveTextContent("access key 목록을 읽지 못했습니다. 서버에 연결할 수 없습니다"),
    );

    fail = false;
    const retry = within(region()).getByRole("button", { name: "다시 시도" });
    expect(retry).toHaveAccessibleDescription(expect.stringContaining("access key 목록을 읽지 못했습니다"));
    await user.click(retry);

    await waitFor(() => expect(screen.getByRole("heading", { name: "access key (AI 도구)" })).toHaveFocus());
    expect(rowOf("검토용")).toBeInTheDocument();
  });

  it("목록 표는 가로로 넘치면 스크롤하는 영역 안에 있다", async () => {
    renderKeys();

    expect((await screen.findByRole("table")).parentElement).toHaveClass("overflow-x-auto");
  });

  it("상태·오류 영역은 처음부터 그려 둔다", async () => {
    renderKeys();
    await screen.findByRole("table");

    expect(alertRegion()).toBeEmptyDOMElement();
    expect(statusRegion()).toBeInTheDocument();
  });
});

describe("ShareKeys 만들기", () => {
  it("대화상자는 이름 칸에 포커스하고 권한(기본 읽기만)·만료(기본 7일)를 설명과 함께 보인다", async () => {
    const { user } = renderKeys();
    const form = await openForm(user);

    await waitFor(() => expect(within(form).getByRole("textbox", { name: "이름" })).toHaveFocus());
    const read = within(form).getByRole("radio", { name: "읽기만" });
    const full = within(form).getByRole("radio", { name: "전체" });
    expect(read).toBeChecked();
    expect(read).toHaveAccessibleDescription("문서를 읽고 찾기만 합니다. 문서를 바꿀 수 없습니다.");
    expect(full).toHaveAccessibleDescription(
      "문서를 만들고, 바꾸고, 삭제하고, 변경을 기록할 수도 있습니다. 바꾼 내용은 함께 보는 사람에게 바로 보입니다.",
    );
    const expiry = within(form).getByRole("group", { name: "만료" });
    expect(within(expiry).getAllByRole<HTMLInputElement>("radio").map((r) => r.labels?.[0]?.textContent)).toEqual([
      "7일",
      "30일",
      "만료 없음",
    ]);
    expect(within(expiry).getByRole("radio", { name: "7일" })).toBeChecked();
  });

  it("만들면 createKey(name, scope, expires)를 부르고 주소·key·연결 예시를 1번 보인다", async () => {
    const { api, user } = renderKeys({}, [keys[0]]);
    const form = await openForm(user);

    await user.type(within(form).getByRole("textbox", { name: "이름" }), "  내 노트북 Claude ");
    await user.click(within(form).getByRole("radio", { name: "전체" }));
    await user.click(within(form).getByRole("radio", { name: "30일" }));
    await user.click(within(form).getByRole("button", { name: "만들기" }));

    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    expect(api.createKey).toHaveBeenCalledWith("내 노트북 Claude", "full", "30d");
    expect(within(shown).getByText("이 창을 닫으면 key를 다시 볼 수 없습니다")).toBeInTheDocument();
    const address = within(shown).getByRole("textbox", { name: "주소" });
    expect(address).toHaveValue(created.mcpUrl);
    expect(within(shown).getByRole("textbox", { name: "key" })).toHaveValue(created.secret);
    expect(within(shown).getByRole("textbox", { name: "연결 예시" })).toHaveValue(COMMAND);
    expect(within(shown).getByText("이 명령을 실행하면 key가 명령 기록과 AI 도구 설정 파일에 남습니다")).toBeInTheDocument();
    await waitFor(() => expect(within(shown).getByRole("heading", { name: "access key를 만들었습니다" })).toHaveFocus());
    // Why: 대화상자가 열려 있는 동안 뒤의 절은 접근성 트리에서 숨는다.
    const table = screen.getByRole("table", { hidden: true });
    await waitFor(() => expect(within(table).getAllByRole("row", { hidden: true })).toHaveLength(3));
    expect(within(table).getByText("내 노트북 Claude").closest("tr")).toHaveTextContent("전체");
  });

  it("복사 버튼은 key와 연결 예시를 클립보드에 쓴다", async () => {
    const { user } = renderKeys();
    await submitName(user, await openForm(user), "노트북");
    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });

    const secret = within(shown).getByRole("group", { name: "key" });
    await user.click(within(secret).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(created.secret);
    expect(within(secret).getByRole("status")).toHaveTextContent("복사했습니다");

    const command = within(shown).getByRole("group", { name: "연결 예시" });
    await user.click(within(command).getByRole("button", { name: "복사" }));
    expect(await navigator.clipboard.readText()).toBe(COMMAND);
  });

  it("복사 버튼은 칸 이름을 설명으로 갖는다", async () => {
    const { user } = renderKeys();
    await submitName(user, await openForm(user), "노트북");
    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });

    const copyOf = (label: string) =>
      within(within(shown).getByRole("group", { name: label })).getByRole("button", { name: "복사" });
    expect(copyOf("key")).toHaveAccessibleDescription("key");
    expect(copyOf("연결 예시")).toHaveAccessibleDescription("연결 예시");
  });

  it("결과 대화상자는 화면 높이를 넘으면 안에서 스크롤한다", async () => {
    const { user } = renderKeys();
    await submitName(user, await openForm(user), "노트북");
    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });

    expect(shown).toHaveClass("max-h-[calc(100dvh-2rem)]", "overflow-y-auto");
  });

  it("결과를 닫으면 key 만들기로 포커스하고 key는 화면·Query 캐시에 남지 않는다", async () => {
    const { user, queryClient } = renderKeys();
    await submitName(user, await openForm(user), "노트북");
    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    expect(serializedCaches(queryClient)).not.toContain(created.secret);

    await user.click(within(shown).getByRole("button", { name: "닫기" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await waitFor(() => expect(createButton()).toHaveFocus());
    expect(document.body.innerHTML).not.toContain(created.secret);
    expect(serializedCaches(queryClient)).not.toContain(created.secret);

    const again = await openForm(user);
    expect(within(again).getByRole("textbox", { name: "이름" })).toHaveValue("");
    expect(document.body.innerHTML).not.toContain(created.secret);
  });

  it("취소하면 만들지 않고 key 만들기로 포커스한다", async () => {
    const { api, user } = renderKeys();
    const form = await openForm(user);

    await user.click(within(form).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(createButton()).toHaveFocus();
    expect(api.createKey).not.toHaveBeenCalled();
  });

  it("이름이 비었거나 40자를 넘거나 탭이 있으면 보내지 않고 이름 칸에 오류를 연결한다", async () => {
    const { api, user } = renderKeys();
    const form = await openForm(user);
    const name = within(form).getByRole("textbox", { name: "이름" });

    await user.click(within(form).getByRole("button", { name: "만들기" }));
    expect(name).toHaveAttribute("aria-invalid", "true");
    expect(name).toHaveAccessibleDescription(new RegExp(NAME_MESSAGE));

    for (const value of ["   ", "가".repeat(41), "a\tb"]) {
      await user.clear(name);
      // Why: type은 탭 문자를 Tab 키로 보내 포커스를 옮긴다. 값은 붙여 넣기로 넣는다.
      await user.click(name);
      await user.paste(value);
      await user.click(within(form).getByRole("button", { name: "만들기" }));
      expect(name).toHaveAttribute("aria-invalid", "true");
    }
    expect(api.createKey).not.toHaveBeenCalled();

    await user.clear(name);
    await user.type(name, "노트북");
    expect(name).not.toHaveAttribute("aria-invalid");
  });

  it("이름 오류이면 이름 칸으로 포커스한다", async () => {
    const { user } = renderKeys();
    const form = await openForm(user);

    await user.click(within(form).getByRole("button", { name: "만들기" }));

    expect(within(form).getByRole("textbox", { name: "이름" })).toHaveFocus();
  });

  it("서버가 이름을 거절하면 이름 칸에 오류를 연결하고 포커스한다", async () => {
    const { user } = renderKeys({
      createKey: vi.fn(async () => {
        throw new ShareError("INVALID_INPUT", "x");
      }),
    });
    const form = await openForm(user);
    const name = within(form).getByRole("textbox", { name: "이름" });

    await submitName(user, form, "노트북");

    await waitFor(() => expect(name).toHaveAttribute("aria-invalid", "true"));
    expect(name).toHaveAccessibleDescription(new RegExp(NAME_MESSAGE));
    expect(name).toHaveFocus();
  });

  it("만드는 중이면 대화상자 안 status로 알린다", async () => {
    const pending = deferred<CreatedKey>();
    const { user } = renderKeys({ createKey: vi.fn(() => pending.promise) });
    const form = await openForm(user);
    const status = within(form).getByRole("status");
    expect(status).toBeEmptyDOMElement();

    await submitName(user, form, "노트북");
    expect(status).toHaveTextContent("access key를 만드는 중입니다");

    await act(async () => pending.resolve(created));
    expect(await screen.findByRole("dialog", { name: "access key를 만들었습니다" })).toBeInTheDocument();
  });

  it("만드는 중에는 다시 눌러도 1번만 보낸다", async () => {
    const pending = deferred<CreatedKey>();
    const { api, user } = renderKeys({ createKey: vi.fn(() => pending.promise) });
    const form = await openForm(user);

    await submitName(user, form, "노트북");
    await user.click(within(form).getByRole("button", { name: "만들기" }));
    expect(api.createKey).toHaveBeenCalledTimes(1);

    await act(async () => pending.resolve(created));
    expect(await screen.findByRole("dialog", { name: "access key를 만들었습니다" })).toBeInTheDocument();
  });

  it.each([
    ["QUOTA", "access key를 더 만들 수 없습니다. 쓰지 않는 key를 삭제하십시오"],
    ["INVALID_INPUT", NAME_MESSAGE],
    ["FORBIDDEN", "access key는 소유자만 관리할 수 있습니다"],
    ["RATE_LIMITED", "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오"],
    ["SERVER_UNREACHABLE", "서버에 연결할 수 없습니다"],
  ])("만들기 %s → %s 를 대화상자에 보이고 입력 화면에 머문다", async (code, message) => {
    const { user } = renderKeys({
      createKey: vi.fn(async () => {
        throw new ShareError(code, "server text");
      }),
    });
    const form = await openForm(user);

    await submitName(user, form, "노트북");

    expect(await within(form).findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByRole("dialog", { name: "access key 만들기" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "key" })).not.toBeInTheDocument();
  });

  it("만들기 FORBIDDEN이면 내 권한이 바뀌었을 수 있다고 알린다", async () => {
    const { onMyAccessChanged, user } = renderKeys({
      createKey: vi.fn(async () => {
        throw new ShareError("FORBIDDEN", "x");
      }),
    });

    await submitName(user, await openForm(user), "노트북");

    await waitFor(() => expect(onMyAccessChanged).toHaveBeenCalledTimes(1));
  });
});

describe("ShareKeys 삭제", () => {
  it("삭제 버튼은 행의 이름을 설명으로 갖는다", async () => {
    renderKeys();
    await screen.findByRole("table");

    expect(deleteOf("검토용")).toHaveAccessibleDescription("검토용");
  });

  it("확인에서 취소하면 보내지 않고 그 행의 삭제 버튼으로 포커스한다", async () => {
    const { api, user } = renderKeys();
    await screen.findByRole("table");

    await user.click(deleteOf("검토용"));
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    expect(confirm).toHaveTextContent("검토용");
    expect(confirm).toHaveTextContent("이 key를 쓰는 AI 도구는 바로 연결이 끊깁니다");
    await user.click(within(confirm).getByRole("button", { name: "취소" }));

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(api.revokeKey).not.toHaveBeenCalled();
    await waitFor(() => expect(deleteOf("검토용")).toHaveFocus());
  });

  it("삭제하면 revokeKey(id) 결과로 목록을 바꾸고 다음 삭제 버튼으로, 없으면 key 만들기로 포커스한다", async () => {
    let rows = [...keys];
    const revokeKey = vi.fn(async (id: string) => {
      rows = rows.filter((k) => k.id !== id);
      return rows;
    });
    const { user } = renderKeys({ revokeKey });
    await screen.findByRole("table");

    await user.click(deleteOf("검토용"));
    await user.click(
      within(await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" })).getByRole("button", {
        name: "삭제",
      }),
    );

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(revokeKey).toHaveBeenCalledWith("1");
    await waitFor(() => expect(deleteOf("내 노트북 Claude")).toHaveFocus());
    expect(statusRegion()).toHaveTextContent("검토용 key를 삭제했습니다");

    await user.click(deleteOf("내 노트북 Claude"));
    await user.click(
      within(await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" })).getByRole("button", {
        name: "삭제",
      }),
    );

    await waitFor(() => expect(createButton()).toHaveFocus());
    expect(await screen.findByText("만든 access key가 없습니다")).toBeInTheDocument();
  });

  it("삭제 중 문구는 확인 대화상자 안에, 결과는 닫힌 뒤 절의 status에 보이고 버튼은 포커스를 잃지 않는다", async () => {
    const pending = deferred<ShareKey[]>();
    const { user } = renderKeys({ revokeKey: vi.fn(() => pending.promise) });
    await screen.findByRole("table");

    await user.click(deleteOf("검토용"));
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    const remove = within(confirm).getByRole("button", { name: "삭제" });
    await user.click(remove);

    expect(within(confirm).getByRole("status")).toHaveTextContent("access key를 삭제하는 중입니다");
    expect(screen.getByRole("region", { name: "access key (AI 도구)", hidden: true })).not.toHaveTextContent(
      "access key를 삭제하는 중입니다",
    );
    expect(remove).toHaveFocus();
    expect(remove).toHaveAttribute("aria-disabled", "true");
    expect(within(confirm).getByRole("button", { name: "취소" })).toHaveAttribute("aria-disabled", "true");

    await act(async () => pending.resolve([keys[1]]));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(statusRegion()).toHaveTextContent("검토용 key를 삭제했습니다"));
  });

  it("삭제 NOT_FOUND이면 이미 삭제된 key라고 알리고 다시 읽은 목록의 다음 삭제 버튼으로 포커스한다", async () => {
    const listKeys = vi.fn().mockResolvedValueOnce(keys).mockResolvedValue([keys[1]]);
    const { user } = renderKeys({
      listKeys,
      revokeKey: vi.fn(async () => {
        throw new ShareError("NOT_FOUND", "x");
      }),
    });
    await screen.findByRole("table");

    await user.click(deleteOf("검토용"));
    await user.click(
      within(await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" })).getByRole("button", {
        name: "삭제",
      }),
    );

    await waitFor(() => expect(alertRegion()).toHaveTextContent("이미 삭제된 key입니다. 목록을 다시 읽었습니다"));
    expect(listKeys).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(deleteOf("내 노트북 Claude")).toHaveFocus());
    expect(within(screen.getByRole("table")).queryByText("검토용")).not.toBeInTheDocument();
  });

  it("삭제 FORBIDDEN이면 소유자만 관리할 수 있다고 알리고 내 권한이 바뀌었을 수 있다고 알린다", async () => {
    const { onMyAccessChanged, user } = renderKeys({
      revokeKey: vi.fn(async () => {
        throw new ShareError("FORBIDDEN", "x");
      }),
    });
    await screen.findByRole("table");

    await user.click(deleteOf("검토용"));
    await user.click(
      within(await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" })).getByRole("button", {
        name: "삭제",
      }),
    );

    await waitFor(() => expect(alertRegion()).toHaveTextContent("access key는 소유자만 관리할 수 있습니다"));
    expect(onMyAccessChanged).toHaveBeenCalledTimes(1);
  });
});
