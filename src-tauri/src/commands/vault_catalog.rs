use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use universal_vault::{
    working, NamedSnapshot, RepositoryCatalog, RevisionDiff, RevisionInfo, SnapshotPage, Vault,
};

#[derive(Serialize)]
pub struct OpenVault {
    path: PathBuf,
    catalog: RepositoryCatalog,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum VaultAction {
    Create {
        vault: PathBuf,
    },
    RegisterWorkspace {
        vault: PathBuf,
        root: PathBuf,
        workspace: String,
    },
    RegisterProject {
        vault: PathBuf,
        workspace: String,
        project: String,
        paths: Vec<String>,
    },
    Bind {
        vault: PathBuf,
        root: PathBuf,
        project: String,
        state: PathBuf,
        policy: Option<PathBuf>,
    },
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn open_vault(vault: PathBuf) -> Result<OpenVault, String> {
    blocking(move || {
        let path = vault.canonicalize()?;
        let catalog = Vault::open(&path)?.project_catalog()?;
        Ok(OpenVault { path, catalog })
    })
    .await
}

#[tauri::command]
pub async fn inspect_working_copy(state: PathBuf) -> Result<working::WorkingCopySummary, String> {
    blocking(move || working::inspect(&state)).await
}

#[tauri::command]
pub async fn manage_vault(request: VaultAction) -> Result<(), String> {
    blocking(move || match request {
        VaultAction::Create { vault } => Vault::init_indexed(&vault).map(|_| ()),
        VaultAction::RegisterWorkspace {
            vault,
            root,
            workspace,
        } => Vault::open(&vault)?.add_workspace(&workspace, &root, 1),
        VaultAction::RegisterProject {
            vault,
            workspace,
            project,
            paths,
        } => Vault::open(&vault)?.add_project(&project, &workspace, None, &paths),
        VaultAction::Bind {
            vault,
            root,
            project,
            state,
            policy,
        } => working::bind(&vault, &root, &project, &state, policy.as_deref()),
    })
    .await
}

#[tauri::command]
pub async fn inspect_revision(vault: PathBuf, revision: String) -> Result<RevisionInfo, String> {
    blocking(move || Vault::open(&vault)?.inspect_revision(&revision)).await
}

#[tauri::command]
pub async fn compare_revisions(
    vault: PathBuf,
    from: String,
    to: String,
    after: Option<String>,
) -> Result<RevisionDiff, String> {
    blocking(move || Vault::open(&vault)?.compare_revisions(&from, &to, after.as_deref())).await
}

#[tauri::command]
pub async fn name_snapshot(
    vault: PathBuf,
    name: String,
    revision: String,
) -> Result<NamedSnapshot, String> {
    blocking(move || Vault::open(&vault)?.name_snapshot(&name, &revision)).await
}

#[tauri::command]
pub async fn list_named_snapshots(
    vault: PathBuf,
    after: Option<String>,
) -> Result<SnapshotPage, String> {
    blocking(move || Vault::open(&vault)?.named_snapshots(after.as_deref())).await
}
