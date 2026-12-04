use crate::model::Language;
use anyhow::{Context, Result, ensure};
use std::{
    fs::OpenOptions,
    hash::{DefaultHasher, Hasher},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const COOKIE_FILE_LIMIT: u64 = 8 * 1024 * 1024;
const MUSIC_API: &str = "/youtubei/v1/";

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Session {
    #[default]
    Guest,
    Firefox,
    CookieFile(PathBuf),
}

impl Session {
    pub fn label(&self, language: Language) -> &'static str {
        match self {
            Self::Guest => language.text("Гость", "Guest"),
            Self::Firefox => "Firefox",
            Self::CookieFile(_) => language.text("Файл cookies", "Cookie file"),
        }
    }

    pub fn temporary_cookies(&self, language: Language) -> Result<Option<PrivateCookies>> {
        match self {
            Self::CookieFile(path) => PrivateCookies::read(path, language).map(Some),
            _ => Ok(None),
        }
    }
}

pub struct PrivateCookies {
    file: NamedTempFile,
    revision: u64,
}

impl PrivateCookies {
    fn read(path: &Path, language: Language) -> Result<Self> {
        let open_error = language.text(
            "Не удалось прочитать файл cookies",
            "Could not read the cookie file",
        );
        let input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .with_context(|| open_error)?;
        ensure!(
            input.metadata().with_context(|| open_error)?.is_file(),
            "{open_error}"
        );
        let mut bytes = Vec::new();
        input
            .take(COOKIE_FILE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .with_context(|| open_error)?;
        ensure!(
            bytes.len() as u64 <= COOKIE_FILE_LIMIT,
            "{}",
            language.text(
                "Файл cookies слишком большой",
                "The cookie file is too large"
            )
        );
        let content = std::str::from_utf8(&bytes).map_err(|_| {
            anyhow::anyhow!(
                "{}",
                language.text(
                    "Нужен файл cookies формата Netscape",
                    "A Netscape cookie file is required"
                )
            )
        })?;
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let content = filter_cookies(content, seconds).ok_or_else(|| {
            anyhow::anyhow!(
                "{}",
                language.text(
                    "В файле Netscape нет действующей сессии YouTube Music",
                    "The Netscape cookie file has no active YouTube Music session",
                )
            )
        })?;
        let temp_error = language.text(
            "Не удалось подготовить временные cookies",
            "Could not prepare temporary cookies",
        );
        let mut file = NamedTempFile::new().with_context(|| temp_error)?;
        file.write_all(content.as_bytes())
            .with_context(|| temp_error)?;
        let mut hasher = DefaultHasher::new();
        hasher.write(content.as_bytes());
        Ok(Self {
            file,
            revision: hasher.finish(),
        })
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

fn filter_cookies(content: &str, now: u64) -> Option<String> {
    let mut filtered = "# Netscape HTTP Cookie File\n".to_owned();
    let mut has_session = false;
    for line in content.trim_start_matches('\u{feff}').lines() {
        let scope = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let mut fields = scope.split('\t');
        let [
            Some(domain),
            Some(subdomains),
            Some(path),
            Some("TRUE"),
            Some(expires),
            Some(name),
            Some(value),
            None,
        ] = std::array::from_fn(|_| fields.next())
        else {
            continue;
        };
        let host = domain.trim_start_matches('.').to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "youtube.com" | "music.youtube.com" | "www.youtube.com"
        ) || !matches!(subdomains, "TRUE" | "FALSE")
            || (subdomains == "TRUE") != domain.starts_with('.')
            || !path.starts_with('/')
            || !path.bytes().all(|byte| byte.is_ascii_graphic())
            || !expires
                .parse::<u64>()
                .is_ok_and(|seconds| seconds == 0 || seconds > now)
            || name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && !b";,\\\"".contains(&byte))
        {
            continue;
        }
        let account_host =
            host == "music.youtube.com" || (host == "youtube.com" && subdomains == "TRUE");
        let account_path = MUSIC_API == path
            || MUSIC_API
                .strip_prefix(path)
                .is_some_and(|rest| path.ends_with('/') || rest.starts_with('/'));
        if account_host
            && account_path
            && !value.is_empty()
            && matches!(name, "SAPISID" | "__Secure-3PAPISID")
        {
            has_session = true;
        }
        filtered.push_str(line);
        filtered.push('\n');
    }
    has_session.then_some(filtered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn validates_and_copies_only_relevant_unexpired_cookies() -> Result<()> {
        let original = NamedTempFile::new()?;
        let content = concat!(
            "\u{feff}# Netscape HTTP Cookie File\r\n",
            "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tfixture\r\n",
            ".example.com\tTRUE\t/\tTRUE\t0\tunrelated\tprivate\r\n",
            ".youtube.com\tTRUE\t/\tTRUE\t1\texpired\told\r\n",
        );
        fs::write(original.path(), content)?;
        let session = Session::CookieFile(original.path().into());
        let temporary = session.temporary_cookies(Language::default())?.unwrap();
        assert_ne!(temporary.path(), original.path());
        assert_eq!(
            fs::metadata(temporary.path())?.permissions().mode() & 0o777,
            0o600
        );
        let filtered = fs::read_to_string(temporary.path())?;
        assert!(filtered.contains("#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tfixture"));
        assert!(!filtered.contains("unrelated") && !filtered.contains("expired"));
        assert_eq!(fs::read_to_string(original.path())?, content);
        fs::write(original.path(), content.replace("fixture", "another"))?;
        let changed = session.temporary_cookies(Language::default())?.unwrap();
        assert_ne!(temporary.revision(), changed.revision());
        fs::write(original.path(), "wrong format")?;
        assert!(session.temporary_cookies(Language::default()).is_err());
        Ok(())
    }

    #[test]
    fn a_cookie_must_cover_the_music_api_not_just_the_account_endpoint() {
        assert!(
            filter_cookies(
                ".youtube.com\tTRUE\t/youtubei/v1/account\tTRUE\t0\tSAPISID\tfixture\n",
                1,
            )
            .is_none()
        );
    }

    #[test]
    fn legacy_firefox_and_cookie_file_paths_round_trip() -> Result<()> {
        let mut config: crate::model::Config = serde_json::from_str(r#"{"firefox":true}"#)?;
        assert_eq!(config.session(), Session::Firefox);
        let session = Session::CookieFile("/tmp/test with spaces.txt".into());
        config.set_session(session.clone());
        assert!(!config.firefox);
        let restored: crate::model::Config = serde_json::from_slice(&serde_json::to_vec(&config)?)?;
        assert_eq!(restored.session(), session);
        config.set_session(Session::Guest);
        assert!(!config.authenticated());
        assert!(config.cookie_file.is_none());
        Ok(())
    }
}
