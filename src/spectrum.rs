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
struct Output {
    ui: thread::Thread,
    frame: Mutex<(Frame, bool)>,
}

impl Output {
    fn publish(&self, frame: Frame) {
        if let Ok(mut state) = self.frame.lock()
            && state.0 != frame
        {
            *state = (frame, true);
            drop(state);
            self.ui.unpark();
        }
    }

    fn take(&self) -> Option<Frame> {
        let mut state = self.frame.lock().ok()?;
        std::mem::take(&mut state.1).then_some(state.0)
    }
}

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
        self.worker.as_ref()?.output.take()
    }
}

struct Worker {
    cancel: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
    output: Arc<Output>,
}

impl Worker {
    fn start(pid: u32) -> io::Result<Self> {
        let (cancel, stop) = UnixStream::pair()?;
        let output = Arc::new(Output {
            ui: thread::current(),
            frame: Mutex::new(([0; BARS], true)),
        });
        let publisher = output.clone();
        let thread = thread::Builder::new()
            .name("spectrum".into())
            .spawn(move || run(pid, &stop, &publisher))?;
        Ok(Self {
            cancel: Some(cancel),
            thread: Some(thread),
            output,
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

fn run(pid: u32, stop: &UnixStream, output: &Output) {
    let mut retry = Duration::from_millis(120);
    loop {
        if let Some(serial) = discover_stream(pid, stop) {
            let started = Instant::now();
            if let Err(error) = capture(serial, stop, output)
                && error.kind() == io::ErrorKind::NotFound
            {
                return;
            }
            // Forget the previous stream's final frame across interruptions.
            output.publish([0; BARS]);
            if started.elapsed() > Duration::from_secs(2) {
                retry = Duration::from_millis(120);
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

const RATE: usize = 48_000;
const HOP: usize = RATE / 120;
const HOP_BYTES: usize = HOP * 2 * size_of::<i32>();
const TARGET_PROPS: &str =
    "{ node.dont-fallback = true node.dont-reconnect = true node.dont-move = true }";

// A causal, constant-peak-gain bandpass per frequency. Use a broader passband
// on the low notes: a narrow 45 Hz filter takes several cycles to settle.
struct Band {
    gain: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
    displayed: f32,
}

impl Band {
    fn new(index: usize) -> Self {
        let frequency = 45.0 * (16_000.0_f32 / 45.0).powf(index as f32 / (BARS - 1) as f32);
        let omega = std::f32::consts::TAU * frequency / RATE as f32;
        let q = (frequency / 90.0).clamp(1.0, 5.0);
        let alpha = omega.sin() / (2.0 * q);
        let scale = 1.0 / (1.0 + alpha);
        Self {
            gain: alpha * scale,
            a1: -2.0 * omega.cos() * scale,
            a2: (1.0 - alpha) * scale,
            z1: [0.0; 2],
            z2: [0.0; 2],
            displayed: 0.0,
        }
    }

    fn level(&mut self, pcm: &[[f32; 2]; HOP]) -> u8 {
        let mut peak = 0.0_f32;
        for sample in pcm {
            for (ch, &input) in sample.iter().enumerate() {
                let x = self.gain * input;
                let y = x + self.z1[ch];
                self.z1[ch] = self.z2[ch] - self.a1 * y;
                self.z2[ch] = -x - self.a2 * y;
                peak = peak.max(y.abs());
            }
        }
        // Flush the filter's inaudible tail before its state becomes subnormal.
        if peak < 1e-14 {
            self.z1 = [0.0; 2];
            self.z2 = [0.0; 2];
        }
        // Map -60..-3 dBFS to the display. Attack within this hop, then fall
        // by a full scale in 80 ms so a second drum hit remains distinct.
        let level = ((20.0 * peak.max(0.001).log10() + 60.0) * (100.0 / 57.0)).clamp(0.0, 100.0);
        let release = 100.0 * HOP as f32 / (0.080 * RATE as f32);
        self.displayed = level.max(self.displayed - release);
        self.displayed.round() as u8
    }
}

fn analyze(bands: &mut [Band; BARS], bytes: &[u8; HOP_BYTES]) -> Frame {
    // Separate stereo filters retain the energy in out-of-phase material.
    let mut pcm = [[0.0; 2]; HOP];
    for (sample, stereo) in pcm.iter_mut().zip(bytes.as_chunks::<8>().0) {
        for (channel, word) in sample.iter_mut().zip(stereo.as_chunks::<4>().0) {
            *channel = i32::from_ne_bytes(*word) as f32 / 2_147_483_648.0;
        }
    }
    std::array::from_fn(|index| bands[index].level(&pcm))
}

fn capture(serial: u64, stop: &UnixStream, output: &Output) -> io::Result<()> {
    // Some releases of pw-cat do not accept --raw. Detect support by the
    // arrival of PCM, so those installations can keep using the CAVA backend.
    let recorder = Process::start(Command::new("pw-cat").args([
        "--record",
        "--raw",
        "--format",
        "s32",
        "--channels",
        "2",
        "--rate",
        "48000",
        "--latency",
        "256",
        "--properties",
        TARGET_PROPS,
        "--target",
        &serial.to_string(),
        "-",
    ]));
    if let Ok((_recorder, mut stdout)) = recorder {
        let mut bands = std::array::from_fn(Band::new);
        let mut bytes = [0; HOP_BYTES * 8];
        let mut filled = 0;
        let mut received = false;
        let mut latest = None;
        loop {
            // Drain any backlog before publishing. Following a scheduler stall
            // the display must resume at the current hop, not replay old PCM.
            let wait = if latest.is_some() {
                Duration::ZERO
            } else {
                Duration::from_secs(2)
            };
            match poll(stop, Some(&stdout), Some(wait))? {
                Ready::Stopped => return Ok(()),
                Ready::Timeout => match latest.take() {
                    Some(frame) => {
                        output.publish(frame);
                        continue;
                    }
                    None => break,
                },
                Ready::Output => {}
            }
            let count = stdout.read(&mut bytes[filled..])?;
            if count == 0 {
                break;
            }
            filled += count;
            let (hops, tail) = bytes[..filled].as_chunks::<HOP_BYTES>();
            let used = filled - tail.len();
            for samples in hops {
                latest = Some(analyze(&mut bands, samples));
                received = true;
            }
            bytes.copy_within(used..filled, 0);
            filled -= used;
        }
        if received {
            return Ok(());
        }
    }
    capture_cava(serial, stop, output)
}

fn capture_cava(serial: u64, stop: &UnixStream, output: &Output) -> io::Result<()> {
    let mut config = tempfile::NamedTempFile::new()?;
    write!(
        config,
        "[general]\nframerate = 100\nbars = {BARS}\n\
         [input]\nmethod = pipewire\nsource = {serial}\nactive = 1\nvirtual = 0\n\
         [smoothing]\nnoise_reduction = 8\n\
         [output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = binary\nbit_format = 8\nchannels = mono\n"
    )?;
    config.flush()?;
    let (_child, mut stdout) = Process::start(
        Command::new("cava")
            .arg("-p")
            .arg(config.path())
            .env("PIPEWIRE_PROPS", TARGET_PROPS),
    )?;
    // Keep only the newest complete frame if several arrive between reads.
    let mut bytes = [0; BARS * 32];
    let mut filled = 0;
    while poll(stop, Some(&stdout), Some(Duration::from_secs(3)))? == Ready::Output {
        let count = stdout.read(&mut bytes[filled..])?;
        if count == 0 {
            break;
        }
        filled += count;
        let (newest, used) = latest_complete_frame(&bytes[..filled]);
        if let Some(newest) = newest {
            output.publish(newest);
            bytes.copy_within(used..filled, 0);
            filled -= used;
        }
    }
    Ok(())
}

fn latest_complete_frame(bytes: &[u8]) -> (Option<Frame>, usize) {
    let (frames, _) = bytes.as_chunks::<BARS>();
    let latest = frames
        .last()
        .map(|frame| frame.map(|value| ((u16::from(value) * 100 + 127) / 255) as u8));
    (latest, frames.len() * BARS)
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
    fn binary_frames_skip_backlog_and_preserve_an_incomplete_tail() {
        let mut bytes = vec![255; BARS];
        bytes.extend([128; BARS]);
        bytes.extend([0, 255]);
        assert_eq!(latest_complete_frame(&bytes[..BARS - 1]), (None, 0));
        let (frame, used) = latest_complete_frame(&bytes);
        assert_eq!(frame, Some([50; BARS]));
        assert_eq!(used, BARS * 2);
        bytes.drain(..used);
        bytes.extend([128; BARS - 2]);
        let (frame, used) = latest_complete_frame(&bytes);
        assert_eq!(used, BARS);
        assert_eq!(&frame.unwrap()[..3], &[0, 100, 50]);
    }

    fn stereo_tone(hop: usize, frequency: f32, amplitude: f32) -> [u8; HOP_BYTES] {
        let mut bytes = [0; HOP_BYTES];
        for (index, stereo) in bytes.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let t = (hop * HOP + index) as f32 / RATE as f32;
            let wave = (std::f32::consts::TAU * t * frequency).sin();
            let sample = (wave * amplitude * i32::MAX as f32) as i32;
            // Opposite phase must remain visible just like an ordinary stereo mix.
            stereo[..4].copy_from_slice(&sample.to_ne_bytes());
            stereo[4..].copy_from_slice(&(-sample).to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn tones_attack_within_one_hop_and_preserve_frequency_and_loudness() {
        for (index, frequency) in [(4, 88.0), (18, 925.0), (27, 4_180.0)] {
            let mut bands = std::array::from_fn(Band::new);
            let quiet = analyze(&mut bands, &stereo_tone(0, frequency, 0.008));
            assert!(
                (10..40).contains(&quiet[index]),
                "{frequency} Hz: {quiet:?}"
            );
            let loud = analyze(&mut bands, &stereo_tone(1, frequency, 0.5));
            assert!(loud[index] > 80, "{frequency} Hz: {loud:?}");
            let settled = analyze(&mut bands, &stereo_tone(2, frequency, 0.5));
            assert!(settled[index] >= *settled.iter().max().unwrap() - 1);
            let mut tail = [0; BARS];
            for _ in 0..15 {
                tail = analyze(&mut bands, &[0; HOP_BYTES]);
            }
            assert_eq!(tail, [0; BARS], "{frequency} Hz");
        }
    }

    #[test]
    fn receiver_skips_stale_frames_and_unchanged_silence() {
        let output = Output {
            frame: Mutex::new(([0; BARS], true)),
            ui: thread::current(),
        };
        assert_eq!(output.take(), Some([0; BARS]));
        output.publish([0; BARS]);
        assert_eq!(output.take(), None);
        output.publish([60; BARS]);
        output.publish([80; BARS]);
        assert_eq!(output.take(), Some([80; BARS]));
        output.publish([0; BARS]);
        assert_eq!(output.take(), Some([0; BARS]));
    }
}
