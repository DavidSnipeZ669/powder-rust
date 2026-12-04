//! Rewind Recorder (BETA), stage 1: video capture with a modern ffmpeg.
//!
//! Windows Graphics Capture (ffmpeg's `gfxcapture` source) grabs a game window, any window or a
//! whole screen straight into GPU (D3D11) frames, and the graphics card's own encoder (NVIDIA
//! NVENC, AMD AMF, Intel QSV) compresses them without the frames ever coming back to the CPU, the
//! same zero-copy path OBS uses. Sound comes from rwaudio.rs (per program, everything you hear,
//! microphone), each source on its own track plus one mixed track. Also here: the replay buffer,
//! live highlights, H.264 copies for Powder's tools and the "while recording" setting.
//!
//! The ffmpeg used here is downloaded once into engine\ffmpeg (Powder's own ffmpeg is too old for
//! gfxcapture). Powder's recorder stays available as the other choice in the Recorder settings.
use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, OnceLock};
use super::rwaudio;
use std::time::{Duration, Instant};

const RELEASES: &str = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/latest";

/// The recorder's own settings, kept in Rewind's prefs.json under "rewindRecorder".
pub fn opts() -> Value {
    let p = super::games::prefs();
    let mut o = json!({
        "source": "game",      // game (the window in front when recording starts) | window | screen
        "window": "",          // window mode: part of the program's file name, e.g. "cod" or "Spotify"
        "codec": "h264",       // h264 | hevc | av1
        "encoder": "auto",     // auto | nvenc | amf | qsv | cpu
        "quality": "medium",   // low | medium | high
        "cursor": false,
    });
    if let Some(saved) = p["rewindRecorder"].as_object() {
        for (k, v) in saved {
            o[k] = v.clone();
        }
    }
    o
}

/// Which recorder the record button uses: "rewind" (BETA) or "powder" (the default).
pub fn chosen() -> &'static str {
    if super::games::prefs()["recorderEngine"] == "rewind" {
        "rewind"
    } else {
        "powder"
    }
}

// ---- ffmpeg ----

pub fn ffmpeg_dir() -> PathBuf {
    crate::setup::engine_dir().join("ffmpeg")
}
pub fn ffmpeg() -> PathBuf {
    ffmpeg_dir().join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
}

static DOWNLOADING: Mutex<Option<String>> = Mutex::new(None);

/// What the download is doing, for the settings dialog ("" when idle).
pub fn download_state() -> String {
    DOWNLOADING.lock().clone().unwrap_or_default()
}

/// Download a current ffmpeg (BtbN's Windows builds, GPL, with NVENC/AMF/QSV and gfxcapture) once.
pub fn ensure_ffmpeg() -> Result<PathBuf> {
    let exe = ffmpeg();
    if exe.exists() {
        return Ok(exe);
    }
    if !cfg!(windows) {
        bail!("the Rewind Recorder only runs on Windows");
    }
    {
        let mut d = DOWNLOADING.lock();
        if d.is_some() {
            bail!("ffmpeg is still downloading");
        }
        *d = Some("Finding the newest ffmpeg...".into());
    }
    let r = (|| -> Result<PathBuf> {
        let rel: Value = crate::setup::agent().get(RELEASES).set("User-Agent", "Rewind").call()?.into_json()?;
        // a release build (ffmpeg-n8.x-latest-win64-gpl-8.x.zip), not the shared-DLL or master ones
        let asset = rel["assets"]
            .as_array()
            .context("no files in the ffmpeg release")?
            .iter()
            .filter_map(|a| Some((a["name"].as_str()?.to_string(), a["browser_download_url"].as_str()?.to_string())))
            .filter(|(n, _)| n.starts_with("ffmpeg-n") && n.contains("win64-gpl-") && !n.contains("shared") && n.ends_with(".zip"))
            .max_by(|a, b| a.0.cmp(&b.0))
            .context("no Windows ffmpeg build in the release")?;
        *DOWNLOADING.lock() = Some(format!("Downloading {} (about 200 MB, once)...", asset.0));
        let dir = ffmpeg_dir();
        std::fs::create_dir_all(&dir)?;
        let zip_path = dir.join("ffmpeg.zip.part");
        crate::setup::download_quiet(&asset.1, &zip_path)?;
        *DOWNLOADING.lock() = Some("Unpacking ffmpeg...".into());
        let mut z = zip::ZipArchive::new(std::fs::File::open(&zip_path)?).context("the ffmpeg download is damaged; try again")?;
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            let name = f.name().replace('\\', "/");
            let file = name.rsplit('/').next().unwrap_or("").to_string();
            if name.contains("/bin/") && (file == "ffmpeg.exe" || file == "ffprobe.exe") {
                let tmp = dir.join(format!("{file}.part"));
                std::io::copy(&mut f, &mut std::fs::File::create(&tmp)?)?;
                std::fs::rename(&tmp, dir.join(&file))?;
            }
        }
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_file(dir.join("encoders.json"));
        if !exe.exists() {
            bail!("ffmpeg.exe wasn't in the download");
        }
        crate::log(&format!("rewind recorder: installed {}", asset.0));
        Ok(exe.clone())
    })();
    *DOWNLOADING.lock() = None;
    r
}

fn hidden(c: &mut Command) -> &mut Command {
    crate::gpu::HiddenExt::creation_flags_hidden(c);
    c
}

// ---- encoders ----

const VENDORS: [&str; 3] = ["nvenc", "amf", "qsv"];

fn encoder_name(codec: &str, vendor: &str) -> String {
    match vendor {
        "cpu" => match codec {
            "hevc" => "libx265".into(),
            "av1" => "libsvtav1".into(),
            _ => "libx264".into(),
        },
        v => format!("{codec}_{v}"),
    }
}

/// Which codec/encoder pairs really work on this PC: each is tried with a short real capture of
/// the main screen, so a driver that lists an encoder it can't run is caught here. Cached until
/// ffmpeg changes.
pub fn encoders(refresh: bool) -> Value {
    let cache = ffmpeg_dir().join(format!("encoders-v2-{}.json", recorder_gpu().map(|n| n.to_string()).unwrap_or_else(|| "auto".into())));
    if !refresh {
        if let Some(v) = std::fs::read(&cache).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            return v;
        }
    }
    let ff = ffmpeg();
    if !ff.exists() {
        return json!({});
    }
    let mut out = serde_json::Map::new();
    for codec in ["h264", "hevc", "av1"] {
        let mut ok: Vec<&str> = Vec::new();
        for v in VENDORS {
            let probe = Rec { source: Source::Screen(0), fps: 30, codec: codec.into(), vendor: v.into(), quality: "low".into(), height: -1, cursor: false, keyint: 2, adapter: recorder_gpu() };
            let mut c = Command::new(&ff);
            c.args(["-hide_banner", "-loglevel", "error"]).args(probe.input_args()).args(probe.video_args()).args(["-frames:v", "8", "-f", "null", "-"]);
            c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
            hidden(&mut c);
            // its errors go to the recorder log, so a failing encoder says why
            c.stderr(std::fs::OpenOptions::new().create(true).append(true).open(log_file()).map(Stdio::from).unwrap_or_else(|_| Stdio::null()));
            {
                if let Ok(mut l) = std::fs::OpenOptions::new().create(true).append(true).open(log_file()) {
                    let _ = writeln!(l, "\n---- encoder test {codec} {v}: {:?}", c);
                }
            }
            let good = match c.spawn() {
                Ok(mut ch) => wait_timeout(&mut ch, Duration::from_secs(15)).map(|s| s.success()).unwrap_or(false),
                Err(_) => false,
            };
            if let Ok(mut l) = std::fs::OpenOptions::new().create(true).append(true).open(log_file()) {
                let _ = writeln!(l, "---- {codec} {v}: {}", if good { "works" } else { "doesn't work here" });
            }
            if good {
                ok.push(v);
            }
        }
        out.insert(codec.into(), json!(ok));
    }
    let v = Value::Object(out);
    let _ = std::fs::write(&cache, serde_json::to_vec_pretty(&v).unwrap_or_default());
    crate::log(&format!("rewind recorder: working encoders {v}"));
    v
}

fn wait_timeout(ch: &mut Child, d: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + d;
    loop {
        if let Ok(Some(s)) = ch.try_wait() {
            return Some(s);
        }
        if Instant::now() > until {
            let _ = ch.kill();
            let _ = ch.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---- the recording command ----

#[derive(Clone, Debug)]
pub enum Source {
    Screen(i64),
    /// a window by its handle (the game in front when recording started)
    Hwnd(u64),
    /// a window by part of its program's file name
    Exe(String),
}

#[derive(Clone, Debug)]
pub struct Rec {
    pub source: Source,
    pub fps: i64,
    pub codec: String,
    pub vendor: String,
    pub quality: String,
    /// output height (-1 = as captured); scaling is done on the GPU
    pub height: i64,
    pub cursor: bool,
    /// which graphics card captures and encodes (Windows' adapter number; None = automatic)
    pub adapter: Option<i64>,
    /// seconds between keyframes (1 for the replay buffer, so its pieces cut every second)
    pub keyint: i64,
}

/// A program name safe inside a filter graph (no characters the graph or a regex treats specially).
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || " _-.".contains(*c)).collect()
}

impl Rec {
    fn gfx(&self) -> String {
        let src = match &self.source {
            Source::Screen(i) => format!("monitor_idx={i}"),
            Source::Hwnd(h) => format!("hwnd={h}"),
            Source::Exe(e) => format!("window_exe=(?i){}", plain(e)),
        };
        format!("gfxcapture={src}:max_framerate={}:capture_cursor={}", self.fps, self.cursor as u8)
    }

    /// The capture as an ffmpeg filter graph, ending in frames the chosen encoder takes directly:
    /// D3D11 for NVENC/AMF, mapped to QSV for Intel, downloaded to the CPU only for the software
    /// encoder.
    fn graph(&self) -> String {
        // gfxcapture hands over frames whenever the screen changes: fps= makes the rate steady
        let mut g = format!("{},fps={}", self.gfx(), self.fps);
        // convert to NV12 on the GPU (what every hardware encoder takes), resizing in the same step
        let (w, h) = if self.height > 0 { ("-2".to_string(), self.height.to_string()) } else { ("iw".to_string(), "ih".to_string()) };
        g.push_str(&format!(",scale_d3d11=width={w}:height={h}:format=nv12"));
        match self.vendor.as_str() {
            "qsv" => g.push_str(",hwmap=derive_device=qsv,format=qsv"),
            "cpu" => g.push_str(",hwdownload,format=nv12"),
            _ => {}
        }
        g.push_str("[v]");
        g
    }

    /// The graphics card to capture and encode on: the chosen one, or Intel's for Quick Sync.
    fn hw_args(&self) -> Vec<String> {
        let dev = match (self.adapter, self.vendor.as_str()) {
            (Some(n), _) => format!("d3d11va=d3d:{n}"),
            (None, "qsv") => "d3d11va=d3d:,vendor_id=0x8086".into(),
            _ => return Vec::new(),
        };
        let mut a = vec!["-init_hw_device".into(), dev];
        if self.vendor == "qsv" {
            a.extend(["-init_hw_device".into(), "qsv=qs@d3d".into()]);
        }
        a.extend(["-filter_hw_device".into(), "d3d".into()]);
        a
    }

    fn input_args(&self) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        a.extend(self.hw_args());
        a.extend(["-filter_complex".into(), self.graph(), "-map".into(), "[v]".into()]);
        a
    }

    /// Bitrate for the quality at this frame size: H.264 needs the most, HEVC and AV1 about 60%.
    fn bitrate_kbps(&self, height: i64) -> i64 {
        let h = if height > 0 { height } else { 1440 };
        let base = match self.quality.as_str() {
            "low" => 12_000,
            "high" => 45_000,
            _ => 24_000,
        } as f64;
        let size = (h as f64 / 1440.0).powf(2.0).max(0.2);
        let rate = (self.fps as f64 / 60.0).max(0.5);
        let codec = if self.codec == "h264" { 1.0 } else { 0.6 };
        (base * size * rate * codec) as i64
    }

    fn video_args(&self) -> Vec<String> {
        let enc = encoder_name(&self.codec, &self.vendor);
        let kb = self.bitrate_kbps(self.height);
        let mut a: Vec<String> = vec!["-c:v".into(), enc, "-g".into(), (self.fps * self.keyint.max(1)).to_string()];
        a.extend(["-b:v".into(), format!("{kb}k"), "-maxrate".into(), format!("{}k", kb * 3 / 2), "-bufsize".into(), format!("{}k", kb * 2)]);
        // light presets: the game keeps the GPU; quality comes from the bitrate
        match self.vendor.as_str() {
            "nvenc" => a.extend(["-preset", "p4", "-rc", "vbr", "-bf", "0"].map(String::from)),
            "amf" => a.extend(["-quality", "speed", "-rc", "vbr_peak", "-bf", "0"].map(String::from)),
            "qsv" => a.extend(["-preset", "faster"].map(String::from)),
            _ => match self.codec.as_str() {
                "av1" => a.extend(["-preset", "10"].map(String::from)),
                _ => a.extend(["-preset", "veryfast"].map(String::from)),
            },
        }
        if self.codec == "hevc" {
            // Windows/Chromium players want hvc1
            a.extend(["-tag:v", "hvc1"].map(String::from));
        }
        a
    }


    /// The whole recording command: audio pipes as inputs, the capture graph, one mixed sound
    /// track (plus one track per source when asked), into a file or the replay buffer.
    fn command(&self, ff: &Path, out: &Output, feeds: &[rwaudio::Feed], tracks: bool) -> Command {
        let mut c = Command::new(ff);
        c.args(["-hide_banner", "-loglevel", "warning", "-y"]);
        c.args(self.hw_args());
        for f in feeds {
            c.args(rwaudio::input_args(f));
        }
        let n = feeds.len();
        let mut graph = self.graph();
        if n > 1 {
            let ins: String = (0..n).map(|i| format!("[{i}:a]")).collect();
            graph.push_str(&format!(";{ins}amix=inputs={n}:normalize=0:dropout_transition=0[mix]"));
        }
        c.args(["-filter_complex", &graph, "-map", "[v]"]);
        let mut titles: Vec<String> = Vec::new();
        if n == 1 {
            c.args(["-map", "0:a"]);
            titles.push(feeds[0].label.clone());
        } else if n > 1 {
            c.args(["-map", "[mix]"]);
            titles.push("All sound".into());
            if tracks {
                for (i, f) in feeds.iter().enumerate() {
                    c.args(["-map".to_string(), format!("{i}:a")]);
                    titles.push(f.label.clone());
                }
            }
        }
        c.args(self.video_args());
        if n > 0 {
            c.args(["-c:a", "aac", "-b:a", "192k"]);
            for (i, t) in titles.iter().enumerate() {
                c.args([format!("-metadata:s:a:{i}"), format!("title={t}")]);
            }
        }
        match out {
            // fragmented MP4: a crash or power cut still leaves a playable file up to the last second
            Output::File(p) => {
                c.args(["-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-frag_duration", "1000000"]);
                c.arg(p);
            }
            // one-second pieces, the oldest overwritten: "save replay" joins the newest ones
            Output::Replay(dir, secs) => {
                c.args(["-f", "segment", "-segment_time", "1", "-segment_wrap"]).arg((secs + 5).to_string());
                c.args(["-segment_format", "matroska", "-reset_timestamps", "1"]);
                c.arg(dir.join("piece%04d.mkv"));
            }
        }
        c
    }
}

pub enum Output {
    File(PathBuf),
    /// (folder of pieces, seconds kept)
    Replay(PathBuf, i64),
}

/// The encoder to use for a codec: the chosen one if it works here, else the first that does
/// (NVIDIA, AMD, Intel), else the CPU.
fn pick_vendor(codec: &str, want: &str) -> String {
    let e = encoders(false);
    let ok: Vec<String> = e[codec].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if want == "cpu" {
        return "cpu".into();
    }
    if want != "auto" && ok.iter().any(|v| v == want) {
        return want.into();
    }
    // a chosen graphics card: its own maker's encoder first
    if let Some(v) = recorder_gpu().and_then(|n| gpus().into_iter().find(|g| g.0 == n)).map(|g| g.2) {
        if ok.iter().any(|x| *x == v) {
            return v;
        }
    }
    ok.into_iter().next().unwrap_or_else(|| "cpu".into())
}

// ---- running ----

/// How a recording ended, for recorder.rs.
pub struct Ended {
    /// the finished file (None for the replay buffer: its clips were saved as they were asked for)
    pub path: Option<PathBuf>,
    pub bookmarks: Vec<f64>,
    pub error: Option<String>,
    /// live highlights: (game id, videoEvents)
    pub live: Option<(String, Vec<Value>)>,
}

struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    path: PathBuf,
    folder: PathBuf,
    started: Instant,
    bookmarks: Vec<f64>,
    feeds: Vec<rwaudio::Feed>,
    replay: Option<(PathBuf, i64)>,
    live: Option<Arc<Live>>,
}

fn slot() -> &'static Mutex<Option<Running>> {
    static S: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

pub fn is_running() -> bool {
    slot().lock().is_some()
}

pub fn is_replay() -> bool {
    slot().lock().as_ref().map(|r| r.replay.is_some()).unwrap_or(false)
}

/// The sound sources, from Powder's audio settings (so switching recorder changes nothing):
/// the captured program's sound (or everything you hear, for the whole screen), the microphone,
/// Discord, plus any extra programs picked in the Recorder settings (e.g. Spotify).
fn audio_sources(source: &Source, s: &Value, o: &Value) -> Vec<rwaudio::Source> {
    use rwaudio::{Kind, Source as A};
    let mut out: Vec<A> = Vec::new();
    if s["recorderAudioForegroundEnabled"] != false {
        match source {
            Source::Screen(_) => out.push(A { label: "Everything you hear".into(), kind: Kind::System }),
            Source::Hwnd(h) => {
                if let Some((pid, exe)) = window_process(*h) {
                    out.push(A { label: exe, kind: Kind::Process(pid) });
                }
            }
            Source::Exe(e) => {
                if let Some(pid) = process_by_exe(e) {
                    out.push(A { label: e.clone(), kind: Kind::Process(pid) });
                }
            }
        }
    }
    let mut extra: Vec<String> = o["extraApps"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if s["recorderAudioDiscordEnabled"] == true {
        extra.push("Discord.exe".into());
    }
    for e in extra {
        if out.iter().any(|a| a.label.eq_ignore_ascii_case(&e)) || matches!(source, Source::Screen(_)) {
            continue; // already in (the whole screen already has everything)
        }
        match process_by_exe(&e) {
            Some(pid) => out.push(A { label: e, kind: Kind::Process(pid) }),
            None => crate::log(&format!("rewind recorder: {e} isn't running, its sound isn't recorded")),
        }
    }
    if s["recorderAudioInputEnabled"] == true {
        let dev = s["recorderAudioInputDevice"].as_str().unwrap_or("").trim_start_matches("CAPTURE").trim().to_string();
        let dev = if dev.is_empty() || dev.eq_ignore_ascii_case("default") { None } else { Some(dev) };
        out.push(A { label: "Microphone".into(), kind: Kind::Mic(dev) });
    }
    out
}

/// Start recording (or the replay buffer) into `folder`; `live_game` turns on live highlights.
/// `on_end` runs once, when ffmpeg has finished (stop(), or the captured window closed).
pub fn start(s: &Value, folder: &Path, live_game: Option<String>, on_end: impl FnOnce(Ended) + Send + 'static) -> Result<()> {
    if is_running() {
        return Ok(());
    }
    let ff = ensure_ffmpeg()?;
    let o = opts();
    let screen = s["recorderScreenDevice"].as_i64().unwrap_or(0).max(0);
    let source = match o["source"].as_str().unwrap_or("game") {
        "screen" => Source::Screen(screen),
        "window" => {
            let w = o["window"].as_str().unwrap_or("").trim().to_string();
            if w.is_empty() {
                bail!("Choose which program's window to record in the Recorder settings.");
            }
            Source::Exe(w)
        }
        _ => match foreground_window() {
            Some(h) => Source::Hwnd(h),
            None => Source::Screen(screen),
        },
    };
    let replay_secs = if o["mode"] == "replay" { o["replaySeconds"].as_i64().unwrap_or(60).clamp(10, 1200) } else { 0 };
    let codec = o["codec"].as_str().unwrap_or("h264").to_string();
    let rec = Rec {
        vendor: pick_vendor(&codec, o["encoder"].as_str().unwrap_or("auto")),
        fps: s["recorderFramerate"].as_i64().unwrap_or(60).clamp(10, 240),
        codec,
        quality: o["quality"].as_str().unwrap_or("medium").to_string(),
        height: s["recorderSizeHeight"].as_i64().unwrap_or(-1),
        cursor: o["cursor"] == true,
        keyint: if replay_secs > 0 { 1 } else { 2 },
        adapter: recorder_gpu(),
        source: source.clone(),
    };
    std::fs::create_dir_all(folder)?;
    let name = chrono_name();
    let path = folder.join(format!("Rewind {name}.mp4"));
    let out = if replay_secs > 0 {
        let dir = std::env::temp_dir().join(format!("rewind-replay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Output::Replay(dir, replay_secs)
    } else {
        Output::File(path.clone())
    };
    let sources = audio_sources(&source, s, &o);
    let feeds = rwaudio::start(&sources).unwrap_or_else(|e| {
        crate::log(&format!("rewind recorder: no sound ({e:#})"));
        Vec::new()
    });
    let log_path = log_file();
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
    let mut c = rec.command(&ff, &out, &feeds, o["tracks"] != false);
    crate::log(&format!("rewind recorder: {:?}, {} sound source(s) -> {}", rec, feeds.len(), path.display()));
    {
        let mut l = &log;
        let _ = writeln!(l, "\n==== {name}: {:?}\nsound: {:?}\n{:?}", rec, sources, c);
    }
    c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::from(log));
    hidden(&mut c);
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            rwaudio::stop_all(&feeds);
            return Err(e).context("couldn't start ffmpeg");
        }
    };
    let stdin = child.stdin.take();
    // a source that can't be captured makes ffmpeg stop at once: report it instead of "recording"
    std::thread::sleep(Duration::from_millis(1500));
    if let Ok(Some(st)) = child.try_wait() {
        rwaudio::stop_all(&feeds);
        bail!("the recorder stopped straight away ({st}) - see {}", log_path.display());
    }
    let replay = match &out {
        Output::Replay(d, secs) => Some((d.clone(), *secs)),
        _ => None,
    };
    let live = match (&replay, live_game) {
        (None, Some(g)) => Some(Live::start(g, path.clone())),
        _ => None,
    };
    *slot().lock() = Some(Running { child, stdin, path, folder: folder.to_path_buf(), started: Instant::now(), bookmarks: Vec::new(), feeds, replay, live });
    std::thread::spawn(move || {
        // wait for ffmpeg to end (stop(), or the window/screen went away)
        let (r, st) = loop {
            std::thread::sleep(Duration::from_millis(250));
            let mut g = slot().lock();
            let Some(r) = g.as_mut() else { return };
            if let Ok(Some(st)) = r.child.try_wait() {
                break (g.take().unwrap(), st);
            }
        };
        rwaudio::stop_all(&r.feeds);
        if let Some((dir, _)) = &r.replay {
            let _ = std::fs::remove_dir_all(dir);
            on_end(Ended { path: None, bookmarks: r.bookmarks, error: None, live: None });
            return;
        }
        let ok = r.path.metadata().map(|m| m.len() > 1024).unwrap_or(false);
        let error = if ok { None } else { Some(format!("The recording failed ({st}). Details: {}", log_path.display())) };
        let live = if ok { r.live.as_ref().map(|l| l.finish()) } else { None };
        on_end(Ended { path: Some(r.path), bookmarks: r.bookmarks, error, live });
    });
    Ok(())
}

/// Finish the file (ffmpeg's "q" writes the end of the MP4 properly).
pub fn stop() {
    let mut g = slot().lock();
    if let Some(r) = g.as_mut() {
        if let Some(mut i) = r.stdin.take() {
            let _ = i.write_all(b"q");
            let _ = i.flush();
        }
        let pid = r.child.id();
        drop(g);
        // a stuck ffmpeg is ended after 20 s (the fragmented file is still playable)
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            let mut g = slot().lock();
            if let Some(r) = g.as_mut() {
                if r.child.id() == pid {
                    let _ = r.child.kill();
                }
            }
        });
    }
}

pub fn bookmark() {
    if let Some(r) = slot().lock().as_mut() {
        r.bookmarks.push(r.started.elapsed().as_secs_f64() * 1000.0);
    }
}

/// Replay buffer: save the last N seconds as a video, without stopping or slowing the buffer
/// (the pieces are joined, not re-encoded, by a low-priority ffmpeg).
pub fn save_replay(done: impl FnOnce(Result<PathBuf>) + Send + 'static) {
    let info = slot().lock().as_ref().and_then(|r| r.replay.clone().map(|(d, s)| (d, s, r.folder.clone())));
    let Some((dir, secs, folder)) = info else {
        done(Err(anyhow::anyhow!("the replay buffer isn't running")));
        return;
    };
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            let mut pieces: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)?
                .flatten()
                .filter(|e| e.path().extension().map(|x| x == "mkv").unwrap_or(false))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect();
            pieces.sort();
            pieces.pop(); // the newest is still being written
            let take: Vec<PathBuf> = pieces.into_iter().rev().take(secs as usize).map(|p| p.1).collect::<Vec<_>>().into_iter().rev().collect();
            if take.is_empty() {
                bail!("nothing recorded yet");
            }
            let list = dir.join(format!("list-{}.txt", chrono_name().replace(' ', "_")));
            let text: String = take.iter().map(|p| format!("file '{}'\n", p.display().to_string().replace('\\', "/").replace('\'', "'\\''"))).collect();
            std::fs::write(&list, text)?;
            let out = folder.join(format!("Rewind replay {}.mp4", chrono_name()));
            let mut c = Command::new(ffmpeg());
            c.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i"]).arg(&list);
            c.args(["-map", "0", "-c", "copy", "-movflags", "+faststart"]).arg(&out);
            c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            crate::gpu::HiddenExt::creation_flags_hidden_prio(&mut c, crate::gpu::BELOW_NORMAL);
            let st = c.status()?;
            let _ = std::fs::remove_file(&list);
            if !st.success() || !out.exists() {
                bail!("joining the replay failed ({st})");
            }
            Ok(out)
        })();
        done(r);
    });
}

pub fn log_file() -> PathBuf {
    crate::features::app_data().join("rewind-recorder.log")
}

// ---- live highlights ----
//
// While recording, the growing file is analysed in 30-second pieces (with a little overlap) by
// the same engine as "Run AI analysis", at low priority, so the highlights are ready when the
// recording ends. Only events that passed the live test (live.json) are used, once a game has
// been tested.

const LIVE_PIECE: f64 = 30.0;
const LIVE_OVERLAP: f64 = 5.0;

pub struct Live {
    game: String,
    file: PathBuf,
    events: Mutex<Vec<(String, f64)>>,
    done_until: Mutex<f64>,
    stop: std::sync::atomic::AtomicBool,
    started: Instant,
}

impl Live {
    fn start(game: String, file: PathBuf) -> Arc<Live> {
        let l = Arc::new(Live { game, file, events: Mutex::new(Vec::new()), done_until: Mutex::new(0.0), stop: Default::default(), started: Instant::now() });
        let l2 = l.clone();
        std::thread::spawn(move || {
            use std::sync::atomic::Ordering::SeqCst;
            while !l2.stop.load(SeqCst) {
                std::thread::sleep(Duration::from_secs(5));
                // stay a few seconds behind what has been written
                let now = l2.started.elapsed().as_secs_f64() - 4.0;
                let from = *l2.done_until.lock();
                if now - from >= LIVE_PIECE && !l2.stop.load(SeqCst) {
                    l2.piece(from, now);
                }
            }
        });
        l
    }

    fn piece(&self, from: f64, to: f64) {
        match analyze_piece(&self.game, &self.file, (from - LIVE_OVERLAP).max(0.0), Some(to)) {
            Ok(evs) => {
                let mut all = self.events.lock();
                for (n, t) in evs {
                    if !all.iter().any(|(n2, t2)| *n2 == n && (t2 - t).abs() < 2.0) {
                        all.push((n, t));
                    }
                }
                *self.done_until.lock() = to;
            }
            Err(e) => crate::log(&format!("rewind recorder: live analysis: {e:#}")),
        }
    }

    /// The last piece (up to the end of the file), then the highlights in Powder's shape.
    fn finish(&self) -> (String, Vec<Value>) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let from = *self.done_until.lock();
        self.piece(from, f64::MAX);
        let ready = live_ready(&self.game);
        let mut evs = self.events.lock().clone();
        evs.retain(|(n, _)| ready.as_ref().map(|r| r.iter().any(|x| x == n)).unwrap_or(true));
        evs.sort_by(|a, b| a.1.total_cmp(&b.1));
        let ej = game_dir(&self.game).and_then(|d| std::fs::read(d.join("events.json")).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(json!({}));
        (self.game.clone(), evs.iter().map(|(n, t)| super::customgame::video_event(&ej, n, *t)).collect())
    }
}

/// A game's folder: one added with Rewind, else an official one.
pub fn game_dir(id: &str) -> Option<PathBuf> {
    [super::community::games_dir().join(id), crate::setup::engine_dir().join("games").join(id)].into_iter().find(|d| d.join("events.json").exists() || d.join("game_postprocess.lua").exists())
}

/// Events that passed the live test, if the game was tested.
fn live_ready(game: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_slice(&std::fs::read(game_dir(game)?.join("live.json")).ok()?).ok()?;
    Some(v["events"].as_object()?.iter().filter(|(_, e)| e["ready"] == true).map(|(k, _)| k.clone()).collect())
}

/// Run the engine's analysis on part of a video: (event name, seconds).
fn analyze_piece(game: &str, video: &Path, start: f64, end: Option<f64>) -> Result<Vec<(String, f64)>> {
    let eng = super::customgame::engine().context("the game engine is missing")?;
    let out = std::env::temp_dir().join(format!("rewind-live-{}-{}.json", std::process::id(), (start * 10.0) as i64));
    let mut c = engine_cmd(&eng);
    c.current_dir(eng.parent().unwrap()).arg("analyze").arg(game).arg(video).arg("--out").arg(&out);
    c.arg("--start").arg(format!("{start:.2}"));
    if let Some(e) = end.filter(|e| e.is_finite() && *e < 1e9) {
        c.arg("--end").arg(format!("{e:.2}"));
    }
    c.arg("--workers").arg("1").arg("--games").arg(super::community::games_dir());
    let ff = ffmpeg();
    if ff.exists() {
        c.arg("--ffmpeg").arg(ff);
    } else if let Some(f) = crate::media::ffmpeg() {
        c.arg("--ffmpeg").arg(f);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::gpu::HiddenExt::creation_flags_hidden_prio(&mut c, crate::gpu::BELOW_NORMAL);
    let st = c.status()?;
    let v: Value = serde_json::from_slice(&std::fs::read(&out).with_context(|| format!("the analysis gave no result ({st})"))?)?;
    let _ = std::fs::remove_file(&out);
    Ok(v["events"].as_array().map(|a| a.iter().filter_map(|e| Some((e["name"].as_str()?.to_string(), e["time_sec"].as_f64()?))).collect()).unwrap_or_default())
}

/// The live test: analyse a video whole and in live-sized pieces, and compare per event. An
/// event is live ready when the pieces find (almost) exactly what the whole analysis finds.
fn live_test(game: &str, video: &Path) -> Result<Value> {
    set_live_test(json!({"running": true, "message": "Analysing the whole video..."}));
    let full = analyze_piece(game, video, 0.0, None)?;
    let dur = probe_duration(video).context("couldn't read the video's length")?;
    let mut pieces: Vec<(String, f64)> = Vec::new();
    let mut from = 0.0;
    while from < dur {
        let to = (from + LIVE_PIECE).min(dur);
        set_live_test(json!({"running": true, "message": format!("Analysing like live: {:.0}%", from * 100.0 / dur)}));
        for (n, t) in analyze_piece(game, video, (from - LIVE_OVERLAP).max(0.0), Some(to))? {
            if !pieces.iter().any(|(n2, t2)| *n2 == n && (t2 - t).abs() < 2.0) {
                pieces.push((n, t));
            }
        }
        from = to;
    }
    let mut names: Vec<String> = full.iter().chain(pieces.iter()).map(|e| e.0.clone()).collect();
    names.sort();
    names.dedup();
    let dir = game_dir(game).context("game folder not found")?;
    let mut merged: Value = std::fs::read(dir.join("live.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({"events": {}}));
    if !merged["events"].is_object() {
        merged["events"] = json!({});
    }
    for n in names {
        let a: Vec<f64> = full.iter().filter(|e| e.0 == n).map(|e| e.1).collect();
        let b: Vec<f64> = pieces.iter().filter(|e| e.0 == n).map(|e| e.1).collect();
        let found = a.iter().filter(|t| b.iter().any(|u| (*t - u).abs() < 2.0)).count() as u64;
        let right = b.iter().filter(|t| a.iter().any(|u| (*t - u).abs() < 2.0)).count() as u64;
        let ok_here = (a.is_empty() || found as f64 >= 0.95 * a.len() as f64) && (b.is_empty() || right as f64 >= 0.99 * b.len() as f64);
        // counts add up over tests; a video that scores worse starts the event over
        let old = &merged["events"][&n];
        let prev = |k: &str| if ok_here { old[k].as_u64().unwrap_or(0) } else { 0 };
        let (tf, tl, tfound, tright) = (prev("full") + a.len() as u64, prev("live") + b.len() as u64, prev("found") + found, prev("right") + right);
        let caught = if tf == 0 { 0.0 } else { tfound as f64 / tf as f64 };
        let correct = if tl == 0 { 0.0 } else { tright as f64 / tl as f64 };
        merged["events"][&n] = json!({"full": tf, "live": tl, "found": tfound, "right": tright, "caught": caught, "correct": correct,
            "ready": tf >= 50 && caught >= 0.95 && correct >= 0.99});
    }
    merged["video"] = json!(video.display().to_string());
    std::fs::write(dir.join("live.json"), serde_json::to_vec_pretty(&merged)?)?;
    Ok(merged)
}

fn probe_duration(video: &Path) -> Option<f64> {
    let probe = ffmpeg_dir().join(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" });
    let mut c = Command::new(&probe);
    c.args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]).arg(video);
    hidden(&mut c);
    String::from_utf8_lossy(&c.output().ok()?.stdout).trim().parse().ok()
}

fn live_test_state() -> &'static Mutex<Value> {
    static S: OnceLock<Mutex<Value>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(json!({})))
}
fn set_live_test(v: Value) {
    *live_test_state().lock() = v;
}

/// "Test live highlights" in the Recorder dialog.
pub fn start_live_test(game: &str, video: &str) -> Value {
    if live_test_state().lock()["running"] == true {
        return json!({"error": "a test is already running"});
    }
    if game.is_empty() || video.is_empty() {
        return json!({"error": "choose a game and a video"});
    }
    let (g, v) = (game.to_string(), PathBuf::from(video));
    set_live_test(json!({"running": true, "message": "Starting..."}));
    std::thread::spawn(move || {
        let _ = ensure_ffmpeg();
        match live_test(&g, &v) {
            Ok(r) => set_live_test(json!({"running": false, "game": g, "result": r})),
            Err(e) => set_live_test(json!({"running": false, "error": format!("{e:#}")})),
        }
    });
    json!({"ok": true})
}

// ---- HEVC / AV1 for Powder's own tools ----
//
// Powder's analyser and montage maker only decode H.264. When they're handed an HEVC or AV1
// video, they get an H.264 copy instead (made once with the graphics card, kept in a cache
// folder); everything else in Rewind uses the original.

fn codec_of(p: &Path) -> Option<String> {
    let probe = ffmpeg_dir().join(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" });
    if !probe.exists() {
        return None;
    }
    let mut c = Command::new(&probe);
    c.args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(p);
    hidden(&mut c);
    Some(String::from_utf8_lossy(&c.output().ok()?.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

pub fn proxies_dir() -> PathBuf {
    crate::features::app_data().join("h264-copies")
}

/// The H.264 copy of a video Powder's tools can't read (None when the original is fine).
pub fn native_video(p: &Path) -> Option<PathBuf> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<(PathBuf, u64), Option<PathBuf>>>> = OnceLock::new();
    let meta = p.metadata().ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let key = (p.to_path_buf(), mtime);
    if let Some(v) = CACHE.get_or_init(Default::default).lock().get(&key) {
        return v.clone();
    }
    let codec = codec_of(p);
    let res = match codec.as_deref() {
        Some("hevc") | Some("av1") => make_copy(p, mtime).map_err(|e| crate::log(&format!("H.264 copy of {}: {e:#}", p.display()))).ok(),
        _ => None,
    };
    CACHE.get_or_init(Default::default).lock().insert(key, res.clone());
    res
}

fn make_copy(p: &Path, mtime: u64) -> Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (p, mtime).hash(&mut h);
    let dir = proxies_dir();
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{:016x}.mp4", h.finish()));
    if out.exists() {
        return Ok(out);
    }
    crate::log(&format!("making an H.264 copy of {} for Powder's tools", p.display()));
    let vendor = pick_vendor("h264", "auto");
    let tmp = out.with_extension("part.mp4");
    let mut c = Command::new(ffmpeg());
    c.args(["-hide_banner", "-loglevel", "error", "-y", "-hwaccel", "auto", "-i"]).arg(p);
    c.args(["-map", "0:v:0", "-map", "0:a?", "-c:a", "copy"]);
    if vendor == "cpu" {
        c.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "18"]);
    } else {
        c.args(["-c:v".to_string(), format!("h264_{vendor}"), "-b:v".into(), "40M".into()]);
    }
    c.args(["-movflags", "+faststart"]).arg(&tmp);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::gpu::HiddenExt::creation_flags_hidden_prio(&mut c, crate::gpu::BELOW_NORMAL);
    let st = c.status()?;
    if !st.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("ffmpeg failed ({st})");
    }
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Swap video paths in a request to Powder's tools for their H.264 copies where needed.
pub fn for_native(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if let Value::String(s) = x {
                    let lk = k.to_ascii_lowercase();
                    if (lk == "path" || lk.ends_with("videopath") || lk == "inputpath") && looks_like_video(s) {
                        if let Some(c) = native_video(Path::new(s.as_str())) {
                            *s = c.display().to_string();
                        }
                    }
                } else {
                    for_native(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(for_native),
        _ => {}
    }
}

fn looks_like_video(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    [".mp4", ".mkv", ".mov", ".webm"].iter().any(|e| l.ends_with(e)) && Path::new(s).exists()
}

// ---- which graphics card ----

/// Graphics cards: (Windows' adapter number, name, encoder family).
pub fn gpus() -> Vec<(i64, String, String)> {
    let v = crate::gpu::enumerate().unwrap_or_default();
    v["gpus"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, g)| {
            let name = g["name"].as_str().unwrap_or("Graphics card").to_string();
            let vendor = g["vendor"].as_str().unwrap_or("").to_ascii_lowercase();
            let fam = if vendor.contains("nvidia") { "nvenc" } else if vendor.contains("intel") { "qsv" } else { "amf" };
            (g["index"].as_i64().unwrap_or(i as i64), name, fam.to_string())
        })
        .collect()
}

fn pref_gpu(key: &str) -> Option<i64> {
    super::games::prefs()[key].as_i64()
}
/// The card the Rewind Recorder captures and encodes on (None = automatic).
pub fn recorder_gpu() -> Option<i64> {
    pref_gpu("recorderGpu")
}

// ---- graphics card or processor for the engine ----

/// A command for Rewind's engine. Its text reading and models run on the graphics card
/// (DirectML) unless a game is being played: sharing the card with a running game can hang the
/// graphics driver until Windows restarts. "engineDevice": auto (default) | gpu | cpu.
pub fn engine_cmd(eng: &Path) -> Command {
    let mut c = Command::new(eng);
    if engine_on_cpu() {
        c.arg("--cpu");
    } else if let Some(n) = pref_gpu("engineGpu") {
        c.arg("--gpu-device").arg(n.to_string());
    }
    c
}

pub fn engine_on_cpu() -> bool {
    match super::games::prefs()["engineDevice"].as_str().unwrap_or("auto") {
        "gpu" => false,
        "cpu" => true,
        _ => super::recorder::is_recording() || game_in_front(),
    }
}

/// A full-screen window in front that isn't Rewind: a game is being played.
#[cfg(windows)]
fn game_in_front() -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let Some(h) = foreground_window() else { return false };
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if unsafe { GetWindowRect(h as usize as _, &mut r) } == 0 {
        return false;
    }
    let (w, ht) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    crate::gpu::screens().iter().any(|s| w >= s.width && ht >= s.height)
}
#[cfg(not(windows))]
fn game_in_front() -> bool {
    false
}

// ---- background work while recording ----

/// "While recording a game" for Add Game / Model Creation / analysis: keep going (default),
/// slow (lowest priority) or pause (wait until the recording ends before the next step).
pub fn before_background_step(c: &mut Command) {
    let mode = super::games::prefs()["whileRecording"].as_str().unwrap_or("keep").to_string();
    if !super::recorder::is_recording() || mode == "keep" {
        return;
    }
    if mode == "pause" {
        crate::log("recording: background work waits until it ends");
        while super::recorder::is_recording() {
            std::thread::sleep(Duration::from_secs(5));
        }
        return;
    }
    crate::gpu::HiddenExt::creation_flags_hidden_prio(c, crate::gpu::IDLE);
}

fn chrono_name() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (t.div_euclid(86400), t.rem_euclid(86400));
    // civil date from days since 1970 (UTC)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

// ---- windows to pick from ----

/// The window in front (the game, when recording starts from a hotkey in-game).
#[cfg(windows)]
fn foreground_window() -> Option<u64> {
    let h = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    if h.is_null() {
        return None;
    }
    // not Rewind's own window
    let mut pid = 0u32;
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, &mut pid) };
    if pid == std::process::id() {
        return None;
    }
    Some(h as usize as u64)
}
#[cfg(not(windows))]
fn foreground_window() -> Option<u64> {
    None
}

/// Visible top-level windows with a title: (program file name, title).
#[cfg(windows)]
pub fn windows() -> Vec<(String, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let out = &mut *(l as *mut Vec<(String, String)>);
        if IsWindowVisible(h) == 0 {
            return 1;
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), 256);
        if n <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        let mut exe = String::new();
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !p.is_null() {
            let mut b = [0u16; 520];
            let mut len = b.len() as u32;
            if QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut len) != 0 {
                exe = String::from_utf16_lossy(&b[..len as usize]).rsplit('\\').next().unwrap_or("").to_string();
            }
            CloseHandle(p);
        }
        if !exe.is_empty() && pid != std::process::id() && !matches!(exe.to_lowercase().as_str(), "explorer.exe" | "textinputhost.exe" | "applicationframehost.exe") {
            out.push((exe, title));
        }
        1
    }
    let mut out: Vec<(String, String)> = Vec::new();
    unsafe { EnumWindows(Some(cb), &mut out as *mut _ as LPARAM) };
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}
#[cfg(not(windows))]
pub fn windows() -> Vec<(String, String)> {
    Vec::new()
}

/// The process behind a window: (pid, program file name).
#[cfg(windows)]
fn window_process(h: u64) -> Option<(u32, String)> {
    let mut pid = 0u32;
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h as usize as _, &mut pid) };
    if pid == 0 {
        return None;
    }
    let exe = processes().into_iter().find(|p| p.0 == pid).map(|p| p.2).unwrap_or_else(|| "Game".into());
    Some((pid, exe))
}
#[cfg(not(windows))]
fn window_process(_h: u64) -> Option<(u32, String)> {
    None
}

/// Running processes: (pid, parent pid, file name).
#[cfg(windows)]
fn processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}
#[cfg(not(windows))]
fn processes() -> Vec<(u32, u32, String)> {
    Vec::new()
}

/// The main process of a program (one whose parent isn't the same program, so its child
/// processes' sound is included too).
fn process_by_exe(exe: &str) -> Option<u32> {
    let want = exe.to_ascii_lowercase();
    let want = if want.ends_with(".exe") { want } else { format!("{want}.exe") };
    let ps = processes();
    let same: Vec<&(u32, u32, String)> = ps.iter().filter(|p| p.2.to_ascii_lowercase() == want).collect();
    same.iter().find(|p| !same.iter().any(|q| q.0 == p.1)).or(same.first()).map(|p| p.0)
}

/// Everything the Recorder settings dialog shows.
pub fn info() -> Value {
    let games: Vec<Value> = super::games::supported(super::ctx()).into_iter().map(|g| json!({"id": g["powderGameId"], "name": g["name"]})).collect();
    json!({
        "engine": chosen(),
        "opts": opts(),
        "whileRecording": super::games::prefs()["whileRecording"].as_str().unwrap_or("keep"),
        "engineDevice": super::games::prefs()["engineDevice"].as_str().unwrap_or("auto"),
        "gpus": gpus().into_iter().map(|(i, n, _)| json!({"index": i, "name": n})).collect::<Vec<_>>(),
        "recorderGpu": super::games::prefs()["recorderGpu"].clone(),
        "engineGpu": super::games::prefs()["engineGpu"].clone(),
        "ffmpeg": ffmpeg().exists(),
        "downloading": download_state(),
        "encoders": if ffmpeg().exists() { encoders(false) } else { json!({}) },
        "windows": windows().into_iter().map(|(e, t)| json!({"exe": e, "title": t})).collect::<Vec<_>>(),
        "log": log_file().display().to_string(),
        "games": games,
        "liveTest": live_test_state().lock().clone(),
    })
}

/// Save the dialog's choices; choosing the Rewind Recorder gets ffmpeg ready in the background.
pub fn save(v: &Value) -> Value {
    if let Some(e) = v["engine"].as_str() {
        super::games::set_pref("recorderEngine", json!(if e == "rewind" { "rewind" } else { "powder" }));
    }
    for k in ["recorderGpu", "engineGpu"] {
        if !v[k].is_null() || v.get(k).is_some() {
            super::games::set_pref(k, v[k].as_i64().map(|n| json!(n)).unwrap_or(Value::Null));
        }
    }
    if let Some(w) = v["engineDevice"].as_str() {
        super::games::set_pref("engineDevice", json!(w));
    }
    if let Some(w) = v["whileRecording"].as_str() {
        super::games::set_pref("whileRecording", json!(w));
    }
    if v["opts"].is_object() {
        let mut o = opts();
        for (k, x) in v["opts"].as_object().unwrap() {
            o[k] = x.clone();
        }
        super::games::set_pref("rewindRecorder", o);
    }
    if chosen() == "rewind" && !ffmpeg().exists() && DOWNLOADING.lock().is_none() {
        std::thread::spawn(|| match ensure_ffmpeg() {
            Ok(_) => {
                encoders(true);
            }
            Err(e) => crate::log(&format!("rewind recorder: ffmpeg download failed: {e:#}")),
        });
    }
    json!({"ok": true})
}

/// "Test the encoders again" in the dialog.
pub fn retest() -> Value {
    if !ffmpeg().exists() {
        return json!({"error": "ffmpeg isn't downloaded yet"});
    }
    encoders(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rec(vendor: &str, height: i64) -> Rec {
        Rec { source: Source::Exe("cod.exe".into()), fps: 60, codec: "hevc".into(), vendor: vendor.into(), quality: "medium".into(), height, cursor: false, keyint: 2, adapter: None }
    }
    #[test]
    fn commands() {
        let r = rec("amf", 1080);
        let g = r.graph();
        assert!(g.starts_with("gfxcapture=window_exe=(?i)cod.exe:max_framerate=60:capture_cursor=0,fps=60"), "{g}");
        assert!(g.contains("scale_d3d11=width=-2:height=1080:format=nv12"));
        assert!(r.video_args().join(" ").contains("-c:v hevc_amf -g 120"));
        let q = rec("qsv", -1);
        assert!(q.input_args().join(" ").contains("qsv=qs@d3d"));
        assert!(q.graph().ends_with("hwmap=derive_device=qsv,format=qsv[v]"));
        assert_eq!(encoder_name("av1", "cpu"), "libsvtav1");
        assert!(chrono_name().len() == 19);
    }
    #[test]
    fn swaps_only_video_paths() {
        let mut v = json!({"input": {"path": "C:/nope.mp4"}, "name": "x.mp4", "videos": [{"videoPath": "C:/nope2.mp4"}]});
        for_native(&mut v); // files that don't exist are left alone
        assert_eq!(v["input"]["path"], "C:/nope.mp4");
        assert_eq!(v["name"], "x.mp4");
    }
}
