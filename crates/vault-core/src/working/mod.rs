//! Single-client working copies. Repository objects remain immutable.
#[cfg(target_os = "linux")]
mod cache;
#[cfg(all(test, windows))]
mod eviction_vm;
#[cfg(all(test, windows))]
mod eviction_windows;
mod policy;
#[cfg_attr(windows, path = "windows_tree.rs")]
mod tree;
use super::*;
use policy::{Mode, Policy};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

type Inventory = BTreeMap<String, Entry>;
const LOCAL_ENVELOPE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Binding {
    vault: PathBuf,
    root: PathBuf,
    project: String,
    paths: Vec<String>,
    policy: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    base: Option<String>,
    inventory: Inventory,
    // Missing files known to be unmaterialized stay in future revisions.
    absent: BTreeSet<String>,
    hydration: String,
    dirty: bool,
    generation: String,
    journal_policy: Option<String>,
    journal: Option<Operation>,
}

/// Last committed local state, plus any pending journal marker.
#[derive(Serialize)]
pub struct WorkingCopySummary {
    pub state_dir: PathBuf,
    pub vault: PathBuf,
    pub root: PathBuf,
    pub project: String,
    pub paths: Vec<String>,
    pub policy: Option<PathBuf>,
    pub base: Option<String>,
    pub hydration: String,
    pub recovery_required: bool,
    pub can_abandon_sync: bool,
}

#[derive(Serialize)]
pub struct CopyReport {
    pub base: Option<String>,
    pub changes: BTreeMap<String, String>,
    pub eligible_after_qualification: Vec<String>,
    pub execution_enabled: bool,
    pub dry_run: bool,
    pub unmaterialized: BTreeSet<String>,
    pub dirty: bool,
    pub hydration: String,
    pub index_generation: String,
}

/// Qualify candidates against the current tree and archive. No working
/// files are modified. The engine can refresh local cache/state metadata.
pub fn plan_eviction(state: &Path) -> io::Result<CopyReport> {
    cancellation::checkpoint()?;
    let mut copy = Copy::open(state)?;
    let _writer = copy.vault.writer_lock()?;
    if copy.state.journal.is_some() {
        return Err(invalid("interrupted operation: run recover"));
    }
    copy.report(true)
}

/// Hydration decisions from the same three-way comparison used for installation.
#[derive(Debug, Serialize)]
pub struct HydrationPreview {
    pub revision: String,
    pub additions: usize,
    pub conflicts: usize,
    pub replacements_or_removals: usize,
    pub left_unmaterialized: usize,
    pub conflict_paths: Vec<String>,
    pub replacement_paths: Vec<String>,
}

pub fn preview_hydration(state: &Path, revision: &str) -> io::Result<HydrationPreview> {
    cancellation::checkpoint()?;
    let copy = Copy::open(state)?;
    let _writer = copy.vault.writer_lock()?;
    if copy.state.journal.is_some() {
        return Err(invalid("interrupted operation: run recover"));
    }
    let target = copy.manifest(revision)?.entries;
    let base = copy.base()?;
    let local = copy.scan()?;
    let (index, _) = copy.cache()?;
    references(&target, &index)?;
    let plan = copy.hydration_changes(&base, &local, &target)?;
    if plan.conflicts.is_empty() && plan.replacements.is_empty() {
        copy.check_hydration_destinations(&plan.additions)?;
    }
    Ok(HydrationPreview {
        revision: revision.to_owned(),
        additions: plan.additions.len(),
        conflicts: plan.conflicts.len(),
        replacements_or_removals: plan.replacements.len(),
        left_unmaterialized: plan.absent.len(),
        conflict_paths: plan.conflicts.into_iter().take(30).cloned().collect(),
        replacement_paths: plan.replacements.into_iter().take(30).cloned().collect(),
    })
}

struct HydrationChanges<'a> {
    additions: Vec<&'a String>,
    conflicts: Vec<&'a String>,
    replacements: Vec<&'a String>,
    absent: BTreeSet<String>,
}

#[derive(Deserialize)]
struct SavedSummary {
    base: Option<String>,
    hydration: String,
    journal: Option<Operation>,
}

/// Inspect the local state without scanning the worktree or contacting the vault.
/// The saved base and hydration can lag actual files until the next operation.
pub fn inspect(path: &Path) -> io::Result<WorkingCopySummary> {
    let state_dir = directory(path)?;
    local_mount(&state_dir)?;
    let binding: Binding = read_checked(&state_dir.join("binding"))?;
    let state: SavedSummary = read_checked(&state_dir.join("state"))?;
    validate_project(&binding.project)?;
    validate_component(&binding.project)?;
    Ok(WorkingCopySummary {
        state_dir,
        vault: binding.vault,
        root: binding.root,
        project: binding.project,
        paths: binding.paths,
        policy: binding.policy,
        base: state.base,
        hydration: state.hydration,
        recovery_required: state.journal.is_some(),
        can_abandon_sync: state.journal == Some(Operation::Sync),
    })
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Operation {
    Sync,
    Publish(String),
    Hydrate(String),
    Evict(EvictionIntent),
    Purge(EvictionIntent),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvictionIntent {
    path: String,
    revision: String,
    token: String,
    volume: u64,
    file: [u8; 16],
    source_parent: [u8; 16],
    quarantine_parent: [u8; 16],
    content: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u32,
    checksum: String,
    json: String,
}

fn write_checked<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| invalid("missing state directory"))?;
    let mut buffer = BoundedWriter {
        inner: Vec::new(),
        remaining: LOCAL_ENVELOPE_LIMIT,
    };
    serde_json::to_writer(&mut buffer, value)?;
    let json =
        String::from_utf8(buffer.inner).map_err(|_| invalid("invalid state serialization"))?;
    let checksum = blake3::hash(json.as_bytes()).to_hex().to_string();
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        BoundedWriter {
            inner: &mut temp,
            remaining: LOCAL_ENVELOPE_LIMIT,
        },
        &Envelope {
            version: 1,
            json,
            checksum,
        },
    )?;
    progress::measure(Stage::LocalFlush, 0, || temp.as_file().sync_all())?;
    #[cfg(test)]
    crate::fault::at("local-state")?;
    progress::measure(Stage::LocalMetadata, 0, || {
        temp.persist(path).map(drop).map_err(|e| e.error)
    })?;
    progress::measure(Stage::LocalFlush, 0, || sync_directory(dir))
}

fn read_checked<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    regular_file(path)?;
    let file = File::open(path)?;
    if file.metadata()?.len() > LOCAL_ENVELOPE_LIMIT {
        return Err(invalid("local state exceeds envelope capacity"));
    }
    let envelope: Envelope =
        serde_json::from_reader(io::BufReader::new(file.take(LOCAL_ENVELOPE_LIMIT)))?;
    if envelope.version != 1
        || blake3::hash(envelope.json.as_bytes()).to_hex().as_str() != envelope.checksum
    {
        return Err(invalid("local state checksum mismatch"));
    }
    Ok(serde_json::from_str(&envelope.json)?)
}

#[cfg(target_os = "linux")]
pub(super) fn local_mount(path: &Path) -> io::Result<()> {
    // Whitelist local Linux filesystems with inode change timestamps.
    let magic = rustix::fs::fstatfs(File::open(path)?)?.f_type as u32;
    if !matches!(
        magic,
        0x794c7630 | 0xef53 | 0x01021994 | 0x58465342 | 0x9123683e
    ) {
        return Err(invalid(
            "working-copy operations require a supported local Linux filesystem",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn repository_mount(vault: &Vault) -> io::Result<()> {
    // v3 refresh uses the published repository generation, independent of
    // remote inode timestamps. Client state and working files remain local.
    let magic = rustix::fs::fstatfs(File::open(&vault.root)?)?.f_type as u32;
    if vault.indexed && matches!(magic, 0xff534d42 | 0xfe534d42) {
        return Ok(());
    }
    local_mount(&vault.root)
}

#[cfg(windows)]
use tree::local_mount;

#[cfg(windows)]
fn repository_mount(vault: &Vault) -> io::Result<()> {
    if !vault.indexed {
        return Err(invalid(
            "Windows working copies require an indexed (v3) repository",
        ));
    }
    tree::repository_mount(&vault.root)
}

pub fn bind(
    vault: &Path,
    root: &Path,
    project: &str,
    state: &Path,
    policy: Option<&Path>,
) -> io::Result<()> {
    validate_project(project)?;
    validate_component(project)?;
    let vault = Vault::open(vault)?;
    if !vault.strict {
        return Err(invalid("working copies require a strict-format repository"));
    }
    let root = directory(root)?;
    let registration: ownership::Project =
        ownership::read_record(&vault.root.join("projects").join(project))?;
    vault.project_profile(&root, project, &registration.paths)?;
    let parent = directory(
        state
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?;
    let state = parent.join(
        state
            .file_name()
            .ok_or_else(|| invalid("state needs a new directory"))?,
    );
    disjoint(&state, &root)?;
    disjoint(&state, &vault.root)?;
    repository_mount(&vault)?;
    for path in [&parent, &root] {
        local_mount(path)?;
    }
    let policy = policy.map(fs::canonicalize).transpose()?;
    if let Some(p) = &policy {
        disjoint(p, &root)?;
        disjoint(p, &vault.root)?;
    }
    let binding = Binding {
        vault: vault.root,
        root,
        project: project.into(),
        paths: registration.paths,
        policy,
    };
    Policy::load(&binding, &registration.workspace)?;
    // Build the checksummed pair and lock in a sibling directory. A failed
    // bind leaves the requested destination free for a safe retry.
    let mut staged = Builder::new().prefix(".vault-bind-").tempdir_in(&parent)?;
    fs::create_dir(staged.path().join("index"))?;
    File::create_new(staged.path().join("lock"))?.sync_all()?;
    write_checked(
        &staged.path().join("state"),
        &State {
            hydration: "unknown".into(),
            dirty: true,
            ..Default::default()
        },
    )?;
    write_checked(&staged.path().join("binding"), &binding)?;
    #[cfg(test)]
    crate::fault::at("bind-before-publish")?;
    publish_new_directory(staged.path(), &state)?;
    staged.disable_cleanup(true);
    sync_directory(&parent)
}

struct Copy {
    dir: PathBuf,
    binding: Binding,
    vault: Vault,
    state: State,
    profile: Profile,
    root: tree::Root,
    policy: Policy,
    _lock: WriterLock,
}

fn lock_state(path: &Path) -> io::Result<(PathBuf, WriterLock)> {
    let dir = directory(path)?;
    local_mount(&dir)?;
    regular_file(&dir.join("lock"))?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)?;
    Ok((dir, WriterLock(lock)))
}

fn abort_sync(path: &Path) -> io::Result<String> {
    let (dir, _lock) = lock_state(path)?;
    let _: Binding = read_checked(&dir.join("binding"))?;
    let mut state: State = read_checked(&dir.join("state"))?;
    match state.journal {
        None => Ok("idle".into()),
        Some(Operation::Sync) => {
            state.journal = None;
            state.journal_policy = None;
            state.dirty = true;
            write_checked(&dir.join("state"), &state)?;
            Ok("aborted".into())
        }
        Some(_) => Err(invalid(
            "operation may already have published data; run recover",
        )),
    }
}

impl Copy {
    fn open(path: &Path) -> io::Result<Self> {
        let (dir, lock) = progress::measure(Stage::LocalMetadata, 0, || lock_state(path))?;
        let binding: Binding = read_checked(&dir.join("binding"))?;
        validate_project(&binding.project)?;
        let vault = Vault::open(&binding.vault)?;
        if !vault.strict {
            return Err(invalid("working copy requires strict vault"));
        }
        let root = directory(&binding.root)?;
        if root != binding.root {
            return Err(invalid("working root moved"));
        }
        disjoint(&dir, &root)?;
        disjoint(&dir, &vault.root)?;
        local_mount(&root)?;
        progress::measure(Stage::VaultMetadata, 0, || repository_mount(&vault))?;
        let profile = progress::measure(Stage::VaultMetadata, 0, || {
            vault.project_profile(&root, &binding.project, &binding.paths)
        })?;
        for p in &binding.paths {
            validate_path(p)?;
        }
        let reg: ownership::Project =
            ownership::read_record(&vault.root.join("projects").join(&binding.project))?;
        let policy = Policy::load(&binding, &reg.workspace)?;
        let state = read_checked(&dir.join("state"))?;
        Ok(Self {
            dir,
            binding,
            vault,
            state,
            root: tree::open_root(&root)?,
            profile,
            policy,
            _lock: lock,
        })
    }
    fn save(&self) -> io::Result<()> {
        write_checked(&self.dir.join("state"), &self.state)
    }
    fn manifest(&self, id: &str) -> io::Result<Manifest> {
        let m = self.vault.manifest(id)?;
        if m.project != self.binding.project
            || m.domain.as_deref() != Some(self.profile.hash().to_hex().as_str())
            || m.version != 2
            || m.entries.keys().any(|p| {
                !self
                    .binding
                    .paths
                    .iter()
                    .any(|r| p == r || p.strip_prefix(r).is_some_and(|s| s.starts_with('/')))
            })
        {
            return Err(invalid("revision outside bound project or profile"));
        }
        Ok(m)
    }
    fn base(&self) -> io::Result<Inventory> {
        self.state
            .base
            .as_ref()
            .map(|id| self.manifest(id).map(|m| m.entries))
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn scan(&self) -> io::Result<Inventory> {
        tree::scan(&self.root, &self.binding.paths, &self.policy, |_, _| Ok(()))
    }
    fn cache(&self) -> io::Result<(Index, String)> {
        if self.vault.indexed {
            let (index, stats) =
                crate::catalog::load(&self.vault, self.profile, Some(&self.dir.join("index")))?;
            return Ok((index, stats.head_id));
        }
        #[cfg(target_os = "linux")]
        return cache::load(
            &self.dir,
            &self.vault.packs(Some(self.profile))?,
            self.profile,
        );
        #[cfg(windows)]
        Err(invalid(
            "Windows working copies require an indexed (v3) repository",
        ))
    }
    fn finish(
        &mut self,
        id: &str,
        local: Inventory,
        absent: BTreeSet<String>,
        generation: String,
    ) -> io::Result<()> {
        let m = self.manifest(id)?;
        self.state.base = Some(id.into());
        self.state.dirty = m.entries.iter().any(|(p, e)| {
            !absent.contains(p) && local.get(p) != Some(e) && !self.policy.mode(p).excluded()
        }) || local.iter().any(|(p, e)| m.entries.get(p) != Some(e));
        self.state.inventory = local;
        self.state.absent = absent;
        self.state.hydration = if self.state.absent.is_empty() {
            "materialized"
        } else {
            "partial"
        }
        .into();
        self.state.generation = generation;
        self.state.journal = None;
        self.state.journal_policy = None;
        self.save()
    }

    fn sync(&mut self) -> io::Result<String> {
        self.state.journal_policy = Some(self.policy.fingerprint()?);
        self.state.journal = Some(Operation::Sync);
        self.state.dirty = true;
        self.save()?;
        let (index, gen) = self.cache()?;
        let base = self.base()?;
        references(&base, &index)?;
        #[cfg(target_os = "linux")]
        let packs = self.vault.packs(Some(self.profile))?;
        let mut pack = PackSet::new(
            &self.vault,
            Some(self.profile),
            self.vault.indexed.then_some(gen.as_str()),
            index.len(),
        )?;
        let mut store_chunk = |hash: blake3::Hash, bytes: &[u8]| {
            if !index.contains_key(&hash) {
                pack.append(hash, bytes)?;
            }
            Ok(())
        };
        #[cfg(target_os = "linux")]
        let witnesses = read_checked(&self.dir.join("file-cache")).unwrap_or_default();
        // tmpfs can assign the same ctime to consecutive same-size writes.
        // Skip local witnesses there and hash both inventories.
        #[cfg(target_os = "linux")]
        let reuse = (rustix::fs::fstatfs(&self.root)?.f_type as u32 != 0x01021994)
            .then_some((&witnesses, &base));
        #[cfg(target_os = "linux")]
        let local = tree::scan_with_witnesses(
            &self.root,
            &self.binding.paths,
            &self.policy,
            reuse,
            None,
            &mut store_chunk,
        )?;
        #[cfg(windows)]
        let local = tree::scan(
            &self.root,
            &self.binding.paths,
            &self.policy,
            &mut store_chunk,
        )?;
        let mut entries = local.clone();
        for p in &self.state.absent {
            if !self.policy.mode(p).excluded() && !entries.contains_key(p) {
                if let Some(e) = base.get(p) {
                    entries.insert(p.clone(), e.clone());
                }
            }
        }
        let manifest = Manifest {
            version: 2,
            project: self.binding.project.clone(),
            domain: Some(self.profile.hash().to_hex().to_string()),
            entries,
        };
        validate_manifest(&manifest)?;
        let bytes = manifest_bytes(&manifest)?;
        if manifest.entries.is_empty() && !self.vault.indexed {
            let old = blake3::hash(&bytes).to_hex().to_string();
            self.vault
                .manifest(&old)
                .map_err(|_| invalid("new empty revisions require an indexed (v3) repository"))?;
        }
        #[cfg(target_os = "linux")]
        let mut verified = tree::Witnesses::new();
        #[cfg(target_os = "linux")]
        let confirmed = tree::scan_with_witnesses(
            &self.root,
            &self.binding.paths,
            &self.policy,
            None,
            Some(&mut verified),
            |_, _| Ok(()),
        )?;
        #[cfg(windows)]
        let confirmed = self.scan()?;
        if confirmed != local {
            return Err(invalid("source changed during sync"));
        }
        #[cfg(target_os = "linux")]
        if !self.vault.indexed && cache::generation(&packs)? != gen {
            return Err(invalid("source or domain changed during sync"));
        }
        #[cfg(target_os = "linux")]
        write_checked(&self.dir.join("file-cache"), &verified)?;
        pack.finish()?;
        drop(index);
        let (index, gen) = self.cache()?;
        references(&manifest.entries, &index)?;
        let revision = blake3::hash(&bytes).to_hex().to_string();
        // Keep the exact intended bytes before exposing the immutable revision.
        write_checked(&self.dir.join("prepared"), &manifest)?;
        self.state.generation = gen.clone();
        self.state.journal = Some(Operation::Publish(revision.clone()));
        self.save()?;
        drop(index);
        self.publish_checked(&revision, &manifest, &bytes, gen)
    }

    fn publish(&mut self, id: &str) -> io::Result<String> {
        let m: Manifest = read_checked(&self.dir.join("prepared"))?;
        let bytes = manifest_bytes(&m)?;
        if blake3::hash(&bytes).to_hex().as_str() != id {
            return Err(invalid("prepared revision mismatch"));
        }
        let (index, gen) = self.cache()?;
        references(&m.entries, &index)?;
        drop(index);
        self.publish_checked(id, &m, &bytes, gen)
    }

    fn publish_checked(
        &mut self,
        id: &str,
        manifest: &Manifest,
        bytes: &[u8],
        generation: String,
    ) -> io::Result<String> {
        if self.vault.indexed {
            catalog::current(&self.vault.root, &generation)?;
        }
        let path = self.vault.manifest_path(id)?;
        #[cfg(test)]
        crate::fault::at("manifest-publish")?;
        match publish_bytes(&path, bytes, &self.vault.root.join("staging")) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                self.manifest(id)?;
            }
            Err(e) => return Err(e),
        }
        #[cfg(test)]
        tests::interrupt("after-publish")?;
        let local = self.scan()?;
        let absent = self
            .state
            .absent
            .iter()
            .filter(|p| manifest.entries.contains_key(*p) && !local.contains_key(*p))
            .cloned()
            .collect();
        let changes = changes(&self.base()?, &manifest.entries);
        self.finish(id, local, absent, generation)?;
        Ok(serde_json::json!({"revision":id,"changes":changes}).to_string())
    }

    fn report(&mut self, verify_packs: bool) -> io::Result<CopyReport> {
        if self.vault.indexed && verify_packs {
            if let Some(id) = &self.state.base {
                self.vault.verify(id)?;
            }
        }
        let base = self.base()?;
        let local = self.scan()?;
        let (index, gen) = self.cache()?;
        references(&base, &index)?;
        let mut changes = changes(&base, &local);
        for p in &self.state.absent {
            if !local.contains_key(p) {
                changes.insert(p.clone(), "unmaterialized".into());
            }
        }
        #[cfg(test)]
        tests::interrupt("evict-plan")?;
        self.state.dirty = self.state.base.is_none()
            || local.iter().any(|(p, e)| base.get(p) != Some(e))
            || base.keys().any(|p| {
                !local.contains_key(p)
                    && !self.state.absent.contains(p)
                    && !self.policy.mode(p).excluded()
            });
        let candidates: Vec<_> = local
            .iter()
            .filter(|(p, e)| {
                !self.state.dirty
                    && self.state.absent.is_empty()
                    && matches!(e, Entry::File { .. })
                    && self.policy.mode(p) == Mode::Managed
                    && base.get(*p) == Some(*e)
            })
            .map(|(p, _)| p.clone())
            .collect();

        self.state.inventory = local;
        self.state.generation = gen.clone();
        self.save()?;
        Ok(CopyReport {
            base: self.state.base.clone(),
            changes,
            eligible_after_qualification: candidates,
            execution_enabled: false,
            dry_run: true,
            unmaterialized: self.state.absent.clone(),
            dirty: self.state.dirty,
            hydration: self.state.hydration.clone(),
            index_generation: gen,
        })
    }

    fn hydration_changes<'a>(
        &self,
        base: &'a Inventory,
        local: &Inventory,
        target: &'a Inventory,
    ) -> io::Result<HydrationChanges<'a>> {
        let mut additions = Vec::new();
        let mut conflicts = Vec::new();
        let mut replacements = Vec::new();
        let mut absent = BTreeSet::new();
        let names: BTreeSet<_> = base.keys().chain(target.keys()).collect();
        for path in names {
            cancellation::checkpoint()?;
            let mode = self.policy.mode(path);
            let old = base.get(path);
            let here = local.get(path);
            let wanted = target.get(path);
            if here == wanted {
                continue;
            }
            if mode != Mode::Managed {
                if !mode.excluded() && here.is_some() && here != old && wanted != old {
                    conflicts.push(path);
                }
                if here.is_none() && wanted.is_some() {
                    absent.insert(path.clone());
                }
                continue;
            }
            if here.is_none()
                && wanted.is_some()
                && (old.is_none() || self.state.absent.contains(path))
            {
                additions.push(path);
            } else if wanted != old {
                if here == old {
                    replacements.push(path);
                } else {
                    conflicts.push(path);
                }
            }
        }
        Ok(HydrationChanges {
            additions,
            conflicts,
            replacements,
            absent,
        })
    }

    fn check_hydration_destinations(&self, additions: &[&String]) -> io::Result<()> {
        for path in additions {
            cancellation::checkpoint()?;
            tree::check_destination(&self.root, path)?;
        }
        Ok(())
    }

    fn hydrate(&mut self, id: &str) -> io::Result<String> {
        let target = self.manifest(id)?.entries;
        let base = self.base()?;
        let local = self.scan()?;
        let (index, gen) = self.cache()?;
        references(&target, &index)?;
        let HydrationChanges {
            additions,
            conflicts,
            replacements,
            absent,
        } = self.hydration_changes(&base, &local, &target)?;
        if !conflicts.is_empty() || !replacements.is_empty() {
            return Err(invalid(format!("hydration conflicts: {conflicts:?}; clean changes requiring replacement or removal: {replacements:?}")));
        }
        self.check_hydration_destinations(&additions)?;
        self.state.journal_policy = Some(self.policy.fingerprint()?);
        self.state.journal = Some(Operation::Hydrate(id.into()));
        self.save()?;
        let mut reader = format::PackReader::default();
        for &path in &additions {
            tree::install(&self.root, path, &target[path], &index, &mut reader)?;
            #[cfg(test)]
            if matches!(target[path], Entry::File { .. }) {
                crate::fault::at("hydration-installed")?;
                tests::interrupt("after-install")?;
            }
        }
        let local = self.scan()?;
        if additions.iter().any(|p| local.get(*p) != target.get(*p)) {
            return Err(invalid("hydration destination changed during installation"));
        }
        self.finish(id, local, absent, gen)?;
        Ok(id.into())
    }
}

fn changes(old: &Inventory, new: &Inventory) -> BTreeMap<String, String> {
    let mut changes = BTreeMap::new();
    let mut removed = BTreeMap::<&Entry, Vec<&String>>::new();
    let mut added = BTreeMap::<&Entry, Vec<&String>>::new();
    for (p, e) in old {
        if !new.contains_key(p) {
            changes.insert(p.clone(), "deleted".to_owned());
            if matches!(e, Entry::File { .. }) {
                removed.entry(e).or_default().push(p);
            }
        }
    }
    for (p, e) in new {
        let kind = match old.get(p) {
            Some(before) if before == e => "unchanged",
            Some(_) => "modified",
            None => {
                if matches!(e, Entry::File { .. }) {
                    added.entry(e).or_default().push(p);
                }
                "created"
            }
        };
        changes.insert(p.clone(), kind.to_owned());
    }
    for (e, paths) in added {
        if let ([to], Some([from])) = (paths.as_slice(), removed.get(e).map(Vec::as_slice)) {
            changes.remove(*from);
            changes.insert((*to).clone(), format!("renamed from {from}"));
        }
    }
    changes
}

pub fn run(action: &str, state: &Path, revision: Option<&str>) -> io::Result<String> {
    crate::cancellation::checkpoint()?;
    if action == "abort-sync" {
        return abort_sync(state);
    }
    let mut copy = Copy::open(state)?;
    let _writer = copy.vault.writer_lock()?;
    let pending = copy.state.journal.clone();
    if action == "recover" {
        if pending.is_some() && copy.state.journal_policy != Some(copy.policy.fingerprint()?) {
            return Err(invalid("restore operation policy before recovery"));
        }
        return match pending {
            Some(Operation::Sync) => copy.sync(),
            Some(Operation::Publish(id)) => copy.publish(&id),
            Some(Operation::Hydrate(id)) => copy.hydrate(&id),
            Some(Operation::Evict(_) | Operation::Purge(_)) => Err(invalid(
                "eviction recovery requires the qualification backend",
            )),
            None => Ok("idle".into()),
        };
    }
    if pending.is_some() && action == "status" {
        return Ok(
            serde_json::json!({"journal":pending,"base":copy.state.base,"recovery_required":true})
                .to_string(),
        );
    }
    if pending.is_some() {
        return Err(invalid("interrupted operation: run recover"));
    }
    match action {
        "bind-base" => {
            if copy.state.base.is_some() {
                return Err(invalid("working copy already has a base"));
            }
            let id = revision.ok_or_else(|| invalid("revision required"))?;
            let target = copy.manifest(id)?.entries;
            let (index, gen) = copy.cache()?;
            references(&target, &index)?;
            let local = copy.scan()?;
            if local
                .iter()
                .any(|(p, e)| target.get(p).is_some_and(|t| t != e))
            {
                return Err(invalid("divergent existing working files"));
            }
            let absent = target
                .keys()
                .filter(|p| !local.contains_key(*p))
                .cloned()
                .collect();
            copy.finish(id, local, absent, gen)?;
            Ok(id.into())
        }
        "sync" => copy.sync(),
        "hydrate" => copy.hydrate(revision.ok_or_else(|| invalid("revision required"))?),
        "status" | "evict-plan" => Ok(serde_json::to_string(
            &copy.report(action == "evict-plan")?,
        )?),
        _ => Err(invalid("unknown working copy operation")),
    }
}

#[cfg(test)]
mod tests;
#[cfg(all(test, windows))]
mod windows_unc_test;
