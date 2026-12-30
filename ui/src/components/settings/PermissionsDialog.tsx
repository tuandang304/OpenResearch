import { useQuery, useQueryClient } from "@tanstack/react-query";
import { X } from "lucide-react";
import { useRef, useState, type FormEvent } from "react";

import type { ChatPermissions, PermissionList, PermissionScope, PermissionScopeView } from "@/api/api";
import type { DialogContentProps } from "@/components/ui/dialogs";
import { ltr } from "@/utils/i18n";
import { m } from "@/paraglide/messages.js";
import { useWorkspace } from "@/hooks/useWorkspace";
import { Badge, Button, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, IconButton, Input, LoadingRow, SEGMENTED_CLASS_NAME, Spinner, Tooltip } from "@/components/ui";
import { cn } from "@/components/ui/cn";

const SCOPES: PermissionScope[] = ["user", "project", "local"];
const LISTS: PermissionList[] = ["allow", "ask", "deny"];

const SCOPE_LABELS: Record<PermissionScope, () => string> = {
  user: () => m.permissions_scope_user(),
  project: () => m.permissions_scope_project(),
  local: () => m.permissions_scope_local(),
};

const SCOPE_HINTS: Record<PermissionScope, () => string> = {
  user: () => m.permissions_scope_user_hint(),
  project: () => m.permissions_scope_project_hint(),
  local: () => m.permissions_scope_local_hint(),
};

const LIST_LABELS: Record<PermissionList, () => string> = {
  allow: () => m.permissions_list_allow(),
  ask: () => m.permissions_list_ask(),
  deny: () => m.permissions_list_deny(),
};

type Applied = "live" | "restart" | "nextStart";

const APPLIED_LABELS: Record<Applied, () => string> = {
  live: () => m.permissions_applied_live(),
  restart: () => m.permissions_applied_restart(),
  nextStart: () => m.permissions_applied_next_start(),
};

export function PermissionsDialog({ cancel, sessionId }: DialogContentProps<void> & { sessionId: string }) {
  const workspace = useWorkspace();
  const queryClient = useQueryClient();
  const queryKey = ["chatPermissions", workspace.identity, sessionId];
  const permissions = useQuery({
    queryKey,
    queryFn: ({ signal }) => workspace.api.getChatPermissions(sessionId, signal),
    staleTime: 0,
  });
  const [scope, setScope] = useState<PermissionScope>("user");
  const [list, setList] = useState<PermissionList>("allow");
  const [rule, setRule] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [applied, setApplied] = useState<Applied | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const view = permissions.data?.scopes.find((entry) => entry.scope === scope);

  async function edit(target: PermissionList, value: string, add: boolean) {
    if (busy) return;
    setBusy(true);
    setError(null);
    setApplied(null);
    try {
      const result = await workspace.api.editChatPermission(sessionId, { scope, list: target, rule: value, add });
      queryClient.setQueryData<ChatPermissions>(queryKey, result.permissions);
      setApplied(result.applied);
      if (add) setRule("");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (rule.trim()) void edit(list, rule.trim(), true);
  }

  return (
    <DialogContent initialFocus={inputRef} className="flex max-h-[calc(100vh-2.5rem)] w-150 flex-col gap-4">
      <DialogHeader>
        <DialogTitle>{m.permissions_title()}</DialogTitle>
        <DialogDescription>{m.permissions_description()}</DialogDescription>
      </DialogHeader>
      <div className={cn(SEGMENTED_CLASS_NAME, "flex w-full")} role="group" aria-label={m.permissions_scope_label()}>
        {SCOPES.map((id) => (
          <button
            key={id}
            type="button"
            aria-pressed={scope === id}
            className={cn("flex-1 justify-center", scope === id && "active")}
            onClick={() => { setScope(id); setApplied(null); setError(null); }}
          >
            {SCOPE_LABELS[id]()}
          </button>
        ))}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {permissions.isPending ? (
          <LoadingRow><Spinner /> {m.permissions_loading()}</LoadingRow>
        ) : permissions.error ? (
          <p className="m-0 text-base text-accent-red" role="alert">{permissions.error.message}</p>
        ) : view ? (
          <ScopeRules view={view} busy={busy} onRemove={(target, value) => void edit(target, value, false)} />
        ) : null}
      </div>
      <form className="flex flex-col gap-2" onSubmit={submit}>
        <div className="flex items-center gap-2">
          <div className={SEGMENTED_CLASS_NAME} role="group" aria-label={m.permissions_list_label()}>
            {LISTS.map((id) => (
              <button key={id} type="button" aria-pressed={list === id} className={cn(list === id && "active")} onClick={() => setList(id)}>
                {LIST_LABELS[id]()}
              </button>
            ))}
          </div>
          <Input
            ref={inputRef}
            className="min-w-0 flex-1 font-mono"
            value={rule}
            onChange={(event) => setRule(event.target.value)}
            placeholder="Bash(orx exp run:*)"
            aria-label={m.permissions_rule_label()}
            disabled={busy || !!view?.error}
          />
          <Button type="submit" size="small" variant="primary" disabled={busy || !rule.trim() || !!view?.error}>
            {m.permissions_add()}
          </Button>
        </div>
        {error && <p className="m-0 text-sm text-accent-red wrap-anywhere" role="alert">{error}</p>}
        {applied && !error && <p className="m-0 text-sm text-subtext" role="status">{APPLIED_LABELS[applied]()}</p>}
      </form>
      <DialogFooter>
        <Button size="small" onClick={cancel}>{m.permissions_done()}</Button>
      </DialogFooter>
    </DialogContent>
  );
}

function ScopeRules({ view, busy, onRemove }: {
  view: PermissionScopeView;
  busy: boolean;
  onRemove: (list: PermissionList, rule: string) => void;
}) {
  const empty = LISTS.every((list) => view[list].length === 0);
  return (
    <div className="flex flex-col gap-3">
      <div className="text-sm text-subtext">
        <div>{SCOPE_HINTS[view.scope]()}</div>
        {view.path && <div className="wrap-anywhere">{m.permissions_file({ path: ltr(view.path) })}</div>}
        {view.target && <div className="wrap-anywhere">{m.permissions_link_target({ path: ltr(view.target) })}</div>}
      </div>
      {view.error ? (
        <p className="m-0 text-base text-accent-red wrap-anywhere" role="alert">{view.error}</p>
      ) : empty ? (
        <p className="m-0 text-base text-subtext">{view.exists ? m.permissions_empty() : m.permissions_no_file()}</p>
      ) : (
        LISTS.filter((list) => view[list].length > 0).map((list) => (
          <section key={list} aria-label={LIST_LABELS[list]()} className="flex flex-col gap-1">
            <h3 className="m-0 text-sm font-medium text-subtext">{LIST_LABELS[list]()}</h3>
            <ul className="m-0 flex list-none flex-col gap-1 p-0">
              {view[list].map((rule) => (
                <li key={rule} className="flex items-center gap-2 rounded-md border border-border-variant bg-surface px-2.5 py-1">
                  <code className="min-w-0 flex-1 font-mono text-sm text-text wrap-anywhere">{rule}</code>
                  {list !== "deny" && view.overridden.includes(rule) && (
                    <Badge size="small" variant="warning">{m.permissions_overridden()}</Badge>
                  )}
                  <Tooltip interactive content={m.permissions_remove({ rule })}>
                    <IconButton size="small" aria-label={m.permissions_remove({ rule })} disabled={busy} onClick={() => onRemove(list, rule)}>
                      <X size={14} aria-hidden="true" />
                    </IconButton>
                  </Tooltip>
                </li>
              ))}
            </ul>
          </section>
        ))
      )}
    </div>
  );
}
