use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use universal_vault::{cancellation::Cancellation, progress, working, Vault};

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Transfer {
    Sync {
        state: PathBuf,
    },
    Hydrate {
        state: PathBuf,
        revision: String,
    },
    HydrationPreview {
        state: PathBuf,
        revision: String,
    },
    Verify {
        vault: PathBuf,
        revision: String,
    },
    EvictionPlan {
        state: PathBuf,
    },
    AbandonSync {
        state: PathBuf,
    },
    Recover {
        state: PathBuf,
    },
    Restore {
        vault: PathBuf,
        revision: String,
        destination: PathBuf,
    },
}

#[derive(Deserialize)]
struct SyncResult {
    revision: String,
}

#[derive(Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum TransferResult {
    Cancelled,
    HydrationPreview {
        preview: working::HydrationPreview,
    },
    Verify {
        revision: String,
    },
    AbandonSync {
        idle: bool,
    },
    EvictionPlan {
        base: Option<String>,
        change_count: usize,
        candidate_count: usize,
        dirty: bool,
        candidates: Vec<String>,
    },
    Sync {
        revision: String,
    },
    Hydrate {
        revision: String,
    },
    Recover {
        idle: bool,
    },
    Restore {
        output: String,
    },
}

impl Transfer {
    fn run(self) -> std::io::Result<TransferResult> {
        match self {
            Self::Sync { state } => {
                let result = working::run("sync", &state, None)?;
                let SyncResult { revision } = serde_json::from_str(&result)?;
                Ok(TransferResult::Sync { revision })
            }
            Self::Hydrate { state, revision } => {
                let revision = working::run("hydrate", &state, Some(&revision))?;
                Ok(TransferResult::Hydrate { revision })
            }
            Self::HydrationPreview { state, revision } => {
                let preview = working::preview_hydration(&state, &revision)?;
                Ok(TransferResult::HydrationPreview { preview })
            }
            Self::Verify { vault, revision } => {
                Vault::open(&vault)?.verify(&revision)?;
                Ok(TransferResult::Verify { revision })
            }
            Self::EvictionPlan { state } => {
                let plan = working::plan_eviction(&state)?;
                Ok(TransferResult::EvictionPlan {
                    base: plan.base,
                    change_count: plan.changes.len(),
                    candidate_count: plan.eligible_after_qualification.len(),
                    dirty: plan.dirty,
                    candidates: plan
                        .eligible_after_qualification
                        .into_iter()
                        .take(30)
                        .collect(),
                })
            }
            Self::AbandonSync { state } => {
                let idle = working::run("abort-sync", &state, None)? == "idle";
                Ok(TransferResult::AbandonSync { idle })
            }
            Self::Recover { state } => {
                let idle = working::run("recover", &state, None)? == "idle";
                Ok(TransferResult::Recover { idle })
            }
            Self::Restore {
                vault,
                revision,
                destination,
            } => {
                let output = Vault::open(&vault)?.restore(&revision, &destination)?;
                Ok(TransferResult::Restore {
                    output: output.to_string_lossy().into_owned(),
                })
            }
        }
    }
}

type TransferSlot = Arc<Mutex<Option<(u32, Cancellation)>>>;

#[derive(Default)]
pub struct ActiveTransfer(TransferSlot);

struct Claim(TransferSlot);

impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut active) = self.0.lock() {
            *active = None;
        }
    }
}

#[tauri::command]
pub fn cancel_vault_transfer(
    id: u32,
    active: tauri::State<'_, ActiveTransfer>,
) -> Result<bool, String> {
    let slot = active.0.lock().map_err(|error| error.to_string())?;
    if let Some((_, token)) = slot.as_ref().filter(|(current, _)| *current == id) {
        token.request();
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn run_vault_transfer(
    id: u32,
    transfer: Transfer,
    samples: Channel<progress::Sample>,
    active: tauri::State<'_, ActiveTransfer>,
) -> Result<TransferResult, String> {
    let token = Cancellation::default();
    {
        let mut slot = active.0.lock().map_err(|error| error.to_string())?;
        if slot.is_some() {
            return Err("A vault transfer is already running".into());
        }
        *slot = Some((id, token.clone()));
    }
    let claim = Claim(active.0.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let _claim = claim;
        match token.scope(|| {
            progress::observe(
                || transfer.run(),
                move |sample| {
                    // A disconnected receiver must not change the transfer result.
                    let _ = samples.send(sample);
                },
            )
        }) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                Ok(TransferResult::Cancelled)
            }
            result => result,
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}
