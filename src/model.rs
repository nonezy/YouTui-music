use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU16,
    path::PathBuf,
};

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub aid: String,
    pub cover: String,
    pub seconds: u64,
}
impl Item {
    pub fn group(kind: &str, id: &str, title: &str) -> Self {
        Self {
            kind: kind.into(),
            id: id.into(),
            title: title.into(),
            ..Default::default()
        }
    }
}

pub fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QueueEntryId(u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QueueEntry {
    #[serde(default)]
    pub entry_id: QueueEntryId,
    #[serde(flatten)]
    pub track: Item,
}

impl std::ops::Deref for QueueEntry {
    type Target = Item;
    fn deref(&self) -> &Item {
        &self.track
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackRequest {
    pub serial: u64,
    pub entry_id: QueueEntryId,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub track: Item,
    pub format: String,
    pub dir: PathBuf,
    pub status: String,
    pub path: Option<PathBuf>,
    pub error: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub queue: Vec<QueueEntry>,
    pub current_entry_id: Option<QueueEntryId>,
    last_entry_id: u64,
    pub history: Vec<Item>,
    pub recent_playlists: Vec<Item>,
    pub reactions: BTreeMap<String, (i8, Item)>,
    pub lists: BTreeMap<String, Vec<Item>>,
    pub jobs: Vec<Job>,
    pub current: Option<Item>,
}
impl Library {
    fn next_entry_id(&mut self) -> QueueEntryId {
        self.last_entry_id += 1;
        QueueEntryId(self.last_entry_id)
    }

    pub fn entry(&mut self, track: Item) -> QueueEntry {
        QueueEntry {
            entry_id: self.next_entry_id(),
            track,
        }
    }

    pub fn enqueue(&mut self, track: Item) {
        let entry = self.entry(track);
        self.queue.push(entry);
    }

    fn migrate_queue_ids(&mut self) {
        self.last_entry_id = self
            .queue
            .iter()
            .map(|entry| entry.entry_id.0)
            .chain(self.current_entry_id.map(|id| id.0))
            .fold(self.last_entry_id, u64::max);
        if self.current.is_none() {
            self.current_entry_id = None;
        } else if self.current_entry_id.is_none_or(|id| id.0 == 0) {
            self.current_entry_id = Some(self.next_entry_id());
        }
        let mut used = std::collections::HashSet::new();
        if let Some(id) = self.current_entry_id {
            used.insert(id);
        }
        for index in 0..self.queue.len() {
            let id = self.queue[index].entry_id;
            if id.0 == 0 || !used.insert(id) {
                self.queue[index].entry_id = self.next_entry_id();
            }
        }
    }

    pub fn react(&mut self, t: Item, v: i8) {
        if self.reactions.get(&t.id).is_some_and(|x| x.0 == v) {
            self.reactions.remove(&t.id);
        } else {
            self.reactions.insert(t.id.clone(), (v, t));
        }
    }
    pub fn add_to(&mut self, name: &str, t: Item) {
        if let Some(list) = self.lists.get_mut(name)
            && !list.iter().any(|x| x.id == t.id)
        {
            list.push(t);
        }
    }
    pub fn record_playlist(&mut self, playlist: Item) {
        self.recent_playlists
            .retain(|item| item.id != playlist.id || item.kind != playlist.kind);
        self.recent_playlists.insert(0, playlist);
        self.recent_playlists.truncate(20);
    }
    pub fn record(&mut self, t: Item) {
        self.history.retain(|x| x.id != t.id);
        self.history.insert(0, t);
        self.history.truncate(500)
    }
}
pub fn xdg(var: &str, default: &str) -> PathBuf {
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(default))
        .join("music-ui")
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverMode {
    #[default]
    Hd,
    Pixel,
}

impl CoverMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hd => "HD",
            Self::Pixel => "Pixelation",
        }
    }
    pub fn toggle(self) -> Self {
        match self {
            Self::Hd => Self::Pixel,
            Self::Pixel => Self::Hd,
        }
    }
}

#[derive(Deserialize)]
pub struct Artwork {
    #[serde(flatten)]
    pub thumbnail: ArtworkImage,
    pub fit: Option<ArtworkImage>,
}

#[derive(Deserialize)]
pub struct ArtworkImage {
    pub png: String,
    pub pixel_png: String,
    pub pixels: Vec<[u8; 3]>,
}

impl Artwork {
    pub const SIZE: usize = 96;

    pub fn valid(&self) -> bool {
        self.thumbnail.valid() && self.fit.as_ref().is_none_or(ArtworkImage::valid)
    }

    pub fn image(&self, fitted: bool) -> &ArtworkImage {
        if fitted {
            self.fit.as_ref().unwrap_or(&self.thumbnail)
        } else {
            &self.thumbnail
        }
    }
}

impl ArtworkImage {
    fn valid(&self) -> bool {
        self.pixels.len() == Artwork::SIZE * Artwork::SIZE
            && [&self.png, &self.pixel_png].iter().all(|png| {
                !png.is_empty()
                    && png
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
            })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Russian,
    English,
}

impl Language {
    pub const fn text<'a>(self, ru: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Russian => ru,
            Self::English => en,
        }
    }

    pub const fn code(self) -> &'static str {
        self.text("ru", "en")
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Russian => Self::English,
            Self::English => Self::Russian,
        }
    }

    pub fn job_status(self, status: &str) -> &str {
        match status {
            "Ожидает" => self.text("Ожидает", "Queued"),
            "Загружается" => self.text("Загружается", "Downloading"),
            "Готово" => self.text("Готово", "Done"),
            "Ошибка" => self.text("Ошибка", "Failed"),
            "Отменено" => self.text("Отменено", "Cancelled"),
            "Файл отсутствует" => self.text("Файл отсутствует", "File missing"),
            _ => status,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub volume: u8,
    pub language: Language,
    pub audio_device: String,
    pub firefox: bool,
    pub cookie_file: Option<PathBuf>,
    pub dir: PathBuf,
    pub format: String,
    pub cover_mode: CoverMode,
    pub proxy: ProxyConfig,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            dir: xdg("XDG_DATA_HOME", ".local/share").join("audio"),
            format: "original".into(),
            cover_mode: CoverMode::Hd,
            volume: 100,
            language: Language::default(),
            audio_device: "auto".into(),
            firefox: false,
            cookie_file: None,
            proxy: ProxyConfig::default(),
        }
    }
}

impl Config {
    pub fn session(&self) -> crate::session::Session {
        use crate::session::Session;
        match &self.cookie_file {
            Some(path) => Session::CookieFile(path.clone()),
            None if self.firefox => Session::Firefox,
            None => Session::Guest,
        }
    }

    pub fn set_session(&mut self, session: crate::session::Session) {
        use crate::session::Session;
        self.firefox = session == Session::Firefox;
        self.cookie_file = match session {
            Session::CookieFile(path) => Some(path),
            _ => None,
        };
    }

    pub fn authenticated(&self) -> bool {
        self.firefox || self.cookie_file.is_some()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyProtocol {
    #[default]
    Http,
    Https,
    Socks5,
    Socks5h,
}

impl ProxyProtocol {
    const ALL: [Self; 4] = [Self::Http, Self::Https, Self::Socks5, Self::Socks5h];

    fn scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5",
            Self::Socks5h => "socks5h",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
            Self::Socks5 => "SOCKS5",
            Self::Socks5h => "SOCKS5h",
        }
    }

    pub fn cycle(self, backward: bool) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&protocol| protocol == self)
            .unwrap();
        let step = if backward { Self::ALL.len() - 1 } else { 1 };
        Self::ALL[(index + step) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub protocol: ProxyProtocol,
    pub ip: IpAddr,
    pub port: NonZeroU16,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: ProxyProtocol::default(),
            ip: Ipv4Addr::LOCALHOST.into(),
            port: NonZeroU16::new(8080).unwrap(),
        }
    }
}

impl ProxyConfig {
    pub fn url(&self) -> Option<String> {
        self.enabled.then(|| {
            format!(
                "{}://{}",
                self.protocol.scheme(),
                SocketAddr::new(self.ip, self.port.get()),
            )
        })
    }
}

pub struct Store {
    db: Connection,
    _lock: std::fs::File,
}
impl Store {
    pub fn open(dir: PathBuf, language: Language) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("library.lock"))?;
        lock.try_lock().context(language.text(
            "Медиатека уже открыта другим экземпляром",
            "Another instance is already using the library",
        ))?;
        let db = Connection::open(dir.join("library.sqlite"))?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS library(id INTEGER PRIMARY KEY, content TEXT NOT NULL)")?;
        Ok(Self { db, _lock: lock })
    }
    pub fn load(&self) -> Result<Library> {
        use rusqlite::OptionalExtension;
        let row: Option<String> = self
            .db
            .query_row("SELECT content FROM library WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let mut library: Library = match row {
            Some(v) => serde_json::from_str(&v)?,
            None => Library::default(),
        };
        library.migrate_queue_ids();
        Ok(library)
    }
    pub fn save(&self, l: &Library) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO library VALUES(1,?1)",
            [serde_json::to_string(l)?],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_queue_and_preserves_distinct_ids_across_reloads() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::open(directory.path().to_owned(), Language::Russian)?;
        let track = Item::group("song", "abcdefghijk", "Same track");
        let legacy = serde_json::json!({"queue":[track,track],"current":track});
        store
            .db
            .execute("INSERT INTO library VALUES (1,?1)", [legacy.to_string()])?;
        let mut library = store.load()?;
        let first = library.queue[0].entry_id;
        let second = library.queue[1].entry_id;
        assert_ne!(first, second);
        assert_ne!(Some(first), library.current_entry_id);
        assert_ne!(Some(second), library.current_entry_id);
        library.queue.swap(0, 1);
        store.save(&library)?;
        let mut restored = store.load()?;
        assert_eq!(restored.queue[0].entry_id, second);
        assert_eq!(restored.queue[1].entry_id, first);
        restored.queue.clear();
        restored.enqueue(track);
        assert_ne!(restored.queue[0].entry_id, first);
        assert_ne!(restored.queue[0].entry_id, second);
        Ok(())
    }
}
