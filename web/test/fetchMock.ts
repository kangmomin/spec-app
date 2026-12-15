import { vi } from "vitest";

type Route = () => Response | Promise<Response>;

export function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

export function emptyResponse(status: number): Response {
  return new Response(null, { status });
}

function keyOf(input: RequestInfo | URL, init?: RequestInit): string {
  const url = input instanceof Request ? input.url : String(input);
  const method = (init?.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
  return `${method} ${new URL(url, window.location.origin).pathname}`;
}

// Why: 키는 "METHOD /경로"이다. 등록하지 않은 요청은 거부해서 테스트가 빠뜨린 요청을 바로 찾는다.
export function mockFetch(routes: Record<string, Route>) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const key = keyOf(input, init);
    const route = routes[key];
    if (!route) throw new Error(`mockFetch: 처리기가 없는 요청입니다: ${key}`);
    return route();
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

export function requestsTo(fetchMock: ReturnType<typeof mockFetch>, key: string): number {
  return fetchMock.mock.calls.filter(([input, init]) => keyOf(input, init) === key).length;
}
