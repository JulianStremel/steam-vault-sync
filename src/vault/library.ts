import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Store } from "@tauri-apps/plugin-store";

export type Workspace = { id: string; profile: string };
export type Project = { id: string; workspace: string; profile: string; paths: string[] };
type Catalog = { format_version: number; workspaces: Workspace[]; projects: Project[] };
export type Repository = { path: string; catalog?: Catalog; error?: string };
export type WorkingCopy = {
  state_dir: string;
  vault: string;
  root: string;
  project: string;
  paths: string[];
  policy: string | null;
  base: string | null;
  hydration: string;
  recovery_required: boolean;
  can_abandon_sync: boolean;
};
type CopyEntry = { path: string; copy?: WorkingCopy; error?: string };
type LibraryPaths = { repositories: string[]; workingCopies: string[] };

export type Management =
  | { action: "open"; vault: string }
  | { action: "create"; vault: string }
  | { action: "attach"; state: string }
  | { action: "register_workspace"; vault: string; root: string; workspace: string }
  | { action: "register_project"; vault: string; workspace: string; project: string; paths: string[] }
  | { action: "bind"; vault: string; root: string; project: string; state: string; policy?: string };

const storage = "vault-library.json";
const emptyPaths: LibraryPaths = { repositories: [], workingCopies: [] };
const pathKey = (path: string) => {
  if (path.startsWith("/") || !path.includes("\\")) return path;
  return path.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "").replace(/\\+$/, "").toLowerCase();
};
export const samePath = (a: string, b: string) => pathKey(a) === pathKey(b);

function upsert<T extends { path: string }>(entries: T[], item: T, previousPath = item.path) {
  return [...entries.filter((entry) => !samePath(entry.path, item.path) && !samePath(entry.path, previousPath)), item];
}

function addPath(entries: string[], path: string, previousPath = path) {
  return [...entries.filter((entry) => !samePath(entry, path) && !samePath(entry, previousPath)), path];
}

export function useVaultLibrary() {
  const [repositories, setRepositories] = useState<Repository[]>([]);
  const [copies, setCopies] = useState<CopyEntry[]>([]);
  const [ready, setReady] = useState(false);
  const [error, setError] = useState("");
  const paths = useRef(emptyPaths);
  const persistent = useRef<Store | null>(null);

  const writes = useRef(Promise.resolve());

  function persist(update: (current: LibraryPaths) => LibraryPaths) {
    const write = writes.current.then(async () => {
      const next = update(paths.current);
      const store = persistent.current ?? await Store.load(storage, { defaults: {}, autoSave: false });
      persistent.current = store;
      await store.set("paths", next);
      await store.save();
      paths.current = next;
    });
    writes.current = write.catch(() => {});
    return write;
  }

  async function readRepository(path: string) {
    return invoke<{ path: string; catalog: Catalog }>("open_vault", { vault: path });
  }

  async function readCopy(path: string) {
    const copy = await invoke<WorkingCopy>("inspect_working_copy", { state: path });
    return { path: copy.state_dir, copy };
  }

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const store = await Store.load(storage, { defaults: {}, autoSave: false });
        const saved = await store.get<LibraryPaths>("paths") ?? emptyPaths;
        if (!active) return;
        persistent.current = store;
        paths.current = saved;
        setRepositories(saved.repositories.map((path) => ({ path })));
        setCopies(saved.workingCopies.map((path) => ({ path })));
        setReady(true);
        const loads = [
          ...saved.repositories.map(async (path) => {
            const item = await readRepository(path).catch((reason) => ({ path, error: String(reason) }));
            if (active && paths.current.repositories.some((entry) => samePath(entry, path))) setRepositories((entries) => upsert(entries, item, path));
          }),
          (async () => {
            for (const path of saved.workingCopies) {
              if (!active) break;
              const item = await readCopy(path).catch((reason) => ({ path, error: String(reason) }));
              if (active && paths.current.workingCopies.some((entry) => samePath(entry, path))) setCopies((entries) => upsert(entries, item, path));
            }
          })(),
        ];
        await Promise.all(loads);
      } catch (reason) {
        if (active) setError(String(reason));
      } finally {
        if (active) setReady(true);
      }
    })();
    return () => { active = false; };
  }, []);

  async function refreshCopy(path: string) {
    const saved = paths.current.workingCopies.find((entry) => samePath(entry, path));
    if (!saved) return;
    const item = await readCopy(saved).catch((reason) => ({ path: saved, error: String(reason) }));
    if (paths.current.workingCopies.some((entry) => samePath(entry, saved))) {
      setCopies((entries) => upsert(entries, item, saved));
    }
  }

  async function refreshRepository(path: string) {
    const item = await readRepository(path).catch((reason) => ({ path, error: String(reason) }));
    if (paths.current.repositories.some((entry) => samePath(entry, path))) {
      setRepositories((entries) => upsert(entries, item, path));
    }
  }

  async function forget(kind: "repository" | "copy", path: string) {
    if (kind === "repository") {
      await persist((current) => ({ ...current, repositories: current.repositories.filter((item) => !samePath(item, path)) }));
      setRepositories((entries) => entries.filter((item) => !samePath(item.path, path)));
      return;
    }
    await persist((current) => ({ ...current, workingCopies: current.workingCopies.filter((item) => !samePath(item, path)) }));
    setCopies((entries) => entries.filter((item) => !samePath(item.path, path)));
  }

  async function manage(request: Management) {
    if (request.action === "attach" || request.action === "bind") {
      // A retry can attach a copy that was already created before saving failed.
      if (request.action === "bind") await invoke("manage_vault", { request });
      const item = await readCopy(request.state);
      await persist((current) => ({ ...current, workingCopies: addPath(current.workingCopies, item.path, request.state) }));
      setCopies((entries) => upsert(entries, item, request.state));
      return item.path;
    }

    if (request.action !== "open") await invoke("manage_vault", { request });
    const item = await readRepository(request.vault);
    await persist((current) => ({ ...current, repositories: addPath(current.repositories, item.path, request.vault) }));
    setRepositories((entries) => upsert(entries, item, request.vault));
    return item.path;
  }

  return { repositories, copies, ready, error, manage, forget, refreshCopy, refreshRepository };
}
