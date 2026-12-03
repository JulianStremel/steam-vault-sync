use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Mode {
    #[default]
    Managed,
    LocalOnly,
    Disposable,
    BackupOnly,
    Protected,
}
impl Mode {
    pub fn excluded(self) -> bool {
        matches!(self, Self::LocalOnly | Self::Disposable)
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    path: String,
    mode: Mode,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Document {
    global: Vec<Rule>,
    vaults: BTreeMap<PathBuf, VaultRules>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct VaultRules {
    rules: Vec<Rule>,
    workspaces: BTreeMap<String, WorkspaceRules>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WorkspaceRules {
    rules: Vec<Rule>,
    projects: BTreeMap<String, Vec<Rule>>,
}

pub(super) struct Policy(Vec<Rule>);
impl Policy {
    pub fn load(binding: &Binding, workspace: &str) -> io::Result<Self> {
        let Some(path) = &binding.policy else {
            return Ok(Self(Vec::new()));
        };
        let doc: Document = ownership::read_record(path)?;
        let mut rules = doc.global;
        if let Some(mut vault) = doc
            .vaults
            .into_iter()
            .find(|(path, _)| path == &binding.vault)
            .map(|(_, v)| v)
        {
            rules.append(&mut vault.rules);
            if let Some(mut w) = vault.workspaces.remove(workspace) {
                rules.append(&mut w.rules);
                if let Some(mut p) = w.projects.remove(&binding.project) {
                    rules.append(&mut p);
                }
            }
        }
        for r in &rules {
            validate_path(&r.path)?;
        }
        Ok(Self(rules))
    }
    pub fn mode(&self, path: &str) -> Mode {
        for (i, _) in path.match_indices('/') {
            let parent = self.selected(&path[..i]);
            if parent.excluded() {
                return parent;
            }
        }
        self.selected(path)
    }
    fn selected(&self, path: &str) -> Mode {
        self.0
            .iter()
            .rev()
            .find(|r| {
                path == r.path
                    || path
                        .strip_prefix(&r.path)
                        .is_some_and(|s| s.starts_with('/'))
            })
            .map(|r| r.mode)
            .unwrap_or_default()
    }
    pub fn fingerprint(&self) -> io::Result<String> {
        Ok(blake3::hash(&serde_json::to_vec(&self.0)?)
            .to_hex()
            .to_string())
    }
}
