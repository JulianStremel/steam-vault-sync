mod catalog;
#[cfg(test)]
mod fault;
mod format;
mod ownership;
pub use ownership::{ProjectRegistration, RepositoryCatalog, WorkspaceRegistration};
pub mod cancellation;
mod pack_set;
mod profiles;
pub mod progress;
mod snapshots;
pub use snapshots::{NamedSnapshot, SnapshotPage};
mod revisions;
pub use revisions::{
    ChangeKind, LogicalSnapshotIdentity, RevisionChange, RevisionDiff, RevisionInfo,
};
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "linux", windows))]
pub mod working;
use pack_set::PackSet;
use profiles::Profile;
use progress::Stage;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::{Builder, NamedTempFile};

use format::{ChunkDigest, Entry, Index, Manifest, Pack, CHUNK_SIZE, MANIFEST_LIMIT, VERSION};

const MARKER: &[u8] = b"{\"format\":\"universal-vault-prototype\",\"version\":1}\n";

const STRICT_MARKER: &[u8] = b"{\"format\":\"universal-vault-prototype\",\"version\":2}\n";

const INDEXED_MARKER:&[u8]=b"{\"format\":\"universal-vault-prototype\",\"version\":3,\"required\":[\"domain-index-v1\",\"empty-manifest\"]}\n";

/// A local prototype repository. Sources must be quiescent and all roots
/// must be controlled by the caller for the duration of an operation.
pub struct Vault {
    root: PathBuf,
    strict: bool,
    indexed: bool,
}

struct WriterLock(File);

impl Drop for WriterLock {
    fn drop(&mut self) {
        // Release at the operation boundary even if another thread forked
        // while this descriptor was open. Close remains the fallback.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

impl Vault {
    /// Initialize only at a new path. Existing directories are never adopted.
    pub fn init(root: &Path) -> io::Result<Self> {
        Self::initialize(root, false, false)
    }

    pub fn init_strict(root: &Path) -> io::Result<Self> {
        Self::initialize(root, true, false)
    }

    pub fn init_indexed(root: &Path) -> io::Result<Self> {
        Self::initialize(root, true, true)
    }

    fn initialize(root: &Path, strict: bool, indexed: bool) -> io::Result<Self> {
        fs::create_dir(root)?;
        let root = directory(root)?;
        observe_vault_transport(&root);
        for name in ["packs", "manifests", "staging"] {
            fs::create_dir(root.join(name))?;
        }
        let lock = File::create_new(root.join("writer.lock"))?;
        lock.sync_all()?;
        if strict {
            profiles::initialize(&root)?;
        }
        if indexed {
            catalog::init(&root)?;
        }
        publish_bytes(
            &root.join("vault.json"),
            if indexed {
                INDEXED_MARKER
            } else if strict {
                STRICT_MARKER
            } else {
                MARKER
            },
            &root.join("staging"),
        )?;
        if let Some(parent) = root.parent() {
            sync_directory(parent)?;
        }
        Ok(Self {
            root,
            strict,
            indexed,
        })
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        progress::measure(Stage::VaultMetadata, 0, || {
            #[cfg(windows)]
            observe_vault_transport(root);
            Self::open_repository(root)
        })
    }

    fn open_repository(root: &Path) -> io::Result<Self> {
        let root = directory(root)?;
        observe_vault_transport(&root);
        let marker = root.join("vault.json");
        regular_file(&marker)?;
        let mut contents = Vec::new();
        File::open(marker)?
            .take(INDEXED_MARKER.len() as u64 + 1)
            .read_to_end(&mut contents)?;
        let indexed = contents == INDEXED_MARKER;
        if indexed {
            directory(&root.join("indexes"))?;
        }
        let strict = indexed || contents == STRICT_MARKER;
        if !strict && contents != MARKER {
            return Err(invalid("unsupported vault format"));
        }
        for name in ["packs", "manifests", "staging"] {
            directory(&root.join(name))?;
        }
        if strict {
            for name in ["profiles", "codecs", "domains", "workspaces", "projects"] {
                directory(&root.join(name))?;
            }
        }
        regular_file(&root.join("writer.lock"))?;
        Ok(Self {
            root,
            strict,
            indexed,
        })
    }

    /// Archive explicitly selected paths relative to a workspace root.
    /// The result is a content-addressed revision. Repeating an unchanged
    /// archive produces the same revision ID.
    pub fn archive(&self, workspace: &Path, project: &str, paths: &[String]) -> io::Result<String> {
        cancellation::checkpoint()?;
        observe_vault_transport(&self.root);
        validate_project(project)?;
        let workspace = directory(workspace)?;
        disjoint(&workspace, &self.root)?;
        if paths.is_empty() {
            return Err(invalid("select at least one path to archive"));
        }
        let _lock = self.writer_lock()?;
        let profile = if self.strict {
            Some(self.project_profile(&workspace, project, paths)?)
        } else {
            None
        };
        let (index, expected) = if self.indexed {
            let (index, stats) = catalog::load(
                self,
                profile.ok_or_else(|| invalid("missing profile"))?,
                None,
            )?;
            (index, Some(stats.head_id))
        } else {
            (self.index(profile)?, None)
        };
        let mut archive = Archive {
            index: &index,
            pack: PackSet::new(self, profile, expected.as_deref(), index.len())?,
            entries: BTreeMap::new(),
            indexed: self.indexed,
            checked: HashSet::new(),
            budget: InventoryBudget::default(),
        };
        let mut selected = BTreeSet::new();
        for path in paths {
            validate_path(path)?;
            let folded = path.to_ascii_lowercase();
            if !selected.insert(folded) {
                return Err(invalid("duplicate selected paths"));
            }
        }
        for path in &selected {
            for (separator, _) in path.match_indices('/') {
                if selected.contains(&path[..separator]) {
                    return Err(invalid("overlapping selected paths"));
                }
            }
        }
        let mut roots: Vec<_> = paths.iter().collect();
        roots.sort_unstable();
        for relative in roots {
            let mut source = workspace.clone();
            for component in relative.split('/') {
                source.push(component);
                safe_metadata(&source)?;
            }
            archive.scan(&source, relative.clone())?;
        }

        let manifest = Manifest {
            version: if self.strict { 2 } else { VERSION },
            domain: profile.map(|p| p.hash().to_hex().to_string()),
            project: project.to_string(),
            entries: archive.entries,
        };
        validate_manifest(&manifest)?;
        let bytes = manifest_bytes(&manifest)?;
        let revision = blake3::hash(&bytes).to_hex().to_string();
        let target = self.manifest_path(&revision)?;
        let already_published = match fs::symlink_metadata(&target) {
            Ok(_) => {
                if self.indexed {
                    self.manifest(&revision)?;
                    if references(&manifest.entries, &index).is_ok() {
                        catalog::current(&self.root, expected.as_deref().unwrap())?;
                        return Ok(revision);
                    }
                    // The source reproduced the exact historical manifest.
                    // Publish any missing index references from this source,
                    // leaving the validated immutable manifest in place.
                    true
                } else {
                    self.verify(&revision)?;
                    return Ok(revision);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        archive.pack.finish()?;
        if self.indexed {
            drop(index);
            references(&manifest.entries, &self.index(profile)?)?;
        }
        if already_published {
            return Ok(revision);
        }
        #[cfg(test)]
        fault::at("manifest-publish")?;
        publish_bytes(&target, &bytes, &self.root.join("staging"))?;
        #[cfg(test)]
        fault::at("manifest-visible")?;
        Ok(revision)
    }

    /// Check the revision ID, paths, chunk hashes and decoded file lengths.
    pub fn verify(&self, revision: &str) -> io::Result<()> {
        observe_vault_transport(&self.root);
        let manifest = self.manifest(revision)?;
        let index = self.index(self.revision_profile(&manifest)?)?;
        let mut reader = format::PackReader::default();
        for entry in manifest.entries.values() {
            if let Entry::File { size, chunks } = entry {
                decode_file_with(&index, *size, chunks, io::sink(), &mut reader, false)?;
            }
        }
        Ok(())
    }

    /// Restore into a newly generated directory under the given parent.
    /// Returns its path only after all files have been verified and written.
    pub fn restore(&self, revision: &str, parent: &Path) -> io::Result<PathBuf> {
        cancellation::checkpoint()?;
        observe_vault_transport(&self.root);
        let parent = directory(parent)?;
        disjoint(&self.root, &parent)?;
        let manifest = self.manifest(revision)?;
        let index = self.index(self.revision_profile(&manifest)?)?;
        #[cfg(any(target_os = "linux", windows))]
        const RESTORE_PREFIX: &str = "~uv-restore-";
        #[cfg(not(any(target_os = "linux", windows)))]
        const RESTORE_PREFIX: &str = "vault-restore-";
        let output = Builder::new().prefix(RESTORE_PREFIX).tempdir_in(&parent)?;
        let mut directories = BTreeSet::new();
        let mut reader = format::PackReader::default();
        for (relative, entry) in manifest.entries {
            cancellation::checkpoint()?;
            let target = output.path().join(relative);
            let directory = match entry {
                Entry::Directory => target.as_path(),
                Entry::File { .. } => target
                    .parent()
                    .ok_or_else(|| invalid("missing output parent"))?,
            };
            progress::measure(Stage::LocalMetadata, 0, || fs::create_dir_all(directory))?;
            for ancestor in directory
                .ancestors()
                .take_while(|path| *path != output.path())
            {
                directories.insert(ancestor.to_path_buf());
            }
            if let Entry::File { size, chunks } = entry {
                let mut file =
                    progress::measure(Stage::LocalMetadata, 0, || File::create_new(&target))?;
                decode_file_with(&index, size, &chunks, &mut file, &mut reader, true)?;
                progress::measure(Stage::LocalFlush, 0, || file.sync_all())?;
                #[cfg(test)]
                fault::at("restore-file-staged")?;
            }
        }
        for directory in directories.iter().rev() {
            cancellation::checkpoint()?;
            progress::measure(Stage::LocalFlush, 0, || sync_directory(directory))?;
        }
        progress::measure(Stage::LocalFlush, 0, || sync_directory(output.path()))?;
        cancellation::checkpoint()?;
        #[cfg(test)]
        fault::at("restore-before-publish")?;
        #[cfg(any(target_os = "linux", windows))]
        let target = {
            let suffix = output
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(RESTORE_PREFIX))
                .ok_or_else(|| invalid("invalid restore staging directory"))?;
            let target = parent.join(format!("vault-restore-{suffix}"));
            progress::measure(Stage::LocalMetadata, 0, || {
                publish_new_directory(output.path(), &target)
            })?;
            let mut output = output;
            output.disable_cleanup(true);
            target
        };
        #[cfg(not(any(target_os = "linux", windows)))]
        let target = output.keep();
        progress::measure(Stage::LocalFlush, 0, || sync_directory(&parent))?;
        Ok(target)
    }

    fn writer_lock(&self) -> io::Result<WriterLock> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.root.join("writer.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;

        Ok(WriterLock(lock))
    }

    fn revision_profile(&self, manifest: &Manifest) -> io::Result<Option<Profile>> {
        match (self.strict, manifest.version, &manifest.domain) {
            (false, 1, None) => Ok(None),
            (true, 2, Some(id)) => Profile::resolve(&self.root, id).map(Some),
            _ => Err(invalid("manifest and repository formats disagree")),
        }
    }

    fn packs(&self, profile: Option<Profile>) -> io::Result<PathBuf> {
        match profile {
            Some(profile) => directory(
                &self
                    .root
                    .join("domains")
                    .join(profile.hash().to_hex().as_str()),
            ),
            None => directory(&self.root.join("packs")),
        }
    }

    pub fn index_report(
        &self,
        level: i32,
        cache: Option<&Path>,
        scrub: bool,
    ) -> io::Result<String> {
        observe_vault_transport(&self.root);
        if !self.indexed {
            return Err(invalid("index report requires format 3"));
        }
        if let Some(dir) = cache {
            disjoint(&directory(dir)?, &self.root)?;
            #[cfg(target_os = "linux")]
            working::local_mount(dir)?;
        }
        let profile = Profile::from_level(level)?;
        Profile::resolve(&self.root, profile.hash().to_hex().as_str())?;
        let (index, mut stats) = catalog::load(self, profile, if scrub { None } else { cache })?;
        if scrub {
            catalog::scrub(&index, &mut stats)?;
        }
        Ok(serde_json::to_string(&stats)?)
    }

    fn index(&self, profile: Option<Profile>) -> io::Result<Index> {
        if self.indexed {
            return Ok(catalog::load(
                self,
                profile.ok_or_else(|| invalid("missing profile"))?,
                None,
            )?
            .0);
        }
        let mut index = Index::new();
        for entry in fs::read_dir(self.packs(profile)?)? {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("bin") {
                return Err(invalid("unexpected entry in pack directory"));
            }
            format::scan_pack(&path, &mut index, profile)?;
        }
        Ok(index)
    }

    fn manifest_path(&self, revision: &str) -> io::Result<PathBuf> {
        validate_id(revision)?;
        Ok(self.root.join("manifests").join(format!("{revision}.json")))
    }

    fn manifest(&self, revision: &str) -> io::Result<Manifest> {
        let path = self.manifest_path(revision)?;
        let mut bytes = Vec::new();
        progress::measure(Stage::VaultMetadata, 0, || {
            regular_file(&path)?;
            File::open(path)?
                .take(MANIFEST_LIMIT + 1)
                .read_to_end(&mut bytes)
        })?;
        if bytes.len() as u64 > MANIFEST_LIMIT || blake3::hash(&bytes).to_hex().as_str() != revision
        {
            return Err(invalid("manifest integrity check failed"));
        }
        let manifest = serde_json::from_slice(&bytes)?;
        validate_manifest(&manifest)?;
        let mut canonical = CanonicalComparison(&bytes);
        if serde_json::to_writer(&mut canonical, &manifest).is_err() || !canonical.0.is_empty() {
            return Err(invalid("noncanonical or duplicate manifest fields"));
        }
        Ok(manifest)
    }
}

struct CanonicalComparison<'a>(&'a [u8]);

impl Write for CanonicalComparison<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(data)
            .ok_or_else(|| invalid("noncanonical manifest"))?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Archive<'a> {
    index: &'a Index,
    pack: PackSet,
    entries: BTreeMap<String, Entry>,
    indexed: bool,
    checked: HashSet<blake3::Hash>,
    budget: InventoryBudget,
}

// A lower bound on eventual JSON size. Reject an oversized inventory before
// allocating its chunk IDs. Canonical serialization still checks the exact size.
#[derive(Default)]
struct InventoryBudget(u64);

impl InventoryBudget {
    fn add(&mut self, path: &str, file_size: u64) -> io::Result<()> {
        self.0 += path.len() as u64 + 20 + 67 * file_size.div_ceil(CHUNK_SIZE as u64);
        if self.0 > MANIFEST_LIMIT {
            return Err(invalid("inventory exceeds manifest capacity"));
        }
        Ok(())
    }
}

struct BoundedWriter<W> {
    inner: W,
    remaining: u64,
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.remaining {
            return Err(invalid("serialized metadata exceeds capacity"));
        }
        let written = self.inner.write(data)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn manifest_bytes(manifest: &Manifest) -> io::Result<Vec<u8>> {
    let mut buffer = BoundedWriter {
        inner: Vec::new(),
        remaining: MANIFEST_LIMIT,
    };
    serde_json::to_writer(&mut buffer, manifest)?;
    Ok(buffer.inner)
}

// Pack membership must be reproducible when retrying an unchanged source.
// Directory enumeration order is a filesystem detail, not a transaction input.
fn sorted_children(path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    progress::measure(Stage::LocalMetadata, 0, || collect_sorted_children(path))
}

fn collect_sorted_children(path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    let mut name_bytes = 0u64;
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name();
        name_bytes += name.len() as u64 + 20;
        if name_bytes > MANIFEST_LIMIT {
            return Err(invalid("directory entries exceed inventory capacity"));
        }
        names.push(name);
    }
    names.sort_unstable();
    Ok(names)
}

impl Archive<'_> {
    fn scan(&mut self, source: &Path, relative: String) -> io::Result<()> {
        cancellation::checkpoint()?;
        validate_path(&relative)?;
        let before = progress::measure(Stage::LocalMetadata, 0, || safe_metadata(source))?;
        self.budget
            .add(&relative, if before.is_file() { before.len() } else { 0 })?;
        let entry = if before.is_dir() {
            for name in sorted_children(source)? {
                let name = name.to_str().ok_or_else(|| invalid("non-UTF-8 path"))?;
                validate_component(name)?;
                self.scan(&source.join(name), format!("{relative}/{name}"))?;
            }
            Entry::Directory
        } else if before.is_file() {
            self.archive_file(source, before.len())?
        } else {
            return Err(invalid("only ordinary files and directories are supported"));
        };
        let after = progress::measure(Stage::LocalMetadata, 0, || safe_metadata(source))?;
        if before.len() != after.len() || before.modified()? != after.modified()? {
            return Err(invalid(format!(
                "source changed during archive: {relative}"
            )));
        }
        if self.entries.insert(relative, entry).is_some() {
            return Err(invalid("overlapping source paths"));
        }
        Ok(())
    }

    fn archive_file(&mut self, source: &Path, size: u64) -> io::Result<Entry> {
        let mut file = progress::measure(Stage::LocalMetadata, 0, || open_archive_source(source))?;
        let mut remaining = size;
        let mut chunks = Vec::new();
        let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
        while remaining != 0 {
            cancellation::checkpoint()?;
            let length = remaining.min(CHUNK_SIZE as u64) as usize;
            let raw = &mut buffer[..length];
            progress::measure(Stage::LocalRead, length as u64, || file.read_exact(raw))?;
            let hash = progress::hash(raw);
            if let Some(location) = self.index.get(&hash) {
                if !self.indexed && self.checked.insert(hash) {
                    format::read_chunk(&hash, location)?;
                }
            } else {
                self.pack.append(hash, raw)?;
            }
            chunks.push(hash.into());
            remaining -= length as u64;
        }
        if file.read(&mut [0])? != 0 {
            return Err(invalid("source file grew during archive"));
        }
        Ok(Entry::File { size, chunks })
    }
}

fn open_archive_source(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Permit readers, but reject existing writers and prevent writes or
        // replacement while this file is being streamed into the archive.
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

fn references(entries: &BTreeMap<String, Entry>, index: &Index) -> io::Result<()> {
    for entry in entries.values() {
        if let Entry::File { size, chunks } = entry {
            let mut left = *size;
            for id in chunks {
                let n = left.min(CHUNK_SIZE as u64);
                if n == 0 || index.get(&id.hash()).map(|l| u64::from(l.raw)) != Some(n) {
                    return Err(invalid(format!(
                        "invalid physical reference {}",
                        id.hash().to_hex()
                    )));
                }
                left -= n;
            }
            if left != 0 {
                return Err(invalid("incomplete file references"));
            }
        }
    }
    Ok(())
}

fn decode_file_with(
    index: &Index,
    size: u64,
    chunks: &[ChunkDigest],
    mut output: impl Write,
    reader: &mut format::PackReader,
    local_write: bool,
) -> io::Result<()> {
    let mut remaining = size;
    for id in chunks {
        cancellation::checkpoint()?;
        let hash = id.hash();
        let location = index
            .get(&hash)
            .ok_or_else(|| invalid(format!("missing chunk: {}", hash.to_hex())))?;
        let bytes = reader.read(&hash, location)?;
        let expected = remaining.min(CHUNK_SIZE as u64);
        if expected == 0 || bytes.len() as u64 != expected {
            return Err(invalid("chunk length disagrees with manifest"));
        }
        if local_write {
            progress::measure(Stage::LocalWrite, expected, || output.write_all(&bytes))?;
        } else {
            output.write_all(&bytes)?;
        }
        remaining -= expected;
    }
    if remaining != 0 {
        return Err(invalid("file length disagrees with manifest"));
    }
    Ok(())
}

fn validate_manifest(manifest: &Manifest) -> io::Result<()> {
    if manifest.entries.is_empty() && manifest.version == 1 {
        return Err(invalid("unsupported or empty manifest"));
    }
    validate_project(&manifest.project)?;
    let mut paths = BTreeMap::new();
    for (path, entry) in &manifest.entries {
        validate_path(path)?;
        if let Entry::File { size, chunks } = entry {
            if size.div_ceil(CHUNK_SIZE as u64) != chunks.len() as u64 {
                return Err(invalid("invalid manifest chunk count"));
            }
        }
        // Include implicit parents so "A/x" and "a/y" collide as well.
        for endpoint in path
            .match_indices('/')
            .map(|(index, _)| index)
            .chain([path.len()])
        {
            let prefix = &path[..endpoint];
            if paths
                .insert(prefix.to_ascii_lowercase(), prefix)
                .is_some_and(|prior| prior != prefix)
            {
                return Err(invalid("case collision in manifest"));
            }
            if endpoint != path.len()
                && matches!(manifest.entries.get(prefix), Some(Entry::File { .. }))
            {
                return Err(invalid("file is also a parent directory"));
            }
        }
    }
    Ok(())
}

fn validate_project(value: &str) -> io::Result<()> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(invalid(
            "project ID must use lowercase ASCII letters, digits or hyphens",
        ));
    }
    Ok(())
}

fn validate_path(path: &str) -> io::Result<()> {
    if path.len() > 1024 || path.split('/').count() > 64 {
        return Err(invalid("path exceeds prototype limits"));
    }
    for component in path.split('/') {
        validate_component(component)?;
    }
    Ok(())
}

fn validate_component(component: &str) -> io::Result<()> {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
    });
    if component.is_empty()
        || component.len() > 255
        || component.ends_with(['.', ' '])
        || reserved
        || !component
            .bytes()
            .all(|byte| (32..127).contains(&byte) && !b"<>:\"/\\|?*~".contains(&byte))
    {
        return Err(invalid(format!(
            "unsupported path component: {component:?}"
        )));
    }
    Ok(())
}

fn validate_id(id: &str) -> io::Result<()> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid("expected a lowercase BLAKE3 ID"));
    }
    Ok(())
}

fn safe_metadata(path: &Path) -> io::Result<Metadata> {
    #[cfg(windows)]
    let metadata = if is_unc(path) {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
            .metadata()?
    } else {
        fs::symlink_metadata(path)?
    };
    #[cfg(not(windows))]
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_symlink() {
        return Err(invalid(format!(
            "symbolic link rejected: {}",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid(format!(
                "reparse point rejected: {}",
                path.display()
            )));
        }
    }
    Ok(metadata)
}

#[cfg(windows)]
fn is_unc(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    )
}

fn observe_vault_transport(path: &Path) {
    if !progress::enabled() {
        return;
    }
    progress::set_transport(vault_transport(path));
}

fn vault_transport(path: &Path) -> &'static str {
    #[cfg(windows)]
    let transport = {
        use std::path::{Component, Prefix};
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

        match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) => "unc",
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
                    // DRIVE_REMOTE = 4 includes drive letters mapped to a share.
                    if unsafe { GetDriveTypeW(drive.as_ptr()) } == 4 {
                        "mapped_network"
                    } else {
                        "local_path"
                    }
                }
                _ => "unknown",
            },
            _ => "unknown",
        }
    };
    #[cfg(target_os = "linux")]
    let transport = match File::open(path)
        .and_then(|file| rustix::fs::fstatfs(file).map_err(Into::into))
        .map(|stat| stat.f_type as u32)
    {
        Ok(0xff534d42 | 0xfe534d42) => "smb_mount",
        Ok(0x6969) => "nfs_mount",
        Ok(_) => "filesystem_path",
        Err(_) => "unknown",
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let transport = {
        let _ = path;
        "filesystem_path"
    };
    transport
}

fn regular_file(path: &Path) -> io::Result<()> {
    if !safe_metadata(path)?.is_file() {
        return Err(invalid(format!(
            "expected a regular file: {}",
            path.display()
        )));
    }
    Ok(())
}

fn directory(path: &Path) -> io::Result<PathBuf> {
    if !safe_metadata(path)?.is_dir() {
        return Err(invalid(format!("expected a directory: {}", path.display())));
    }
    path.canonicalize()
}

fn disjoint(left: &Path, right: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let folded = (
        PathBuf::from(left.to_string_lossy().to_lowercase()),
        PathBuf::from(right.to_string_lossy().to_lowercase()),
    );
    #[cfg(windows)]
    let (left, right) = (folded.0.as_path(), folded.1.as_path());
    if left.starts_with(right) || right.starts_with(left) {
        return Err(invalid("vault and workspace/output roots must be disjoint"));
    }
    Ok(())
}

fn publish_bytes(target: &Path, bytes: &[u8], staging: &Path) -> io::Result<()> {
    progress::measure(Stage::VaultMetadata, bytes.len() as u64, || {
        publish_metadata_file(target, bytes, staging)
    })
}

fn publish_metadata_file(target: &Path, bytes: &[u8], staging: &Path) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(staging)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(target)
        .map_err(|error| error.error)?;
    sync_directory(
        target
            .parent()
            .ok_or_else(|| invalid("missing publication directory"))?,
    )
}

#[cfg(target_os = "linux")]
fn publish_new_directory(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

#[cfg(windows)]
fn publish_new_directory(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // A concurrent publisher must never replace an existing directory.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
