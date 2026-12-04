use super::*;
use std::os::unix::fs::MetadataExt;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    seconds: i64,
    nanos: i64,
}

fn stamps(dir: &Path) -> io::Result<BTreeMap<PathBuf, Stamp>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let m = safe_metadata(&path)?;
        if !m.is_file() {
            return Err(invalid("unexpected entry in domain"));
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("bin") {
            return Err(invalid("unexpected pack name"));
        }

        files.insert(
            path,
            Stamp {
                dev: m.dev(),
                ino: m.ino(),
                size: m.len(),
                seconds: m.ctime(),
                nanos: m.ctime_nsec(),
            },
        );
    }
    Ok(files)
}

pub(super) fn generation(dir: &Path) -> io::Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&stamps(dir)?)?)
        .to_hex()
        .to_string())
}

#[derive(Serialize, Deserialize)]
struct CachedPack {
    identity: String,
    stamp: Stamp,
    records: std::collections::HashMap<String, format::Location>,
}

pub(super) fn load(state: &Path, dir: &Path, profile: Profile) -> io::Result<(Index, String)> {
    // On tmpfs, same-sized edits within a clock tick can leave ctime unchanged.
    let reuse = rustix::fs::fstatfs(File::open(dir)?)?.f_type as u32 != 0x01021994;
    let before = stamps(dir)?;
    let gen = blake3::hash(&serde_json::to_vec(&before)?)
        .to_hex()
        .to_string();
    let cache_dir = state.join("index");
    directory(&cache_dir)?;
    let mut index = Index::new();
    for (path, stamp) in before {
        if !reuse {
            format::scan_records(&path, &mut index, Some(profile), true)?;
            continue;
        }
        let key = blake3::hash(&serde_json::to_vec(&(
            &path,
            &stamp,
            profile.hash().to_hex().as_str(),
        ))?)
        .to_hex();
        let cache = cache_dir.join(key.as_str());
        let records = match read_checked::<CachedPack>(&cache) {
            Ok(saved) if saved.identity == key.as_str() && saved.stamp == stamp => saved.records,
            _ => {
                let mut records = Index::new();
                format::scan_records(&path, &mut records, Some(profile), true)?;
                let saved = CachedPack {
                    identity: key.to_string(),
                    stamp,
                    records: records.into_iter()
                        .map(|(id, location)| (id.to_hex().to_string(), location))
                        .collect(),
                };
                write_checked(&cache, &saved)?;
                saved.records
            }
        };
        for (id, location) in records {
            validate_id(&id)?;
            if index.insert(format::chunk_id(&id)?, location).is_some() {
                return Err(invalid("duplicate physical chunk in domain"));
            }
        }
    }
    if generation(dir)? != gen {
        return Err(invalid("pack generation changed during validation"));
    }
    Ok((index, gen))
}
