//! Physical pack rotation. The catalog makes the complete batch visible.
use super::*;
use format::Encoded;

pub(super) struct PackSet {
    root: PathBuf,
    destination: PathBuf,
    staging: PathBuf,
    profile: Option<Profile>,
    expected: Option<String>,
    open: Option<Pack>,
    tables: Vec<String>,
    seen: HashSet<blake3::Hash>,
    committed_chunks: usize,
    pack_slots: Option<u64>,
}

impl PackSet {
    pub fn new(
        vault: &Vault,
        profile: Option<Profile>,
        expected: Option<&str>,
        committed_chunks: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            root: vault.root.clone(),
            destination: vault.packs(profile)?,
            staging: vault.root.join("staging"),
            profile,
            expected: expected.map(str::to_owned),
            open: None,
            tables: Vec::new(),
            seen: HashSet::new(),
            committed_chunks,
            pack_slots: None,
        })
    }

    pub fn append(&mut self, hash: blake3::Hash, raw: &[u8]) -> io::Result<()> {
        if !self.seen.insert(hash) {
            return Ok(());
        }
        if self.expected.is_some()
            && self.seen.len() > catalog::MAX_DOMAIN_RECORDS - self.committed_chunks
        {
            return Err(invalid("domain exceeds index entry capacity"));
        }
        if self.expected.is_none() {
            if self.open.is_none() {
                self.open = Some(Pack::new(&self.staging, self.profile)?);
            }
            return self.open.as_mut().unwrap().append(hash, raw);
        }

        let data = Encoded::new(self.profile, raw)?;
        if self
            .open
            .as_ref()
            .is_some_and(|pack| !pack.accepts(&data, pack_target()))
        {
            self.seal()?;
        }
        if self.open.is_none() {
            let slots = match self.pack_slots {
                Some(slots) => slots,
                None => {
                    let profile = self.profile.ok_or_else(|| invalid("missing profile"))?;
                    let slots = catalog::remaining_packs(
                        &self.root,
                        profile,
                        self.expected.as_deref().unwrap(),
                    )?;
                    self.pack_slots = Some(slots);
                    slots
                }
            };
            if self.tables.len() as u64 >= slots {
                return Err(invalid("domain exceeds pack capacity"));
            }
            self.open = Some(Pack::new(&self.staging, self.profile)?);
        }
        self.open.as_mut().unwrap().append_encoded(hash, data)
    }

    fn seal(&mut self) -> io::Result<()> {
        if let Some(pack) = self.open.take() {
            let profile = self.profile.ok_or_else(|| invalid("missing profile"))?;
            if let Some(published) = pack.publish_indexed(&self.destination)? {
                self.tables
                    .push(catalog::stage_table(&self.root, profile, published)?);
                #[cfg(test)]
                fault::at("pack-table-staged")?;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        crate::cancellation::checkpoint()?;
        if let Some(expected) = self.expected.take() {
            self.seal()?;
            let profile = self.profile.ok_or_else(|| invalid("missing profile"))?;
            catalog::commit(&self.root, profile, &expected, self.tables)
        } else if let Some(pack) = self.open {
            pack.publish(&self.destination)
        } else {
            Ok(())
        }
    }
}

fn pack_target() -> u64 {
    #[cfg(test)]
    return TEST_TARGET.get();
    #[cfg(not(test))]
    format::PACK_LIMIT
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_TARGET: std::cell::Cell<u64> = const { std::cell::Cell::new(format::PACK_LIMIT) };
}
