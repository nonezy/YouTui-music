use serde_json::Value;
use std::{
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const BARS: usize = 36;
type Frame = [u8; BARS];
type Latest = Arc<Mutex<Option<Frame>>>;

pub struct Spectrum {
    pid: Option<u32>,
    worker: Option<Worker>,
}

impl Spectrum {
    pub fn new() -> Self {
        Self {
            pid: None,
            worker: None,
        }
    }

    pub fn update(&mut self, pid: Option<u32>) {
        if self.pid != pid {
            self.worker = None;
            self.pid = pid;
            self.worker = pid.and_then(|pid| Worker::start(pid).ok());
        }
    }

    pub fn levels(&mut self) -> Option<Frame> {
        self.worker.as_ref()?.latest.lock().ok()?.take()
    }
}

struct Worker {
    cancel: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
    latest: Latest,
}

impl Worker {
    fn start(pid: u32) -> io::Result<Self> {
        let (cancel, stop) = UnixStream::pair()?;
        let latest = Latest::default();
        let output = latest.clone();
        let thread = thread::Builder::new()
            .name("spectrum".into())
            .spawn(move || run(pid, &stop, &output))?;
        Ok(Self {
            cancel: Some(cancel),
            thread: Some(thread),
            latest,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(pid: u32, stop: &UnixStream, latest: &Latest) {
    let mut retry = Duration::from_millis(650);
    loop {
        if let Some(serial) = discover_stream(pid, stop) {
            let started = Instant::now();
            if let Err(error) = capture(serial, stop, latest)
                && error.kind() == io::ErrorKind::NotFound
            {
                return;
            }
            // Forget the previous stream's final frame across interruptions.
            if let Ok(mut frame) = latest.lock() {
                *frame = Some([0; BARS]);
            }
            if started.elapsed() > Duration::from_secs(2) {
                retry = Duration::from_millis(650);
            }
        }
        if poll(stop, None, Some(retry)).unwrap_or(Ready::Stopped) == Ready::Stopped {
            return;
        }
        retry = (retry * 2).min(Duration::from_secs(4));
    }
}

fn discover_stream(pid: u32, stop: &UnixStream) -> Option<u64> {
    let (_child, mut stdout) = Process::start(Command::new("pw-dump").arg("-N")).ok()?;
    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut json = Vec::new();
    let mut chunk = [0; 8192];
    while poll(
        stop,
        Some(&stdout),
        Some(deadline.checked_duration_since(Instant::now())?),
    )
    .ok()?
        == Ready::Output
    {
        let count = stdout.read(&mut chunk).ok()?;
        if count == 0 {
            return stream_serial(&serde_json::from_slice(&json).ok()?, pid);
        }
        if json.len() + count > 16 * 1024 * 1024 {
            return None;
        }
        json.extend_from_slice(&chunk[..count]);
    }
    None
}

fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
}

fn stream_serial(graph: &Value, pid: u32) -> Option<u64> {
    let objects = graph.as_array()?;
    let pid = Some(u64::from(pid));
    // Native mpv streams carry a client ID but do not expose the PID on the node.
    let clients: Vec<_> = objects
        .iter()
        .filter(|object| object["type"] == "PipeWire:Interface:Client")
        .filter_map(|client| {
            let props = &client["info"]["props"];
            let matches = number(&props["pipewire.sec.pid"]) == pid
                || (props["client.api"] == "pipewire-pulse"
                    && number(&props["application.process.id"]) == pid);
            matches.then(|| number(&client["id"])).flatten()
        })
        .collect();
    let mut serials = objects.iter().filter_map(|object| {
        let props = &object["info"]["props"];
        let client_id = number(&props["client.id"])?;
        if object["type"] == "PipeWire:Interface:Node"
            && props["media.class"] == "Stream/Output/Audio"
            && clients.contains(&client_id)
        {
            number(&props["object.serial"])
        } else {
            None
        }
    });
    let serial = serials.next()?;
    // During a device switch mpv can briefly own multiple audio nodes.
    (serials.next().is_none()).then_some(serial)
}

fn capture(serial: u64, stop: &UnixStream, latest: &Latest) -> io::Result<()> {
    let mut config = tempfile::NamedTempFile::new()?;
    write!(
        config,
        "[general]\nframerate = 24\nbars = {BARS}\n\
         [input]\nmethod = pipewire\nsource = {serial}\nactive = 1\nvirtual = 0\n\
         [output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = ascii\nascii_max_range = 100\nchannels = mono\n"
    )?;
    config.flush()?;
    let (_child, mut stdout) =
        Process::start(Command::new("cava").arg("-p").arg(config.path()).env(
            "PIPEWIRE_PROPS",
            "{ node.dont-fallback = true node.dont-reconnect = true node.dont-move = true }",
        ))?;
    let mut chunk = [0; 1024];
    let mut line = Vec::with_capacity(BARS * 4 + 2);
    let mut malformed = false;
    while poll(stop, Some(&stdout), Some(Duration::from_secs(3)))? == Ready::Output {
        let count = stdout.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        for part in chunk[..count].split_inclusive(|&byte| byte == b'\n') {
            if line.len() + part.len() <= BARS * 4 + 2 && !malformed {
                line.extend_from_slice(part);
            } else {
                malformed = true;
            }
            if part.last() == Some(&b'\n') {
                if !malformed
                    && let Some(levels) = parse_frame(&line)
                    && let Ok(mut frame) = latest.lock()
                {
                    *frame = Some(levels);
                }
                line.clear();
                malformed = false;
            }
        }
    }
    Ok(())
}

fn parse_frame(line: &[u8]) -> Option<Frame> {
    let mut values = std::str::from_utf8(line)
        .ok()?
        .trim_end()
        .split_terminator(';');
    let mut frame = [0; BARS];
    for level in &mut frame {
        *level = values.next()?.parse::<u8>().ok()?.min(100);
    }
    values.next().is_none().then_some(frame)
}

struct Process(Child);

impl Process {
    fn start(command: &mut Command) -> io::Result<(Self, ChildStdout)> {
        let mut process = Self(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let stdout = process
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing spectrum output pipe"))?;
        Ok((process, stdout))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(PartialEq, Eq)]
enum Ready {
    Stopped,
    Timeout,
    Output,
}

fn poll(
    stop: &UnixStream,
    stdout: Option<&ChildStdout>,
    wait: Option<Duration>,
) -> io::Result<Ready> {
    let mut fds = [
        libc::pollfd {
            fd: stop.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: stdout.map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let timeout = wait.map_or(-1, |wait| wait.as_millis().min(i32::MAX as u128) as i32);
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    if fds[0].revents != 0 {
        Ok(Ready::Stopped)
    } else if fds[1].revents != 0 {
        Ok(Ready::Output)
    } else {
        Ok(Ready::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_playback_stream_owned_by_the_requested_process_is_used() {
        let graph = json!([
            {"id":7,"type":"PipeWire:Interface:Client","info":{"props":{"pipewire.sec.pid":421}}},
            {"id":8,"type":"PipeWire:Interface:Client","info":{"props":{"pipewire.sec.pid":100,"application.process.id":"421"}}},
            {"id":9,"type":"PipeWire:Interface:Client","info":{"props":{"pipewire.sec.pid":200,"application.process.id":"422","client.api":"pipewire-pulse"}}},
            {"id":12,"type":"PipeWire:Interface:Node","info":{"props":{"client.id":8,"object.serial":44,"media.class":"Stream/Output/Audio"}}},
            {"id":13,"type":"PipeWire:Interface:Node","info":{"props":{"client.id":7,"object.serial":45,"media.class":"Stream/Input/Audio"}}},
            {"id":14,"type":"PipeWire:Interface:Node","info":{"props":{"client.id":7,"object.serial":"46","media.class":"Stream/Output/Audio"}}},
            {"id":15,"type":"PipeWire:Interface:Node","info":{"props":{"client.id":9,"object.serial":47,"media.class":"Stream/Output/Audio"}}}
        ]);
        assert_eq!(stream_serial(&graph, 421), Some(46));
        assert_eq!(stream_serial(&graph, 422), Some(47));
        assert_eq!(stream_serial(&graph, 999), None);
        let mut multiple = graph.clone();
        multiple.as_array_mut().unwrap().push(graph[5].clone());
        assert_eq!(stream_serial(&multiple, 421), None);
    }

    #[test]
    fn accepts_complete_raw_frames_only() {
        let line = format!("{}55;101;\n", "0;".repeat(BARS - 2));
        let frame = parse_frame(line.as_bytes()).unwrap();
        assert_eq!(&frame[BARS - 2..], &[55, 100]);
        assert!(parse_frame("0;".repeat(BARS - 1).as_bytes()).is_none());
        assert!(parse_frame("0;".repeat(BARS + 1).as_bytes()).is_none());
    }
}
