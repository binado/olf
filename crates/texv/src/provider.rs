use std::{env, fmt, io::ErrorKind, path::Path, process::Command};

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use serde::Deserialize;

pub(crate) const DEFAULT_OVERLEAF_BASE_URL: &str = "https://git.overleaf.com";
pub(crate) const DEFAULT_OVERLEAF_TOKEN_ENV: &str = "OVERLEAF_GIT_TOKEN";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProviderKind {
    Overleaf,
    Git,
}

impl ProviderKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Overleaf => "overleaf",
            Self::Git => "git",
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProvidersConfig {
    pub(crate) overleaf: Option<OverleafProviderConfig>,
    pub(crate) git: Option<GitProviderConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverleafProviderConfig {
    pub(crate) base_url: Option<String>,
    pub(crate) token_env: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitProviderConfig {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NormalizedOverleafConfig {
    pub(crate) base_url: String,
    pub(crate) use_http_path: bool,
    pub(crate) token_env: String,
}

impl Default for NormalizedOverleafConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_OVERLEAF_BASE_URL.to_owned(),
            use_http_path: false,
            token_env: DEFAULT_OVERLEAF_TOKEN_ENV.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitTarget {
    Remote(String),
    Url(String),
}

impl GitTarget {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Remote(remote) => remote,
            Self::Url(url) => url,
        }
    }

    pub(crate) fn remote_name(&self) -> Option<&str> {
        match self {
            Self::Remote(remote) => Some(remote),
            Self::Url(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitCredential {
    pub(crate) scope_url: String,
    pub(crate) use_http_path: bool,
    pub(crate) env_var: String,
    pub(crate) token: String,
}

impl GitCredential {
    pub(crate) fn apply(&self, command: &mut Command) {
        let helper = format!(
            "!f() {{ if test \"$1\" = get; then printf 'username=git\\npassword=%s\\n' \"${}\"; fi; }}; f",
            self.env_var
        );
        command.env(&self.env_var, &self.token);
        if self.use_http_path {
            command.args([
                "-c",
                &format!("credential.{}.useHttpPath=true", self.scope_url),
            ]);
        }
        command
            .args(["-c", &format!("credential.{}.helper=", self.scope_url)])
            .args([
                "-c",
                &format!("credential.{}.helper={helper}", self.scope_url),
            ]);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OverleafProvider {
    pub(crate) project_id: String,
    pub(crate) base_url: String,
    pub(crate) use_http_path: bool,
    pub(crate) token_env: String,
    pub(crate) target: GitTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitProvider {
    pub(crate) target: GitTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Overleaf(OverleafProvider),
    Git(GitProvider),
}

impl Provider {
    pub(crate) fn overleaf(project_id: &str, cfg: &NormalizedOverleafConfig) -> Result<Self> {
        let project_id = validate_project_id(project_id)?.to_owned();
        let url = format!("{}/{project_id}", cfg.base_url);
        Ok(Self::Overleaf(OverleafProvider {
            project_id,
            base_url: cfg.base_url.clone(),
            use_http_path: cfg.use_http_path,
            token_env: cfg.token_env.clone(),
            target: GitTarget::Url(url),
        }))
    }

    pub(crate) fn git_remote(remote: &str) -> Result<Self> {
        let remote = validate_remote(remote)?.to_owned();
        Ok(Self::Git(GitProvider {
            target: GitTarget::Remote(remote),
        }))
    }

    pub(crate) fn git_url(url: &str) -> Result<Self> {
        let url = validate_url(url)?.to_owned();
        Ok(Self::Git(GitProvider {
            target: GitTarget::Url(url),
        }))
    }

    pub(crate) fn kind(&self) -> ProviderKind {
        match self {
            Self::Overleaf(_) => ProviderKind::Overleaf,
            Self::Git(_) => ProviderKind::Git,
        }
    }

    pub(crate) fn target(&self) -> &GitTarget {
        match self {
            Self::Overleaf(overleaf) => &overleaf.target,
            Self::Git(git) => &git.target,
        }
    }

    pub(crate) fn target_str(&self) -> &str {
        self.target().as_str()
    }

    pub(crate) fn display_label(&self) -> String {
        match self {
            Self::Overleaf(overleaf) => format!("Overleaf {}", overleaf.project_id),
            Self::Git(git) => git.target.as_str().to_owned(),
        }
    }

    pub(crate) fn load_credential(&self, root: &Path) -> Result<Option<GitCredential>> {
        match self {
            Self::Overleaf(overleaf) => {
                let Some(token) = load_token(root, &overleaf.token_env)? else {
                    return Ok(None);
                };
                Ok(Some(GitCredential {
                    scope_url: overleaf.base_url.clone(),
                    use_http_path: overleaf.use_http_path,
                    env_var: overleaf.token_env.clone(),
                    token,
                }))
            }
            Self::Git(_) => Ok(None),
        }
    }
}

pub(crate) fn validate_overleaf_config(
    cfg: &OverleafProviderConfig,
) -> Result<NormalizedOverleafConfig> {
    let (base_url, use_http_path) = match &cfg.base_url {
        Some(raw) => normalize_base_url(raw)?,
        None => (DEFAULT_OVERLEAF_BASE_URL.to_owned(), false),
    };
    let token_env = match &cfg.token_env {
        Some(name) => validate_token_env(name)?,
        None => DEFAULT_OVERLEAF_TOKEN_ENV.to_owned(),
    };
    Ok(NormalizedOverleafConfig {
        base_url,
        use_http_path,
        token_env,
    })
}

pub(crate) fn normalize_base_url(raw: &str) -> Result<(String, bool)> {
    ensure!(
        !raw.is_empty()
            && !raw.chars().any(char::is_whitespace)
            && !raw.chars().any(char::is_control)
            && !raw.contains(['?', '#', '@']),
        "invalid Overleaf base_url: must be an http:// or https:// URL without credentials, query, fragment, or whitespace"
    );
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .context("invalid Overleaf base_url: must start with http:// or https://")?;
    let trimmed = raw.trim_end_matches('/');
    let rest = rest.trim_end_matches('/');
    ensure!(
        !rest.is_empty(),
        "invalid Overleaf base_url: host must not be empty"
    );
    let (authority, has_path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, !path.is_empty()),
        None => (rest, false),
    };
    ensure!(
        !authority.is_empty(),
        "invalid Overleaf base_url: host must not be empty"
    );
    Ok((trimmed.to_owned(), has_path))
}

pub(crate) fn validate_token_env(name: &str) -> Result<String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        bail!("token_env must not be empty");
    };
    ensure!(
        (first.is_ascii_alphabetic() || first == '_')
            && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_'),
        "token_env '{name}' must be a valid environment variable name ([A-Za-z_][A-Za-z0-9_]*)"
    );
    Ok(name.to_owned())
}

pub(crate) fn validate_project_id(id: &str) -> Result<&str> {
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
    Ok(id)
}

pub(crate) fn validate_remote(remote: &str) -> Result<&str> {
    ensure!(
        !remote.is_empty()
            && !remote.starts_with('-')
            && !remote.contains(':')
            && !remote.contains(['\n', '\r', '\0']),
        "expected a Git remote name"
    );
    Ok(remote)
}

pub(crate) fn validate_url(url: &str) -> Result<&str> {
    ensure!(
        !url.is_empty()
            && url.trim() == url
            && !url.starts_with('-')
            && !url.contains(['\n', '\r', '\0']),
        "invalid Git URL"
    );
    Ok(url)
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

fn load_token(root: &Path, token_env: &str) -> Result<Option<String>> {
    let token = match env::var(token_env) {
        Ok(value) => Some(value),
        Err(env::VarError::NotUnicode(_)) => bail!("{token_env} must be UTF-8"),
        Err(env::VarError::NotPresent) => {
            let mut value = None;
            match dotenvy::from_path_iter(root.join(".env")) {
                Ok(entries) => {
                    for entry in entries {
                        let (key, entry_value) =
                            entry.map_err(|_| anyhow::anyhow!("could not parse .env"))?;
                        if key == token_env {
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
            "{token_env} must be a single line"
        );
    }
    Ok(token.filter(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{
        DEFAULT_OVERLEAF_BASE_URL, DEFAULT_OVERLEAF_TOKEN_ENV, NormalizedOverleafConfig,
        OverleafProviderConfig, Provider, ProviderKind, normalize_base_url,
        validate_overleaf_config, validate_project_id, validate_remote, validate_token_env,
        validate_url,
    };

    #[test]
    fn base_url_normalization_and_validation() {
        assert_eq!(
            normalize_base_url("https://git.overleaf.com/").unwrap(),
            ("https://git.overleaf.com".to_owned(), false)
        );
        assert_eq!(
            normalize_base_url("https://overleaf.example.edu/git///").unwrap(),
            ("https://overleaf.example.edu/git".to_owned(), true)
        );
        assert_eq!(
            normalize_base_url("http://localhost:8080/git").unwrap(),
            ("http://localhost:8080/git".to_owned(), true)
        );

        for bad in [
            "",
            "git.overleaf.com",
            "ssh://git.overleaf.com",
            "https://",
            "https:///git",
            "https://user@git.overleaf.com",
            "https://git.overleaf.com?x=1",
            "https://git.overleaf.com#frag",
            "https://git.overleaf.com/with space",
        ] {
            assert!(normalize_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn token_env_validation() {
        assert_eq!(
            validate_token_env("OVERLEAF_GIT_TOKEN").unwrap(),
            "OVERLEAF_GIT_TOKEN"
        );
        assert_eq!(validate_token_env("_UNI_TOKEN_2").unwrap(), "_UNI_TOKEN_2");
        for bad in ["", "1TOKEN", "OVERLEAF-TOKEN", "TOKEN WITH SPACE", "A=B"] {
            assert!(validate_token_env(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn overleaf_config_defaults_and_overrides() {
        let defaults = validate_overleaf_config(&OverleafProviderConfig::default()).unwrap();
        assert_eq!(defaults.base_url, DEFAULT_OVERLEAF_BASE_URL);
        assert!(!defaults.use_http_path);
        assert_eq!(defaults.token_env, DEFAULT_OVERLEAF_TOKEN_ENV);

        let custom = validate_overleaf_config(&OverleafProviderConfig {
            base_url: Some("https://overleaf.myuni.edu/git/".to_owned()),
            token_env: Some("UNI_TOKEN".to_owned()),
        })
        .unwrap();
        assert_eq!(custom.base_url, "https://overleaf.myuni.edu/git");
        assert!(custom.use_http_path);
        assert_eq!(custom.token_env, "UNI_TOKEN");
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
            let error = validate_project_id(input).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains(&format!("use \"{id}\"")),
                "{input}: {message}"
            );
            assert!(message.contains("not a URL"), "{input}: {message}");
        }

        let empty = validate_project_id("https://git.overleaf.com/").unwrap_err();
        assert!(empty.to_string().contains("copy the id"));
        let invalid = validate_project_id("not a url").unwrap_err();
        assert!(invalid.to_string().contains("ASCII letters and digits"));
        assert!(!invalid.to_string().contains("not a URL"));
        assert_eq!(validate_project_id("abc123").unwrap(), "abc123");
    }

    #[test]
    fn remote_and_url_validation() {
        assert_eq!(validate_remote("origin").unwrap(), "origin");
        assert!(validate_remote("").is_err());
        assert!(validate_remote("-evil").is_err());
        assert!(validate_remote("https://example.com/repo").is_err());

        assert_eq!(validate_url("../paper.git").unwrap(), "../paper.git");
        assert_eq!(
            validate_url("git@github.com:me/paper.git").unwrap(),
            "git@github.com:me/paper.git"
        );
        assert!(validate_url("").is_err());
        assert!(validate_url(" ../paper.git").is_err());
        assert!(validate_url("-uext::evil").is_err());
        assert!(validate_url("foo\nbar").is_err());
    }

    #[test]
    fn load_credential_scopes_to_overleaf_and_skips_git() {
        let root = TempDir::new().unwrap();
        fs::write(
            root.path().join(".env"),
            "OVERLEAF_GIT_TOKEN=dotenv_default\nUNI_OVERLEAF_TOKEN=dotenv_uni\n",
        )
        .unwrap();

        let git_provider = Provider::git_remote("origin").unwrap();
        assert_eq!(git_provider.kind(), ProviderKind::Git);
        assert_eq!(git_provider.display_label(), "origin");
        assert_eq!(git_provider.load_credential(root.path()).unwrap(), None);

        let overleaf = Provider::overleaf(
            "abc123",
            &NormalizedOverleafConfig {
                base_url: "https://overleaf.myuni.edu/git".to_owned(),
                use_http_path: true,
                token_env: "UNI_OVERLEAF_TOKEN".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(overleaf.kind(), ProviderKind::Overleaf);
        assert_eq!(overleaf.display_label(), "Overleaf abc123");
        assert_eq!(
            overleaf.target_str(),
            "https://overleaf.myuni.edu/git/abc123"
        );

        let cred = overleaf.load_credential(root.path()).unwrap().unwrap();
        assert_eq!(cred.scope_url, "https://overleaf.myuni.edu/git");
        assert!(cred.use_http_path);
        assert_eq!(cred.env_var, "UNI_OVERLEAF_TOKEN");
        assert_eq!(cred.token, "dotenv_uni");
    }
}
