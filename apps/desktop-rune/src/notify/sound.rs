//! A notification sound. Rune plays clips through the system's player on macOS and Windows;
//! Linux has none, so there the clip decodes here once and streams to Rune's PCM output.

#[cfg(target_os = "linux")]
use std::time::Duration;

pub struct Sound {
    #[cfg(not(target_os = "linux"))]
    player: rune::Player,
    #[cfg(target_os = "linux")]
    pcm: Option<Pcm>,
    #[cfg(target_os = "linux")]
    out: Option<rune::AudioOutput>,
}

#[cfg(not(target_os = "linux"))]
impl Sound {
    pub fn new(name: &str, bytes: &'static [u8]) -> Self {
        let dir = std::env::temp_dir().join("s5code-rune-sounds");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(name);
        if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
            let _ = std::fs::write(&path, bytes);
        }
        Self { player: rune::Player::audio(path) }
    }

    /// Plays it, unless it is still playing.
    pub fn play(&mut self) {
        if !self.player.is_playing() {
            self.player.play();
        }
    }

    /// Its length in seconds, once the player has read it.
    #[cfg(test)]
    pub fn duration(&self) -> Option<f64> {
        (self.player.state() == rune::PlayerState::Ready).then(|| self.player.duration()).flatten()
    }
}

#[cfg(target_os = "linux")]
struct Pcm {
    rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

#[cfg(target_os = "linux")]
impl Sound {
    pub fn new(_: &str, bytes: &'static [u8]) -> Self {
        Self { pcm: decode(bytes), out: None }
    }

    /// Plays it, unless it is still playing. Without a sound device it stays silent.
    pub fn play(&mut self) {
        if self.out.as_ref().is_some_and(rune::AudioOutput::is_playing) {
            return;
        }
        let Some(pcm) = &self.pcm else { return };
        let frames = pcm.samples.len() / usize::from(pcm.channels);
        let length = Duration::from_secs_f64(frames as f64 / f64::from(pcm.rate)) + Duration::from_millis(100);
        let spec = rune::AudioOutputSpec::new(rune::SampleFormat::I16, pcm.rate, pcm.channels)
            .buffer_duration(length)
            .app_name("S5 Code")
            .stream_name("Notification");
        let Ok(out) = rune::AudioOutput::open(spec) else { return };
        let _ = out.push_i16(&pcm.samples);
        out.play();
        out.finish();
        self.out = Some(out);
    }

    #[cfg(test)]
    pub fn duration(&self) -> Option<f64> {
        self.pcm.as_ref().map(|p| p.samples.len() as f64 / f64::from(p.channels) / f64::from(p.rate))
    }
}

/// The clip as interleaved 16-bit PCM.
#[cfg(target_os = "linux")]
fn decode(bytes: &'static [u8]) -> Option<Pcm> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe().format(&hint, source, &FormatOptions::default(), &MetadataOptions::default()).ok()?.format;
    let track = format.default_track()?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).ok()?;
    let mut pcm: Option<Pcm> = None;
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else { continue };
        let spec = *decoded.spec();
        let mut buffer = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
        buffer.copy_interleaved_ref(decoded);
        pcm.get_or_insert_with(|| Pcm { rate: spec.rate, channels: spec.channels.count() as u16, samples: Vec::new() })
            .samples
            .extend_from_slice(buffer.samples());
    }
    pcm.filter(|p| p.channels > 0 && p.rate > 0 && !p.samples.is_empty())
}
