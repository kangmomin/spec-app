import { useEffect, useState } from "react";
import { buttonVariants } from "@/components/ui/button";
import { safeNext } from "./routes";

const GENERAL = "로그인하지 못했습니다";
// Why: 서버가 콜백 실패 때 붙이는 error 값이다. 모르는 값은 일반 문구로 보인다.
const MESSAGES: Record<string, string> = {
  cancelled: "로그인을 취소했습니다",
  email: "이메일이 확인된 Google 계정만 쓸 수 있습니다",
  rate: "잠시 뒤 다시 시도하십시오",
  google: GENERAL,
  state: "로그인 요청이 만료되었습니다. 브라우저의 쿠키를 허용했는지 확인하십시오",
};

function messageFor(value: string): string {
  return Object.hasOwn(MESSAGES, value) ? MESSAGES[value] : GENERAL;
}

// Why: /api/me를 부르지 않는다. 로그인 상태 확인은 /projects가 하므로 여기서도 부르면 두 화면을 오가며 반복할 수 있다.
// Why: 로그인 뒤 돌아갈 화면이다. 서버도 같은 규칙으로 다시 검사하고, 맞지 않으면 /projects로 보낸다.
function nextParam(): string | null {
  return safeNext(new URLSearchParams(window.location.search).get("next"));
}

function startUrl(next: string | null): string {
  return next === null ? "/auth/google/start?client=web" : `/auth/google/start?client=web&next=${encodeURIComponent(next)}`;
}

export function LoginPage() {
  const [message, setMessage] = useState<string | null>(null);
  const [next] = useState(nextParam);

  // Why: 처음부터 있는 alert 영역에 나중에 문구를 넣어야 화면 읽기 프로그램이 읽는다. 새로 고쳐도 다시 보이지 않게 URL에서 지운다.
  useEffect(() => {
    const value = new URLSearchParams(window.location.search).get("error");
    if (value === null) return;
    setMessage(messageFor(value));
    const keep = nextParam();
    window.history.replaceState(window.history.state, "", keep === null ? window.location.pathname : `${window.location.pathname}?next=${encodeURIComponent(keep)}`);
  }, []);

  return (
    <div className="grid gap-6">
      <h1 tabIndex={-1} className="font-heading text-2xl font-semibold outline-none">
        로그인
      </h1>
      <p className="text-sm text-muted-foreground">Google 계정으로 로그인하면 서버의 프로젝트를 볼 수 있습니다.</p>
      <div role="alert" className="min-h-5 text-sm text-destructive">
        {message}
      </div>
      <div>
        <a href={startUrl(next)} className={buttonVariants({ size: "lg" })}>
          Google로 로그인
        </a>
      </div>
    </div>
  );
}
