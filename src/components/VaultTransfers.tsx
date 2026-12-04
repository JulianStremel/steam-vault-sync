import { useRef, useState, type FormEvent } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

type Stage = keyof typeof stageLabels;
type Sample = {
  elapsed_ms: number;
  process_cpu_ms: number | null;
  active_stage: Stage | null;
  vault_transport: string | null;
  finished: boolean;
  pack_accesses: { metadata_opens: number; payload_opens: number; verification_opens: number; staged_creates: number };
  stages: { stage: Stage; elapsed_ms: number; completed_bytes: number }[];
};
type HydrationPreview = {
  revision: string;
  additions: number;
  conflicts: number;
  replacements_or_removals: number;
  left_unmaterialized: number;
  conflict_paths: string[];
  replacement_paths: string[];
};

type TransferResult =
  | { operation: "hydration_preview"; preview: HydrationPreview }
  | { operation: "verify"; revision: string }
  | { operation: "cancelled" }
  | { operation: "abandon_sync"; idle: boolean }
  | { operation: "eviction_plan"; base: string | null; change_count: number; candidate_count: number; dirty: boolean; candidates: string[] }
  | { operation: "sync" | "hydrate"; revision: string }
  | { operation: "recover"; idle: boolean }
  | { operation: "restore"; output: string };

type VaultOperation = "hydration_preview" | "verify" | "sync" | "restore" | "hydrate" | "recover" | "eviction_plan" | "abandon_sync";
export type TransferSelection = { operation: VaultOperation; state: string; vault: string; revision: string };
const submitLabels: Partial<Record<VaultOperation, string>> = {
  hydration_preview: "Check hydration preview",
  verify: "Verify revision",
  eviction_plan: "Check eviction plan",
  abandon_sync: "Discard sync journal",
};
const operationNames = { hydration_preview: "Hydration preview", verify: "Verify revision", sync: "Sync", restore: "Restore", hydrate: "Hydrate", recover: "Recover", eviction_plan: "Eviction plan", abandon_sync: "Discard sync journal" };
function resultText(result: TransferResult) {
  switch (result.operation) {
    case "hydration_preview": return "Hydration preview complete.";
    case "verify": return "Integrity verified for revision " + result.revision;
    case "eviction_plan": return "Eviction plan complete. Execution is disabled.";
    case "abandon_sync": return result.idle ? "No sync journal was pending." : "Sync journal discarded. Local files and the previous revision were kept.";
    case "cancelled": return "Transfer cancelled. A working copy can still require journal recovery.";
    case "sync": return "Synced revision " + result.revision;
    case "hydrate": return "Hydrated revision " + result.revision;
    case "restore": return "Restored to " + result.output;
    case "recover": return result.idle ? "No journal recovery was required." : "Journal recovery complete.";
  }
}
export type TransferActivity = {
  id: number;
  operation: VaultOperation;
  target: string;
  status: "Running" | "Complete" | "Failed" | "Cancelled";
  revision?: string;
};

const stageLabels = {
  local_read: "Read local files",
  local_write: "Write local files",
  local_flush: "Flush local files",
  local_metadata: "Read or update local metadata",
  vault_read: "Read vault packs",
  vault_write: "Write vault packs",
  vault_flush: "Flush vault files",
  vault_metadata: "Read or update vault metadata",
  vault_pack_check: "Read and verify vault packs",
  hash: "Hash content",
  compress: "Compress content",
  decode_verify: "Decode and verify content",
};

const lanes: { label: string; stages: Stage[]; color: string }[] = [
  { label: "Local disk", stages: ["local_read", "local_write", "local_flush", "local_metadata"], color: "bg-sky-500" },
  { label: "Vault / network path", stages: ["vault_read", "vault_write", "vault_flush", "vault_metadata"], color: "bg-teal-500" },
  { label: "CPU work", stages: ["hash", "compress", "decode_verify"], color: "bg-amber-500" },
  { label: "Vault pack checks (I/O + CPU)", stages: ["vault_pack_check"], color: "bg-violet-500" },
];

const transportLabels: Record<string, string> = {
  smb_unc: "SMB (UNC)",
  unc: "Windows UNC",
  smb_mount: "SMB mount",
  nfs_mount: "NFS mount",
  mapped_network: "Mapped network drive",
  local_path: "Local path",
  filesystem_path: "Filesystem path",
  unknown: "Unknown",
};

const inputClass = "w-full min-w-0 rounded border border-neutral-300 dark:border-neutral-700 bg-white dark:bg-neutral-950 px-3 py-2 text-sm";
const transferButton = "btn-primary disabled:opacity-50 disabled:cursor-not-allowed";
const ms = (value: number) => value < 1000 ? `${Math.round(value)} ms` : `${(value / 1000).toFixed(2)} s`;

function FolderField({ label, value, onChange }: {
  label: string;
  value: string;
  onChange: (path: string) => void;
}) {
  const [error, setError] = useState("");

  async function browse() {
    try {
      setError("");
      const path = await open({ title: label, directory: true, multiple: false });
      if (typeof path === "string") onChange(path);
    } catch (reason) {
      setError(String(reason));
    }
  }

  return (
    <div>
      <label className="block text-sm font-medium">
        {label}
        <input className={`${inputClass} mt-1`} required value={value}
          onChange={(event) => onChange(event.target.value)} />
      </label>
      <button type="button" className="mt-1 rounded px-2 py-1 text-sm text-blue-700 dark:text-blue-300 hover:underline"
        aria-label={`Browse for ${label}`} onClick={browse}>
        Browse…
      </button>
      {error && <p role="alert" className="break-words text-sm text-red-600 dark:text-red-400">{error}</p>}
    </div>
  );
}

function Telemetry({ history, running, operation }: { history: Sample[]; running: boolean; operation: VaultOperation | null }) {
  const latest = history[history.length - 1];
  if (!latest) return running ? <p role="status">Waiting for the first telemetry sample…</p> : null;

  const live = running && !latest.finished;
  const start = live && history.length > 1 ? history[0] : undefined;
  const elapsed = latest.elapsed_ms - (start?.elapsed_ms ?? 0);
  const counters = latest.stages.map((stage) => {
    const previous = start?.stages.find((entry) => entry.stage === stage.stage);
    return {
      ...stage,
      elapsed_ms: Math.max(0, stage.elapsed_ms - (previous?.elapsed_ms ?? 0)),
      completed_bytes: Math.max(0, stage.completed_bytes - (previous?.completed_bytes ?? 0)),
    };
  });
  const transport = latest.vault_transport ?? "unknown";
  const networkVault = ["unc", "smb_unc", "smb_mount", "nfs_mount", "mapped_network"].includes(transport);
  const measured = lanes.map((lane) => ({
    ...lane,
    label: lane.stages.includes("vault_read") && transport === "local_path" ? "Vault disk" : lane.label,
    elapsed: counters.filter((entry) => lane.stages.includes(entry.stage))
      .reduce((sum, entry) => sum + entry.elapsed_ms, 0),
  }));
  const other = Math.max(0, elapsed - measured.reduce((sum, lane) => sum + lane.elapsed, 0));
  const rows = [...measured, { label: "Other / unmeasured", elapsed: other, color: "bg-neutral-500" }];
  const dominant = measured.find((lane) => lane.elapsed > elapsed / 2);
  const cpu = latest.process_cpu_ms === null ? null : latest.process_cpu_ms - (start?.process_cpu_ms ?? 0);

  function rate(stage: Stage, activeOnly = false) {
    const entry = counters.find((counter) => counter.stage === stage);
    const duration = activeOnly ? entry?.elapsed_ms ?? 0 : elapsed;
    if (duration <= 0 || (activeOnly && duration < 200)) return "—";
    const bytesPerSecond = (entry?.completed_bytes ?? 0) * 1000 / duration;
    return <>{(bytesPerSecond / 1048576).toFixed(1)} MiB/s <span className="transfer-rate-unit">({(bytesPerSecond * 8 / 1e6).toFixed(0)} Mbit/s)</span></>;
  }

  return (
    <section aria-labelledby="telemetry-heading" className="transfer-telemetry rounded-lg border p-4">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h2 id="telemetry-heading" className="text-lg font-semibold">{operation ? operationNames[operation] + " telemetry" : "Transfer telemetry"}</h2>
        <p className="text-sm text-neutral-600 dark:text-neutral-400">
          {live ? `Last ${ms(elapsed)}` : "Whole run"} · Elapsed {ms(latest.elapsed_ms)}
        </p>
      </div>
      <p className="mt-2 text-sm">
        <strong>Likely bottleneck</strong> · {dominant?.label ?? (other > elapsed / 2 ? "Unmeasured work" : "No clear dominant stage")}
      </p>
      <p className="text-sm text-neutral-600 dark:text-neutral-400">
        {live && latest.active_stage ? `Current stage: ${stageLabels[latest.active_stage]} · ` : ""}
        Vault path: {transportLabels[transport] ?? transport}
      </p>
      <dl className="mt-4 space-y-3">
        {rows.map((row) => {
          const share = elapsed > 0 ? Math.min(100, row.elapsed / elapsed * 100) : 0;
          return (
            <div key={row.label}>
              <div className="flex justify-between gap-3 text-sm">
                <dt>{row.label}</dt>
                <dd className="whitespace-nowrap tabular-nums">{ms(row.elapsed)} · {share.toFixed(0)}%</dd>
              </div>
              <div aria-hidden="true" className="mt-1 h-1.5 overflow-hidden rounded bg-neutral-200 dark:bg-neutral-800">
                <div className={`h-full ${row.color}`} style={{ width: `${share}%` }} />
              </div>
            </div>
          );
        })}
      </dl>
      <div className="transfer-rates mt-4 grid gap-2 text-sm">
        <p><strong>Local I/O</strong> · Read {rate("local_read")} · Write {rate("local_write")}</p>
        <p><strong>Vault I/O</strong> · Read {rate("vault_read")} · Write {rate("vault_write")}</p>
        {networkVault && <p><strong>Vault rate while active</strong> · Read {rate("vault_read", true)} · Write {rate("vault_write", true)}</p>}
        {cpu !== null && elapsed > 0 && <p><strong>Process CPU</strong> · {(Math.max(0, cpu) / elapsed).toFixed(2)} cores on average</p>}
      </div>
      <p className="mt-2 text-sm"><strong>Pack handles</strong> · {latest.pack_accesses.metadata_opens} metadata · {latest.pack_accesses.payload_opens} payload · {latest.pack_accesses.verification_opens} verification · {latest.pack_accesses.staged_creates} created</p>
      <p className="mt-3 text-xs text-neutral-600 dark:text-neutral-400">
        Rates are measured by the engine. Active rates use the time spent reading or writing vault bytes. Vault timings include both network and remote storage.
      </p>
    </section>
  );
}

export function VaultTransfers({ selection, onSelectionChange, onActivity }: {
  selection: TransferSelection;
  onSelectionChange: (selection: TransferSelection) => void;
  onActivity: (entry: TransferActivity) => void;
}) {
  const { operation, revision, state, vault } = selection;
  const usesVault = operation === "restore" || operation === "verify";
  const usesRevision = usesVault || operation === "hydrate" || operation === "hydration_preview";
  const sequence = useRef(0);
  const [destination, setDestination] = useState("");
  const [running, setRunning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [history, setHistory] = useState<Sample[]>([]);
  const [observedOperation, setObservedOperation] = useState<VaultOperation | null>(null);
  const activeChannel = useRef<Channel<Sample> | null>(null);
  const [result, setResult] = useState<TransferResult | null>(null);
  const [error, setError] = useState("");

  async function cancel() {
    setCancelling(true);
    try {
      if (!await invoke<boolean>("cancel_vault_transfer", { id: sequence.current })) setCancelling(false);
    } catch (reason) {
      setError(String(reason));
      setCancelling(false);
    }
  }

  async function run(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (running) return;
    const transfer = usesVault
      ? { operation, vault, revision: revision.trim(), destination }
      : usesRevision
        ? { operation, state, revision: revision.trim() }
        : { operation, state };
    const samples = new Channel<Sample>();
    activeChannel.current = samples;
    samples.onmessage = (sample) => {
      if (activeChannel.current !== samples) return;
      setHistory((previous) => [
        ...previous.filter((entry) => entry.elapsed_ms >= sample.elapsed_ms - 1000).slice(-4),
        sample,
      ]);
    };
    setHistory([]);
    setObservedOperation(operation);
    setResult(null);
    setError("");
    setRunning(true);
    const entry = {
      id: ++sequence.current,
      operation,
      target: usesVault ? vault : state,
    };
    onActivity({ ...entry, status: "Running" });
    try {
      const completed = await invoke<TransferResult>("run_vault_transfer", { id: entry.id, transfer, samples });
      setResult(completed);
      onActivity({
        ...entry,
        status: completed.operation === "cancelled" ? "Cancelled" : "Complete",
        revision: completed.operation === "sync" ? completed.revision : undefined,
      });
    } catch (reason) {
      setError(String(reason));
      onActivity({ ...entry, status: "Failed" });
    } finally {
      setCancelling(false);
      setRunning(false);
    }
  }

  return (
    <section aria-label="Vault transfers">
      <div className="grid items-start gap-5 min-[900px]:grid-cols-[minmax(0,20rem)_minmax(0,1fr)]">
        <form onSubmit={run} className="min-w-0">
          <fieldset disabled={running} className="transfer-fieldset min-w-0 space-y-4 rounded-lg border p-4">
            <label className="block text-sm font-medium">
              Operation
              <select className={`${inputClass} mt-1`} value={operation}
                onChange={(event) => onSelectionChange({ ...selection, operation: event.target.value as VaultOperation })}>
                <option value="sync">Sync working copy</option>
                <option value="restore">Restore revision to a new folder</option>
                <option value="hydrate">Hydrate working copy</option>
                <option value="hydration_preview">Preview hydration</option>
                <option value="verify">Verify repository revision</option>
                <option value="recover">Recover working copy</option>
                <option value="eviction_plan">Plan eviction (dry run)</option>
                <option value="abandon_sync">Discard unprepared sync journal</option>
              </select>
            </label>
            {usesVault
              ? <FolderField key="vault" label="Vault repository" value={vault} onChange={(value) => onSelectionChange({ ...selection, vault: value })} />
              : <FolderField key="state" label="Working-copy state folder" value={state} onChange={(value) => onSelectionChange({ ...selection, state: value })} />}
            {usesRevision && (
              <label className="block text-sm font-medium">
                Revision ID
                <input className={inputClass + " mt-1"} required value={revision}
                  onChange={(event) => onSelectionChange({ ...selection, revision: event.target.value })} />
              </label>
            )}
            {operation === "restore" && <>
              <FolderField key="destination" label="Local destination folder" value={destination} onChange={setDestination} />
              <p className="text-xs text-neutral-600 dark:text-neutral-400">Restore creates a new folder inside this destination.</p>
            </>}
            {operation === "recover" && <p className="text-xs text-neutral-600 dark:text-neutral-400">Resume the pending journal operation for this working copy.</p>}
            {operation === "abandon_sync" && <p className="text-xs text-neutral-600 dark:text-neutral-400">
              Discard the pending sync intent and keep your files and previous revision. Prepared or published operations require recovery.
            </p>}
            <button type="submit" className={transferButton} disabled={running}>
              {running ? operationNames[operation] + " in progress…" : (submitLabels[operation] ?? "Start " + operation)}
            </button>
          </fieldset>
          {running && <button className="button mt-3" type="button" disabled={cancelling} onClick={() => void cancel()}>
            {cancelling ? "Cancelling…" : "Cancel transfer"}
          </button>}
        </form>
        <div className="min-w-0 space-y-4">
          {error && <p role="alert" className="break-words text-sm text-red-600 dark:text-red-400">{error}</p>}
          {result && (
            <p role="status" className="break-all text-sm">
              {resultText(result)}
            </p>
          )}
          <Telemetry history={history} running={running} operation={observedOperation} />
          {result?.operation === "hydration_preview" && <section className="transfer-telemetry rounded-lg border p-4" aria-label="Hydration preview">
            <dl className="metadata">
              <div><dt>Entries to install</dt><dd>{result.preview.additions}</dd></div>
              <div><dt>Local conflicts</dt><dd>{result.preview.conflicts}</dd></div>
              <div><dt>Replacements or removals</dt><dd>{result.preview.replacements_or_removals}</dd></div>
              <div><dt>Left unmaterialized by policy</dt><dd>{result.preview.left_unmaterialized}</dd></div>
            </dl>
            {result.preview.conflict_paths.length > 0 && <><h3>Conflicting paths</h3><ul className="workbench-path">{result.preview.conflict_paths.map((path) => <li key={path}>{path}</li>)}</ul></>}
            {result.preview.replacement_paths.length > 0 && <><h3>Paths needing replacement or removal</h3><ul className="workbench-path">{result.preview.replacement_paths.map((path) => <li key={path}>{path}</li>)}</ul></>}
            {result.preview.conflicts + result.preview.replacements_or_removals > 0 && <p className="workbench-error">Hydration blocks these changes to preserve the working copy. You can restore the revision to a separate folder.</p>}
          </section>}
          {result?.operation === "eviction_plan" && <section className="transfer-telemetry rounded-lg border p-4" aria-label="Eviction plan">
            <dl className="metadata">
              <div><dt>Working copy</dt><dd>{result.dirty ? "Has local changes" : "Clean"}</dd></div>
              <div><dt>Differences</dt><dd>{result.change_count}</dd></div>
              <div><dt>Candidates after qualification</dt><dd>{result.candidate_count}</dd></div>
              <div><dt>Base revision</dt><dd className="workbench-path">{result.base ?? "—"}</dd></div>
            </dl>
            {result.candidate_count > result.candidates.length && <p className="muted">Showing the first {result.candidates.length} candidates.</p>}
            {result.candidates.length > 0 && <ul className="workbench-path">{result.candidates.map((path) => <li key={path}>{path}</li>)}</ul>}
          </section>}
        </div>
      </div>
    </section>
  );
}
