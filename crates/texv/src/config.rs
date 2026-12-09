use std::{
    collections::BTreeMap,
    env, fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

pub const TOKEN: &str = "OVERLEAF_GIT_TOKEN";

const DEFAULT_PREFIX: &str = "paper";
const DEFAULT_REMOTE: &str = "overleaf";
const OVERLEAF_GIT: &str = "https://git.overleaf.com/";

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
pub struct Overrides<'a> {
    pub project: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub remote: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub prefix: Option<&'a str>,
}

#[derive(Debug)]
pub struct Resolved {
    pub target: String,
    pub prefix: String,
    pub branch: Option<String>,
    pub project: Option<String>,
    pub project_id: Option<String>,
    pub remote: Option<String>,
    pub source: Option<ConfigSource>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    project_id: Option<String>,
    prefix: Option<String>,
    branch: Option<String>,
    remote: Option<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    project_id: Option<String>,
    prefix: Option<String>,
    branch: Option<String>,
    remote: Option<String>,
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
        self.project_id.is_some()
            || self.prefix.is_some()
            || self.branch.is_some()
            || self.remote.is_some()
    }

    fn top_level(&self) -> ProjectFile {
        ProjectFile {
            project_id: self.project_id.clone(),
            prefix: self.prefix.clone(),
            branch: self.branch.clone(),
            remote: self.remote.clone(),
        }
    }
}

pub fn resolve(root: &Path, cli: Overrides<'_>) -> Result<Resolved> {
    ensure!(
        cli.project_id.is_none() || cli.remote.is_none(),
        "pass either --project-id or --remote"
    );
    let loaded = load(root)?;
    let source = loaded.as_ref().map(|loaded| loaded.source);
    let config = loaded.map(|loaded| loaded.config).unwrap_or_default();
    let selection = select(&config, cli.project)?;
    let fields = apply_overrides(selection.fields, &cli);
    ensure!(
        fields.project_id.is_none() || fields.remote.is_none(),
        "configuration sets both project_id and remote; set only one"
    );

    let target = if let Some(remote) = &fields.remote {
        validate_remote(remote)?;
        remote.clone()
    } else if let Some(id) = &fields.project_id {
        project_url(id)?
    } else {
        DEFAULT_REMOTE.to_owned()
    };
    let prefix = subtree_directory(fields.prefix.as_deref().unwrap_or(DEFAULT_PREFIX))?;

    Ok(Resolved {
        target,
        prefix,
        branch: fields.branch,
        project: selection.name,
        project_id: fields.project_id,
        remote: fields.remote,
        source,
    })
}

#[derive(Debug)]
#[must_use = "the configuration is not saved until commit_prepared"]
pub struct PreparedConfig {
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
pub fn prepare_write(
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

pub fn commit_prepared(prepared: &PreparedConfig) -> Result<()> {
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
    match (&resolved.project_id, &resolved.remote) {
        (Some(project_id), None) => {
            set_string(table, "project_id", project_id)?;
            table.remove("remote");
        }
        (None, Some(remote)) => {
            set_string(table, "remote", remote)?;
            table.remove("project_id");
        }
        (None, None) => {
            table.remove("project_id");
            table.remove("remote");
        }
        (Some(_), Some(_)) => bail!("configuration sets both project_id and remote; set only one"),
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
    validate_shape(config)?;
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

fn validate_shape(config: &FileConfig) -> Result<()> {
    let Some(projects) = &config.projects else {
        ensure!(
            config.project_id.is_none() || config.remote.is_none(),
            "configuration sets both project_id and remote; set only one"
        );
        return Ok(());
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
        ensure!(
            project.project_id.is_none() || project.remote.is_none(),
            "project '{name}' sets both project_id and remote; set only one"
        );
    }
    Ok(())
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
        fields.project_id = Some(project_id.to_owned());
        fields.remote = None;
    }
    if let Some(remote) = cli.remote {
        fields.remote = Some(remote.to_owned());
        fields.project_id = None;
    }
    fields
}

fn validate_remote(remote: &str) -> Result<()> {
    ensure!(
        !remote.is_empty() && !remote.starts_with('-') && !remote.contains(':'),
        "expected a Git remote name"
    );
    Ok(())
}

fn project_url(id: &str) -> Result<String> {
    if let Some(suggestion) = suggested_project_id(id) {
        bail!(
            "project ID must be the Overleaf project id, not a URL; use \"{suggestion}\" from the end of the project URL"
        );
    }
    if looks_like_url(id) {
        bail!(
            "project ID must be the Overleaf project id, not a URL; copy the id from the end of the project's Git or browser URL"
        );
    }
    ensure!(!id.is_empty(), "project ID must not be empty");
    ensure!(
        id.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "project ID must contain only ASCII letters and digits"
    );
    Ok(format!("{OVERLEAF_GIT}{id}"))
}

#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn looks_like_url(id: &str) -> bool {
    id.contains("://")
        || id.contains('@')
        || id.contains('/')
        || id.contains('\\')
        || id.contains(':')
        || id.ends_with(".git")
}

fn suggested_project_id(id: &str) -> Option<String> {
    if !looks_like_url(id) {
        return None;
    }
    let original = id.trim();
    let trimmed = original.trim_end_matches('/');
    let without_suffix = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let segment = without_suffix
        .rsplit(['/', ':', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(without_suffix);
    let segment = segment.strip_suffix(".git").unwrap_or(segment);
    if segment.is_empty()
        || segment == original
        || matches!(segment, "https" | "http" | "ssh" | "git")
        || !segment.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(segment.to_owned())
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

pub fn token(root: &Path) -> Result<Option<String>> {
    let token = match env::var(TOKEN) {
        Ok(value) => Some(value),
        Err(env::VarError::NotUnicode(_)) => bail!("{TOKEN} must be UTF-8"),
        Err(env::VarError::NotPresent) => {
            let mut value = None;
            match dotenvy::from_path_iter(root.join(".env")) {
                Ok(entries) => {
                    for entry in entries {
                        let (key, entry_value) =
                            entry.map_err(|_| anyhow::anyhow!("could not parse .env"))?;
                        if key == TOKEN {
                            value = Some(entry_value);
                        }
                    }
                }
                Err(dotenvy::Error::Io(error)) if error.kind() == ErrorKind::NotFound => {}
                Err(_) => bail!("could not read .env"),
            }
            value
        }
    };
    if let Some(value) = &token {
        ensure!(
            !value.contains(['\r', '\n', '\0']),
            "{TOKEN} must be a single line"
        );
    }
    Ok(token.filter(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::{
        ConfigFormat, ConfigSource, Overrides, commit_prepared, prepare_write, project_url,
        resolve, subtree_directory,
    };
    use std::{fs, path::Path};
    use tempfile::TempDir;

    fn save(root: &Path, format: ConfigFormat, resolved: &super::Resolved) {
        commit_prepared(&prepare_write(root, format, resolved).unwrap()).unwrap();
    }

    fn flags<'a>() -> Overrides<'a> {
        Overrides {
            project: None,
            project_id: None,
            remote: None,
            branch: None,
            prefix: None,
        }
    }

    fn assert_message(error: &anyhow::Error, needle: &str) {
        let message = format!("{error:#}");
        assert!(message.contains(needle), "{message}");
    }

    #[test]
    fn empty_directory_defaults_to_overleaf_and_paper() {
        let root = TempDir::new().unwrap();
        let resolved = resolve(root.path(), flags()).unwrap();
        assert_eq!(resolved.target, "overleaf");
        assert_eq!(resolved.prefix, "paper");
        assert_eq!(resolved.project_id, None);
        assert_eq!(resolved.remote, None);
        assert_eq!(resolved.branch, None);
        assert_eq!(resolved.project, None);
        assert_eq!(resolved.source, None);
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
        assert_eq!(resolved.target, "https://git.overleaf.com/abc123");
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
        assert_eq!(resolved.target, "https://git.overleaf.com/def456");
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
        assert_eq!(resolved.target, "notes");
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
    fn cli_flags_override_the_selected_file() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join("texv.toml"),
            "\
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
        assert_eq!(resolved.target, "https://git.overleaf.com/override");
        assert_eq!(resolved.project_id.as_deref(), Some("override"));
        assert_eq!(resolved.remote, None);
        assert_eq!(resolved.prefix, "docs/chapter");
        assert_eq!(resolved.branch.as_deref(), Some("draft"));

        let mut cli = flags();
        cli.remote = Some("overleaf");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.target, "overleaf");
        assert_eq!(resolved.project_id, None);
        assert_eq!(resolved.prefix, "paper");
        assert_eq!(resolved.branch.as_deref(), Some("main"));

        fs::write(root.path().join("texv.toml"), "remote = \"notes\"\n").unwrap();
        let mut cli = flags();
        cli.project_id = Some("fromcli");
        let resolved = resolve(root.path(), cli).unwrap();
        assert_eq!(resolved.target, "https://git.overleaf.com/fromcli");
        assert_eq!(resolved.remote, None);
        assert_eq!(resolved.prefix, "paper");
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
        assert_eq!(resolved.target, "https://git.overleaf.com/override");
        assert_eq!(resolved.prefix, "chapters");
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
        assert_eq!(resolved.target, "https://git.overleaf.com/abc123");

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
        assert_eq!(resolved.target, "overleaf");
        assert_eq!(resolved.branch.as_deref(), Some("main"));

        let mut cli = flags();
        cli.project = Some("missing");
        let error = resolve(root.path(), cli).unwrap_err();
        assert_message(&error, "no project named 'missing'");
        assert_message(&error, "'notes', 'paper'");
    }

    #[test]
    fn rejects_mixed_forms_unknown_keys_and_both_targets() {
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
        assert_message(&error, "both project_id and remote");

        fs::write(
            root.path().join("texv.toml"),
            "[projects.paper]\nproject_id = \"abc\"\nremote = \"overleaf\"\n",
        )
        .unwrap();
        let error = resolve(root.path(), flags()).unwrap_err();
        assert_message(&error, "project 'paper' sets both");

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
    fn project_urls_are_rejected_with_the_id_to_use() {
        let cases = [
            ("https://git.overleaf.com/abc123", "abc123"),
            ("https://git.overleaf.com/abc123.git", "abc123"),
            ("http://git.overleaf.com/abc123", "abc123"),
            ("git@git.overleaf.com:abc123.git", "abc123"),
            ("ssh://git@git.overleaf.com/abc123", "abc123"),
            ("https://www.overleaf.com/project/abc123", "abc123"),
            ("https://www.overleaf.com/project/abc123/", "abc123"),
            ("https://git.overleaf.com/abc123.git/", "abc123"),
            ("abc123.git", "abc123"),
            ("abc123/", "abc123"),
        ];
        for (input, id) in cases {
            let error = project_url(input).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains(&format!("use \"{id}\"")),
                "{input}: {message}"
            );
            assert!(message.contains("not a URL"), "{input}: {message}");
        }

        let error = project_url("https://git.overleaf.com/").unwrap_err();
        assert_message(&error, "copy the id");
        let error = project_url("not a url").unwrap_err();
        assert_message(&error, "ASCII letters and digits");
        assert!(!error.to_string().contains("not a URL"));
        assert_eq!(
            project_url("abc123").unwrap(),
            "https://git.overleaf.com/abc123"
        );
    }

    #[test]
    fn subtree_paths_stay_relative_to_the_worktree() {
        assert_eq!(subtree_directory("./docs/paper").unwrap(), "docs/paper");
        assert!(subtree_directory("/tmp/paper").is_err());
        assert!(subtree_directory("../paper").is_err());
        assert!(subtree_directory(".git/paper").is_err());
    }

    #[test]
    fn write_config_preserves_unrelated_toml_and_comments() {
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
"
        );

        let again = resolve(root.path(), flags()).unwrap();
        assert_eq!(again.prefix, "notes");
        assert_eq!(again.project_id.as_deref(), Some("configured"));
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
branch = \"main\"
"
        );
    }

    #[test]
    fn write_config_refuses_to_create_a_second_file() {
        let root = TempDir::new().unwrap();
        fs::write(root.path().join("texv.toml"), "prefix = \"paper\"\n").unwrap();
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
    fn write_config_can_create_texv_toml() {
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
project_id = \"abc123\"
prefix = \"docs/my paper\"
branch = \"main\"
"
        );
    }
}
