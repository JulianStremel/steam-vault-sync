import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button, Dialog, Field, Panel, Table } from "../../mock-ui/ui";
import type { Repository } from "./library";

type Snapshot = {
  id: string;
  name: string;
  project: string;
  revision: string;
  created_unix_seconds: number;
};
type Page = { snapshots: Snapshot[]; next_after: string | null };
export type SnapshotIntent = { vault: string; revision: string };

export function NameSnapshot({ intent, onClose, onSaved }: { intent: SnapshotIntent; onClose: () => void; onSaved: (vault: string) => void }) {
  const [vault, setVault] = useState(intent.vault);
  const [revision, setRevision] = useState(intent.revision);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit() {
    if (busy) return;
    setError("");
    setBusy(true);
    try {
      await invoke<Snapshot>("name_snapshot", { vault, name, revision: revision.trim() });
      onSaved(vault);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return <Dialog title="Name snapshot" onClose={() => { if (!busy) onClose(); }}
    onSubmit={() => { void submit(); }} submit={busy ? "Saving…" : "Name snapshot"} disabled={busy}>
    <fieldset disabled={busy} className="workbench-management-fields">
      <Field label="Vault repository"><input value={vault} onChange={(event) => setVault(event.target.value)} required /></Field>
      <Field label="Published revision"><input value={revision} onChange={(event) => setRevision(event.target.value)} required /></Field>
      <Field label="Snapshot name"><input value={name} onChange={(event) => setName(event.target.value)} required /></Field>
      {error && <p className="red-text workbench-path" role="alert">{error}</p>}
    </fieldset>
  </Dialog>;
}

export function NamedSnapshots({ repositories, vault, selectVault, onRestore }: {
  repositories: Repository[];
  vault: string;
  selectVault: (vault: string) => void;
  onRestore: (vault: string, revision: string) => void;
}) {
  const [after, setAfter] = useState<string | null>(null);
  const [page, setPage] = useState<Page>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!vault) return;
    let active = true;
    setBusy(true);
    setError("");
    void invoke<Page>("list_named_snapshots", { vault, after }).then((result) => {
      if (active) setPage(result);
    }).catch((reason) => {
      if (active) setError(String(reason));
    }).finally(() => {
      if (active) setBusy(false);
    });
    return () => { active = false; };
  }, [vault, after]);

  return <Panel title="Named snapshots" action={<select className="workbench-vault-picker" aria-label="Snapshot vault" value={vault} disabled={!repositories.length}
    onChange={(event) => { setAfter(null); setPage(undefined); selectVault(event.target.value); }}>
    <option value="">Select a V3 vault</option>
    {repositories.map((repository) => <option key={repository.path} value={repository.path}>{repository.path}</option>)}
  </select>}>
    {error && <p className="workbench-error" role="alert">{error}</p>}
    <Table cols={["Name", "Project", "Created", "Actions"]} rows={(page?.snapshots ?? []).map((snapshot) => ({
      key: snapshot.id,
      cells: [snapshot.name, snapshot.project, new Date(snapshot.created_unix_seconds * 1000).toLocaleString(),
        <Button onClick={() => onRestore(vault, snapshot.revision)} disabled={busy}>Restore</Button>],
    }))} empty={busy ? "Reading names…" : "No named snapshots in this vault."} />
    {(after || page?.next_after) && <div className="workbench-actions">
      <Button disabled={!after || busy} onClick={() => setAfter(null)}>First page</Button>
      <Button disabled={!page?.next_after || busy} onClick={() => setAfter(page?.next_after ?? null)}>Next page</Button>
    </div>}
  </Panel>;
}
