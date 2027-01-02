#![forbid(unsafe_code)]

//! The worker's launch configuration file.
//!
//! One `KEY=VALUE` per line, which is the form the worker already reads from
//! its environment. Keeping it a file rather than a shell snippet means the
//! CLI can read individual settings — the port to talk to, the webhook secret
//! to register with GitHub — without executing anything.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::CliError;

/// Where the launcher config lives unless `GHAIW_ENV_FILE` says otherwise.
pub const DEFAULT_RELATIVE_PATH: &str = ".config/gha-indie-worker/worker.env";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerEnv {
    values: BTreeMap<String, String>,
}

impl WorkerEnv {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn require(&self, key: &str) -> Result<&str, CliError> {
        self.get(key)
            .ok_or_else(|| CliError::Config(format!("{key} is not set in the worker env file")))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// The worker's local base URL, from HOST and PORT.
    pub fn api_base(&self) -> String {
        let host = self.get("HOST").unwrap_or("127.0.0.1");
        let port = self.get("PORT").unwrap_or("18095");
        format!("http://{host}:{port}")
    }
}

/// Parse the file's contents.
///
/// Values are taken literally: no shell expansion, no quote stripping beyond a
/// single matching pair, because a webhook secret may legitimately contain
/// characters a shell would treat as syntax.
pub fn parse(contents: &str) -> WorkerEnv {
    WorkerEnv {
        values: contents.lines().filter_map(parse_assignment).collect(),
    }
}

fn parse_assignment(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let value = value.trim();
    let literal = ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value);
    Some((key.to_owned(), literal.to_owned()))
}

pub fn default_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("GHAIW_ENV_FILE") {
        return PathBuf::from(explicit);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(DEFAULT_RELATIVE_PATH)
}

#[cfg(unix)]
fn unix_boundary_problem(
    file_mode: u32,
    file_uid: u32,
    parent_mode: u32,
    parent_uid: u32,
) -> Option<&'static str> {
    if file_mode & 0o077 != 0 {
        return Some("must not be readable, writable, or executable by group/other");
    }
    if parent_mode & 0o022 != 0 {
        return Some("parent directory must not be writable by group/other");
    }
    if file_uid != parent_uid {
        return Some("owner does not match the containing directory owner");
    }
    None
}

fn validate_boundary(path: &Path) -> Result<(), CliError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        CliError::Config(format!(
            "cannot inspect worker env file {}: {error}",
            path.display()
        ))
    })?;

    if metadata.file_type().is_symlink() {
        return Err(CliError::Config(format!(
            "worker env file {} must not be a symlink",
            path.display()
        )));
    }
    if !metadata.file_type().is_file() {
        return Err(CliError::Config(format!(
            "worker env path {} is not a regular file",
            path.display()
        )));
    }

    #[cfg(unix)]
    validate_parent(path, &metadata)?;
    Ok(())
}

#[cfg(unix)]
fn validate_parent(path: &Path, metadata: &std::fs::Metadata) -> Result<(), CliError> {
    use std::os::unix::fs::MetadataExt;
    let parent = path.parent().ok_or_else(|| {
        CliError::Config(format!(
            "worker env file {} has no containing directory",
            path.display()
        ))
    })?;
    let parent_metadata = std::fs::symlink_metadata(parent).map_err(|error| {
        CliError::Config(format!(
            "cannot inspect worker env directory {}: {error}",
            parent.display()
        ))
    })?;
    if parent_metadata.file_type().is_symlink() {
        return Err(CliError::Config(format!(
            "worker env directory {} must not be a symlink",
            parent.display()
        )));
    }
    if !parent_metadata.file_type().is_dir() {
        return Err(CliError::Config(format!(
            "worker env parent {} is not a directory",
            parent.display()
        )));
    }
    if let Some(problem) = unix_boundary_problem(
        metadata.mode(),
        metadata.uid(),
        parent_metadata.mode(),
        parent_metadata.uid(),
    ) {
        return Err(CliError::Config(format!(
            "unsafe worker env file {}: {problem}",
            path.display()
        )));
    }

    Ok(())
}

pub fn load(path: &Path) -> Result<WorkerEnv, CliError> {
    validate_boundary(path)?;
    let contents = std::fs::read_to_string(path).map_err(|error| {
        CliError::Config(format!(
            "cannot read worker env file {}: {error}",
            path.display()
        ))
    })?;
    Ok(parse(&contents))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let env = parse("# a comment\n\n  \nPORT=18095\n");
        assert_eq!(env.get("PORT"), Some("18095"));
        assert_eq!(env.iter().count(), 1);
    }

    #[test]
    fn values_keep_characters_a_shell_would_eat() {
        // Secrets and allowlists legitimately contain these.
        let env = parse(
            "BUILD_SERVER_GITHUB_WEBHOOK_SECRET=a$b&c|d(e)\nPREFIXES=https://a/,https://b/\n",
        );
        assert_eq!(
            env.get("BUILD_SERVER_GITHUB_WEBHOOK_SECRET"),
            Some("a$b&c|d(e)")
        );
        assert_eq!(env.get("PREFIXES"), Some("https://a/,https://b/"));
    }

    #[test]
    fn a_value_may_contain_equals_signs() {
        let env = parse("NAME=indiebuild / local-ci\nB64=aGk=\n");
        assert_eq!(env.get("NAME"), Some("indiebuild / local-ci"));
        assert_eq!(env.get("B64"), Some("aGk="));
    }

    #[test]
    fn one_matching_quote_pair_is_stripped() {
        let env = parse("A=\"quoted\"\nB='single'\nC=\"unbalanced\n");
        assert_eq!(env.get("A"), Some("quoted"));
        assert_eq!(env.get("B"), Some("single"));
        assert_eq!(env.get("C"), Some("\"unbalanced"));
    }

    #[test]
    fn api_base_falls_back_to_the_documented_defaults() {
        assert_eq!(parse("").api_base(), "http://127.0.0.1:18095");
        assert_eq!(
            parse("HOST=0.0.0.0\nPORT=9000").api_base(),
            "http://0.0.0.0:9000"
        );
    }

    #[test]
    fn require_names_the_missing_key() {
        let error = parse("").require("BUILD_SERVER_AUTH_SECRET").unwrap_err();
        assert!(
            error.to_string().contains("BUILD_SERVER_AUTH_SECRET"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_boundary_rejects_open_permissions_and_owner_mismatch() {
        assert_eq!(
            unix_boundary_problem(0o100644, 501, 0o40700, 501),
            Some("must not be readable, writable, or executable by group/other")
        );
        assert_eq!(
            unix_boundary_problem(0o100600, 501, 0o40777, 501),
            Some("parent directory must not be writable by group/other")
        );
        assert_eq!(
            unix_boundary_problem(0o100600, 501, 0o40700, 0),
            Some("owner does not match the containing directory owner")
        );
        assert_eq!(unix_boundary_problem(0o100600, 501, 0o40700, 501), None);
    }

    #[cfg(unix)]
    #[test]
    fn load_rejects_a_symlink_before_reading_it() -> std::io::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("giw-env-symlink-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let real = dir.join("real.env");
        let link = dir.join("worker.env");
        std::fs::write(&real, "PORT=18095\n")?;
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600))?;
        symlink(&real, &link)?;

        let error = load(&link).expect_err("symlink must be refused");
        assert!(
            error.to_string().contains("must not be a symlink"),
            "{error}"
        );

        let _ = std::fs::remove_file(link);
        let _ = std::fs::remove_file(real);
        let _ = std::fs::remove_dir(dir);
        Ok(())
    }

    #[test]
    fn last_assignment_wins_and_unpaired_quotes_stay_literal() {
        let env = parse("NAME=before\n  #ignored=x\nNAME=after\n=bad\nA='\nB=\"\nC=''\n");
        assert_eq!(env.get("NAME"), Some("after"));
        assert_eq!(env.get("A"), Some("'"));
        assert_eq!(env.get("B"), Some("\""));
        assert_eq!(env.get("C"), Some(""));
        assert_eq!(env.iter().count(), 4);
    }
}
