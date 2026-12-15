export type Me = { email: string; name: string };

// Why: 401은 실패가 아니라 로그아웃 상태다. null을 돌려주면 화면이 /login으로 보낸다. 그 밖의 실패는 거부한다.
export async function getMe(): Promise<Me | null> {
  throw new Error("not implemented");
}

export async function logout(): Promise<void> {
  throw new Error("not implemented");
}
