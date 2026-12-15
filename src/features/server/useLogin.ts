import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useState } from "react";
import { login, toAppError, type AccountStatus, type AppError } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export type LoginResult = { status: "done" } | { status: "cancelled" } | { status: "failed"; error: AppError };

// Why: 설정의 계정 절과 받기 대화 상자가 같은 규칙(다른 화면의 loginPending도 진행 중, 취소는 오류 아님)을 쓰게 한다.
export function useLogin(status: AccountStatus | undefined) {
  const queryClient = useQueryClient();
  const [loggingIn, setLoggingIn] = useState(false);
  const pending = loggingIn || (status?.loginPending ?? false);

  const start = useCallback(async (): Promise<LoginResult> => {
    setLoggingIn(true);
    try {
      queryClient.setQueryData(queryKeys.account, await login());
      return { status: "done" };
    } catch (e) {
      const error = toAppError(e);
      return error.code === "LOGIN_CANCELLED" ? { status: "cancelled" } : { status: "failed", error };
    } finally {
      setLoggingIn(false);
    }
  }, [queryClient]);

  return { pending, start };
}
