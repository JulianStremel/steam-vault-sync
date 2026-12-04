import { useEffect, useMemo, useState } from "react";
import { Store } from "@tauri-apps/plugin-store";
import { Badge, Button, Panel, Table } from "../../mock-ui/ui";
import { GameGrid } from "@/components/GameGrid";
import { ProgressPanel } from "@/components/ProgressPanel";
import { Settings } from "@/components/Settings";
import { useCopy } from "@/hooks/useCopy";
import { useLibrary } from "@/hooks/useLibrary";
import { useSteam } from "@/hooks/useSteam";
import { useLibraryStore } from "@/store/library";
import { DEFAULT_SETTINGS, type AppSettings } from "@/types";

export default function SteamAddon({ visible, onBusyChange }: { visible: boolean; onBusyChange: (busy: boolean) => void }) {
  const { rescan } = useLibrary();
  useCopy(true);
  useSteam();
  const games = useLibraryStore((state) => state.games);
  const localGames = useLibraryStore((state) => state.localOnlyGames);
  const libraries = useLibraryStore((state) => state.localLibraries);
  const vaults = useLibraryStore((state) => state.ssds);
  const active = useLibraryStore((state) => state.activeCopy);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [settings, setSettings] = useState<AppSettings>();

  useEffect(() => {
    onBusyChange(Boolean(active));
  }, [active, onBusyChange]);

  useEffect(() => {
    void Store.load("settings.json").then(async (store) => setSettings({
      ...DEFAULT_SETTINGS,
      vaultDriveLetter: await store.get<string>("vaultDriveLetter") ?? DEFAULT_SETTINGS.vaultDriveLetter,
      defaultLocalLibraryPath: await store.get<string>("defaultLocalLibraryPath") ?? "",
    })).catch((reason) => setError(String(reason)));
  }, []);

  const shown = useMemo(() => {
    const all = filter === "local" ? localGames : filter ? games.filter((game) => game.ssdId === filter) : [...games, ...localGames];
    return all.filter((game) => game.title.toLowerCase().includes(query.trim().toLowerCase()));
  }, [games, localGames, filter, query]);

  return <>
    <div hidden={!visible} className="workbench-page workbench-addon">
      {error && <p role="alert" className="workbench-error">{error}</p>}
      <Panel title="Steam libraries" action={<Button onClick={() => void rescan().catch((reason) => setError(String(reason)))}>Rescan Steam libraries</Button>}>
        <Table cols={["Drive", "Path", "Manifest entries"]} rows={libraries.map((library) => ({
          key: library.path, cells: [library.driveLetter + ":", library.path, library.games.length],
        }))} empty="No Steam libraries detected." />
      </Panel>
      <Panel title="Steam vaults">
        <Table cols={["Name", "Drive", "Status"]} rows={vaults.map((vault) => ({
          key: vault.id, cells: [vault.name, vault.driveLetter + ":", <Badge tone={vault.connected ? "ok" : ""}>{vault.connected ? "Connected" : "Offline"}</Badge>],
        }))} empty="No legacy Steam vaults detected." />
      </Panel>
      <Panel title="Games">
        <div className="workbench-actions">
          <input type="search" aria-label="Search Steam games" placeholder="Search Steam games…" value={query} onChange={(event) => setQuery(event.target.value)} />
          <select aria-label="Steam game location" value={filter} onChange={(event) => setFilter(event.target.value)}>
            <option value="">All games</option><option value="local">Local only</option>
            {vaults.map((vault) => <option key={vault.id} value={vault.id}>{vault.name}</option>)}
          </select>
        </div>
        {shown.length ? <GameGrid games={shown} /> : <p className="empty">No Steam games match.</p>}
      </Panel>
      {settings && <Panel title="Steam settings"><Settings settings={settings} embedded integrationOnly onChange={async (next) => {
        try {
          const store = await Store.load("settings.json");
          await store.set("vaultDriveLetter", next.vaultDriveLetter);
          await store.set("defaultLocalLibraryPath", next.defaultLocalLibraryPath);
          await store.save();
          setSettings(next);
          setError("");
        } catch (reason) {
          setError(String(reason));
        }
      }} /></Panel>}
    </div>
    {active && <ProgressPanel job={active} />}
  </>;
}
