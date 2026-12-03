//! Single-client working copies. Repository objects remain immutable.
mod cache;
mod policy;
mod tree;
use super::*;
use policy::{Mode, Policy};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::os::unix::fs::DirBuilderExt;

type Inventory = BTreeMap<String, Entry>;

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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Operation {
    Sync,
    Publish(String),
    Hydrate(String),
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
    let json = serde_json::to_string(value)?;
    let checksum = blake3::hash(json.as_bytes()).to_hex().to_string();
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        &mut temp,
        &Envelope {
            version: 1,
            json,
            checksum,
        },
    )?;
    temp.as_file().sync_all()?;
    #[cfg(test)]
    crate::fault::at("local-state")?;
    temp.persist(path).map_err(|e| e.error)?;
    sync_directory(dir)
}

fn read_checked<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    regular_file(path)?;
    let envelope: Envelope = serde_json::from_reader(File::open(path)?)?;
    if envelope.version != 1
        || blake3::hash(envelope.json.as_bytes()).to_hex().as_str() != envelope.checksum
    {
        return Err(invalid("local state checksum mismatch"));
    }
    Ok(serde_json::from_str(&envelope.json)?)
}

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

fn repository_mount(vault: &Vault) -> io::Result<()> {
    // v3 refresh uses the published repository generation, independent of
    // remote inode timestamps. Client state and working files remain local.
    let magic = rustix::fs::fstatfs(File::open(&vault.root)?)?.f_type as u32;
    if vault.indexed && matches!(magic, 0xff534d42 | 0xfe534d42) {
        return Ok(());
    }
    local_mount(&vault.root)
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
        return Err(invalid("working copies require version 2"));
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
    fs::DirBuilder::new().mode(0o700).create(&state)?;
    fs::create_dir(state.join("index"))?;
    File::create_new(state.join("lock"))?.sync_all()?;
    write_checked(
        &state.join("state"),
        &State {
            hydration: "unknown".into(),
            dirty: true,
            ..Default::default()
        },
    )?;
    write_checked(&state.join("binding"), &binding)?;
    sync_directory(&parent)
}

struct Copy {
    dir: PathBuf,
    binding: Binding,
    vault: Vault,
    state: State,
    profile: Profile,
    root: File,
    policy: Policy,
    _lock: WriterLock,
}

impl Copy {
    fn open(path: &Path) -> io::Result<Self> {
        let dir = directory(path)?;
        local_mount(&dir)?;
        regular_file(&dir.join("lock"))?;
        let lock = File::open(dir.join("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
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
        repository_mount(&vault)?;
        let profile = vault.project_profile(&root, &binding.project, &binding.paths)?;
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
            root: File::open(root)?,
            profile,
            policy,
            _lock: WriterLock(lock),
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
        tree::scan(
            &self.root,
            &self.binding.paths,
            &self.policy,
            None,
            None,
            |_, _| Ok(()),
        )
    }
    fn cache(&self) -> io::Result<(Index, String)> {
        if self.vault.indexed {
            let (index, stats) =
                crate::catalog::load(&self.vault, self.profile, Some(&self.dir.join("index")))?;
            return Ok((index, stats.head_id));
        }
        cache::load(
            &self.dir,
            &self.vault.packs(Some(self.profile))?,
            self.profile,
        )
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
        let packs = self.vault.packs(Some(self.profile))?;
        let mut pack = Pack::new(&self.vault.root.join("staging"), Some(self.profile))?;
        let mut new = HashSet::new();
        let witnesses: tree::Witnesses =
            read_checked(&self.dir.join("file-cache")).unwrap_or_default();
        let local = tree::scan(
            &self.root,
            &self.binding.paths,
            &self.policy,
            Some((&witnesses, &base)),
            None,
            |id, bytes| {
                if !index.contains_key(id) && new.insert(id.to_owned()) {
                    pack.append(
                        blake3::Hash::from_hex(id).map_err(|_| invalid("invalid chunk"))?,
                        bytes,
                    )?;
                }
                Ok(())
            },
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
        let bytes = serde_json::to_vec(&manifest)?;
        if manifest.entries.is_empty() && !self.vault.indexed {
            let old = blake3::hash(&bytes).to_hex().to_string();
            self.vault
                .manifest(&old)
                .map_err(|_| invalid("new empty revisions require an indexed (v3) repository"))?;
        }
        if bytes.len() as u64 > MANIFEST_LIMIT {
            return Err(invalid("manifest too large"));
        }
        let mut verified = tree::Witnesses::new();
        let confirmed = tree::scan(
            &self.root,
            &self.binding.paths,
            &self.policy,
            None,
            Some(&mut verified),
            |_, _| Ok(()),
        )?;
        if confirmed != local || (!self.vault.indexed && cache::generation(&packs)? != gen) {
            return Err(invalid("source or domain changed during sync"));
        }
        write_checked(&self.dir.join("file-cache"), &verified)?;
        self.vault.publish_pack(
            pack,
            Some(self.profile),
            self.vault.indexed.then_some(gen.as_str()),
        )?;
        let (index, gen) = self.cache()?;
        references(&manifest.entries, &index)?;
        let revision = blake3::hash(&bytes).to_hex().to_string();
        // Keep the exact intended bytes before exposing the immutable revision.
        write_checked(&self.dir.join("prepared"), &manifest)?;
        self.state.generation = gen;
        self.state.journal = Some(Operation::Publish(revision.clone()));
        self.save()?;
        self.publish(&revision)
    }

    fn publish(&mut self, id: &str) -> io::Result<String> {
        let m: Manifest = read_checked(&self.dir.join("prepared"))?;
        let bytes = serde_json::to_vec(&m)?;
        if blake3::hash(&bytes).to_hex().as_str() != id {
            return Err(invalid("prepared revision mismatch"));
        }
        let (index, gen) = self.cache()?;
        references(&m.entries, &index)?;
        let path = self.vault.manifest_path(id)?;
        #[cfg(test)]
        crate::fault::at("manifest-publish")?;
        match publish_bytes(&path, &bytes, &self.vault.root.join("staging")) {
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
            .filter(|p| m.entries.contains_key(*p) && !local.contains_key(*p))
            .cloned()
            .collect();
        let changes = changes(&self.base()?, &m.entries);
        self.finish(id, local, absent, gen)?;
        Ok(serde_json::json!({"revision":id,"changes":changes}).to_string())
    }

    fn hydrate(&mut self, id: &str) -> io::Result<String> {
        let target = self.manifest(id)?.entries;
        let base = self.base()?;
        let local = self.scan()?;
        let (index, gen) = self.cache()?;
        references(&target, &index)?;
        let mut additions = Vec::new();
        let mut conflicts = Vec::new();
        let mut replacements = Vec::new();
        let mut absent = BTreeSet::new();
        let names: BTreeSet<_> = base.keys().chain(target.keys()).collect();
        for path in names {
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
        if !conflicts.is_empty() || !replacements.is_empty() {
            return Err(invalid(format!("hydration conflicts: {conflicts:?}; clean changes requiring replacement or removal: {replacements:?}")));
        }
        for path in &additions {
            tree::check_destination(&self.root, path)?;
        }
        self.state.journal_policy = Some(self.policy.fingerprint()?);
        self.state.journal = Some(Operation::Hydrate(id.into()));
        self.save()?;
        for &path in &additions {
            tree::install(&self.root, path, &target[path], &index)?;
            #[cfg(test)]
            if matches!(target[path], Entry::File { .. }) {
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
        "status" | "evict-plan" => {
            if copy.vault.indexed && action == "evict-plan" {
                if let Some(id) = &copy.state.base {
                    copy.vault.verify(id)?;
                }
            }
            let base = copy.base()?;
            let local = copy.scan()?;
            let (index, gen) = copy.cache()?;
            references(&base, &index)?;
            let mut changes = changes(&base, &local);
            for p in &copy.state.absent {
                if !local.contains_key(p) {
                    changes.insert(p.clone(), "unmaterialized".into());
                }
            }
            #[cfg(test)]
            tests::interrupt("evict-plan")?;
            copy.state.dirty = copy.state.base.is_none()
                || local.iter().any(|(p, e)| base.get(p) != Some(e))
                || base.keys().any(|p| {
                    !local.contains_key(p)
                        && !copy.state.absent.contains(p)
                        && !copy.policy.mode(p).excluded()
                });
            let candidates: Vec<_> = local
                .iter()
                .filter(|(p, e)| {
                    !copy.state.dirty
                        && copy.state.absent.is_empty()
                        && matches!(e, Entry::File { .. })
                        && copy.policy.mode(p) == Mode::Managed
                        && base.get(*p) == Some(*e)
                })
                .map(|(p, _)| p)
                .collect();
            let report = serde_json::json!({
                "base":copy.state.base,"changes":changes,"eligible_after_qualification":candidates,
                "execution_enabled":false,"dry_run":true,"unmaterialized":copy.state.absent,
                "dirty":copy.state.dirty,"hydration":copy.state.hydration,"index_generation":gen
            });
            copy.state.inventory = local;
            copy.state.generation = gen;
            copy.save()?;
            Ok(report.to_string())
        }
        _ => Err(invalid("unknown working copy operation")),
    }
}

#[cfg(test)]
mod tests;
