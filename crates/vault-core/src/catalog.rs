//! Format 3. HEAD is replaced under the repository writer lock. All objects
//! reachable from an observed HEAD remain immutable for concurrent readers.
use super::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Seek, SeekFrom};
use std::sync::Arc;
use std::time::Instant;

const MAX_OBJECT: u64 = 128 * 1024 * 1024;
pub(super) const MAX_DOMAIN_RECORDS: usize = 4_000_000;
const MAX_DOMAIN_PACKS: u64 = 131_072;
const CHECKPOINT_INTERVAL: usize = 16;
// A batch holds only small pack descriptors. Limit network concurrency to one
// additional worker, and avoid starting workers at all for small refreshes.
const PACK_PROBE_BATCH: usize = 32;
const MIN_OVERLAP_PACKS: usize = 64;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    repository: String,
    version: u32,
    generation: u64,
    domains: BTreeMap<String, Domain>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Domain {
    generation: u64,
    checkpoint: String,
    deltas: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    version: u32,
    domain: String,
    pack: String,
    size: u64,
    records: BTreeMap<String, format::Location>,
}
#[derive(Default, Serialize)]
pub struct Measurements {
    #[serde(skip)]
    pub head_id: String,
    pub repository_generation: u64,
    pub domain_generation: u64,
    pub index_bytes_read: u64,
    pub local_cache_bytes_read: u64,
    pub pack_opens: u64,
    pub pack_metadata_bytes: u64,
    pub payload_bytes_read: u64,
    pub chunks: usize,
    pub elapsed_us: u128,
}

fn bytes(path: &Path) -> io::Result<Vec<u8>> {
    regular_file(path)?;
    let mut b = Vec::new();
    File::open(path)?.take(MAX_OBJECT + 1).read_to_end(&mut b)?;
    if b.len() as u64 > MAX_OBJECT {
        return Err(invalid("index object exceeds limit"));
    }
    Ok(b)
}
fn head(root: &Path, stats: &mut Measurements) -> io::Result<Head> {
    let b = bytes(&root.join("indexes/HEAD"))?;
    stats.index_bytes_read += b.len() as u64;
    let (digest, data) = b
        .split_at_checked(32)
        .ok_or_else(|| invalid("truncated index head"))?;
    if blake3::hash(data).as_bytes() != digest {
        return Err(invalid("index head checksum"));
    }
    stats.head_id = blake3::Hash::from_bytes(digest.try_into().unwrap())
        .to_hex()
        .to_string();
    let h: Head = serde_json::from_slice(data)?;
    validate_id(&h.repository)?;
    if h.version != 1 {
        return Err(invalid("unsupported index version"));
    }
    Ok(h)
}
fn write_head(root: &Path, h: &Head) -> io::Result<()> {
    let data = serde_json::to_vec(h)?;
    let mut f = NamedTempFile::new_in(root.join("staging"))?;
    f.write_all(blake3::hash(&data).as_bytes())?;
    f.write_all(&data)?;
    progress::measure(Stage::VaultFlush, 0, || f.as_file().sync_all())?;
    #[cfg(test)]
    crate::fault::at("index-head")?;
    progress::measure(Stage::VaultMetadata, 0, || {
        f.persist(root.join("indexes/HEAD"))
            .map(drop)
            .map_err(|e| e.error)
    })?;
    #[cfg(test)]
    crate::fault::at("index-visible")?;
    sync_directory(&root.join("indexes"))
}
fn immutable(path: &Path, b: &[u8], staging: &Path) -> io::Result<()> {
    match publish_bytes(path, b, staging) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && bytes(path)? == b => Ok(()),
        result => result,
    }
}
fn store(root: &Path, item: &impl Serialize) -> io::Result<String> {
    let b = serde_json::to_vec(item)?;
    if b.len() as u64 > MAX_OBJECT {
        return Err(invalid("index object too large"));
    }
    let id = blake3::hash(&b).to_hex().to_string();
    immutable(&root.join("indexes").join(&id), &b, &root.join("staging"))?;
    Ok(id)
}
fn object<T: DeserializeOwned>(
    root: &Path,
    id: &str,
    cache: Option<&Path>,
    stats: &mut Measurements,
) -> io::Result<T> {
    validate_id(id)?;
    let remote = root.join("indexes").join(id);
    if let Some(dir) = cache {
        let local = dir.join(id);
        if let Ok(b) = bytes(&local) {
            stats.local_cache_bytes_read += b.len() as u64;
            if blake3::hash(&b).to_hex().as_str() == id {
                let metadata = safe_metadata(&remote)?;
                if !metadata.is_file() || metadata.len() != b.len() as u64 {
                    return Err(invalid(
                        "cached index object missing or changed on repository",
                    ));
                }
                return Ok(serde_json::from_slice(&b)?);
            }
        }
    }
    let b = bytes(&remote)?;
    stats.index_bytes_read += b.len() as u64;
    if blake3::hash(&b).to_hex().as_str() != id {
        return Err(invalid("index object checksum"));
    }
    if let Some(dir) = cache {
        let mut f = NamedTempFile::new_in(dir)?;
        f.write_all(&b)?;
        f.persist(dir.join(id)).map_err(|e| e.error)?;
    }
    Ok(serde_json::from_slice(&b)?)
}

pub(super) fn init(root: &Path) -> io::Result<()> {
    fs::create_dir(root.join("indexes"))?;
    let checkpoint = store(root, &Vec::<String>::new())?;
    let mut identity = [0; 32];
    getrandom::fill(&mut identity).map_err(io::Error::other)?;
    let mut head = Head {
        repository: blake3::Hash::from_bytes(identity).to_hex().to_string(),
        version: 1,
        ..Default::default()
    };
    for level in [1, 9] {
        let id = Profile::from_level(level)?.hash().to_hex().to_string();
        head.domains.insert(
            id,
            Domain {
                checkpoint: checkpoint.clone(),
                ..Default::default()
            },
        );
    }
    write_head(root, &head)
}

pub(super) fn current(root: &Path, expected: &str) -> io::Result<()> {
    let mut stats = Measurements::default();
    head(root, &mut stats)?;
    if stats.head_id != expected {
        return Err(invalid("repository index changed during publication"));
    }
    Ok(())
}

pub(super) fn remaining_packs(root: &Path, profile: Profile, expected: &str) -> io::Result<u64> {
    let mut stats = Measurements::default();
    let head = head(root, &mut stats)?;
    if stats.head_id != expected {
        return Err(invalid("repository index changed during publication"));
    }
    let domain = head
        .domains
        .get(profile.hash().to_hex().as_str())
        .ok_or_else(|| invalid("missing index domain"))?;
    MAX_DOMAIN_PACKS
        .checked_sub(domain.generation)
        .ok_or_else(|| invalid("domain exceeds pack capacity"))
}

pub(super) fn stage_table(
    root: &Path,
    profile: Profile,
    published: format::Published,
) -> io::Result<String> {
    let table = Table {
        version: 1,
        domain: profile.hash().to_hex().to_string(),
        pack: published.id,
        size: published.size,
        records: published.records.into_iter().collect(),
    };
    store(root, &table)
}

pub(super) fn commit(
    root: &Path,
    profile: Profile,
    expected: &str,
    mut tables: Vec<String>,
) -> io::Result<()> {
    let mut stats = Measurements::default();
    let mut h = head(root, &mut stats)?;
    if stats.head_id != expected {
        return Err(invalid("repository index changed during publication"));
    }
    if tables.is_empty() {
        return Ok(());
    }
    let d = h
        .domains
        .get_mut(profile.hash().to_hex().as_str())
        .ok_or_else(|| invalid("missing index domain"))?;
    let count = tables.len() as u64;
    let generation = d
        .generation
        .checked_add(count)
        .filter(|&n| n <= MAX_DOMAIN_PACKS)
        .ok_or_else(|| invalid("domain exceeds pack capacity"))?;
    d.deltas.append(&mut tables);
    let checkpoint_len = d.deltas.len() / CHECKPOINT_INTERVAL * CHECKPOINT_INTERVAL;
    if checkpoint_len != 0 {
        let mut all: Vec<String> = object(root, &d.checkpoint, None, &mut stats)?;
        all.extend(d.deltas.drain(..checkpoint_len));
        d.checkpoint = store(root, &all)?;
    }
    d.generation = generation;
    h.generation = h
        .generation
        .checked_add(count)
        .ok_or_else(|| invalid("repository generation overflow"))?;
    current(root, expected)?;
    write_head(root, &h)
}

pub(super) fn load(
    vault: &Vault,
    profile: Profile,
    cache: Option<&Path>,
) -> io::Result<(Index, Measurements)> {
    progress::measure(Stage::VaultMetadata, 0, || {
        load_index(vault, profile, cache, &ProbeOptions::default())
    })
}

#[derive(Default)]
struct ProbeOptions {
    #[cfg(test)]
    overlap: Option<bool>,
    #[cfg(test)]
    delay: std::time::Duration,
}

impl ProbeOptions {
    fn overlap(&self, root: &Path) -> bool {
        #[cfg(test)]
        if let Some(overlap) = self.overlap {
            return overlap;
        }
        matches!(
            vault_transport(root),
            "unc" | "mapped_network" | "smb_mount"
        )
    }
    fn checkpoint(&self) -> io::Result<()> {
        #[cfg(test)]
        if !self.delay.is_zero() {
            crate::cancellation::checkpoint()?;
            std::thread::sleep(self.delay);
        }
        crate::cancellation::checkpoint()
    }
}

struct PackProbe {
    path: Arc<PathBuf>,
    size: u64,
    footer: blake3::Hash,
}

impl PackProbe {
    fn check(&self, domain: blake3::Hash, opened: &impl Fn()) -> io::Result<()> {
        self.check_file(domain, opened).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", self.path.display()))
        })
    }

    fn check_file(&self, domain: blake3::Hash, opened: &impl Fn()) -> io::Result<()> {
        let mut file = format::open_pack_metadata(&self.path)?;
        opened();
        if file.metadata()?.len() != self.size {
            return Err(invalid("indexed pack size mismatch"));
        }
        let mut header = [0; 40];
        file.read_exact(&mut header)?;
        file.seek(SeekFrom::End(-32))?;
        let mut footer = [0; 32];
        file.read_exact(&mut footer)?;
        if &header[..8] != b"UVPACK02"
            || &header[8..] != domain.as_bytes()
            || &footer != self.footer.as_bytes()
        {
            return Err(invalid("indexed pack identity mismatch"));
        }
        Ok(())
    }
}

fn probe_batch(
    probes: &[PackProbe],
    domain: blake3::Hash,
    opened: &(impl Fn() + Sync),
    options: &ProbeOptions,
) -> io::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let failed = AtomicBool::new(false);
    let check = |probes: &[PackProbe]| {
        for probe in probes {
            if failed.load(Ordering::Relaxed) {
                break;
            }
            if let Err(error) = options
                .checkpoint()
                .and_then(|()| probe.check(domain, opened))
            {
                failed.store(true, Ordering::Relaxed);
                return Err(error);
            }
        }
        Ok(())
    };
    crate::cancellation::checkpoint()?;
    if probes.len() < 2 {
        return check(probes);
    }
    let (first, second) = probes.split_at(probes.len().div_ceil(2));
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .spawn_scoped(scope, crate::cancellation::inherit(|| check(second)));
        match worker {
            Ok(worker) => {
                let first_result = check(first);
                let second_result = worker
                    .join()
                    .map_err(|_| io::Error::other("index pack probe worker panicked"))?;
                first_result.and(second_result)
            }
            Err(_) => check(probes),
        }
    })
}

fn load_index(
    vault: &Vault,
    profile: Profile,
    cache: Option<&Path>,
    options: &ProbeOptions,
) -> io::Result<(Index, Measurements)> {
    let started = Instant::now();
    if let Some(cache) = cache {
        directory(cache)?;
    }
    let mut stats = Measurements::default();
    let h = head(&vault.root, &mut stats)?;
    // Serialize local observations before accepting a new HEAD. A lagging
    // share must not roll a client back to an older or forked generation.
    let mut receipt = None;
    if let Some(dir) = cache {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("refresh.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let path = dir.join(format!("seen-{}", h.repository));
        let identity = stats.head_id.clone();
        let value = (h.generation, identity);
        let changed = match bytes(&path) {
            Ok(raw) => {
                let old: (u64, String) = serde_json::from_slice(&raw)?;
                if old.0 > value.0 || (old.0 == value.0 && old.1 != value.1) {
                    return Err(invalid("stale or forked repository generation"));
                }
                old != value
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => return Err(e),
        };
        receipt = Some((WriterLock(lock), path, value, changed));
    }
    let id = profile.hash().to_hex().to_string();
    let d = h
        .domains
        .get(&id)
        .ok_or_else(|| invalid("missing domain index"))?;
    if d.generation > MAX_DOMAIN_PACKS {
        return Err(invalid("domain exceeds pack capacity"));
    }
    let mut tables: Vec<String> = object(&vault.root, &d.checkpoint, cache, &mut stats)?;
    tables.extend(d.deltas.iter().cloned());
    if tables.len() as u64 != d.generation || d.generation > h.generation {
        return Err(invalid("index generation mismatch"));
    }
    let dir = vault.packs(Some(profile))?;
    let domain = profile.hash();
    let overlap =
        cache.is_some() && tables.len() >= MIN_OVERLAP_PACKS && options.overlap(&vault.root);
    let mut pending = Vec::new();
    let opened = progress::metadata_pack_counter();
    let mut index = Index::new();
    for digest in tables {
        crate::cancellation::checkpoint()?;
        let table: Table = object(&vault.root, &digest, cache, &mut stats)?;
        if table.version != 1 || table.domain != id {
            return Err(invalid("index domain/version mismatch"));
        }
        validate_id(&table.pack)?;
        let path = dir.join(format!("{}.bin", table.pack));
        if !(114..=format::PACK_LIMIT + 32).contains(&table.size) {
            return Err(invalid(format!(
                "{}: indexed pack size mismatch",
                path.display()
            )));
        }
        let probe = PackProbe {
            path: Arc::new(path),
            size: table.size,
            footer: format::chunk_id(&table.pack)?,
        };
        if !overlap {
            options.checkpoint()?;
            probe.check(domain, &opened)?;
            stats.pack_opens += 1;
            stats.pack_metadata_bytes += 72;
        }
        if table.records.len() > MAX_DOMAIN_RECORDS - index.len() {
            return Err(invalid("domain exceeds index entry capacity"));
        }
        let mut records: Vec<_> = table.records.into_iter().collect();
        records.sort_by_key(|(_, l)| l.offset);
        let mut cursor = 40;
        for (key, mut l) in records {
            validate_id(&key)?;
            if !l.pack.as_os_str().is_empty()
                || l.offset != cursor + 41
                || l.raw == 0
                || l.raw as usize > CHUNK_SIZE
                || !(l.codec == 0 && l.stored == l.raw
                    || l.codec == 1 && l.stored > 0 && l.stored < l.raw)
            {
                return Err(invalid("invalid index bounds or codec"));
            }
            cursor = l.offset + u64::from(l.stored);
            if cursor > table.size - 32 {
                return Err(invalid("record exceeds indexed pack"));
            }
            l.pack = probe.path.clone();
            if index.insert(format::chunk_id(&key)?, l).is_some() {
                return Err(invalid("duplicate domain record"));
            }
        }
        if cursor != table.size - 32 {
            return Err(invalid("index does not cover pack"));
        }
        if overlap {
            pending.push(probe);
            if pending.len() == PACK_PROBE_BATCH {
                probe_batch(&pending, domain, &opened, options)?;
                stats.pack_opens += pending.len() as u64;
                stats.pack_metadata_bytes += pending.len() as u64 * 72;
                pending.clear();
            }
        }
    }
    if !pending.is_empty() {
        probe_batch(&pending, domain, &opened, options)?;
        stats.pack_opens += pending.len() as u64;
        stats.pack_metadata_bytes += pending.len() as u64 * 72;
    }
    crate::cancellation::checkpoint()?;
    if let Some((_lock, path, value, true)) = receipt {
        let dir = path.parent().unwrap();
        let mut temp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &value)?;
        temp.as_file().sync_all()?;
        crate::cancellation::checkpoint()?;
        temp.persist(&path).map_err(|e| e.error)?;
        sync_directory(dir)?;
    }
    stats.repository_generation = h.generation;
    stats.domain_generation = d.generation;
    stats.chunks = index.len();
    stats.elapsed_us = started.elapsed().as_micros();
    Ok((index, stats))
}

struct HashReader {
    input: io::BufReader<File>,
    hash: blake3::Hasher,
}
impl Read for HashReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}

pub(super) fn scrub(index: &Index, stats: &mut Measurements) -> io::Result<()> {
    let start = Instant::now();
    let mut packs = BTreeMap::<&Path, Vec<(&blake3::Hash, &format::Location)>>::new();
    for (id, location) in index {
        packs
            .entry(&location.pack)
            .or_default()
            .push((id, location));
    }
    for (path, mut records) in packs {
        crate::cancellation::checkpoint()?;
        let file = File::open(path)?;
        progress::pack_access(progress::PackAccess::Verification);
        let mut reader = HashReader {
            input: io::BufReader::with_capacity(256 * 1024, file),
            hash: blake3::Hasher::new(),
        };
        let mut header = [0; 40];
        reader.read_exact(&mut header)?;
        stats.pack_opens += 1;
        stats.pack_metadata_bytes += 40;
        records.sort_by_key(|(_, l)| l.offset);
        for (id, l) in records {
            let mut record = [0; 41];
            reader.read_exact(&mut record)?;
            if &record[..32] != id.as_bytes()
                || record[32..36] != l.raw.to_le_bytes()
                || record[36..40] != l.stored.to_le_bytes()
                || record[40] != l.codec
            {
                return Err(invalid("physical record and index disagree"));
            }
            format::decode_record(id, l, &mut reader)?;
            stats.pack_metadata_bytes += 41;
            stats.payload_bytes_read += u64::from(l.stored);
        }
        let hash = reader.hash.finalize();
        let mut footer = [0; 32];
        reader.input.read_exact(&mut footer)?;
        if path.file_stem().and_then(|s| s.to_str()) != Some(hash.to_hex().as_str())
            || &footer != hash.as_bytes()
            || reader.input.read(&mut [0])? != 0
        {
            return Err(invalid("physical pack checksum or length mismatch"));
        }
        stats.pack_metadata_bytes += 32;
    }
    stats.elapsed_us += start.elapsed().as_micros();
    Ok(())
}

#[cfg(test)]
fn fixture_commit(
    vault: &Vault,
    profile: Profile,
    range: std::ops::Range<u64>,
    records_per_pack: u64,
) -> (PathBuf, String) {
    let packs = vault.packs(Some(profile)).unwrap();
    let mut tables = Vec::new();
    let mut last = None;
    let mut initial = Measurements::default();
    head(&vault.root, &mut initial).unwrap();
    let empty = Arc::new(PathBuf::new());
    for pack in range {
        let mut bytes = b"UVPACK02".to_vec();
        bytes.extend_from_slice(profile.hash().as_bytes());
        let mut records = BTreeMap::new();
        for n in 0..records_per_pack {
            let raw = (pack * records_per_pack + n).to_le_bytes();
            let hash = blake3::hash(&raw);
            bytes.extend_from_slice(hash.as_bytes());
            bytes.extend_from_slice(&8u32.to_le_bytes());
            bytes.extend_from_slice(&8u32.to_le_bytes());
            bytes.push(0);
            records.insert(
                hash.to_hex().to_string(),
                format::Location {
                    pack: empty.clone(),
                    offset: bytes.len() as u64,
                    raw: 8,
                    stored: 8,
                    codec: 0,
                },
            );
            bytes.extend_from_slice(&raw);
        }
        let hash = blake3::hash(&bytes);
        let id = hash.to_hex().to_string();
        bytes.extend_from_slice(hash.as_bytes());
        // Generated valid fixture records and checksums, outside the timed loads.
        let path = packs.join(format!("{id}.bin"));
        fs::write(&path, &bytes).unwrap();
        let table = stage_table(
            &vault.root,
            profile,
            format::Published {
                id,
                size: bytes.len() as u64,
                records,
            },
        )
        .unwrap();
        last = Some((path, table.clone()));
        tables.push(table);
    }
    commit(&vault.root, profile, &initial.head_id, tables).unwrap();
    last.unwrap()
}

#[cfg(test)]
#[test]
#[ignore = "generates synthetic packs for index qualification"]
fn index_scale_two_million() {
    let parameter = |var, default| match std::env::var(var) {
        Ok(value) => value.parse::<u64>().expect("benchmark count"),
        Err(std::env::VarError::NotPresent) => default,
        Err(error) => panic!("invalid benchmark environment: {error}"),
    };
    let pack_count = parameter("UV_BENCH_PACKS", 2048);
    let records_per_pack = parameter("UV_BENCH_RECORDS_PER_PACK", 1024);
    assert!((1..=MAX_DOMAIN_PACKS).contains(&pack_count));
    assert!((1..=65_536).contains(&records_per_pack));
    let chunk_count = pack_count * records_per_pack;
    assert!(chunk_count <= MAX_DOMAIN_RECORDS as u64);
    let temp = tempfile::tempdir().unwrap();
    let vault = Vault::init_indexed(&temp.path().join("vault")).unwrap();
    let cache = temp.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let profile = Profile::from_level(1).unwrap();
    fixture_commit(&vault, profile, 0..pack_count, records_per_pack);
    for mode in ["cold", "warm"] {
        let (index, stats) = load(&vault, profile, Some(&cache)).unwrap();
        assert_eq!(index.len() as u64, chunk_count);
        assert_eq!(stats.pack_opens, pack_count);
        assert_eq!(stats.payload_bytes_read, 0);
        println!("{mode}: {}", serde_json::to_string(&stats).unwrap());
        if mode == "warm" {
            let mut verify = Measurements::default();
            scrub(&index, &mut verify).unwrap();
            assert_eq!(verify.payload_bytes_read, chunk_count * 8);
            println!("scrub: {}", serde_json::to_string(&verify).unwrap());
        }
    }
    if let Some(delay) = std::env::var_os("UV_BENCH_PROBE_DELAY_MS") {
        assert!(pack_count >= MIN_OVERLAP_PACKS as u64);
        let delay = delay.to_str().unwrap().parse().unwrap();
        for overlap in [false, true, true, false] {
            let (index, stats) = load_index(
                &vault,
                profile,
                Some(&cache),
                &ProbeOptions {
                    overlap: Some(overlap),
                    delay: std::time::Duration::from_millis(delay),
                },
            )
            .unwrap();
            assert_eq!(index.len() as u64, chunk_count);
            assert_eq!(stats.pack_opens, pack_count);
            assert_eq!(stats.pack_metadata_bytes, 72 * pack_count);
            assert_eq!(stats.payload_bytes_read, 0);
            let mode = if overlap { "overlap" } else { "serial" };
            println!(
                "{mode} ({delay} ms/probe): {}",
                serde_json::to_string(&stats).unwrap()
            );
            #[cfg(target_os = "linux")]
            if let Ok(status) = fs::read_to_string("/proc/self/status") {
                if let Some(peak) = status.lines().find(|line| line.starts_with("VmHWM:")) {
                    println!("{mode} process {peak}");
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn warm_refresh_rejects_bad_packs_without_advancing_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let vault = Vault::init_indexed(&temp.path().join("vault")).unwrap();
    let cache = temp.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let profile = Profile::from_level(1).unwrap();
    let (path, table_id) = fixture_commit(&vault, profile, 0..64, 1);
    let load_with = |overlap| {
        load_index(
            &vault,
            profile,
            Some(&cache),
            &ProbeOptions {
                overlap: Some(overlap),
                ..ProbeOptions::default()
            },
        )
    };
    let (_, initial) = load_with(true).unwrap();
    let current_head = head(&vault.root, &mut Measurements::default()).unwrap();
    let receipt = cache.join(format!("seen-{}", current_head.repository));
    let accepted = fs::read(&receipt).unwrap();
    let cached_table = cache.join(&table_id);
    let valid_table = fs::read(&cached_table).unwrap();
    let (_, later_table) = fixture_commit(&vault, profile, 64..65, 1);
    let original = fs::read(&path).unwrap();

    for overlap in [false, true] {
        for (corruption, expected) in [
            ("missing", ""),
            ("size", "indexed pack size mismatch"),
            ("header", "indexed pack identity mismatch"),
            ("domain", "indexed pack identity mismatch"),
            ("footer", "indexed pack identity mismatch"),
        ] {
            let mut damaged = original.clone();
            match corruption {
                "missing" => fs::remove_file(&path).unwrap(),
                _ => {
                    match corruption {
                        "size" => {
                            damaged.pop();
                        }
                        "header" => damaged[0] ^= 1,
                        "domain" => damaged[8] ^= 1,
                        "footer" => *damaged.last_mut().unwrap() ^= 1,
                        _ => unreachable!(),
                    }
                    fs::write(&path, &damaged).unwrap();
                }
            }

            // Put a different valid table at the old table's cache key. The
            // digest must reject it and reload the authoritative old table.
            if corruption == "footer" {
                fs::copy(vault.root.join("indexes").join(&later_table), &cached_table).unwrap();
            }
            let error = load_with(overlap).err().expect("bad pack accepted");
            assert!(
                error.to_string().contains(&*path.to_string_lossy()),
                "{error}"
            );
            if corruption == "missing" {
                assert_eq!(error.kind(), io::ErrorKind::NotFound);
            } else {
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                assert!(error.to_string().contains(expected), "{error}");
            }
            assert_eq!(fs::read(&receipt).unwrap(), accepted);
            assert_eq!(fs::read(&cached_table).unwrap(), valid_table);
            fs::write(&path, &original).unwrap();
        }
    }

    let (sender, samples) = std::sync::mpsc::channel();
    let cancellation = crate::cancellation::Cancellation::default();
    cancellation.request();
    let error = cancellation
        .scope(|| load_with(true))
        .err()
        .expect("cancelled refresh accepted");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read(&receipt).unwrap(), accepted);

    let (index, refreshed) = progress::observe(
        || progress::measure(Stage::VaultMetadata, 0, || load_with(true)),
        move |sample| sender.send(sample).unwrap(),
    )
    .unwrap();
    let sample = samples.try_iter().last().unwrap();
    assert!(sample.finished);
    assert_eq!(sample.pack_accesses.metadata_opens, 65);
    assert_eq!(sample.pack_accesses.payload_opens, 0);
    assert!(sample
        .stages
        .iter()
        .any(|stage| { stage.stage == Stage::VaultMetadata && stage.elapsed_ms > 0.0 }));
    assert_eq!(refreshed.pack_opens, 65);
    assert_eq!(refreshed.pack_metadata_bytes, 72 * 65);
    assert_eq!(refreshed.payload_bytes_read, 0);
    assert_eq!(index.len(), 65);
    assert_eq!(
        refreshed.repository_generation,
        initial.repository_generation + 1
    );
    assert_ne!(fs::read(receipt).unwrap(), accepted);
}

#[cfg(test)]
#[test]
fn overlapping_pack_probes_stop_after_cancellation() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir().unwrap();
    let vault = Vault::init_indexed(&temp.path().join("vault")).unwrap();
    let profile = Profile::from_level(1).unwrap();
    let (path, _) = fixture_commit(&vault, profile, 0..1, 1);
    let footer = blake3::Hash::from_hex(path.file_stem().unwrap().to_str().unwrap()).unwrap();
    let size = path.metadata().unwrap().len();
    let path = Arc::new(path);
    let probes: Vec<_> = (0..PACK_PROBE_BATCH)
        .map(|_| PackProbe {
            path: path.clone(),
            size,
            footer,
        })
        .collect();
    let cancellation = crate::cancellation::Cancellation::default();
    let opens = AtomicUsize::new(0);
    let opened = || {
        opens.fetch_add(1, Ordering::Relaxed);
        cancellation.request();
    };
    let error = cancellation
        .scope(|| probe_batch(&probes, profile.hash(), &opened, &ProbeOptions::default()))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!((1..=2).contains(&opens.load(Ordering::Relaxed)));
}
