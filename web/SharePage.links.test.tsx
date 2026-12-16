import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import quota from "../contract/http/error_quota.json";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import createRequest from "../contract/http/link_create_request.json";
import linkCreated from "../contract/http/link_created.json";
import links from "../contract/http/links.json";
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
    [`GET ${BASE}/links`]: () => jsonResponse(200, links),
    [`GET ${BASE}/keys`]: () => jsonResponse(200, []),
  };
}

function renderPage() {
  const navigate = vi.fn();
  const user = userEvent.setup();
  renderWithClient(<SharePage projectId={OWNED.id} navigate={navigate} />);
  return { navigate, user };
}

async function chooseFolder(user: ReturnType<typeof userEvent.setup>) {
  const target = await screen.findByRole("combobox", { name: "링크 대상" });
  await waitFor(() => expect(target).toHaveTextContent("문서: 개요"));
  await user.click(target);
  await user.click(await screen.findByRole("option", { name: "폴더: 결제" }));
  await waitFor(() => expect(target).toHaveTextContent("폴더: 결제"));
}

describe("SharePage 공유 링크 절", () => {
  it("owner이면 h2 공유 링크 절과 목록(contract links.json)을 보인다", async () => {
    mockFetch(routes());
    renderPage();

    expect(await screen.findByRole("heading", { level: 2, name: "공유 링크" })).toBeInTheDocument();
    expect(await screen.findByText("문서: 회원/로그인")).toBeInTheDocument();
  });

  it("admin이면 공유 링크 절을 그리지 않고 링크 목록을 읽지 않는다", async () => {
    const fetchMock = mockFetch(routes([{ ...OWNED, role: "admin" }]));
    renderPage();

    await screen.findByText("invited@example.com");
    expect(screen.queryByRole("heading", { name: "공유 링크" })).not.toBeInTheDocument();
    expect(requestsTo(fetchMock, `GET ${BASE}/links`)).toBe(0);
  });

  it("만들기는 계약 본문(link_create_request.json)을 POST하고 응답(link_created.json)의 URL을 보인다", async () => {
    const fetchMock = mockFetch({ ...routes(), [`POST ${BASE}/links`]: () => jsonResponse(201, linkCreated) });
    const { user } = renderPage();
    await screen.findByText("문서: 회원/로그인");
    await chooseFolder(user);

    await user.click(screen.getByRole("button", { name: "링크 만들기" }));

    expect(await screen.findByRole("textbox", { name: "링크 주소" })).toHaveValue(linkCreated.url);
    const post = fetchMock.mock.calls.find(([, init]) => init?.method === "POST");
    expect(JSON.parse(String(post?.[1]?.body))).toEqual(createRequest);
  });

  it("409 QUOTA면 링크 전용 문구를 보인다", async () => {
    mockFetch({ ...routes(), [`POST ${BASE}/links`]: () => jsonResponse(409, quota) });
    const { user } = renderPage();
    await screen.findByText("문서: 회원/로그인");

    await user.click(screen.getByRole("button", { name: "링크 만들기" }));

    expect(await screen.findByText("링크가 너무 많습니다. 쓰지 않는 링크를 취소하십시오")).toBeInTheDocument();
  });

  it("취소는 DELETE …/links/{id}를 보내고 응답 목록으로 바꾼다", async () => {
    const fetchMock = mockFetch({ ...routes(), [`DELETE ${BASE}/links/1`]: () => jsonResponse(200, links.slice(1)) });
    const { user } = renderPage();
    const row = (await screen.findByText("폴더: 결제", { selector: "th" })).closest("tr") as HTMLElement;

    await user.click(row.querySelector("button") as HTMLElement);

    await waitFor(() => expect(screen.queryByText("폴더: 결제", { selector: "th" })).not.toBeInTheDocument());
    expect(requestsTo(fetchMock, `DELETE ${BASE}/links/1`)).toBe(1);
  });

  it("링크 목록이 401이면 /login으로 보낸다", async () => {
    mockFetch({ ...routes(), [`GET ${BASE}/links`]: () => jsonResponse(401, unauthenticated) });
    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
  });
});
