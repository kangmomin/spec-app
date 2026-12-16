import { Select as SelectPrimitive } from "@base-ui/react/select";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState } from "react";
import { SecretField } from "@/components/SecretField";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { queryKeys } from "@/lib/queryKeys";
import { shareErrorCode, shareErrorMessage, shareReadErrorDetail } from "./messages";
import { linkTargets, shareTargets, targetKey, targetLabel } from "./targets";
import type { LinkExpiry, ShareApi, ShareLink } from "./types";

type ShareLinksProps = {
  api: ShareApi;
  // Why: 프로젝트 id를 받아 프로젝트마다 목록 캐시를 나눈다.
  queryScope: string;
  onMyAccessChanged?: () => void;
  // Why: 웹은 페이지 제목(h1) 바로 아래라 절 제목을 h2로 쓴다.
  headingLevel?: 2 | 3;
};

type Item<T> = { value: T; label: string };

const EXPIRY_ITEMS: Item<LinkExpiry>[] = [
  { value: "7d", label: "7일" },
  { value: "30d", label: "30일" },
  { value: "never", label: "만료 없음" },
];

type LinkOp<T> = {
  op: "linkCreate" | "linkRevoke";
  call: () => Promise<T>;
  progress: string;
  apply: (result: T) => Promise<void>;
  failed?: (code: string) => void;
};

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

// Why: 서버 시각은 UTC다. 날짜는 보는 사람의 지역 날짜로 보인다.
function localDate(iso: string): string {
  const date = new Date(iso);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function expiryText(link: ShareLink): string {
  if (link.expired) return "만료됨";
  return link.expiresAt === null ? "만료 없음" : localDate(link.expiresAt);
}

// Why: 취소한 행의 버튼이 사라지면 포커스를 잃는다. 다음 행의 취소 버튼, 없으면 링크 만들기 버튼으로 옮긴다.
function nextRevokeTarget(before: ShareLink[], revokedId: string, after: ShareLink[]): string | null {
  const remaining = new Set(after.map((link) => link.id));
  const index = before.findIndex((link) => link.id === revokedId);
  return before.slice(index + 1).find((link) => remaining.has(link.id))?.id ?? null;
}

export function ShareLinks({ api, queryScope, onMyAccessChanged, headingLevel = 3 }: ShareLinksProps) {
  const id = useId();
  const headingId = `${id}-heading`;
  const errorId = `${id}-error`;
  const linksErrorId = `${id}-links-error`;
  const targetsErrorId = `${id}-targets-error`;
  const noTargetsId = `${id}-no-targets`;
  const queryClient = useQueryClient();
  const linksKey = [...queryKeys.share, queryScope, "links"];
  const links = useQuery({ queryKey: linksKey, queryFn: () => api.listLinks() });
  // Why: 사람 절과 같은 키·함수다. 두 절이 함께 있어도 대상 목록을 1번만 읽는다.
  const targets = useQuery({
    queryKey: [...queryKeys.share, queryScope, "targets"],
    queryFn: async () => shareTargets(await api.listTargets()),
  });

  const headingRef = useRef<HTMLHeadingElement>(null);
  const createRef = useRef<HTMLButtonElement>(null);
  const targetTriggerRef = useRef<HTMLButtonElement>(null);
  const revokeButtons = useRef(new Map<string, HTMLButtonElement>());
  // Why: 만들기와 취소는 같은 목록을 바꾼다. 한 번에 1건만 보낸다.
  const busyRef = useRef(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [expires, setExpires] = useState<LinkExpiry>("7d");
  // Why: 링크 주소의 원문은 만든 응답에만 있다. 다음 만들기·그 링크 취소·화면 이동 때 지운다.
  const [created, setCreated] = useState<{ linkId: string; url: string } | null>(null);
  const [focusTarget, setFocusTarget] = useState<{ linkId: string | null } | null>(null);

  const options = targets.isSuccess ? linkTargets(targets.data) : [];
  // Why: 다시 읽은 목록에 고른 대상이 없으면 첫 대상을 보이고 보낸다. 보이는 값과 보내는 값을 같게 둔다.
  const selected = options.find((o) => targetKey(o) === selectedKey) ?? options[0] ?? null;
  const noTargets = targets.isSuccess && options.length === 0;

  useEffect(() => {
    if (!focusTarget) return;
    const button = focusTarget.linkId ? revokeButtons.current.get(focusTarget.linkId) : undefined;
    (button ?? createRef.current)?.focus();
  }, [focusTarget]);

  async function run<T>(change: LinkOp<T>) {
    busyRef.current = true;
    setBusy(true);
    setError("");
    setNotice(change.progress);
    try {
      const result = await change.call();
      // Why: 앞선 오류 뒤 다시 읽기가 진행 중이면, 늦게 끝난 옛 목록이 이 결과를 덮는다.
      await queryClient.cancelQueries({ queryKey: linksKey });
      await change.apply(result);
    } catch (e) {
      const code = shareErrorCode(e);
      setNotice("");
      setError(shareErrorMessage(code, change.op));
      change.failed?.(code);
      if (code === "FORBIDDEN") {
        onMyAccessChanged?.();
        void links.refetch();
      }
      if (code === "NOT_FOUND" && change.op === "linkCreate") void targets.refetch();
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function create() {
    if (busyRef.current || !selected) return;
    const target = { type: selected.type, path: selected.path };
    setCreated(null);
    void run({
      op: "linkCreate",
      call: () => api.createLink(target, expires),
      progress: "링크를 만드는 중입니다",
      apply: async ({ link, url }) => {
        const current = queryClient.getQueryData<ShareLink[]>(linksKey);
        // Why: 서버 목록은 만든 순이다. 목록이 없으면(읽기 실패) 일부만 보이지 않게 다시 읽는다.
        if (current) queryClient.setQueryData(linksKey, [...current.filter((l) => l.id !== link.id), link]);
        else void queryClient.invalidateQueries({ queryKey: linksKey });
        setCreated({ linkId: link.id, url });
        setNotice("링크를 만들었습니다. 지금만 복사할 수 있습니다");
      },
    });
  }

  function revoke(link: ShareLink) {
    if (busyRef.current) return;
    const before = links.data ?? [];
    const forget = () => setCreated((current) => (current?.linkId === link.id ? null : current));
    void run({
      op: "linkRevoke",
      call: () => api.revokeLink(link.id),
      progress: "링크를 취소하는 중입니다",
      apply: async (next) => {
        queryClient.setQueryData(linksKey, next);
        forget();
        setNotice(`${targetLabel(link.target)} 링크를 취소했습니다`);
        setFocusTarget({ linkId: nextRevokeTarget(before, link.id, next) });
      },
      failed: (code) => {
        if (code !== "NOT_FOUND") return;
        forget();
        void links.refetch().then((result) => {
          // Why: 그 사이 다른 작업을 시작했으면 그 작업이 포커스를 정한다.
          if (busyRef.current) return;
          // Why: 이미 취소된 행은 다시 읽으면 사라진다. 다시 읽은 목록에서 다음 취소 버튼, 없으면 링크 만들기로 옮긴다.
          setFocusTarget({ linkId: result.isSuccess ? nextRevokeTarget(before, link.id, result.data) : null });
        });
      },
    });
  }

  function retryLinks() {
    if (links.isFetching) return;
    void links.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 절 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  function retryTargets() {
    if (targets.isFetching) return;
    void targets.refetch().then((result) => {
      if (result.isSuccess) targetTriggerRef.current?.focus();
    });
  }

  const readDetail = links.isError ? shareReadErrorDetail(shareErrorCode(links.error)) : null;
  const statusLines = [notice, links.isFetching && !links.isSuccess ? "링크 목록을 읽는 중입니다" : ""].filter(Boolean);
  const Heading = headingLevel === 2 ? "h2" : "h3";
  const targetItems: Item<string>[] = options.map((o) => ({ value: targetKey(o), label: o.label }));
  const createInactive = busy || selected === null;

  return (
    <section aria-labelledby={headingId} className="grid gap-4">
      <Heading ref={headingRef} id={headingId} tabIndex={-1} className="font-medium outline-none">
        공유 링크
      </Heading>
      <div className="flex flex-wrap items-end gap-3">
        <div className="grid justify-items-start gap-2">
          <Select
            items={targetItems}
            value={selected ? targetKey(selected) : null}
            onValueChange={(next) => {
              if (next !== null) setSelectedKey(next);
            }}
          >
            <SelectPrimitive.Label className="text-sm font-medium">링크 대상</SelectPrimitive.Label>
            <SelectTrigger ref={targetTriggerRef} className="w-72 max-w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {targetItems.map((item) => (
                <SelectItem key={item.value} value={item.value}>
                  {item.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="grid justify-items-start gap-2">
          <Select
            items={EXPIRY_ITEMS}
            value={expires}
            onValueChange={(next) => {
              if (next !== null) setExpires(next);
            }}
          >
            <SelectPrimitive.Label className="text-sm font-medium">만료</SelectPrimitive.Label>
            <SelectTrigger className="w-32">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {EXPIRY_ITEMS.map((item) => (
                <SelectItem key={item.value} value={item.value}>
                  {item.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <Button
          ref={createRef}
          type="button"
          aria-disabled={createInactive || undefined}
          aria-describedby={noTargets ? noTargetsId : undefined}
          onClick={create}
        >
          링크 만들기
        </Button>
      </div>
      {noTargets && (
        <p id={noTargetsId} className="text-sm text-muted-foreground">
          링크를 만들 수 있는 폴더·문서가 없습니다
        </p>
      )}
      {targets.isError && (
        <div>
          <Button
            type="button"
            variant="outline"
            aria-disabled={targets.isFetching || undefined}
            aria-describedby={targetsErrorId}
            onClick={retryTargets}
          >
            다시 시도
          </Button>
        </div>
      )}
      {created && <SecretField key={created.linkId} label="링크 주소" text={created.url} />}
      {links.isError && (
        <div>
          <Button
            type="button"
            variant="outline"
            aria-disabled={links.isFetching || undefined}
            aria-describedby={linksErrorId}
            onClick={retryLinks}
          >
            다시 시도
          </Button>
        </div>
      )}
      {links.data &&
        (links.data.length > 0 ? (
          <LinkTable
            idPrefix={id}
            headingId={headingId}
            links={links.data}
            busy={busy}
            revokeButtons={revokeButtons.current}
            onRevoke={revoke}
          />
        ) : (
          <p className="text-sm text-muted-foreground">만든 링크가 없습니다</p>
        ))}
      {/* Why: 진행·결과와 오류 영역은 절에 1개씩 처음부터 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
      <div role="status" className="grid min-h-5 gap-1 text-sm text-muted-foreground">
        {statusLines.map((line) => (
          <p key={line}>{line}</p>
        ))}
      </div>
      <div role="alert" className="grid gap-1 text-sm text-destructive">
        {error && <p id={errorId}>{error}</p>}
        {links.isError && (
          <p id={linksErrorId}>{readDetail ? `링크 목록을 읽지 못했습니다. ${readDetail}` : "링크 목록을 읽지 못했습니다"}</p>
        )}
        {targets.isError && <p id={targetsErrorId}>링크 대상 목록을 읽지 못했습니다</p>}
      </div>
    </section>
  );
}

type LinkTableProps = {
  idPrefix: string;
  headingId: string;
  links: ShareLink[];
  busy: boolean;
  revokeButtons: Map<string, HTMLButtonElement>;
  onRevoke: (link: ShareLink) => void;
};

function LinkTable({ idPrefix, headingId, links, busy, revokeButtons, onRevoke }: LinkTableProps) {
  return (
    <table aria-labelledby={headingId} className="w-full text-sm">
      <thead className="text-left text-muted-foreground">
        <tr>
          <th scope="col" className="py-1 font-medium">
            대상
          </th>
          <th scope="col" className="py-1 font-medium">
            권한
          </th>
          <th scope="col" className="py-1 font-medium">
            만료
          </th>
          <th scope="col" className="py-1 font-medium">
            <span className="sr-only">작업</span>
          </th>
        </tr>
      </thead>
      <tbody>
        {links.map((link) => {
          const targetId = `${idPrefix}-link-${link.id}`;
          return (
            <tr key={link.id} className="border-t align-middle">
              <th id={targetId} scope="row" className="py-2 pr-2 text-left font-normal break-all">
                {targetLabel(link.target)}
              </th>
              <td className="py-2 pr-2">읽기</td>
              <td className="py-2 pr-2">{expiryText(link)}</td>
              <td className="py-2 text-right">
                <Button
                  ref={(el: HTMLButtonElement | null) => {
                    if (el) revokeButtons.set(link.id, el);
                    else revokeButtons.delete(link.id);
                  }}
                  type="button"
                  variant="outline"
                  size="sm"
                  aria-disabled={busy || undefined}
                  // Why: 행마다 같은 `취소` 이름이다. 어느 링크를 취소하는지 행의 대상 칸으로 설명한다.
                  aria-describedby={targetId}
                  onClick={() => {
                    if (!busy) onRevoke(link);
                  }}
                >
                  취소
                </Button>
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}
