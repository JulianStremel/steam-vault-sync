//! Metadata-only inspection of immutable content-addressed revisions.
use crate::format::Entry;
use crate::{invalid, validate_path, Vault};
use serde::Serialize;
use std::{cmp::Ordering, io};

const CHANGES_PER_PAGE: usize = 200;

#[derive(Debug, Serialize)]
pub struct RevisionInfo {
    pub revision: String,
    pub project: String,
    pub manifest_version: u32,
    pub domain: Option<String>,
    pub files: usize,
    pub directories: usize,
    pub logical_bytes: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

#[derive(Debug, Serialize)]
pub struct RevisionChange {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Default, Serialize)]
pub struct RevisionDiff {
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub changes: Vec<RevisionChange>,
    pub next_after: Option<String>,
}

impl Vault {
    /// Validates and summarizes a manifest without opening any pack.
    pub fn inspect_revision(&self, revision: &str) -> io::Result<RevisionInfo> {
        let manifest = self.manifest(revision)?;
        let mut info = RevisionInfo {
            revision: revision.to_owned(),
            project: manifest.project,
            manifest_version: manifest.version,
            domain: manifest.domain,
            files: 0,
            directories: 0,
            logical_bytes: 0,
        };
        for entry in manifest.entries.values() {
            match entry {
                Entry::Directory => info.directories += 1,
                Entry::File { size, .. } => {
                    info.files += 1;
                    info.logical_bytes = info
                        .logical_bytes
                        .checked_add(*size)
                        .ok_or_else(|| invalid("revision size exceeds the supported range"))?;
                }
            }
        }
        Ok(info)
    }

    /// Compare logical entries in one project and encoding domain.
    /// The cursor is the final path returned by the previous page.
    pub fn compare_revisions(
        &self,
        from: &str,
        to: &str,
        after: Option<&str>,
    ) -> io::Result<RevisionDiff> {
        if let Some(after) = after {
            validate_path(after)?;
        }
        let from = self.manifest(from)?;
        let to = self.manifest(to)?;
        if from.project != to.project || from.version != to.version || from.domain != to.domain {
            return Err(invalid(
                "revisions belong to different projects or encoding domains",
            ));
        }

        let mut old = from.entries.iter().peekable();
        let mut new = to.entries.iter().peekable();
        let mut diff = RevisionDiff::default();
        loop {
            let ordering = match (old.peek(), new.peek()) {
                (Some((a, _)), Some((b, _))) => a.cmp(b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => break,
            };
            let (path, kind) = match ordering {
                Ordering::Less => {
                    diff.removed += 1;
                    (old.next().unwrap().0, ChangeKind::Removed)
                }
                Ordering::Greater => {
                    diff.added += 1;
                    (new.next().unwrap().0, ChangeKind::Added)
                }
                Ordering::Equal => {
                    let (path, a) = old.next().unwrap();
                    let (_, b) = new.next().unwrap();
                    if a == b {
                        continue;
                    }
                    diff.modified += 1;
                    (path, ChangeKind::Modified)
                }
            };
            if after.is_some_and(|after| path.as_str() <= after) {
                continue;
            }
            if diff.changes.len() < CHANGES_PER_PAGE {
                diff.changes.push(RevisionChange {
                    path: path.clone(),
                    kind,
                });
            } else if diff.next_after.is_none() {
                diff.next_after = diff.changes.last().map(|change| change.path.clone());
            }
        }
        Ok(diff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn comparisons_are_sorted_paged_and_payload_free() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("workspace");
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("modified"), b"before").unwrap();
        fs::write(data.join("removed"), b"removed").unwrap();
        let vault = Vault::init_indexed(&fixture.path().join("vault")).unwrap();
        vault.add_workspace("workspace", &root, 1).unwrap();
        vault
            .add_project("project", "workspace", None, &["data".into()])
            .unwrap();
        let from = vault.archive(&root, "project", &["data".into()]).unwrap();
        fs::write(data.join("modified"), b"after").unwrap();
        fs::remove_file(data.join("removed")).unwrap();
        for i in 0..CHANGES_PER_PAGE {
            fs::write(data.join(format!("added-{i:03}")), b"same").unwrap();
        }
        let to = vault.archive(&root, "project", &["data".into()]).unwrap();
        // The metadata path remains usable even with all pack payloads unavailable.
        fs::rename(vault.root.join("packs"), vault.root.join("offline-packs")).unwrap();
        let summary = vault.inspect_revision(&to).unwrap();
        assert_eq!(summary.project, "project");
        assert_eq!(summary.files, CHANGES_PER_PAGE + 1);
        assert_eq!(summary.directories, 1);
        assert_eq!(summary.logical_bytes, (CHANGES_PER_PAGE * 4 + 5) as u64);

        let first = vault.compare_revisions(&from, &to, None).unwrap();
        assert_eq!(
            (first.added, first.removed, first.modified),
            (CHANGES_PER_PAGE, 1, 1)
        );
        assert_eq!(first.changes.len(), CHANGES_PER_PAGE);
        assert!(first
            .changes
            .iter()
            .all(|change| change.kind == ChangeKind::Added));
        let rest = vault
            .compare_revisions(&from, &to, first.next_after.as_deref())
            .unwrap();
        assert_eq!(rest.changes.len(), 2);
        assert_eq!(rest.changes[0].kind, ChangeKind::Modified);
        assert_eq!(rest.changes[1].kind, ChangeKind::Removed);
        assert!(rest.next_after.is_none());
    }
}

/// The storage-independent identity and the verified V3 representation used
/// to calculate it.
#[derive(Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LogicalSnapshotIdentity {
    pub logical_id: String,
    pub physical_revision: String,
    pub project: String,
    pub domain: String,
}

impl Vault {
    /// Hash the ordered namespace and verified whole-file byte streams.
    /// The v1 identity covers only the metadata represented by V3.
    pub fn logical_snapshot_identity(&self, revision: &str) -> io::Result<LogicalSnapshotIdentity> {
        if !self.indexed {
            return Err(invalid("logical snapshot identity requires V3"));
        }
        let manifest = self.manifest(revision)?;
        let index = self.index(self.revision_profile(&manifest)?)?;
        let mut reader = crate::format::PackReader::default();
        let mut logical = blake3::Hasher::new();
        logical.update(b"universal-vault:logical-snapshot:v1\0");
        hash_string(&mut logical, &manifest.project);
        let domain = manifest
            .domain
            .ok_or_else(|| invalid("V3 manifest is missing its encoding domain"))?;
        for (path, entry) in manifest.entries {
            crate::cancellation::checkpoint()?;
            hash_string(&mut logical, &path);
            match entry {
                Entry::Directory => {
                    logical.update(&[0]);
                }
                Entry::File { size, chunks } => {
                    let mut content = blake3::Hasher::new();
                    crate::decode_file_with(
                        &index,
                        size,
                        &chunks,
                        &mut content,
                        &mut reader,
                        false,
                    )?;
                    logical.update(&[1]);
                    logical.update(&size.to_le_bytes());
                    logical.update(content.finalize().as_bytes());
                }
            }
        }
        Ok(LogicalSnapshotIdentity {
            logical_id: logical.finalize().to_hex().to_string(),
            physical_revision: revision.to_owned(),
            project: manifest.project,
            domain,
        })
    }
}

fn hash_string(hash: &mut blake3::Hasher, value: &str) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

#[derive(serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MappingReceipt {
    version: u32,
    checksum: String,
    mapping: LogicalSnapshotIdentity,
}

fn existing_mapping_folder(root: &std::path::Path, id: &str) -> io::Result<std::path::PathBuf> {
    crate::validate_id(id)?;
    let parent = crate::directory(&root.join("logical-mappings"))?;
    crate::directory(&parent.join(id))
}

fn create_mapping_directory(path: &std::path::Path) -> io::Result<std::path::PathBuf> {
    match std::fs::create_dir(path) {
        Ok(()) => crate::sync_directory(
            path.parent()
                .ok_or_else(|| invalid("mapping directory has no parent"))?,
        )?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    crate::directory(path)
}

impl Vault {
    /// Register a verified, immutable logical-to-physical mapping. Selection
    /// among physical representations and garbage collection are separate.
    pub fn record_logical_mapping(&self, revision: &str) -> io::Result<LogicalSnapshotIdentity> {
        let _writer = self.writer_lock()?;
        let mapping = self.logical_snapshot_identity(revision)?;
        let parent = create_mapping_directory(&self.root.join("logical-mappings"))?;
        let folder = create_mapping_directory(&parent.join(&mapping.logical_id))?;
        let checksum = blake3::hash(&serde_json::to_vec(&mapping)?)
            .to_hex()
            .to_string();
        let receipt = MappingReceipt {
            version: 1,
            checksum,
            mapping,
        };
        let path = folder.join(format!("{revision}.json"));
        let bytes = serde_json::to_vec(&receipt)?;
        match crate::publish_bytes(&path, &bytes, &self.root.join("staging")) {
            Ok(()) => Ok(receipt.mapping),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let previous =
                    self.resolve_logical_mapping(&receipt.mapping.logical_id, revision)?;
                if previous != receipt.mapping {
                    return Err(invalid("mapping receipt changed"));
                }
                Ok(previous)
            }
            Err(error) => Err(error),
        }
    }

    /// Check the receipt and physical manifest for an explicit representation.
    pub fn resolve_logical_mapping(
        &self,
        logical: &str,
        physical: &str,
    ) -> io::Result<LogicalSnapshotIdentity> {
        if !self.indexed {
            return Err(invalid("logical mappings require V3"));
        }
        crate::validate_id(physical)?;
        let folder = existing_mapping_folder(&self.root, logical)?;
        let receipt: MappingReceipt =
            crate::ownership::read_record(&folder.join(format!("{physical}.json")))?;
        if receipt.version != 1
            || receipt.mapping.logical_id != logical
            || receipt.mapping.physical_revision != physical
            || blake3::hash(&serde_json::to_vec(&receipt.mapping)?)
                .to_hex()
                .as_str()
                != receipt.checksum
        {
            return Err(invalid("invalid logical mapping receipt"));
        }
        let manifest = self.manifest(physical)?;
        self.revision_profile(&manifest)?;
        if manifest.project != receipt.mapping.project
            || manifest.domain.as_deref() != Some(&receipt.mapping.domain)
        {
            return Err(invalid("logical mapping disagrees with physical manifest"));
        }
        Ok(receipt.mapping)
    }
}

#[test]
fn logical_snapshot_id_matches_across_encoding_domains() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("file"), b"same bytes").unwrap();
    let archive_in = |level| {
        let vault = Vault::init_indexed(&dir.path().join(format!("v{level}"))).unwrap();
        vault.add_workspace("w", &work, level).unwrap();
        vault.add_project("p", "w", None, &["file".into()]).unwrap();
        let revision = vault.archive(&work, "p", &["file".into()]).unwrap();
        let computed = vault.logical_snapshot_identity(&revision).unwrap();
        assert_eq!(vault.record_logical_mapping(&revision).unwrap(), computed);
        assert_eq!(vault.record_logical_mapping(&revision).unwrap(), computed);
        let reopened = Vault::open(&vault.root).unwrap();
        assert_eq!(
            reopened
                .resolve_logical_mapping(&computed.logical_id, &revision)
                .unwrap(),
            computed
        );
        let receipt = vault
            .root
            .join("logical-mappings")
            .join(&computed.logical_id)
            .join(format!("{revision}.json"));
        std::fs::write(receipt, b"damaged receipt").unwrap();
        assert!(reopened
            .resolve_logical_mapping(&computed.logical_id, &revision)
            .is_err());
        computed
    };
    let a = archive_in(1);
    let b = archive_in(9);
    assert_ne!(a.physical_revision, b.physical_revision);
    assert_eq!(a.logical_id, b.logical_id);
}
