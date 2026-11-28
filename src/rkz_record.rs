//! rkz: the sound of a session recording on the administrator's computer.
//!
//! The owner (29.11): the screen is recorded at 3 Mbit/s with the system sound and the microphone
//! of both sides, each switched on or off in the settings ("Запись"). The picture of the recording
//! is the stream itself: while recording, the computer on the other side is asked for VP9 at about
//! 3 Mbit/s and the frames go into a WebM file unchanged (libs/scrap record.rs). The sound is mixed
//! here into one 48 kHz stereo track and encoded as Opus: the sound of the other computer (its
//! system sound and microphone, mixed over there) as it is decoded for playback, and, captured on
//! this computer, its microphone and its system sound.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hbb_common::{config::LocalConfig, log};
use magnum_opus::{Application, Bitrate, Channels, Encoder};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Settings of the "Запись" page: which sounds go into a recording. Names starting with
/// "enable-" are on until switched off, "allow-" off until switched on.
pub const OPT_REMOTE_SYS: &str = "enable-rkz-rec-remote-sys";
pub const OPT_REMOTE_MIC: &str = "enable-rkz-rec-remote-mic";
pub const OPT_LOCAL_MIC: &str = "enable-rkz-rec-local-mic";
pub const OPT_LOCAL_SYS: &str = "allow-rkz-rec-local-sys";

pub fn wants(option: &str) -> bool {
    hbb_common::config::option2bool(option, &LocalConfig::get_option(option))
}

const RATE: u32 = 48000;
/// One Opus packet: 20 ms of 48 kHz stereo.
const FRAME_SAMPLES: usize = 960 * 2;
/// A source keeps at most half a second: what it gives beyond that is dropped.
const MAX_SAMPLES: usize = RATE as usize;
/// A source is mixed in once it holds 40 ms, so that its uneven delivery does not cut the sound.
const PRIME_SAMPLES: usize = FRAME_SAMPLES * 2;

/// Samples of one source, converted to 48 kHz stereo.
struct Ring {
    buf: VecDeque<f32>,
    primed: bool,
    conv: Converter,
}

impl Ring {
    fn new() -> Self {
        Self {
            buf: VecDeque::new(),
            primed: false,
            conv: Converter::default(),
        }
    }

    fn push(&mut self, input: &[f32], rate: u32, channels: u16) {
        self.conv.push(input, rate, channels, &mut self.buf);
        while self.buf.len() > MAX_SAMPLES {
            self.buf.pop_front();
        }
    }

    /// Adds this source's next 20 ms into `mix`; nothing while it has too little.
    fn mix_into(&mut self, mix: &mut [f32]) {
        if !self.primed {
            if self.buf.len() < PRIME_SAMPLES {
                return;
            }
            self.primed = true;
        }
        for s in mix.iter_mut() {
            match self.buf.pop_front() {
                Some(v) => *s += v,
                None => {
                    self.primed = false;
                    break;
                }
            }
        }
    }
}

/// Converts interleaved samples of any rate and channel count to 48 kHz stereo, by linear
/// interpolation across calls: good enough for speech and system sounds in a recording.
#[derive(Default)]
struct Converter {
    rate: u32,
    channels: u16,
    /// Position of the next output frame in input frames, from the start of the next chunk.
    pos: f64,
    prev: [f32; 2],
}

impl Converter {
    fn push(&mut self, input: &[f32], rate: u32, channels: u16, out: &mut VecDeque<f32>) {
        let ch = channels.max(1) as usize;
        if rate != self.rate || channels != self.channels {
            *self = Self {
                rate,
                channels,
                ..Default::default()
            };
        }
        let frames = input.len() / ch;
        if frames == 0 || rate == 0 {
            return;
        }
        let at = |i: usize| -> [f32; 2] {
            let b = i * ch;
            if ch == 1 {
                [input[b], input[b]]
            } else {
                [input[b], input[b + 1]]
            }
        };
        if rate == RATE {
            for i in 0..frames {
                out.extend(at(i));
            }
            self.prev = at(frames - 1);
            return;
        }
        let step = rate as f64 / RATE as f64;
        let mut t = self.pos;
        while t <= (frames - 1) as f64 {
            let i0 = t.floor();
            let f = (t - i0) as f32;
            let a = if i0 < 0.0 { self.prev } else { at(i0 as usize) };
            let j = i0 + 1.0;
            let b = if j < 0.0 {
                self.prev
            } else if j as usize >= frames {
                a
            } else {
                at(j as usize)
            };
            out.push_back(a[0] + (b[0] - a[0]) * f);
            out.push_back(a[1] + (b[1] - a[1]) * f);
            t += step;
        }
        self.pos = t - frames as f64;
        self.prev = at(frames - 1);
    }
}

/// One running recording of a session.
pub struct Rec {
    start: Instant,
    stop: AtomicBool,
    /// Whether the administrator listens to the other computer (the session menu); when not,
    /// its sound still goes into the recording but is not played.
    listen: AtomicBool,
    take_remote: bool,
    remote: Mutex<Ring>,
    /// Opus packets with their time in milliseconds since the recording started.
    out: Mutex<VecDeque<(u64, Vec<u8>)>>,
}

impl Rec {
    pub fn push_remote(&self, pcm: &[f32], rate: u32, channels: u16) {
        if self.take_remote {
            self.remote.lock().unwrap().push(pcm, rate, channels);
        }
    }

    pub fn listening(&self) -> bool {
        self.listen.load(Ordering::Relaxed)
    }
}

impl scrap::record::RecordAudio for Rec {
    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn take(&self) -> Vec<(u64, Vec<u8>)> {
        self.out.lock().unwrap().drain(..).collect()
    }
}

lazy_static::lazy_static! {
    static ref RECS: Mutex<HashMap<String, Arc<Rec>>> = Default::default();
}

/// Starts the sound of a recording of the session with computer `id`.
pub fn start(id: &str, listen: bool) -> Arc<Rec> {
    let rec = Arc::new(Rec {
        start: Instant::now(),
        stop: AtomicBool::new(false),
        listen: AtomicBool::new(listen),
        take_remote: wants(OPT_REMOTE_SYS) || wants(OPT_REMOTE_MIC),
        remote: Mutex::new(Ring::new()),
        out: Default::default(),
    });
    if let Some(old) = RECS.lock().unwrap().insert(id.to_owned(), rec.clone()) {
        old.stop.store(true, Ordering::Relaxed);
    }
    let r = rec.clone();
    std::thread::spawn(move || mixer(r, wants(OPT_LOCAL_MIC), wants(OPT_LOCAL_SYS)));
    log::info!("rkz: recording sound of {} started", id);
    rec
}

pub fn stop(id: &str) {
    if let Some(rec) = RECS.lock().unwrap().remove(id) {
        rec.stop.store(true, Ordering::Relaxed);
        log::info!("rkz: recording sound of {} stopped", id);
    }
}

/// The sound for the video recorder of the session with computer `id`, when it is recorded.
pub fn audio_for(id: &str) -> Option<scrap::record::RecordAudioRef> {
    RECS.lock()
        .unwrap()
        .get(id)
        .map(|r| scrap::record::RecordAudioRef(r.clone() as Arc<dyn scrap::record::RecordAudio>))
}

pub fn set_listen(id: &str, on: bool) {
    if let Some(rec) = RECS.lock().unwrap().get(id) {
        rec.listen.store(on, Ordering::Relaxed);
    }
}

/// Mixes the sources every 20 ms of real time and encodes the mix. The local devices are opened
/// on this thread and closed when the recording stops.
fn mixer(rec: Arc<Rec>, local_mic: bool, local_sys: bool) {
    let mut encoder = match Encoder::new(RATE, Channels::Stereo, Application::Audio) {
        Ok(e) => e,
        Err(e) => {
            log::error!("rkz: no Opus encoder for the recording: {:?}", e);
            return;
        }
    };
    encoder.set_bitrate(Bitrate::Bits(96_000)).ok();
    let mut locals: Vec<Arc<Mutex<Ring>>> = Vec::new();
    let mut streams: Vec<cpal::Stream> = Vec::new();
    let host = cpal::default_host();
    if local_mic {
        match host.default_input_device() {
            Some(d) => open_local(d, false, &mut locals, &mut streams),
            None => log::warn!("rkz: recording without this computer's microphone: there is none"),
        }
    }
    if local_sys {
        match host.default_output_device() {
            Some(d) => open_local(d, true, &mut locals, &mut streams),
            None => log::warn!("rkz: recording without this computer's sound: no output device"),
        }
    }
    let mut mix = vec![0f32; FRAME_SAMPLES];
    let mut n: u64 = 0;
    while !rec.stop.load(Ordering::Relaxed) {
        let due = rec.start.elapsed().as_millis() as u64 / 20;
        while n < due {
            mix.iter_mut().for_each(|s| *s = 0.);
            rec.remote.lock().unwrap().mix_into(&mut mix);
            for ring in &locals {
                ring.lock().unwrap().mix_into(&mut mix);
            }
            mix.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
            match encoder.encode_vec_float(&mix, 4000) {
                Ok(packet) => rec.out.lock().unwrap().push_back((n * 20, packet)),
                Err(e) => log::warn!("rkz: recording sound packet not encoded: {:?}", e),
            }
            n += 1;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(streams);
}

/// Opens a device of this computer for the recording: the microphone, or the system sound
/// (the output device captured as loopback, as the service does for sessions).
fn open_local(
    device: cpal::Device,
    loopback: bool,
    locals: &mut Vec<Arc<Mutex<Ring>>>,
    streams: &mut Vec<cpal::Stream>,
) {
    use cpal::SampleFormat::*;
    let config = if loopback {
        device.default_output_config()
    } else {
        device.default_input_config()
    };
    let config = match config {
        Ok(c) => c,
        Err(e) => {
            log::warn!("rkz: recording device has no format: {}", e);
            return;
        }
    };
    let ring = Arc::new(Mutex::new(Ring::new()));
    let stream = match config.sample_format() {
        F32 => build::<f32>(&device, &config, ring.clone()),
        I16 => build::<i16>(&device, &config, ring.clone()),
        I32 => build::<i32>(&device, &config, ring.clone()),
        U16 => build::<u16>(&device, &config, ring.clone()),
        f => {
            log::warn!("rkz: recording device format {:?} is not supported", f);
            return;
        }
    };
    match stream {
        Ok(s) => {
            if let Err(e) = s.play() {
                log::warn!("rkz: recording device did not start: {}", e);
                return;
            }
            log::info!(
                "rkz: recording takes {} of this computer: {}",
                if loopback { "the sound" } else { "the microphone" },
                device.name().unwrap_or_default()
            );
            locals.push(ring);
            streams.push(s);
        }
        Err(e) => log::warn!("rkz: recording device did not open: {}", e),
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    ring: Arc<Mutex<Ring>>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let rate = config.sample_rate().0;
    let channels = config.channels();
    let mut tmp: Vec<f32> = Vec::new();
    device.build_input_stream(
        &config.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            tmp.clear();
            tmp.extend(
                data.iter()
                    .map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s)),
            );
            ring.lock().unwrap().push(&tmp, rate, channels);
        },
        |e| log::warn!("rkz: recording device error: {}", e),
        None,
    )
}
