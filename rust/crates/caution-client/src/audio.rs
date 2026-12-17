//! WAV decoding, linear resampling, native-format cpal mixer, and async sound `Store`
//! matching `terminal/audio/{wav.go,audio.go}`.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
};
pub const RATE: u32 = 48000;
pub const CHANNELS: usize = 2;
pub const FADE_SAMPLES: usize = RATE as usize / 100 * CHANNELS;
pub struct Clip {
    pub rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
}
pub fn decode(data: &[u8]) -> Result<Clip, &'static str> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a WAV file");
    }
    let u16le = |b: &[u8]| u16::from_le_bytes(b[..2].try_into().unwrap());
    let u32le = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap());
    let (mut format, mut channels, mut rate, mut bits) = (0, 0, 0, 0);
    let mut pcm = None;
    let mut pos = 12;
    while pos + 8 <= data.len() {
        let size = u32le(&data[pos + 4..]) as usize;
        let body = pos + 8;
        let end = body.saturating_add(size).min(data.len());
        let chunk = &data[body..end];
        match &data[pos..pos + 4] {
            b"fmt " => {
                if chunk.len() < 16 {
                    return Err("short fmt chunk");
                }
                format = u16le(chunk);
                channels = u16le(&chunk[2..]) as usize;
                rate = u32le(&chunk[4..]);
                bits = u16le(&chunk[14..]);
                if format == 0xfffe {
                    if chunk.len() < 26 {
                        return Err("short extensible fmt chunk");
                    }
                    format = u16le(&chunk[24..]);
                }
            }
            b"data" => pcm = Some(chunk),
            _ => {}
        }
        pos = end + size % 2;
    }
    let pcm = pcm.ok_or("missing data chunk")?;
    if channels == 0 || rate == 0 || bits == 0 {
        return Err("bad format");
    }
    let bytes = bits as usize / 8;
    if bytes == 0 {
        return Err("bad bits");
    }
    let n = pcm.len() / (channels * bytes) * channels;
    let mut samples = Vec::with_capacity(n);
    for b in pcm[..n * bytes].chunks_exact(bytes) {
        samples.push(match (format, bits) {
            (1, 8) => (b[0] as f32 - 128.) / 128.,
            (1, 16) => i16::from_le_bytes(b.try_into().unwrap()) as f32 / 32768.,
            (1, 24) => {
                let v = ((b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16)) << 8 >> 8;
                v as f32 / 8388608.
            }
            (1, 32) => i32::from_le_bytes(b.try_into().unwrap()) as f32 / 2147483648.,
            (3, 32) => f32::from_le_bytes(b.try_into().unwrap()),
            (3, 64) => f64::from_le_bytes(b.try_into().unwrap()) as f32,
            _ => return Err("unsupported WAV encoding"),
        });
    }
    Ok(Clip {
        rate,
        channels,
        samples,
    })
}
impl Clip {
    pub fn convert(&self, rate: u32, channels: usize) -> Vec<f32> {
        if rate == 0 || channels == 0 || self.channels == 0 {
            return vec![];
        }
        let frames = self.samples.len() / self.channels;
        if frames == 0 {
            return vec![];
        }
        let n = (frames as f64 * rate as f64 / self.rate as f64).round() as usize;
        let mut out = Vec::with_capacity(n * channels);
        for i in 0..n {
            let pos = i as f64 * self.rate as f64 / rate as f64;
            let a = (pos as usize).min(frames - 1);
            let b = (a + 1).min(frames - 1);
            let t = (pos - a as f64) as f32;
            for ch in 0..channels {
                let ch = ch.min(self.channels - 1);
                let x = self.samples[a * self.channels + ch];
                out.push(x + (self.samples[b * self.channels + ch] - x) * t);
            }
        }
        out
    }
}
struct Voice {
    samples: Arc<[f32]>,
    pos: usize,
    looping: bool,
    fade: Option<usize>,
}
/// Own this sink for playback. Samples supplied to `play` are canonical stereo 48kHz;
/// conversion to the device's native layout/rate happens before the realtime callback.
pub struct Sink {
    _stream: cpal::Stream,
    voices: Arc<Mutex<Vec<(String, Voice)>>>,
    rate: u32,
    channels: usize,
    fade_samples: usize,
}
fn mix<T: cpal::SizedSample + cpal::FromSample<f32>>(
    out: &mut [T],
    voices: &mut Vec<(String, Voice)>,
    fade_samples: usize,
) {
    for sample in out.iter_mut() {
        let mut sum = 0.;
        for (_, v) in voices.iter_mut() {
            if v.fade == Some(0) {
                continue;
            }
            if v.pos >= v.samples.len() {
                if v.looping && !v.samples.is_empty() {
                    v.pos = 0;
                } else {
                    continue;
                }
            }
            let gain = v.fade.map_or(1., |n| n as f32 / fade_samples as f32);
            sum += v.samples[v.pos] * gain;
            v.pos += 1;
            if let Some(n) = v.fade.as_mut() {
                *n -= 1;
            }
        }
        *sample = T::from_sample(sum.clamp(-1., 1.));
    }
    voices.retain(|(_, v)| v.fade != Some(0) && (v.looping || v.pos < v.samples.len()));
}
fn output<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    voices: Arc<Mutex<Vec<(String, Voice)>>>,
    fade: usize,
) -> Result<cpal::Stream, crate::Error> {
    Ok(device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            // Audio must never block the device callback behind a caller preparing voices.
            if let Ok(mut voices) = voices.try_lock() {
                mix(out, &mut voices, fade);
            } else {
                out.fill(T::EQUILIBRIUM);
            }
        },
        |e| eprintln!("caution: audio output: {e}"),
        None,
    )?)
}
impl Sink {
    pub fn open() -> Result<Self, crate::Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no audio output device")?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let rate = config.sample_rate;
        let channels = config.channels as usize;
        let fade_samples = rate as usize / 100 * channels;
        let voices: Arc<Mutex<Vec<(String, Voice)>>> = Arc::default();
        macro_rules! stream {
            ($t:ty) => {
                output::<$t>(&device, config, voices.clone(), fade_samples)?
            };
        }
        let stream = match format {
            cpal::SampleFormat::I8 => stream!(i8),
            cpal::SampleFormat::I16 => stream!(i16),
            cpal::SampleFormat::I24 => stream!(cpal::I24),
            cpal::SampleFormat::I32 => stream!(i32),
            cpal::SampleFormat::I64 => stream!(i64),
            cpal::SampleFormat::U8 => stream!(u8),
            cpal::SampleFormat::U16 => stream!(u16),
            cpal::SampleFormat::U24 => stream!(cpal::U24),
            cpal::SampleFormat::U32 => stream!(u32),
            cpal::SampleFormat::U64 => stream!(u64),
            cpal::SampleFormat::F32 => stream!(f32),
            cpal::SampleFormat::F64 => stream!(f64),
            _ => return Err("unsupported non-PCM audio output".into()),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            voices,
            rate,
            channels,
            fade_samples,
        })
    }
    pub fn play(&self, src: String, samples: Arc<[f32]>, looping: bool) {
        if samples.is_empty() {
            return;
        }
        let samples = if self.rate == RATE && self.channels == CHANNELS {
            samples
        } else {
            Clip {
                rate: RATE,
                channels: CHANNELS,
                samples: samples.to_vec(),
            }
            .convert(self.rate, self.channels)
            .into()
        };
        let mut voices = self.voices.lock().unwrap();
        if looping
            && voices
                .iter()
                .any(|(s, v)| s == &src && v.looping && v.fade.is_none())
        {
            return;
        }
        voices.push((
            src,
            Voice {
                samples,
                pos: 0,
                looping,
                fade: None,
            },
        ));
    }
    pub fn stop(&self, src: Option<&str>) {
        for (s, v) in self.voices.lock().unwrap().iter_mut() {
            if src.is_none_or(|src| src == s) && v.fade.is_none() {
                v.fade = Some(self.fade_samples);
            }
        }
    }
}

/// Abstract audio output sink (implemented by [`Sink`] and headless test fakes).
pub trait AudioSink: Send + Sync + 'static {
    fn play(&self, src: String, samples: Arc<[f32]>, looping: bool);
    fn stop(&self, src: Option<&str>);
}

impl AudioSink for Sink {
    fn play(&self, src: String, samples: Arc<[f32]>, looping: bool) {
        Sink::play(self, src, samples, looping);
    }

    fn stop(&self, src: Option<&str>) {
        Sink::stop(self, src);
    }
}

pub type FetchFn = Arc<dyn Fn(&str) -> Result<Vec<u8>, crate::Error> + Send + Sync>;
pub type OpenSinkFn = Arc<dyn Fn() -> Result<Arc<dyn AudioSink>, crate::Error> + Send + Sync>;

struct ClipEntry {
    samples: Option<Arc<[f32]>>,
    failed: bool,
    loading: bool,
    pending_once: bool,
    pending_loop: bool,
}

struct PendingPlay {
    src: String,
    samples: Arc<[f32]>,
    looping: bool,
    stopped: bool,
}

#[derive(Default)]
struct StoreInner {
    opened: bool,
    deaf: bool,
    sink: Option<Arc<dyn AudioSink>>,
    pending: Vec<PendingPlay>,
    clips: HashMap<String, ClipEntry>,
}

/// Async fetch/decode/cache audio store with lazy sink opening (port of `terminal/audio/audio.go`).
#[derive(Clone)]
pub struct Store {
    fetch: Option<FetchFn>,
    open_sink: OpenSinkFn,
    inner: Arc<Mutex<StoreInner>>,
}

impl Store {
    pub fn new(fetch: Option<FetchFn>) -> Self {
        Self::with_sink_opener(
            fetch,
            Arc::new(|| Ok(Arc::new(Sink::open()?) as Arc<dyn AudioSink>)),
        )
    }

    pub fn with_sink_opener(fetch: Option<FetchFn>, open_sink: OpenSinkFn) -> Self {
        Self {
            fetch,
            open_sink,
            inner: Arc::default(),
        }
    }

    pub fn preload(&self, src: &str) {
        self.load(src, false, false);
    }

    pub fn play(&self, src: &str) {
        self.load(src, true, false);
    }

    pub fn loop_sound(&self, src: &str) {
        self.load(src, true, true);
    }

    pub fn stop(&self, src: &str) {
        let sink = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(e) = inner.clips.get_mut(src) {
                e.pending_once = false;
                e.pending_loop = false;
            }
            for p in &mut inner.pending {
                if p.src == src {
                    p.stopped = true;
                }
            }
            inner.sink.clone()
        };
        if let Some(sink) = sink {
            sink.stop(Some(src));
        }
    }

    pub fn stop_all(&self) {
        let sink = {
            let mut inner = self.inner.lock().unwrap();
            for e in inner.clips.values_mut() {
                e.pending_once = false;
                e.pending_loop = false;
            }
            for p in &mut inner.pending {
                p.stopped = true;
            }
            inner.sink.clone()
        };
        if let Some(sink) = sink {
            sink.stop(None);
        }
    }

    fn load(&self, src: &str, play: bool, looping: bool) {
        let (fresh, ready) = {
            let mut inner = self.inner.lock().unwrap();
            let fresh = !inner.clips.contains_key(src);
            let entry = inner.clips.entry(src.to_string()).or_insert(ClipEntry {
                samples: None,
                failed: false,
                loading: true,
                pending_once: false,
                pending_loop: false,
            });
            if entry.loading {
                if play && looping {
                    entry.pending_loop = true;
                } else if play {
                    entry.pending_once = true;
                }
                (fresh, None)
            } else if play && !entry.failed {
                (false, entry.samples.clone())
            } else {
                (false, None)
            }
        };
        if fresh {
            let store = self.clone();
            let src = src.to_string();
            thread::spawn(move || store.fetch_and_decode(&src));
        } else if let Some(samples) = ready {
            self.start(src.to_string(), samples, looping);
        }
    }

    fn fetch_bytes(&self, src: &str) -> Result<Vec<u8>, crate::Error> {
        if src.starts_with("data:") {
            return caution_wire::data_uri(src).map_err(Into::into);
        }
        let Some(fetch) = &self.fetch else {
            return Err("no fetcher configured".into());
        };
        fetch(src)
    }

    fn fetch_and_decode(&self, src: &str) {
        let decoded = self.fetch_bytes(src).and_then(|raw| {
            let clip = decode(&raw).map_err(|e| -> crate::Error { e.into() })?;
            Ok(Arc::<[f32]>::from(clip.convert(RATE, CHANNELS)))
        });
        let (once, looping, samples) = {
            let mut inner = self.inner.lock().unwrap();
            let Some(entry) = inner.clips.get_mut(src) else {
                return;
            };
            entry.loading = false;
            match decoded {
                Ok(samples) => {
                    entry.samples = Some(samples.clone());
                    entry.failed = false;
                    let once = std::mem::take(&mut entry.pending_once);
                    let looping = std::mem::take(&mut entry.pending_loop);
                    (once, looping, Some(samples))
                }
                Err(_) => {
                    entry.failed = true;
                    entry.pending_once = false;
                    entry.pending_loop = false;
                    (false, false, None)
                }
            }
        };
        if let Some(samples) = samples {
            if once {
                self.start(src.to_string(), samples.clone(), false);
            }
            if looping {
                self.start(src.to_string(), samples, true);
            }
        }
    }

    fn start(&self, src: String, samples: Arc<[f32]>, looping: bool) {
        if samples.is_empty() {
            return;
        }
        let should_open = {
            let mut inner = self.inner.lock().unwrap();
            if inner.deaf {
                return;
            }
            if let Some(sink) = inner.sink.clone() {
                drop(inner);
                sink.play(src, samples, looping);
                return;
            }
            inner.pending.push(PendingPlay {
                src,
                samples,
                looping,
                stopped: false,
            });
            if inner.opened {
                false
            } else {
                inner.opened = true;
                true
            }
        };
        if should_open {
            let store = self.clone();
            thread::spawn(move || match (store.open_sink)() {
                Ok(sink) => {
                    let queued = {
                        let mut inner = store.inner.lock().unwrap();
                        inner.sink = Some(sink.clone());
                        std::mem::take(&mut inner.pending)
                    };
                    for p in queued {
                        if !p.stopped {
                            sink.play(p.src, p.samples, p.looping);
                        }
                    }
                }
                Err(_) => {
                    let mut inner = store.inner.lock().unwrap();
                    inner.deaf = true;
                    inner.pending.clear();
                }
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resample() {
        let c = Clip {
            rate: 2,
            channels: 1,
            samples: vec![0., 1.],
        };
        assert_eq!(c.convert(4, 2), vec![0., 0., 0.5, 0.5, 1., 1., 1., 1.]);
    }
    #[test]
    fn invalid_wav() {
        assert!(decode(b"not wav").is_err());
    }
}

#[cfg(test)]
mod wav_parity {
    use super::*;
    fn wav(format: u16, bits: u16, pcm: &[u8]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
        b.extend_from_slice(b"fmt \x10\0\0\0");
        b.extend_from_slice(&format.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&(bits / 8).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        b.extend_from_slice(pcm);
        b
    }
    #[test]
    fn pcm_formats() {
        for (bits, data) in [
            (8, vec![0, 128, 255]),
            (
                16,
                [-32768i16, 0, 32767]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect(),
            ),
            (24, vec![0, 0, 128, 0, 0, 0, 255, 255, 127]),
            (
                32,
                [-2147483648i32, 0, 2147483647]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect(),
            ),
        ] {
            let c = decode(&wav(1, bits, &data)).unwrap();
            assert_eq!(c.samples[0], -1.);
            assert_eq!(c.samples[1], 0.);
            assert!(c.samples[2] > 0.99);
        }
    }
    #[test]
    fn floats() {
        for (bits, data) in [
            (
                32,
                [-0.5f32, 0., 0.5]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
            (
                64,
                [-0.5f64, 0., 0.5]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect(),
            ),
        ] {
            assert_eq!(
                decode(&wav(3, bits, &data)).unwrap().samples,
                vec![-0.5, 0., 0.5]
            );
        }
    }
    #[test]
    fn truncated_and_unsupported() {
        for n in 0..44 {
            assert!(decode(&wav(1, 16, &[0, 0])[..n]).is_err());
        }
        assert!(decode(&wav(2, 16, &[0, 0])).is_err());
    }
}

#[cfg(test)]
mod mixer_tests {
    use super::*;
    #[test]
    fn native_integer_silence_and_mix() {
        let mut voices = vec![];
        let mut out = [0u16; 4];
        mix(&mut out, &mut voices, 4);
        assert_eq!(out, [32768; 4]);
        let voice = Voice {
            samples: vec![-1., 0., 0.5, 1.].into(),
            pos: 0,
            looping: false,
            fade: None,
        };
        voices.push(("test".into(), voice));
        let mut out = [0i16; 4];
        mix(&mut out, &mut voices, 4);
        assert_eq!(out, [-32768, 0, 16384, 32767]);
        assert!(voices.is_empty());
    }
    #[test]
    fn loop_stop_fades() {
        let mut voices = vec![(
            "loop".into(),
            Voice {
                samples: vec![1., 1.].into(),
                pos: 0,
                looping: true,
                fade: Some(4),
            },
        )];
        let mut out = [0f32; 8];
        mix(&mut out, &mut voices, 4);
        assert_eq!(out, [1., 0.75, 0.5, 0.25, 0., 0., 0., 0.]);
        assert!(voices.is_empty());
    }

    struct FakeSink {
        events: Mutex<Vec<(String, bool)>>,
        stops: Mutex<Vec<Option<String>>>,
        cond: std::sync::Condvar,
    }
    impl FakeSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::default(),
                stops: Mutex::default(),
                cond: std::sync::Condvar::new(),
            })
        }
        fn wait_plays(&self, want: usize) -> Vec<(String, bool)> {
            let mut guard = self.events.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while guard.len() < want {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                guard = self.cond.wait_timeout(guard, rem).unwrap().0;
            }
            guard.clone()
        }
    }
    impl AudioSink for FakeSink {
        fn play(&self, src: String, _samples: Arc<[f32]>, looping: bool) {
            self.events.lock().unwrap().push((src, looping));
            self.cond.notify_all();
        }
        fn stop(&self, src: Option<&str>) {
            self.stops.lock().unwrap().push(src.map(str::to_string));
        }
    }

    fn tiny_wav() -> Vec<u8> {
        let pcm: Vec<u8> = [0i16, 16384].iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
        b.extend_from_slice(b"fmt \x10\0\0\0");
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        b.extend_from_slice(&pcm);
        b
    }

    #[test]
    fn store_preload_play_and_stop() {
        let sink = FakeSink::new();
        let sink_c = sink.clone();
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetches_c = fetches.clone();
        let wav_bytes = tiny_wav();
        let store = Store::with_sink_opener(
            Some(Arc::new(move |_| {
                fetches_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(wav_bytes.clone())
            })),
            Arc::new(move || Ok(sink_c.clone() as Arc<dyn AudioSink>)),
        );
        store.play("/ding.wav");
        let plays = sink.wait_plays(1);
        assert_eq!(plays, vec![("/ding.wav".into(), false)]);
        // Second play uses cache (no refetch).
        store.loop_sound("/ding.wav");
        let plays = sink.wait_plays(2);
        assert_eq!(plays.len(), 2);
        assert_eq!(plays[1], ("/ding.wav".into(), true));
        assert_eq!(fetches.load(std::sync::atomic::Ordering::SeqCst), 1);
        store.stop("/ding.wav");
        store.stop_all();
        assert_eq!(
            *sink.stops.lock().unwrap(),
            vec![Some("/ding.wav".into()), None]
        );
    }

    #[test]
    fn store_deaf_fallback() {
        let wav_bytes = tiny_wav();
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opens_c = opens.clone();
        let store = Store::with_sink_opener(
            Some(Arc::new(move |_| Ok(wav_bytes.clone()))),
            Arc::new(move || {
                opens_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err("no audio device".into())
            }),
        );
        store.play("/a.wav");
        std::thread::sleep(std::time::Duration::from_millis(50));
        store.play("/a.wav");
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
