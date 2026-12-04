use crate::{
    catalog::{CatalogResponse, HomeShelf},
    model::*,
    session::{PrivateCookies, Session},
    updates,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Stream { url: String, agent: String },
}
pub enum Event {
    Login(u64, Session, Result<String, String>),
    Missing(usize, PathBuf),
    Dependencies(String),
    ReleaseChecked(Result<Option<String>, updates::Error>),
    LauncherUpdated(Result<(), updates::Error>),
    Catalog(CatalogResponse),
    Home(u64, Result<Vec<HomeShelf>, String>),
    Art(String, Option<Artwork>),
    Source(PlaybackRequest, Result<Source, String>),
    PlayerError(Option<u64>, String),
    Audio(Value),
    Job(usize, Result<PathBuf, String>),
    WriteError(String),
}
static STARTUP_PROXY: OnceLock<Option<OsString>> = OnceLock::new();

fn select_proxy(configured: Option<String>, override_value: Option<OsString>) -> Option<OsString> {
    override_value
        .or_else(|| configured.map(OsString::from))
        .filter(|value| !value.is_empty())
}

pub fn configure_proxy(config: &ProxyConfig) {
    STARTUP_PROXY.get_or_init(|| select_proxy(config.url(), env::var_os("MUSIC_UI_PROXY")));
}

fn startup_proxy() -> Option<&'static OsString> {
    STARTUP_PROXY.get().and_then(Option::as_ref)
}

// Use the same startup route for the API, resolver and audio CDN.
pub(crate) fn route(command: &mut Command) -> &mut Command {
    if let Some(proxy) = startup_proxy() {
        for key in [
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
        ] {
            command.env(key, proxy);
        }
        command.env_remove("no_proxy").env_remove("NO_PROXY");
    }
    command
}

pub fn playback_log(stage: &str, outcome: &str) {
    if cfg!(test) {
        return;
    }
    let dir = xdg("XDG_STATE_HOME", ".local/state");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut log) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("playback.log"))
    {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mode = if startup_proxy().is_some() {
            "explicit proxy"
        } else {
            "system"
        };
        let _ = writeln!(log, "{time} [{mode}] {stage}: {outcome}");
    }
}

// Keep raw tool messages, URLs, headers and browser credentials out of the log.
fn failure_kind(message: &str, language: Language) -> Option<&'static str> {
    let message = message.to_ascii_lowercase();
    [
        (
            ["sign in to confirm", "not a bot"],
            "Требуется проверка аккаунта YouTube",
            "YouTube requires account verification",
        ),
        (
            ["video unavailable", "this video is not available"],
            "Запись недоступна в YouTube Music",
            "Track unavailable on YouTube Music",
        ),
        (["http error 403", "response 403"], "HTTP 403", "HTTP 403"),
        (
            ["http error 407", "response 407"],
            "Прокси требует авторизацию",
            "Proxy authentication required",
        ),
        (
            ["timed out", "timeout"],
            "Таймаут подключения",
            "Connection timed out",
        ),
        (
            ["could not resolve", "temporary failure in name resolution"],
            "Ошибка DNS",
            "DNS resolution failed",
        ),
        (
            ["connection refused", "failed to connect"],
            "Нет соединения",
            "Could not connect",
        ),
        (["certificate", "ssl error"], "Ошибка TLS", "TLS error"),
        (
            [
                "requested format is not available",
                "no video formats found",
            ],
            "Нет доступного формата",
            "No audio format available",
        ),
        (
            ["failed to initialize audio", "no audio device"],
            "Ошибка аудиовыхода",
            "Audio output error",
        ),
    ]
    .into_iter()
    .find(|(patterns, _, _)| patterns.iter().any(|p| message.contains(p)))
    .map(|(_, russian, english)| language.text(russian, english))
}

fn downloader(
    id: &str,
    session: &Session,
    cookies: Option<&PrivateCookies>,
    resolve_only: bool,
    language: Language,
) -> Result<(Command, String)> {
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "{}",
        language.text("Некорректный ID трека", "Invalid track ID")
    );
    let mut c = if resolve_only {
        let mut cmd = Command::new("timeout");
        cmd.args(["--kill-after=3s", "45s", "yt-dlp"]);
        cmd
    } else {
        Command::new("yt-dlp")
    };
    route(&mut c).args([
        "--ignore-config",
        "--no-playlist",
        "--socket-timeout",
        "12",
        "--retries",
        "1",
        "-f",
        "bestaudio/best",
    ]);
    match (session, cookies) {
        (_, Some(cookies)) => {
            c.arg("--cookies").arg(cookies.path());
        }
        (Session::Firefox, _) => {
            c.args(["--cookies-from-browser", "firefox::none"]);
        }
        _ => {}
    }
    Ok((c, format!("https://music.youtube.com/watch?v={id}")))
}
const STREAM_CACHE_CAPACITY: usize = 64;
const STREAM_TTL: Duration = Duration::from_secs(15 * 60);
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

// The proxy is fixed for this process. Authentication and replacements of a
// cookie file can change the signed stream returned for the same track.
type StreamKey = (String, Session, Option<u64>);

#[derive(Default)]
struct StreamCache {
    latest_request: Option<PlaybackRequest>,
    entries: HashMap<StreamKey, (Source, SystemTime)>,
}

impl StreamCache {
    fn get(&mut self, key: &StreamKey, now: SystemTime) -> Option<Source> {
        let (source, expiry) = self.entries.get(key)?;
        if *expiry > now {
            Some(source.clone())
        } else {
            self.entries.remove(key);
            None
        }
    }

    fn insert(&mut self, key: StreamKey, source: Source, now: SystemTime) {
        let Source::Stream { ref url, .. } = source else {
            return;
        };
        let expiry = signed_expiry(url)
            .map(|expiry| expiry.checked_sub(EXPIRY_MARGIN).unwrap_or(UNIX_EPOCH))
            .unwrap_or(now + STREAM_TTL);
        if expiry <= now {
            return;
        }
        self.entries.retain(|_, (_, deadline)| *deadline > now);
        if self.entries.len() >= STREAM_CACHE_CAPACITY
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, deadline))| *deadline)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (source, expiry));
    }
}

fn signed_expiry(url: &str) -> Option<SystemTime> {
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next()?;
    let seconds = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("expire="))?
        .parse()
        .ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

static STREAM_CACHE: LazyLock<Mutex<StreamCache>> = LazyLock::new(Mutex::default);

pub fn discard_stream(id: &str, session: &Session) {
    STREAM_CACHE
        .lock()
        .unwrap()
        .entries
        .retain(|(video_id, source, _), _| video_id != id || source != session);
}

pub fn resolve(
    tx: Sender<Event>,
    request: PlaybackRequest,
    t: Item,
    local: Vec<PathBuf>,
    session: Session,
    refresh: bool,
    language: Language,
) {
    STREAM_CACHE.lock().unwrap().latest_request = Some(request);
    thread::spawn(move || {
        let result = (|| -> Result<Source> {
            if let Some(p) = local
                .iter()
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
            {
                return Ok(Source::File(p.clone()));
            }
            let cookies = session.temporary_cookies(language)?;
            let key = (
                t.id,
                session,
                cookies.as_ref().map(PrivateCookies::revision),
            );
            {
                let mut cache = STREAM_CACHE.lock().unwrap();
                if refresh {
                    if cache.latest_request == Some(request) {
                        cache.entries.remove(&key);
                    }
                } else if let Some(source) = cache.get(&key, SystemTime::now()) {
                    playback_log("yt-dlp", "использована ссылка из кеша");
                    return Ok(source);
                }
            }
            if refresh {
                playback_log("yt-dlp", "обновление отклонённой ссылки");
            }
            let source = fetch_stream(&key.0, &key.1, cookies.as_ref(), language)?;
            let mut cache = STREAM_CACHE.lock().unwrap();
            if cache.latest_request == Some(request) {
                cache.insert(key, source.clone(), SystemTime::now());
            }
            Ok(source)
        })();
        let _ = tx.send(Event::Source(request, result.map_err(|e| e.to_string())));
    });
}

fn fetch_stream(
    id: &str,
    session: &Session,
    cookies: Option<&PrivateCookies>,
    language: Language,
) -> Result<Source> {
    let (mut command, watch_url) = downloader(id, session, cookies, true, language)?;
    let output = command
        .args(["-j", "--", &watch_url])
        .output()
        .context(language.text("Нужен yt-dlp", "yt-dlp is required"))?;
    if matches!(output.status.code(), Some(124 | 137)) {
        playback_log("yt-dlp", "таймаут извлечения ссылки");
        bail!(
            "{}",
            language.text(
                "yt-dlp не получил ссылку за 45 секунд",
                "yt-dlp did not resolve the stream within 45 seconds"
            )
        );
    }
    if !output.status.success() {
        let failure = last_error(&output.stderr, language);
        playback_log("yt-dlp", &failure);
        bail!("{failure}");
    }
    let info: Value = serde_json::from_slice(&output.stdout)?;
    let url = info["url"]
        .as_str()
        .context(language.text("Нет ссылки на поток", "No stream URL received"))?;
    ensure!(
        url.starts_with("https://"),
        "{}",
        language.text("Поток недоступен", "The stream is unavailable")
    );
    ensure!(
        signed_expiry(url).is_none_or(|expiry| expiry > SystemTime::now()),
        "{}",
        language.text(
            "yt-dlp вернул истёкшую ссылку",
            "yt-dlp returned an expired stream URL"
        )
    );
    playback_log("yt-dlp", "ссылка получена");
    Ok(Source::Stream {
        url: url.into(),
        agent: info["http_headers"]["User-Agent"]
            .as_str()
            .unwrap_or("Mozilla/5.0")
            .into(),
    })
}

fn last_error(raw: &[u8], language: Language) -> String {
    let log = String::from_utf8_lossy(raw);
    failure_kind(&log, language)
        .unwrap_or(language.text(
            "Ошибка yt-dlp при обращении к YouTube Music",
            "yt-dlp could not reach YouTube Music",
        ))
        .into()
}
pub fn download(
    tx: Sender<Event>,
    idx: usize,
    job: Job,
    stop: Arc<AtomicBool>,
    session: Session,
    language: Language,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let r = save_audio(&job, &stop, &session, language);
        let _ = tx.send(Event::Job(idx, r.map_err(|e| e.to_string())));
    })
}
fn save_audio(
    job: &Job,
    stop: &AtomicBool,
    session: &Session,
    language: Language,
) -> Result<PathBuf> {
    let cookies = session.temporary_cookies(language)?;
    let (cmd, url) = downloader(&job.track.id, session, cookies.as_ref(), false, language)?;
    save_with(job, stop, cmd, url, language)
}
fn save_with(
    job: &Job,
    stop: &AtomicBool,
    mut cmd: Command,
    url: String,
    language: Language,
) -> Result<PathBuf> {
    fs::create_dir_all(&job.dir)?;
    let dir = fs::canonicalize(&job.dir)?;
    let temp = tempfile::tempdir_in(&dir)?;
    cmd.current_dir(temp.path())
        .args(["--no-progress", "-o", "audio.%(ext)s"]);
    if job.format == "original" {
        cmd.args(["-f", "bestaudio"]);
    } else {
        ensure!(
            Command::new("ffmpeg")
                .arg("-version")
                .stdout(Stdio::null())
                .status()
                .is_ok_and(|x| x.success()),
            "{}",
            language.text("Нужен ffmpeg", "FFmpeg is required")
        );
        cmd.args(["-x", "--audio-format", &job.format]);
    }
    let log = temp.path().join("error.log");
    let mut child = cmd
        .args(["--", &url])
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(fs::File::create(&log)?)
        .spawn()
        .context(language.text("Нужен yt-dlp", "yt-dlp is required"))?;
    loop {
        if stop.load(Ordering::Relaxed) {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            bail!("Отменено")
        }
        if let Some(s) = child.try_wait()? {
            ensure!(s.success(), "{}", last_error(&fs::read(log)?, language));
            break;
        }
        thread::sleep(Duration::from_millis(60))
    }
    let file = fs::read_dir(temp.path())?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_stem().is_some_and(|s| s == "audio")
                && p.extension().is_some_and(|s| s != "part" && s != "ytdl")
                && p.metadata().is_ok_and(|m| m.len() > 0)
        })
        .context(language.text(
            "Нет готового аудиофайла",
            "No completed audio file was produced",
        ))?;
    let path = dir.join(format!(
        "{}-{}.{}",
        job.track.id,
        job.format,
        file.extension().unwrap().to_string_lossy()
    ));
    fs::rename(file, &path)?;
    Ok(path)
}
fn stream_rejection(message: &str) -> Option<u16> {
    let message = message.to_ascii_lowercase();
    if message.contains("connect tunnel") {
        return None;
    }
    for prefix in ["http error ", "http ", "response "] {
        if let Some((_, tail)) = message.split_once(prefix) {
            let end = tail
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(tail.len());
            if let Ok(status @ (403 | 410)) = tail[..end].parse() {
                return Some(status);
            }
        }
    }
    None
}
pub const MPV_IPC_CLOSED: &str = "mpv: соединение IPC прервано";

#[derive(Default)]
struct MpvIpc {
    closed: bool,
    load_request: Option<u64>,
}

impl MpvIpc {
    fn register(&mut self, command: &Value) -> Result<()> {
        ensure!(!self.closed, "{MPV_IPC_CLOSED}");
        if command["command"][0] == "loadfile"
            && let Some(serial) = command["request_id"].as_u64()
        {
            self.load_request = Some(serial);
        }
        Ok(())
    }

    fn close(&mut self) -> Option<u64> {
        let was_closed = std::mem::replace(&mut self.closed, true);
        if was_closed { None } else { self.load_request }
    }
}

struct Mpv {
    child: Child,
    socket: UnixStream,
    ipc: Arc<Mutex<MpvIpc>>,
    _private: tempfile::TempDir,
}
impl Drop for Mpv {
    fn drop(&mut self) {
        self.ipc.lock().unwrap().close();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_mpv_events(
    reader: UnixStream,
    generation: u64,
    process_id: u32,
    ipc: &Mutex<MpvIpc>,
    tx: &Sender<Event>,
) {
    let mut active_entry = None;
    let mut rejection = None;
    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        let Ok(mut event @ Value::Object(_)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match event["event"].as_str() {
            Some("start-file") => {
                active_entry = event["playlist_entry_id"].as_i64();
                rejection = None;
            }
            Some("log-message") => {
                let message = event["text"].as_str().unwrap_or_default();
                if let Some(status) = stream_rejection(message) {
                    rejection = Some(status);
                    playback_log(
                        "mpv",
                        if status == 403 {
                            "HTTP 403"
                        } else {
                            "HTTP 410"
                        },
                    );
                } else if let Some(kind) = failure_kind(message, Language::Russian) {
                    playback_log("mpv", kind);
                }
                continue;
            }
            Some("property-change") => {
                event["playlist_entry_id"] = json!(active_entry);
            }
            Some("file-loaded") => {
                event["playlist_entry_id"] = json!(active_entry);
                event["player_pid"] = json!(process_id);
                playback_log("mpv", "файл открыт");
            }
            Some("end-file") if event["playlist_entry_id"].as_i64() == active_entry => {
                if event["reason"] == "error" {
                    event["stream_http_rejection"] = json!(rejection);
                    playback_log("mpv", "ошибка открытия или чтения медиа");
                }
                active_entry = None;
                rejection = None;
            }
            _ => {}
        }
        event["player_generation"] = json!(generation);
        if tx.send(Event::Audio(event)).is_err() {
            break;
        }
    }
    let abandoned = ipc.lock().unwrap().close();
    if let Some(serial) = abandoned {
        playback_log("mpv", MPV_IPC_CLOSED);
        let _ = tx.send(Event::PlayerError(Some(serial), MPV_IPC_CLOSED.into()));
    }
}

impl Mpv {
    fn start(tx: Sender<Event>, generation: u64) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let sock = dir.path().join("ipc");
        let mut child = route(&mut Command::new("mpv"))
            .args([
                "--no-config",
                "--idle=yes",
                "--no-video",
                "--ytdl=no",
                "--terminal=no",
                "--network-timeout=15",
            ])
            .arg(format!("--input-ipc-server={}", sock.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Нужен mpv")?;
        let start = Instant::now();
        let socket = loop {
            if let Ok(s) = UnixStream::connect(&sock) {
                break s;
            }
            if child.try_wait()?.is_some() || start.elapsed() > Duration::from_secs(4) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("mpv: ошибка открытия IPC")
            }
            thread::sleep(Duration::from_millis(20))
        };
        let reader = socket.try_clone()?;
        let ipc = Arc::new(Mutex::new(MpvIpc::default()));
        let reader_ipc = ipc.clone();
        let process_id = child.id();
        thread::spawn(move || read_mpv_events(reader, generation, process_id, &reader_ipc, &tx));
        let mut p = Self {
            child,
            socket,
            ipc,
            _private: dir,
        };
        p.send(json!({"command":["request_log_messages","error"]}))?;
        for (i, n) in ["pause", "time-pos", "duration"].iter().enumerate() {
            p.send(json!({"command":["observe_property",i,n]}))?;
        }
        Ok(p)
    }

    fn is_closed(&self) -> bool {
        self.ipc.lock().unwrap().closed
    }

    fn last_load_request(&self) -> Option<u64> {
        self.ipc.lock().unwrap().load_request
    }

    fn send(&mut self, v: Value) -> Result<()> {
        self.ipc.lock().unwrap().register(&v)?;
        writeln!(self.socket, "{v}")?;
        Ok(())
    }
}
pub const AUDIO_DEVICES_REQUEST: u64 = i64::MAX as u64;

pub fn player(
    tx: Sender<Event>,
    active: Arc<AtomicU64>,
) -> (Sender<Value>, thread::JoinHandle<()>) {
    let (s, r) = mpsc::channel::<Value>();
    let handle = thread::spawn(move || {
        let mut p = None;
        let mut generation = 0;
        for command in r {
            let request = command.get("request_id").and_then(Value::as_u64);
            let is_stale = || {
                request.is_some_and(|serial| {
                    serial != AUDIO_DEVICES_REQUEST && serial != active.load(Ordering::Acquire)
                })
            };
            if is_stale() {
                continue;
            }
            let result = (|| -> Result<()> {
                if p.as_ref().is_some_and(Mpv::is_closed) {
                    p = None;
                }
                if p.is_none() {
                    generation += 1;
                    p = Some(Mpv::start(tx.clone(), generation)?);
                }
                if !is_stale() {
                    p.as_mut().unwrap().send(command)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let request = request.or_else(|| p.as_ref().and_then(Mpv::last_load_request));
                p = None;
                let _ = tx.send(Event::PlayerError(request, error.to_string()));
            }
        }
    });
    (s, handle)
}
pub fn config_file() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("settings.json")
}
pub enum WriteOp {
    Library(Box<Library>),
    Config(Config),
}
pub fn writer(db: Store, tx: Sender<Event>) -> (Sender<WriteOp>, thread::JoinHandle<()>) {
    let (s, r) = mpsc::channel();
    let h = thread::spawn(move || {
        for op in r {
            let res = (|| -> Result<()> {
                match op {
                    WriteOp::Library(l) => db.save(&l)?,
                    WriteOp::Config(c) => {
                        let p = config_file();
                        fs::create_dir_all(p.parent().unwrap())?;
                        let mut t = tempfile::NamedTempFile::new_in(p.parent().unwrap())?;
                        serde_json::to_writer(&mut t, &c)?;
                        t.persist(p)?;
                    }
                }
                Ok(())
            })();
            if let Err(e) = res {
                let _ = tx.send(Event::WriteError(e.to_string()));
            }
        }
    });
    (s, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn mpv_ipc_disconnect_reports_the_last_load_once() -> Result<()> {
        let mut ipc = MpvIpc::default();
        ipc.register(&json!({"command":["loadfile","first","replace"],"request_id":12}))?;
        ipc.register(&json!({"command":["loadfile","second","replace"],"request_id":13}))?;
        ipc.register(&json!({
            "command": ["get_property", "audio-device-list"],
            "request_id": AUDIO_DEVICES_REQUEST,
        }))?;
        assert_eq!(ipc.close(), Some(13));
        assert_eq!(ipc.close(), None);
        assert!(ipc.register(&json!({"command":["stop"]})).is_err());
        Ok(())
    }

    #[test]
    fn saved_proxy_can_be_overridden_for_one_launch() {
        let saved = Some("socks5h://127.0.0.1:1080".to_owned());
        assert_eq!(
            select_proxy(saved.clone(), None).as_deref(),
            saved.as_deref().map(std::ffi::OsStr::new)
        );
        let temporary = OsString::from("http://127.0.0.1:8080");
        assert_eq!(
            select_proxy(saved.clone(), Some(temporary.clone())),
            Some(temporary)
        );
        assert_eq!(select_proxy(saved, Some(OsString::new())), None);
        assert_eq!(select_proxy(None, None), None);
    }

    #[test]
    fn stream_cache_respects_expiration_margin_and_session() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let account = Session::CookieFile("/tmp/test-cookies.txt".into());
        let key = ("abcdefghijk".to_owned(), account.clone(), Some(1));
        let mut cache = StreamCache::default();
        cache.insert(
            key.clone(),
            Source::Stream {
                url: "https://audio.test/track?expire=1200&other=value".into(),
                agent: "fixture".into(),
            },
            now,
        );
        assert!(cache.get(&key, now + Duration::from_secs(139)).is_some());
        assert!(
            cache
                .get(&(key.0.clone(), Session::Firefox, None), now)
                .is_none()
        );
        assert!(cache.get(&(key.0.clone(), account, Some(2)), now).is_none());
        assert!(cache.get(&key, now + Duration::from_secs(140)).is_none());
    }

    #[test]
    fn recognizes_rejected_stream_urls_without_misclassifying_other_failures() {
        assert_eq!(stream_rejection("HTTP error 403"), Some(403));
        assert_eq!(stream_rejection("HTTP 410 Gone"), Some(410));
        assert_eq!(
            stream_rejection("CONNECT tunnel failed, response 403"),
            None
        );
        assert_eq!(stream_rejection("HTTP error 4030"), None);
        assert_eq!(stream_rejection("decoder failed"), None);
    }

    fn fixture(dir: &Path) -> Job {
        Job {
            track: Item::group("song", "abcdefghijk", "Трек"),
            dir: dir.into(),
            status: "Ожидает".into(),
            path: None,
            error: String::new(),
            format: "original".into(),
        }
    }
    fn fake(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script, "fixture"]);
        cmd
    }
    #[test]
    fn completed_file_or_clean_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = fixture(dir.path());
        let running = AtomicBool::new(false);
        for script in [
            "printf partial > audio.part; exit 1",
            "printf partial > audio.part",
        ] {
            assert!(
                save_with(
                    &job,
                    &running,
                    fake(script),
                    String::new(),
                    Language::Russian
                )
                .is_err()
            );
            assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        }
        let result = save_with(
            &job,
            &running,
            fake("printf fixture > audio.opus"),
            String::new(),
            Language::Russian,
        )?;
        assert_eq!(fs::read(&result)?, b"fixture");
        let (tx, rx) = mpsc::channel();
        let request = PlaybackRequest {
            serial: 12,
            entry_id: QueueEntryId::default(),
        };
        resolve(
            tx,
            request,
            job.track,
            vec![result.clone()],
            Session::Firefox,
            false,
            Language::Russian,
        );
        assert!(
            matches!(rx.recv()?,Event::Source(key,Ok(Source::File(path))) if key==request && path==result)
        );
        Ok(())
    }
    #[test]
    fn cancel_running_process_group() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = fixture(dir.path());
        let flag = Arc::new(AtomicBool::new(false));
        let stop = flag.clone();
        let h = thread::spawn(move || {
            save_with(
                &job,
                &stop,
                fake("echo partial > audio.part; sleep 30 & wait"),
                String::new(),
                Language::Russian,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !fs::read_dir(dir.path())?
            .flatten()
            .any(|e| e.path().join("audio.part").exists())
        {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        flag.store(true, Ordering::Relaxed);
        assert_eq!(h.join().unwrap().unwrap_err().to_string(), "Отменено");
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
