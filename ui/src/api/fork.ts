import type { ChatSession, ComputeTargetId, HarnessId } from "./api";
import type { WorkspaceClient } from "./client";
import type { Requests } from "./requests";

export type PermissionScope = "user" | "project" | "local";
export type PermissionList = "allow" | "deny" | "ask";

export interface PermissionScopeView {
  scope: PermissionScope;
  path: string;
  target?: string;
  exists: boolean;
  allow: string[];
  deny: string[];
  ask: string[];
  overridden: string[];
  error?: string;
}

export interface ChatPermissions {
  scopes: PermissionScopeView[];
  running: boolean;
}

export interface PermissionRuleEdit {
  scope: PermissionScope;
  list: PermissionList;
  rule: string;
  add: boolean;
}

// --- fork: harness routing, quotas, compute prices ------------------

/** Continue a turn on another harness when its own runs out of usage. An empty
 * `order` tries every other chat harness in registry order. */
export interface HarnessFailover {
  enabled: boolean;
  order: HarnessId[];
}

export interface ComputeRoutingSettings {
  enabled: boolean;
  /** Backends the user kept out of per-run routing. */
  excluded: ComputeTargetId[];
}

export interface ProviderBalance {
  amount: number;
  /** `CU` (Colab compute units) or `USD`. */
  unit: string;
  usd: number | null;
  burningPerHour: number | null;
}

export interface ProviderSpend {
  meteredUsd: number | null;
  billedUsd: number | null;
  creditsUsd: number | null;
}

export interface ProviderOffer {
  flavor: string;
  gpu: string | null;
  gpuCount: number;
  vramGb: number | null;
  usdPerHour: number | null;
  unitsPerHour: number | null;
  runwayHours: number | null;
  available: boolean | null;
  estimated: boolean;
  host: string | null;
}

export interface ProviderPrices {
  id: ComputeTargetId;
  configured: boolean;
  billing: "credits" | "usage" | "own" | "tokens";
  balance: ProviderBalance | null;
  spend: ProviderSpend | null;
  offers: ProviderOffer[];
  note: string | null;
  error: string | null;
}

export interface CrossHarnessSettings {
  enabled: boolean;
  /** Harnesses the user turned off for review. */
  excluded: HarnessId[];
}

/** Limits on one harness for the helper chats agents create (`orx agent spawn`). */
export interface DelegationRule {
  harness: HarnessId;
  /** Whether helper chats may run on this harness. */
  allowed: boolean;
  /** Models helper chats may use; empty = any model. */
  models: string[];
  /** Used when the agent names no model or one it may not use. */
  defaultModel?: string;
  /** Effort every helper chat here runs at; absent = the agent's choice. */
  effort?: string;
  /** Claude Code only: the model its own built-in subagents use. */
  subagentModel?: string;
}

/** Settings → Harnesses → Sub-agent limits. A harness with no rule is allowed
 * with no model or effort limits. */
export interface DelegationPolicy {
  enabled: boolean;
  harnesses: DelegationRule[];
}

// Fork-owned compute settings (Colab, GCP, Kaggle).
export * from "@/features/fork/computeApi";
import type { CheckpointSettings, ColabSettings, DriveStorageSettings, DriveStorageUpdate, GcpSettings, GcpSettingsUpdate, KaggleLiveKernel, KaggleSettings, NewKaggleAccount } from "@/features/fork/computeApi";

export interface DiagnosticReport {
  backend: string;
  ready: boolean;
  checkedAt: number;
  version: string;
  executable: string;
  buildChannel: string;
  checks: { id: string; status: "pass" | "fail"; message: string; action: string | null }[];
}

type Get = <T>(url: string, signal?: AbortSignal) => Promise<T>;
type Post = <T>(url: string, body?: unknown) => Promise<T>;

/** arXiv and Semantic Scholar toggles; `/api/settings/lit-sources` keeps upstream's shape. */
export type ForkLitSourcesSettings = Record<"arxiv" | "semanticscholar", boolean>;

/** The fork's research endpoints, spread into each workspace's API. */
function createResearchApi(get: Get, post: Post) {
  return {
    diagnoseCompute: (backend: string) =>
      post<DiagnosticReport>(`/api/settings/compute/doctor/${encodeURIComponent(backend)}`),
    getForkLitSources: (signal?: AbortSignal) =>
      get<ForkLitSourcesSettings>("/api/settings/fork-lit-sources", signal),
    setForkLitSources: (body: ForkLitSourcesSettings) =>
      post<ForkLitSourcesSettings>("/api/settings/fork-lit-sources", body),
  };
}

function createForkComputeApi(get: Get, post: Post) {
  const getGcpSettings = (signal?: AbortSignal) => get<GcpSettings>("/api/settings/gcp", signal);

  const saveGcpSettings = (update: GcpSettingsUpdate) =>
    post<GcpSettings>("/api/settings/gcp", update);

  const stopGcpInstance = (zone: string, name: string) =>
    post<{ ok: true }>("/api/settings/gcp/instances/stop", { zone, name });

  const getCheckpointSettings = (signal?: AbortSignal) =>
    get<CheckpointSettings>("/api/settings/checkpoints", signal);

  /** An empty `remote` turns checkpoint storage off. */
  const saveCheckpointSettings = (remote: string, intervalMinutes?: number) =>
    post<CheckpointSettings>("/api/settings/checkpoints", { remote, intervalMinutes });

  const getDriveStorageSettings = (signal?: AbortSignal) =>
    get<DriveStorageSettings>("/api/settings/drive-storage", signal);

  const saveDriveStorageSettings = (update: DriveStorageUpdate) =>
    post<DriveStorageSettings>("/api/settings/drive-storage", update);

  const getColabSettings = (signal?: AbortSignal, fresh = false) =>
    get<ColabSettings>(fresh ? "/api/settings/colab?fresh=true" : "/api/settings/colab", signal);

  const stopColabRuntime = (endpoint: string, account?: string) =>
    post<{ ok: true }>("/api/settings/colab/runtimes/stop", { endpoint, account });

  /** Starts the Colab CLI's sign-in for a new account; `url` is Google's page. */
  const startColabLogin = () =>
    post<{ id: string; url: string }>("/api/settings/colab/accounts/login", {});

  const finishColabLogin = (id: string, code: string) =>
    post<ColabSettings>("/api/settings/colab/accounts/login/finish", { id, code });

  const cancelColabLogin = (id: string) =>
    post<{ ok: true }>("/api/settings/colab/accounts/login/cancel", { id });

  const importColabAccount = () =>
    post<ColabSettings>("/api/settings/colab/accounts/import", {});

  const setColabActiveAccount = (account: string) =>
    post<ColabSettings>("/api/settings/colab/accounts/active", { account });

  const pauseColabAccount = (account: string, paused: boolean) =>
    post<ColabSettings>("/api/settings/colab/accounts/pause", { account, paused });

  const removeColabAccount = (account: string) =>
    post<ColabSettings>("/api/settings/colab/accounts/remove", { account });

  const getKaggleLiveKernels = (signal?: AbortSignal, fresh = false) =>
    get<{ kernels: KaggleLiveKernel[] }>(fresh ? "/api/settings/kaggle/kernels?fresh=true" : "/api/settings/kaggle/kernels", signal)
      .then((r) => r.kernels);

  const getKaggleSettings = (signal?: AbortSignal, fresh = false) =>
    get<KaggleSettings>(fresh ? "/api/settings/kaggle?fresh=true" : "/api/settings/kaggle", signal);

  const addKaggleAccount = (account: NewKaggleAccount) =>
    post<KaggleSettings>("/api/settings/kaggle/accounts", account);

  const importKaggleAccount = () =>
    post<KaggleSettings>("/api/settings/kaggle/accounts/import", {});

  const setKaggleActiveAccount = (username: string) =>
    post<KaggleSettings>("/api/settings/kaggle/accounts/active", { username });

  const removeKaggleAccount = (username: string) =>
    post<KaggleSettings>("/api/settings/kaggle/accounts/remove", { username });

  return {
    getGcpSettings,
    saveGcpSettings,
    stopGcpInstance,
    getCheckpointSettings,
    saveCheckpointSettings,
    getDriveStorageSettings,
    saveDriveStorageSettings,
    getColabSettings,
    stopColabRuntime,
    startColabLogin,
    finishColabLogin,
    cancelColabLogin,
    importColabAccount,
    setColabActiveAccount,
    pauseColabAccount,
    removeColabAccount,
    getKaggleLiveKernels,
    getKaggleSettings,
    addKaggleAccount,
    importKaggleAccount,
    setKaggleActiveAccount,
    removeKaggleAccount,
  };
}

export const artifactUrlPrefix = (projectId: string) => `/api/projects/${projectId}/files/file?`;
export const isArtifactUrl = (url: string) => /^\/api\/projects\/[^/]+\/files\/file\?/.test(url);


export function createForkApi(client: WorkspaceClient, { read, writeJson, call }: Requests) {
  // The fork's routes are not in the generated command table, so they read untyped JSON.
  const get = <T>(url: string, signal?: AbortSignal) => client.request(url, { signal }).then((r) => read(r) as Promise<T>);
  const post = <T>(url: string, body?: unknown) => writeJson("POST", url, body).then((r) => read(r) as Promise<T>);
  const getChatPermissions = (sessionId: string, signal?: AbortSignal) =>
    get<ChatPermissions>(`/api/chat/sessions/${encodeURIComponent(sessionId)}/permissions`, signal);
  const editChatPermission = (sessionId: string, edit: PermissionRuleEdit) =>
    post<{ applied: "live" | "restart" | "nextStart"; permissions: ChatPermissions }>(
      `/api/chat/sessions/${encodeURIComponent(sessionId)}/permissions`,
      edit,
    );
  const getComputeRoutingSettings = (signal?: AbortSignal) =>
    get<ComputeRoutingSettings>("/api/settings/compute-routing", signal);

  const getComputePrices = (signal?: AbortSignal, fresh = false) =>
    get<{ providers: ProviderPrices[] }>(
      fresh ? "/api/settings/compute/prices?fresh=true" : "/api/settings/compute/prices",
      signal,
    );

  const setComputeRoutingSettings = (update: { enabled?: boolean; excluded?: ComputeTargetId[] }) =>
    post<ComputeRoutingSettings>("/api/settings/compute-routing", update);

  const getCrossHarnessSettings = (signal?: AbortSignal) =>
    get<CrossHarnessSettings>("/api/settings/cross-harness", signal);

  const setCrossHarnessSettings = (update: { enabled?: boolean; excluded?: HarnessId[] }) =>
    post<CrossHarnessSettings>("/api/settings/cross-harness", update);

  const getDelegationPolicy = (signal?: AbortSignal) =>
    get<DelegationPolicy>("/api/settings/delegation-policy", signal);

  /** Replaces the whole policy; the server returns it cleaned up. */
  const setDelegationPolicy = (policy: DelegationPolicy) =>
    post<DelegationPolicy>("/api/settings/delegation-policy", policy);

  const saveModalCredit = (update: { creditUsd?: number; clearCredit?: boolean }) =>
    call("settings.setModalCredit", null, update);

  /** Continue `sessionId` in a new chat on another harness. The original stays
   * as it is; the new chat starts from a transcript snapshot and a worktree
   * copied from the original's current checkout. */
  const handoffChatSession = (
    sessionId: string,
    selection: {
      harness: HarnessId;
      model: string | null;
      serviceTier?: string | null;
      permissionMode?: string | null;
      reasoningLevel?: string | null;
    },
  ) =>
    post<{ session: ChatSession }>(`/api/chat/sessions/${sessionId}/handoff`, selection).then(
      (r) => r.session,
    );

  return {
    getChatPermissions,
    editChatPermission,
    getComputeRoutingSettings,
    getComputePrices,
    setComputeRoutingSettings,
    getCrossHarnessSettings,
    setCrossHarnessSettings,
    getDelegationPolicy,
    setDelegationPolicy,
    saveModalCredit,
    handoffChatSession,
    ...createForkComputeApi(get, post),
    ...createResearchApi(get, post),
  };
}
