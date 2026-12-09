use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use crate::provider::{
    GitTarget, NormalizedOverleafConfig, Provider, ProviderKind, ProvidersConfig,
    validate_overleaf_config,
};

const DEFAULT_PREFIX: &str = "paper";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFormat {
    Texv,
    Pyproject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigSource {
    TexvToml,
    Pyproject,
}

#[derive(Clone, Copy)]
pub(crate) struct Overrides<'a> {
    pub(crate) provider: Option<ProviderKind>,
    pub(crate) project: Option<&'a str>,
    pub(crate) project_id: Option<&'a str>,
    pub(crate) remote: Option<&'a str>,
    pub(crate) url: Option<&'a str>,
    pub(crate) branch: Option<&'a str>,
    pub(crate) prefix: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) struct Resolved {
    pub(crate) provider: Provider,
    pub(crate) prefix: String,
    pub(crate) branch: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) source: Option<ConfigSource>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    provider: Option<ProviderKind>,
    project_id: Option<String>,
    remote: Option<String>,
    url: Option<String>,
    prefix: Option<String>,
    branch: Option<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    provider: Option<ProviderKind>,
    project_id: Option<String>,
    remote: Option<String>,
    url: Option<String>,
    prefix: Option<String>,
    branch: Option<String>,
    providers: Option<ProvidersConfig>,
    projects: Option<BTreeMap<String, ProjectFile>>,
}

struct Loaded {
    source: ConfigSource,
    config: FileConfig,
}

struct Selection {
    name: Option<String>,
    fields: ProjectFile,
}

impl FileConfig {
    fn has_top_level(&self) -> bool {
        self.provider.is_some()
            || self.project_id.is_some()
            || self.remote.is_some()
            || self.url.is_some()
            || self.prefix.is_some()
            || self.branch.is_some()
    }

    fn top_level(&self) -> ProjectFile {
        ProjectFile {
            provider: self.provider,
            project_id: self.project_id.clone(),
            remote: self.remote.clone(),
            url: self.url.clone(),
            prefix: self.prefix.clone(),
            branch: self.branch.clone(),
        }
    }
}

pub(crate) fn resolve(root: &Path, cli: Overrides<'_>) -> Result<Resolved> {
    validate_cli_overrides(&cli)?;
    let loaded = load(root)?;
    let source = loaded.as_ref().map(|loaded| loaded.source);
    let config = loaded.map(|loaded| loaded.config).unwrap_or_default();
    let overleaf_cfg = validate_shape(&config)?;
    let selection = select(&config, cli.project)?;
    let fields = apply_overrides(selection.fields, &cli);
    let provider = resolve_provider(&fields, &overleaf_cfg)?;
    let prefix = subtree_directory(fields.prefix.as_deref().unwrap_or(DEFAULT_PREFIX))?;

    Ok(Resolved {
        provider,
        prefix,
        branch: fields.branch,
        project: selection.name,
        source,
    })
}

pub(crate) fn resolve_prefix(
    root: &Path,
    project: Option<&str>,
    prefix: Option<&str>,
) -> Result<String> {
    let loaded = load(root)?;
    let config = loaded.map(|loaded| loaded.config).unwrap_or_default();
    let _ = validate_shape(&config)?;
    let selection = select(&config, project)?;
    let raw_prefix = prefix
        .or(selection.fields.prefix.as_deref())
        .unwrap_or(DEFAULT_PREFIX);
    subtree_directory(raw_prefix)
}

fn validate_cli_overrides(cli: &Overrides<'_>) -> Result<()> {
    let target_count = usize::from(cli.project_id.is_some())
        + usize::from(cli.remote.is_some())
        + usize::from(cli.url.is_some());
    ensure!(
        target_count <= 1,
        "pass at most one of --project-id, --remote, or --url"
    );
    match cli.provider {
        Some(ProviderKind::Overleaf) if cli.remote.is_some() || cli.url.is_some() => {
            bail!("--provider overleaf cannot be used with --remote or --url");
        }
        Some(ProviderKind::Git) if cli.project_id.is_some() => {
            bail!("--provider git cannot be used with --project-id");
        }
        _ => Ok(()),
    }
}

fn resolve_provider(
    fields: &ProjectFile,
    overleaf_cfg: &NormalizedOverleafConfig,
) -> Result<Provider> {
    let kind = match fields.provider {
        Some(kind) => kind,
        None => {
            if fields.project_id.is_some() {
                ProviderKind::Overleaf
            } else if fields.remote.is_some() || fields.url.is_some() {
                ProviderKind::Git
            } else {
                bail!(
                    "no upstream configured; set project_id, remote, or url in texv.toml or pass --project-id, --remote, or --url"
                );
            }
        }
    };

    match kind {
        ProviderKind::Overleaf => {
            ensure!(
                fields.remote.is_none() && fields.url.is_none(),
                "overleaf provider requires project_id, not remote or url"
            );
            let Some(project_id) = &fields.project_id else {
                bail!(
                    "overleaf provider requires project_id; set project_id in config or pass --project-id"
                );
            };
            Provider::overleaf(project_id, overleaf_cfg)
        }
        ProviderKind::Git => {
            ensure!(
                fields.project_id.is_none(),
                "git provider requires remote or url, not project_id"
            );
            match (&fields.remote, &fields.url) {
                (Some(remote), None) => Provider::git_remote(remote),
                (None, Some(url)) => Provider::git_url(url),
                (Some(_), Some(_)) => bail!("git provider cannot set both remote and url"),
                (None, None) => bail!(
                    "git provider requires remote or url; set remote or url in config or pass --remote or --url"
                ),
            }
        }
    }
}

#[derive(Debug)]
#[must_use = "the configuration is not saved until commit_prepared"]
pub(crate) struct PreparedConfig {
    path: PathBuf,
    label: &'static str,
    contents: String,
}

fn ensure_can_write(source: Option<ConfigSource>, format: ConfigFormat) -> Result<()> {
    match (format, source) {
        (ConfigFormat::Texv, Some(ConfigSource::Pyproject)) => {
            bail!(
                "pyproject.toml already defines [tool.texv]; remove it or pass --write-config pyproject"
            );
        }
        (ConfigFormat::Pyproject, Some(ConfigSource::TexvToml)) => {
            bail!("texv.toml already defines configuration; remove it or pass --write-config texv");
        }
        (_, _) => Ok(()),
    }
}

/// Build the edited configuration without touching the worktree.
///
/// Call this before `git subtree add`. Edit failures are determined by the
/// file alone, and applying them afterwards would leave an import in place.
pub(crate) fn prepare_write(
    root: &Path,
    format: ConfigFormat,
    resolved: &Resolved,
) -> Result<PreparedConfig> {
    ensure_can_write(resolved.source, format)?;
    let path = config_path(root, format);
    let label = config_label(format);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("could not read {label}")),
    };
    let mut document = text
        .parse::<DocumentMut>()
        .with_context(|| format!("invalid {label}"))?;
    let path_keys = config_table_path(format, resolved.project.as_deref());
    edit_at(document.as_table_mut(), &path_keys, resolved)?;
    Ok(PreparedConfig {
        path,
        label,
        contents: document.to_string(),
    })
}

pub(crate) fn commit_prepared(prepared: &PreparedConfig) -> Result<()> {
    fs::write(&prepared.path, &prepared.contents)
        .with_context(|| format!("could not write {}", prepared.label))
}

fn config_path(root: &Path, format: ConfigFormat) -> PathBuf {
    match format {
        ConfigFormat::Texv => root.join("texv.toml"),
        ConfigFormat::Pyproject => root.join("pyproject.toml"),
    }
}

fn config_label(format: ConfigFormat) -> &'static str {
    match format {
        ConfigFormat::Texv => "texv.toml",
        ConfigFormat::Pyproject => "pyproject.toml",
    }
}

fn config_table_path(format: ConfigFormat, project: Option<&str>) -> Vec<&str> {
    match (format, project) {
        (ConfigFormat::Texv, None) => Vec::new(),
        (ConfigFormat::Texv, Some(name)) => vec!["projects", name],
        (ConfigFormat::Pyproject, None) => vec!["tool", "texv"],
        (ConfigFormat::Pyproject, Some(name)) => vec!["tool", "texv", "projects", name],
    }
}

fn edit_at(table: &mut Table, path: &[&str], resolved: &Resolved) -> Result<()> {
    let Some((key, rest)) = path.split_first() else {
        return assign_project(table, resolved);
    };
    if !table.contains_key(key) {
        let mut child = Table::new();
        child.set_implicit(!rest.is_empty());
        table.insert(key, Item::Table(child));
    }
    let child = table
        .get_mut(key)
        .with_context(|| format!("could not update `{key}`"))?;
    if rest.is_empty() {
        return edit_item(child, resolved);
    }
    match child {
        Item::Table(child) => edit_at(child, rest, resolved),
        Item::Value(Value::InlineTable(_)) => {
            bail!("`{key}` is an inline table; use a standard TOML table for texv configuration")
        }
        _ => bail!("`{key}` is not a table"),
    }
}

fn edit_item(item: &mut Item, resolved: &Resolved) -> Result<()> {
    match item {
        Item::Table(table) => assign_project(table, resolved),
        Item::Value(Value::InlineTable(table)) => assign_project(table, resolved),
        other => bail!("configuration must be a table, found {}", other.type_name()),
    }
}

fn assign_project<T: TableLike + ?Sized>(table: &mut T, resolved: &Resolved) -> Result<()> {
    set_string(table, "provider", resolved.provider.kind().as_str())?;
    match &resolved.provider {
        Provider::Overleaf(overleaf) => {
            set_string(table, "project_id", &overleaf.project_id)?;
            table.remove("remote");
            table.remove("url");
        }
        Provider::Git(git) => match &git.target {
            GitTarget::Remote(remote) => {
                set_string(table, "remote", remote)?;
                table.remove("project_id");
                table.remove("url");
            }
            GitTarget::Url(url) => {
                set_string(table, "url", url)?;
                table.remove("project_id");
                table.remove("remote");
            }
        },
    }
    set_string(table, "prefix", &resolved.prefix)?;
    match &resolved.branch {
        Some(branch) => set_string(table, "branch", branch)?,
        None => {
            table.remove("branch");
        }
    }
    Ok(())
}

fn set_string<T: TableLike + ?Sized>(table: &mut T, key: &str, text: &str) -> Result<()> {
    match table.get_mut(key) {
        Some(Item::Value(existing)) => {
            if existing.as_str() == Some(text) {
                return Ok(());
            }
            let decor = existing.decor().clone();
            let mut updated = Value::from(text);
            *updated.decor_mut() = decor;
            *existing = updated;
            Ok(())
        }
        Some(_) => bail!("`{key}` must be a string"),
        None => {
            table.insert(key, toml_edit::value(text));
            Ok(())
        }
    }
}

fn load(root: &Path) -> Result<Option<Loaded>> {
    let texv_text = read_optional(&root.join("texv.toml"), "texv.toml")?;
    let py_text = read_optional(&root.join("pyproject.toml"), "pyproject.toml")?;
    let py_config = match &py_text {
        Some(text) => pyproject_texv(text)?,
        None => None,
    };
    match (texv_text, py_config) {
        (Some(_), Some(_)) => bail!(
            "texv.toml and pyproject.toml [tool.texv] both define configuration; remove one of them"
        ),
        (Some(text), None) => Ok(Some(Loaded {
            source: ConfigSource::TexvToml,
            config: parse_texv(&text)?,
        })),
        (None, Some(config)) => Ok(Some(Loaded {
            source: ConfigSource::Pyproject,
            config,
        })),
        (None, None) => Ok(None),
    }
}

fn read_optional(path: &Path, label: &str) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {label}")),
    }
}

fn parse_texv(text: &str) -> Result<FileConfig> {
    toml_edit::de::from_str(text).context("invalid texv.toml")
}

fn pyproject_texv(text: &str) -> Result<Option<FileConfig>> {
    let document = text
        .parse::<DocumentMut>()
        .context("invalid pyproject.toml")?;
    let Some(tool_texv) = document.get("tool").and_then(|tool| tool.get("texv")) else {
        return Ok(None);
    };
    let mut extracted = DocumentMut::new();
    *extracted.as_table_mut() =
        table_from_item(tool_texv).context("invalid [tool.texv] in pyproject.toml")?;
    toml_edit::de::from_document(extracted)
        .context("invalid [tool.texv] in pyproject.toml")
        .map(Some)
}

fn table_from_item(item: &Item) -> Result<Table> {
    match item {
        Item::Table(table) => Ok(table.clone()),
        Item::Value(Value::InlineTable(inline)) => {
            let mut table = Table::new();
            for (key, value) in inline {
                table.insert(key, Item::Value(value.clone()));
            }
            Ok(table)
        }
        other => bail!("[tool.texv] must be a table, found {}", other.type_name()),
    }
}

fn select(config: &FileConfig, name: Option<&str>) -> Result<Selection> {
    match (&config.projects, name) {
        (None, Some(name)) => bail!("no project named '{name}' is configured"),
        (None, None) => Ok(Selection {
            name: None,
            fields: config.top_level(),
        }),
        (Some(projects), Some(name)) => {
            ensure!(!name.is_empty(), "project name must not be empty");
            let Some(fields) = projects.get(name) else {
                bail!(
                    "no project named '{name}'; configured projects are {}",
                    display_names(projects.keys().map(String::as_str))
                );
            };
            Ok(Selection {
                name: Some(name.to_owned()),
                fields: fields.clone(),
            })
        }
        (Some(projects), None) if projects.len() == 1 => {
            let (project_name, fields) = projects.iter().next().unwrap();
            Ok(Selection {
                name: Some(project_name.clone()),
                fields: fields.clone(),
            })
        }
        (Some(projects), None) => bail!(
            "multiple projects configured ({}); pass --project NAME",
            display_names(projects.keys().map(String::as_str))
        ),
    }
}

fn validate_shape(config: &FileConfig) -> Result<NormalizedOverleafConfig> {
    let overleaf_cfg = match config
        .providers
        .as_ref()
        .and_then(|providers| providers.overleaf.as_ref())
    {
        Some(cfg) => validate_overleaf_config(cfg)?,
        None => NormalizedOverleafConfig::default(),
    };

    let Some(projects) = &config.projects else {
        validate_entry(&config.top_level(), None)?;
        return Ok(overleaf_cfg);
    };
    if config.has_top_level() {
        bail!("configuration sets project settings alongside [projects]; use one form");
    }
    ensure!(!projects.is_empty(), "projects table is empty");
    for (name, project) in projects {
        ensure!(!name.is_empty(), "project name must not be empty");
        ensure!(
            !name.contains(['\n', '\r', '\0']),
            "project name must be a single line"
        );
        validate_entry(project, Some(name))?;
    }
    Ok(overleaf_cfg)
}

fn validate_entry(fields: &ProjectFile, project_name: Option<&str>) -> Result<()> {
    let target_count = usize::from(fields.project_id.is_some())
        + usize::from(fields.remote.is_some())
        + usize::from(fields.url.is_some());
    if target_count > 1 {
        match project_name {
            Some(name) => bail!(
                "project '{name}' sets multiple upstream targets; set only one of project_id, remote, or url"
            ),
            None => bail!(
                "configuration sets multiple upstream targets; set only one of project_id, remote, or url"
            ),
        }
    }
    match fields.provider {
        Some(ProviderKind::Overleaf) if fields.remote.is_some() || fields.url.is_some() => {
            match project_name {
                Some(name) => {
                    bail!("project '{name}' sets provider = 'overleaf' with remote or url")
                }
                None => bail!("configuration sets provider = 'overleaf' with remote or url"),
            }
        }
        Some(ProviderKind::Git) if fields.project_id.is_some() => match project_name {
            Some(name) => bail!("project '{name}' sets provider = 'git' with project_id"),
            None => bail!("configuration sets provider = 'git' with project_id"),
        },
        _ => Ok(()),
    }
}

fn display_names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn apply_overrides(mut fields: ProjectFile, cli: &Overrides<'_>) -> ProjectFile {
    if let Some(prefix) = cli.prefix {
        fields.prefix = Some(prefix.to_owned());
    }
    if let Some(branch) = cli.branch {
        fields.branch = Some(branch.to_owned());
    }
    if let Some(project_id) = cli.project_id {
        fields.provider = Some(ProviderKind::Overleaf);
        fields.project_id = Some(project_id.to_owned());
        fields.remote = None;
        fields.url = None;
    }
    if let Some(remote) = cli.remote {
        fields.provider = Some(ProviderKind::Git);
        fields.remote = Some(remote.to_owned());
        fields.project_id = None;
        fields.url = None;
    }
    if let Some(url) = cli.url {
        fields.provider = Some(ProviderKind::Git);
        fields.url = Some(url.to_owned());
        fields.project_id = None;
        fields.remote = None;
    }
    if let Some(provider) = cli.provider {
        fields.provider = Some(provider);
    }
    fields
}

fn subtree_directory(directory: &str) -> Result<String> {
    let path = Path::new(directory);
    ensure!(
        !directory.contains(['\n', '\r']) && path.components().all(|component| {
            matches!(component, Component::CurDir)
                || matches!(component, Component::Normal(part) if !part.eq_ignore_ascii_case(".git"))
        }),
        "subtree path must be relative to the repository root"
    );
    let parts: Vec<_> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    ensure!(!parts.is_empty(), "subtree path must name a directory");
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::{
        ConfigFormat, ConfigSource, Overrides, commit_prepared, prepare_write, resolve,
        subtree_directory,
    };
    use crate::provider::{GitTarget, Provider, ProviderKind};
    use std::{fs, path::Path};
    use tempfile::TempDir;

    fn save(root: &Path, format: ConfigFormat, resolved: &super::Resolved) {
        commit_prepared(&prepare_write(root, format, resolved).unwrap()).unwrap();
    }

    fn flags<'a>() -> Overrides<'a> {
        Overrides {
            provider: None,
            project: None,
            project_id: None,
            remote: None,
            url: None,
            branch: None,
            prefix: None,
        }
    }

    fn assert_message(error: &anyhow::Error, needle: &str) {
        let message = format!("{error:#}");
        assert!(message.contains(needle), "{message}");
    }

    #[test]
    fn empty_directory_requires_upstream_configuration() {
        let root = TempDir::new().unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "no upstream configured");
    }

    #[test]
    fn texv_toml_and_pyproject_share_one_schema() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "\
project_id = \"abc123\"
prefix = \"docs/paper\"
branch = \"main\"
",
        )
        .unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Overleaf);
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/abc123"
        );
        assert_eq!(resolved.prefix, "docs/paper");
        assert_eq!(resolved.branch.as_deref(), Some("main"));
        assert_eq!(resolved.source, Some(ConfigSource::TexvToml));

        fs::remove_file(root.path().join("texv.toml")).unwrap();
        fs::write(
            root.path().join("pyproject.toml"),
            "\
[project]
name = \"paper\"
version = \"0.1.0\"
dependencies = [\"numpy\"]

[tool.ruff]
line-length = 100

[tool.texv]
project_id = \"def456\"
prefix = \"./notes\"
branch = \"master\"
",
        )
        .unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Overleaf);
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/def456"
        );
        assert_eq!(resolved.prefix, "notes");
        assert_eq!(resolved.branch.as_deref(), Some("master"));
        assert_eq!(resolved.source, Some(ConfigSource::Pyproject));
    }

    #[test]
    fn pyproject_without_tool_texv_is_not_configuration() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("pyproject.toml"),
            "[project]\nname = \"paper\"\n",
        )
        .unwrap();
        fs::write(root.path().join("texv.toml"), "remote = \"notes\"\n").unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Git);
        assert_eq!(resolved.provider.target_str(), "notes");
        assert_eq!(resolved.source, Some(ConfigSource::TexvToml));
    }

    #[test]
    fn both_config_files_are_an_error() {
        let root = TempDir::new().unwrap();
        fs::write(root.path().join("texv.toml"), "").unwrap();
        fs::write(root.path().join("pyproject.toml"), "[tool.texv]\n").unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "both define configuration");
        assert_message(&error, "texv.toml");
        assert_message(&error, "pyproject.toml");
    }

    #[test]
    fn cli_flags_override_and_switch_providers() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "\
provider = \"overleaf\"
project_id = \"fromfile\"
prefix = \"paper\"
branch = \"main\"
",
        )
        .unwrap();
        let mut cli = flags();
        cli.project_id = Some("override");
        cli.prefix = Some("docs/chapter");
        cli.branch = Some("draft");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Overleaf);
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/override"
        );
        assert_eq!(resolved.prefix, "docs/chapter");
        assert_eq!(resolved.branch.as_deref(), Some("draft"));

        let mut cli = flags();
        cli.remote = Some("origin");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Git);
        assert_eq!(
            resolved.provider.target(),
            &GitTarget::Remote("origin".to_owned())
        );
        assert_eq!(resolved.prefix, "paper");
        assert_eq!(resolved.branch.as_deref(), Some("main"));

        let mut cli = flags();
        cli.url = Some("../paper.git");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Git);
        assert_eq!(
            resolved.provider.target(),
            &GitTarget::Url("../paper.git".to_owned())
        );

        fs::write(
            root.path().join("texv.toml"),
            "provider = \"git\"\nremote = \"notes\"\n",
        )
        .unwrap();
        let mut cli = flags();
        cli.project_id = Some("fromcli");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.provider.kind(), ProviderKind::Overleaf);
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/fromcli"
        );
        assert_eq!(resolved.prefix, "paper");
    }

    #[test]
    fn rejects_contradictory_provider_and_target_flags() {
        let root = TempDir::new().unwrap();
        let mut cli = flags();
        cli.provider = Some(ProviderKind::Git);
        cli.project_id = Some("abc123");
        let error = resolve(root.path(), cli).unwrap_err();
        assert_message(&error, "--provider git cannot be used with --project-id");

        let mut cli = flags();
        cli.provider = Some(ProviderKind::Overleaf);
        cli.url = Some("../paper.git");
        let error = resolve(root.path(), cli).unwrap_err();
        assert_message(
            &error,
            "--provider overleaf cannot be used with --remote or --url",
        );

        fs::write(root.path().join("texv.toml"), "project_id = \"abc123\"\n").unwrap();
        let mut cli = flags();
        cli.provider = Some(ProviderKind::Git);
        let error = resolve(root.path(), cli).unwrap_err();
        assert_message(&error, "git provider requires remote or url");
    }

    #[test]
    fn invalid_file_project_id_is_ignored_when_the_flag_overrides_it() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "project_id = \"wrong/project\"\nprefix = \"chapters\"\n",
        )
        .unwrap();
        let mut cli = flags();
        cli.project_id = Some("override");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/override"
        );
        assert_eq!(resolved.prefix, "chapters");
    }

    #[test]
    fn shared_providers_overleaf_config_applies_to_top_level_and_projects() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "\
[providers.overleaf]
base_url = \"https://overleaf.myuni.edu/git/\"
token_env = \"UNI_TOKEN\"

[projects.thesis]
provider = \"overleaf\"
project_id = \"abc123\"
prefix = \"thesis\"

[projects.notes]
provider = \"git\"
url = \"../notes.git\"
prefix = \"notes\"
",
        )
        .unwrap();

        let mut cli = flags();
        cli.project = Some("thesis");
        let thesis = resolve(root.path(), cli).unwrap();
        match &thesis.provider {
            Provider::Overleaf(overleaf) => {
                assert_eq!(overleaf.base_url, "https://overleaf.myuni.edu/git");
                assert!(overleaf.use_http_path);
                assert_eq!(overleaf.token_env, "UNI_TOKEN");
                assert_eq!(
                    overleaf.target.as_str(),
                    "https://overleaf.myuni.edu/git/abc123"
                );
            }
            Provider::Git(_) => panic!("expected overleaf provider"),
        }

        let mut cli = flags();
        cli.project = Some("notes");
        let notes = resolve(root.path(), cli).unwrap();
        assert_eq!(notes.provider.kind(), ProviderKind::Git);
        assert_eq!(notes.provider.target_str(), "../notes.git");
    }

    #[test]
    fn one_named_project_is_the_default_and_several_need_a_name() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("pyproject.toml"),
            "\
[tool.texv.projects.notes]
project_id = \"abc123\"
prefix = \"notes\"
",
        )
        .unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.project.as_deref(), Some("notes"));
        assert_eq!(resolved.prefix, "notes");
        assert_eq!(
            resolved.provider.target_str(),
            "https://git.overleaf.com/abc123"
        );

        fs::write(
            root.path().join("pyproject.toml"),
            "\
[tool.texv.projects.notes]
remote = \"notes\"
prefix = \"notes\"

[tool.texv.projects.paper]
remote = \"overleaf\"
prefix = \"paper\"
branch = \"main\"
",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "pass --project NAME");
        assert_message(&error, "'notes'");
        assert_message(&error, "'paper'");

        let mut cli = flags();
        cli.project = Some("paper");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.project.as_deref(), Some("paper"));
        assert_eq!(resolved.provider.target_str(), "overleaf");
        assert_eq!(resolved.branch.as_deref(), Some("main"));

        let mut cli = flags();
        cli.project = Some("missing");
        let error = resolve(root.path(), cli).unwrap_err();
        assert_message(&error, "no project named 'missing'");
        assert_message(&error, "'notes', 'paper'");
    }

    #[test]
    fn rejects_mixed_forms_unknown_keys_and_conflicting_targets() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "\
prefix = \"paper\"

[projects.paper]
project_id = \"abc\"
",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "use one form");

        fs::write(
            root.path().join("texv.toml"),
            "project_id = \"abc\"\nremote = \"overleaf\"\n",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "multiple upstream targets");

        fs::write(
            root.path().join("texv.toml"),
            "[projects.paper]\nremote = \"overleaf\"\nurl = \"../paper.git\"\n",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "project 'paper' sets multiple upstream targets");

        fs::write(
            root.path().join("texv.toml"),
            "provider = \"git\"\nproject_id = \"abc\"\n",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "provider = 'git' with project_id");

        fs::write(
            root.path().join("texv.toml"),
            "project_id = \"abc\"\ntypo = 1\n",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "invalid texv.toml");
        assert_message(&error, "typo");

        fs::write(root.path().join("texv.toml"), "[projects]\n").unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "projects table is empty");
    }

    #[test]
    fn subtree_paths_stay_relative_to_the_worktree() {
        assert_eq!(subtree_directory("./docs/paper").unwrap(), "docs/paper");
        assert!(subtree_directory("/tmp/paper").is_err());
        assert!(subtree_directory("../paper").is_err());
        assert!(subtree_directory(".git/paper").is_err());
    }

    #[test]
    fn write_config_preserves_unrelated_toml_providers_and_comments() {
        let root = TempDir::new().unwrap();
        let original = "\
[project]
name = \"paper\"
version = \"0.1.0\"

# linting
[tool.ruff]
line-length = 100

[tool.texv]
# keep
project_id = 'configured' # overleaf
prefix = \"paper\"

[tool.texv.providers.overleaf]
base_url = \"https://overleaf.myuni.edu\"
";
        fs::write(root.path().join("pyproject.toml"), original).unwrap();
        let mut cli = flags();
        cli.prefix = Some("notes");
        let resolved = resolve(root.path(), cli).unwrap();
        save(root.path(), ConfigFormat::Pyproject, &resolved);
        let text = fs::read_to_string(root.path().join("pyproject.toml")).unwrap();
        assert_eq!(
            text,
            "\
[project]
name = \"paper\"
version = \"0.1.0\"

# linting
[tool.ruff]
line-length = 100

[tool.texv]
# keep
project_id = 'configured' # overleaf
prefix = \"notes\"
provider = \"overleaf\"

[tool.texv.providers.overleaf]
base_url = \"https://overleaf.myuni.edu\"
"
        );

        let again = resolve(root.path(), flags()).unwrap();
        assert_eq!(again.prefix, "notes");
        assert_eq!(
            again.provider.target_str(),
            "https://overleaf.myuni.edu/configured"
        );
    }

    #[test]
    fn write_config_updates_the_selected_named_project_only() {
        let root = TempDir::new().unwrap();
        let original = "\
# projects
[projects.notes]
remote = \"notes\"
prefix = \"notes\"

[projects.paper]
project_id = \"abc123\" # thesis
prefix = \"paper\"
";
        fs::write(root.path().join("texv.toml"), original).unwrap();
        let mut cli = flags();
        cli.project = Some("paper");
        cli.branch = Some("main");
        let resolved = resolve(root.path(), cli).unwrap();
        save(root.path(), ConfigFormat::Texv, &resolved);
        assert_eq!(
            fs::read_to_string(root.path().join("texv.toml")).unwrap(),
            "\
# projects
[projects.notes]
remote = \"notes\"
prefix = \"notes\"

[projects.paper]
project_id = \"abc123\" # thesis
prefix = \"paper\"
provider = \"overleaf\"
branch = \"main\"
"
        );
    }

    #[test]
    fn write_config_refuses_to_create_a_second_file() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "remote = \"origin\"\nprefix = \"paper\"\n",
        )
        .unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        let error = prepare_write(root.path(), ConfigFormat::Pyproject, &resolved).unwrap_err();
        assert_message(&error, "--write-config texv");
        assert!(!root.path().join("pyproject.toml").exists());
    }

    #[test]
    fn prepare_write_rejects_an_inline_projects_table_without_editing_the_file() {
        let root = TempDir::new().unwrap();
        let original = "[tool.texv]\nprojects = { paper = { remote = \"overleaf\" } }\n";
        fs::write(root.path().join("pyproject.toml"), original).unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.project.as_deref(), Some("paper"));
        let error = prepare_write(root.path(), ConfigFormat::Pyproject, &resolved).unwrap_err();
        assert_message(&error, "inline table");
        assert_eq!(
            fs::read_to_string(root.path().join("pyproject.toml")).unwrap(),
            original
        );
    }

    #[test]
    fn write_config_can_create_texv_toml_for_overleaf_and_git() {
        let root = TempDir::new().unwrap();
        let mut cli = flags();
        cli.project_id = Some("abc123");
        cli.prefix = Some("docs/my paper");
        cli.branch = Some("main");
        let resolved = resolve(root.path(), cli).unwrap();
        save(root.path(), ConfigFormat::Texv, &resolved);
        assert_eq!(
            fs::read_to_string(root.path().join("texv.toml")).unwrap(),
            "\
provider = \"overleaf\"
project_id = \"abc123\"
prefix = \"docs/my paper\"
branch = \"main\"
"
        );

        fs::remove_file(root.path().join("texv.toml")).unwrap();
        let mut cli = flags();
        cli.url = Some("../paper.git");
        let resolved = resolve(root.path(), cli).unwrap();
        save(root.path(), ConfigFormat::Texv, &resolved);
        assert_eq!(
            fs::read_to_string(root.path().join("texv.toml")).unwrap(),
            "\
provider = \"git\"
url = \"../paper.git\"
prefix = \"paper\"
"
        );
    }
}
