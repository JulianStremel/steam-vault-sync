//! Built-in profiles for the strict repository format. The exact definition
//! bytes are part of the on-disk contract and independent of display names.
use super::*;

const BUNDLE: &[u8] = b"{\"id\":\"zstd-raw-v1\",\"frames\":\"RFC8878\",\"raw\":\"original-bytes\",\"implementation\":\"builtin\"}\n";

#[derive(Clone, Copy)]
pub(crate) struct Profile {
    level: i32,
}

impl Profile {
    pub fn from_level(level: i32) -> io::Result<Self> {
        match level {
            1 | 9 => Ok(Self { level }),
            _ => Err(invalid("supported strict Zstandard levels are 1 and 9")),
        }
    }

    fn definition(self) -> String {
        format!("uv-profile-v1\nbundle=zstd-raw-v1\nencoder-policy=1\nlevel={}\ntransform=identity\ndictionary=none\nraw-fallback=min-savings-5-percent\n", self.level)
    }

    pub fn hash(self) -> blake3::Hash {
        blake3::Hash::from_bytes(blake3::derive_key(
            "Universal Vault encoding profile v1",
            self.definition().as_bytes(),
        ))
    }

    pub fn encode(self, raw: &[u8]) -> io::Result<Vec<u8>> {
        zstd::bulk::compress(raw, self.level)
    }

    pub fn resolve(root: &Path, id: &str) -> io::Result<Self> {
        let profile = [Self { level: 1 }, Self { level: 9 }]
            .into_iter()
            .find(|p| p.hash().to_hex().as_str() == id)
            .ok_or_else(|| invalid("unknown strict profile"))?;
        check_bytes(
            &root.join("profiles").join(id),
            profile.definition().as_bytes(),
        )?;
        check_bytes(&root.join("codecs/zstd-raw-v1"), BUNDLE)?;
        Ok(profile)
    }
}

fn check_bytes(path: &Path, expected: &[u8]) -> io::Result<()> {
    regular_file(path)?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != expected {
        return Err(invalid("unsupported or corrupt profile or codec bundle"));
    }
    Ok(())
}

pub(super) fn initialize(root: &Path) -> io::Result<()> {
    for name in ["profiles", "codecs", "domains", "workspaces", "projects"] {
        fs::create_dir(root.join(name))?;
    }
    let staging = root.join("staging");
    publish_bytes(&root.join("codecs/zstd-raw-v1"), BUNDLE, &staging)?;
    for level in [1, 9] {
        let profile = Profile::from_level(level)?;
        let id = profile.hash().to_hex().to_string();
        fs::create_dir(root.join("domains").join(&id))?;
        publish_bytes(
            &root.join("profiles").join(id),
            profile.definition().as_bytes(),
            &staging,
        )?;
    }
    sync_directory(&root.join("domains"))
}
