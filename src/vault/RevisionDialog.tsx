import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Badge, Button, Dialog, Field, Table } from "../../mock-ui/ui";

type RevisionInfo = {
  project: string;
  manifest_version: number;
  domain: string | null;
  files: number;
  directories: number;
  logical_bytes: number;
};
type RevisionDiff = {
  added: number;
  removed: number;
  modified: number;
  changes: { path: string; kind: "added" | "removed" | "modified" }[];
  next_after: string | null;
};

export type RevisionIntent = { mode: "inspect" | "compare"; vault: string; revision: string };

export function RevisionDialog({ intent, onClose }: { intent: RevisionIntent; onClose: () => void }) {
  const [vault, setVault] = useState(intent.vault);
  const [revision, setRevision] = useState(intent.revision);
  const [from, setFrom] = useState("");
  const [info, setInfo] = useState<RevisionInfo | null>(null);
  const [diff, setDiff] = useState<RevisionDiff | null>(null);
  const [page, setPage] = useState(1);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const compare = intent.mode === "compare";

  function reset() {
    setInfo(null);
    setDiff(null);
    setPage(1);
    setError("");
  }

  async function load(after: string | null = null) {
    if (busy) return;
    if (!after) reset();
    setBusy(true);
    try {
      if (compare) {
        setDiff(await invoke<RevisionDiff>("compare_revisions", {
          vault, from: from.trim(), to: revision.trim(), after,
        }));
        setPage((current) => after ? current + 1 : 1);
      } else {
        setInfo(await invoke<RevisionInfo>("inspect_revision", { vault, revision: revision.trim() }));
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return <Dialog title={compare ? "Compare revisions" : "Inspect revision"}
    onClose={() => { if (!busy) onClose(); }} onSubmit={() => { void load(); }}
    submit={busy ? "Reading…" : compare ? "Compare" : "Inspect"} disabled={busy}>
    <fieldset disabled={busy} className="workbench-management-fields">
      <Field label="Vault repository"><input required value={vault} onChange={(event) => { setVault(event.target.value); reset(); }} /></Field>
      {compare && <Field label="From revision"><input required value={from} onChange={(event) => { setFrom(event.target.value); reset(); }} /></Field>}
      <Field label={compare ? "To revision" : "Revision ID"}><input required value={revision} onChange={(event) => { setRevision(event.target.value); reset(); }} /></Field>
      {error && <p className="red-text workbench-path" role="alert">{error}</p>}
      {info && <dl className="metadata">
        <div><dt>Project</dt><dd>{info.project}</dd></div>
        <div><dt>Files</dt><dd>{info.files.toLocaleString()}</dd></div>
        <div><dt>Directories</dt><dd>{info.directories.toLocaleString()}</dd></div>
        <div><dt>Logical bytes</dt><dd>{info.logical_bytes.toLocaleString()}</dd></div>
        <div><dt>Manifest version</dt><dd>{info.manifest_version}</dd></div>
        <div><dt>Encoding domain</dt><dd className="workbench-path">{info.domain ?? "—"}</dd></div>
      </dl>}
      {diff && <>
        <div className="actions" role="status">
          <Badge tone="ok">{diff.added} added</Badge><Badge tone="warn">{diff.modified} modified</Badge><Badge tone="danger">{diff.removed} removed</Badge>
        </div>
        <Table cols={["Path", "Change"]} rows={diff.changes.map((change) => ({
          key: change.path,
          cells: [<span className="workbench-path">{change.path}</span>, change.kind],
        }))} empty="No changes." />
        {(page > 1 || diff.next_after) && <div className="actions">
          <span className="muted">Page {page}</span>
          <Button disabled={!diff.next_after || busy} onClick={() => void load(diff.next_after)}>Next page</Button>
        </div>}
      </>}
    </fieldset>
  </Dialog>;
}
