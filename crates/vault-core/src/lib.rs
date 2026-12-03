mod catalog;
#[cfg(test)]
mod fault;
mod format;
mod ownership;
mod profiles;
#[cfg(target_os = "linux")]
pub mod working;
use profiles::Profile;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::{Builder, NamedTempFile};

use format::{Entry, Index, Manifest, Pack, CHUNK_SIZE, MANIFEST_LIMIT, VERSION};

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
        let root = directory(root)?;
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
            pack: Pack::new(&self.root.join("staging"), profile)?,
            entries: BTreeMap::new(),
            indexed: self.indexed,
            checked: HashSet::new(),
            new_chunks: HashSet::new(),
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
        for relative in paths {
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
        let bytes = serde_json::to_vec(&manifest)?;
        if bytes.len() as u64 > MANIFEST_LIMIT {
            return Err(invalid("manifest exceeds prototype limit"));
        }
        let revision = blake3::hash(&bytes).to_hex().to_string();
        let target = self.manifest_path(&revision)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                if self.indexed {
                    self.manifest(&revision)?;
                    references(&manifest.entries, &index)?;
                    catalog::current(&self.root, expected.as_deref().unwrap())?;
                } else {
                    self.verify(&revision)?;
                }
                return Ok(revision);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.publish_pack(archive.pack, profile, expected.as_deref())?;
        if self.indexed {
            references(&manifest.entries, &self.index(profile)?)?;
        }
        publish_bytes(&target, &bytes, &self.root.join("staging"))?;
        Ok(revision)
    }

    /// Check the revision ID, paths, chunk hashes and decoded file lengths.
    pub fn verify(&self, revision: &str) -> io::Result<()> {
        let manifest = self.manifest(revision)?;
        let index = self.index(self.revision_profile(&manifest)?)?;
        for entry in manifest.entries.values() {
            if let Entry::File { size, chunks } = entry {
                decode_file(&index, *size, chunks, io::sink())?;
            }
        }
        Ok(())
    }

    /// Restore into a newly generated directory under the given parent.
    /// Returns its path only after all files have been verified and written.
    pub fn restore(&self, revision: &str, parent: &Path) -> io::Result<PathBuf> {
        let parent = directory(parent)?;
        disjoint(&self.root, &parent)?;
        let manifest = self.manifest(revision)?;
        let index = self.index(self.revision_profile(&manifest)?)?;
        let output = Builder::new().prefix("vault-restore-").tempdir_in(parent)?;
        let mut directories = BTreeSet::new();
        for (relative, entry) in manifest.entries {
            let target = output.path().join(relative);
            let directory = match entry {
                Entry::Directory => target.as_path(),
                Entry::File { .. } => target
                    .parent()
                    .ok_or_else(|| invalid("missing output parent"))?,
            };
            fs::create_dir_all(directory)?;
            for ancestor in directory
                .ancestors()
                .take_while(|path| *path != output.path())
            {
                directories.insert(ancestor.to_path_buf());
            }
            if let Entry::File { size, chunks } = entry {
                let mut file = File::create_new(&target)?;
                decode_file(&index, size, &chunks, &mut file)?;
                file.sync_all()?;
            }
        }
        for directory in directories.iter().rev() {
            sync_directory(directory)?;
        }
        sync_directory(output.path())?;
        let target = output.keep();
        if let Some(parent) = target.parent() {
            sync_directory(parent)?;
        }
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

    fn publish_pack(
        &self,
        pack: Pack,
        profile: Option<Profile>,
        expected: Option<&str>,
    ) -> io::Result<()> {
        let dir = self.packs(profile)?;
        if self.indexed {
            let expected = expected.ok_or_else(|| invalid("missing index generation"))?;
            catalog::current(&self.root, expected)?;
            if let Some(published) = pack.publish_indexed(&dir)? {
                catalog::commit(
                    self,
                    profile.ok_or_else(|| invalid("missing profile"))?,
                    published,
                    expected,
                )?;
            }
            Ok(())
        } else {
            pack.publish(&dir)
        }
    }

    pub fn index_report(
        &self,
        level: i32,
        cache: Option<&Path>,
        scrub: bool,
    ) -> io::Result<String> {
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
        regular_file(&path)?;
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MANIFEST_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MANIFEST_LIMIT || blake3::hash(&bytes).to_hex().as_str() != revision
        {
            return Err(invalid("manifest integrity check failed"));
        }
        let manifest = serde_json::from_slice(&bytes)?;
        validate_manifest(&manifest)?;
        if serde_json::to_vec(&manifest)? != bytes {
            return Err(invalid("noncanonical or duplicate manifest fields"));
        }
        Ok(manifest)
    }
}

struct Archive<'a> {
    index: &'a Index,
    pack: Pack,
    entries: BTreeMap<String, Entry>,
    indexed: bool,
    checked: HashSet<String>,
    new_chunks: HashSet<String>,
}

impl Archive<'_> {
    fn scan(&mut self, source: &Path, relative: String) -> io::Result<()> {
        validate_path(&relative)?;
        let before = safe_metadata(source)?;
        let entry = if before.is_dir() {
            for child in fs::read_dir(source)? {
                let child = child?;
                let name = child.file_name();
                let name = name.to_str().ok_or_else(|| invalid("non-UTF-8 path"))?;
                validate_component(name)?;
                self.scan(&child.path(), format!("{relative}/{name}"))?;
            }
            Entry::Directory
        } else if before.is_file() {
            self.archive_file(source, before.len())?
        } else {
            return Err(invalid("only ordinary files and directories are supported"));
        };
        let after = safe_metadata(source)?;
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
        let mut file = File::open(source)?;
        let mut remaining = size;
        let mut chunks = Vec::new();
        let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
        while remaining != 0 {
            let length = remaining.min(CHUNK_SIZE as u64) as usize;
            let raw = &mut buffer[..length];
            file.read_exact(raw)?;
            let hash = blake3::hash(raw);
            let id = hash.to_hex().to_string();
            if let Some(location) = self.index.get(&id) {
                if !self.indexed && self.checked.insert(id.clone()) {
                    format::read_chunk(&id, location)?;
                }
            } else if self.new_chunks.insert(id.clone()) {
                self.pack.append(hash, raw)?;
            }
            chunks.push(id);
            remaining -= length as u64;
        }
        if file.read(&mut [0])? != 0 {
            return Err(invalid("source file grew during archive"));
        }
        Ok(Entry::File { size, chunks })
    }
}

fn references(entries: &BTreeMap<String, Entry>, index: &Index) -> io::Result<()> {
    for entry in entries.values() {
        if let Entry::File { size, chunks } = entry {
            let mut left = *size;
            for id in chunks {
                let n = left.min(CHUNK_SIZE as u64);
                if n == 0 || index.get(id).map(|l| u64::from(l.raw)) != Some(n) {
                    return Err(invalid(format!("invalid physical reference {id}")));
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

fn decode_file(
    index: &Index,
    size: u64,
    chunks: &[String],
    mut output: impl Write,
) -> io::Result<()> {
    let mut remaining = size;
    for id in chunks {
        let location = index
            .get(id)
            .ok_or_else(|| invalid(format!("missing chunk: {id}")))?;
        let bytes = format::read_chunk(id, location)?;
        let expected = remaining.min(CHUNK_SIZE as u64);
        if expected == 0 || bytes.len() as u64 != expected {
            return Err(invalid("chunk length disagrees with manifest"));
        }
        output.write_all(&bytes)?;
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
            for id in chunks {
                validate_id(id)?;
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
    if left.starts_with(right) || right.starts_with(left) {
        return Err(invalid("vault and workspace/output roots must be disjoint"));
    }
    Ok(())
}

fn publish_bytes(target: &Path, bytes: &[u8], staging: &Path) -> io::Result<()> {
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
