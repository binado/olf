use std::{env, fs, io::ErrorKind, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

pub const TOKEN: &str = "OVERLEAF_GIT_TOKEN";

#[derive(Deserialize)]
struct Config {
    project_id: Option<String>,
}

pub fn target(root: &Path, project_id: Option<String>, remote: Option<String>) -> Result<String> {
    if let Some(remote) = remote {
        return remote_name(remote);
    }

    let project_id = match project_id {
        Some(id) => Some(id),
        None => match fs::read_to_string(root.join("olf.toml")) {
            Ok(contents) => {
                toml::from_str::<Config>(&contents)
                    .context("invalid olf.toml")?
                    .project_id
            }
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("could not read olf.toml"),
        },
    };

    match project_id {
        Some(id) => {
            ensure!(
                !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()),
                "project ID must contain only ASCII letters and digits"
            );
            Ok(format!("https://git.overleaf.com/{id}"))
        }
        None => Ok("overleaf".into()),
    }
}

fn remote_name(remote: String) -> Result<String> {
    ensure!(
        !remote.is_empty() && !remote.starts_with('-') && !remote.contains(':'),
        "expected a Git remote name"
    );
    Ok(remote)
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
