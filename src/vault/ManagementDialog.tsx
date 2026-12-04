import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Button, Dialog, Field } from "../../mock-ui/ui";
import type { Management } from "./library";

type Action = Management["action"];
export type ManagementIntent =
  | { action: "open" | "create" | "attach" }
  | { action: "register_workspace"; vault: string }
  | { action: "register_project"; vault: string; workspace: string }
  | { action: "bind"; vault: string; project: string };

const labels: Record<Action, string> = {
  open: "Open vault", create: "Create vault", attach: "Attach working copy",
  register_workspace: "New workspace", register_project: "New project", bind: "Bind working copy",
};

function PathInput({ label, value, setValue, browse, required = true, onError }: {
  label: string;
  value: string;
  setValue: (value: string) => void;
  browse?: boolean | "file";
  required?: boolean;
  onError: (reason: unknown) => void;
}) {
  return <div className="workbench-path-input">
    <Field label={label}><input required={required} value={value} onChange={(event) => setValue(event.target.value)} /></Field>
    {browse && <Button icon="workspace" onClick={() => {
      void open({ directory: browse !== "file", multiple: false, title: label })
        .then((path) => { if (typeof path === "string") setValue(path); })
        .catch(onError);
    }}>Browse…</Button>}
  </div>;
}

export function ManagementDialog({ intent, onClose, run }: {
  intent: ManagementIntent;
  onClose: () => void;
  run: (request: Management) => Promise<void>;
}) {
  const [path, setPath] = useState("");
  const [id, setId] = useState("");
  const [paths, setPaths] = useState("");
  const [root, setRoot] = useState("");
  const [policy, setPolicy] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  function showError(reason: unknown) {
    setError(String(reason));
  }

  async function submit() {
    if (busy) return;
    setError("");
    setBusy(true);
    try {
      const { action } = intent;
      let request: Management;
      switch (action) {
        case "open":
        case "create":
          request = { action, vault: path };
          break;
        case "attach":
          request = { action, state: path };
          break;
        case "register_workspace":
          request = { action, vault: intent.vault, root, workspace: id.trim() };
          break;
        case "register_project":
          request = { action, vault: intent.vault, workspace: intent.workspace, project: id.trim(),
            paths: paths.split(/\r?\n/).map((value) => value.trim()).filter(Boolean) };
          break;
        case "bind":
          request = { action, vault: intent.vault, project: intent.project, root, state: path, policy: policy || undefined };
          break;
      }
      await run(request);
      onClose();
    } catch (reason) {
      showError(reason);
    } finally {
      setBusy(false);
    }
  }

  const { action } = intent;
  return <Dialog title={labels[action]} onClose={() => { if (!busy) onClose(); }}
    onSubmit={() => { void submit(); }} submit={busy ? "Working…" : labels[action]} disabled={busy}>
    <fieldset disabled={busy} className="workbench-management-fields">
      {"vault" in intent && <p className="workbench-path">{intent.vault}</p>}
      {(action === "register_workspace" || action === "register_project") &&
        <Field label={action === "register_workspace" ? "Workspace ID" : "Project ID"}>
          <input required value={id} onChange={(event) => setId(event.target.value)} />
        </Field>}
      {(action === "register_workspace" || action === "bind") &&
        <PathInput label="Workspace root" value={root} setValue={setRoot} browse onError={showError} />}
      {action === "register_project" && <Field label="Relative paths, one per line">
        <textarea required value={paths} onChange={(event) => setPaths(event.target.value)} />
      </Field>}
      {action !== "register_workspace" && action !== "register_project" &&
        <PathInput label={action === "attach" ? "Working-copy state folder" : action === "bind" ? "New state folder path" :
          action === "create" ? "New vault folder path" : "Vault repository"}
          value={path} setValue={setPath} browse={action === "open" || action === "attach"} onError={showError} />}
      {action === "bind" && <>
        <PathInput label="Policy file (optional)" value={policy} setValue={setPolicy} browse="file" required={false} onError={showError} />
        <p className="muted">Use a new local state folder outside the workspace and the vault.</p>
      </>}
      {error && <p className="red-text workbench-path" role="alert">{error}</p>}
    </fieldset>
  </Dialog>;
}
