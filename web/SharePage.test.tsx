import { screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import badRequest from "../contract/http/error_bad_request.json";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import manifest from "../contract/http/manifest.json";
import members from "../contract/http/members.json";
import inviteFolder from "../contract/http/members_invite_folder.json";
import projectsList from "../contract/http/projects_list.json";
import { renderWithClient } from "@/test/render";
import { SharePage } from "./SharePage";
import { jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const OWNED = projectsList[0];
const PARTIAL = projectsList[1];
const MISSING_ID = "Qq1Ww2Ee3Rr4Tt5Yy6Uu7I";
const BASE = `/api/projects/${OWNED.id}`;

afterEach(() => {
  vi.unstubAllGlobals();
});

function renderPage(projectId: string = OWNED.id) {
  const navigate = vi.fn();
  const user = userEvent.setup();
  renderWithClient(<SharePage projectId={projectId} navigate={navigate} />);
  return { navigate, user };
}

function okRoutes() {
  return {
    "GET /api/projects": () => jsonResponse(200, projectsList),
    [`GET ${BASE}/members`]: () => jsonResponse(200, members),
    [`GET ${BASE}/manifest`]: () => jsonResponse(200, manifest),
    [`GET ${BASE}/links`]: () => jsonResponse(200, []),
    [`GET ${BASE}/keys`]: () => jsonResponse(200, []),
  };
}

async function choose(user: UserEvent, combobox: HTMLElement, label: string) {
  await user.click(combobox);
  await user.click(await screen.findByRole("option", { name: label }));
  await waitFor(() => expect(combobox).toHaveTextContent(label));
}

describe("SharePage (CT-05)", () => {
  it("CT-05 프로젝트 이름, 목록 링크, 사람 목록(contract members.json)을 보인다", async () => {
    mockFetch(okRoutes());
    renderPage();

    expect(await screen.findByRole("heading", { level: 1, name: "공유·권한" })).toBeInTheDocument();
    expect(await screen.findByText(OWNED.name)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /프로젝트 목록/ })).toHaveAttribute("href", "/projects");
    expect(await screen.findByText("invited@example.com")).toBeInTheDocument();
    expect(screen.getByText("초대 대기")).toBeInTheDocument();
  });

  it("CT-05 목록 링크를 왼쪽 클릭하면 /projects로 보낸다", async () => {
    mockFetch(okRoutes());
    const { navigate, user } = renderPage();

    await user.click(await screen.findByRole("link", { name: /프로젝트 목록/ }));

    expect(navigate).toHaveBeenCalledWith("/projects");
  });

  it("CT-05 목록에 없는 프로젝트면 alert로 알리고 사람 목록을 읽지 않는다", async () => {
    const fetchMock = mockFetch(okRoutes());
    renderPage(MISSING_ID);

    await waitFor(() => expect(screen.getByText("프로젝트를 찾을 수 없습니다")).toBeInTheDocument());
    expect(screen.getByText("프로젝트를 찾을 수 없습니다").closest("[role='alert']")).not.toBeNull();
    expect(requestsTo(fetchMock, `GET /api/projects/${MISSING_ID}/members`)).toBe(0);
  });

  it("CT-05 owner·admin이 아니면 권한 없음 문구를 보이고 사람 목록을 읽지 않는다", async () => {
    const fetchMock = mockFetch(okRoutes());
    renderPage(PARTIAL.id);

    expect(await screen.findByText("이 프로젝트의 사람을 관리할 권한이 없습니다")).toBeInTheDocument();
    expect(screen.getByText(PARTIAL.name)).toBeInTheDocument();
    expect(requestsTo(fetchMock, `GET /api/projects/${PARTIAL.id}/members`)).toBe(0);
  });

  it("CT-05 프로젝트 목록이 401이면 /login으로 보낸다", async () => {
    mockFetch({ "GET /api/projects": () => jsonResponse(401, unauthenticated) });
    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
  });

  it("CT-05 사람 목록이 401이면 /login으로 보낸다", async () => {
    mockFetch({ ...okRoutes(), [`GET ${BASE}/members`]: () => jsonResponse(401, unauthenticated) });
    const { navigate } = renderPage();

    await waitFor(() => expect(navigate).toHaveBeenCalledWith("/login"));
  });

  it("CT-05 폴더 대상 초대는 계약 본문(members_invite_folder.json)을 POST한다", async () => {
    const fetchMock = mockFetch({ ...okRoutes(), [`POST ${BASE}/members`]: () => jsonResponse(201, members) });
    const { user } = renderPage();
    await screen.findByText("invited@example.com");
    await waitFor(() => expect(requestsTo(fetchMock, `GET ${BASE}/manifest`)).toBe(1));

    await choose(user, await screen.findByRole("combobox", { name: "대상" }), "폴더: 결제");
    await user.type(screen.getByRole("textbox", { name: "이메일" }), inviteFolder.email);
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(requestsTo(fetchMock, `POST ${BASE}/members`)).toBe(1));
    const post = fetchMock.mock.calls.find(([, init]) => init?.method === "POST");
    expect(JSON.parse(String(post?.[1]?.body))).toEqual(inviteFolder);
  });

  it("CT-05 BAD_REQUEST(contract error_bad_request.json)면 이메일 오류 문구와 aria-invalid를 보인다", async () => {
    mockFetch({ ...okRoutes(), [`POST ${BASE}/members`]: () => jsonResponse(400, badRequest) });
    const { user } = renderPage();
    await screen.findByText("invited@example.com");

    const email = screen.getByRole("textbox", { name: "이메일" });
    await user.type(email, "not-an-email");
    await user.click(screen.getByRole("button", { name: "초대" }));

    await waitFor(() => expect(email).toHaveAttribute("aria-invalid", "true"));
    expect(email).toHaveAccessibleDescription(expect.stringContaining("이메일 형식이 올바르지 않습니다"));
  });

  it("CT-05 내 권한이 바뀌었을 수 있으면(FORBIDDEN) 프로젝트 목록을 다시 읽는다", async () => {
    const fetchMock = mockFetch({
      ...okRoutes(),
      [`DELETE ${BASE}/members/2`]: () => jsonResponse(403, { code: "FORBIDDEN", message: "no" }),
    });
    const { user } = renderPage();
    const row = (await screen.findByText("invited@example.com")).closest("tr") as HTMLElement;

    await user.click(within(row).getByRole("button", { name: "제거" }));

    await waitFor(() => expect(screen.getByText("이 작업을 할 권한이 없습니다")).toBeInTheDocument());
    await waitFor(() => expect(requestsTo(fetchMock, "GET /api/projects")).toBe(2));
  });
});

describe("SharePage 다시 시도", () => {
  it("프로젝트 목록 다시 시도가 성공하면 h1으로 포커스를 옮긴다", async () => {
    let fail = true;
    mockFetch({
      ...okRoutes(),
      "GET /api/projects": () => (fail ? jsonResponse(500, { code: "INTERNAL", message: "x" }) : jsonResponse(200, projectsList)),
    });
    const { user } = renderPage();

    await screen.findByText("프로젝트 목록을 불러오지 못했습니다");
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(screen.getByRole("heading", { level: 1, name: "공유·권한" })).toHaveFocus());
    expect(screen.queryByRole("button", { name: "다시 시도" })).not.toBeInTheDocument();
  });
});
