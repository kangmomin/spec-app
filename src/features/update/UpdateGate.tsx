import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";
import { useEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { Button } from "@/components/ui/button";
import { updateEnabled } from "@/lib/ipc";

const CHECK_TIMEOUT_MS = 5_000;
const FAILED_TEXT = "업데이트하지 못했습니다. 다음에 앱을 시작할 때 다시 시도합니다";

type Download = { version: string; received: number; total: number | null };

type Gate =
  | { step: "starting" }
  | { step: "checking" }
  | { step: "installing"; download: Download }
  | { step: "done"; failed: boolean };

export function UpdateGate({ children }: { children: ReactNode }) {
  const [gate, setGate] = useState<Gate>({ step: "starting" });
  // Why: StrictMode가 effect를 다시 실행해도 확인·설치는 1번이어야 한다. cleanup에서 취소하면 첫 실행 결과를 잃는다.
  const started = useRef(false);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    void runUpdate(setGate);
  }, []);

  if (gate.step === "starting") return null;

  if (gate.step === "checking") {
    return (
      <GateScreen>
        <p role="status">업데이트를 확인하는 중입니다</p>
      </GateScreen>
    );
  }

  if (gate.step === "installing") {
    const { version, received, total } = gate.download;
    return (
      <GateScreen>
        <p role="status">{`새 버전 ${version}을 설치하는 중입니다`}</p>
        <progress
          aria-label="내려받기 진행률"
          className="h-2 w-64 accent-primary"
          value={total === null ? undefined : received}
          max={total ?? undefined}
        />
      </GateScreen>
    );
  }

  return (
    <>
      {children}
      {gate.failed && (
        // Why: 변경 기록 알림(오른쪽 아래)과 겹치지 않게 그 위에 둔다.
        <div className="fixed right-4 bottom-16 z-50 flex max-w-sm items-start gap-2 rounded-lg border bg-background p-3 text-sm text-foreground shadow-md">
          <p role="alert" className="flex-1">
            {FAILED_TEXT}
          </p>
          <Button variant="ghost" size="sm" onClick={() => setGate({ step: "done", failed: false })}>
            닫기
          </Button>
        </div>
      )}
    </>
  );
}

function GateScreen({ children }: { children: ReactNode }) {
  return (
    <main className="flex h-screen flex-col items-center justify-center gap-3 bg-background p-6 text-sm text-foreground">
      {children}
    </main>
  );
}

async function runUpdate(setGate: Dispatch<SetStateAction<Gate>>) {
  const enabled = await updateEnabled().catch(() => false);
  if (!enabled) return setGate({ step: "done", failed: false });

  setGate({ step: "checking" });
  const update = await checkWithin(CHECK_TIMEOUT_MS);
  if (!update) return setGate({ step: "done", failed: false });

  setGate({ step: "installing", download: { version: update.version, received: 0, total: null } });
  try {
    // Why: Windows 설치는 성공하면 앱을 끝낸다. 앱이 계속 실행되면 주 화면을 보여야 화면이 멈추지 않는다.
    await update.downloadAndInstall((event) => setGate((prev) => withProgress(prev, event)));
    setGate({ step: "done", failed: false });
  } catch {
    setGate({ step: "done", failed: true });
  }
}

// Why: check의 timeout은 Rust 요청에만 걸린다. 화면이 5초 뒤에 반드시 주 화면으로 가도록 타이머를 함께 둔다.
function checkWithin(ms: number): Promise<Update | null> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), ms);
    void check({ timeout: ms })
      .catch(() => null)
      .then((update) => {
        clearTimeout(timer);
        resolve(update);
      });
  });
}

function withProgress(gate: Gate, event: DownloadEvent): Gate {
  if (gate.step !== "installing") return gate;
  const { download } = gate;
  if (event.event === "Started") {
    return { ...gate, download: { ...download, total: event.data.contentLength || null } };
  }
  if (event.event === "Progress") {
    return { ...gate, download: { ...download, received: download.received + event.data.chunkLength } };
  }
  return gate;
}
