import { useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Store } from "@tauri-apps/plugin-store";
import { Badge, Button, Icon, Panel, Table, vaultMark } from "../mock-ui/ui";
import { Integrations } from "./integrations/Integrations";
import { ManagementDialog, type ManagementIntent } from "./vault/ManagementDialog";
import { NamedSnapshots, NameSnapshot, type SnapshotIntent } from "./vault/NamedSnapshots";
import { RevisionDialog, type RevisionIntent } from "./vault/RevisionDialog";
import { samePath, useVaultLibrary, type WorkingCopy } from "./vault/library";
import { VaultTransfers, type TransferActivity, type TransferSelection } from "./components/VaultTransfers";
import "../mock-ui/style.css";
import "./workbench.css";

type View = "workspaces" | "operations" | "snapshots" | "storage" | "integrations" | "settings" | "dashboard" | "diagnostics";
type Theme = "auto" | "light" | "dark";
const navigation: { view?: View; label: string; icon: string }[] = [
  { view: "workspaces", label: "Workspaces", icon: "workspace" },
  { view: "operations", label: "Operations", icon: "jobs" },
  { view: "snapshots", label: "Snapshots", icon: "layers" },
  { view: "storage", label: "Storage", icon: "vault" },
  { label: "Policies", icon: "guard" },
  { view: "integrations", label: "Integrations", icon: "plugin" },
  { view: "settings", label: "Settings", icon: "settings" },
  { view: "dashboard", label: "Dashboard", icon: "home" },
  { label: "Server & Devices", icon: "server" },
  { view: "diagnostics", label: "Diagnostics", icon: "chart" },
];
const operationLabels = { hydration_preview: "Hydration preview", verify: "Verify revision", sync: "Sync", restore: "Restore", hydrate: "Hydrate", recover: "Recover", eviction_plan: "Eviction plan", abandon_sync: "Discard sync journal" };
const initialTransfer: TransferSelection = { operation: "sync", state: "", vault: "", revision: "" };

function Page({ title, children, actions }: { title: string; children: ReactNode; actions?: ReactNode }) {
  return <div className="workbench-page">
    <header className="page-title workbench-heading"><h1>{title}</h1>{actions}</header>
    {children}
  </div>;
}

function ActivityTable({ activity }: { activity: TransferActivity[] }) {
  return <Panel title="Activity queue" subtitle="Transfers started in this session">
    <Table cols={["Operation", "Target", "Status", "Actions"]} rows={activity.map((entry) => ({
      key: String(entry.id),
      cells: [operationLabels[entry.operation], <span className="workbench-path">{entry.target}</span>,
        <Badge tone={entry.status === "Complete" ? "ok" : entry.status === "Failed" ? "danger" : entry.status === "Cancelled" ? "neutral" : "blue"}>{entry.status}</Badge>,
        <div className="actions row-actions">
          {entry.status === "Running" && <Button disabled>Pause</Button>}
          <Button disabled>Journal details</Button>
        </div>],
    }))} empty="No transfers have run in this session." />
  </Panel>;
}

export default function App() {
  const [view, setView] = useState<View>("workspaces");
  const [menuOpen, setMenuOpen] = useState(false);
  const [theme, setTheme] = useState<Theme>("auto");
  const [systemDark, setSystemDark] = useState(() => matchMedia("(prefers-color-scheme: dark)").matches);
  const [feedback, setFeedback] = useState("");
  const [vault, setVault] = useState("");
  const [workspaceId, setWorkspaceId] = useState("");
  const [projectId, setProjectId] = useState("");
  const [search, setSearch] = useState("");
  const [intent, setIntent] = useState<ManagementIntent>();
  const [revisionIntent, setRevisionIntent] = useState<RevisionIntent>();
  const [snapshotIntent, setSnapshotIntent] = useState<SnapshotIntent>();
  const [snapshotVault, setSnapshotVault] = useState<string>();
  const [snapshotRefresh, setSnapshotRefresh] = useState(0);
  const [transfer, setTransfer] = useState(initialTransfer);
  const [activity, setActivity] = useState<TransferActivity[]>([]);
  const library = useVaultLibrary();
  const { repositories, copies, ready } = library;

  useEffect(() => {
    void Store.load("settings.json").then(async (store) => setTheme(await store.get<Theme>("theme") ?? "auto"))
      .catch((reason) => setFeedback(String(reason)));
    const query = matchMedia("(prefers-color-scheme: dark)");
    const change = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, []);

  const dark = theme === "auto" ? systemDark : theme === "dark";
  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
  }, [dark]);

  async function saveTheme(next: Theme) {
    try {
      const store = await Store.load("settings.json");
      await store.set("theme", next);
      await store.save();
      setTheme(next);
      setFeedback("");
    } catch (reason) {
      setFeedback(String(reason));
    }
  }

  const repository = repositories.find((item) => samePath(item.path, vault)) ?? repositories[0];
  const catalog = repository?.catalog;
  const snapshotRepositories = repositories.filter((item) => item.catalog?.format_version === 3);
  const selectedSnapshotVault = snapshotVault === "" ? "" :
    snapshotRepositories.find((item) => item.path === snapshotVault)?.path ?? snapshotRepositories[0]?.path ?? "";
  const canRegister = ready && catalog?.format_version === 3 && !!repository;
  const workspace = catalog?.workspaces.find((item) => item.id === workspaceId) ?? catalog?.workspaces[0];
  const projects = (catalog?.projects ?? []).filter((item) =>
    item.workspace === workspace?.id && item.id.toLowerCase().includes(search.trim().toLowerCase()));
  const project = projects.find((item) => item.id === projectId) ?? projects[0];
  const bindings = (id: string) => copies.flatMap((entry) =>
    entry.copy?.project === id && repository && samePath(entry.copy.vault, repository.path) ? [entry.copy] : []);
  const projectCopies = project ? bindings(project.id) : [];
  const [copyPath, setCopyPath] = useState("");
  const copy = projectCopies.find((item) => samePath(item.state_dir, copyPath)) ?? projectCopies[0];
  const running = activity.some((entry) => entry.status === "Running");
  const registeredProjects = repositories.reduce((count, item) => count + (item.catalog?.projects.length ?? 0), 0);

  const revisions = new Map<string, { revision: string; vault: string; source: string }>();
  for (const { copy: record } of copies) {
    if (record?.base) revisions.set(record.vault + "|" + record.base, { revision: record.base, vault: record.vault, source: record.project });
  }
  for (const entry of activity) {
    if (entry.operation === "sync" && entry.revision) {
      const bound = copies.find((item) => samePath(entry.target, item.path))?.copy;
      const repo = bound?.vault ?? "";
      revisions.set(repo + "|" + entry.revision, { revision: entry.revision, vault: repo, source: bound?.project ?? entry.target });
    }
  }

  function navigate(next: View) {
    setView(next);
    setMenuOpen(false);
  }

  function openTransfer(preset: Partial<TransferSelection>) {
    if (!running) setTransfer((last) => ({ ...last, ...preset }));
    navigate("operations");
  }

  function copyAction(operation: "sync" | "hydrate" | "hydration_preview" | "recover" | "eviction_plan" | "abandon_sync", item: WorkingCopy) {
    openTransfer({ operation, state: item.state_dir, vault: item.vault, revision: item.base ?? "" });
  }

  function recordActivity(entry: TransferActivity) {
    setActivity((previous) => [entry, ...previous.filter((item) => item.id !== entry.id)].slice(0, 30));
    if (entry.operation !== "restore" && entry.operation !== "verify" && entry.status !== "Running") void library.refreshCopy(entry.target);
  }

  function chooseRepository(path: string) {
    setVault(path);
    setWorkspaceId("");
    setProjectId("");
    setCopyPath("");
  }

  return <div className={"app workbench " + (dark ? "dark" : "light")}>
    <header className="titlebar" data-tauri-drag-region>
      <button className="window-icon nav-trigger" aria-label="Toggle navigation" aria-expanded={menuOpen} onClick={() => setMenuOpen(!menuOpen)}><Icon name="menu" /></button>
      <img className="title-mark" src={vaultMark} alt="" /><span data-tauri-drag-region>Universal Vault — Vault Workbench</span>
      <div className="window-actions">
        <button className="window-icon" aria-label={dark ? "Use light theme" : "Use dark theme"} onClick={() => void saveTheme(dark ? "light" : "dark")}><Icon name={dark ? "sun" : "moon"} /></button>
        <button className="window-icon" aria-label="Open dashboard" onClick={() => navigate("dashboard")}><Icon name="home" /></button>
      </div>
    </header>
    <div className="shell">
      <aside className={"sidebar" + (menuOpen ? " mobile-open" : "")}>
        <button className="brand text-button" onClick={() => navigate("dashboard")}><img className="brand-mark" src={vaultMark} alt="" /><span><strong>Universal Vault</strong><small>Vault Workbench</small></span></button>
        <nav aria-label="Main navigation">
          {navigation.map(({ view: destination, label, icon }) =>
            <button key={label} className={"nav-link" + (destination === "dashboard" ? " nav-divider" : "")}
              aria-current={destination === view ? "page" : undefined} disabled={!destination}
              title={destination ? undefined : "Unavailable in this build"}
              onClick={destination ? () => navigate(destination) : undefined}>
              <Icon name={icon} size={22} /><span>{label}</span>
              {destination === "operations" && running && <b className="nav-count">Active</b>}
            </button>)}
        </nav>
        <div className="sidebar-bottom">
          <button className="text-button service" onClick={() => navigate("diagnostics")}><i /><span>Desktop engine<small>Local session</small></span></button>
          <div className="sidebar-version"><button className="text-button" onClick={() => void invoke("quit_app").catch((reason) => setFeedback(String(reason)))}>Exit Universal Vault</button></div>
        </div>
      </aside>
      <main className="main">
        <section className="storage-overview" aria-label="Storage overview">
          <button className="summary-title text-button" onClick={() => navigate("storage")}>Storage overview <Icon name="info" /></button>
          <div className="summary-cell"><Icon name="drive" size={33} /><div><span>Working copies</span><b>{copies.length}</b> on this client</div></div>
          <div className="summary-cell"><Icon name="database" size={33} /><div><span>Vault repositories</span><b>{repositories.filter((item) => item.catalog).length}</b> open</div></div>
          <div className="summary-cell"><Icon name="project" size={30} /><div><span>Projects</span><b>{registeredProjects}</b> registered</div></div>
        </section>
        {(feedback || library.error) && <p className="workbench-error" role="alert">{feedback || library.error}</p>}

        {view === "workspaces" && <>
          <div className="breadcrumb"><button className="text-button" onClick={() => navigate("dashboard")} aria-label="Dashboard"><Icon name="home" /></button><span>›</span><b>Workspaces</b></div>
          <header className="workspace-heading">
            <div className="workspace-title"><Icon name="workspace" size={36} /><div><h1>{workspace?.id ?? "Workspaces"}</h1><p>{workspace ? "Registered projects" : "Select or open a vault to manage its projects."}</p></div></div>
            <div className="actions">
              <Button icon="workspace" onClick={() => setIntent({ action: "open" })} disabled={!ready}>Open vault</Button>
              <Button icon="plus" onClick={() => repository && setIntent({ action: "register_workspace", vault: repository.path })} disabled={!canRegister}>New workspace</Button>
              <Button icon="plus" variant="primary" onClick={() => repository && workspace && setIntent({ action: "register_project", vault: repository.path, workspace: workspace.id })} disabled={!canRegister || !workspace}>New project</Button>
            </div>
          </header>
          <div className="split">
            <section className="project-list" aria-label="Projects">
              <div className="project-toolbar workbench-project-toolbar">
                <label className="search"><Icon name="search" /><input type="search" aria-label="Search projects" placeholder="Search projects…" value={search} onChange={(event) => setSearch(event.target.value)} /></label>
                <select aria-label="Vault repository" value={repository?.path ?? ""} onChange={(event) => chooseRepository(event.target.value)} disabled={!repositories.length}>
                  {!repositories.length && <option value="">No vaults</option>}
                  {repositories.map((item) => <option key={item.path} value={item.path}>{item.path}</option>)}
                </select>
                <select aria-label="Workspace" value={workspace?.id ?? ""} onChange={(event) => { setWorkspaceId(event.target.value); setProjectId(""); }} disabled={!catalog?.workspaces.length}>
                  {!catalog?.workspaces.length && <option value="">No workspaces</option>}
                  {catalog?.workspaces.map((item) => <option key={item.id} value={item.id}>{item.id}</option>)}
                </select>
              </div>
              {repository?.error && <p className="workbench-error workbench-path" role="alert">{repository.error}</p>}
              <div className="project-table"><table>
                <thead><tr>{["Project", "Working copies", "Paths"].map((label) => <th key={label} scope="col">{label}</th>)}</tr></thead>
                <tbody>{projects.map((item) => <tr key={item.id} className={item === project ? "selected" : undefined} onClick={() => setProjectId(item.id)}>
                  <td><button className="text-button project-link" aria-pressed={item === project} onClick={() => setProjectId(item.id)}><span className="project-icon"><Icon name="project" /></span><strong>{item.id}</strong></button></td>
                  <td>{bindings(item.id).length}</td><td>{item.paths.length}</td>
                </tr>)}</tbody>
              </table></div>
              {!projects.length && <p className="empty">{ready ? "No projects match this workspace." : "Opening saved vaults…"}</p>}
              <footer className="list-footer">{projects.length} projects</footer>
            </section>
            <aside className="inspector" aria-label="Project inspector">
              {project && repository ? <>
                <header className="inspector-heading">
                  <span className="project-icon"><Icon name="project" size={24} /></span><div><h2>{project.id}</h2><p>{project.workspace}</p></div>
                </header>
                <div className="inspector-actions">
                  <div className="actions">
                    <Button icon="link" onClick={() => setIntent({ action: "bind", vault: repository.path, project: project.id })} disabled={!canRegister}>Bind working copy</Button>
                    <Button onClick={() => setIntent({ action: "attach" })} disabled={!ready}>Attach existing</Button>
                  </div>
                  {copy && <label className="field">Working copy<select value={copy.state_dir} onChange={(event) => setCopyPath(event.target.value)}>
                    {projectCopies.map((item) => <option key={item.state_dir} value={item.state_dir}>{item.root} · {item.state_dir}</option>)}
                  </select></label>}
                  <div className="actions">
                    <Button icon="sync" onClick={() => copy && copyAction("sync", copy)} disabled={!copy || copy.recovery_required}>Sync</Button>
                    <Button icon="download" onClick={() => copy && copyAction("hydrate", copy)} disabled={!copy || copy.recovery_required}>Hydrate</Button>
                    <Button onClick={() => copy && copyAction("hydration_preview", copy)} disabled={!copy || copy.recovery_required}>Preview hydration</Button>
                    <Button icon="history" onClick={() => copy && copyAction("recover", copy)} disabled={!copy?.recovery_required}>Recover</Button>
                    {copy?.can_abandon_sync && <Button onClick={() => copyAction("abandon_sync", copy)}>Discard unprepared sync</Button>}
                    <Button onClick={() => copy && copyAction("eviction_plan", copy)} disabled={!copy || copy.recovery_required}>Eviction plan</Button>
                    <Button icon="upload" disabled>Evict</Button>
                  </div>
                </div>
                <dl className="metadata">
                  <div><dt>Encoding profile</dt><dd className="workbench-path">{project.profile}</dd></div>
                  <div><dt>Base revision</dt><dd className="workbench-path">{copy?.base ?? "—"}</dd></div>
                  <div><dt>Saved materialization</dt><dd>{copy?.hydration ?? "—"}</dd></div>
                  <div><dt>Workspace root</dt><dd className="workbench-path">{copy?.root ?? "—"}</dd></div>
                  <div><dt>Policy file</dt><dd className="workbench-path">{copy?.policy ?? "—"}</dd></div>
                  <div><dt>Project paths</dt><dd><ul>{project.paths.map((path) => <li key={path} className="workbench-path">{path}</li>)}</ul></dd></div>
                </dl>
              </> : <p className="empty">Select a project to inspect its registered paths and working copies.</p>}
            </aside>
          </div>
        </>}

        <div hidden={view !== "operations"} className="workbench-page">
          <header className="page-title workbench-heading"><h1>Operations</h1></header>
          <VaultTransfers selection={transfer} onSelectionChange={setTransfer} onActivity={recordActivity} />
          <ActivityTable activity={activity} />
        </div>

        {view === "snapshots" && <Page title="Snapshots" actions={<div className="actions">
          <Button onClick={() => setRevisionIntent({ mode: "compare", vault: repository?.path ?? "", revision: "" })}>Compare by ID</Button>
          <Button icon="plus" variant="primary" disabled={!selectedSnapshotVault}
            onClick={() => setSnapshotIntent({ vault: selectedSnapshotVault, revision: "" })}>Name snapshot</Button>
        </div>}>
          <NamedSnapshots key={selectedSnapshotVault + ":" + snapshotRefresh} repositories={snapshotRepositories}
            vault={selectedSnapshotVault} selectVault={setSnapshotVault}
            onRestore={(vault, revision) => openTransfer({ operation: "restore", vault, revision })} />
          <Panel title="Known revisions" subtitle="Working-copy bases and syncs from this session"
            action={<Button icon="download" variant="primary" onClick={() => openTransfer({ operation: "restore", revision: "" })}>Restore by revision ID</Button>}>
            <Table cols={["Revision", "Source", "Actions"]} rows={[...revisions.entries()].map(([key, row]) => ({
              key, cells: [<code className="workbench-path">{row.revision}</code>, <span className="workbench-path">{row.source}</span>,
                <div className="actions row-actions">
                  <Button onClick={() => openTransfer({ operation: "restore", revision: row.revision, vault: row.vault })}>Restore</Button>
                  <Button onClick={() => setRevisionIntent({ mode: "inspect", vault: row.vault, revision: row.revision })}>Details</Button>
                  <Button onClick={() => openTransfer({ operation: "verify", revision: row.revision, vault: row.vault })}>Verify</Button>
                  <Button onClick={() => setRevisionIntent({ mode: "compare", vault: row.vault, revision: row.revision })}>Compare</Button>
                  <Button disabled={!snapshotRepositories.some((item) => samePath(item.path, row.vault))}
                    onClick={() => setSnapshotIntent({ vault: row.vault, revision: row.revision })}>Name</Button>
                  <Button disabled>Rollback</Button><Button disabled>Pin</Button>
                </div>],
            }))} empty="No working-copy base or sync revision is available yet." />
          </Panel>
        </Page>}
        {view === "storage" && <Page title="Storage" actions={<div className="actions"><Button icon="workspace" onClick={() => setIntent({ action: "open" })} disabled={!ready}>Open vault</Button><Button icon="plus" variant="primary" onClick={() => setIntent({ action: "create" })} disabled={!ready}>Create vault</Button></div>}>
          <Panel title="Vault repositories"><Table cols={["Repository", "Format", "Projects", "Status", "Actions"]} rows={repositories.map((item) => ({
            key: item.path, cells: [<span className="workbench-path">{item.path}</span>, item.catalog ? "V" + item.catalog.format_version : "—",
              item.catalog?.projects.length ?? "—", <Badge tone={item.catalog ? "ok" : item.error ? "warn" : ""}>{item.catalog ? "Open" : item.error ? "Unavailable" : "Opening"}</Badge>,
              <div className="actions row-actions">
                <Button onClick={() => { chooseRepository(item.path); navigate("workspaces"); }} disabled={!item.catalog}>View projects</Button>
                <Button onClick={() => void library.refreshRepository(item.path)}>Refresh</Button>
                <Button disabled={!ready} onClick={() => void library.forget("repository", item.path).catch((reason) => setFeedback(String(reason)))}>Forget vault</Button>
              </div>],
          }))} empty="Open an existing vault or create a new repository." /></Panel>
          <Panel title="Working copies" action={<Button icon="link" onClick={() => setIntent({ action: "attach" })} disabled={!ready}>Attach working copy</Button>}>
            <Table cols={["Project", "State folder", "Status", "Actions"]} rows={copies.map((item) => {
              const record = item.copy;
              return { key: item.path, cells: [record?.project ?? "—", <span className="workbench-path">{item.path}</span>,
                <Badge tone={record?.recovery_required || item.error ? "warn" : ""}>{record?.recovery_required ? "Recovery required" : record ? "Attached" : item.error ? "Unavailable" : "Opening"}</Badge>,
                <div className="actions row-actions">
                  <Button onClick={() => record && copyAction(record.recovery_required ? "recover" : "sync", record)} disabled={!record}>{record?.recovery_required ? "Recover" : "Sync"}</Button>
                  <Button onClick={() => void library.refreshCopy(item.path)}>Refresh</Button>
                  <Button disabled={!ready} onClick={() => void library.forget("copy", item.path).catch((reason) => setFeedback(String(reason)))}>Detach</Button>
                </div>] };
            })} empty="There are no working copies attached to this client." />
          </Panel>
        </Page>}
        <Integrations visible={view === "integrations"} />
        {view === "settings" && <Page title="Settings">
          <Panel title="Appearance"><div className="workbench-actions"><label className="field">Theme
            <select value={theme} onChange={(event) => void saveTheme(event.target.value as Theme)}>
              <option value="auto">System</option><option value="light">Light</option><option value="dark">Dark</option>
            </select>
          </label></div></Panel>
        </Page>}
        {view === "dashboard" && <Page title="Dashboard">
          <div className="workbench-dashboard">
            <Panel title="Workspaces"><div className="workbench-actions"><Badge>{registeredProjects} projects</Badge><Button onClick={() => navigate("workspaces")}>Open workspaces</Button></div></Panel>
            <Panel title="Storage"><div className="workbench-actions"><Badge>{repositories.length} vaults</Badge><Button onClick={() => navigate("storage")}>Open storage</Button></div></Panel>
            <Panel title="Operations"><div className="workbench-actions"><Badge>{running ? "Transfer running" : "Idle"}</Badge><Button onClick={() => navigate("operations")}>Open transfers</Button></div></Panel>
          </div>
          <ActivityTable activity={activity} />
        </Page>}
        {view === "diagnostics" && <Page title="Diagnostics">
          <Panel title="Desktop engine" subtitle="Native transfer diagnostics"><div className="workbench-actions">
            <Button icon="chart" onClick={() => navigate("operations")}>Open live telemetry</Button><Button disabled>Export diagnostics</Button><Button disabled>Service logs</Button>
          </div></Panel>
          <ActivityTable activity={activity} />
        </Page>}
      </main>
    </div>
    {snapshotIntent && <NameSnapshot intent={snapshotIntent} onClose={() => setSnapshotIntent(undefined)} onSaved={(vaultPath) => {
      const registered = snapshotRepositories.find((item) => samePath(item.path, vaultPath));
      if (registered) setSnapshotVault(registered.path);
      setSnapshotRefresh((current) => current + 1);
      setSnapshotIntent(undefined);
    }} />}
    {revisionIntent && <RevisionDialog intent={revisionIntent} onClose={() => setRevisionIntent(undefined)} />}
    {intent && <ManagementDialog intent={intent} onClose={() => setIntent(undefined)} run={async (request) => {
      const path = await library.manage(request);
      if (request.action === "open" || request.action === "create") {
        chooseRepository(path);
        navigate("workspaces");
      }
    }} />}
  </div>;
}
