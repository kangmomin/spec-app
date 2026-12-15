import { Select as SelectPrimitive } from "@base-ui/react/select";
import { useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ROLE_LABEL } from "@/features/server/roles";
import { useServerLinkValue } from "@/features/server/useServerLink";
import {
  inviteMember,
  listMembers,
  refreshServerLink,
  removeMember,
  setMemberRole,
  toAppError,
  type AppError,
  type Member,
  type Role,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

type RoleItem = { value: Role; label: string };

function items(roles: Role[]): RoleItem[] {
  return roles.map((value) => ({ value, label: ROLE_LABEL[value] }));
}

// Why: admin은 admin을 줄 수 없다(서버가 403으로 거부한다). 화면은 고를 수 있는 역할만 보인다.
function assignableRoles(myRole: Role): Role[] {
  return myRole === "owner" ? ["admin", "editor", "viewer"] : ["editor", "viewer"];
}

const ALL_ITEMS = items(["admin", "editor", "viewer"]);

function isManager(role: Role | null): role is "owner" | "admin" {
  return role === "owner" || role === "admin";
}

export function MembersSection() {
  const link = useServerLinkValue();
  const myRole = link?.role ?? null;
  const visible = isManager(myRole);
  const members = useQuery({ queryKey: queryKeys.members, queryFn: listMembers, enabled: visible });

  if (!isManager(myRole)) return null;
  // Why: 제목과 표를 함께 보인다. 제목만 먼저 보이면 화면 읽기 프로그램이 빈 절을 읽는다.
  if (members.isPending) return <p className="text-sm text-muted-foreground">서버 프로젝트 멤버를 읽는 중입니다</p>;
  return <MembersBody myRole={myRole} members={members} />;
}

function MembersBody({ myRole, members }: { myRole: "owner" | "admin"; members: UseQueryResult<Member[]> }) {
  const headingId = useId();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);

  // Why: 바뀐 행이 나이면 내 권한이 바뀌었을 수 있다. 서버에서 다시 확인해 읽기 전용 판정을 맞춘다.
  async function apply(change: () => Promise<Member[]>, isMe: boolean) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      queryClient.setQueryData(queryKeys.members, await change());
      if (isMe) {
        const link = await refreshServerLink();
        queryClient.setQueryData(queryKeys.serverLink, link);
      }
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 id={headingId} className="font-medium">
          서버 프로젝트 멤버
        </h3>
        <p className="text-sm text-muted-foreground">
          이 프로젝트를 함께 쓰는 사람입니다. 여기서는 프로젝트 전체 대상으로만 초대하고 역할을 바꿀 수 있습니다.
        </p>
      </div>
      {members.isError && (
        <div className="grid justify-items-start gap-2">
          <p role="alert" className="text-sm text-destructive">
            멤버 목록을 읽지 못했습니다. {toAppError(members.error).message}
          </p>
          <Button
            type="button"
            variant="outline"
            aria-disabled={members.isFetching || undefined}
            onClick={() => {
              if (!members.isFetching) void members.refetch();
            }}
          >
            다시 시도
          </Button>
        </div>
      )}
      {members.data && (
        <MemberTable
          myRole={myRole}
          members={members.data}
          busy={busy}
          onRoleChange={(member, role) => void apply(() => setMemberRole(member.id, role), member.isMe)}
          onRemove={(member) => void apply(() => removeMember(member.id), member.isMe)}
        />
      )}
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <InviteForm myRole={myRole} />
    </section>
  );
}

type MemberTableProps = {
  myRole: "owner" | "admin";
  members: Member[];
  busy: boolean;
  onRoleChange: (member: Member, role: Role) => void;
  onRemove: (member: Member) => void;
};

function MemberTable({ myRole, members, busy, onRoleChange, onRemove }: MemberTableProps) {
  const reasonId = useId();
  // Why: admin은 다른 admin(자신 포함)을 바꾸거나 제거할 수 없다(서버 규칙). 이유를 한 곳에 적고 연결한다.
  const lockedForAdmin = (member: Member) => myRole === "admin" && member.target.type === "project" && member.role === "admin";
  const anyLocked = members.some(lockedForAdmin);

  return (
    <div className="grid gap-2">
      <table className="w-full text-sm">
        <thead className="text-left text-muted-foreground">
          <tr>
            <th scope="col" className="py-1 font-medium">
              사람
            </th>
            <th scope="col" className="py-1 font-medium">
              역할
            </th>
            <th scope="col" className="py-1 font-medium">
              대상
            </th>
            <th scope="col" className="py-1 font-medium">
              <span className="sr-only">작업</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {members.map((member) => {
            const locked = lockedForAdmin(member);
            const owner = member.role === "owner";
            const name = member.isMe ? "나" : member.email;
            return (
              <tr key={member.id} className="border-t align-middle">
                <td className="py-2 pr-2 break-all">
                  {name}
                  {member.pending && <span className="ml-2 text-xs text-muted-foreground">초대 대기</span>}
                </td>
                <td className="py-2 pr-2">
                  {owner || member.target.type !== "project" ? (
                    ROLE_LABEL[member.role]
                  ) : (
                    <Select
                      items={locked ? ALL_ITEMS : items(assignableRoles(myRole))}
                      value={member.role}
                      disabled={locked}
                      onValueChange={(next) => {
                        if (next !== null && next !== member.role) onRoleChange(member, next);
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        aria-label={`${name} 역할`}
                        aria-describedby={locked ? reasonId : undefined}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {(locked ? ALL_ITEMS : items(assignableRoles(myRole))).map((item) => (
                          <SelectItem key={item.value} value={item.value}>
                            {item.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </td>
                <td className="py-2 pr-2 break-all">
                  {member.target.type === "project" ? "프로젝트 전체" : member.target.path}
                </td>
                <td className="py-2 text-right">
                  {!owner && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      aria-disabled={locked || busy || undefined}
                      aria-describedby={locked ? reasonId : undefined}
                      onClick={() => {
                        if (!locked && !busy) onRemove(member);
                      }}
                    >
                      제거
                    </Button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {anyLocked && (
        <p id={reasonId} className="text-xs text-muted-foreground">
          관리자는 다른 관리자의 역할을 바꾸거나 제거할 수 없습니다. 소유자에게 요청하십시오
        </p>
      )}
    </div>
  );
}

function InviteForm({ myRole }: { myRole: "owner" | "admin" }) {
  const id = useId();
  const errorId = `${id}-error`;
  const queryClient = useQueryClient();
  const roles = items(assignableRoles(myRole));
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("editor");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<AppError | null>(null);
  const [notice, setNotice] = useState("");
  const emailError = error?.code === "INVALID_INPUT";

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setError(null);
    setNotice("");
    const invited = email.trim();
    try {
      const members = await inviteMember(invited, role);
      queryClient.setQueryData(queryKeys.members, members);
      setEmail("");
      setNotice("초대했습니다");
      const me = members.some((m) => m.isMe && m.email.toLowerCase() === invited.toLowerCase());
      if (me) queryClient.setQueryData(queryKeys.serverLink, await refreshServerLink());
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-3" onSubmit={(e) => void submit(e)}>
      <div className="grid gap-2">
        <Label htmlFor={`${id}-email`}>이메일</Label>
        <Input
          id={`${id}-email`}
          value={email}
          onChange={(e) => {
            setEmail(e.target.value);
            setError(null);
            setNotice("");
          }}
          inputMode="email"
          autoComplete="off"
          spellCheck={false}
          aria-invalid={emailError || undefined}
          aria-describedby={emailError ? errorId : undefined}
        />
      </div>
      <div className="grid gap-2">
        <Select
          items={roles}
          value={role}
          onValueChange={(next) => {
            if (next !== null) setRole(next);
          }}
        >
          <SelectPrimitive.Label className="text-sm font-medium">역할</SelectPrimitive.Label>
          <SelectTrigger className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {roles.map((item) => (
              <SelectItem key={item.value} value={item.value}>
                {item.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <div className="flex items-center gap-3">
        <Button type="submit" aria-disabled={pending || undefined}>
          초대
        </Button>
        <p role="status" className="text-sm text-muted-foreground">
          {notice}
        </p>
      </div>
    </form>
  );
}
