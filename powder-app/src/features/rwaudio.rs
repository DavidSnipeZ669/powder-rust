//! Rewind Recorder audio: each source (a program's sound, everything you hear, a microphone) is
//! captured with WASAPI in its own thread and fed to ffmpeg through a named pipe as 48 kHz stereo
//! float PCM.
//!
//! Every feed is locked to the wall clock: when a program is silent (WASAPI then sends nothing)
//! the gap is filled with silence, and a feed that runs ahead is trimmed, so the sound stays in
//! step with the picture however long the recording is.
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// everything you hear (the default playback device)
    System,
    /// one program and its child processes
    Process(u32),
    /// a microphone: None = the default one
    Mic(Option<String>),
}

#[derive(Clone, Debug)]
pub struct Source {
    pub label: String,
    pub kind: Kind,
}

/// A running feed: ffmpeg reads `pipe` as an input.
pub struct Feed {
    pub label: String,
    pub pipe: String,
    stop: Arc<AtomicBool>,
}

impl Feed {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // a pipe ffmpeg never opened: connect to it ourselves so its thread can end
        let _ = std::fs::OpenOptions::new().read(true).open(&self.pipe);
    }
}

pub fn stop_all(feeds: &[Feed]) {
    for f in feeds {
        f.stop();
    }
}

/// ffmpeg input options for one feed.
pub fn input_args(f: &Feed) -> Vec<String> {
    ["-f", "f32le", "-ar", "48000", "-ac", "2", "-thread_queue_size", "4096", "-i", &f.pipe].iter().map(|s| s.to_string()).collect()
}

/// Start capturing every source; each waits for ffmpeg to open its pipe.
pub fn start(sources: &[Source]) -> Result<Vec<Feed>> {
    let mut out = Vec::new();
    for (i, s) in sources.iter().enumerate() {
        let pipe = format!(r"\\.\pipe\rewind-audio-{}-{}-{}", std::process::id(), stamp(), i);
        let stop = Arc::new(AtomicBool::new(false));
        imp::spawn(s.clone(), pipe.clone(), stop.clone())?;
        out.push(Feed { label: s.label.clone(), pipe, stop });
    }
    Ok(out)
}

fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Keeps a feed in step with the clock: how many frames to pad with silence or drop.
/// `written` frames so far, `expected` frames by now. Returns (silence to add, frames to drop
/// from what was just captured).
pub fn clock_fix(written: u64, expected: u64, captured: u64) -> (u64, u64) {
    const BEHIND: u64 = RATE as u64 / 10; // 100 ms
    const AHEAD: u64 = RATE as u64 / 5; // 200 ms
    let after = written + captured;
    if after + BEHIND < expected {
        (expected - after - RATE as u64 / 50, 0) // fill up to 20 ms behind
    } else if after > expected + AHEAD {
        (0, (after - expected - RATE as u64 / 50).min(captured))
    } else {
        (0, 0)
    }
}

/// Input devices (microphones): (id, name).
pub fn mics() -> Vec<(String, String)> {
    imp::mics()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};
    use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{WriteFile, PIPE_ACCESS_OUTBOUND};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_TYPE_BYTE, PIPE_WAIT};

    const ERROR_PIPE_CONNECTED: u32 = 535;

    struct Pipe(HANDLE);
    unsafe impl Send for Pipe {}
    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe {
                DisconnectNamedPipe(self.0);
                CloseHandle(self.0);
            }
        }
    }
    impl Pipe {
        fn write(&self, b: &[u8]) -> bool {
            let mut done = 0usize;
            while done < b.len() {
                let mut n = 0u32;
                let ok = unsafe { WriteFile(self.0, b[done..].as_ptr(), (b.len() - done).min(1 << 20) as u32, &mut n, std::ptr::null_mut()) };
                if ok == 0 || n == 0 {
                    return false;
                }
                done += n as usize;
            }
            true
        }
    }

    pub fn spawn(src: Source, name: String, stop: Arc<AtomicBool>) -> Result<()> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_OUTBOUND, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 1 << 20, 0, 0, std::ptr::null()) };
        if h == INVALID_HANDLE_VALUE {
            anyhow::bail!("couldn't make the audio pipe for {}", src.label);
        }
        let pipe = Pipe(h);
        std::thread::Builder::new().name(format!("audio {}", src.label)).spawn(move || {
            if let Err(e) = run(&src, pipe, &stop) {
                crate::log(&format!("rewind recorder: audio '{}' stopped: {e:#}", src.label));
            }
        })?;
        Ok(())
    }

    fn client(kind: &Kind) -> Result<(AudioClient, bool)> {
        let e = DeviceEnumerator::new()?;
        Ok(match kind {
            Kind::Process(pid) => (AudioClient::new_application_loopback_client(*pid, true)?, true),
            Kind::System => (e.get_default_device(Direction::Render)?.get_iaudioclient()?, false),
            Kind::Mic(id) => {
                let dev = id.as_deref().and_then(|i| e.get_device(i).ok()).map(Ok).unwrap_or_else(|| e.get_default_device(Direction::Capture))?;
                (dev.get_iaudioclient()?, false)
            }
        })
    }

    fn run(src: &Source, pipe: Pipe, stop: &AtomicBool) -> Result<()> {
        // wait for ffmpeg to open the pipe
        let ok = unsafe { ConnectNamedPipe(pipe.0, std::ptr::null_mut()) };
        if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
            anyhow::bail!("ffmpeg didn't open the pipe");
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _ = wasapi::initialize_mta().ok();
        let fmt = WaveFormat::new(32, 32, SampleType::Float, RATE as usize, CHANNELS as usize, None);
        let block = fmt.get_blockalign() as usize;
        // a source that can't be opened (no microphone, program closed) records silence
        let capture = (|| -> Result<_> {
            let (mut c, events) = client(&src.kind)?;
            let mode = if events { StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 } } else { StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 2_000_000 } };
            c.initialize_client(&fmt, Direction::Capture, mode, None)?;
            let ev = if events { Some(c.set_get_eventhandle()?) } else { None };
            let cc = c.get_audiocaptureclient()?;
            c.start_stream()?;
            Ok((c, cc, ev))
        })();
        let capture = match capture {
            Ok(c) => Some(c),
            Err(e) => {
                crate::log(&format!("rewind recorder: audio '{}' unavailable ({e:#}); recording silence", src.label));
                None
            }
        };
        let t0 = Instant::now();
        let mut written: u64 = 0;
        let mut q: VecDeque<u8> = VecDeque::new();
        let mut buf: Vec<u8> = Vec::new();
        while !stop.load(Ordering::SeqCst) {
            match &capture {
                Some((_, cc, ev)) => {
                    match ev {
                        Some(h) => {
                            let _ = h.wait_for_event(10);
                        }
                        None => std::thread::sleep(Duration::from_millis(10)),
                    }
                    while let Ok(Some(n)) = cc.get_next_packet_size() {
                        if n == 0 {
                            break;
                        }
                        if cc.read_from_device_to_deque(&mut q).is_err() {
                            break;
                        }
                    }
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
            let captured = (q.len() / block) as u64;
            let expected = (t0.elapsed().as_secs_f64() * RATE as f64) as u64;
            let (pad, drop) = super::clock_fix(written, expected, captured);
            buf.clear();
            buf.resize(pad as usize * block, 0);
            q.drain(..(drop as usize * block).min(q.len()));
            let keep = q.len() / block * block;
            buf.extend(q.drain(..keep));
            written += (buf.len() / block) as u64;
            if !buf.is_empty() && !pipe.write(&buf) {
                break; // ffmpeg closed it: the recording ended
            }
        }
        if let Some((c, _, _)) = &capture {
            let _ = c.stop_stream();
        }
        Ok(())
    }

    pub fn mics() -> Vec<(String, String)> {
        let _ = wasapi::initialize_mta().ok();
        let mut out = Vec::new();
        if let Ok(e) = DeviceEnumerator::new() {
            if let Ok(col) = e.get_device_collection(Direction::Capture) {
                for d in &col {
                    if let Ok(d) = d {
                        if let (Ok(id), Ok(name)) = (d.get_id(), d.get_friendlyname()) {
                            out.push((id, name));
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn spawn(_src: Source, _name: String, _stop: Arc<AtomicBool>) -> Result<()> {
        anyhow::bail!("audio capture only runs on Windows")
    }
    pub fn mics() -> Vec<(String, String)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::clock_fix;
    #[test]
    fn stays_in_step() {
        // silent program: fill the gap
        assert_eq!(clock_fix(0, 48_000, 0), (47_040, 0));
        // in step: nothing to do
        assert_eq!(clock_fix(47_000, 48_000, 500), (0, 0));
        // running ahead: trim
        let (p, d) = clock_fix(48_000, 48_000, 20_000);
        assert_eq!(p, 0);
        assert_eq!(d, 20_000 - 960);
    }
}
