use crate::{
    backend::{self, Event, WriteOp},
    catalog::{self, BrowseTarget, CatalogItem, CatalogResponse, HomeShelf, SearchFilter, Target},
    model::*,
    session::Session,
    spectrum::BARS,
    updates,
};
use crossterm::event::{KeyCode as K, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct ArtworkRetry {
    failures: usize,
    next_attempt: Option<Instant>,
}

impl ArtworkRetry {
    const DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];

    fn failed(&mut self, now: Instant) {
        self.next_attempt = Self::DELAYS.get(self.failures).map(|delay| now + *delay);
        self.failures += 1;
    }

    fn due(&self, now: Instant) -> bool {
        self.next_attempt.is_some_and(|attempt| now >= attempt)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MpvEntry {
    generation: u64,
    id: i64,
}

impl MpvEntry {
    fn from_message(message: &Value, entry: &Value) -> Option<Self> {
        Some(Self {
            generation: message["player_generation"].as_u64().unwrap_or_default(),
            id: entry["playlist_entry_id"].as_i64()?,
        })
    }
}

#[derive(Default)]
enum MpvLoad {
    #[default]
    Idle,
    Awaiting(Vec<Value>),
    Active(MpvEntry),
}

#[derive(Clone, Copy)]
enum SliderKind {
    Volume { initial: u8 },
    Seek,
}

struct SliderDrag {
    kind: SliderKind,
    rail: Rect,
    column: u16,
    last_seek: Option<(u16, Instant)>,
}

const PLAYBACK_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
const RADIO_HISTORY_SIZE: usize = 50;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Control {
    Settings,
    Back,
    Wave,
    Tab(usize),
    List,
    Search,
    Filter(usize),
    Prev,
    Pause,
    Next,
    Seek,
    Volume,
    HomeShelf(usize),
    Expand,
    Download,
    Like,
    Dislike,
    Add,
    Artist,
    Create,
    PlayAll,
    QueueAll,
}
#[derive(Clone)]
pub struct Page {
    pub item: Item,
    rows: Vec<CatalogItem>,
    request: Option<(BrowseTarget, u64)>,
    pub pos: usize,
    pub error: String,
    pub busy: bool,
    return_to_player: bool,
}
pub enum Dialog {
    Help,
    Settings,
    Account(usize),
    Proxy(ProxyEditor),
    AudioDevices(Vec<AudioDevice>, usize),
    Text(TextInput, String),
    Choose(Item, usize, HashSet<String>),
    Deps(String),
}

#[derive(Clone, Copy)]
pub struct ProxyEditor {
    pub config: ProxyConfig,
    pub selected: usize,
}

#[derive(Clone, Copy)]
pub enum ProxyField {
    Ip,
    Port,
}

impl ProxyField {
    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Ip => language.text("IP-адрес прокси", "Proxy IP address"),
            Self::Port => language.text("Порт прокси", "Proxy port"),
        }
    }

    fn value(self, config: ProxyConfig) -> String {
        match self {
            Self::Ip => config.ip.to_string(),
            Self::Port => config.port.to_string(),
        }
    }

    fn apply(
        self,
        config: &mut ProxyConfig,
        value: &str,
        language: Language,
    ) -> Result<(), &'static str> {
        match self {
            Self::Ip => {
                let ip = value
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .unwrap_or(value);
                config.ip = ip.parse().map_err(|_| {
                    language.text(
                        "Введите IP-адрес IPv4 или IPv6",
                        "Enter an IPv4 or IPv6 address",
                    )
                })?;
            }
            Self::Port => {
                config.port = value.parse().map_err(|_| {
                    language.text("Введите порт от 1 до 65535", "Enter a port from 1 to 65535")
                })?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAction {
    Row(usize),
    Apply,
    Dismiss,
}
pub enum TextInput {
    Search,
    DownloadDirectory,
    NewPlaylist,
    RenamePlaylist { original: String },
    CookieFile,
    Proxy(ProxyEditor, ProxyField),
}
impl TextInput {
    pub fn label(&self, language: Language) -> &'static str {
        match self {
            Self::Search => language.text("Поиск", "Search"),
            Self::DownloadDirectory => language.text("Папка загрузок", "Download folder"),
            Self::NewPlaylist => language.text("Новый плейлист", "New playlist"),
            Self::RenamePlaylist { .. } => language.text("Переименовать", "Rename"),
            Self::CookieFile => language.text("Файл cookies", "Cookie file"),
            Self::Proxy(_, field) => field.label(language),
        }
    }
}
#[derive(serde::Deserialize)]
pub struct AudioDevice {
    pub name: String,
    pub description: String,
}
#[derive(Default)]
enum UpdateStatus<T> {
    #[default]
    Idle,
    Working,
    Finished(Result<T, updates::Error>),
}

pub struct App {
    pub lib: Library,
    pub cfg: Config,
    pub tab: usize,
    pub expanded: bool,
    pub pages: Vec<Page>,
    pub pos: [usize; 4],
    pub qpos: usize,
    pub focus: Control,
    show_button_focus: bool,
    focus_is_fallback: bool,
    pub hits: Vec<(Control, Rect, Option<usize>)>,
    pub dialog: Option<Dialog>,
    pub dialog_hits: Vec<(DialogAction, Rect)>,
    pub setting: usize,
    release_status: UpdateStatus<Option<String>>,
    launcher_status: UpdateStatus<()>,
    install_status: UpdateStatus<()>,
    login_req: Option<u64>,
    home: Vec<HomeShelf>,
    pub home_active: Option<usize>,
    account_playlists: Vec<CatalogItem>,
    pub library_state: String,
    library_req: u64,
    results: Vec<CatalogItem>,
    pub query: String,
    pub filter: usize,
    pub search_state: String,
    pub home_state: String,
    pub notice: String,
    pub paused: bool,
    pub playing: bool,
    playback_pid: Option<u32>,
    pub spectrum: [u8; BARS],
    pub spectrum_area: Option<Rect>,
    pub position: f64,
    pub duration: f64,
    slider_drag: Option<SliderDrag>,
    seek_preview: Option<(f64, Instant)>,
    pub arts: HashMap<String, Artwork>,
    pub native_art: bool,
    pub cell_size: crate::graphics::CellSize,
    pub art_placements: Vec<crate::graphics::Placement>,
    pub fetching: HashSet<String>,
    pub visible_art: HashSet<String>,
    art_retries: HashMap<String, ArtworkRetry>,
    pub tx: Sender<Event>,
    pub ipc: Sender<Value>,
    pub store: Sender<WriteOp>,
    pub worker: Option<(usize, Arc<AtomicBool>, thread::JoinHandle<()>)>,
    seq: u64,
    home_req: u64,
    search_req: u64,
    catalog: catalog::Client,
    radio_req: Option<(u64, QueueEntryId)>,
    play_req: Option<PlaybackRequest>,
    playback_serial: Arc<AtomicU64>,
    pub pending: bool,
    mpv_load: MpvLoad,
    request_session: Session,
    playback_files: Vec<PathBuf>,
    playback_retries: usize,
    playback_retry_at: Option<Instant>,
    resume: Option<(f64, bool)>,
    past: Vec<QueueEntry>,
    pub quit: bool,
}
pub const FILTERS: [(&str, &str); 4] = [
    ("Треки", "Tracks"),
    ("Альбомы", "Albums"),
    ("Артисты", "Artists"),
    ("Плейлисты", "Playlists"),
];
const PROXY_SETTING: usize = 6;
const LANGUAGE_SETTING: usize = 7;
pub(crate) const CHECK_UPDATE_SETTING: usize = 8;
pub(crate) const INSTALL_UPDATE_SETTING: usize = 9;
pub(crate) const UPDATE_LAUNCHER_SETTING: usize = 10;
const MENU_EFFECTS_SETTING: usize = 11;
const PROXY_SAVE_ROW: usize = 4;
impl App {
    pub fn new(
        lib: Library,
        cfg: Config,
        tx: Sender<Event>,
        ipc: Sender<Value>,
        store: Sender<WriteOp>,
        playback_serial: Arc<AtomicU64>,
    ) -> Self {
        let catalog = catalog::Client::spawn(tx.clone());
        let language = cfg.language;
        Self {
            lib,
            cfg,
            tx,
            ipc,
            store,
            tab: 0,
            expanded: false,
            pages: vec![],
            pos: [0; 4],
            qpos: 0,
            focus: Control::List,
            show_button_focus: true,
            focus_is_fallback: false,
            hits: vec![],
            dialog: None,
            dialog_hits: vec![],
            setting: 0,
            release_status: UpdateStatus::Idle,
            launcher_status: UpdateStatus::Idle,
            install_status: UpdateStatus::Idle,
            login_req: None,
            home: vec![],
            home_active: Some(0),
            account_playlists: vec![],
            library_state: String::new(),
            library_req: 0,
            results: vec![],
            query: String::new(),
            filter: 0,
            search_state: language
                .text("Введите запрос клавишей /", "Press / to search")
                .into(),
            home_state: String::new(),
            notice: String::new(),
            paused: false,
            playing: false,
            playback_pid: None,
            spectrum: [0; BARS],
            spectrum_area: None,
            position: 0.,
            duration: 0.,
            slider_drag: None,
            seek_preview: None,
            arts: HashMap::new(),
            native_art: false,
            cell_size: crate::graphics::CellSize::default(),
            art_placements: Vec::new(),
            fetching: HashSet::new(),
            visible_art: HashSet::new(),
            art_retries: HashMap::new(),
            worker: None,
            seq: 0,
            home_req: 0,
            search_req: 0,
            catalog,
            radio_req: None,
            play_req: None,
            playback_serial,
            pending: false,
            mpv_load: MpvLoad::Idle,
            request_session: Session::Guest,
            playback_files: vec![],
            playback_retries: 0,
            playback_retry_at: None,
            resume: None,
            past: vec![],
            quit: false,
        }
    }
    fn id(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    pub fn t(&self, ru: &'static str, en: &'static str) -> &'static str {
        self.cfg.language.text(ru, en)
    }

    pub fn check_updates(&mut self) {
        if matches!(self.release_status, UpdateStatus::Working) {
            return;
        }
        self.release_status = UpdateStatus::Working;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::ReleaseChecked(updates::check()));
        });
    }

    fn update_launcher(&mut self) {
        if matches!(self.launcher_status, UpdateStatus::Working) {
            return;
        }
        self.launcher_status = UpdateStatus::Working;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::LauncherUpdated(updates::update_launcher()));
        });
    }

    fn install_update(&mut self) {
        if matches!(self.install_status, UpdateStatus::Working) {
            return;
        }
        let Some(tag) = self.available_update().map(str::to_owned) else {
            self.check_updates();
            return;
        };
        self.install_status = UpdateStatus::Working;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::InstallFinished(updates::open_install_terminal(&tag)));
        });
    }

    pub fn available_update(&self) -> Option<&str> {
        match &self.release_status {
            UpdateStatus::Finished(Ok(Some(tag))) => Some(tag),
            _ => None,
        }
    }

    pub fn release_message(&self) -> String {
        let version = updates::VERSION;
        match &self.release_status {
            UpdateStatus::Idle => format!("YouTui-music v{version}"),
            UpdateStatus::Working => self
                .t("Проверяем релизы GitHub…", "Checking GitHub releases…")
                .into(),
            UpdateStatus::Finished(Ok(Some(tag))) => {
                let available = self.t("Доступна", "Available");
                format!("v{version} · {available} {tag}")
            }
            UpdateStatus::Finished(Ok(None)) => {
                let current = self.t("Актуальная версия", "Up to date");
                format!("{current} · v{version}")
            }
            UpdateStatus::Finished(Err(error)) => error.message(self.cfg.language).into(),
        }
    }

    pub fn launcher_message(&self) -> &'static str {
        match self.launcher_status {
            UpdateStatus::Idle => "",
            UpdateStatus::Working => self.t("Обновляем лаунчер…", "Updating the launcher…"),
            UpdateStatus::Finished(Ok(())) => self.t("Лаунчер обновлён", "Launcher updated"),
            UpdateStatus::Finished(Err(error)) => error.message(self.cfg.language),
        }
    }

    pub fn install_message(&self) -> &'static str {
        match self.install_status {
            UpdateStatus::Idle if self.available_update().is_some() => self.t(
                "Enter откроет окно установки",
                "Press Enter to open the installer",
            ),
            UpdateStatus::Idle => "",
            UpdateStatus::Working => self.t(
                "Подтвердите установку в новом окне",
                "Confirm the update in the new window",
            ),
            UpdateStatus::Finished(Ok(())) => self.t(
                "После установки перезапустите плеер",
                "After installing, restart the player",
            ),
            UpdateStatus::Finished(Err(error)) => error.message(self.cfg.language),
        }
    }

    pub fn item_title<'a>(&self, item: &'a Item) -> &'a str {
        match item.kind.as_str() {
            "likes" => self.t("Понравившиеся", "Liked Music"),
            "history" => self.t("История", "History"),
            _ => &item.title,
        }
    }
    pub fn save(&self) {
        let _ = self
            .store
            .send(WriteOp::Library(Box::new(self.lib.clone())));
    }
    fn config(&self) {
        let _ = self.store.send(WriteOp::Config(self.cfg.clone()));
    }
    fn request(&mut self, target: Target) -> u64 {
        let id = self.id();
        self.catalog
            .request(id, target, self.cfg.session(), self.cfg.language);
        id
    }
    fn set_volume(&mut self, value: u8) {
        self.cfg.volume = value.min(100);
        self.command(json!(["set_property", "volume", self.cfg.volume]));
    }

    fn volume(&mut self, delta: i16) {
        self.set_volume((i16::from(self.cfg.volume) + delta).clamp(0, 100) as u8);
        self.config();
    }

    pub fn refresh_account_playlists(&mut self) {
        if self.cfg.authenticated() {
            self.library_state = self
                .t(
                    "Загружаем плейлисты аккаунта…",
                    "Loading account playlists…",
                )
                .into();
            self.library_req = self.request(Target::Library);
        }
    }
    fn account_changed(&mut self, session: Session) {
        self.login_req = None;
        if self.radio_req.take().is_some() {
            self.notice.clear();
        }
        self.cfg.set_session(session);
        self.config();
        self.pages.clear();
        self.library_req = 0;
        self.library_state.clear();
        self.account_playlists.clear();
        self.home_active = Some(0);
        self.home.clear();
        self.load_home();
        self.refresh_account_playlists();
        if !self.query.is_empty() {
            self.search();
        }
    }

    pub fn logging_in(&self) -> bool {
        self.login_req.is_some()
    }

    fn begin_login(&mut self, session: Session) {
        let id = self.id();
        self.login_req = Some(id);
        self.notice = self
            .t(
                "Проверяем аккаунт YouTube Music…",
                "Checking the YouTube Music account…",
            )
            .into();
        self.catalog.login(id, session, self.cfg.language);
    }
    pub fn load_home(&mut self) {
        self.home_state = self
            .t("Загрузка подборок…", "Loading recommendations…")
            .into();
        self.home_req = self.request(Target::Home);
    }
    fn search(&mut self) {
        self.pages.clear();
        self.results.clear();
        self.pos[1] = 0;
        self.request_search();
    }

    fn request_search(&mut self) {
        self.search_state = self.t("Поиск…", "Searching…").into();
        self.search_req = self.request(Target::Search {
            query: self.query.clone(),
            filter: SearchFilter::ALL[self.filter],
        });
    }

    fn toggle_language(&mut self) {
        self.cfg.language = self.cfg.language.toggled();
        self.config();
        if !self.home_state.is_empty() {
            self.load_home();
        }
        if !self.library_state.is_empty() {
            self.refresh_account_playlists();
        }
        if self.query.is_empty() {
            self.search_state = self
                .t("Введите запрос клавишей /", "Press / to search")
                .into();
        } else if !self.search_state.is_empty() {
            self.request_search();
        }
        self.notice = self.t("Выбран русский язык", "English selected").into();
    }
    pub fn home_titles(&self) -> Vec<&str> {
        if self.home.is_empty() {
            vec![
                self.t("Недавние и Liked Music", "Recent and Liked Music"),
                self.t("Миксы YouTube Music", "YouTube Music mixes"),
            ]
        } else {
            self.home
                .iter()
                .map(|shelf| shelf.title_in(self.cfg.language))
                .collect()
        }
    }

    pub fn home_entries(&self) -> Vec<Item> {
        let Some(index) = self.home_active else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if index == 0 {
            if self.cfg.authenticated() {
                items.push(
                    self.account_playlists
                        .iter()
                        .map(CatalogItem::view)
                        .find(|entry| entry.id.trim_start_matches("VL") == "LM")
                        .unwrap_or_else(|| Item::group("playlist", "LM", "Liked Music")),
                );
            }
            items.extend(self.lib.recent_playlists.iter().cloned());
        }
        if let Some(shelf) = self.home.get(index) {
            items.extend(shelf.items.iter().map(CatalogItem::view));
        }
        let mut present = HashSet::new();
        items.retain(|entry| {
            present.insert((
                entry.kind.clone(),
                entry.id.trim_start_matches("VL").to_owned(),
            ))
        });
        items
    }

    pub fn rows(&self) -> Vec<Item> {
        if self.expanded {
            return self
                .lib
                .queue
                .iter()
                .map(|entry| entry.track.clone())
                .collect();
        }
        if let Some(p) = self.pages.last() {
            return match p.item.kind.as_str() {
                "likes" => self
                    .lib
                    .reactions
                    .values()
                    .filter(|x| x.0 == 1)
                    .map(|x| x.1.clone())
                    .collect(),
                "history" => self.lib.history.clone(),
                "local" => self.lib.lists.get(&p.item.id).cloned().unwrap_or_default(),
                _ => p.rows.iter().map(CatalogItem::view).collect(),
            };
        }
        match self.tab {
            0 => self
                .lib
                .history
                .iter()
                .take(4)
                .cloned()
                .chain(self.home_entries())
                .collect(),
            1 => self.results.iter().map(CatalogItem::view).collect(),
            2 => [
                Item::group("likes", "", self.t("Понравившиеся", "Liked Music")),
                Item::group("history", "", self.t("История", "History")),
            ]
            .into_iter()
            .chain(self.lib.lists.keys().map(|n| Item::group("local", n, n)))
            .chain(self.account_playlists.iter().map(CatalogItem::view))
            .collect(),
            _ => self.lib.jobs.iter().map(|j| j.track.clone()).collect(),
        }
    }
    pub fn index(&self) -> usize {
        if self.expanded {
            self.qpos
        } else if let Some(p) = self.pages.last() {
            p.pos
        } else {
            self.pos[self.tab]
        }
    }
    pub fn select(&mut self, n: usize) {
        let n = n.min(self.rows().len().saturating_sub(1));
        if self.expanded {
            self.qpos = n
        } else if let Some(p) = self.pages.last_mut() {
            p.pos = n
        } else {
            self.pos[self.tab] = n
        }
    }
    pub fn scroll(&mut self, x: u16, y: u16, down: bool) {
        if self.dialog.is_some() {
            if matches!(
                self.dialog,
                Some(
                    Dialog::Settings
                        | Dialog::Account(..)
                        | Dialog::Proxy(..)
                        | Dialog::AudioDevices(..)
                        | Dialog::Choose(..)
                )
            ) {
                self.dialog_key(if down { K::Down } else { K::Up });
            }
            return;
        }
        if self
            .hits
            .iter()
            .any(|(control, area, _)| *control == Control::Volume && area.contains((x, y).into()))
        {
            self.end_slider_drag();
            self.volume(if down { -1 } else { 1 });
            return;
        }
        let index = self.index();
        self.select(if down {
            index + 1
        } else {
            index.saturating_sub(1)
        });
    }
    pub fn selected(&self) -> Option<Item> {
        self.rows().get(self.index()).cloned()
    }
    fn action_track(&self) -> Option<Item> {
        if self.expanded {
            self.lib.current.clone()
        } else {
            self.selected()
                .filter(|x| x.kind == "song")
                .or_else(|| self.lib.current.clone())
        }
    }
    fn selected_catalog_item(&self) -> Option<CatalogItem> {
        if self.expanded {
            return None;
        }
        if let Some(page) = self.pages.last() {
            return page.rows.get(page.pos).cloned();
        }
        match self.tab {
            1 => self.results.get(self.pos[1]).cloned(),
            _ => None,
        }
    }

    fn open(&mut self, item: Item, target: Option<BrowseTarget>) {
        if item.kind == "song" {
            self.play_selected_track(item);
            return;
        }
        let return_to_player = self.expanded;
        self.expanded = false;
        let request = target.map(|target| {
            let id = self.request(Target::Browse(target.clone()));
            (target, id)
        });
        self.pages.push(Page {
            item,
            rows: vec![],
            pos: 0,
            error: String::new(),
            busy: request.is_some(),
            request,
            return_to_player,
        });
        self.focus = Control::List;
    }
    fn begin_playback_request(&mut self, entry_id: QueueEntryId) -> PlaybackRequest {
        self.cancel_seek();
        let request = PlaybackRequest {
            serial: self.id(),
            entry_id,
        };
        self.play_req = Some(request);
        self.playback_serial
            .store(request.serial, Ordering::Release);
        request
    }

    fn play_selected_track(&mut self, track: Item) {
        if self.pages.last().is_some_and(|page| {
            matches!(
                page.item.kind.as_str(),
                "playlist" | "local" | "likes" | "album"
            )
        }) {
            self.play_collection_from(self.index());
        } else {
            self.start_queue(track, std::iter::empty());
        }
    }

    fn play_collection_from(&mut self, index: usize) {
        let mut tracks = self
            .rows()
            .into_iter()
            .skip(index)
            .filter(|item| item.kind == "song");
        let Some(first) = tracks.next() else {
            return;
        };
        self.remember_playlist();
        self.start_queue(first, tracks);
    }

    fn start_queue(&mut self, first: Item, upcoming: impl Iterator<Item = Item>) {
        self.lib.queue.clear();
        self.past.clear();
        self.qpos = 0;
        let first = self.lib.entry(first);
        for track in upcoming {
            self.lib.enqueue(track);
        }
        self.play_entry(first, false);
    }

    fn current_entry(&self) -> Option<QueueEntry> {
        Some(QueueEntry {
            entry_id: self.lib.current_entry_id?,
            track: self.lib.current.clone()?,
        })
    }

    fn play_entry(&mut self, entry: QueueEntry, remember_previous: bool) {
        self.radio_req = None;
        if remember_previous
            && let Some(old) = self.current_entry()
            && old.entry_id != entry.entry_id
        {
            self.past.push(old);
        }
        let request = self.begin_playback_request(entry.entry_id);
        self.lib.current_entry_id = Some(entry.entry_id);
        let t = entry.track;
        self.pending = true;
        self.mpv_load = MpvLoad::Idle;
        self.playback_retries = 0;
        self.playback_retry_at = None;
        self.resume = None;
        self.playing = false;
        self.position = 0.;
        self.duration = t.seconds as f64;
        let mut paths: Vec<_> = self
            .lib
            .jobs
            .iter()
            .filter(|j| j.track.id == t.id)
            .filter_map(|j| j.path.clone())
            .collect();
        if !self.expanded
            && self.tab == 3
            && self.pages.is_empty()
            && let Some(j) = self.lib.jobs.get(self.pos[3])
            && j.track.id == t.id
            && let Some(p) = &j.path
            && let Some(i) = paths.iter().position(|candidate| candidate == p)
        {
            paths.swap(0, i);
        }
        self.playback_files = paths;
        self.lib.current = Some(t.clone());
        self.command(json!(["stop"]));
        self.notice = self.t("Открытие трека…", "Opening track…").into();
        self.request_session = self.cfg.session();
        self.resolve_playback(request, t, false);
        self.save();
    }

    fn resolve_playback(&self, request: PlaybackRequest, track: Item, refresh: bool) {
        backend::resolve(
            self.tx.clone(),
            request,
            track,
            self.playback_files.clone(),
            self.request_session.clone(),
            refresh,
            self.cfg.language,
        );
    }

    fn playback_failed(&mut self, reason: &str, now: Instant) {
        if self.playback_retry_at.is_some() {
            return;
        }
        let Some(request) = self
            .play_req
            .filter(|request| Some(request.entry_id) == self.lib.current_entry_id)
        else {
            return;
        };
        self.mpv_load = MpvLoad::Idle;
        self.playing = false;
        self.cancel_seek();
        let limit = PLAYBACK_RETRY_DELAYS.len();
        if let Some(&delay) = PLAYBACK_RETRY_DELAYS.get(self.playback_retries) {
            self.resume.get_or_insert((self.position, self.paused));
            self.begin_playback_request(request.entry_id);
            self.playback_retries += 1;
            self.playback_retry_at = Some(now + delay);
            self.pending = true;
            let label = self.t("Повтор воспроизведения", "Retrying playback");
            let count = self.playback_retries;
            self.notice = format!("{label} {count}/{limit} · {reason}");
            backend::playback_log("mpv", &format!("автоматический повтор {count}/{limit}"));
        } else {
            self.pending = false;
            self.resume = None;
            if let Some(track) = &self.lib.current {
                backend::discard_stream(&track.id, &self.request_session);
            }
            let label = self.t(
                "Не удалось воспроизвести после повторов",
                "Playback failed after retries",
            );
            self.notice = format!("{label} ({limit}) · {reason}");
        }
    }

    pub fn run_playback_retry(&mut self, now: Instant) {
        if !self
            .playback_retry_at
            .is_some_and(|deadline| now >= deadline)
        {
            return;
        }
        self.playback_retry_at = None;
        if let Some(request) = self.play_req
            && let Some(current) = self.current_entry()
            && current.entry_id == request.entry_id
        {
            self.resolve_playback(request, current.track, true);
        }
    }

    pub fn motion_enabled(&self) -> bool {
        self.playing
            && !self.paused
            && if self.expanded {
                self.dialog.is_none()
            } else {
                self.cfg.menu_effects && matches!(self.dialog, None | Some(Dialog::Settings))
            }
    }

    pub fn spectrum_source(&self) -> Option<u32> {
        if self.spectrum_area.is_some() && self.motion_enabled() {
            self.playback_pid
        } else {
            None
        }
    }

    fn playback_event(&mut self, message: Value) -> bool {
        if let Some(serial) = message["request_id"].as_u64().filter(|&serial| serial != 0) {
            if Some(serial) != self.play_req.map(|request| request.serial) {
                return false;
            }
            let MpvLoad::Awaiting(waiting) = &mut self.mpv_load else {
                return false;
            };
            if message["error"] != "success" {
                let error = message["error"].as_str().unwrap_or("loadfile failed");
                self.playback_failed(&format!("mpv: {error}"), Instant::now());
            } else if let Some(entry) = MpvEntry::from_message(&message, &message["data"]) {
                let early_events = std::mem::take(waiting);
                self.mpv_load = MpvLoad::Active(entry);
                for event in early_events {
                    self.playback_event(event);
                }
            } else {
                self.playback_failed(
                    self.t(
                        "mpv не подтвердил загрузку трека",
                        "mpv did not confirm the track load",
                    ),
                    Instant::now(),
                );
            }
            return true;
        }

        let Some(entry) = MpvEntry::from_message(&message, &message) else {
            return false;
        };
        let event = message["event"].as_str();
        if let MpvLoad::Awaiting(waiting) = &mut self.mpv_load {
            // mpv can emit playback events before the loadfile reply identifies its entry.
            if matches!(event, Some("file-loaded" | "end-file" | "property-change")) {
                if waiting.len() == 16 {
                    waiting.remove(0);
                }
                waiting.push(message);
            }
            return false;
        }
        if !matches!(self.mpv_load, MpvLoad::Active(active) if active == entry) {
            return false;
        }
        match event {
            Some("property-change") => match message["name"].as_str() {
                Some("pause") => self.paused = message["data"].as_bool().unwrap_or(false),
                Some("duration") => {
                    if let Some(duration) = message["data"].as_f64() {
                        self.duration = duration;
                    }
                }
                Some("time-pos") => {
                    let Some(position) = message["data"].as_f64() else {
                        return false;
                    };
                    let caught_up = !self.dragging_seek()
                        && self
                            .seek_preview
                            .is_some_and(|(target, _)| (target - position).abs() <= 1.);
                    if caught_up {
                        self.seek_preview = None;
                    }
                    let changed = caught_up || position as u64 != self.position as u64;
                    self.position = position;
                    return changed;
                }
                _ => return false,
            },
            Some("file-loaded") => {
                self.playback_pid = message["player_pid"]
                    .as_u64()
                    .and_then(|id| id.try_into().ok());
                self.playing = true;
                self.pending = false;
                self.resume = None;
                self.notice.clear();
                if let Some(track) = self.lib.current.clone() {
                    self.lib.record(track);
                    self.save();
                }
            }
            Some("end-file") => {
                if message["reason"] == "error" {
                    let reason = if let Some(status) = message["stream_http_rejection"].as_u64() {
                        format!("mpv: HTTP {status}")
                    } else {
                        let error = message["file_error"].as_str().unwrap_or_else(|| {
                            self.t("не удалось открыть трек", "failed to open the track")
                        });
                        format!("mpv: {error}")
                    };
                    self.playback_failed(&reason, Instant::now());
                } else {
                    self.playing = false;
                    self.cancel_seek();
                    self.pending = false;
                    self.mpv_load = MpvLoad::Idle;
                    self.resume = None;
                    if message["reason"] == "eof" {
                        self.next();
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn command(&self, c: Value) {
        let _ = self.ipc.send(json!({"command":c}));
    }
    fn play_queued(&mut self, index: usize) -> bool {
        if index >= self.lib.queue.len() {
            return false;
        }
        let entry = self.lib.queue.drain(..=index).next_back().unwrap();
        self.qpos = self.qpos.saturating_sub(index + 1);
        self.play_entry(entry, true);
        true
    }

    fn next(&mut self) {
        if self.play_queued(0) || self.radio_req.is_some() {
            return;
        }
        if !self.pending
            && let Some(entry_id) = self.lib.current_entry_id
            && let Some(track) = &self.lib.current
            && is_video_id(&track.id)
        {
            let id = self.request(Target::Radio(track.id.clone()));
            self.radio_req = Some((id, entry_id));
            self.notice = self
                .t("Подбираем похожие треки…", "Looking for similar tracks…")
                .into();
        } else if !self.pending {
            self.notice = self.t("Очередь пуста", "Queue is empty").into();
        }
    }

    fn radio_ready(&mut self, seed: String, result: Result<Vec<CatalogItem>, String>) {
        self.radio_req = None;
        if self.play_queued(0) {
            return;
        }
        let rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                let label = self.t("Не удалось включить радио", "Could not start radio");
                self.notice = format!("{label} · {error}");
                return;
            }
        };
        let mut seen: HashSet<_> = self
            .lib
            .history
            .iter()
            .take(RADIO_HISTORY_SIZE)
            .map(|track| track.id.clone())
            .collect();
        seen.insert(seed);
        for row in rows {
            if matches!(row, CatalogItem::Track { .. }) {
                let track = row.view();
                if is_video_id(&track.id) && seen.insert(track.id.clone()) {
                    self.lib.enqueue(track);
                }
            }
        }
        if !self.play_queued(0) {
            self.notice = self
                .t(
                    "YouTube Music не вернул новых треков",
                    "YouTube Music returned no new tracks",
                )
                .into();
        }
    }
    fn prev(&mut self) {
        if self.position > 3. {
            self.seek_preview = None;
            self.command(json!(["seek", 0, "absolute"]));
        } else if let Some(previous) = self.past.pop() {
            if let Some(current) = self.current_entry() {
                self.lib.queue.insert(0, current);
            }
            self.play_entry(previous, false);
        }
    }

    fn wave(&mut self) {
        let mix = self
            .home
            .iter()
            .flat_map(|shelf| &shelf.items)
            .filter_map(|entry| {
                let target = entry.browse_target()?;
                if !matches!(target, BrowseTarget::Playlist(_)) {
                    return None;
                }
                let item = entry.view();
                let priority = match item.title.to_ascii_lowercase().as_str() {
                    "discover mix" => 0,
                    "replay mix" => 1,
                    _ => return None,
                };
                Some((priority, item, target))
            })
            .min_by_key(|(priority, _, _)| *priority);
        if let Some((_, item, target)) = mix {
            self.open(item, Some(target));
        } else {
            self.notice = if !self.cfg.authenticated() {
                self.t(
                    "Войдите в YouTube Music для Discover Mix и Replay Mix.",
                    "Sign in to YouTube Music for Discover Mix and Replay Mix.",
                )
                .into()
            } else if self.home.is_empty() {
                self.t(
                    "Миксы ещё не загружены · r обновить главную",
                    "Mixes haven't loaded yet. Press r to refresh Home.",
                )
                .into()
            } else {
                self.t(
                    "YouTube Music не вернул Discover Mix или Replay Mix.",
                    "YouTube Music did not return Discover Mix or Replay Mix.",
                )
                .into()
            };
        }
    }

    fn remember_playlist(&mut self) {
        if let Some(page) = self.pages.last()
            && matches!(page.item.kind.as_str(), "local" | "playlist" | "likes")
        {
            self.lib.record_playlist(page.item.clone());
        }
    }
    fn add_job(&mut self, t: Item) {
        if let Some(i) = self
            .lib
            .jobs
            .iter()
            .position(|j| j.track.id == t.id && j.format == self.cfg.format)
        {
            let j = &mut self.lib.jobs[i];
            if matches!(
                j.status.as_str(),
                "Ошибка" | "Отменено" | "Файл отсутствует"
            ) {
                j.status = "Ожидает".into();
                j.error.clear();
                j.dir = self.cfg.dir.clone();
            } else {
                self.notice = self.cfg.language.job_status(&j.status).into();
                return;
            }
        } else {
            self.lib.jobs.push(Job {
                track: t,
                dir: self.cfg.dir.clone(),
                format: self.cfg.format.clone(),
                status: "Ожидает".into(),
                path: None,
                error: String::new(),
            })
        }
        self.save();
        self.pump();
    }
    pub fn pump(&mut self) {
        if self.worker.is_none()
            && let Some(i) = self.lib.jobs.iter().position(|j| j.status == "Ожидает")
        {
            self.lib.jobs[i].status = "Загружается".into();
            let stop = Arc::new(AtomicBool::new(false));
            let h = backend::download(
                self.tx.clone(),
                i,
                self.lib.jobs[i].clone(),
                stop.clone(),
                self.cfg.session(),
                self.cfg.language,
            );
            self.worker = Some((i, stop, h));
            self.save();
        }
    }
    fn toggle(&mut self) {
        if self.playing {
            self.command(json!(["cycle", "pause"]))
        } else if !self.pending {
            if let Some(entry) = self.current_entry() {
                self.play_entry(entry, false);
            } else if let Some(track) = self.lib.current.clone() {
                let entry = self.lib.entry(track);
                self.play_entry(entry, false);
            } else if let Some(track) = self.action_track() {
                self.play_selected_track(track);
            }
        }
    }

    pub fn activate(&mut self, c: Control) {
        self.focus = c.clone();
        self.show_button_focus = false;
        self.focus_is_fallback = false;
        match c {
            Control::Back => self.go_back(),
            Control::Settings => {
                self.dialog = Some(Dialog::Settings);
                self.setting = 0
            }
            Control::Wave => self.wave(),
            Control::Tab(n) => {
                self.tab = n;
                if n == 3 {
                    let files: Vec<_> = self
                        .lib
                        .jobs
                        .iter()
                        .enumerate()
                        .filter_map(|(i, j)| j.path.clone().map(|p| (i, p)))
                        .collect();
                    let tx = self.tx.clone();
                    thread::spawn(move || {
                        for (i, p) in files {
                            if !p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                                let _ = tx.send(Event::Missing(i, p));
                            }
                        }
                    });
                }
                self.expanded = false;
                self.pages.clear();
                self.focus = Control::List
            }
            Control::Expand => {
                self.expanded = !self.expanded;
                self.focus = Control::List
            }
            Control::List => {
                if self.expanded {
                    self.play_queued(self.qpos);
                } else if let Some(item) = self.selected_catalog_item() {
                    self.open(item.view(), item.browse_target());
                } else if let Some(t) = self.selected() {
                    if self.tab == 3
                        && self.pages.is_empty()
                        && self.lib.jobs[self.index()].status != "Готово"
                    {
                        self.retry_job()
                    } else {
                        let target = match t.kind.as_str() {
                            "playlist" => Some(BrowseTarget::Playlist(t.id.clone())),
                            "album" => Some(BrowseTarget::Album(t.id.clone())),
                            "artist" => Some(BrowseTarget::Artist(t.id.clone())),
                            _ => None,
                        };
                        self.open(t, target)
                    }
                } else if self.tab == 1 && self.pages.is_empty() {
                    self.dialog = Some(Dialog::Text(TextInput::Search, self.query.clone()))
                }
            }
            Control::Search => {
                if self.tab != 1 || self.expanded || !self.pages.is_empty() {
                    self.activate(Control::Tab(1));
                }
                self.dialog = Some(Dialog::Text(TextInput::Search, self.query.clone()));
            }
            Control::Filter(filter) => {
                if filter != self.filter {
                    self.filter = filter;
                    if !self.query.is_empty() {
                        self.search()
                    }
                }
            }
            Control::Pause => self.toggle(),
            Control::Next => self.next(),
            Control::Prev => self.prev(),
            Control::Seek | Control::Volume => {}
            Control::HomeShelf(index) => {
                self.home_active = if self.home_active == Some(index) {
                    None
                } else {
                    Some(index)
                };
                self.pos[0] = self.lib.history.len().min(4);
                self.select(self.pos[0]);
            }
            Control::Artist => {
                if let Some(track) = self
                    .lib
                    .current
                    .clone()
                    .filter(|track| !track.artist.is_empty())
                {
                    if !track.aid.is_empty() {
                        self.open(
                            Item::group("artist", &track.aid, &track.artist),
                            Some(BrowseTarget::Artist(track.aid)),
                        );
                    } else {
                        self.activate(Control::Tab(1));
                        self.filter = 2;
                        self.query = track.artist;
                        self.search();
                    }
                }
            }
            Control::Create => {
                self.dialog = Some(Dialog::Text(TextInput::NewPlaylist, String::new()))
            }
            Control::PlayAll => self.play_collection_from(0),
            Control::QueueAll => {
                for track in self.rows().into_iter().filter(|track| track.kind == "song") {
                    self.lib.enqueue(track);
                }
                self.save();
            }
            _ => {
                let Some(t) = self.action_track() else {
                    self.notice = self
                        .t("Сначала выберите трек", "Select a track first")
                        .into();
                    return;
                };
                match c {
                    Control::Download => self.add_job(t),
                    Control::Like | Control::Dislike => {
                        self.lib.react(t, if c == Control::Like { 1 } else { -1 });
                        self.save()
                    }
                    Control::Add => self.dialog = Some(Dialog::Choose(t, 0, HashSet::new())),
                    _ => {}
                }
            }
        }
    }
    fn retry_job(&mut self) {
        let i = self.index();
        if let Some(j) = self.lib.jobs.get_mut(i)
            && matches!(
                j.status.as_str(),
                "Ошибка" | "Отменено" | "Файл отсутствует"
            )
        {
            j.status = "Ожидает".into();
            j.error.clear();
            self.save();
            self.pump()
        }
    }
    pub fn art(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        if !self.visible_art.contains(url) {
            self.visible_art.insert(url.into());
        }
        if !self.arts.contains_key(url)
            && self.fetching.len() < 4
            && self
                .art_retries
                .get(url)
                .is_none_or(|retry| retry.due(Instant::now()))
            && self.fetching.insert(url.into())
        {
            self.catalog.cover(url.into())
        }
    }

    pub fn art_retry_due(&self, now: Instant) -> bool {
        self.fetching.len() < 4
            && self.visible_art.iter().any(|url| {
                !self.fetching.contains(url)
                    && self
                        .art_retries
                        .get(url)
                        .is_some_and(|retry| retry.due(now))
            })
    }

    fn retry_visible_art(&mut self) {
        self.art_retries
            .retain(|url, _| !self.visible_art.contains(url) || self.fetching.contains(url));
    }
    pub fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Missing(i, p) => {
                if let Some(j) = self.lib.jobs.get_mut(i)
                    && j.status == "Готово"
                    && j.path.as_ref() == Some(&p)
                {
                    j.path = None;
                    j.status = "Файл отсутствует".into();
                    self.save();
                }
            }
            Event::Login(id, session, result) if self.login_req == Some(id) => {
                self.login_req = None;
                match result {
                    Ok(name) => {
                        self.account_changed(session);
                        self.notice = format!("{} · {name}", self.t("Вход выполнен", "Signed in"));
                    }
                    Err(error) => self.notice = error,
                }
            }
            Event::Dependencies(s) => {
                if matches!(self.dialog, Some(Dialog::Deps(_))) {
                    self.dialog = Some(Dialog::Deps(s))
                }
            }
            Event::ReleaseChecked(result) => self.release_status = UpdateStatus::Finished(result),
            Event::LauncherUpdated(result) => self.launcher_status = UpdateStatus::Finished(result),
            Event::InstallFinished(result) => self.install_status = UpdateStatus::Finished(result),
            Event::WriteError(error) => {
                self.notice = format!(
                    "{} · {error}",
                    self.t("Ошибка сохранения", "Could not save")
                );
            }
            Event::PlayerError(serial, error) => {
                let error = match error.as_str() {
                    "Нужен mpv" => self.t("Нужен mpv", "mpv is required").to_owned(),
                    "mpv: ошибка открытия IPC" => self
                        .t(
                            "mpv: ошибка открытия IPC",
                            "mpv could not open its IPC socket",
                        )
                        .to_owned(),
                    backend::MPV_IPC_CLOSED => self
                        .t(backend::MPV_IPC_CLOSED, "mpv: IPC connection closed")
                        .to_owned(),
                    _ => error,
                };
                if serial == Some(backend::AUDIO_DEVICES_REQUEST) {
                    if matches!(self.dialog, Some(Dialog::AudioDevices(..))) {
                        self.dialog = Some(Dialog::Deps(error));
                    }
                    return true;
                }
                if serial.is_some() && serial != self.play_req.map(|request| request.serial) {
                    return false;
                }
                if serial.is_some() {
                    if !self.pending && !self.playing {
                        return false;
                    }
                    self.playback_failed(&error, Instant::now());
                } else if !self.pending {
                    self.notice = error;
                }
            }
            Event::Art(url, cover) => {
                if !self.fetching.remove(&url) {
                    return false;
                }
                if let Some(cover) = cover {
                    self.art_retries.remove(&url);
                    if self.arts.len() >= 128
                        && let Some(old) = self
                            .arts
                            .keys()
                            .find(|key| !self.visible_art.contains(*key))
                            .cloned()
                    {
                        self.arts.remove(&old);
                    }
                    self.arts.insert(url, cover);
                } else {
                    if self.art_retries.len() >= 1024
                        && !self.art_retries.contains_key(&url)
                        && let Some(old) = self
                            .art_retries
                            .keys()
                            .find(|key| {
                                !self.visible_art.contains(*key) && !self.fetching.contains(*key)
                            })
                            .cloned()
                    {
                        self.art_retries.remove(&old);
                    }
                    self.art_retries
                        .entry(url)
                        .or_default()
                        .failed(Instant::now());
                }
            }
            Event::Source(request, r)
                if Some(request) == self.play_req
                    && Some(request.entry_id) == self.lib.current_entry_id
                    && self.pending
                    && self.playback_retry_at.is_none()
                    && matches!(self.mpv_load, MpvLoad::Idle) =>
            {
                match r {
                    Ok(source) => {
                        let start = self
                            .resume
                            .map(|(position, _)| position)
                            .filter(|&p| p > 0.0);
                        let cmd = match source {
                            backend::Source::File(p) => match start {
                                Some(position) => {
                                    json!(["loadfile", p, "replace", -1, {"start":format!("{position:.3}")}])
                                }
                                None => json!(["loadfile", p, "replace"]),
                            },
                            backend::Source::Stream { url, agent } => {
                                let mut options = json!({"user-agent":agent});
                                if let Some(position) = start {
                                    options["start"] = json!(format!("{position:.3}"));
                                }
                                json!(["loadfile", url, "replace", -1, options])
                            }
                        };
                        self.command(json!([
                            "set_property",
                            "audio-device",
                            self.cfg.audio_device
                        ]));
                        self.command(json!(["set_property", "volume", self.cfg.volume.min(100)]));
                        self.mpv_load = MpvLoad::Awaiting(vec![]);
                        let _ = self
                            .ipc
                            .send(json!({"command":cmd,"request_id":request.serial}));
                        self.paused = self.resume.is_some_and(|(_, paused)| paused);
                        self.command(json!(["set_property", "pause", self.paused]));
                    }
                    Err(e) => {
                        let error = format!("{} · {e}", self.t("Воспроизведение", "Playback"));
                        if self.playback_retries > 0 {
                            self.playback_failed(&error, Instant::now());
                        } else {
                            self.pending = false;
                            self.notice = error;
                        }
                    }
                }
            }
            Event::Audio(v) => {
                if v["request_id"].as_u64() == Some(backend::AUDIO_DEVICES_REQUEST) {
                    if matches!(self.dialog, Some(Dialog::AudioDevices(..))) {
                        let devices: Vec<AudioDevice> =
                            serde_json::from_value(v["data"].clone()).unwrap_or_default();
                        let index = devices
                            .iter()
                            .position(|device| device.name == self.cfg.audio_device)
                            .unwrap_or(0);
                        self.dialog = if devices.is_empty() {
                            Some(Dialog::Deps(
                                self.t(
                                    "mpv не вернул список аудиоустройств.",
                                    "mpv did not return any audio devices.",
                                )
                                .into(),
                            ))
                        } else {
                            Some(Dialog::AudioDevices(devices, index))
                        };
                    }
                    return true;
                }
                return self.playback_event(v);
            }
            Event::Job(i, r) => {
                self.worker.take();
                let j = &mut self.lib.jobs[i];
                match r {
                    Ok(path) => {
                        j.path = Some(path);
                        j.status = "Готово".into()
                    }
                    Err(e) => {
                        j.status = if e == "Отменено" {
                            "Отменено"
                        } else {
                            "Ошибка"
                        }
                        .into();
                        j.error = e.clone();
                        self.notice = self.cfg.language.job_status(&e).into()
                    }
                }
                self.save();
                self.pump()
            }
            Event::Home(id, result) if id == self.home_req => {
                self.home_state = result.as_ref().err().cloned().unwrap_or_default();
                if let Ok(shelves) = result {
                    self.home = shelves;
                    if self
                        .home_active
                        .is_some_and(|index| index >= self.home.len())
                    {
                        self.home_active = Some(0);
                    }
                }
                if self.tab == 0 && !self.expanded && self.pages.is_empty() {
                    self.select(self.index());
                }
            }
            Event::Catalog(CatalogResponse { id, target, result }) => match target {
                Target::Radio(seed)
                    if self.radio_req.is_some_and(|(request, entry)| {
                        request == id && Some(entry) == self.lib.current_entry_id
                    }) =>
                {
                    self.radio_ready(seed, result);
                }
                Target::Library if id == self.library_req && self.cfg.authenticated() => {
                    self.library_state = result.as_ref().err().cloned().unwrap_or_default();
                    if let Ok(rows) = result {
                        self.account_playlists = rows;
                    }
                }
                Target::Search { .. } if id == self.search_req => {
                    self.search_state = result.as_ref().err().cloned().unwrap_or_default();
                    self.results = result.unwrap_or_default();
                    if self.results.is_empty() && self.search_state.is_empty() {
                        self.search_state = self.t("Ничего не найдено", "No results found").into();
                    }
                }
                Target::Browse(target) => {
                    let Some(page) = self.pages.iter_mut().find(|page| {
                        page.request
                            .as_ref()
                            .is_some_and(|(expected, serial)| *serial == id && *expected == target)
                    }) else {
                        return false;
                    };
                    page.busy = false;
                    page.error = result.as_ref().err().cloned().unwrap_or_default();
                    page.rows = result.unwrap_or_default();
                }
                _ => return false,
            },
            _ => return false,
        }
        true
    }
    fn dialog_key(&mut self, k: K) {
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        match k {
            K::Up | K::Down => self.show_button_focus = true,
            K::Enter => self.show_button_focus = false,
            _ => {}
        }
        if k == K::Esc {
            self.dialog = match d {
                Dialog::AudioDevices(..) | Dialog::Proxy(..) | Dialog::Account(..) => {
                    Some(Dialog::Settings)
                }
                Dialog::Text(TextInput::Proxy(editor, _), _) => Some(Dialog::Proxy(editor)),
                Dialog::Text(TextInput::CookieFile, _) => Some(Dialog::Account(2)),
                _ => None,
            };
            return;
        }
        match &mut d {
            Dialog::Text(input, s) => match k {
                K::Backspace => {
                    s.pop();
                }
                K::Char(c) => s.push(c),
                K::Enter => {
                    let value = s.trim();
                    if value.is_empty() && !matches!(input, TextInput::Proxy(..)) {
                        self.dialog = Some(d);
                        return;
                    }
                    match input {
                        TextInput::Search => {
                            self.query = value.into();
                            self.search()
                        }
                        TextInput::DownloadDirectory => {
                            let p = PathBuf::from(value);
                            if !p.is_absolute() {
                                self.notice = self
                                    .t("Введите абсолютный путь", "Enter an absolute path")
                                    .into();
                                self.dialog = Some(d);
                                return;
                            }
                            self.cfg.dir = p;
                            self.config();
                            self.dialog = Some(Dialog::Settings)
                        }
                        TextInput::CookieFile => {
                            let path = PathBuf::from(value);
                            if !path.is_absolute() {
                                self.notice = self
                                    .t(
                                        "Введите абсолютный путь к файлу cookies",
                                        "Enter an absolute path to the cookie file",
                                    )
                                    .into();
                                self.dialog = Some(d);
                                return;
                            }
                            self.begin_login(Session::CookieFile(path));
                            self.dialog = Some(Dialog::Account(2));
                            return;
                        }
                        TextInput::NewPlaylist => {
                            if self.lib.lists.contains_key(value) {
                                self.notice = self
                                    .t(
                                        "Такой плейлист уже есть",
                                        "A playlist with that name already exists",
                                    )
                                    .into();
                                self.dialog = Some(d);
                                return;
                            }
                            self.lib.lists.insert(value.into(), Vec::new());
                            self.save();
                        }
                        TextInput::RenamePlaylist { original } => {
                            if !self.lib.lists.contains_key(original) {
                                self.notice = self
                                    .t(
                                        "Плейлист больше не существует",
                                        "That playlist no longer exists",
                                    )
                                    .into();
                            } else if value != original {
                                if self.lib.lists.contains_key(value) {
                                    self.notice = self
                                        .t(
                                            "Такой плейлист уже есть",
                                            "A playlist with that name already exists",
                                        )
                                        .into();
                                    self.dialog = Some(d);
                                    return;
                                }
                                let rows = self.lib.lists.remove(original).unwrap();
                                self.lib.lists.insert(value.into(), rows);
                                for item in &mut self.lib.recent_playlists {
                                    if item.kind == "local" && item.id == *original {
                                        item.id = value.into();
                                        item.title = value.into();
                                    }
                                }
                                if let Some(index) = self
                                    .rows()
                                    .iter()
                                    .position(|item| item.kind == "local" && item.id == value)
                                {
                                    self.select(index);
                                }
                                self.notice =
                                    self.t("Плейлист переименован", "Playlist renamed").into();
                                self.save();
                            }
                        }
                        TextInput::Proxy(editor, field) => {
                            if let Err(message) =
                                field.apply(&mut editor.config, value, self.cfg.language)
                            {
                                self.notice = message.into();
                                self.dialog = Some(d);
                                return;
                            }
                            self.notice.clear();
                            self.dialog = Some(Dialog::Proxy(*editor));
                            return;
                        }
                    }
                    self.focus = Control::List;
                    return;
                }
                _ => {}
            },
            Dialog::Account(selected) => match k {
                K::Up => *selected = selected.saturating_sub(1),
                K::Down => *selected = (*selected + 1).min(2),
                K::Enter => match *selected {
                    0 => {
                        self.account_changed(Session::Guest);
                        self.notice = self.t("Выбран гостевой режим", "Guest mode enabled").into();
                    }
                    1 => self.begin_login(Session::Firefox),
                    _ => {
                        self.dialog = Some(Dialog::Text(
                            TextInput::CookieFile,
                            self.cfg
                                .cookie_file
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_default(),
                        ));
                        return;
                    }
                },
                _ => {}
            },
            Dialog::Choose(t, n, checked) => {
                let names = self.lib.lists.keys().cloned().collect::<Vec<_>>();
                match k {
                    K::Down => *n = (*n + 1).min(names.len().saturating_sub(1)),
                    K::Up => *n = n.saturating_sub(1),
                    K::Char(' ') => {
                        if let Some(name) = names.get(*n)
                            && !checked.remove(name)
                        {
                            checked.insert(name.clone());
                        }
                    }
                    K::Enter => {
                        if checked.is_empty()
                            && let Some(name) = names.get(*n)
                        {
                            checked.insert(name.clone());
                        }
                        for name in checked.iter() {
                            self.lib.add_to(name, t.clone())
                        }
                        self.save();
                        return;
                    }
                    _ => {}
                }
            }
            Dialog::AudioDevices(devices, selected) => match k {
                K::Up => *selected = selected.saturating_sub(1),
                K::Down => *selected = (*selected + 1).min(devices.len().saturating_sub(1)),
                K::Enter => {
                    if let Some(device) = devices.get(*selected) {
                        self.cfg.audio_device = device.name.clone();
                        self.command(json!([
                            "set_property",
                            "audio-device",
                            self.cfg.audio_device
                        ]));
                        self.config();
                        self.notice = format!(
                            "{} · {}",
                            self.t("Аудиовыход", "Audio output"),
                            device.description
                        );
                        self.dialog = Some(Dialog::Settings);
                        return;
                    }
                }
                _ => {}
            },
            Dialog::Proxy(editor) => match k {
                K::Up => editor.selected = editor.selected.saturating_sub(1),
                K::Down => editor.selected = (editor.selected + 1).min(PROXY_SAVE_ROW),
                K::Enter | K::Left | K::Right => match editor.selected {
                    0 => {
                        editor.config.enabled = match k {
                            K::Left => false,
                            K::Right => true,
                            _ => !editor.config.enabled,
                        };
                    }
                    1 => editor.config.protocol = editor.config.protocol.cycle(k == K::Left),
                    row @ 2..=3 if k == K::Enter => {
                        let field = if row == 2 {
                            ProxyField::Ip
                        } else {
                            ProxyField::Port
                        };
                        self.dialog = Some(Dialog::Text(
                            TextInput::Proxy(*editor, field),
                            field.value(editor.config),
                        ));
                        return;
                    }
                    PROXY_SAVE_ROW if k == K::Enter => {
                        self.cfg.proxy = editor.config;
                        self.config();
                        self.notice = if std::env::var_os("MUSIC_UI_PROXY").is_some() {
                            self.t(
                                "Прокси сохранён · MUSIC_UI_PROXY имеет приоритет",
                                "Proxy saved. MUSIC_UI_PROXY takes precedence.",
                            )
                            .into()
                        } else {
                            self.t(
                                "Прокси сохранён · применяется при следующем запуске",
                                "Proxy saved. It will apply after restart.",
                            )
                            .into()
                        };
                        self.dialog = Some(Dialog::Settings);
                        return;
                    }
                    _ => {}
                },
                _ => {}
            },
            Dialog::Settings => match k {
                K::Up => self.setting = self.setting.saturating_sub(1),
                K::Down => self.setting = (self.setting + 1).min(MENU_EFFECTS_SETTING),
                K::Enter | K::Left | K::Right => match self.setting {
                    0 => {
                        self.dialog = Some(Dialog::Text(
                            TextInput::DownloadDirectory,
                            self.cfg.dir.display().to_string(),
                        ));
                        return;
                    }
                    1 => {
                        self.cfg.format = if self.cfg.format == "original" {
                            "mp3"
                        } else {
                            "original"
                        }
                        .into();
                        self.config()
                    }
                    2 => {
                        self.cfg.cover_mode = self.cfg.cover_mode.toggle();
                        self.config()
                    }
                    5 => {
                        self.dialog = Some(Dialog::AudioDevices(Vec::new(), 0));
                        let _ = self.ipc.send(json!({"command":["get_property","audio-device-list"],"request_id":backend::AUDIO_DEVICES_REQUEST}));
                        return;
                    }
                    PROXY_SETTING => {
                        self.dialog = Some(Dialog::Proxy(ProxyEditor {
                            config: self.cfg.proxy,
                            selected: 0,
                        }));
                        return;
                    }
                    LANGUAGE_SETTING => self.toggle_language(),
                    MENU_EFFECTS_SETTING => {
                        self.cfg.menu_effects = !self.cfg.menu_effects;
                        self.config();
                    }
                    CHECK_UPDATE_SETTING if k == K::Enter => self.check_updates(),
                    INSTALL_UPDATE_SETTING if k == K::Enter => self.install_update(),
                    UPDATE_LAUNCHER_SETTING if k == K::Enter => self.update_launcher(),
                    4 => {
                        if k == K::Enter {
                            let selected = match self.cfg.session() {
                                Session::Guest => 0,
                                Session::Firefox => 1,
                                Session::CookieFile(_) => 2,
                            };
                            self.dialog = Some(Dialog::Account(selected));
                            return;
                        }
                    }
                    3 => {
                        let tx = self.tx.clone();
                        let language = self.cfg.language;
                        thread::spawn(move || {
                            let mut parts = vec![];
                            for (n, arg) in [
                                ("mpv", "--version"),
                                ("yt-dlp", "--version"),
                                ("ffmpeg", "-version"),
                                ("deno", "--version"),
                            ] {
                                let s: String = std::process::Command::new(n)
                                    .arg(arg)
                                    .output()
                                    .ok()
                                    .filter(|o| o.status.success())
                                    .and_then(|o| String::from_utf8(o.stdout).ok())
                                    .and_then(|s| {
                                        s.lines().next().map(|x| x.chars().take(48).collect())
                                    })
                                    .unwrap_or_else(|| {
                                        language.text("не найден", "not found").into()
                                    });
                                parts.push(format!("{n} · {s}"));
                            }
                            let ok = std::process::Command::new(catalog::python())
                                .args(["-c", "import ytmusicapi, PIL"])
                                .output()
                                .is_ok_and(|o| o.status.success());
                            parts.push(format!(
                                "{} · {}",
                                language.text("Каталог и обложки", "Catalog and artwork"),
                                if ok {
                                    language.text("готовы", "ready")
                                } else {
                                    language.text(
                                        "проверьте requirements.txt",
                                        "check requirements.txt",
                                    )
                                }
                            ));
                            let _ = tx.send(Event::Dependencies(parts.join("\n")));
                        });
                        self.dialog = Some(Dialog::Deps(self.t("Проверяем…", "Checking…").into()));
                        return;
                    }
                    _ => {}
                },
                _ => {}
            },
            _ => {
                if k == K::Enter || k == K::Char('?') {
                    return;
                }
            }
        }
        self.dialog = Some(d)
    }

    fn click_dialog(&mut self, action: DialogAction) {
        let key = match action {
            DialogAction::Dismiss => K::Esc,
            DialogAction::Apply => K::Enter,
            DialogAction::Row(index) => match self.dialog.as_mut() {
                Some(Dialog::Settings) => {
                    self.setting = index;
                    K::Enter
                }
                Some(Dialog::Account(selected)) if index <= 2 => {
                    *selected = index;
                    K::Enter
                }
                Some(Dialog::Proxy(editor)) if index <= PROXY_SAVE_ROW => {
                    editor.selected = index;
                    K::Enter
                }
                Some(Dialog::AudioDevices(devices, selected)) if index < devices.len() => {
                    *selected = index;
                    K::Enter
                }
                Some(Dialog::Choose(_, selected, _)) if index < self.lib.lists.len() => {
                    *selected = index;
                    K::Char(' ')
                }
                _ => return,
            },
        };
        self.dialog_key(key);
    }

    fn go_back(&mut self) {
        if self.expanded {
            self.activate(Control::Expand);
        } else if let Some(page) = self.pages.pop() {
            self.expanded = page.return_to_player;
            self.focus = Control::List;
            self.focus_is_fallback = false;
        } else {
            self.activate(Control::Tab(0));
        }
    }

    fn focus_visible(&self) -> bool {
        self.hits
            .iter()
            .any(|(control, _, _)| *control == self.focus)
    }

    pub fn button_focused(&self, control: &Control) -> bool {
        self.show_button_focus && self.focus == *control
    }

    pub fn dialog_row_focused(&self) -> bool {
        self.show_button_focus
    }

    pub fn reconcile_focus(&mut self) -> bool {
        if self.dialog.is_some() || self.focus_visible() {
            return false;
        }
        let default = if self.focus == Control::List && self.tab == 1 && !self.expanded {
            self.hits
                .iter()
                .find(|(control, _, _)| *control == Control::Search)
        } else {
            None
        };
        if let Some((control, _, _)) = default.or_else(|| self.hits.first()) {
            self.focus = control.clone();
            self.focus_is_fallback = true;
            return true;
        }
        false
    }

    fn cycle_focus(&mut self, forward: bool) {
        let mut controls = Vec::new();
        for (control, _, _) in &self.hits {
            if !controls.contains(&control) {
                controls.push(control);
            }
        }
        if controls.is_empty() {
            return;
        }
        let current = if self.focus_is_fallback {
            None
        } else {
            controls.iter().position(|control| **control == self.focus)
        };
        let last = controls.len() - 1;
        let next = match (current, forward) {
            (Some(index), true) if index < last => index + 1,
            (Some(index), false) if index > 0 => index - 1,
            (_, true) => 0,
            (_, false) => last,
        };
        self.focus = controls[next].clone();
        self.show_button_focus = true;
        self.focus_is_fallback = false;
    }

    fn navigate_list(&mut self, key: K) {
        let index = self.index();
        let fallback = if matches!(key, K::Down | K::Right) {
            index + 1
        } else {
            index.saturating_sub(1)
        };
        self.focus = Control::List;
        self.focus_is_fallback = false;
        if self.expanded || !self.pages.is_empty() || !matches!(self.tab, 0 | 2) {
            self.select(fallback);
            return;
        }
        let cells = self.hits.iter().filter_map(|(control, area, index)| {
            (*control == Control::List)
                .then_some(index.map(|index| (index, area)))
                .flatten()
        });
        let Some((_, origin)) = cells.clone().find(|(row, _)| *row == index) else {
            self.select(fallback);
            return;
        };
        let vertical = matches!(key, K::Up | K::Down);
        let next = cells
            .filter_map(|(row, area)| {
                let dx =
                    i32::from(area.x + area.width / 2) - i32::from(origin.x + origin.width / 2);
                let dy = i32::from(area.y) - i32::from(origin.y);
                let (primary, across) = if vertical { (dy, dx) } else { (dx, dy) };
                let forward = matches!(key, K::Down | K::Right);
                if primary == 0 || (primary > 0) != forward || (!vertical && across != 0) {
                    return None;
                }
                Some(((primary.abs(), across.abs()), row))
            })
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, row)| row);
        self.select(next.unwrap_or(fallback));
    }

    pub fn key(&mut self, k: KeyEvent) {
        self.end_slider_drag();
        let code = k.code;
        if code == K::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if self.dialog.is_some() {
            if code == K::Char('u')
                && k.modifiers.contains(KeyModifiers::CONTROL)
                && let Some(Dialog::Text(TextInput::Proxy(..) | TextInput::CookieFile, value)) =
                    self.dialog.as_mut()
            {
                value.clear();
                return;
            }
            self.dialog_key(code);
            return;
        }
        match code {
            K::Char('+' | '=') => self.volume(5),
            K::Char('-') => self.volume(-5),
            K::Char('q') => self.quit = true,
            K::Char('?') => self.dialog = Some(Dialog::Help),
            K::Char(c @ '1'..='4') => self.activate(Control::Tab(c as usize - '1' as usize)),
            K::Char('/') => {
                self.activate(Control::Tab(1));
                self.dialog = Some(Dialog::Text(TextInput::Search, self.query.clone()))
            }
            K::Char('p') => self.activate(Control::Expand),
            K::Char('g') => {
                self.cfg.cover_mode = self.cfg.cover_mode.toggle();
                self.notice = format!(
                    "{} · {}",
                    self.t("Обложки", "Artwork"),
                    self.cfg.cover_mode.label()
                );
                self.config();
            }
            K::Char(' ') => self.toggle(),
            K::Char('b') => self.prev(),
            K::Char('n') => self.next(),
            K::Char('w') => self.wave(),
            K::Char('s') => self.activate(Control::Settings),
            K::Char('f') if self.tab == 1 && !self.expanded => {
                self.activate(Control::Filter((self.filter + 1) % FILTERS.len()))
            }
            K::Char('r') => {
                self.retry_visible_art();
                if let Some(page) = self.pages.last() {
                    if let Some((target, _)) = page.request.clone() {
                        let id = self.request(Target::Browse(target.clone()));
                        let page = self.pages.last_mut().unwrap();
                        page.busy = true;
                        page.error.clear();
                        page.request = Some((target, id));
                    }
                } else {
                    match self.tab {
                        0 => self.load_home(),
                        1 => self.search(),
                        2 => {
                            if let Some(t) = self.selected()
                                && t.kind == "local"
                            {
                                self.dialog = Some(Dialog::Text(
                                    TextInput::RenamePlaylist { original: t.id },
                                    t.title,
                                ))
                            }
                        }
                        3 => self.retry_job(),
                        _ => {}
                    }
                }
            }
            K::Char('c') if self.tab == 2 && !self.expanded && self.pages.is_empty() => {
                self.activate(Control::Create)
            }
            K::Char('e') => {
                if let Some(t) = self.selected()
                    && t.kind == "song"
                {
                    self.lib.enqueue(t);
                    self.notice = self.t("Добавлено в очередь", "Added to queue").into();
                    self.save()
                }
            }
            K::Char('d') => self.activate(Control::Download),
            K::Char('l') => self.activate(Control::Like),
            K::Char('u') => self.activate(Control::Dislike),
            K::Char('a') => self.activate(Control::Add),
            K::Delete | K::Char('x') => {
                let n = self.index();
                if self.expanded && n < self.lib.queue.len() {
                    self.lib.queue.remove(n);
                } else if let Some(p) = self.pages.last()
                    && p.item.kind == "local"
                {
                    if let Some(v) = self.lib.lists.get_mut(&p.item.id)
                        && n < v.len()
                    {
                        v.remove(n);
                    }
                } else if self.tab == 3 && self.pages.is_empty() {
                    if let Some((i, s, _)) = &self.worker
                        && *i == n
                    {
                        s.store(true, Ordering::Relaxed)
                    } else if let Some(j) = self.lib.jobs.get_mut(n)
                        && j.status == "Ожидает"
                    {
                        j.status = "Отменено".into()
                    }
                }
                self.select(n);
                self.save()
            }
            K::Char('K' | 'J') if self.expanded => {
                let n = self.qpos;
                let to = if code == K::Char('K') {
                    n.saturating_sub(1)
                } else {
                    n + 1
                };
                if to < self.lib.queue.len() && n < self.lib.queue.len() {
                    self.lib.queue.swap(n, to);
                    self.qpos = to;
                    self.save()
                }
            }
            K::Tab | K::BackTab => self.cycle_focus(code == K::Tab),
            K::Up | K::Down | K::Left | K::Right if self.focus_visible() => {
                self.show_button_focus = true;
                self.focus_is_fallback = false;
                if self.focus == Control::Seek && matches!(code, K::Left | K::Right) {
                    self.seek_preview = None;
                    self.command(json!([
                        "seek",
                        if code == K::Left { -10 } else { 10 },
                        "relative"
                    ]))
                } else {
                    if let Control::HomeShelf(index) = self.focus
                        && matches!(code, K::Up | K::Down)
                    {
                        let last = self.home_titles().len().saturating_sub(1);
                        self.focus = Control::HomeShelf(if code == K::Up {
                            index.saturating_sub(1)
                        } else {
                            (index + 1).min(last)
                        });
                    } else if self.focus == Control::Volume && matches!(code, K::Left | K::Right) {
                        self.volume(if code == K::Left { -5 } else { 5 });
                    } else {
                        self.navigate_list(code);
                    }
                }
            }
            K::Enter if self.focus_visible() => self.activate(self.focus.clone()),
            K::Char('i') if self.tab == 2 => self.refresh_account_playlists(),
            K::Esc => self.go_back(),
            _ => {}
        }
    }
    pub fn click(&mut self, x: u16, y: u16) {
        self.end_slider_drag();
        if self.dialog.is_some() {
            if let Some(&(action, _)) = self
                .dialog_hits
                .iter()
                .find(|(_, area)| area.contains((x, y).into()))
            {
                self.click_dialog(action);
                self.show_button_focus = false;
            }
            return;
        }
        if let Some((c, r, n)) = self
            .hits
            .iter()
            .rev()
            .find(|(_, r, _)| r.contains((x, y).into()))
            .cloned()
        {
            if let Some(n) = n {
                self.select(n)
            }
            let slider = match c {
                Control::Seek if self.playing && self.duration > 0. => Some(SliderKind::Seek),
                Control::Volume => Some(SliderKind::Volume {
                    initial: self.cfg.volume,
                }),
                _ => None,
            };
            if let Some(kind) = slider
                && r.width > 1
            {
                self.slider_drag = Some(SliderDrag {
                    kind,
                    rail: r,
                    column: x,
                    last_seek: None,
                });
                self.drag_slider(x, false);
            }
            self.activate(c)
        }
    }

    fn dragging_seek(&self) -> bool {
        self.slider_drag
            .as_ref()
            .is_some_and(|drag| matches!(drag.kind, SliderKind::Seek))
    }

    fn cancel_seek(&mut self) {
        if self.dragging_seek() {
            self.slider_drag = None;
        }
        self.seek_preview = None;
    }

    pub fn playhead(&self) -> f64 {
        self.seek_preview
            .map_or(self.position, |(target, _)| target)
    }

    pub fn tick_sliders(&mut self, now: Instant) -> bool {
        if let Some(drag) = &self.slider_drag
            && matches!(drag.kind, SliderKind::Seek)
        {
            if drag
                .last_seek
                .is_some_and(|(sent_x, _)| sent_x != drag.column)
            {
                self.drag_slider(drag.column, false);
            }
        } else if self.seek_preview.is_some_and(|(_, expires)| now >= expires) {
            self.seek_preview = None;
            return true;
        }
        false
    }

    pub fn drag_slider(&mut self, x: u16, release: bool) {
        let Some(drag) = self.slider_drag.as_mut() else {
            return;
        };
        let x = x.clamp(drag.rail.x, drag.rail.right() - 1);
        drag.column = x;
        let ratio = f64::from(x - drag.rail.x) / f64::from(drag.rail.width - 1);
        match drag.kind {
            SliderKind::Volume { initial } => {
                let volume = (ratio * 100.).round() as u8;
                if self.cfg.volume != volume {
                    self.set_volume(volume);
                }
                if release && initial != volume {
                    self.config();
                }
            }
            SliderKind::Seek => {
                let now = Instant::now();
                let target = ratio * self.duration;
                self.seek_preview = Some((target, now + Duration::from_secs(2)));
                if drag.last_seek.is_none_or(|(column, sent)| {
                    column != x
                        && (release || now.duration_since(sent) >= Duration::from_millis(50))
                }) {
                    drag.last_seek = Some((x, now));
                    self.command(json!(["seek", target, "absolute+exact"]));
                }
            }
        }
        if release {
            self.slider_drag = None;
        }
    }

    pub fn end_slider_drag(&mut self) {
        if let Some(drag) = &self.slider_drag {
            self.drag_slider(drag.column, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::mpsc;
    fn app() -> App {
        App::new(
            Library::default(),
            Config::default(),
            mpsc::channel().0,
            mpsc::channel().0,
            mpsc::channel().0,
            Arc::new(AtomicU64::new(0)),
        )
    }
    fn key(a: &mut App, c: char) {
        a.key(KeyEvent::from(K::Char(c)))
    }

    #[test]
    fn stale_or_failed_sign_in_leaves_the_current_account_in_place() {
        let mut a = app();
        a.cfg.set_session(Session::Firefox);
        a.login_req = Some(2);
        let file = Session::CookieFile("/tmp/test with spaces.txt".into());
        assert!(!a.event(Event::Login(1, file.clone(), Ok("Old account".into()))));
        assert!(a.logging_in());
        assert!(a.event(Event::Login(2, file, Err("Could not verify".into()))));
        assert!(!a.logging_in());
        assert_eq!(a.cfg.session(), Session::Firefox);
    }
    #[test]
    fn volume_limits_and_legacy_settings() {
        let legacy: Config =
            serde_json::from_value(json!({"dir":"/tmp","format":"original","ascii":true})).unwrap();
        assert_eq!(legacy.volume, 100);
        assert!(!legacy.firefox);
        let mut a = app();
        let (ipc, commands) = mpsc::channel();
        a.ipc = ipc;
        key(&mut a, '-');
        assert_eq!(a.cfg.volume, 95);
        assert_eq!(
            commands.recv().unwrap()["command"],
            json!(["set_property", "volume", 95])
        );
        a.playing = true;
        key(&mut a, '=');
        assert_eq!(
            commands.recv().unwrap()["command"],
            json!(["set_property", "volume", 100])
        );
        a.cfg.volume = 2;
        key(&mut a, '-');
        assert_eq!(a.cfg.volume, 0);
        a.dialog = Some(Dialog::Text(TextInput::Search, String::new()));
        key(&mut a, '+');
        assert_eq!(a.cfg.volume, 0);
    }

    #[test]
    fn slider_drag_captures_the_rail_and_commits_on_release() -> anyhow::Result<()> {
        for (columns, rows, expanded) in [(80, 24, false), (120, 36, true)] {
            let mut a = app();
            a.expanded = expanded;
            a.playing = true;
            a.duration = 240.;
            a.mpv_load = MpvLoad::Active(MpvEntry {
                generation: 1,
                id: 2,
            });
            let (ipc, commands) = mpsc::channel();
            a.ipc = ipc;
            let (store, writes) = mpsc::channel();
            a.store = store;
            let mut terminal = Terminal::new(TestBackend::new(columns, rows))?;
            terminal.draw(|f| crate::ui::draw(f, &mut a))?;
            let rail =
                |control: Control| a.hits.iter().find(|(hit, _, _)| *hit == control).unwrap().1;
            let volume = rail(Control::Volume);
            let seek = rail(Control::Seek);

            a.click(volume.x, volume.y);
            a.drag_slider(columns - 1, false);
            assert_eq!(
                commands.try_recv()?["command"],
                json!(["set_property", "volume", 0])
            );
            assert_eq!(
                commands.try_recv()?["command"],
                json!(["set_property", "volume", 100])
            );
            assert!(writes.try_recv().is_err());
            a.drag_slider(0, true);
            assert_eq!(
                commands.try_recv()?["command"],
                json!(["set_property", "volume", 0])
            );
            assert!(matches!(writes.try_recv()?, WriteOp::Config(c) if c.volume == 0));
            a.drag_slider(columns - 1, false);
            assert!(commands.try_recv().is_err());
            assert!(writes.try_recv().is_err());

            a.click(seek.x, seek.y);
            assert_eq!(
                commands.try_recv()?["command"],
                json!(["seek", 0., "absolute+exact"])
            );
            a.drag_slider(columns - 1, false);
            assert_eq!(a.playhead(), a.duration);
            a.drag_slider(columns - 1, true);
            assert_eq!(
                commands.try_recv()?["command"],
                json!(["seek", 240., "absolute+exact"])
            );
            let position = |value| {
                json!({"event":"property-change","name":"time-pos","data":value,
                "playlist_entry_id":2,"player_generation":1})
            };
            a.playback_event(position(3.));
            assert_eq!(a.playhead(), 240.);
            a.playback_event(position(239.5));
            assert_eq!(a.playhead(), 239.5);
            assert!(a.seek_preview.is_none());
            assert!(writes.try_recv().is_err());
        }
        Ok(())
    }

    #[test]
    fn wheel_adjusts_volume_one_point_only_over_the_visible_slider() -> anyhow::Result<()> {
        let mut a = app();
        a.cfg.volume = 42;
        a.expanded = true;
        a.lib.enqueue(Item::group("song", "a", "One"));
        a.lib.enqueue(Item::group("song", "b", "Two"));
        let (ipc, commands) = mpsc::channel();
        a.ipc = ipc;
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| crate::ui::draw(frame, &mut a))?;
        let rail = a
            .hits
            .iter()
            .find(|(control, _, _)| *control == Control::Volume)
            .unwrap()
            .1;
        a.scroll(rail.x, rail.y, false);
        assert_eq!(
            commands.try_recv()?["command"],
            json!(["set_property", "volume", 43])
        );
        a.scroll(rail.x, rail.y, true);
        assert_eq!(
            commands.try_recv()?["command"],
            json!(["set_property", "volume", 42])
        );
        assert_eq!(a.qpos, 0);
        a.scroll(rail.x, rail.y - 1, true);
        assert_eq!(a.qpos, 1);
        a.activate(Control::Settings);
        a.scroll(rail.x, rail.y, true);
        assert_eq!(a.setting, 1);
        assert!(commands.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn finishing_a_track_during_scrubbing_cancels_the_mouse_gesture() {
        let mut a = app();
        a.playing = true;
        a.duration = 180.;
        a.mpv_load = MpvLoad::Active(MpvEntry {
            generation: 1,
            id: 2,
        });
        a.hits.push((Control::Seek, Rect::new(0, 0, 20, 1), None));
        let (ipc, commands) = mpsc::channel();
        a.ipc = ipc;
        a.click(19, 0);
        assert!(commands.try_recv().is_ok());
        a.playback_event(json!({"event":"end-file", "reason":"eof",
            "playlist_entry_id":2, "player_generation":1}));
        a.drag_slider(10, true);
        assert!(!a.dragging_seek());
        assert!(a.seek_preview.is_none());
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn ignores_delayed_results_for_duplicate_positions_and_old_attempts() {
        let mut a = app();
        let (ipc, commands) = mpsc::channel();
        a.ipc = ipc;
        let track = Item::group("song", "abcdefghijk", "Same track");
        let first = a.lib.entry(track.clone());
        let second = a.lib.entry(track);
        assert_ne!(first.entry_id, second.entry_id);
        let old = a.begin_playback_request(first.entry_id);
        let current = a.begin_playback_request(second.entry_id);
        a.lib.current_entry_id = Some(second.entry_id);
        a.pending = true;
        let file = || Ok(backend::Source::File("/tmp/fixture.wav".into()));
        assert!(!a.event(Event::Source(old, file())));
        assert!(!a.event(Event::Source(
            PlaybackRequest {
                serial: current.serial,
                entry_id: first.entry_id,
            },
            file()
        )));
        assert!(commands.try_recv().is_err());
        assert!(a.event(Event::Source(current, file())));
        assert_eq!(
            commands
                .try_iter()
                .filter(|cmd| cmd["command"][0] == "loadfile")
                .count(),
            1
        );
        assert!(a.event(Event::Audio(
            json!({"request_id":current.serial,"error":"success","data":{"playlist_entry_id":20}})
        )));
        assert!(!a.event(Event::Audio(
            json!({"request_id":old.serial,"error":"success","data":{"playlist_entry_id":19}})
        )));
        assert!(matches!(
            a.mpv_load,
            MpvLoad::Active(MpvEntry {
                generation: 0,
                id: 20
            })
        ));
        let retry = a.begin_playback_request(second.entry_id);
        assert!(!a.event(Event::Source(current, file())));
        assert_eq!(a.playback_serial.load(Ordering::Acquire), retry.serial);
    }

    #[test]
    fn mpv_startup_failures_share_three_retries_for_one_queue_entry() -> anyhow::Result<()> {
        let mut a = app();
        let (events, received) = mpsc::channel();
        a.tx = events;
        let audio_file = tempfile::NamedTempFile::new()?;
        std::fs::write(audio_file.path(), b"test audio")?;
        a.playback_files = vec![audio_file.path().into()];

        let current = a.lib.entry(Item::group("song", "abcdefghijk", "Track"));
        let entry_id = current.entry_id;
        a.lib.current = Some(current.track);
        a.lib.current_entry_id = Some(entry_id);
        a.lib
            .enqueue(Item::group("song", "abcdefghijk", "Next copy"));
        let next_id = a.lib.queue[0].entry_id;
        a.pending = true;
        let initial = a.begin_playback_request(entry_id);
        assert!(a.event(Event::Source(
            initial,
            Ok(backend::Source::File(audio_file.path().into()))
        )));

        for attempt in 0..=PLAYBACK_RETRY_DELAYS.len() {
            let request = a.play_req.unwrap();
            let reply = |error| {
                Event::Audio(json!({
                    "request_id": request.serial, "player_generation": 1, "error": error,
                    "data": {"playlist_entry_id": 20 + attempt},
                }))
            };
            let end = || {
                Event::Audio(json!({
                    "event": "end-file", "player_generation": 1, "playlist_entry_id": 20 + attempt,
                    "reason": "error", "file_error": "loading failed",
                }))
            };
            match attempt {
                0 => {
                    // The failure can arrive before mpv replies to loadfile.
                    assert!(!a.event(end()));
                    assert!(a.event(reply("success")));
                }
                1 => assert!(a.event(reply("error running command"))),
                2 => assert!(a.event(Event::PlayerError(
                    Some(request.serial),
                    backend::MPV_IPC_CLOSED.into(),
                ))),
                _ => {
                    assert!(a.event(reply("success")));
                    assert!(a.event(end()));
                }
            }
            assert_eq!(a.lib.current_entry_id, Some(entry_id));
            assert_eq!(a.lib.queue.len(), 1);
            assert_eq!(a.lib.queue[0].entry_id, next_id);
            assert!(!a.playing);
            if attempt < PLAYBACK_RETRY_DELAYS.len() {
                assert!(a.pending);
                assert_eq!(a.playback_retries, attempt + 1);
                let retry = a.play_req.unwrap();
                assert!(retry.serial > request.serial);
                assert!(!a.event(reply("error running command")));
                assert!(!a.event(Event::PlayerError(
                    Some(request.serial),
                    "late error".into()
                )));
                a.run_playback_retry(a.playback_retry_at.unwrap());
                let event = received.recv_timeout(Duration::from_secs(2))?;
                assert!(matches!(&event, Event::Source(resolved, Ok(_)) if *resolved == retry));
                assert!(a.event(event));
            }
        }
        assert!(!a.pending);
        assert!(a.playback_retry_at.is_none());
        assert!(a.notice.contains("loading failed"));
        assert!(received.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn late_mpv_events_from_an_old_process_cannot_interrupt_a_loaded_track() {
        let mut a = app();
        let current = a.lib.entry(Item::group("song", "abcdefghijk", "Track"));
        a.lib.current = Some(current.track);
        a.lib.current_entry_id = Some(current.entry_id);
        a.pending = true;
        a.expanded = true;
        a.spectrum_area = Some(Rect::new(0, 0, 40, 4));
        let request = a.begin_playback_request(current.entry_id);
        a.mpv_load = MpvLoad::Awaiting(vec![]);
        assert!(a.event(Event::Audio(json!({
            "request_id": request.serial, "error": "success", "player_generation": 2,
            "data": {"playlist_entry_id": 1},
        }))));
        assert!(a.event(Event::Audio(json!({
            "event": "file-loaded", "player_generation": 2, "playlist_entry_id": 1,
            "player_pid": 1234,
        }))));
        assert_eq!(a.spectrum_source(), Some(1234));
        assert!(!a.event(Event::Audio(json!({
            "event": "file-loaded", "player_generation": 1, "playlist_entry_id": 1,
            "player_pid": 1111,
        }))));
        assert_eq!(a.spectrum_source(), Some(1234));
        assert!(!a.event(Event::Audio(json!({
            "event": "end-file", "player_generation": 1, "playlist_entry_id": 1,
            "reason": "error", "file_error": "loading failed",
        }))));
        assert!(a.playing);
        assert!(a.playback_retry_at.is_none());
        assert!(a.event(Event::Audio(json!({
            "event": "property-change", "name": "pause", "data": true,
            "player_generation": 2, "playlist_entry_id": 1,
        }))));
        assert_eq!(a.spectrum_source(), None);
        a.paused = false;
        a.expanded = false;
        assert_eq!(a.spectrum_source(), Some(1234));
        a.cfg.menu_effects = false;
        assert_eq!(a.spectrum_source(), None);
    }

    #[test]
    fn browse_responses_stay_with_their_page_and_request() {
        let mut a = app();
        let artist = BrowseTarget::Artist("UCexample".into());
        let album = BrowseTarget::Album("MPREexample".into());
        let artist_id = 1;
        let album_id = 2;
        a.pages = [
            (
                Item::group("artist", "UCexample", "Artist"),
                artist.clone(),
                artist_id,
            ),
            (
                Item::group("album", "MPREexample", "Album"),
                album.clone(),
                album_id,
            ),
        ]
        .into_iter()
        .map(|(item, target, id)| Page {
            item,
            request: Some((target, id)),
            rows: Vec::new(),
            pos: 0,
            busy: true,
            error: String::new(),
            return_to_player: false,
        })
        .collect();
        let response = |id, target| {
            Event::Catalog(CatalogResponse {
                id,
                target: Target::Browse(target),
                result: Ok(Vec::new()),
            })
        };
        assert!(!a.event(response(album_id, artist.clone())));
        assert!(a.pages[1].busy);
        assert!(a.event(response(artist_id, artist)));
        assert!(!a.pages[0].busy);
        assert!(a.pages[1].busy);
        a.key(KeyEvent::from(K::Esc));
        assert!(!a.event(response(album_id, album)));
        assert_eq!(a.pages[0].item.title, "Artist");
    }

    #[test]
    fn queue_reorder_preserves_entry_ids() {
        let mut a = app();
        a.lib.enqueue(Item::group("song", "first", "First"));
        a.lib.enqueue(Item::group("song", "second", "Second"));
        let second = a.lib.queue[1].entry_id;
        a.expanded = true;
        key(&mut a, 'J');
        assert_eq!(a.lib.queue[0].entry_id, second);
        key(&mut a, 'x');
        assert_eq!(a.lib.queue[0].entry_id, second);
    }

    #[test]
    fn a_new_collection_replaces_the_old_queue_and_invalidates_playback() -> anyhow::Result<()> {
        let mut a = app();
        let old_track = Item::group("song", "old-track01", "Old playlist");
        let first = Item::group("song", "new-track01", "New first track");
        let last = Item::group("song", "new-track02", "New last track");
        let _source = offline_sources(&mut a, &[&old_track.id, &first.id, &last.id])?;
        a.play_selected_track(old_track.clone());
        let old_request = a.play_req.unwrap();
        a.past.push(a.current_entry().unwrap());
        for _ in 0..2200 {
            a.lib.enqueue(old_track.clone());
        }
        a.qpos = 100;
        a.lib.lists.insert(
            "New".into(),
            vec![first.clone(), last.clone(), last.clone()],
        );
        a.open(Item::group("local", "New", "New"), None);
        a.activate(Control::PlayAll);

        assert_eq!(a.lib.current.as_ref(), Some(&first));
        assert_eq!(a.rows().len(), 3);
        assert_eq!(a.lib.queue.len(), 2);
        assert_eq!(a.lib.queue[0].track, last);
        assert_eq!(a.lib.queue[1].track, last);
        assert_ne!(a.lib.queue[0].entry_id, a.lib.queue[1].entry_id);
        assert!(a.past.is_empty());
        assert_eq!(a.qpos, 0);
        assert!(!a.event(Event::Source(
            old_request,
            Ok(backend::Source::File("old.wav".into()))
        )));

        a.select(1);
        a.activate(Control::List);
        assert_eq!(a.lib.current.as_ref(), Some(&last));
        assert_eq!(a.lib.queue.len(), 1);
        assert_eq!(a.lib.queue[0].track, last);
        a.activate(Control::QueueAll);
        assert_eq!(a.lib.queue.len(), 4);
        assert_eq!(a.lib.queue[1].track, first);
        Ok(())
    }

    fn offline_sources(a: &mut App, ids: &[&str]) -> anyhow::Result<tempfile::NamedTempFile> {
        let source = tempfile::NamedTempFile::new()?;
        std::fs::write(source.path(), b"test audio")?;
        for id in ids {
            a.lib.jobs.push(Job {
                track: Item::group("song", id, id),
                format: String::new(),
                dir: PathBuf::new(),
                status: "Готово".into(),
                path: Some(source.path().to_owned()),
                error: String::new(),
            });
        }
        Ok(source)
    }

    fn radio_event(id: u64, seed: &str, tracks: &[&str]) -> Event {
        let rows = tracks.iter().map(|id| {
            json!({"kind":"song","id":id,"title":id,"artist":"","cover":"","aid":"","seconds":0})
        }).collect::<Vec<_>>();
        Event::Catalog(CatalogResponse {
            id,
            target: Target::Radio(seed.into()),
            result: Ok(serde_json::from_value(json!(rows)).unwrap()),
        })
    }

    #[test]
    fn selecting_a_track_from_home_search_or_downloads_starts_a_fresh_queue() -> anyhow::Result<()>
    {
        let old = Item::group("song", "old-track01", "Old playlist");
        let single = Item::group("song", "new-track01", "Chosen song");
        for tab in [0, 1, 3] {
            let mut a = app();
            let _file = offline_sources(&mut a, &[&single.id, &old.id])?;
            a.play_selected_track(old.clone());
            let old_entry = a.current_entry().unwrap();
            a.radio_req = Some((42, old_entry.entry_id));
            a.past.push(old_entry);
            a.lib.enqueue(old.clone());
            a.tab = tab;
            a.lib.record(single.clone());
            a.results = serde_json::from_value(json!([single]))?;
            a.activate(Control::List);

            assert_eq!(a.lib.current.as_ref().unwrap().id, single.id);
            assert!(a.lib.queue.is_empty() && a.past.is_empty());
            assert!(!a.event(radio_event(42, &old.id, &["related0000"])));
        }
        Ok(())
    }

    #[test]
    fn resuming_and_jumping_keep_the_selected_queue_position_identity() -> anyhow::Result<()> {
        let mut a = app();
        let track = Item::group("song", "duplicate01", "Same song");
        let _file = offline_sources(&mut a, &[&track.id])?;
        a.play_selected_track(track.clone());
        let current = a.current_entry().unwrap();
        for _ in 0..4 {
            a.lib.enqueue(track.clone());
        }
        let entries = a.lib.queue.clone();
        a.pending = false;
        a.toggle();
        assert_eq!(a.current_entry(), Some(current.clone()));
        assert_eq!(a.lib.queue, entries);

        a.expanded = true;
        a.select(2);
        a.activate(Control::List);
        assert_eq!(a.current_entry(), Some(entries[2].clone()));
        assert_eq!(a.lib.queue, entries[3..]);
        assert_eq!(a.past, [current]);
        assert_eq!(a.qpos, 0);
        a.next();
        assert_eq!(a.current_entry(), Some(entries[3].clone()));
        assert!(a.lib.queue.is_empty());
        Ok(())
    }

    #[test]
    fn radio_deduplicates_tracks_and_ignores_a_response_after_switching() -> anyhow::Result<()> {
        let mut a = app();
        let seed = "seed-track1";
        let _source = offline_sources(&mut a, &[seed, "related0000"])?;
        a.play_selected_track(Item::group("song", seed, "Last track"));
        let previous = a.lib.current_entry_id.unwrap();
        a.lib
            .record(Item::group("song", "recenttrack", "Recent track"));
        a.radio_req = Some((10, previous));
        assert!(!a.event(radio_event(9, seed, &["related0000"])));
        assert!(a.event(radio_event(
            10,
            seed,
            &[
                seed,
                "recenttrack",
                "related0000",
                "related0000",
                "related0001"
            ]
        )));
        assert_eq!(a.lib.current.as_ref().unwrap().id, "related0000");
        assert_eq!(a.lib.queue.len(), 1);
        assert_eq!(a.lib.queue[0].id, "related0001");

        a.radio_req = Some((11, a.lib.current_entry_id.unwrap()));
        a.lib.lists.insert(
            "Another".into(),
            vec![Item::group("song", seed, "A fresh playlist")],
        );
        a.open(Item::group("local", "Another", "Another"), None);
        a.activate(Control::PlayAll);
        assert!(!a.event(radio_event(11, "related0000", &["related0002"])));
        assert_eq!(a.lib.current.as_ref().unwrap().id, seed);
        assert!(a.lib.queue.is_empty());
        Ok(())
    }

    #[test]
    fn an_explicitly_added_track_takes_priority_over_pending_radio() -> anyhow::Result<()> {
        let mut a = app();
        let seed = "seed-track1";
        let _source = offline_sources(&mut a, &[seed, "manualtrack"])?;
        a.play_selected_track(Item::group("song", seed, "Last track"));
        a.radio_req = Some((2, a.lib.current_entry_id.unwrap()));
        let manual = Item::group("song", "manualtrack", "Manually added");
        a.lib.enqueue(manual.clone());
        assert!(a.event(radio_event(2, seed, &["related0000"])));
        assert_eq!(a.lib.current.as_ref(), Some(&manual));
        assert!(a.lib.queue.is_empty());
        assert!(a.radio_req.is_none());
        Ok(())
    }

    #[test]
    fn reactions_playlists_and_sqlite() -> anyhow::Result<()> {
        let mut a = app();
        let t = Item::group("song", "T", "Песня");
        a.lib.current = Some(t.clone());
        a.expanded = true;
        key(&mut a, 'l');
        key(&mut a, 'u');
        assert_eq!(a.lib.reactions["T"].0, -1);
        key(&mut a, 'u');
        assert!(a.lib.reactions.is_empty());
        key(&mut a, 'l');
        a.lib.lists.insert("A".into(), vec![]);
        a.lib.lists.insert("B".into(), vec![]);
        for _ in 0..2 {
            key(&mut a, 'a');
            key(&mut a, ' ');
            a.key(KeyEvent::from(K::Down));
            key(&mut a, ' ');
            a.key(KeyEvent::from(K::Enter));
        }
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path().into(), Language::Russian)?;
        db.save(&a.lib)?;
        drop(db);
        let saved = Store::open(dir.path().into(), Language::Russian)?.load()?;
        assert_eq!(saved.lists["A"], vec![t.clone()]);
        assert_eq!(saved.lists["B"], vec![t]);
        assert_eq!(saved.reactions["T"].0, 1);
        Ok(())
    }

    #[test]
    fn rename_playlist_keeps_its_target_and_tracks() -> anyhow::Result<()> {
        let mut a = app();
        let track_a = Item::group("song", "first", "First");
        let track_b = Item::group("song", "second", "Second");
        a.lib.lists.insert("A".into(), vec![track_a.clone()]);
        a.lib.lists.insert("B".into(), vec![track_b.clone()]);
        a.lib.recent_playlists = vec![
            Item::group("local", "A", "A"),
            Item::group("playlist", "A", "Remote A"),
        ];
        a.activate(Control::Tab(2));
        a.select(2);
        let directory = tempfile::tempdir()?;
        let store = Store::open(directory.path().to_owned(), Language::Russian)?;
        store.save(&a.lib)?;
        let (writer, thread) = backend::writer(store, a.tx.clone());
        a.store = writer;

        key(&mut a, 'r');
        a.scroll(0, 0, true);
        assert_eq!(a.selected().unwrap().id, "A");
        // A selection change from any source must still leave the dialog bound to A.
        a.select(3);
        assert_eq!(a.selected().unwrap().id, "B");
        a.key(KeyEvent::from(K::Backspace));
        key(&mut a, 'R');
        a.key(KeyEvent::from(K::Enter));
        assert!(a.dialog.is_none());
        assert_eq!(a.selected().unwrap().id, "R");
        drop(a);
        thread.join().unwrap();

        let saved = Store::open(directory.path().to_owned(), Language::Russian)?.load()?;
        assert!(!saved.lists.contains_key("A"));
        assert_eq!(saved.lists["R"], vec![track_a]);
        assert_eq!(saved.lists["B"], vec![track_b]);
        assert_eq!(saved.recent_playlists[0], Item::group("local", "R", "R"));
        assert_eq!(
            saved.recent_playlists[1],
            Item::group("playlist", "A", "Remote A")
        );
        Ok(())
    }

    #[test]
    fn rename_playlist_never_writes_when_cancelled_unchanged_or_missing() {
        let mut a = app();
        let (writer, writes) = mpsc::channel();
        a.store = writer;
        a.lib.lists.insert("A".into(), Vec::new());
        a.lib.lists.insert("B".into(), Vec::new());
        a.activate(Control::Tab(2));
        a.select(2);

        key(&mut a, 'r');
        a.key(KeyEvent::from(K::Enter));
        assert!(a.dialog.is_none());
        key(&mut a, 'r');
        a.key(KeyEvent::from(K::Backspace));
        key(&mut a, 'B');
        a.key(KeyEvent::from(K::Enter));
        assert!(a.dialog.is_some());
        assert_eq!(a.notice, "Такой плейлист уже есть");
        a.key(KeyEvent::from(K::Esc));
        assert!(a.dialog.is_none());
        assert!(a.lib.lists.contains_key("A"));
        assert!(writes.try_recv().is_err());

        key(&mut a, 'r');
        a.lib.lists.remove("A");
        a.key(KeyEvent::from(K::Backspace));
        key(&mut a, 'R');
        a.key(KeyEvent::from(K::Enter));
        assert!(a.dialog.is_none());
        assert_eq!(a.notice, "Плейлист больше не существует");
        assert_eq!(
            a.lib.lists.keys().map(String::as_str).collect::<Vec<_>>(),
            ["B"]
        );
        assert!(writes.try_recv().is_err());
    }

    #[test]
    fn artwork_retries_visible_failures_with_backoff_and_no_duplicates() {
        let mut a = app();
        let url = "https://example.test/cover.png";
        let hidden = "https://example.test/hidden.png";
        a.fetching.insert(url.into());
        a.art(url);
        a.art(url);
        assert_eq!(a.fetching.len(), 1);
        assert!(a.event(Event::Art(url.into(), None)));
        assert!(!a.event(Event::Art(url.into(), None)));
        let now = Instant::now();
        assert!(!a.art_retry_due(now));
        assert!(a.art_retry_due(now + Duration::from_secs(1)));

        a.fetching.insert(url.into());
        assert!(!a.art_retry_due(now + Duration::from_secs(1)));
        assert!(a.event(Event::Art(url.into(), None)));
        let now = Instant::now();
        assert!(!a.art_retry_due(now + Duration::from_secs(1)));
        assert!(a.art_retry_due(now + Duration::from_secs(3)));

        a.fetching.insert(url.into());
        assert!(a.event(Event::Art(url.into(), None)));
        assert!(!a.art_retry_due(Instant::now() + Duration::from_secs(60)));
        a.art_retries.entry(hidden.into()).or_default().failed(now);
        a.tab = 2;
        key(&mut a, 'r');
        assert!(!a.art_retries.contains_key(url));
        assert!(a.art_retries.contains_key(hidden));
    }

    #[test]
    fn only_large_player_cover_uses_pixelation_and_modal_preserves_hd() -> anyhow::Result<()> {
        use crate::graphics::Image;
        let mut a = app();
        let cover = "https://example.test/cover.png";
        let mut track = Item::group("song", "fixture", "Test");
        track.cover = cover.into();
        a.lib.current = Some(track.clone());
        a.lib.enqueue(track);
        a.arts.insert(
            cover.into(),
            Artwork {
                thumbnail: ArtworkImage {
                    png: "aA==".into(),
                    pixel_png: "aQ==".into(),
                    pixels: vec![[10, 20, 30]; Artwork::SIZE * Artwork::SIZE],
                },
                fit: None,
            },
        );
        a.native_art = true;
        a.expanded = true;
        a.cfg.cover_mode = CoverMode::Pixel;
        let mut term = Terminal::new(TestBackend::new(120, 36))?;
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        assert_eq!(
            a.art_placements
                .iter()
                .filter(|placement| matches!(
                    placement.image,
                    Image::Cover {
                        pixelated: true,
                        ..
                    }
                ))
                .count(),
            1
        );
        let queue_row = a
            .hits
            .iter()
            .find(|(control, _, _)| *control == Control::List)
            .unwrap()
            .1;
        assert!(a.art_placements.iter().any(|placement| {
            matches!(
                placement.image,
                Image::Cover {
                    pixelated: false,
                    ..
                }
            ) && placement.area.intersection(queue_row) == placement.area
        }));

        a.cfg.cover_mode = CoverMode::Hd;
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        let covers = a
            .art_placements
            .iter()
            .filter(|p| p.cover_url().is_some())
            .cloned()
            .collect::<Vec<_>>();
        a.dialog = Some(Dialog::Settings);
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        let behind = a
            .art_placements
            .iter()
            .filter(|p| p.cover_url().is_some())
            .cloned()
            .collect::<Vec<_>>();
        assert!(covers == behind);
        Ok(())
    }

    #[test]
    fn compact_layout_preserves_seek_and_transport() -> anyhow::Result<()> {
        for (w, h) in [(120, 36), (80, 24)] {
            let mut a = app();
            let (tx, rx) = mpsc::channel();
            a.ipc = tx;
            a.playing = true;
            let mut term = Terminal::new(TestBackend::new(w, h))?;
            for _ in 0..2 {
                term.draw(|f| crate::ui::draw(f, &mut a))?;
                let seek = a
                    .hits
                    .iter()
                    .find(|(c, _, _)| *c == Control::Seek)
                    .unwrap()
                    .1;
                assert!(seek.width > 8 && seek.right() <= w && seek.bottom() <= h);
                key(&mut a, 'p');
                assert!(a.playing);
                assert!(rx.try_recv().is_err());
            }
        }
        Ok(())
    }

    fn click_dialog_action(a: &mut App, action: DialogAction) {
        let area = a
            .dialog_hits
            .iter()
            .find(|(hit, _)| *hit == action)
            .unwrap()
            .1;
        a.click(area.x, area.y);
    }

    #[test]
    fn update_settings_fit_and_show_separate_results() -> anyhow::Result<()> {
        let mut a = app();
        a.cfg.language = Language::English;
        key(&mut a, 's');
        let mut terminal = Terminal::new(TestBackend::new(46, 15))?;
        for _ in 0..CHECK_UPDATE_SETTING {
            a.key(KeyEvent::from(K::Down));
        }
        a.event(Event::ReleaseChecked(Ok(Some("v1.2.3".into()))));
        terminal.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(
            a.dialog_hits
                .iter()
                .any(|(action, _)| *action == DialogAction::Row(CHECK_UPDATE_SETTING))
        );
        assert_eq!(a.available_update(), Some("v1.2.3"));

        a.key(KeyEvent::from(K::Down));
        terminal.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(
            a.dialog_hits
                .iter()
                .any(|(action, _)| *action == DialogAction::Row(INSTALL_UPDATE_SETTING))
        );
        assert_eq!(a.install_message(), "Press Enter to open the installer");
        a.event(Event::InstallFinished(Ok(())));
        assert_eq!(a.install_message(), "After installing, restart the player");

        a.key(KeyEvent::from(K::Down));
        a.event(Event::LauncherUpdated(Ok(())));
        terminal.draw(|frame| crate::ui::draw(frame, &mut a))?;
        let screen = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        for label in [
            "Check for updates",
            "Install update",
            "Update launcher",
            "Available v1.2.3",
            "Launcher updated",
        ] {
            assert!(screen.contains(label), "{label}");
        }
        assert!(
            a.dialog_hits
                .iter()
                .any(|(action, _)| *action == DialogAction::Row(UPDATE_LAUNCHER_SETTING))
        );

        a.event(Event::ReleaseChecked(Err(updates::Error::Fetch)));
        assert_eq!(a.release_message(), "Could not reach GitHub");
        assert_eq!(a.launcher_message(), "Launcher updated");
        Ok(())
    }

    #[test]
    fn english_language_is_saved_and_updates_the_interface() -> anyhow::Result<()> {
        let mut a = app();
        let (writer, writes) = mpsc::channel();
        a.store = writer;
        let mut term = Terminal::new(TestBackend::new(80, 24))?;
        let screen = |term: &Terminal<TestBackend>| {
            term.backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        key(&mut a, 's');
        term.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(screen(&term).contains("Язык / Language  Русский"));
        click_dialog_action(&mut a, DialogAction::Row(LANGUAGE_SETTING));
        term.draw(|frame| crate::ui::draw(frame, &mut a))?;
        for label in ["Settings", "Language  English"] {
            assert!(screen(&term).contains(label), "{label}");
        }
        let WriteOp::Config(saved) = writes.try_recv()? else {
            panic!("expected saved config");
        };
        let restored: Config = serde_json::from_slice(&serde_json::to_vec(&saved)?)?;
        assert_eq!(restored.language, Language::English);
        assert_eq!(a.cfg.language, Language::English);

        a.key(KeyEvent::from(K::Esc));
        term.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(screen(&term).contains("No track selected"));
        key(&mut a, '3');
        term.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(screen(&term).contains("Liked Music"));
        assert!(screen(&term).contains("History"));

        key(&mut a, 's');
        for _ in 0..LANGUAGE_SETTING {
            a.key(KeyEvent::from(K::Down));
        }
        a.key(KeyEvent::from(K::Enter));
        term.draw(|frame| crate::ui::draw(frame, &mut a))?;
        assert!(screen(&term).contains("Настройки"));
        assert_eq!(a.cfg.language, Language::Russian);
        Ok(())
    }

    #[test]
    fn spectrum_is_visible_on_empty_search_and_behind_populated_results() -> anyhow::Result<()> {
        for (columns, rows) in [(80, 24), (120, 36)] {
            let mut a = app();
            a.tab = 1;
            a.playing = true;
            a.playback_pid = Some(42);
            a.search_state = "Enter a search term".into();
            let mut term = Terminal::new(TestBackend::new(columns, rows))?;
            for count in [0, 20] {
                a.results = serde_json::from_value(json!((0..count).map(|id| json!({
                    "kind":"song", "id":id.to_string(), "title":"猫 Echo", "artist":"Wide Artist",
                    "aid":"artist", "cover":"", "seconds":84,
                })).collect::<Vec<_>>()))?;
                a.spectrum = [0; BARS];
                let mut scene = None;
                term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
                let quiet = term.backend().buffer().clone();
                let hits = a.hits.clone();
                a.spectrum = [90; BARS];
                term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
                let active = term.backend().buffer();
                assert_eq!(hits, a.hits);
                let mut bars = 0;
                let mut wide_text = 0;
                for y in 0..rows {
                    for x in 0..columns {
                        if quiet[(x, y)].symbol() == "猫" {
                            wide_text += 1;
                            assert_eq!(quiet[(x + 1, y)], active[(x + 1, y)]);
                        }
                        if quiet[(x, y)] != active[(x, y)] {
                            assert_eq!(quiet[(x, y)].symbol(), " ");
                            bars += 1;
                        }
                    }
                }
                assert!(
                    bars >= 30,
                    "{columns}x{rows}, {count} results: {bars} bar cells"
                );
                assert!(count == 0 || wide_text > 0);
            }
        }
        Ok(())
    }

    #[test]
    fn menu_bars_fill_empty_space_inside_clickable_collection_cards() -> anyhow::Result<()> {
        let mut a = app();
        a.playing = true;
        a.playback_pid = Some(42);
        for id in ["A", "B", "C", "D"] {
            a.lib.recent_playlists.push(Item::group("playlist", id, id));
            a.lib.lists.insert(id.into(), Vec::new());
        }
        let mut term = Terminal::new(TestBackend::new(120, 36))?;
        for tab in [0, 2] {
            a.tab = tab;
            a.spectrum = [0; BARS];
            let mut scene = None;
            term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
            let quiet = term.backend().buffer().clone();
            let hits = a.hits.clone();
            a.spectrum = [100; BARS];
            term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
            let active = term.backend().buffer();
            assert_eq!(hits, a.hits);
            let mut lit_cards = 0;
            for (_, area, _) in hits
                .iter()
                .filter(|(control, _, _)| *control == Control::List)
            {
                let mut bars = 0;
                for y in area.y..area.bottom() {
                    for x in area.x..area.right() {
                        if quiet[(x, y)] != active[(x, y)] {
                            assert_eq!(quiet[(x, y)].symbol(), " ");
                            bars += 1;
                        }
                    }
                }
                if bars >= 3 {
                    lit_cards += 1;
                }
            }
            assert!(
                lit_cards >= 2,
                "tab {tab}: only {lit_cards} transparent cards"
            );
        }
        Ok(())
    }

    #[test]
    fn menu_motion_updates_only_background_and_turns_off_live() -> anyhow::Result<()> {
        let mut a = app();
        let (writer, writes) = mpsc::channel();
        a.store = writer;
        a.playing = true;
        a.playback_pid = Some(42);
        let mut term = Terminal::new(TestBackend::new(80, 24))?;
        let mut scene = None;
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
        let quiet = term.backend().buffer().clone();
        let hits = a.hits.clone();
        assert_eq!(a.spectrum_source(), Some(42));
        // One active bin has its own column. Its gutter and silent neighbour
        // stay empty, and fractional heights use the same eighth-block as the player.
        let area = a.spectrum_area.unwrap();
        let bottom = area.bottom() - 1;
        a.spectrum[0] = 50;
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
        let single = term.backend().buffer();
        assert_eq!(single[(area.x, bottom)].symbol(), "█");
        assert_eq!(single[(area.x + 1, bottom)], quiet[(area.x + 1, bottom)]);
        assert_eq!(single[(area.x + 2, bottom)], quiet[(area.x + 2, bottom)]);
        let height = area.height.div_ceil(2).min(16);
        assert_eq!(
            single[(area.x, area.bottom() - height.div_ceil(2))].symbol(),
            if height.is_multiple_of(2) {
                "█"
            } else {
                "▄"
            }
        );
        a.spectrum = [100; BARS];
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
        let active = term.backend().buffer();
        assert_ne!(*active, quiet);
        assert_eq!(a.hits, hits);
        for (lit, base) in active.content().iter().zip(quiet.content()) {
            if lit != base {
                assert_eq!(base.symbol(), " ");
                assert_eq!(lit.bg, base.bg);
                assert!(matches!(
                    lit.symbol(),
                    "█" | "▁" | "▂" | "▃" | "▄" | "▅" | "▆" | "▇"
                ));
            }
        }
        for (control, rect, _) in &hits {
            if *control == Control::List {
                continue;
            }
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    assert_eq!(active[(x, y)], quiet[(x, y)]);
                }
            }
        }
        a.spectrum = [0; BARS];
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
        assert_eq!(*term.backend().buffer(), quiet);

        key(&mut a, 's');
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
        let dialog_rows = a.dialog_hits.clone();
        let quiet_dialog = term.backend().buffer().clone();
        assert_eq!(a.spectrum_source(), Some(42));
        a.spectrum = [100; BARS];
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, false))?;
        let active_dialog = term.backend().buffer().clone();
        assert_ne!(active_dialog, quiet_dialog);
        assert_eq!(dialog_rows, a.dialog_hits);
        for (_, area) in &dialog_rows {
            for x in area.x..area.right() {
                assert_eq!(active_dialog[(x, area.y)], quiet_dialog[(x, area.y)]);
            }
        }
        click_dialog_action(&mut a, DialogAction::Row(MENU_EFFECTS_SETTING));
        let WriteOp::Config(config) = writes.try_recv()? else {
            panic!("expected saved config");
        };
        assert!(!config.menu_effects);
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
        assert!(scene.is_none() && a.spectrum_source().is_none());
        assert_ne!(term.backend().buffer(), &active_dialog);
        click_dialog_action(&mut a, DialogAction::Row(MENU_EFFECTS_SETTING));
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
        assert_eq!(a.spectrum_source(), Some(42));
        a.key(KeyEvent::from(K::Esc));
        term.draw(|f| crate::ui::render(f, &mut a, &mut scene, true))?;
        assert!(a.playing && a.dialog.is_none() && scene.is_some());
        Ok(())
    }

    #[test]
    fn proxy_settings_validate_and_save_only_after_confirmation() -> anyhow::Result<()> {
        let mut a = app();
        let (writer, writes) = mpsc::channel();
        a.store = writer;
        let mut term = Terminal::new(TestBackend::new(46, 15))?;
        let click_row =
            |term: &mut Terminal<TestBackend>, a: &mut App, row| -> anyhow::Result<()> {
                term.draw(|frame| crate::ui::draw(frame, a))?;
                click_dialog_action(a, DialogAction::Row(row));
                Ok(())
            };
        let enter = KeyEvent::from(K::Enter);
        let edit = |a: &mut App, value: &str| {
            a.key(KeyEvent::new(K::Char('u'), KeyModifiers::CONTROL));
            for c in value.chars() {
                key(a, c);
            }
            a.key(enter);
        };
        key(&mut a, 's');
        click_row(&mut term, &mut a, PROXY_SETTING)?;
        a.key(enter);
        a.key(KeyEvent::from(K::Esc));
        assert!(matches!(a.dialog, Some(Dialog::Settings)));
        assert_eq!(a.cfg.proxy, ProxyConfig::default());
        assert!(writes.try_recv().is_err());

        click_row(&mut term, &mut a, PROXY_SETTING)?;
        a.key(enter);
        a.key(KeyEvent::from(K::Down));
        a.key(KeyEvent::from(K::Left));
        click_row(&mut term, &mut a, 2)?;
        edit(&mut a, "https://127.0.0.1");
        assert!(matches!(
            a.dialog,
            Some(Dialog::Text(TextInput::Proxy(..), _))
        ));
        assert!(a.notice.contains("IPv4 или IPv6"));
        edit(&mut a, "[::1]");
        click_row(&mut term, &mut a, 3)?;
        for port in ["0", "65536"] {
            edit(&mut a, port);
            assert!(matches!(
                a.dialog,
                Some(Dialog::Text(TextInput::Proxy(..), _))
            ));
            assert!(a.notice.contains("от 1 до 65535"));
        }
        edit(&mut a, "2080");
        assert!(a.cfg.proxy.url().is_none());
        assert!(writes.try_recv().is_err());
        click_row(&mut term, &mut a, PROXY_SAVE_ROW)?;
        assert!(matches!(a.dialog, Some(Dialog::Settings)));
        assert_eq!(a.cfg.proxy.url().as_deref(), Some("socks5h://[::1]:2080"));
        let WriteOp::Config(saved) = writes.try_recv()? else {
            panic!("ожидалась запись настроек");
        };
        let restored: Config = serde_json::from_slice(&serde_json::to_vec(&saved)?)?;
        assert_eq!(restored.proxy, a.cfg.proxy);
        assert!(writes.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn settings_and_audio_dialog_accept_clicks_and_hold_the_wheel() -> anyhow::Result<()> {
        let mut a = app();
        let (ipc, commands) = mpsc::channel();
        a.ipc = ipc;
        a.cfg.dir = PathBuf::from("/download-directory".repeat(10));
        a.expanded = true;
        a.lib.enqueue(Item::group("song", "a", "Track A"));
        a.lib.enqueue(Item::group("song", "b", "Track B"));
        a.activate(Control::Settings);
        a.scroll(0, 0, true);
        assert_eq!((a.setting, a.qpos), (1, 0));

        let initial = a.cfg.cover_mode;
        let mut term = Terminal::new(TestBackend::new(80, 24))?;
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        click_dialog_action(&mut a, DialogAction::Row(2));
        assert_eq!(a.cfg.cover_mode, initial.toggle());
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        click_dialog_action(&mut a, DialogAction::Row(5));
        assert_eq!(
            commands.try_recv()?["request_id"],
            backend::AUDIO_DEVICES_REQUEST
        );
        assert!(matches!(a.dialog, Some(Dialog::AudioDevices(..))));

        a.dialog = Some(Dialog::AudioDevices(
            vec![
                AudioDevice {
                    name: "auto".into(),
                    description: "Auto".into(),
                },
                AudioDevice {
                    name: "fixture".into(),
                    description: "Fixture output".into(),
                },
            ],
            0,
        ));
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        click_dialog_action(&mut a, DialogAction::Row(1));
        assert_eq!(
            commands.try_recv()?["command"],
            json!(["set_property", "audio-device", "fixture"])
        );
        assert_eq!(a.cfg.audio_device, "fixture");
        assert!(matches!(a.dialog, Some(Dialog::Settings)));
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        click_dialog_action(&mut a, DialogAction::Dismiss);
        assert!(a.dialog.is_none());
        assert_eq!(a.qpos, 0);
        Ok(())
    }

    #[test]
    fn playlist_picker_can_toggle_and_confirm_with_mouse_only() -> anyhow::Result<()> {
        let mut a = app();
        let track = Item::group("song", "a", "Track A");
        a.lib.current = Some(track.clone());
        a.lib.lists.insert("A".into(), Vec::new());
        a.lib.lists.insert("B".into(), Vec::new());
        a.activate(Control::Add);
        let mut term = Terminal::new(TestBackend::new(46, 15))?;
        for action in [
            DialogAction::Row(0),
            DialogAction::Row(1),
            DialogAction::Row(0),
            DialogAction::Apply,
        ] {
            term.draw(|f| crate::ui::draw(f, &mut a))?;
            click_dialog_action(&mut a, action);
        }
        assert!(a.dialog.is_none());
        assert!(a.lib.lists["A"].is_empty());
        assert_eq!(a.lib.lists["B"], vec![track]);
        Ok(())
    }

    #[test]
    fn resize_repairs_focus_and_collection_back_is_clickable() -> anyhow::Result<()> {
        let mut a = app();
        a.tab = 2;
        a.lib
            .lists
            .insert("A".into(), vec![Item::group("song", "a", "Track A")]);
        a.open(Item::group("local", "A", "A"), None);
        a.focus = Control::PlayAll;
        let mut term = Terminal::new(TestBackend::new(80, 24))?;
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        assert_eq!(a.focus, Control::PlayAll);

        term.backend_mut().resize(40, 14);
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        a.key(KeyEvent::from(K::Enter));
        assert!(a.lib.current.is_none());
        assert!(a.dialog.is_none());

        term.backend_mut().resize(46, 15);
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        let first = a.hits.first().unwrap().0.clone();
        assert_eq!(a.focus, first);
        assert!(
            !a.hits
                .iter()
                .any(|(control, _, _)| *control == Control::PlayAll)
        );
        a.key(KeyEvent::from(K::Tab));
        assert_eq!(a.focus, first);
        a.key(KeyEvent::from(K::Tab));
        assert_eq!(a.focus, Control::Wave);

        a.focus = Control::PlayAll;
        term.draw(|f| crate::ui::draw(f, &mut a))?;
        a.key(KeyEvent::from(K::BackTab));
        assert_eq!(a.focus, Control::Volume);

        let back = a
            .hits
            .iter()
            .find(|(control, _, _)| *control == Control::Back)
            .unwrap()
            .1;
        a.click(back.x, back.y);
        assert!(a.pages.is_empty());
        assert_eq!(a.tab, 2);
        Ok(())
    }
}
