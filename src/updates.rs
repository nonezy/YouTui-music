use crate::{
    backend,
    model::{Language, xdg},
};
use serde::Deserialize;
use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
};

const RELEASE_API: &str = "https://api.github.com/repos/nonezy/YouTui-music/releases/latest";
const INSTALLER_URL: &str = "https://raw.githubusercontent.com/nonezy/YouTui-music/main/install.sh";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingCurl,
    Fetch,
    InvalidRelease,
    MissingInstallation,
    LauncherConflict,
    LauncherUpdate,
    InstallWindow,
}

impl Error {
    pub fn message(self, language: Language) -> &'static str {
        let (ru, en) = match self {
            Self::MissingCurl => ("Для запроса нужен curl", "curl is required"),
            Self::Fetch => ("Не удалось связаться с GitHub", "Could not reach GitHub"),
            Self::InvalidRelease => (
                "GitHub вернул неверную версию",
                "Invalid GitHub release version",
            ),
            Self::MissingInstallation => (
                "Нужна установка через install.sh",
                "Install via install.sh first",
            ),
            Self::LauncherConflict => (
                "Файл ярлыка или команды уже занят",
                "Launcher or desktop entry is already in use",
            ),
            Self::LauncherUpdate => (
                "Не удалось обновить лаунчер",
                "Could not update the launcher",
            ),
            Self::InstallWindow => ("Сбой установщика обновления", "The update installer failed"),
        };
        language.text(ru, en)
    }
}

fn curl() -> Command {
    let mut command = Command::new("curl");
    backend::route(&mut command).args([
        "--disable", // Ignore local curl configuration for these fixed GitHub endpoints.
        "--fail",
        "--silent",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "--max-filesize",
        "1048576",
        "--user-agent",
        concat!("YouTui-music/", env!("CARGO_PKG_VERSION")),
    ]);
    command
}

fn fetch(command: &mut Command) -> Result<Vec<u8>, Error> {
    let output = command.output().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Error::MissingCurl
        } else {
            Error::Fetch
        }
    })?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(Error::Fetch)
    }
}

fn version_number(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.');
    let mut number = [0; 3];
    for component in &mut number {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *component = part.parse().ok()?;
    }
    parts.next().is_none().then_some(number)
}

fn newer_version(response: &[u8], current: &str) -> Result<Option<String>, Error> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let release: Release = serde_json::from_slice(response).map_err(|_| Error::InvalidRelease)?;
    Ok(is_newer_tag(&release.tag_name, current)?.then_some(release.tag_name))
}

fn is_newer_tag(tag: &str, current: &str) -> Result<bool, Error> {
    let latest = tag
        .strip_prefix('v')
        .and_then(version_number)
        .ok_or(Error::InvalidRelease)?;
    let current = version_number(current).ok_or(Error::InvalidRelease)?;
    Ok(latest > current)
}

pub fn check() -> Result<Option<String>, Error> {
    let response = fetch(curl().args([
        "--header",
        "Accept: application/vnd.github+json",
        RELEASE_API,
    ]))?;
    newer_version(&response, VERSION)
}

pub fn update_launcher() -> Result<(), Error> {
    let script = fetch(curl().arg(INSTALLER_URL))?;
    // Older install.sh versions ignore arguments and would rebuild the player.
    if !script
        .split(|&byte| byte == b'\n')
        .take(6)
        .any(|line| line == b"# YOUTUI_LAUNCHER_ONLY=1")
    {
        return Err(Error::LauncherUpdate);
    }
    let mut installer = tempfile::NamedTempFile::new().map_err(|_| Error::LauncherUpdate)?;
    installer
        .write_all(&script)
        .map_err(|_| Error::LauncherUpdate)?;
    let mut command = Command::new("sh");
    let output = backend::route(&mut command)
        .arg(installer.path())
        .arg("--launcher-only")
        .env("YOUTUI_LAUNCHER_REFRESH_ONLY", "1")
        .output()
        .map_err(|_| Error::LauncherUpdate)?;
    match output.status.code() {
        Some(0) => Ok(()),
        Some(3) => Err(Error::MissingInstallation),
        Some(4) => Err(Error::LauncherConflict),
        _ => Err(Error::LauncherUpdate),
    }
}

fn installed_launcher() -> Result<PathBuf, Error> {
    let binary = env::current_exe().map_err(|_| Error::MissingInstallation)?;
    let release = binary.parent().ok_or(Error::MissingInstallation)?;
    let releases = xdg("XDG_DATA_HOME", ".local/share")
        .with_file_name("youtui-music")
        .join("releases")
        .canonicalize()
        .map_err(|_| Error::MissingInstallation)?;
    if binary.file_name() != Some(OsStr::new("music-ui"))
        || release.parent() != Some(releases.as_path())
        || !release
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"install."))
    {
        return Err(Error::MissingInstallation);
    }
    let launcher = release.join("launch");
    if !launcher
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    {
        return Err(Error::MissingInstallation);
    }
    Ok(launcher)
}

pub fn open_install_terminal(tag: &str) -> Result<(), Error> {
    if !is_newer_tag(tag, VERSION)? {
        return Err(Error::InvalidRelease);
    }
    let mut command = Command::new(installed_launcher()?);
    let status = backend::route(&mut command)
        .args(["--desktop-upgrade", tag])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| Error::InstallWindow)?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::InstallWindow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_comparison_uses_numeric_components_and_never_downgrades() {
        for (latest, current, expected) in [
            ("v0.2.10", "0.2.9", Some("v0.2.10")),
            ("v1.0.0", "0.99.99", Some("v1.0.0")),
            ("v0.2.2", "0.2.2", None),
            ("v0.2.2", "0.3.0", None),
        ] {
            let response = serde_json::json!({"tag_name": latest}).to_string();
            assert_eq!(
                newer_version(response.as_bytes(), current)
                    .unwrap()
                    .as_deref(),
                expected
            );
        }
    }

    #[test]
    fn a_bad_github_response_is_not_reported_as_up_to_date() {
        for response in [
            r#"{"message":"API rate limit exceeded"}"#,
            r#"{"tag_name":"v0.2.4-rc.1"}"#,
            r#"{"tag_name":"main"}"#,
            r#"{"tag_name":"v1.02.3"}"#,
            r#"{"tag_name":"v1.2.+3"}"#,
            r#"{"tag_name":"v1.2.3.4"}"#,
            "<html>",
        ] {
            assert_eq!(
                newer_version(response.as_bytes(), "0.2.2"),
                Err(Error::InvalidRelease)
            );
        }
    }
}
