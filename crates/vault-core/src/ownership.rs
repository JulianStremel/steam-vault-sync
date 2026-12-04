//! Immutable registrations for the single-client strict-format prototype.
use super::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    // Leaf first. Allows overlap checks without storing local path strings.
    root_chain: Vec<String>,
    primary_profile: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) workspace: String,
    override_profile: Option<String>,
    pub(super) paths: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RepositoryCatalog {
    pub format_version: u32,
    pub workspaces: Vec<WorkspaceRegistration>,
    pub projects: Vec<ProjectRegistration>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceRegistration {
    pub id: String,
    pub profile: String,
}

#[derive(Debug, Serialize)]
pub struct ProjectRegistration {
    pub id: String,
    pub workspace: String,
    pub profile: String,
    pub paths: Vec<String>,
}

fn registrations<T: DeserializeOwned>(dir: &Path) -> io::Result<Vec<(String, T)>> {
    let dir = directory(dir)?;
    let mut result = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let id = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("registration id is not UTF-8"))?;
        validate_project(&id)?;
        validate_component(&id)?;
        result.push((id, read_record(&entry.path())?));
    }
    result.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}

fn root_chain(root: &Path) -> io::Result<Vec<String>> {
    root.ancestors()
        .map(|path| {
            let text = path
                .to_str()
                .ok_or_else(|| invalid("workspace binding requires a UTF-8 root"))?;
            #[cfg(windows)]
            let text = text.to_lowercase();
            Ok(blake3::hash(text.as_bytes()).to_hex().to_string())
        })
        .collect()
}

pub(super) fn read_record<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    regular_file(path)?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 {
        return Err(invalid("registration too large"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn overlaps(left: &str, right: &str) -> bool {
    let a = left.to_ascii_lowercase();
    let b = right.to_ascii_lowercase();
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

impl Vault {
    /// Lists immutable registrations using metadata only.
    pub fn project_catalog(&self) -> io::Result<RepositoryCatalog> {
        let format_version = if self.indexed {
            3
        } else if self.strict {
            2
        } else {
            1
        };
        let mut catalog = RepositoryCatalog {
            format_version,
            workspaces: Vec::new(),
            projects: Vec::new(),
        };
        if !self.strict {
            return Ok(catalog);
        }
        let projects = registrations::<Project>(&self.root.join("projects"))?;
        let owners: BTreeMap<_, Workspace> = registrations(&self.root.join("workspaces"))?
            .into_iter()
            .collect();
        for (id, project) in projects {
            let owner = owners
                .get(&project.workspace)
                .ok_or_else(|| invalid("project workspace registration missing"))?;
            if project.paths.is_empty() {
                return Err(invalid("project needs a path"));
            }
            for path in &project.paths {
                validate_path(path)?;
            }
            catalog.projects.push(ProjectRegistration {
                id,
                workspace: project.workspace,
                profile: project
                    .override_profile
                    .unwrap_or_else(|| owner.primary_profile.clone()),
                paths: project.paths,
            });
        }
        catalog.workspaces = owners
            .into_iter()
            .map(|(id, owner)| WorkspaceRegistration {
                id,
                profile: owner.primary_profile,
            })
            .collect();
        Ok(catalog)
    }

    fn catalog_lock(&self) -> io::Result<WriterLock> {
        if !self.strict {
            return Err(invalid("registration requires a new strict-format vault"));
        }
        self.writer_lock()
    }

    fn register(&self, path: &Path, record: &impl Serialize) -> io::Result<()> {
        let bytes = serde_json::to_vec(record)?;
        if bytes.len() > 1024 * 1024 {
            return Err(invalid("registration too large"));
        }
        publish_bytes(path, &bytes, &self.root.join("staging"))
    }

    pub fn add_workspace(&self, id: &str, root: &Path, level: i32) -> io::Result<()> {
        validate_project(id)?;
        validate_component(id)?;
        let _lock = self.catalog_lock()?;
        let root = directory(root)?;
        disjoint(&root, &self.root)?;
        let root_chain = root_chain(&root)?;
        let dir = self.root.join("workspaces");
        for entry in fs::read_dir(&dir)? {
            let other: Workspace = read_record(&entry?.path())?;
            let leaf = other
                .root_chain
                .first()
                .ok_or_else(|| invalid("empty root binding"))?;
            if other.root_chain.contains(&root_chain[0]) || root_chain.contains(leaf) {
                return Err(invalid("workspace roots overlap"));
            }
        }
        let primary_profile = Profile::from_level(level)?.hash().to_hex().to_string();
        Profile::resolve(&self.root, &primary_profile)?;
        self.register(
            &dir.join(id),
            &Workspace {
                root_chain,
                primary_profile,
            },
        )
    }

    pub fn add_project(
        &self,
        id: &str,
        workspace: &str,
        level: Option<i32>,
        paths: &[String],
    ) -> io::Result<()> {
        validate_project(id)?;
        validate_component(id)?;
        validate_project(workspace)?;
        validate_component(workspace)?;
        let _lock = self.catalog_lock()?;
        let owner: Workspace = read_record(&self.root.join("workspaces").join(workspace))?;
        let override_profile = level
            .map(Profile::from_level)
            .transpose()?
            .map(|p| p.hash().to_hex().to_string());
        Profile::resolve(
            &self.root,
            override_profile.as_ref().unwrap_or(&owner.primary_profile),
        )?;
        if paths.is_empty() {
            return Err(invalid("project needs a path"));
        }
        for (i, path) in paths.iter().enumerate() {
            validate_path(path)?;
            if paths[..i].iter().any(|other| overlaps(path, other)) {
                return Err(invalid("overlapping project paths"));
            }
        }
        let dir = self.root.join("projects");
        for entry in fs::read_dir(&dir)? {
            let other: Project = read_record(&entry?.path())?;
            if other.workspace == workspace
                && paths
                    .iter()
                    .any(|path| other.paths.iter().any(|owned| overlaps(path, owned)))
            {
                return Err(invalid("project path already owned"));
            }
        }
        let mut paths = paths.to_vec();
        paths.sort();
        self.register(
            &dir.join(id),
            &Project {
                workspace: workspace.into(),
                override_profile,
                paths,
            },
        )
    }

    pub(super) fn project_profile(
        &self,
        root: &Path,
        id: &str,
        paths: &[String],
    ) -> io::Result<Profile> {
        let project: Project = read_record(&self.root.join("projects").join(id))?;
        validate_project(&project.workspace)?;
        validate_component(&project.workspace)?;
        let owner: Workspace = read_record(&self.root.join("workspaces").join(project.workspace))?;
        let mut selected = paths.to_vec();
        selected.sort();
        if owner.root_chain != root_chain(root)? || selected != project.paths {
            return Err(invalid(
                "archive source does not match registered ownership",
            ));
        }
        Profile::resolve(
            &self.root,
            project
                .override_profile
                .as_ref()
                .unwrap_or(&owner.primary_profile),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lists_registrations_without_reading_worktrees() {
        let f = tempfile::tempdir().unwrap();
        let root = f.path().join("work");
        fs::create_dir(&root).unwrap();
        let indexed = Vault::init_indexed(&f.path().join("indexed")).unwrap();
        indexed.add_workspace("workspace", &root, 1).unwrap();
        indexed
            .add_project("second", "workspace", None, &["source".into()])
            .unwrap();
        indexed
            .add_project("first", "workspace", Some(9), &["docs".into()])
            .unwrap();
        fs::remove_dir(&root).unwrap();
        let catalog = indexed.project_catalog().unwrap();
        assert_eq!(catalog.format_version, 3);
        assert_eq!(catalog.workspaces[0].id, "workspace");
        assert_eq!(catalog.projects[0].id, "first");
        assert_eq!(catalog.projects[1].id, "second");
        assert_ne!(catalog.projects[0].profile, catalog.projects[1].profile);
        assert_eq!(catalog.projects[1].profile, catalog.workspaces[0].profile);
        assert_eq!(catalog.projects[0].paths, ["docs"]);
        let legacy = Vault::init(&f.path().join("legacy")).unwrap();
        let catalog = legacy.project_catalog().unwrap();
        assert_eq!(catalog.format_version, 1);
        assert!(catalog.workspaces.is_empty());
        assert!(catalog.projects.is_empty());
    }
}
