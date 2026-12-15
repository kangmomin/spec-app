import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { AuthorFields } from "@/features/project/AuthorFields";
import { getAuthor, setAuthor, toAppError, type AppError, type Author } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { AccountSection } from "./AccountSection";
import { McpSection } from "./McpSection";
import { MembersSection } from "./MembersSection";
import { RemoteSection } from "./RemoteSection";

export function SettingsView() {
  const headingId = useId();

  return (
    <section aria-labelledby={headingId} className="grid max-w-xl gap-6">
      <h2 id={headingId} className="font-heading text-lg font-semibold">
        설정
      </h2>
      <AccountSection />
      <MembersSection />
      <AuthorSection />
      <McpSection />
      <RemoteSection />
    </section>
  );
}

function AuthorSection() {
  const headingId = useId();
  const author = useQuery({ queryKey: queryKeys.author, queryFn: getAuthor });

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 id={headingId} className="font-medium">
          작성자
        </h3>
        <p className="text-sm text-muted-foreground">변경 기록에 남는 이름과 이메일입니다. 이 PC의 앱 설정에 저장합니다.</p>
      </div>
      {author.isPending ? (
        <p className="text-sm text-muted-foreground">작성자 정보를 읽는 중입니다</p>
      ) : (
        <>
          {author.isError && (
            <p role="alert" className="text-sm text-destructive">
              작성자 정보를 읽지 못했습니다
            </p>
          )}
          <AuthorForm initial={author.data ?? null} />
        </>
      )}
    </section>
  );
}

type SaveResult = { status: "saved" } | { status: "failed"; error: AppError };

// Why: 처음 값만 받는다. 저장 뒤 ['author']를 다시 읽어도 입력란과 결과 문구를 덮어쓰지 않는다.
function AuthorForm({ initial }: { initial: Author | null }) {
  const id = useId();
  const queryClient = useQueryClient();
  const [name, setName] = useState(initial?.name ?? "");
  const [email, setEmail] = useState(initial?.email ?? "");
  const [pending, setPending] = useState(false);
  const [result, setResult] = useState<SaveResult | null>(null);

  const errorId = `${id}-error`;
  const error = result?.status === "failed" ? result.error : null;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setResult(null);
    try {
      await setAuthor(name, email);
      void queryClient.invalidateQueries({ queryKey: queryKeys.author });
      setResult({ status: "saved" });
    } catch (e) {
      setResult({ status: "failed", error: toAppError(e) });
    } finally {
      setPending(false);
    }
  }

  function edit(apply: (value: string) => void) {
    return (value: string) => {
      apply(value);
      setResult(null);
    };
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <AuthorFields
        name={name}
        email={email}
        onNameChange={edit(setName)}
        onEmailChange={edit(setEmail)}
        errorId={error?.code === "AUTHOR_INVALID" ? errorId : undefined}
      />
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <div className="flex items-center gap-3">
        <Button type="submit" disabled={pending}>
          저장
        </Button>
        <p role="status" className="text-sm text-muted-foreground">
          {result?.status === "saved" ? "저장했습니다" : ""}
        </p>
      </div>
    </form>
  );
}
