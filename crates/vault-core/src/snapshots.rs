//! Persistent names for published revisions in V3 vaults.
use crate::{
    directory, invalid, ownership, publish_bytes, sync_directory, validate_id, validate_project,
    Vault,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const PAGE_SIZE: usize = 200;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedSnapshot {
    version: u32,
    pub id: String,
    pub name: String,
    pub project: String,
    pub revision: String,
    pub created_unix_seconds: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    checksum: String,
    record: NamedSnapshot,
}

#[derive(Debug, Default, Serialize)]
pub struct SnapshotPage {
    pub snapshots: Vec<NamedSnapshot>,
    pub next_after: Option<String>,
}

fn name(value: &str) -> io::Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
        return Err(invalid(
            "snapshot name must contain 1 to 200 UTF-8 bytes without control characters",
        ));
    }
    Ok(value)
}

fn snapshot_id(project: &str, name: &str) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"universal-vault:named-snapshot:v1\0");
    hash.update(project.as_bytes());
    hash.update(b"\0");
    hash.update(name.as_bytes());
    hash.finalize().to_hex().to_string()
}

fn checked_record(path: &std::path::Path, id: &str) -> io::Result<NamedSnapshot> {
    let saved: Envelope = ownership::read_record(path)?;
    let bytes = serde_json::to_vec(&saved.record)?;
    if blake3::hash(&bytes).to_hex().as_str() != saved.checksum {
        return Err(invalid("named snapshot checksum mismatch"));
    }
    let record = saved.record;
    validate_project(&record.project)?;
    validate_id(&record.revision)?;
    if record.version != 1
        || record.id != id
        || name(&record.name)? != record.name
        || snapshot_id(&record.project, &record.name) != id
    {
        return Err(invalid("invalid named snapshot record"));
    }
    Ok(record)
}

impl Vault {
    fn snapshot_directory(&self) -> io::Result<PathBuf> {
        if !self.indexed {
            return Err(invalid("named snapshots require a V3 repository"));
        }
        Ok(self.root.join("snapshots"))
    }

    /// Name an already published revision. Repeating the same request is
    /// idempotent. A name already bound to another revision is immutable.
    pub fn name_snapshot(&self, label: &str, revision: &str) -> io::Result<NamedSnapshot> {
        let label = name(label)?;
        let folder = self.snapshot_directory()?;
        let _writer = self.writer_lock()?;
        let manifest = self.manifest(revision)?;
        let id = snapshot_id(&manifest.project, label);
        match fs::create_dir(&folder) {
            Ok(()) => sync_directory(&self.root)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        let folder = directory(&folder)?;
        let path = folder.join(format!("{id}.json"));
        let record = NamedSnapshot {
            version: 1,
            id,
            name: label.into(),
            project: manifest.project,
            revision: revision.into(),
            created_unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_secs(),
        };
        let checksum = blake3::hash(&serde_json::to_vec(&record)?)
            .to_hex()
            .to_string();
        let envelope = Envelope { checksum, record };
        let bytes = serde_json::to_vec(&envelope)?;
        match publish_bytes(&path, &bytes, &self.root.join("staging")) {
            Ok(()) => Ok(envelope.record),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let existing = checked_record(&path, &envelope.record.id)?;
                if existing.revision != revision {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "snapshot name already refers to another revision",
                    ));
                }
                Ok(existing)
            }
            Err(error) => Err(error),
        }
    }

    /// Page through immutable names in ID order using bounded metadata memory.
    /// Repositories created before named snapshots correctly start empty.
    pub fn named_snapshots(&self, after: Option<&str>) -> io::Result<SnapshotPage> {
        if let Some(after) = after {
            validate_id(after)?;
        }
        let folder = match directory(&self.snapshot_directory()?) {
            Ok(folder) => folder,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SnapshotPage::default())
            }
            Err(error) => return Err(error),
        };
        let mut ids = BTreeSet::new();
        for entry in fs::read_dir(&folder)? {
            let filename = entry?.file_name();
            let id = filename
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .ok_or_else(|| invalid("invalid named snapshot filename"))?;
            validate_id(id)?;
            if after.is_some_and(|after| id <= after) {
                continue;
            }
            if ids.len() <= PAGE_SIZE || ids.last().is_some_and(|last: &String| id < last.as_str())
            {
                ids.insert(id.to_owned());
                if ids.len() > PAGE_SIZE + 1 {
                    ids.pop_last();
                }
            }
        }
        let more = ids.len() > PAGE_SIZE;
        if more {
            ids.pop_last();
        }
        let next_after = if more { ids.last().cloned() } else { None };
        let snapshots = ids
            .into_iter()
            .map(|id| checked_record(&folder.join(format!("{id}.json")), &id))
            .collect::<io::Result<_>>()?;
        Ok(SnapshotPage {
            snapshots,
            next_after,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_names_are_immutable_and_idempotent() {
        let f = tempfile::tempdir().unwrap();
        let work = f.path().join("work");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("file"), b"before").unwrap();
        let path = f.path().join("vault");
        let vault = Vault::init_indexed(&path).unwrap();
        vault.add_workspace("w", &work, 1).unwrap();
        vault.add_project("p", "w", None, &["file".into()]).unwrap();
        assert!(vault.named_snapshots(None).unwrap().snapshots.is_empty());
        let before = vault.archive(&work, "p", &["file".into()]).unwrap();
        let named = vault.name_snapshot("Before update", &before).unwrap();
        let retry = vault.name_snapshot("Before update", &before).unwrap();
        assert_eq!(named.id, retry.id);
        assert_eq!(named.created_unix_seconds, retry.created_unix_seconds);

        fs::write(work.join("file"), b"after").unwrap();
        let after = vault.archive(&work, "p", &["file".into()]).unwrap();
        assert_eq!(
            vault
                .name_snapshot("Before update", &after)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        let reopened = Vault::open(&path).unwrap();
        let snapshots = reopened.named_snapshots(None).unwrap().snapshots;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].revision, before);
        assert_eq!(snapshots[0].project, "p");
        reopened.verify(&before).unwrap();
        reopened.verify(&after).unwrap();

        let record_path = reopened
            .root
            .join("snapshots")
            .join(format!("{}.json", named.id));
        let mut envelope: Envelope = ownership::read_record(&record_path).unwrap();
        envelope.record.revision = after;
        fs::write(record_path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert!(reopened.named_snapshots(None).is_err());
    }
}

#[test]
#[ignore = "generates 10,000 retained manifests and names around one physical pack"]
fn retained_snapshot_scale() {
    use std::time::Instant;

    let fixture = tempfile::tempdir().unwrap();
    let work = fixture.path().join("work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("file"), b"fixture").unwrap();
    let vault = Vault::init_indexed(&fixture.path().join("vault")).unwrap();
    vault.add_workspace("w", &work, 1).unwrap();
    vault.add_project("p", "w", None, &["file".into()]).unwrap();
    let initial = vault.archive(&work, "p", &["file".into()]).unwrap();
    let mut manifest = vault.manifest(&initial).unwrap();
    let entry = manifest.entries.remove("file").unwrap();
    let snapshots = vault.snapshot_directory().unwrap();
    fs::create_dir(&snapshots).unwrap();

    for index in 0..10_000 {
        let path = format!("file-{index:05}");
        manifest.entries.insert(path.clone(), entry.clone());
        let bytes = crate::manifest_bytes(&manifest).unwrap();
        manifest.entries.remove(&path);
        let revision = blake3::hash(&bytes).to_hex().to_string();
        fs::write(vault.manifest_path(&revision).unwrap(), bytes).unwrap();
        let name = format!("retained-{index:05}");
        let id = snapshot_id("p", &name);
        let record = NamedSnapshot {
            version: 1,
            project: "p".into(),
            id: id.clone(),
            name,
            revision,
            created_unix_seconds: 0,
        };
        let checksum = blake3::hash(&serde_json::to_vec(&record).unwrap())
            .to_hex()
            .to_string();
        fs::write(
            snapshots.join(format!("{id}.json")),
            serde_json::to_vec(&Envelope { checksum, record }).unwrap(),
        )
        .unwrap();
    }
    let started = Instant::now();
    let mut after = None;
    let mut seen = 0;
    let mut pages = 0;
    let mut measured = std::time::Duration::ZERO;
    loop {
        let page_start = Instant::now();
        let page = vault.named_snapshots(after.as_deref()).unwrap();
        measured += page_start.elapsed();
        pages += 1;
        if pages == 1 {
            println!("first page: {:?}", started.elapsed());
        }
        for snapshot in &page.snapshots {
            assert!(after.as_ref().is_none_or(|cursor| cursor < &snapshot.id));
            after = Some(snapshot.id.clone());
            seen += 1;
        }
        if matches!(pages, 1 | 25 | 50) {
            vault.verify(&page.snapshots[0].revision).unwrap();
        }
        if page.next_after.is_none() {
            break;
        }
        assert_eq!(page.next_after, after);
    }
    assert_eq!((seen, pages), (10_000, 50));
    println!("full traversal: {measured:?} for {pages} pages");
}
