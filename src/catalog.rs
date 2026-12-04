use crate::{
    backend::{Event, route},
    model::{Artwork, Item, xdg},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender, SyncSender, TrySendError},
    },
    thread,
};

#[derive(Clone, Debug, Deserialize)]
pub struct Metadata {
    id: String,
    title: String,
    artist: String,
    cover: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CatalogItem {
    #[serde(rename = "song")]
    Track {
        #[serde(flatten)]
        metadata: Metadata,
        aid: String,
        seconds: u64,
    },
    Album(Metadata),
    Artist(Metadata),
    Playlist(Metadata),
}

impl CatalogItem {
    pub fn view(&self) -> Item {
        let (kind, metadata, aid, seconds) = match self {
            Self::Track {
                metadata,
                aid,
                seconds,
            } => ("song", metadata, aid.as_str(), *seconds),
            Self::Album(metadata) => ("album", metadata, "", 0),
            Self::Artist(metadata) => ("artist", metadata, "", 0),
            Self::Playlist(metadata) => ("playlist", metadata, "", 0),
        };
        Item {
            kind: kind.into(),
            id: metadata.id.clone(),
            title: metadata.title.clone(),
            artist: metadata.artist.clone(),
            aid: aid.into(),
            cover: metadata.cover.clone(),
            seconds,
        }
    }

    pub fn browse_target(&self) -> Option<BrowseTarget> {
        match self {
            Self::Track { .. } => None,
            Self::Album(metadata) => Some(BrowseTarget::Album(metadata.id.clone())),
            Self::Artist(metadata) => Some(BrowseTarget::Artist(metadata.id.clone())),
            Self::Playlist(metadata) => Some(BrowseTarget::Playlist(metadata.id.clone())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseTarget {
    Album(String),
    Artist(String),
    Playlist(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFilter {
    Tracks,
    Albums,
    Artists,
    Playlists,
}

impl SearchFilter {
    pub const ALL: [Self; 4] = [Self::Tracks, Self::Albums, Self::Artists, Self::Playlists];
    fn protocol_name(self) -> &'static str {
        match self {
            Self::Tracks => "songs",
            Self::Albums => "albums",
            Self::Artists => "artists",
            Self::Playlists => "playlists",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Home,
    Search { query: String, filter: SearchFilter },
    Browse(BrowseTarget),
    Library,
}

impl Target {
    fn protocol_args(&self) -> (&'static str, &str, &str) {
        match self {
            Self::Home => ("home", "", ""),
            Self::Search { query, filter } => ("search", query, filter.protocol_name()),
            Self::Browse(BrowseTarget::Artist(id)) => ("artist", id, ""),
            Self::Browse(BrowseTarget::Album(id)) => ("album", id, ""),
            Self::Browse(BrowseTarget::Playlist(id)) => ("playlist", id, ""),
            Self::Library => ("library", "", ""),
        }
    }
}

#[derive(Deserialize)]
pub struct HomeShelf {
    pub title: String,
    pub items: Vec<CatalogItem>,
}

pub struct CatalogResponse {
    pub id: u64,
    pub target: Target,
    pub result: Result<Vec<CatalogItem>, String>,
}

enum Request {
    Page {
        id: u64,
        target: Target,
        firefox: bool,
    },
    Login,
    Art(String),
}

impl Request {
    fn execute(self) -> Event {
        match self {
            Self::Page {
                id,
                target,
                firefox,
            } => {
                let (op, key, filter) = target.protocol_args();
                if target == Target::Home {
                    let result = rpc(op, key, filter, firefox)
                        .and_then(|rows| {
                            serde_json::from_value(rows)
                                .context("Не удалось прочитать разделы главной")
                        })
                        .map_err(|error| error.to_string());
                    return Event::Home(id, result);
                }
                let result = rpc(op, key, filter, firefox)
                    .and_then(|rows| {
                        serde_json::from_value(rows)
                            .context("Не удалось прочитать типы записей каталога")
                    })
                    .map_err(|error| error.to_string());
                Event::Catalog(CatalogResponse { id, target, result })
            }
            Self::Login => {
                let result = rpc("login", "", "", true).and_then(|rows| {
                    rows[0]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .context("Аккаунт не подтверждён")
                });
                Event::Login(result.map_err(|error| error.to_string()))
            }
            Self::Art(url) => {
                let cache = xdg("XDG_CACHE_HOME", ".cache");
                let artwork = rpc("cover", &url, &cache.to_string_lossy(), false)
                    .ok()
                    .and_then(|data| serde_json::from_value::<Artwork>(data).ok())
                    .filter(Artwork::valid);
                Event::Art(url, artwork)
            }
        }
    }

    fn unavailable(self, message: String) -> Event {
        match self {
            Self::Page {
                id,
                target: Target::Home,
                ..
            } => Event::Home(id, Err(message)),
            Self::Page { id, target, .. } => Event::Catalog(CatalogResponse {
                id,
                target,
                result: Err(message),
            }),
            Self::Login => Event::Login(Err(message)),
            Self::Art(url) => Event::Art(url, None),
        }
    }
}

pub struct Client {
    pages: SyncSender<Request>,
    artwork: SyncSender<Request>,
    events: Sender<Event>,
}

impl Client {
    pub fn spawn(events: Sender<Event>) -> Self {
        Self {
            pages: spawn_workers("ytm-catalog", 1, 16, events.clone()),
            artwork: spawn_workers("ytm-artwork", 4, 4, events.clone()),
            events,
        }
    }

    pub fn request(&self, id: u64, target: Target, firefox: bool) {
        self.submit(
            &self.pages,
            Request::Page {
                id,
                target,
                firefox,
            },
        );
    }

    pub fn login(&self) {
        self.submit(&self.pages, Request::Login);
    }
    pub fn cover(&self, url: String) {
        self.submit(&self.artwork, Request::Art(url));
    }

    fn submit(&self, channel: &SyncSender<Request>, request: Request) {
        let (request, message) = match channel.try_send(request) {
            Ok(()) => return,
            Err(TrySendError::Full(request)) => (
                request,
                "Очередь запросов каталога занята. Повторите запрос.",
            ),
            Err(TrySendError::Disconnected(request)) => {
                (request, "Обработчик каталога недоступен.")
            }
        };
        let _ = self.events.send(request.unavailable(message.into()));
    }
}

fn spawn_workers(
    name: &str,
    workers: usize,
    capacity: usize,
    events: Sender<Event>,
) -> SyncSender<Request> {
    let (sender, requests) = mpsc::sync_channel::<Request>(capacity);
    let requests = Arc::new(Mutex::new(requests));
    // Artwork runs separately so thumbnail IO never holds up browsing.
    for _ in 0..workers {
        let requests = requests.clone();
        let events = events.clone();
        let _ = thread::Builder::new().name(name.into()).spawn(move || {
            loop {
                let request = requests.lock().unwrap().recv();
                let Ok(request) = request else { break };
                if events.send(request.execute()).is_err() {
                    break;
                }
            }
        });
    }
    sender
}

pub fn python() -> PathBuf {
    std::env::var_os("MUSIC_UI_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let v = Path::new(env!("CARGO_MANIFEST_DIR")).join(".venv/bin/python");
            if v.exists() { v } else { "python3".into() }
        })
}
fn rpc(op: &str, key: &str, filter: &str, firefox: bool) -> Result<Value> {
    let mut child = route(&mut Command::new("timeout"))
        .arg("30")
        .arg(python())
        .args(["-c", include_str!("catalog.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Запуск каталога")?;
    serde_json::to_writer(
        child.stdin.take().unwrap(),
        &json!({"v":1,"op":op,"key":key,"filter":filter,"firefox":firefox}),
    )?;
    let out = child.wait_with_output()?;
    ensure!(
        out.status.code() != Some(124),
        "Каталог YouTube Music не ответил за 30 секунд."
    );
    ensure!(
        out.status.success(),
        "Не удалось выполнить запрос к каталогу ({})",
        out.status
    );
    let v: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(v["v"] == 1, "Версия каталога");
    if let Some(e) = v["error"].as_str() {
        bail!("{e}")
    }
    Ok(v["rows"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_each_catalog_type_and_routes_browse_to_matching_endpoint() -> Result<()> {
        let rows = ["song", "album", "artist", "playlist"].map(|kind| json!({
            "kind":kind,"id":"fixture","title":"Title","artist":"Artist","cover":"","aid":"UCfixture","seconds":42,
        }));
        let items: Vec<CatalogItem> = serde_json::from_value(json!(rows))?;
        assert!(matches!(&items[0], CatalogItem::Track { seconds: 42, .. }));
        assert!(items[0].browse_target().is_none());
        assert_eq!(items[0].view().aid, "UCfixture");
        for (item, endpoint) in items[1..].iter().zip(["album", "artist", "playlist"]) {
            let target = Target::Browse(item.browse_target().unwrap());
            assert_eq!(target.protocol_args(), (endpoint, "fixture", ""));
            assert_eq!(item.view().kind, endpoint);
        }
        Ok(())
    }
}
