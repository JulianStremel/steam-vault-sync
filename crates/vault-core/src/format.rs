use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::profiles::Profile;
use crate::{invalid, regular_file, sync_directory};

pub(crate) const VERSION: u32 = 1;
pub(crate) const CHUNK_SIZE: usize = 8 * 1024 * 1024;
pub(crate) const PACK_LIMIT: u64 = 256 * 1024 * 1024;
pub(crate) const MANIFEST_LIMIT: u64 = 32 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"UVPACK01";
const HEADER_SIZE: u64 = 41;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub version: u32,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Entry {
    Directory,
    File { size: u64, chunks: Vec<String> },
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Location {
    pub(crate) pack: PathBuf,
    pub(crate) offset: u64,
    pub(crate) raw: u32,
    pub(crate) stored: u32,
    pub(crate) codec: u8,
}

pub(crate) type Index = HashMap<String, Location>;

pub(crate) fn scan_pack(
    path: &Path,
    index: &mut Index,
    profile: Option<Profile>,
) -> io::Result<()> {
    scan_records(path, index, profile, false)
}

// Cold index construction reads and verifies the pack in order through a
// single descriptor. Warm index hits require no pack-payload reads.
pub(crate) fn scan_records(
    path: &Path,
    index: &mut Index,
    profile: Option<Profile>,
    verify: bool,
) -> io::Result<()> {
    regular_file(path)?;
    let file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut file = io::BufReader::with_capacity(if verify { 256 * 1024 } else { 8 * 1024 }, file);
    if !(MAGIC.len() as u64 + HEADER_SIZE..=PACK_LIMIT).contains(&length) {
        return Err(invalid("invalid pack size"));
    }
    let mut magic = [0; 8];
    file.read_exact(&mut magic)?;
    if let Some(profile) = profile {
        let mut domain = [0; 32];
        file.read_exact(&mut domain)?;
        if &magic != b"UVPACK02"
            || &domain != profile.hash().as_bytes()
            || length < 40 + HEADER_SIZE
        {
            return Err(invalid("pack domain/header mismatch"));
        }
    } else if &magic != MAGIC {
        return Err(invalid("unknown pack format"));
    }
    while file.stream_position()? < length {
        let mut header = [0; HEADER_SIZE as usize];
        file.read_exact(&mut header)?;
        let id = blake3::Hash::from_bytes(header[..32].try_into().unwrap())
            .to_hex()
            .to_string();
        let raw = u32::from_le_bytes(header[32..36].try_into().unwrap());
        let stored = u32::from_le_bytes(header[36..40].try_into().unwrap());
        let codec = header[40];
        let offset = file.stream_position()?;
        if raw == 0
            || raw as usize > CHUNK_SIZE
            || stored == 0
            || offset + u64::from(stored) > length
            || !matches!(
                (codec, stored.cmp(&raw)),
                (0, std::cmp::Ordering::Equal) | (1, std::cmp::Ordering::Less)
            )
        {
            return Err(invalid("invalid chunk header"));
        }
        let location = Location {
            pack: path.to_path_buf(),
            offset,
            raw,
            stored,
            codec,
        };
        if verify {
            decode_record(&id, &location, &mut file)?;
        } else {
            file.seek(SeekFrom::Start(offset + u64::from(stored)))?;
        }
        if index.insert(id, location).is_some() {
            return Err(invalid("duplicate chunk record"));
        }
    }
    Ok(())
}

pub(crate) fn read_chunk(id: &str, location: &Location) -> io::Result<Vec<u8>> {
    regular_file(&location.pack)?;
    let mut file = File::open(&location.pack)?;
    file.seek(SeekFrom::Start(location.offset))?;
    decode_record(id, location, &mut file)
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {pub(crate) static DECODES:std::cell::Cell<u64>=const {std::cell::Cell::new(0)};}

pub(super) fn decode_record(
    id: &str,
    location: &Location,
    file: &mut impl Read,
) -> io::Result<Vec<u8>> {
    #[cfg(all(test, target_os = "linux"))]
    DECODES.set(DECODES.get() + 1);
    let mut data = vec![0; location.stored as usize];
    file.read_exact(&mut data)?;
    let raw = match location.codec {
        0 => data,
        1 => zstd::bulk::decompress(&data, location.raw as usize)?,
        _ => return Err(invalid("unknown codec")),
    };
    if raw.len() != location.raw as usize || blake3::hash(&raw).to_hex().as_str() != id {
        return Err(invalid(format!("chunk integrity check failed: {id}")));
    }
    Ok(raw)
}

pub(crate) struct Published {
    pub id: String,
    pub size: u64,
    pub records: Index,
}

pub(crate) struct Pack {
    profile: Option<Profile>,
    temp: NamedTempFile,
    length: u64,
}

impl Pack {
    pub fn new(staging: &Path, profile: Option<Profile>) -> io::Result<Self> {
        let mut temp = NamedTempFile::new_in(staging)?;
        if let Some(profile) = profile {
            temp.write_all(b"UVPACK02")?;
            temp.write_all(profile.hash().as_bytes())?;
        } else {
            temp.write_all(MAGIC)?;
        }
        Ok(Self {
            length: temp.stream_position()?,
            temp,
            profile,
        })
    }

    pub fn append(&mut self, id: blake3::Hash, raw: &[u8]) -> io::Result<()> {
        let compressed = match self.profile {
            Some(profile) => profile.encode(raw)?,
            None => zstd::bulk::compress(raw, 3)?,
        };
        let (codec, data) = if compressed.len() * 100 <= raw.len() * 95 {
            (1, compressed.as_slice())
        } else {
            (0, raw)
        };
        let next_length = self.length + HEADER_SIZE + data.len() as u64;
        if next_length > PACK_LIMIT {
            return Err(invalid(
                "prototype pack limit exceeded (256 MiB of new stored chunks)",
            ));
        }
        self.temp.write_all(id.as_bytes())?;
        self.temp.write_all(&(raw.len() as u32).to_le_bytes())?;
        self.temp.write_all(&(data.len() as u32).to_le_bytes())?;
        self.temp.write_all(&[codec])?;
        self.temp.write_all(data)?;
        self.length = next_length;
        Ok(())
    }

    pub fn publish_indexed(mut self, packs: &Path) -> io::Result<Option<Published>> {
        if self.length == 40 {
            return Ok(None);
        }
        self.temp.flush()?;
        let mut records = Index::new();
        scan_records(self.temp.path(), &mut records, self.profile, true)?;
        for loc in records.values_mut() {
            loc.pack = PathBuf::new();
        }
        self.temp.seek(SeekFrom::Start(0))?;
        let mut hash = blake3::Hasher::new();
        io::copy(self.temp.as_file_mut(), &mut hash)?;
        let digest = hash.finalize();
        self.temp.write_all(digest.as_bytes())?;
        self.temp.as_file().sync_all()?;
        let id = digest.to_hex().to_string();
        let target = packs.join(format!("{id}.bin"));
        #[cfg(test)]
        crate::fault::at("pack-publish")?;
        match self.temp.persist_noclobber(&target) {
            Ok(_) => (),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                regular_file(&target)?;
                let f = File::open(&target)?;
                if f.metadata()?.len() != self.length + 32 {
                    return Err(invalid("existing pack size mismatch"));
                }
                let mut h = blake3::Hasher::new();
                let mut body = f.take(self.length);
                io::copy(&mut body, &mut h)?;
                let mut footer = [0; 32];
                body.into_inner().read_exact(&mut footer)?;
                if h.finalize() != digest || &footer != digest.as_bytes() {
                    return Err(invalid("orphan pack mismatch"));
                }
            }
            Err(e) => return Err(e.error),
        }
        sync_directory(packs)?;
        Ok(Some(Published {
            id,
            size: self.length + 32,
            records,
        }))
    }

    pub fn publish(mut self, packs: &Path) -> io::Result<()> {
        if self.length == if self.profile.is_some() { 40 } else { 8 } {
            return Ok(());
        }
        self.temp.flush()?;
        self.temp.as_file().sync_all()?;
        let mut index = Index::new();
        scan_pack(self.temp.path(), &mut index, self.profile)?;
        for (id, location) in &index {
            read_chunk(id, location)?;
        }
        let name = self
            .temp
            .path()
            .file_name()
            .ok_or_else(|| invalid("missing pack name"))?;
        let target = packs.join(name).with_extension("bin");
        self.temp
            .persist_noclobber(target)
            .map_err(|error| error.error)?;
        sync_directory(packs)
    }
}
