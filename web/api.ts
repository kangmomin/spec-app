export type Me = { email: string; name: string };

// Why: 서버 응답 코드를 오류에 남긴다. 화면은 문구만 보이지만 개발자 도구에서 원인을 찾을 수 있다.
export class HttpError extends Error {
  readonly status: number;

  constructor(request: string, status: number) {
    super(`${request} 실패 (${status})`);
    this.name = "HttpError";
    this.status = status;
  }
}

// Why: 401은 실패가 아니라 로그아웃 상태다. null을 돌려주면 화면이 /login으로 보낸다. 그 밖의 실패는 거부한다.
export async function getMe(): Promise<Me | null> {
  const response = await fetch("/api/me", { credentials: "same-origin", headers: { Accept: "application/json" } });
  if (response.status === 401) return null;
  if (!response.ok) throw new HttpError("GET /api/me", response.status);
  return (await response.json()) as Me;
}

export async function logout(): Promise<void> {
  const response = await fetch("/auth/logout", { method: "POST", credentials: "same-origin" });
  if (!response.ok) throw new HttpError("POST /auth/logout", response.status);
}
