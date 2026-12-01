//! Native microphone capture and the PCM framing used by browserVoiceInput.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, mpsc};

pub const SAMPLE_RATE: u32 = 16_000;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * 300;
pub const MIC: rune::Icon = rune::Icon {
    name: "mic",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2M12 19v3"/></g>"#,
};

pub enum Recording {
    Request(Arc<[u8]>),
    Apple(Arc<[f32]>),
}

pub enum Event {
    Started,
    Finished(Result<Recording, String>),
}

pub struct Capture {
    stop: mpsc::Sender<()>,
    pub events: mpsc::Receiver<Event>,
}

impl Capture {
    pub fn start(
        order: Value,
        options: Option<Value>,
        stream: Option<s5_net::VoiceStream>,
        wake: Option<rune::Waker>,
    ) -> Self {
        let (stop, commands) = mpsc::channel();
        let (report, events) = mpsc::channel();
        std::thread::spawn(move || {
            let report = |event| {
                let _ = report.send(event);
                if let Some(wake) = &wake {
                    wake();
                }
            };
            let result =
                record(&order, &commands, stream, || report(Event::Started)).and_then(|samples| {
                    match options {
                        Some(options) => payload(&samples, &options).map(Recording::Request),
                        None => Ok(Recording::Apple(samples.into())),
                    }
                });
            report(Event::Finished(result));
        });
        Self { stop, events }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(());
    }
}

fn input_devices(host: &cpal::Host) -> Vec<(Value, cpal::Device)> {
    let mut devices = Vec::new();
    for device in host.input_devices().into_iter().flatten() {
        let Ok(label) = device.name() else { continue };
        // Browser device IDs are origin-specific. Keep Rune IDs in the same order alongside them.
        let id = format!("rune:{label}");
        if devices
            .iter()
            .any(|(entry, _): &(Value, _)| entry["deviceId"] == id)
        {
            continue;
        }
        devices.push((
            json!({"kind":"device", "deviceId":id, "label":label}),
            device,
        ));
    }
    devices
}

pub fn microphones() -> Vec<Value> {
    std::iter::once(json!({"kind":"default"}))
        .chain(
            input_devices(&cpal::default_host())
                .into_iter()
                .map(|(entry, _)| entry),
        )
        .collect()
}

fn record(
    order: &Value,
    stop: &mpsc::Receiver<()>,
    streaming: Option<s5_net::VoiceStream>,
    started: impl FnOnce(),
) -> Result<Vec<f32>, String> {
    #[cfg(target_os = "macos")]
    {
        let (answer, permission) = mpsc::channel();
        rune::Recorder::request_permission(move |result| {
            let _ = answer.send(result);
        });
        loop {
            if !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                return Err("No audio was recorded.".into());
            }
            match permission.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(rune::MicPermission::Granted) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => return Err("Allow microphone access for S5 Code in System Settings.".into()),
            }
        }
    }
    let host = cpal::default_host();
    let devices = input_devices(&host);
    let device = order
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|want| match want["kind"].as_str() {
            Some("default") => host.default_input_device(),
            Some("device") => devices
                .iter()
                .find(|(entry, _)| entry["deviceId"] == want["deviceId"])
                .map(|(_, device)| device.clone()),
            _ => None,
        })
        .or_else(|| host.default_input_device())
        .ok_or("No microphone is available.")?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let buffer = Arc::new(Mutex::new(Resampler::new(config.sample_rate.0)));
    let write = Arc::clone(&buffer);
    let (fail, errors) = mpsc::channel();
    let channels = usize::from(config.channels);
    let stream = device
        .build_input_stream_raw(
            &config,
            supported.sample_format(),
            move |data, _| {
                let mut out = write.lock().unwrap();
                macro_rules! samples {
                    ($typ:ty) => {
                        if let Some(samples) = data.as_slice::<$typ>() {
                            out.feed(samples, channels);
                        }
                    };
                }
                match data.sample_format() {
                    cpal::SampleFormat::F32 => samples!(f32),
                    cpal::SampleFormat::F64 => samples!(f64),
                    cpal::SampleFormat::I8 => samples!(i8),
                    cpal::SampleFormat::I16 => samples!(i16),
                    cpal::SampleFormat::I24 => samples!(cpal::I24),
                    cpal::SampleFormat::I32 => samples!(i32),
                    cpal::SampleFormat::I64 => samples!(i64),
                    cpal::SampleFormat::U8 => samples!(u8),
                    cpal::SampleFormat::U16 => samples!(u16),
                    cpal::SampleFormat::U32 => samples!(u32),
                    cpal::SampleFormat::U64 => samples!(u64),
                    _ => {}
                }
            },
            move |error| {
                let _ = fail.send(error.to_string());
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    if !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        return Err("No audio was recorded.".into());
    }
    stream.play().map_err(|e| e.to_string())?;
    started();
    let mut sent = 0;
    let drain = |samples: &[f32], sent: &mut usize| {
        if let Some(stream) = &streaming {
            stream.feed(&samples[*sent..]);
            *sent = samples.len();
        }
    };
    loop {
        let stopping = match stop.recv_timeout(std::time::Duration::from_millis(250)) {
            Ok(()) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Dictation cancelled.".into()),
        };
        if let Ok(error) = errors.try_recv() {
            return Err(error);
        }
        let buffer = buffer.lock().unwrap();
        drain(&buffer.samples, &mut sent);
        if stopping || buffer.samples.len() == MAX_SAMPLES {
            break;
        }
    }
    drop(stream);
    if let Ok(error) = errors.try_recv() {
        return Err(error);
    }
    let samples = std::mem::take(&mut buffer.lock().unwrap().samples);
    drain(&samples, &mut sent);
    if let Some(stream) = streaming {
        stream.finish();
    }
    if samples.is_empty() {
        Err("No audio was recorded.".into())
    } else {
        Ok(samples)
    }
}

/// A weighted average across the input frames covered by each 16 kHz output sample.
struct Resampler {
    input_rate: u32,
    remaining: u32,
    sum: f32,
    samples: Vec<f32>,
}

impl Resampler {
    fn new(input_rate: u32) -> Self {
        Self {
            input_rate,
            remaining: input_rate,
            sum: 0.0,
            samples: Vec::new(),
        }
    }

    fn feed<T: Sample>(&mut self, samples: &[T], channels: usize)
    where
        f32: FromSample<T>,
    {
        for frame in samples.chunks_exact(channels) {
            if self.samples.len() == MAX_SAMPLES {
                break;
            }
            let value = frame.iter().map(|&x| f32::from_sample(x)).sum::<f32>() / channels as f32;
            let value = if value.is_finite() {
                value.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let mut width = SAMPLE_RATE;
            while width != 0 && self.samples.len() < MAX_SAMPLES {
                let take = width.min(self.remaining);
                self.sum += value * take as f32;
                width -= take;
                self.remaining -= take;
                if self.remaining == 0 {
                    self.samples.push(self.sum / self.input_rate as f32);
                    self.remaining = self.input_rate;
                    self.sum = 0.0;
                }
            }
        }
    }
}

/// `encodeSpeechPcmRequest` uses a LE header length, UTF-8 JSON, then LE Float32 mono.
pub fn payload(samples: &[f32], options: &Value) -> Result<Arc<[u8]>, String> {
    let options = serde_json::to_vec(options).map_err(|e| e.to_string())?;
    if options.len() > 300_000 {
        return Err("Speech options are too large.".into());
    }
    let mut bytes = Vec::with_capacity(4 + options.len() + samples.len() * 4);
    bytes.extend((options.len() as u32).to_le_bytes());
    bytes.extend(options);
    for sample in samples {
        bytes.extend(sample.to_le_bytes());
    }
    Ok(bytes.into())
}

#[cfg(target_os = "macos")]
fn apple_helper() -> Option<std::path::PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let helper = executable.parent()?.join("../Helpers/t3-apple-speech");
    helper.is_file().then_some(helper)
}

pub fn apple_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::sync::OnceLock;
        static AVAILABLE: OnceLock<bool> = OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            apple_helper().is_some()
                && std::process::Command::new("/usr/bin/sw_vers")
                    .arg("-productVersion")
                    .output()
                    .ok()
                    .and_then(|output| String::from_utf8(output.stdout).ok())
                    .and_then(|version| version.split('.').next()?.trim().parse::<u32>().ok())
                    .is_some_and(|major| major >= 26)
        })
    }
    #[cfg(not(target_os = "macos"))]
    false
}

#[cfg(target_os = "macos")]
pub fn apple_transcribe(
    samples: &[f32],
    language: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let helper = apple_helper().ok_or("Apple Speech is unavailable.")?;
    let dir = std::env::temp_dir().join(format!("s5code-speech-{}", s5_net::uuid()));
    let mut builder = std::fs::DirBuilder::new();
    use std::os::unix::fs::DirBuilderExt;
    builder
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let input = dir.join("input.wav");
        let output = dir.join("result.json");
        let locale = if language == "auto" {
            Command::new("/usr/bin/defaults")
                .args(["read", "-g", "AppleLocale"])
                .output()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .and_then(|value| {
                    value
                        .trim()
                        .split('@')
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "en-US".into())
        } else {
            language.to_owned()
        };
        let run = |args: &[&std::ffi::OsStr], seconds| -> std::io::Result<Option<String>> {
            if cancelled.load(Ordering::Acquire) {
                return Ok(None);
            }
            let mut child = Command::new(&helper)
                .args(args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(std::fs::File::create(&output)?)
                .spawn()?;
            let deadline = Instant::now() + Duration::from_secs(seconds);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => {
                        return std::fs::read_to_string(&output).map(Some);
                    }
                    Ok(Some(_)) => return Ok(None),
                    Ok(None) if !cancelled.load(Ordering::Acquire) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Ok(None);
                    }
                }
            }
        };
        let Some(prepared) = run(&["prepare".as_ref(), locale.as_ref()], 600)?
            .and_then(|json| serde_json::from_str::<Value>(&json).ok())
            .and_then(|value| value["value"].as_str().map(str::to_owned))
        else {
            return Ok(None);
        };
        let mut file = std::io::BufWriter::new(std::fs::File::create(&input)?);
        let size = (samples.len() * 2) as u32;
        file.write_all(b"RIFF")?;
        file.write_all(&(36 + size).to_le_bytes())?;
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
        file.write_all(&SAMPLE_RATE.to_le_bytes())?;
        file.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
        file.write_all(b"\x02\0\x10\0data")?;
        file.write_all(&size.to_le_bytes())?;
        for sample in samples {
            file.write_all(&((*sample * 32767.0).round() as i16).to_le_bytes())?;
        }
        file.flush()?;
        run(
            &["transcribe".as_ref(), prepared.as_ref(), input.as_os_str()],
            300,
        )
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let output = result
        .map_err(|e: std::io::Error| e.to_string())?
        .ok_or("Apple Speech could not transcribe. Check the language and try again.")?;
    serde_json::from_str::<Value>(&output)
        .ok()
        .and_then(|value| value["value"].as_str().map(str::to_owned))
        .ok_or_else(|| "Apple Speech returned an invalid transcript.".into())
}

#[cfg(not(target_os = "macos"))]
pub fn apple_transcribe(
    _: &[f32],
    _: &str,
    _: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    Err("Apple Speech is unavailable.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_stereo_and_preserves_duration_across_callbacks() {
        let mut out = Resampler::new(48_000);
        out.feed(&[1.0f32, -1.0, 0.5, 0.5], 2);
        out.feed(&[1.0f32, 1.0], 2);
        assert_eq!(out.samples, [0.5]);
    }

    #[test]
    fn frames_audio_for_the_binary_http_contract() {
        let bytes = payload(&[0.5], &json!({"speechLanguage":"en"})).unwrap();
        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(&bytes[4..4 + length], br#"{"speechLanguage":"en"}"#);
        assert_eq!(&bytes[4 + length..], &0.5f32.to_le_bytes());
    }
}
