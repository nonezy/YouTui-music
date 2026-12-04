use crate::{
    catalog::{CatalogResponse, HomeShelf},
    model::*,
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
    Login(Result<String, String>),
    Missing(usize, PathBuf),
    Dependencies(String),
    Catalog(CatalogResponse),
    Home(u64, Result<Vec<HomeShelf>, String>),
    Art(String, Option<Artwork>),
    Source(PlaybackRequest, Result<Source, String>),
    PlayerError(Option<u64>, String),
    Audio(Value),
    Job(usize, Result<PathBuf, String>),
    Notice(String),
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
fn failure_kind(message: &str) -> Option<&'static str> {
    let message = message.to_ascii_lowercase();
    [
        (
            ["sign in to confirm", "not a bot"],
            "Требуется проверка аккаунта YouTube",
        ),
        (
            ["video unavailable", "this video is not available"],
            "Запись недоступна в YouTube Music",
        ),
        (["http error 403", "response 403"], "HTTP 403"),
        (
            ["http error 407", "response 407"],
            "Прокси требует авторизацию",
        ),
        (["timed out", "timeout"], "Таймаут подключения"),
        (
            ["could not resolve", "temporary failure in name resolution"],
            "Ошибка DNS",
        ),
        (
            ["connection refused", "failed to connect"],
            "Нет соединения",
        ),
        (["certificate", "ssl error"], "Ошибка TLS"),
        (
            [
                "requested format is not available",
                "no video formats found",
            ],
            "Нет доступного формата",
        ),
        (
            ["failed to initialize audio", "no audio device"],
            "Ошибка аудиовыхода",
        ),
    ]
    .into_iter()
    .find(|(patterns, _)| patterns.iter().any(|p| message.contains(p)))
    .map(|(_, kind)| kind)
}

fn downloader(id: &str, firefox: bool, resolve_only: bool) -> Result<(Command, String)> {
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "Некорректный ID трека"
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
    if firefox {
        c.args(["--cookies-from-browser", "firefox::none"]);
    }
    Ok((c, format!("https://music.youtube.com/watch?v={id}")))
}
const STREAM_CACHE_CAPACITY: usize = 64;
const STREAM_TTL: Duration = Duration::from_secs(15 * 60);
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

// The proxy environment is fixed for this process. Guest and Firefox links
// still need separate entries because they can resolve to different sources.
type StreamKey = (String, bool);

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

pub fn discard_stream(id: &str, firefox: bool) {
    STREAM_CACHE
        .lock()
        .unwrap()
        .entries
        .remove(&(id.into(), firefox));
}

pub fn resolve(
    tx: Sender<Event>,
    request: PlaybackRequest,
    t: Item,
    local: Vec<PathBuf>,
    firefox: bool,
    refresh: bool,
) {
    let key = (t.id, firefox);
    {
        let mut cache = STREAM_CACHE.lock().unwrap();
        cache.latest_request = Some(request);
        if refresh {
            cache.entries.remove(&key);
        }
    }
    thread::spawn(move || {
        let result = (|| -> Result<Source> {
            if let Some(p) = local
                .iter()
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
            {
                return Ok(Source::File(p.clone()));
            }
            if !refresh
                && let Some(source) = STREAM_CACHE.lock().unwrap().get(&key, SystemTime::now())
            {
                playback_log("yt-dlp", "использована ссылка из кеша");
                return Ok(source);
            }
            if refresh {
                playback_log("yt-dlp", "обновление отклонённой ссылки");
            }
            let source = fetch_stream(&key.0, firefox)?;
            let mut cache = STREAM_CACHE.lock().unwrap();
            if cache.latest_request == Some(request) {
                cache.insert(key, source.clone(), SystemTime::now());
            }
            Ok(source)
        })();
        let _ = tx.send(Event::Source(request, result.map_err(|e| e.to_string())));
    });
}

fn fetch_stream(id: &str, firefox: bool) -> Result<Source> {
    let (mut command, watch_url) = downloader(id, firefox, true)?;
    let output = command
        .args(["-j", "--", &watch_url])
        .output()
        .context("Нужен yt-dlp")?;
    if matches!(output.status.code(), Some(124 | 137)) {
        playback_log("yt-dlp", "таймаут извлечения ссылки");
        bail!("yt-dlp не получил ссылку за 45 секунд");
    }
    if !output.status.success() {
        let failure = last_error(&output.stderr);
        playback_log("yt-dlp", &failure);
        bail!("{failure}");
    }
    let info: Value = serde_json::from_slice(&output.stdout)?;
    let url = info["url"].as_str().context("Нет ссылки на поток")?;
    ensure!(url.starts_with("https://"), "Поток недоступен");
    ensure!(
        signed_expiry(url).is_none_or(|expiry| expiry > SystemTime::now()),
        "yt-dlp вернул истёкшую ссылку"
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

fn last_error(raw: &[u8]) -> String {
    let log = String::from_utf8_lossy(raw);
    failure_kind(&log)
        .unwrap_or("Ошибка yt-dlp при обращении к YouTube Music")
        .into()
}
pub fn download(
    tx: Sender<Event>,
    idx: usize,
    job: Job,
    stop: Arc<AtomicBool>,
    firefox: bool,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let r = save_audio(&job, &stop, firefox);
        let _ = tx.send(Event::Job(idx, r.map_err(|e| e.to_string())));
    })
}
pub fn save_audio(job: &Job, stop: &AtomicBool, firefox: bool) -> Result<PathBuf> {
    let (cmd, url) = downloader(&job.track.id, firefox, false)?;
    save_with(job, stop, cmd, url)
}
fn save_with(job: &Job, stop: &AtomicBool, mut cmd: Command, url: String) -> Result<PathBuf> {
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
            "Нужен ffmpeg"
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
        .context("Нужен yt-dlp")?;
    loop {
        if stop.load(Ordering::Relaxed) {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            bail!("Отменено")
        }
        if let Some(s) = child.try_wait()? {
            ensure!(s.success(), "{}", last_error(&fs::read(log)?));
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
        .context("Нет готового аудиофайла")?;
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
struct Mpv {
    child: Child,
    socket: UnixStream,
    _private: tempfile::TempDir,
}
impl Drop for Mpv {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Mpv {
    fn start(tx: Sender<Event>) -> Result<Self> {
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
        thread::spawn(move || {
            let mut active_entry = None;
            let mut rejection = None;
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                let Ok(mut event) = serde_json::from_str::<Value>(&line) else {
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
                        } else if let Some(kind) = failure_kind(message) {
                            playback_log("mpv", kind);
                        }
                        continue;
                    }
                    Some("property-change") => {
                        event["playlist_entry_id"] = json!(active_entry);
                    }
                    Some("file-loaded") => {
                        event["playlist_entry_id"] = json!(active_entry);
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
                let _ = tx.send(Event::Audio(event));
            }
        });
        let mut p = Self {
            child,
            socket,
            _private: dir,
        };
        p.send(json!({"command":["request_log_messages","error"]}))?;
        for (i, n) in ["pause", "time-pos", "duration"].iter().enumerate() {
            p.send(json!({"command":["observe_property",i,n]}))?;
        }
        Ok(p)
    }
    fn send(&mut self, v: Value) -> Result<()> {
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
                if p.is_none() {
                    p = Some(Mpv::start(tx.clone())?)
                }
                if !is_stale() {
                    p.as_mut().unwrap().send(command)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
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
                let _ = tx.send(Event::Notice(format!("Ошибка сохранения: {e}")));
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
        let key = ("abcdefghijk".to_owned(), true);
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
        assert!(cache.get(&(key.0.clone(), false), now).is_none());
        assert!(cache.get(&key, now + Duration::from_secs(140)).is_none());
    }

    #[test]
    fn recognizes_expired_stream_errors_without_retrying_proxy_or_decoder_failures() {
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
            assert!(save_with(&job, &running, fake(script), String::new()).is_err());
            assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        }
        let result = save_with(
            &job,
            &running,
            fake("printf fixture > audio.opus"),
            String::new(),
        )?;
        assert_eq!(fs::read(&result)?, b"fixture");
        let (tx, rx) = mpsc::channel();
        let request = PlaybackRequest {
            serial: 12,
            entry_id: QueueEntryId::default(),
        };
        resolve(tx, request, job.track, vec![result.clone()], true, false);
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
