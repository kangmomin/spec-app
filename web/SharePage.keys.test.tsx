import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import quota from "../contract/http/error_quota.json";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import createRequest from "../contract/http/key_create_request.json";
import keyCreated from "../contract/http/key_created.json";
import keys from "../contract/http/keys.json";
import manifest from "../contract/http/manifest.json";
import members from "../contract/http/members.json";
import projectsList from "../contract/http/projects_list.json";
import { renderWithClient } from "@/test/render";
import { SharePage } from "./SharePage";
import { jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const OWNED = projectsList[0];
const BASE = `/api/projects/${OWNED.id}`;

afterEach(() => {
  vi.unstubAllGlobals();
});

function routes(list: unknown = projectsList) {
  return {
    "GET /api/projects": () => jsonResponse(200, list),
    [`GET ${BASE}/members`]: () => jsonResponse(200, members),
    [`GET ${BASE}/manifest`]: () => jsonResponse(200, manifest),
    [`GET ${BASE}/links`]: () => jsonResponse(200, []),
    [`GET ${BASE}/keys`]: () => jsonResponse(200, keys),
  };
}

function renderPage() {
  const navigate = vi.fn();
  const user = userEvent.setup();
  renderWithClient(<SharePage projectId={OWNED.id} navigate={navigate} />);
  return { navigate, user };
}

async function submitForm(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "key 만들기" }));
  const form = await screen.findByRole("dialog", { name: "access key 만들기" });
  await user.type(within(form).getByRole("textbox", { name: "이름" }), createRequest.name);
  await user.click(within(form).getByRole("radio", { name: "전체" }));
  await user.click(within(form).getByRole("radio", { name: "30일" }));
  await user.click(within(form).getByRole("button", { name: "만들기" }));
  return form;
}

describe("SharePage access key 절", () => {
  it("owner이면 공유 링크 아래에 h2 access key 절과 목록(contract keys.json)을 보인다", async () => {
    mockFetch(routes());
    renderPage();

    const heading = await screen.findByRole("heading", { level: 2, name: "access key (AI 도구)" });
    const links = screen.getByRole("heading", { level: 2, name: "공유 링크" });
    expect(links.compareDocumentPosition(heading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(await screen.findByText("검토용")).toBeInTheDocument();
  });

  it("admin이면 access key 절을 그리지 않고 목록을 읽지 않는다", async () => {
    const fetchMock = mockFetch(routes([{ ...OWNED, role: "admin" }]));
    renderPage();

    await screen.findByText("invited@example.com");
    expect(screen.queryByRole("heading", { name: "access key (AI 도구)" })).not.toBeInTheDocument();
    expect(requestsTo(fetchMock, `GET ${BASE}/keys`)).toBe(0);
  });

  it("만들기는 계약 본문(key_create_request.json)을 POST하고 응답(key_created.json)의 key·주소를 보인다", async () => {
    const fetchMock = mockFetch({ ...routes(), [`POST ${BASE}/keys`]: () => jsonResponse(201, keyCreated) });
    const { user } = renderPage();
    await screen.findByText("검토용");

    await submitForm(user);

    const shown = await screen.findByRole("dialog", { name: "access key를 만들었습니다" });
    expect(within(shown).getByRole("textbox", { name: "key" })).toHaveValue(keyCreated.secret);
    expect(within(shown).getByRole("textbox", { name: "주소" })).toHaveValue(keyCreated.mcpUrl);
    const post = fetchMock.mock.calls.find(([, init]) => init?.method === "POST");
    expect(JSON.parse(String(post?.[1]?.body))).toEqual(createRequest);
  });

  it("409 QUOTA면 상한 문구를 보인다", async () => {
    mockFetch({ ...routes(), [`POST ${BASE}/keys`]: () => jsonResponse(409, quota) });
    const { user } = renderPage();
    await screen.findByText("검토용");

    const form = await submitForm(user);

    expect(await within(form).findByRole("alert")).toHaveTextContent(
      "access key를 더 만들 수 없습니다. 쓰지 않는 key를 삭제하십시오",
    );
  });

  it("삭제는 DELETE …/keys/{id}를 보내고 응답 목록으로 바꾼다", async () => {
    const fetchMock = mockFetch({ ...routes(), [`DELETE ${BASE}/keys/1`]: () => jsonResponse(200, keys.slice(1)) });
    const { user } = renderPage();
    const row = (await screen.findByText("검토용", { selector: "th" })).closest("tr") as HTMLElement;

    await user.click(within(row).getByRole("button", { name: "삭제" }));
    const confirm = await screen.findByRole("alertdialog", { name: "access key를 삭제하시겠습니까?" });
    await user.click(within(confirm).getByRole("button", { name: "삭제" }));

    await waitFor(() => expect(screen.queryByText("검토용", { selector: "th" })).not.toBeInTheDocument());
    expect(requestsTo(fetchMock, `DELETE ${BASE}/keys/1`)).toBe(1);
  });

  it("key 목록이 401이면 /login으로 보낸다", async () => {
    mockFetch({ ...routes(), [`GET ${BASE}/keys`]: () => jsonResponse(401, unauthenticated) });
    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
  });
});
