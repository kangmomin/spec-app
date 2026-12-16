import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import rateLimited from "../contract/http/error_rate_limited.json";
import shareLink from "../contract/http/share_link.json";
import shareLinkDoc from "../contract/http/share_link_doc.json";
import { renderWithClient } from "@/test/render";
import { getSharedDoc, getSharedLink } from "./api";
import { LinkPage } from "./LinkPage";
import { jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const TOKEN = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
const PATH = `/s/${TOKEN}`;
const API = `/api/s/${TOKEN}`;
const NOT_FOUND = { code: "NOT_FOUND", message: "not found" };
const secondDoc = { ...shareLinkDoc, docId: "PAY-002", path: "환불/환불 규칙.md", title: "환불 규칙", version: "1.2" };
const docLink = {
  ...shareLink,
  target: { type: "doc", name: "결제 흐름.md" },
  docs: [shareLink.docs[0]],
};

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
});

// Why: 본문(Markdown)에도 같은 이름의 h1이 있을 수 있다. 화면 제목은 본문 밖의 h1이다.
async function findTitle(name: string): Promise<HTMLElement> {
  return waitFor(() => {
    const found = screen
      .getAllByRole("heading", { level: 1, name })
      .find((heading) => !heading.closest("[role='textbox']"));
    if (!found) throw new Error(`화면 제목을 찾지 못했습니다: ${name}`);
    return found;
  });
}

function routes(overrides: Record<string, () => Response | Promise<Response>> = {}) {
  return {
    [`GET ${API}`]: () => jsonResponse(200, shareLink),
    [`GET ${API}/docs/PAY-001`]: () => jsonResponse(200, shareLinkDoc),
    [`GET ${API}/docs/PAY-002`]: () => jsonResponse(200, secondDoc),
    ...overrides,
  };
}

function renderPage(search = "", overrides: Record<string, () => Response | Promise<Response>> = {}) {
  const fetchMock = mockFetch(routes(overrides));
  window.history.replaceState(null, "", `${PATH}${search}`);
  const user = userEvent.setup();
  renderWithClient(<LinkPage token={TOKEN} />);
  return { user, fetchMock };
}

function localStamp(iso: string): string {
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

const docList = () => screen.getByRole("navigation", { name: "문서 목록" });
const body = () => screen.getByRole("textbox", { name: "문서 본문" });

describe("공개 읽기 api (CT-07)", () => {
  it("쿠키 없이 GET /api/s/{token}·/docs/{docId}를 부르고 응답(contract)을 그대로 돌려준다", async () => {
    const fetchMock = mockFetch(routes());

    await expect(getSharedLink(TOKEN)).resolves.toEqual(shareLink);
    await expect(getSharedDoc(TOKEN, "PAY-001")).resolves.toEqual(shareLinkDoc);
    for (const [, init] of fetchMock.mock.calls) expect(init?.credentials).toBe("omit");
  });
});

describe("LinkPage 폴더 링크", () => {
  it("안내 줄 2개, 문서 목록, 첫 문서의 제목·속성·본문을 보인다", async () => {
    renderPage();

    expect(await findTitle("결제 흐름")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "로그인하면 편집할 수 있습니다" })).toHaveAttribute("href", "/login");
    expect(await screen.findByText(`마지막 기록: ${localStamp(shareLinkDoc.recordedAt)} 기준입니다`)).toBeInTheDocument();
    const items = within(docList()).getAllByRole("link");
    expect(items.map((a) => a.textContent)).toEqual([expect.stringContaining("결제 흐름"), expect.stringContaining("환불 규칙")]);
    expect(items[0]).toHaveAttribute("aria-current", "page");
    expect(screen.getByText("초안")).toBeInTheDocument();
    await waitFor(() => expect(body()).toHaveTextContent("결제는 3단계입니다."));
  });

  it("본문은 편집할 수 없고 <style> 태그를 만들지 않는다", async () => {
    renderPage();

    await waitFor(() => expect(body()).toHaveTextContent("결제는 3단계입니다."));
    expect(body()).toHaveAttribute("contenteditable", "false");
    expect(body()).toHaveAttribute("aria-readonly", "true");
    expect(document.querySelector("style[data-tiptap-style]")).toBeNull();
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });

  it("목록에서 고르면 ?doc을 push하고 aria-current를 옮기고 h1으로 포커스한다. 뒤로 가기로 앞 문서로 돌아간다", async () => {
    const { user } = renderPage();
    await findTitle("결제 흐름");
    const before = window.history.length;

    await user.click(within(docList()).getByRole("link", { name: /환불 규칙/ }));

    const heading = await findTitle("환불 규칙");
    expect(window.location.search).toBe("?doc=PAY-002");
    expect(window.location.pathname).toBe(PATH);
    expect(window.history.length).toBe(before + 1);
    await waitFor(() => expect(heading).toHaveFocus());
    expect(within(docList()).getByRole("link", { name: /환불 규칙/ })).toHaveAttribute("aria-current", "page");
    expect(within(docList()).getByRole("link", { name: /결제 흐름/ })).not.toHaveAttribute("aria-current");
    expect(await screen.findByText("1.2")).toBeInTheDocument();

    act(() => window.history.back());

    expect(await findTitle("결제 흐름")).toBeInTheDocument();
    await waitFor(() => expect(window.location.search).toBe(""));
    expect(within(docList()).getByRole("link", { name: /결제 흐름/ })).toHaveAttribute("aria-current", "page");
  });

  it("?doc이 있으면 그 문서를 연다", async () => {
    const { fetchMock } = renderPage("?doc=PAY-002");

    expect(await findTitle("환불 규칙")).toBeInTheDocument();
    expect(requestsTo(fetchMock, `GET ${API}/docs/PAY-001`)).toBe(0);
  });

  it("문서가 0개면 볼 수 있는 문서가 없다고 알린다", async () => {
    renderPage("", { [`GET ${API}`]: () => jsonResponse(200, { ...shareLink, docs: [] }) });

    expect(await screen.findByText("볼 수 있는 문서가 없습니다")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).not.toBeInTheDocument();
  });

  it("문서가 404이면 이 링크로 볼 수 없는 문서라고 알린다", async () => {
    renderPage("?doc=OUT-1", { [`GET ${API}/docs/OUT-1`]: () => jsonResponse(404, NOT_FOUND) });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("이 링크로 볼 수 없는 문서입니다"));
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).not.toBeInTheDocument();
  });
});

describe("LinkPage 문서 링크", () => {
  it("문서 목록 없이 그 문서를 보인다", async () => {
    renderPage("", { [`GET ${API}`]: () => jsonResponse(200, docLink) });

    expect(await findTitle("결제 흐름")).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "문서 목록" })).not.toBeInTheDocument();
    await waitFor(() => expect(body()).toHaveTextContent("결제는 3단계입니다."));
  });

  it("편집기가 표시할 수 없는 내용은 원문을 <pre>로 보인다", async () => {
    const raw = "# 결제\n\n<div>HTML 블록</div>\n";
    renderPage("", {
      [`GET ${API}`]: () => jsonResponse(200, docLink),
      [`GET ${API}/docs/PAY-001`]: () => jsonResponse(200, { ...shareLinkDoc, body: raw }),
    });

    await findTitle("결제 흐름");
    const pre = await waitFor(() => {
      const found = document.querySelector("pre");
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    expect(pre.textContent).toBe(raw);
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).not.toBeInTheDocument();
  });
});

describe("LinkPage 상태·오류", () => {
  it("읽는 중이면 status로 알린다", async () => {
    renderPage("", { [`GET ${API}`]: () => new Promise<Response>(() => {}) });

    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("공유 문서를 읽는 중입니다"));
  });

  it("링크가 404이면 유효하지 않다고 알리고 목록·본문을 그리지 않는다", async () => {
    renderPage("", { [`GET ${API}`]: () => jsonResponse(404, NOT_FOUND) });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("링크가 유효하지 않습니다"));
    expect(screen.queryByRole("navigation", { name: "문서 목록" })).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "다시 시도" })).not.toBeInTheDocument();
  });

  it("429이면 잠시 뒤 다시 시도하라고 알린다", async () => {
    renderPage("", { [`GET ${API}`]: () => jsonResponse(429, rateLimited) });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오"));
  });

  it("그 밖의 오류면 불러오지 못했다고 알리고 다시 시도가 성공하면 문서를 보인다", async () => {
    let fail = true;
    const { user } = renderPage("", {
      [`GET ${API}`]: () => (fail ? jsonResponse(500, { code: "INTERNAL", message: "x" }) : jsonResponse(200, shareLink)),
    });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("문서를 불러오지 못했습니다"));
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    expect(await findTitle("결제 흐름")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("button", { name: "다시 시도" })).not.toBeInTheDocument());
  });
});
