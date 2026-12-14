import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { getMcpStatus, setMcpEnabled, toAppError, type AppError, type McpStatus } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

const MIN_PORT = 1024;
const MAX_PORT = 65535;
// Why: Rust의 NAME_INVALID 문구와 같게 둔다. 호출 전 검사와 Rust 검사의 결과가 같은 문구로 보인다.
const PORT_RANGE_MESSAGE = "포트는 1024~65535 사이의 숫자입니다";
const WARNING =
  "이 PC의 다른 프로그램이 이 주소로 문서를 읽고, 바꾸고, 삭제하고, 변경을 기록할 수 있습니다. 연결 키는 없습니다.";

function parsePort(text: string): number | null {
  if (!/^\d+$/.test(text.trim())) return null;
  const port = Number(text.trim());
  return port >= MIN_PORT && port <= MAX_PORT ? port : null;
}

function statusText(status: McpStatus): string {
  if (status.running) return `실행 중: ${status.url}`;
  if (!status.enabled) return "꺼짐";
  return status.error ?? "켜져 있지만 실행 중이 아닙니다";
}

export function McpSection() {
  const headingId = useId();
  const warningId = useId();
  const status = useQuery({ queryKey: queryKeys.mcp, queryFn: getMcpStatus });

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 id={headingId} className="font-medium">
          AI 연결 (MCP)
        </h3>
        <p className="text-sm text-muted-foreground">
          Claude Code 같은 AI 도구가 이 앱에서 연 프로젝트의 문서를 읽고 바꿉니다. 앱이 실행 중일 때만 동작합니다.
        </p>
      </div>
      {status.isPending ? (
        <>
          <p className="text-sm text-muted-foreground">AI 연결 상태를 읽는 중입니다</p>
          <Warning id={warningId} />
        </>
      ) : status.isError ? (
        <>
          <p role="alert" className="text-sm text-destructive">
            AI 연결 상태를 읽지 못했습니다
          </p>
          <Warning id={warningId} />
        </>
      ) : (
        <McpForm status={status.data} warningId={warningId} />
      )}
    </section>
  );
}

function Warning({ id }: { id: string }) {
  return (
    <p id={id} className="rounded-lg border border-amber-600/40 bg-amber-500/5 p-3 text-sm">
      {WARNING}
    </p>
  );
}

type Action = "toggle" | "port";
type Outcome = { action: Action; error: AppError | null };

function McpForm({ status, warningId }: { status: McpStatus; warningId: string }) {
  const id = useId();
  const queryClient = useQueryClient();
  // Why: 처음 값만 받는다. 켜기·끄기 뒤 상태를 다시 받아도 입력 중인 포트를 덮어쓰지 않는다.
  const [portText, setPortText] = useState(String(status.port));
  const [portError, setPortError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);

  const statusId = `${id}-status`;
  const portErrorId = `${id}-port-error`;
  const error = outcome?.error ?? null;
  const shownPortError = portError ?? (error?.code === "NAME_INVALID" ? error.message : null);
  const otherError = error?.code === "NAME_INVALID" ? null : error;
  // Why: 포트는 저장되어도 서버를 시작하지 못할 수 있다. 그때는 상태 문구가 오류를 알린다.
  const portApplied = outcome?.action === "port" && outcome.error === null && !status.error;
  const failedToStart = status.enabled && !status.running;

  async function run(action: Action, enabled: boolean, port: number | null) {
    if (busy) return;
    setBusy(true);
    setOutcome(null);
    try {
      queryClient.setQueryData(queryKeys.mcp, await setMcpEnabled(enabled, port));
      setOutcome({ action, error: null });
    } catch (e) {
      setOutcome({ action, error: toAppError(e) });
      // Why: Rust는 설정 저장에 실패해도 끄기를 먼저 실행한다. 화면이 실제 실행 상태를 보여 주도록 다시 읽는다.
      void queryClient.invalidateQueries({ queryKey: queryKeys.mcp });
    } finally {
      setBusy(false);
    }
  }

  function apply(event: FormEvent) {
    event.preventDefault();
    const port = parsePort(portText);
    if (port === null) {
      setPortError(PORT_RANGE_MESSAGE);
      return;
    }
    void run("port", status.enabled, port);
  }

  return (
    <div className="grid gap-4">
      <div className="grid gap-1">
        <div className="flex items-center gap-2">
          {/* Why: disabled로 바꾸면 키보드로 누른 직후 포커스를 잃는다. 호출 중에는 aria-disabled로 알리고 변경을 무시한다. */}
          <input
            id={`${id}-enabled`}
            type="checkbox"
            checked={status.enabled}
            aria-disabled={busy || undefined}
            aria-describedby={warningId}
            onChange={() => {
              if (!busy) void run("toggle", !status.enabled, null);
            }}
            className="size-4 rounded-sm accent-primary outline-none focus-visible:ring-3 focus-visible:ring-ring/50 aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
          />
          <Label htmlFor={`${id}-enabled`}>AI 연결 사용</Label>
        </div>
        <p id={statusId} role="status" className={failedToStart ? "text-sm text-destructive" : "text-sm text-muted-foreground"}>
          {statusText(status)}
        </p>
        {otherError && (
          <p role="alert" className="text-sm text-destructive">
            {otherError.message}
          </p>
        )}
      </div>

      <form className="grid gap-2" onSubmit={apply}>
        <Label htmlFor={`${id}-port`}>포트</Label>
        <div className="flex items-center gap-3">
          <Input
            id={`${id}-port`}
            value={portText}
            onChange={(e) => {
              setPortText(e.target.value);
              setPortError(null);
              setOutcome(null);
            }}
            inputMode="numeric"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={shownPortError ? true : undefined}
            aria-describedby={shownPortError ? portErrorId : failedToStart ? statusId : undefined}
            className="w-28"
          />
          <Button type="submit" disabled={busy} focusableWhenDisabled className="data-disabled:opacity-50">
            적용
          </Button>
          <p role="status" className="text-sm text-muted-foreground">
            {portApplied ? "적용했습니다" : ""}
          </p>
        </div>
        {shownPortError && (
          <p id={portErrorId} role="alert" className="text-sm text-destructive">
            {shownPortError}
          </p>
        )}
      </form>

      <Warning id={warningId} />

      <CopyBlock
        key={`command-${status.url}`}
        label="Claude Code 등록 명령"
        text={`claude mcp add --transport http spec-app ${status.url}`}
      />
      <CopyBlock
        key={`json-${status.url}`}
        label="설정 JSON"
        text={JSON.stringify({ mcpServers: { "spec-app": { type: "http", url: status.url } } })}
      />
    </div>
  );
}

// Why: key로 text마다 새로 그린다. 주소가 바뀌면 이전 주소의 복사 결과 문구를 지운다.
export function CopyBlock({ label, text }: { label: string; text: string }) {
  const labelId = useId();
  const [copied, setCopied] = useState<"done" | "failed" | null>(null);

  async function copy() {
    setCopied(null);
    try {
      await navigator.clipboard.writeText(text);
      setCopied("done");
    } catch {
      setCopied("failed");
    }
  }

  return (
    <div role="group" aria-labelledby={labelId} className="grid gap-1.5">
      <p id={labelId} className="text-sm font-medium">
        {label}
      </p>
      <div className="flex items-start gap-2">
        <pre className="min-w-0 flex-1 rounded-lg bg-muted px-3 py-2 font-mono text-sm break-all whitespace-pre-wrap">
          {text}
        </pre>
        <Button type="button" variant="outline" onClick={() => void copy()}>
          복사
        </Button>
      </div>
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {copied === "done" ? "복사했습니다" : copied === "failed" ? "복사하지 못했습니다" : ""}
      </p>
    </div>
  );
}
