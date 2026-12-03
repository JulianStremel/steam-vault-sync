//! Format 3. HEAD is replaced under the repository writer lock. All objects
//! reachable from an observed HEAD remain immutable for concurrent readers.
use super::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Seek, SeekFrom};
use std::time::Instant;

const MAX_OBJECT: u64 = 128 * 1024 * 1024;
const CHECKPOINT_INTERVAL: usize = 16;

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
    f.as_file().sync_all()?;
    #[cfg(test)]
    crate::fault::at("index-head")?;
    f.persist(root.join("indexes/HEAD")).map_err(|e| e.error)?;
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

pub(super) fn commit(
    vault: &Vault,
    profile: Profile,
    published: format::Published,
    expected: &str,
) -> io::Result<()> {
    let domain = profile.hash().to_hex().to_string();
    let mut stats = Measurements::default();
    let mut h = head(&vault.root, &mut stats)?;
    if stats.head_id != expected {
        return Err(invalid("repository index changed during publication"));
    }
    let d = h
        .domains
        .get_mut(&domain)
        .ok_or_else(|| invalid("missing index domain"))?;
    let table = Table {
        version: 1,
        domain,
        pack: published.id,
        size: published.size,
        records: published.records.into_iter().collect(),
    };
    let delta = store(&vault.root, &table)?;
    d.deltas.push(delta);
    if d.deltas.len() >= CHECKPOINT_INTERVAL {
        let mut all: Vec<String> = object(&vault.root, &d.checkpoint, None, &mut stats)?;
        all.append(&mut d.deltas);
        d.checkpoint = store(&vault.root, &all)?;
    }
    d.generation = d
        .generation
        .checked_add(1)
        .ok_or_else(|| invalid("domain generation overflow"))?;
    h.generation = h
        .generation
        .checked_add(1)
        .ok_or_else(|| invalid("repository generation overflow"))?;
    write_head(&vault.root, &h)
}

pub(super) fn load(
    vault: &Vault,
    profile: Profile,
    cache: Option<&Path>,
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
    let mut tables: Vec<String> = object(&vault.root, &d.checkpoint, cache, &mut stats)?;
    tables.extend(d.deltas.iter().cloned());
    if tables.len() as u64 != d.generation || d.generation > h.generation {
        return Err(invalid("index generation mismatch"));
    }
    let dir = vault.packs(Some(profile))?;
    let mut index = Index::new();
    for digest in tables {
        let table: Table = object(&vault.root, &digest, cache, &mut stats)?;
        if table.version != 1 || table.domain != id {
            return Err(invalid("index domain/version mismatch"));
        }
        validate_id(&table.pack)?;
        let path = dir.join(format!("{}.bin", table.pack));
        regular_file(&path)?;
        let mut file = File::open(&path)?;
        stats.pack_opens += 1;
        if file.metadata()?.len() != table.size
            || !(114..=format::PACK_LIMIT + 32).contains(&table.size)
        {
            return Err(invalid("indexed pack size mismatch"));
        }
        let mut header = [0; 40];
        file.read_exact(&mut header)?;
        file.seek(SeekFrom::End(-32))?;
        let mut footer = [0; 32];
        file.read_exact(&mut footer)?;
        stats.pack_metadata_bytes += 72;
        if &header[..8] != b"UVPACK02"
            || &header[8..] != profile.hash().as_bytes()
            || blake3::Hash::from_bytes(footer).to_hex().as_str() != table.pack
        {
            return Err(invalid("indexed pack identity mismatch"));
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
            l.pack = path.clone();
            if index.insert(key, l).is_some() {
                return Err(invalid("duplicate domain record"));
            }
        }
        if cursor != table.size - 32 {
            return Err(invalid("index does not cover pack"));
        }
    }
    if let Some((_lock, path, value, true)) = receipt {
        let dir = path.parent().unwrap();
        let mut temp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &value)?;
        temp.as_file().sync_all()?;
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
    let mut packs = BTreeMap::<&Path, Vec<(&String, &format::Location)>>::new();
    for (id, location) in index {
        packs
            .entry(&location.pack)
            .or_default()
            .push((id, location));
    }
    for (path, mut records) in packs {
        let mut reader = HashReader {
            input: io::BufReader::with_capacity(256 * 1024, File::open(path)?),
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
            if &record[..32]
                != blake3::Hash::from_hex(id)
                    .map_err(|_| invalid("invalid chunk ID"))?
                    .as_bytes()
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
