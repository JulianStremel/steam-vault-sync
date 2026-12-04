use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::profiles::Profile;
use crate::progress::{measure, pack_access, PackAccess, Stage};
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
    File { size: u64, chunks: Vec<ChunkDigest> },
}

/// Keep chunk IDs compact in manifests and inventories without changing JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ChunkDigest([u8; 32]);

impl From<blake3::Hash> for ChunkDigest {
    fn from(hash: blake3::Hash) -> Self {
        Self(*hash.as_bytes())
    }
}

impl ChunkDigest {
    pub(crate) fn hash(self) -> blake3::Hash {
        blake3::Hash::from_bytes(self.0)
    }
}

impl Serialize for ChunkDigest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.hash().to_hex().as_str())
    }
}

impl<'de> Deserialize<'de> for ChunkDigest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = ChunkDigest;

            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("a lowercase BLAKE3 ID")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<ChunkDigest, E> {
                crate::validate_id(value).map_err(E::custom)?;
                chunk_id(value).map(ChunkDigest::from).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Location {
    pub(crate) pack: Arc<PathBuf>,
    pub(crate) offset: u64,
    pub(crate) raw: u32,
    pub(crate) stored: u32,
    pub(crate) codec: u8,
}

// The on-disk tables keep hexadecimal keys. The live index holds fixed-size
// digests, avoiding one heap allocation per indexed chunk.
pub(crate) type Index = HashMap<blake3::Hash, Location>;

pub(crate) fn chunk_id(hex: &str) -> io::Result<blake3::Hash> {
    blake3::Hash::from_hex(hex).map_err(|_| invalid("invalid chunk ID"))
}

/// Open a pack for small, separated header/footer reads. On Windows the
/// random-access hint avoids requesting sequential read-ahead over SMB.
pub(crate) fn open_pack_metadata(path: &Path) -> io::Result<File> {
    regular_file(path)?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_RANDOM_ACCESS;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_RANDOM_ACCESS)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = File::open(path)?;
    pack_access(PackAccess::Metadata);
    Ok(file)
}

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
    scan_pack_body(path, index, profile, verify, None)
}

struct PackBody<'a> {
    input: io::BufReader<File>,
    checksum: Option<&'a mut blake3::Hasher>,
}

impl Read for PackBody<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(data)?;
        if let Some(checksum) = &mut self.checksum {
            checksum.update(&data[..count]);
        }
        Ok(count)
    }
}

fn scan_pack_body(
    path: &Path,
    index: &mut Index,
    profile: Option<Profile>,
    verify: bool,
    checksum: Option<&mut blake3::Hasher>,
) -> io::Result<()> {
    regular_file(path)?;
    let file = File::open(path)?;
    pack_access(if verify {
        PackAccess::Verification
    } else {
        PackAccess::Metadata
    });
    let length = file.metadata()?.len();
    let mut file = PackBody {
        input: io::BufReader::with_capacity(if verify { 256 * 1024 } else { 8 * 1024 }, file),
        checksum,
    };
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
    let filename = Arc::new(path.to_path_buf());
    let mut cursor = if profile.is_some() { 40 } else { 8 };
    while cursor < length {
        let mut header = [0; HEADER_SIZE as usize];
        file.read_exact(&mut header)?;
        let id = blake3::Hash::from_bytes(header[..32].try_into().unwrap());
        let raw = u32::from_le_bytes(header[32..36].try_into().unwrap());
        let stored = u32::from_le_bytes(header[36..40].try_into().unwrap());
        let codec = header[40];
        let offset = cursor + HEADER_SIZE;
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
            pack: filename.clone(),
            offset,
            raw,
            stored,
            codec,
        };
        if verify {
            decode_record(&id, &location, &mut file)?;
        } else {
            file.input
                .seek(SeekFrom::Start(offset + u64::from(stored)))?;
        }
        cursor = offset + u64::from(stored);
        if index.insert(id, location).is_some() {
            return Err(invalid("duplicate chunk record"));
        }
    }
    Ok(())
}

pub(crate) fn read_chunk(id: &blake3::Hash, location: &Location) -> io::Result<Vec<u8>> {
    PackReader::default().read(id, location)
}

#[derive(Default)]
pub(crate) struct PackReader(Option<(Arc<PathBuf>, File)>);

impl PackReader {
    pub fn read(&mut self, id: &blake3::Hash, location: &Location) -> io::Result<Vec<u8>> {
        if self
            .0
            .as_ref()
            .is_none_or(|(path, _)| path != &location.pack)
        {
            let file = measure(Stage::VaultMetadata, 0, || {
                regular_file(&location.pack)?;
                File::open(location.pack.as_path())
            })?;
            pack_access(PackAccess::Payload);
            self.0 = Some((location.pack.clone(), file));
        }
        let (_, file) = self.0.as_mut().unwrap();
        measure(Stage::VaultRead, 0, || {
            file.seek(SeekFrom::Start(location.offset))
        })?;
        decode_record(id, location, file)
    }
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {pub(crate) static DECODES:std::cell::Cell<u64>=const {std::cell::Cell::new(0)};}

pub(super) fn decode_record(
    id: &blake3::Hash,
    location: &Location,
    file: &mut impl Read,
) -> io::Result<Vec<u8>> {
    #[cfg(all(test, target_os = "linux"))]
    DECODES.set(DECODES.get() + 1);
    let mut data = vec![0; location.stored as usize];
    measure(Stage::VaultRead, u64::from(location.stored), || {
        file.read_exact(&mut data)
    })?;
    measure(Stage::DecodeVerify, u64::from(location.raw), || {
        let raw = match location.codec {
            0 => data,
            1 => zstd::bulk::decompress(&data, location.raw as usize)?,
            _ => return Err(invalid("unknown codec")),
        };
        if raw.len() != location.raw as usize || blake3::hash(&raw) != *id {
            return Err(invalid(format!("chunk integrity check failed: {id}")));
        }
        Ok(raw)
    })
}

pub(crate) struct Published {
    pub id: String,
    pub size: u64,
    pub records: BTreeMap<String, Location>,
}

pub(crate) struct Pack {
    profile: Option<Profile>,
    temp: NamedTempFile,
    length: u64,
    count: usize,
}

pub(crate) struct Encoded<'a> {
    raw: u32,
    codec: u8,
    data: std::borrow::Cow<'a, [u8]>,
}

impl<'a> Encoded<'a> {
    pub fn new(profile: Option<Profile>, raw: &'a [u8]) -> io::Result<Self> {
        let compressed = measure(Stage::Compress, raw.len() as u64, || match profile {
            Some(profile) => profile.encode(raw),
            None => zstd::bulk::compress(raw, 3),
        })?;
        let (codec, data) = if compressed.len() * 100 <= raw.len() * 95 {
            (1, compressed.into())
        } else {
            (0, raw.into())
        };
        Ok(Self {
            raw: raw.len() as u32,
            codec,
            data,
        })
    }
}

impl Pack {
    pub fn new(staging: &Path, profile: Option<Profile>) -> io::Result<Self> {
        let mut temp = measure(Stage::VaultMetadata, 0, || NamedTempFile::new_in(staging))?;
        pack_access(PackAccess::Create);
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
            count: 0,
        })
    }

    pub fn append(&mut self, id: blake3::Hash, raw: &[u8]) -> io::Result<()> {
        self.append_encoded(id, Encoded::new(self.profile, raw)?)
    }

    pub fn accepts(&self, encoded: &Encoded<'_>, limit: u64) -> bool {
        self.count < 65_536 && self.length + HEADER_SIZE + encoded.data.len() as u64 <= limit
    }

    pub fn append_encoded(&mut self, id: blake3::Hash, encoded: Encoded<'_>) -> io::Result<()> {
        let next_length = self.length + HEADER_SIZE + encoded.data.len() as u64;
        if next_length > PACK_LIMIT {
            return Err(invalid(
                "prototype pack limit exceeded (256 MiB of new stored chunks)",
            ));
        }
        measure(Stage::VaultWrite, next_length - self.length, || {
            self.temp.write_all(id.as_bytes())?;
            self.temp.write_all(&encoded.raw.to_le_bytes())?;
            self.temp
                .write_all(&(encoded.data.len() as u32).to_le_bytes())?;
            self.temp.write_all(&[encoded.codec])?;
            self.temp.write_all(&encoded.data)
        })?;
        self.length = next_length;
        self.count += 1;
        Ok(())
    }

    pub fn publish_indexed(mut self, packs: &Path) -> io::Result<Option<Published>> {
        if self.length == 40 {
            return Ok(None);
        }
        measure(Stage::VaultFlush, 0, || self.temp.flush())?;
        let mut records = Index::new();
        // Feed the physical BLAKE3 from the same exact encoded bytes used by
        // record decoding and verification, without a second repository read.
        let mut hash = blake3::Hasher::new();
        scan_pack_body(
            self.temp.path(),
            &mut records,
            self.profile,
            true,
            Some(&mut hash),
        )?;
        let empty = Arc::new(PathBuf::new());
        let records = records
            .into_iter()
            .map(|(id, mut location)| {
                location.pack = empty.clone();
                (id.to_hex().to_string(), location)
            })
            .collect();
        let digest = hash.finalize();
        self.temp.seek(SeekFrom::Start(self.length))?;
        self.temp.write_all(digest.as_bytes())?;
        measure(Stage::VaultFlush, 0, || self.temp.as_file().sync_all())?;
        let id = digest.to_hex().to_string();
        let target = packs.join(format!("{id}.bin"));
        #[cfg(test)]
        crate::fault::at("pack-publish")?;
        let published = measure(Stage::VaultMetadata, 0, || {
            self.temp
                .persist_noclobber(&target)
                .map(drop)
                .map_err(|e| e.error)
        });
        match published {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                regular_file(&target)?;
                let f = File::open(&target)?;
                pack_access(PackAccess::Verification);
                if f.metadata()?.len() != self.length + 32 {
                    return Err(invalid("existing pack size mismatch"));
                }
                let mut h = blake3::Hasher::new();
                let mut body = io::BufReader::with_capacity(256 * 1024, f.take(self.length));
                measure(Stage::VaultPackCheck, self.length, || {
                    io::copy(&mut body, &mut h)
                })?;
                let mut footer = [0; 32];
                body.into_inner().into_inner().read_exact(&mut footer)?;
                if h.finalize() != digest || &footer != digest.as_bytes() {
                    return Err(invalid("orphan pack mismatch"));
                }
            }
            Err(e) => return Err(e),
        }
        #[cfg(test)]
        crate::fault::at("pack-visible")?;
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
        measure(Stage::VaultFlush, 0, || self.temp.flush())?;
        measure(Stage::VaultFlush, 0, || self.temp.as_file().sync_all())?;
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
