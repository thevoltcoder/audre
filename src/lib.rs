use anyhow::{Context, bail};
use audioadapter_buffers::direct::InterleavedSlice;
use rand::seq::SliceRandom;
use rayon::prelude::*;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use rustfft::{FftPlanner, num_complex::Complex};
use std::{f32::consts::PI, io::Cursor, sync::Arc};
use symphonia::core::{
    codecs::{CodecParameters, audio::AudioDecoderOptions},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
};

#[cfg(target_arch = "wasm32")]
pub use wasm_bindgen_rayon::init_thread_pool;

#[cfg(target_arch = "wasm32")]
mod wasm_api {
    use super::*;
    use wasm_bindgen::prelude::*;
    use web_sys::js_sys;

    #[wasm_bindgen]
    pub fn version() -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    #[wasm_bindgen]
    pub struct AudreOutput {
        samples: Vec<i16>,
        rate: u32,
        channels: u16,
        start: f32,
        end: f32,
        iterations: u64,
        order: Vec<u32>,
        swaps: Vec<u32>,
        too_short: bool,
    }

    #[wasm_bindgen]
    impl AudreOutput {
        #[wasm_bindgen(getter)]
        pub fn samples(&self) -> Vec<i16> {
            self.samples.clone()
        }

        #[wasm_bindgen(getter)]
        pub fn rate(&self) -> u32 {
            self.rate
        }

        #[wasm_bindgen(getter)]
        pub fn channels(&self) -> u16 {
            self.channels
        }

        #[wasm_bindgen(getter)]
        pub fn start(&self) -> f32 {
            self.start
        }

        #[wasm_bindgen(getter)]
        pub fn end(&self) -> f32 {
            self.end
        }

        #[wasm_bindgen(getter)]
        pub fn iterations(&self) -> f64 {
            self.iterations as f64
        }

        #[wasm_bindgen(getter)]
        pub fn order(&self) -> Vec<u32> {
            self.order.clone()
        }

        #[wasm_bindgen(getter)]
        pub fn swaps(&self) -> Vec<u32> {
            self.swaps.clone()
        }

        #[wasm_bindgen(getter)]
        pub fn swap_count(&self) -> usize {
            self.swaps.len() / 2
        }

        #[wasm_bindgen(getter)]
        pub fn too_short(&self) -> bool {
            self.too_short
        }
    }

    #[wasm_bindgen]
    pub async fn audre(
        file: Vec<u8>,
        target: Vec<u8>,
        file_ext: Option<String>,
        target_ext: Option<String>,
        chunk: u32,
        max_iterations: u64,
        percent: f32,
        use_gpu: bool,
        progress: Option<js_sys::Function>,
    ) -> Result<AudreOutput, JsError> {
        console_error_panic_hook::set_once();

        let (r1, r2) = rayon::join(
            || AudioData::from_bytes(file, file_ext.as_deref()),
            || decode_target_spectra(target, target_ext.as_deref(), 0, chunk),
        );

        let d1 = r1.map_err(|e| JsError::new(&format!("{e:#}")))?;
        let target_data = r2.map_err(|e| JsError::new(&format!("{e:#}")))?;

        if target_data.rate == 0 {
            return Err(JsError::new("invalid target sample rate"));
        }

        let env = d1.envelope(chunk);

        let mut cb = |p: Progress| {
            if let Some(f) = &progress {
                let gains = match &p.order {
                    Some(o) => {
                        let g: Vec<u8> = o
                            .iter()
                            .map(|&i| env.get(i).copied().unwrap_or(0))
                            .collect();
                        js_sys::Uint8Array::from(&g[..]).into()
                    }
                    None => JsValue::UNDEFINED,
                };

                let order_js = match &p.order {
                    Some(o) => {
                        let v: Vec<u32> = o.iter().map(|&i| i as u32).collect();
                        js_sys::Uint32Array::from(&v[..]).into()
                    }
                    None => JsValue::UNDEFINED,
                };

                let _ = f.call5(
                    &JsValue::NULL,
                    &JsValue::from_f64(p.iterations as f64),
                    &JsValue::from_f64(p.accuracy as f64),
                    &JsValue::from_f64(p.swap_ct as f64),
                    &gains,
                    &order_js,
                );
            }
        };

        let o = run(
            d1,
            target_data,
            &Options {
                chunk,
                max_iterations,
                percent,
                use_gpu,
            },
            Some(&mut cb),
        )
        .await
        .map_err(|e| JsError::new(&format!("{e:#}")))?;

        let swaps = o
            .swaps
            .into_iter()
            .flat_map(|(a, b)| [a as u32, b as u32])
            .collect();

        let order = o.order.into_iter().map(|x| x as u32).collect();

        Ok(AudreOutput {
            samples: o.samples,
            rate: o.rate,
            channels: o.channels,
            start: o.start,
            end: o.end,
            iterations: o.iterations,
            order,
            swaps,
            too_short: o.too_short,
        })
    }
}

const BANDS: usize = 32;

#[derive(Clone, Debug)]
pub struct Options {
    pub chunk: u32,
    pub max_iterations: u64,
    pub percent: f32,
    pub use_gpu: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            chunk: 20,
            max_iterations: 500_000_000,
            percent: 100.0,
            use_gpu: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Output {
    pub samples: Vec<i16>,
    pub rate: u32,
    pub channels: u16,
    pub start: f32,
    pub end: f32,
    pub iterations: u64,
    pub order: Vec<usize>,
    pub swaps: Vec<(usize, usize)>,
    pub too_short: bool,
}

pub struct TargetSpectra {
    pub spectra: Vec<[f32; BANDS]>,
    pub rate: u32,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub iterations: u64,
    pub accuracy: f32,
    pub swap_ct: usize,
    pub order: Option<Vec<usize>>,
}

mod gpu;

pub async fn run(
    source: AudioData,
    target: TargetSpectra,
    opts: &Options,
    on_progress: Option<&mut dyn FnMut(Progress)>,
) -> anyhow::Result<Output> {
    #[cfg(feature = "gpu")]
    if opts.use_gpu {
        return gpu::run(source, target, opts, on_progress).await;
    }
    run_cpu(source, target, opts, on_progress)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_blocking(
    source: AudioData,
    target: TargetSpectra,
    opts: &Options,
    on_progress: Option<&mut dyn FnMut(Progress)>,
) -> anyhow::Result<Output> {
    pollster::block_on(run(source, target, opts, on_progress))
}

const CPU_INITIAL_ROUNDS: u64 = 8;
const CPU_MAX_ROUNDS: u64 = 512;
const CPU_WORK_PER_BATCH: u64 = 1 << 25;

fn run_cpu(
    mut source: AudioData,
    target: TargetSpectra,
    opts: &Options,
    mut on_progress: Option<&mut dyn FnMut(Progress)>,
) -> anyhow::Result<Output> {
    if source.rate() == 0 || source.channels() == 0 {
        bail!("invalid source audio format");
    }

    let mut s1 = source.spectra(opts.chunk);
    let mut s2 = target.spectra;

    let n = s1.len().min(s2.len());
    let too_short = s1.len() < s2.len();

    if n < 2 {
        bail!("need at least two full chunks in both files");
    }

    s1.truncate(n);
    s2.truncate(n);

    let tile = (source.rate() as usize * opts.chunk as usize / 1000).max(1);
    source.bytes.truncate(n * tile * source.channels * 2);

    center(&mut s1, &mut s2);

    let start = (0..n).map(|i| dot(&s1[i], &s2[i])).sum::<f32>() / n as f32 * 100.0;

    let mut order: Vec<usize> = (0..n).collect();
    let mut cur: Vec<f32> = (0..n).map(|i| dot(&s1[i], &s2[i])).collect();
    let mut positions: Vec<usize> = (0..n).collect();
    let mut rng = rand::rng();
    let mut gain = 0.0f32;
    let mut iterations = 0u64;
    let mut swaps = Vec::new();

    let target_gain = (opts.percent - start).max(0.0) / 100.0 * n as f32;

    let pairs_total = (n / 2) as u64;
    let rounds_cap = (CPU_WORK_PER_BATCH / pairs_total).clamp(1, CPU_MAX_ROUNDS);
    let mut batch_rounds = CPU_INITIAL_ROUNDS.min(rounds_cap);

    'outer: while iterations < opts.max_iterations && gain < target_gain - 1e-6 {
        let batch_start_gain = gain;

        for _ in 0..batch_rounds {
            if iterations >= opts.max_iterations || gain >= target_gain - 1e-6 {
                break;
            }

            positions.shuffle(&mut rng);

            let count = (n / 2).min((opts.max_iterations - iterations) as usize);

            if count == 0 {
                break 'outer;
            }

            let pairs: Vec<(usize, usize)> = positions
                .chunks_exact(2)
                .take(count)
                .map(|p| (p[0], p[1]))
                .collect();

            let results: Vec<_> = pairs
                .par_iter()
                .map(|&(i, j)| {
                    let oi = order[i];
                    let oj = order[j];

                    let ni = dot(&s1[oj], &s2[i]);
                    let nj = dot(&s1[oi], &s2[j]);

                    (i, j, ni + nj - cur[i] - cur[j], oj, oi, ni, nj)
                })
                .collect();

            let round_gain: f32 = results.par_iter().map(|r| r.2.max(0.0)).sum();

            let mut updates = vec![None; n];

            for (i, j, delta, oi, oj, ni, nj) in results {
                if delta > 0.0 {
                    updates[i] = Some((oi, ni));
                    updates[j] = Some((oj, nj));
                    swaps.push((i, j));
                }
            }

            order
                .par_iter_mut()
                .zip(cur.par_iter_mut())
                .enumerate()
                .for_each(|(i, (o, c))| {
                    if let Some((new_order, new_cur)) = updates[i] {
                        *o = new_order;
                        *c = new_cur;
                    }
                });

            iterations += count as u64;
            gain += round_gain;

            if let Some(cb) = on_progress.as_deref_mut() {
                cb(Progress {
                    iterations,
                    accuracy: start + gain / n as f32 * 100.0,
                    swap_ct: swaps.len(),
                    order: None,
                });
            }
        }

        batch_rounds = (batch_rounds * 2).min(rounds_cap);

        if gain - batch_start_gain <= 1e-6 {
            break;
        }
    }

    Ok(Output {
        samples: source.render(&order, opts.chunk),
        rate: source.rate(),
        channels: source.channels() as u16,
        start,
        end: start + gain / n as f32 * 100.0,
        iterations,
        order,
        swaps,
        too_short,
    })
}

#[derive(Clone, Debug)]
pub struct AudioData {
    bytes: Vec<u8>,
    rate: u32,
    channels: usize,
}

impl AudioData {
    pub fn from_reader<R: MediaSource + 'static>(
        reader: R,
        ext: Option<&str>,
    ) -> anyhow::Result<Self> {
        let mss = MediaSourceStream::new(Box::new(reader), Default::default());
        let mut hint = Hint::new();

        if let Some(ext) = ext {
            hint.with_extension(ext);
        }

        let mut format = symphonia::default::get_probe().probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;

        let track = format
            .default_track(TrackType::Audio)
            .context("no default audio track found")?;

        let track_id = track.id;

        let params = match &track.codec_params {
            Some(CodecParameters::Audio(p)) => p.clone(),
            _ => bail!("no audio codec params"),
        };

        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())?;

        let rate = params.sample_rate.unwrap_or(44100);
        let channels = params.channels.as_ref().map_or(1, |c| c.count());

        if rate == 0 || channels == 0 {
            bail!("invalid audio sample rate or channel count");
        }

        let mut bytes = Vec::new();
        let mut scratch = Vec::<i16>::new();

        loop {
            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) | Err(Error::ResetRequired) => break,
                Err(e) => return Err(e.into()),
            };

            if packet.track_id != track_id {
                continue;
            }

            match decoder.decode(&packet) {
                Ok(decoded) => {
                    scratch.clear();
                    decoded.copy_to_vec_interleaved(&mut scratch);

                    bytes
                        .try_reserve(scratch.len() * 2)
                        .map_err(|_| anyhow::anyhow!("file too big"))?;

                    for sample in &scratch {
                        bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                }
                Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
                Err(e) => return Err(e.into()),
            }
        }

        Ok(Self {
            bytes,
            rate,
            channels,
        })
    }

    pub fn from_bytes(data: Vec<u8>, ext: Option<&str>) -> anyhow::Result<Self> {
        Self::from_reader(Cursor::new(data), ext)
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    fn spectra(&self, ms: u32) -> Vec<[f32; BANDS]> {
        let ch = self.channels;
        let frames = (self.rate as usize * ms as usize / 1000).max(1);
        let fft = FftPlanner::new().plan_fft_forward(frames);
        let window: Vec<f32> = (0..frames)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / frames as f32).cos())
            .collect();

        self.bytes
            .par_chunks(frames * ch * 2)
            .filter(|c| c.len() == frames * ch * 2)
            .map(|chunk| {
                let mut buf = vec![Complex::new(0.0f32, 0.0); frames];

                for (i, frame) in chunk.chunks_exact(ch * 2).enumerate() {
                    let mono = frame
                        .chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32)
                        .sum::<f32>()
                        / ch as f32;

                    buf[i].re = mono / i16::MAX as f32 * window[i];
                }

                fft.process(&mut buf);
                spectrum_from_fft(&buf)
            })
            .collect()
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(unused))]
    fn envelope(&self, ms: u32) -> Vec<u8> {
        let ch = self.channels;
        let frames = (self.rate as usize * ms as usize / 1000).max(1);

        let peaks: Vec<i32> = self
            .bytes
            .par_chunks(frames * ch * 2)
            .filter(|c| c.len() == frames * ch * 2)
            .map(|c| {
                c.chunks_exact(2)
                    .map(|b| (i16::from_le_bytes([b[0], b[1]]) as i32).abs())
                    .max()
                    .unwrap_or(0)
            })
            .collect();

        let max = peaks.iter().copied().max().unwrap_or(0).max(1);

        peaks.iter().map(|&p| (p * 255 / max) as u8).collect()
    }

    fn render(&self, order: &[usize], ms: u32) -> Vec<i16> {
        let ch = self.channels;
        let tile = (self.rate as usize * ms as usize / 1000).max(1);
        let fade = (tile / 4).max(1);
        let span = tile + 2 * fade;
        let src_frames = self.bytes.len() / (2 * ch);
        let total = order.len() * tile;
        let mut out = vec![0i16; total * ch];
        let mut buffer = vec![0.0f32; tile * ch];

        for block in 0..order.len() {
            buffer.fill(0.0);

            let block_start = block * tile;
            let block_end = block_start + tile;
            let first = block.saturating_sub(1);
            let last = (block + 1).min(order.len().saturating_sub(1));

            for k in first..=last {
                let t = order[k];

                for idx in 0..span {
                    let output_frame = (k * tile + idx) as isize - fade as isize;

                    if output_frame < block_start as isize
                        || output_frame >= block_end as isize
                        || output_frame < 0
                    {
                        continue;
                    }

                    let source_frame = (t * tile + idx) as isize - fade as isize;

                    if source_frame < 0 || source_frame as usize >= src_frames {
                        continue;
                    }

                    let w = if idx < 2 * fade {
                        idx as f32 / (2 * fade) as f32
                    } else if idx >= tile {
                        (span - idx) as f32 / (2 * fade) as f32
                    } else {
                        1.0
                    };

                    let output_index = (output_frame as usize - block_start) * ch;

                    for c in 0..ch {
                        let source_index = (source_frame as usize * ch + c) * 2;
                        let sample = i16::from_le_bytes([
                            self.bytes[source_index],
                            self.bytes[source_index + 1],
                        ]);

                        buffer[output_index + c] += sample as f32 * w;
                    }
                }
            }

            let output_index = block_start * ch;

            for (i, sample) in buffer.iter().enumerate() {
                out[output_index + i] = sample.round().clamp(-32768.0, 32767.0) as i16;
            }
        }

        out
    }
}

pub struct SpectrumBuilder {
    pub tile_frames: usize,
    pub channels: usize,
    pub pending: Vec<i16>,
    pub spectra: Vec<[f32; BANDS]>,
    pub window: Vec<f32>,
    pub fft: Arc<dyn rustfft::Fft<f32>>,
}

impl SpectrumBuilder {
    pub fn new(rate: u32, channels: usize, ms: u32) -> anyhow::Result<Self> {
        let tile_frames = (rate as usize * ms as usize / 1000).max(1);

        if channels == 0 || tile_frames < 2 {
            bail!("chunk size is too small for spectrum analysis");
        }

        let fft = FftPlanner::new().plan_fft_forward(tile_frames);
        let window = (0..tile_frames)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / tile_frames as f32).cos())
            .collect();

        Ok(Self {
            tile_frames,
            channels,
            pending: Vec::with_capacity(tile_frames),
            spectra: Vec::new(),
            window,
            fft,
        })
    }

    pub fn push_interleaved_i16(&mut self, samples: &[i16]) {
        for frame in samples.chunks_exact(self.channels) {
            let mono = frame.iter().map(|&x| x as i32).sum::<i32>() / self.channels as i32;

            self.push_mono(mono as i16);
        }
    }

    pub fn push_interleaved_f32(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.channels) {
            let mono = frame
                .iter()
                .map(|&x| (x * 32768.0).round().clamp(-32768.0, 32767.0) as i32)
                .sum::<i32>()
                / self.channels as i32;

            self.push_mono(mono as i16);
        }
    }

    fn push_mono(&mut self, sample: i16) {
        self.pending.push(sample);

        if self.pending.len() == self.tile_frames {
            let mut buf: Vec<Complex<f32>> = self
                .pending
                .iter()
                .zip(&self.window)
                .map(|(&sample, &window)| {
                    Complex::new(sample as f32 / i16::MAX as f32 * window, 0.0)
                })
                .collect();

            self.fft.process(&mut buf);
            self.spectra.push(spectrum_from_fft(&buf));
            self.pending.clear();
        }
    }

    pub fn finish(mut self, expected_frames: Option<usize>) -> Vec<[f32; BANDS]> {
        if let Some(frames) = expected_frames {
            self.spectra.truncate(frames / self.tile_frames);
        }

        self.spectra
    }
}

fn spectrum_from_fft(buf: &[Complex<f32>]) -> [f32; BANDS] {
    let mut mags = [0.0f32; BANDS];
    let half = buf.len() / 2;

    for (b, mag) in mags.iter_mut().enumerate() {
        let lo = (half as f32).powf(b as f32 / BANDS as f32) as usize;
        let hi = ((half as f32).powf((b + 1) as f32 / BANDS as f32) as usize)
            .max(lo + 1)
            .min(half);

        *mag = buf[lo..hi].iter().map(|c| c.norm()).sum::<f32>().ln_1p();
    }

    let norm = mags.iter().map(|m| m * m).sum::<f32>().sqrt();

    if norm > 0.0 {
        mags.iter_mut().for_each(|m| *m /= norm);
    }

    mags
}

pub fn decode_target_spectra(
    data: Vec<u8>,
    ext: Option<&str>,
    output_rate: u32,
    chunk_ms: u32,
) -> anyhow::Result<TargetSpectra> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(data)), Default::default());
    let mut hint = Hint::new();

    if let Some(ext) = ext {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe().probe(
        &hint,
        mss,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;

    let track = format
        .default_track(TrackType::Audio)
        .context("no default target audio track found")?;

    let track_id = track.id;

    let params = match &track.codec_params {
        Some(CodecParameters::Audio(p)) => p.clone(),
        _ => bail!("no target audio codec params"),
    };

    let input_rate = params.sample_rate.unwrap_or(44100);
    let channels = params.channels.as_ref().map_or(1, |c| c.count());
    let output_rate = if output_rate == 0 {
        input_rate
    } else {
        output_rate
    };

    if input_rate == 0 || output_rate == 0 || channels == 0 {
        bail!("invalid target sample rate or channel count");
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())?;

    let mut builder = SpectrumBuilder::new(output_rate, channels, chunk_ms)?;
    let mut scratch = Vec::<i16>::new();
    let mut total_input_frames = 0usize;

    if input_rate == output_rate {
        loop {
            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) | Err(Error::ResetRequired) => break,
                Err(e) => return Err(e.into()),
            };

            if packet.track_id != track_id {
                continue;
            }

            match decoder.decode(&packet) {
                Ok(decoded) => {
                    scratch.clear();
                    decoded.copy_to_vec_interleaved(&mut scratch);
                    total_input_frames += scratch.len() / channels;
                    builder.push_interleaved_i16(&scratch);
                }
                Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
                Err(e) => return Err(e.into()),
            }
        }

        return Ok(TargetSpectra {
            spectra: builder.finish(Some(total_input_frames)),
            rate: output_rate,
        });
    }

    let mut resampler = Fft::<f32>::new(
        input_rate as usize,
        output_rate as usize,
        1024,
        channels,
        FixedSync::Input,
    )?;

    let input_frames = resampler.input_frames_next();
    let output_max = resampler.output_frames_max();
    let delay = resampler.output_delay();

    let mut input_buf = vec![0.0f32; input_frames * channels];
    let mut output_buf = vec![0.0f32; output_max * channels];
    let mut pending = Vec::<f32>::new();
    let mut pending_offset = 0usize;
    let mut skipped = 0usize;
    let mut emitted = 0usize;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(Error::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };

        if packet.track_id != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                scratch.clear();
                decoded.copy_to_vec_interleaved(&mut scratch);

                total_input_frames += scratch.len() / channels;
                pending.extend(scratch.iter().map(|&sample| sample as f32 / 32768.0));

                while pending.len() - pending_offset >= input_frames * channels {
                    let end = pending_offset + input_frames * channels;
                    input_buf.copy_from_slice(&pending[pending_offset..end]);
                    pending_offset = end;

                    let written = process_resample_chunk(
                        &mut resampler,
                        &input_buf,
                        &mut output_buf,
                        channels,
                        input_frames,
                        None,
                        &mut builder,
                        &mut skipped,
                        &mut emitted,
                        delay,
                    )?;

                    if written == 0 {
                        break;
                    }
                }

                if pending_offset > input_frames * channels * 4 {
                    pending.drain(..pending_offset);
                    pending_offset = 0;
                }
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }

    let remaining_samples = pending.len().saturating_sub(pending_offset);
    let remaining_frames = remaining_samples / channels;

    if remaining_frames > 0 {
        input_buf.fill(0.0);
        let count = remaining_frames * channels;
        input_buf[..count].copy_from_slice(&pending[pending_offset..pending_offset + count]);

        process_resample_chunk(
            &mut resampler,
            &input_buf,
            &mut output_buf,
            channels,
            input_frames,
            Some(remaining_frames),
            &mut builder,
            &mut skipped,
            &mut emitted,
            delay,
        )?;
    }

    let expected_frames =
        (total_input_frames as u128 * output_rate as u128 / input_rate as u128) as usize;

    while emitted < expected_frames {
        input_buf.fill(0.0);

        let written = process_resample_chunk(
            &mut resampler,
            &input_buf,
            &mut output_buf,
            channels,
            input_frames,
            Some(0),
            &mut builder,
            &mut skipped,
            &mut emitted,
            delay,
        )?;

        if written == 0 {
            break;
        }
    }

    Ok(TargetSpectra {
        spectra: builder.finish(Some(expected_frames)),
        rate: output_rate,
    })
}

fn process_resample_chunk(
    resampler: &mut Fft<f32>,
    input_buf: &[f32],
    output_buf: &mut [f32],
    channels: usize,
    input_frames: usize,
    partial_len: Option<usize>,
    builder: &mut SpectrumBuilder,
    skipped: &mut usize,
    emitted: &mut usize,
    delay: usize,
) -> anyhow::Result<usize> {
    let input = InterleavedSlice::new(input_buf, channels, input_frames)?;
    let output_frames = resampler.output_frames_next();
    let mut output = InterleavedSlice::new_mut(
        &mut output_buf[..output_frames * channels],
        channels,
        output_frames,
    )?;

    let indexing = partial_len.map(|n| Indexing::new().partial_len(n));
    let (_, written) = resampler.process_into_buffer(&input, &mut output, indexing.as_ref())?;

    let mut start = 0usize;

    if *skipped < delay {
        let count = (delay - *skipped).min(written);
        *skipped += count;
        start += count;
    }

    let count = written.saturating_sub(start);

    if count > 0 {
        builder.push_interleaved_f32(&output_buf[start * channels..(start + count) * channels]);
        *emitted += count;
    }

    Ok(written)
}

fn dot(a: &[f32; BANDS], b: &[f32; BANDS]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn center(a: &mut [[f32; BANDS]], b: &mut [[f32; BANDS]]) {
    let n = (a.len() + b.len()) as f32;
    let mut mean = [0.0f32; BANDS];

    for v in a.iter().chain(b.iter()) {
        for (m, x) in mean.iter_mut().zip(v) {
            *m += x / n;
        }
    }

    for v in a.iter_mut().chain(b.iter_mut()) {
        for (x, m) in v.iter_mut().zip(&mean) {
            *x -= m;
        }

        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();

        if norm > 0.0 {
            v.iter_mut().for_each(|x| *x /= norm);
        }
    }
}
