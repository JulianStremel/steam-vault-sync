import { lazy, Suspense, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Store } from "@tauri-apps/plugin-store";
import { Button, Panel } from "../../mock-ui/ui";

const SteamAddon = import.meta.env.MODE === "core" ? null : lazy(() => import("./SteamAddon"));

export function Integrations({ visible }: { visible: boolean }) {
  const [available, setAvailable] = useState(false);
  const [enabled, setEnabled] = useState(false);
  const [busy, setBusy] = useState(false);
  const [changing, setChanging] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!SteamAddon) {
      setChanging(false);
      return;
    }
    let active = true;
    void (async () => {
      try {
        const installed = await invoke<string[]>("available_integrations");
        if (!active || !installed.includes("steam")) return;
        const store = await Store.load("integrations.json", { defaults: {}, autoSave: false });
        const saved = await store.get<boolean>("steamEnabled");
        if (active) {
          setAvailable(true);
          setEnabled(saved === true);
        }
      } catch (reason) {
        if (active) setError(String(reason));
      } finally {
        if (active) setChanging(false);
      }
    })();
    return () => { active = false; };
  }, []);

  async function toggle() {
    setChanging(true);
    setError("");
    try {
      const store = await Store.load("integrations.json", { defaults: {}, autoSave: false });
      await store.set("steamEnabled", !enabled);
      await store.save();
      setEnabled(!enabled);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setChanging(false);
    }
  }

  return <>
    <div hidden={!visible} className="workbench-page">
      <header className="page-title workbench-heading"><h1>Integrations</h1></header>
      <Panel title="Steam" subtitle="Optional discovery and management for Steam libraries and existing Steam vaults."
        action={<Button onClick={() => void toggle()} disabled={!available || busy || changing}>
          {enabled ? "Disable" : "Enable"} Steam add-on
        </Button>}>
        {!available && !changing && <p className="workbench-actions muted">Unavailable in this build.</p>}
        {error && <p role="alert" className="workbench-error">{error}</p>}
      </Panel>
    </div>
    {enabled && SteamAddon && <Suspense fallback={visible ? <p className="empty">Loading Steam add-on…</p> : null}>
      <SteamAddon visible={visible} onBusyChange={setBusy} />
    </Suspense>}
  </>;
}
