#![cfg(feature = "gpu")]
#![cfg_attr(not(target_arch = "wasm32"), allow(unused))]

use super::*;
use anyhow::Context;
use std::{collections::VecDeque, future::Future, io::Cursor, sync::Arc};
use symphonia::core::{
    codecs::{CodecParameters, audio::AudioDecoderOptions},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};
use web_time::Instant;
use wgpu::util::DeviceExt;
use winit::{
    application::ApplicationHandler,
    event::*,
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::Window,
};

const MIN_BUFFER_SIZE: u64 = 16;
const SLOTS: usize = 2;
const MAX_ROUNDS: u32 = 512;
const INITIAL_ROUNDS: u32 = 8;
const WORK_PER_SUBMIT: u64 = 1 << 25;
const ORDER_EVERY: u64 = 4;
const SWAP_DURATION: f32 = 0.5;
const COLOR_C0: [f32; 3] = [0.10, 0.35, 0.90];
const COLOR_C1: [f32; 3] = [0.90, 0.20, 0.60];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MoveSettings {
    time: f32,
    active: u32,
    pad0: [f32; 2],
    c0: [f32; 3],
    pad1: f32,
    c1: [f32; 3],
    pad2: f32,
}

impl MoveSettings {
    fn new(time: f32, active: u32) -> Self {
        Self {
            time,
            active,
            pad0: [0.0; 2],
            c0: COLOR_C0,
            pad1: 0.0,
            c1: COLOR_C1,
            pad2: 0.0,
        }
    }
}

struct Motion {
    started: Instant,
    order: Vec<u32>,
    gains: Vec<u8>,
    positions: Vec<u32>,
}

fn make_dest_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Dest Bind Group"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    })
}

fn get_gains(bytes: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());

    let mut format = symphonia::default::get_probe().probe(
        &Hint::new(),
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
        _ => anyhow::bail!("no audio codec params"),
    };

    let channels = params.channels.as_ref().map_or(1, |c| c.count());
    if channels == 0 {
        anyhow::bail!("invalid channel count");
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())?;

    let mut frames: Vec<u8> = Vec::new();
    let mut scratch: Vec<f32> = Vec::new();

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
                frames
                    .try_reserve(scratch.len() / channels)
                    .map_err(|_| anyhow::anyhow!("file too big"))?;
                frames.extend(scratch.chunks(channels).map(|f| {
                    let p = f.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
                    (p.clamp(0.0, 1.0) * 255.0).round() as u8
                }));
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }

    Ok(frames)
}

fn bars(gains: &[u8], count: usize) -> Vec<u32> {
    if count == 0 || gains.is_empty() {
        return Vec::new();
    }

    let len = gains.len() as u64;
    let count64 = count as u64;

    (0..count64)
        .map(|i| {
            let start = (i * len / count64) as usize;
            let end = (((i + 1) * len / count64) as usize)
                .max(start + 1)
                .min(gains.len());
            gains[start..end].iter().copied().max().unwrap_or(0) as u32
        })
        .collect()
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PairParams {
    n: u32,
    pairs: u32,
    a: u32,
    c: u32,
    target_gain: f32,
    p0: u32,
    p1: u32,
    p2: u32,
}

type MapReceiver = futures_channel::oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>;

struct Pending {
    slot: usize,
    rx: MapReceiver,
    index: wgpu::SubmissionIndex,
    iterations: u64,
    size: u64,
    with_order: bool,
}

fn zeroed_buffer(
    device: &wgpu::Device,
    label: &'static str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn begin_map(buffer: &wgpu::Buffer, size: u64) -> MapReceiver {
    let slice = buffer.slice(..size);
    let (tx, rx) = futures_channel::oneshot::channel();

    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });

    rx
}

async fn finish_map(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
    size: u64,
    rx: MapReceiver,
    index: wgpu::SubmissionIndex,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    device.poll(wgpu::PollType::Wait {
        submission_index: Some(index),
        timeout: None,
    })?;

    #[cfg(target_arch = "wasm32")]
    let _ = (device, index);

    rx.await??;

    let slice = buffer.slice(..size);
    let data = slice.get_mapped_range()?.to_vec();
    buffer.unmap();

    Ok(data)
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }

    a
}

fn coprime_multiplier(n: u32) -> u32 {
    if n <= 2 {
        return 1;
    }

    let mut a = rand::random::<u32>() % (n - 1) + 1;

    while gcd(a, n) != 1 {
        a = a % (n - 1) + 1;
    }

    a
}

fn permutation_swaps(order: &[usize]) -> Vec<(usize, usize)> {
    let n = order.len();

    let mut current: Vec<usize> = (0..n).collect();
    let mut inverse: Vec<usize> = (0..n).collect();
    let mut swaps = Vec::with_capacity(n);

    for i in 0..n {
        let wanted = order[i];

        if current[i] == wanted {
            continue;
        }

        let j = inverse[wanted];
        let displaced = current[i];

        current.swap(i, j);

        inverse[wanted] = i;
        inverse[displaced] = j;

        swaps.push((i, j));
    }

    swaps
}

fn decode_order(bytes: &[u8]) -> Vec<usize> {
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
        .collect()
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pair_pipeline: wgpu::ComputePipeline,
    reduce_pipeline: wgpu::ComputePipeline,
}

impl Gpu {
    pub fn init(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("audre-compute"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "compute.wgsl"
            ))),
        });

        let pair_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pair-pass"),
            layout: None,
            module: &module,
            entry_point: Some("pair_pass"),
            compilation_options: Default::default(),
            cache: None,
        });

        let reduce_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("reduce-pass"),
            layout: None,
            module: &module,
            entry_point: Some("reduce_pass"),
            compilation_options: Default::default(),
            cache: None,
        });

        Self {
            device,
            queue,
            pair_pipeline,
            reduce_pipeline,
        }
    }

    pub async fn optimize(
        &self,
        mut source: AudioData,
        target: TargetSpectra,
        opts: &Options,
        mut on_progress: Option<&mut dyn FnMut(Progress)>,
    ) -> anyhow::Result<Output> {
        let device = &self.device;
        let queue = &self.queue;

        if source.rate() == 0 || source.channels() == 0 {
            anyhow::bail!("invalid source audio format");
        }

        let mut s1 = source.spectra(opts.chunk);
        let mut s2 = target.spectra;

        let n = s1.len().min(s2.len());
        let too_short = s1.len() < s2.len();

        if n < 2 {
            anyhow::bail!("need at least two full chunks in both files");
        }

        s1.truncate(n);
        s2.truncate(n);

        let tile = (source.rate() as usize * opts.chunk as usize / 1000).max(1);
        source.bytes.truncate(n * tile * source.channels * 2);

        center(&mut s1, &mut s2);

        let start = (0..n).map(|k| dot(&s1[k], &s2[k])).sum::<f32>() / n as f32 * 100.0;

        let target_gain = (opts.percent - start).max(0.0) / 100.0 * n as f32;

        let identity: Vec<usize> = (0..n).collect();

        if target_gain <= 0.000001 || opts.max_iterations == 0 {
            return Ok(Output {
                samples: source.render(&identity, opts.chunk),
                rate: source.rate(),
                channels: source.channels() as u16,
                start,
                end: start,
                iterations: 0,
                order: identity,
                swaps: Vec::new(),
                too_short,
            });
        }

        let n_u32 =
            u32::try_from(n).map_err(|_| anyhow::anyhow!("too many audio chunks for GPU"))?;

        let pairs_total = n_u32 / 2;

        let mut spec: Vec<f32> = Vec::with_capacity(2 * n * BANDS);
        for v in s1.iter().chain(s2.iter()) {
            spec.extend_from_slice(v);
        }

        let cur: Vec<f32> = (0..n).map(|p| dot(&s1[p], &s2[p])).collect();

        let spec_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spectra"),
            contents: bytemuck::cast_slice(&spec),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let initial_order: Vec<u32> = (0..n_u32).collect();

        let order_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("order"),
            contents: bytemuck::cast_slice(&initial_order),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });

        let score_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scores"),
            contents: bytemuck::cast_slice(&cur),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let gains_buf = zeroed_buffer(
            device,
            "gains",
            pairs_total as u64 * 4,
            wgpu::BufferUsages::STORAGE,
        );

        let total_buf = zeroed_buffer(
            device,
            "total",
            4,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );

        let cursor_buf = zeroed_buffer(
            device,
            "cursor",
            4,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );

        let params_buf = zeroed_buffer(
            device,
            "params",
            MAX_ROUNDS as u64 * std::mem::size_of::<PairParams>() as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );

        let want_swaps = on_progress.is_some();

        let slot_size = 4 + if want_swaps { n as u64 * 4 } else { 0 };

        let slots: Vec<wgpu::Buffer> = (0..SLOTS)
            .map(|_| {
                zeroed_buffer(
                    device,
                    "stats-staging",
                    slot_size,
                    wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                )
            })
            .collect();

        let order_staging = zeroed_buffer(
            device,
            "order-staging",
            n as u64 * 4,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );

        queue.write_buffer(&total_buf, 0, bytemuck::bytes_of(&0.0f32));

        let pair_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pair-bind-group"),
            layout: &self.pair_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: spec_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: order_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: gains_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: total_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: score_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: cursor_buf.as_entire_binding(),
                },
            ],
        });

        let reduce_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reduce-bind-group"),
            layout: &self.reduce_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: gains_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: total_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: cursor_buf.as_entire_binding(),
                },
            ],
        });

        let rounds_cap = (WORK_PER_SUBMIT / pairs_total as u64).clamp(1, MAX_ROUNDS as u64) as u32;

        let mut batch_rounds = INITIAL_ROUNDS.min(rounds_cap);
        let mut batch_index = 0u64;
        let mut scheduled = 0u64;
        let mut slot = 0usize;
        let mut pending: VecDeque<Pending> = VecDeque::with_capacity(SLOTS);

        let mut current_gain = 0.0f32;
        let mut swap_ct = 0usize;
        let mut stop = false;

        loop {
            let can_schedule = !stop && scheduled < opts.max_iterations;

            if can_schedule && pending.len() < SLOTS {
                let mut round_params: Vec<PairParams> = Vec::with_capacity(batch_rounds as usize);
                let mut planned = scheduled;

                for _ in 0..batch_rounds {
                    let remaining = opts.max_iterations - planned;

                    if remaining == 0 {
                        break;
                    }

                    let pairs = pairs_total.min(remaining.min(u32::MAX as u64) as u32);

                    round_params.push(PairParams {
                        n: n_u32,
                        pairs,
                        a: coprime_multiplier(n_u32),
                        c: rand::random::<u32>() % n_u32,
                        target_gain,
                        p0: 0,
                        p1: 0,
                        p2: 0,
                    });

                    planned += pairs as u64;
                }

                if round_params.is_empty() {
                    break;
                }

                queue.write_buffer(&params_buf, 0, bytemuck::cast_slice(&round_params));
                queue.write_buffer(&cursor_buf, 0, bytemuck::bytes_of(&0u32));

                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("optimization"),
                });

                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("optimization-pass"),
                        timestamp_writes: None,
                    });

                    for round in &round_params {
                        pass.set_pipeline(&self.pair_pipeline);
                        pass.set_bind_group(0, &pair_bind_group, &[]);
                        pass.dispatch_workgroups(round.pairs.div_ceil(64), 1, 1);

                        pass.set_pipeline(&self.reduce_pipeline);
                        pass.set_bind_group(0, &reduce_bind_group, &[]);
                        pass.dispatch_workgroups(1, 1, 1);
                    }
                }

                let with_order = want_swaps && batch_index % ORDER_EVERY == 0;
                let size = if with_order { slot_size } else { 4 };

                encoder.copy_buffer_to_buffer(&total_buf, 0, &slots[slot], 0, 4);

                if with_order {
                    encoder.copy_buffer_to_buffer(&order_buf, 0, &slots[slot], 4, n as u64 * 4);
                }

                let index = queue.submit(Some(encoder.finish()));
                let rx = begin_map(&slots[slot], size);

                scheduled = planned;

                pending.push_back(Pending {
                    slot,
                    rx,
                    index,
                    iterations: scheduled,
                    size,
                    with_order,
                });

                slot = (slot + 1) % SLOTS;
                batch_index += 1;
                batch_rounds = (batch_rounds * 2).min(rounds_cap);

                continue;
            }

            let Some(p) = pending.pop_front() else {
                break;
            };

            let bytes = finish_map(device, &slots[p.slot], p.size, p.rx, p.index).await?;

            let previous_gain = current_gain;
            current_gain = f32::from_le_bytes(bytes[0..4].try_into()?);

            let order_now = if p.with_order {
                let o = decode_order(&bytes[4..]);
                swap_ct = permutation_swaps(&o).len();
                Some(o)
            } else {
                None
            };

            if let Some(cb) = on_progress.as_deref_mut() {
                cb(Progress {
                    iterations: p.iterations,
                    accuracy: start + current_gain / n as f32 * 100.0,
                    swap_ct,
                    order: order_now,
                });
            }

            if current_gain >= target_gain - 0.000001 || current_gain - previous_gain <= 0.000001 {
                stop = true;
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("readback"),
        });

        encoder.copy_buffer_to_buffer(&order_buf, 0, &order_staging, 0, n as u64 * 4);

        let index = queue.submit(Some(encoder.finish()));
        let rx = begin_map(&order_staging, n as u64 * 4);

        let bytes = finish_map(device, &order_staging, n as u64 * 4, rx, index).await?;

        let order = decode_order(&bytes);

        let end = (0..n).map(|p| dot(&s1[order[p]], &s2[p])).sum::<f32>() / n as f32 * 100.0;

        let swaps = permutation_swaps(&order);

        Ok(Output {
            samples: source.render(&order, opts.chunk),
            rate: source.rate(),
            channels: source.channels() as u16,
            start,
            end,
            iterations: scheduled,
            order,
            swaps,
            too_short,
        })
    }
}

thread_local! {
    static GPU: std::cell::RefCell<Option<Arc<Gpu>>> = const { std::cell::RefCell::new(None) };
}

async fn headless_gpu() -> anyhow::Result<Arc<Gpu>> {
    let adapter = wgpu::Instance::default()
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        })
        .await?;

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("audre-gpu"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        })
        .await?;

    Ok(Arc::new(Gpu::init(device, queue)))
}

async fn shared_gpu() -> anyhow::Result<Arc<Gpu>> {
    if let Some(gpu) = GPU.with(|g| g.borrow().clone()) {
        return Ok(gpu);
    }

    let gpu = headless_gpu().await?;
    GPU.with(|g| *g.borrow_mut() = Some(gpu.clone()));

    Ok(gpu)
}

pub async fn run(
    source: AudioData,
    target: TargetSpectra,
    opts: &Options,
    on_progress: Option<&mut dyn FnMut(Progress)>,
) -> anyhow::Result<Output> {
    let gpu = shared_gpu().await?;
    gpu.optimize(source, target, opts, on_progress).await
}

pub struct Job {
    pub source: AudioData,
    pub target: TargetSpectra,
    pub opts: Options,
    pub on_progress: Option<Box<dyn FnMut(Progress)>>,
    pub on_done: Box<dyn FnOnce(anyhow::Result<Output>)>,
}

fn spawn_job(gpu: Arc<Gpu>, job: Job) {
    let fut = async move {
        let Job {
            source,
            target,
            opts,
            mut on_progress,
            on_done,
        } = job;

        let progress = on_progress
            .as_mut()
            .map(|cb| &mut **cb as &mut dyn FnMut(Progress));

        let result = gpu.optimize(source, target, &opts, progress).await;

        on_done(result);
    };

    spawn(fut);
}

#[cfg(target_arch = "wasm32")]
fn spawn(fut: impl Future<Output = ()> + 'static) {
    wasm_bindgen_futures::spawn_local(fut);
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(fut: impl Future<Output = ()> + 'static) {
    pollster::block_on(fut);
}

#[allow(dead_code)]
pub enum UserEvent {
    StateReady(State),
    SetBytes(Vec<u8>),
    SetDarkMode(bool),
    Optimize(Job),
    SetGains(Vec<u8>),
    SetMove(Vec<u32>, Vec<u8>),
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::*;
    pub use wasm_bindgen::prelude::*;
    pub use winit::platform::web::EventLoopExtWebSys;

    thread_local! {
        pub static PROXY: std::cell::RefCell<Option<winit::event_loop::EventLoopProxy<UserEvent>>> =
            std::cell::RefCell::new(None);
    }

    fn send(event: UserEvent) -> Result<(), JsError> {
        PROXY.with(|p| {
            p.borrow()
                .as_ref()
                .ok_or_else(|| JsError::new("app not initialised"))?
                .send_event(event)
                .map_err(|_| JsError::new("event loop closed"))
        })
    }

    #[wasm_bindgen]
    pub fn set_bytes(bytes: Vec<u8>) -> Result<(), JsError> {
        send(UserEvent::SetBytes(bytes))
    }

    #[wasm_bindgen]
    pub fn set_dark_mode(on: bool) -> Result<(), JsError> {
        send(UserEvent::SetDarkMode(on))
    }

    #[wasm_bindgen]
    pub fn set_gains(gains: Vec<u8>) -> Result<(), JsError> {
        send(UserEvent::SetGains(gains))
    }

    #[wasm_bindgen]
    pub fn set_move(order: Vec<u32>, gains: Vec<u8>) -> Result<(), JsError> {
        send(UserEvent::SetMove(order, gains))
    }

    #[wasm_bindgen]
    pub fn waveform(bytes: Vec<u8>) -> Result<Vec<u8>, JsError> {
        get_gains(bytes).map_err(|e| JsError::new(&format!("{e:#}")))
    }

    #[wasm_bindgen]
    pub fn swap_duration() -> f32 {
        SWAP_DURATION
    }

    pub fn _optimize(job: Job) -> Result<(), JsError> {
        send(UserEvent::Optimize(job))
    }
}

#[cfg(target_arch = "wasm32")]
use wasm::*;

pub struct State {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    is_surface_configured: bool,
    window: Arc<Window>,
    gpu: Arc<Gpu>,
    render_pipeline: wgpu::RenderPipeline,
    gains: Option<Vec<u8>>,
    bar_values: Vec<u32>,
    bars_dirty: bool,
    gains_buffer: wgpu::Buffer,
    gains_layout: wgpu::BindGroupLayout,
    gains_bind_group: wgpu::BindGroup,
    dark_mode: bool,
    dm_buffer: wgpu::Buffer,
    dm_bind_group: wgpu::BindGroup,
    move_buffer: wgpu::Buffer,
    move_bind_group: wgpu::BindGroup,
    dest_layout: wgpu::BindGroupLayout,
    dest_bind_group: wgpu::BindGroup,
    positions: Vec<u32>,
    positions_buffer: wgpu::Buffer,
    queued: Option<(Vec<u32>, Vec<u8>)>,
    shown_order: Vec<u32>,
    motion: Option<Motion>,
}

impl State {
    pub async fn init(window: Arc<Window>) -> anyhow::Result<Self> {
        let size = window.inner_size();

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            #[cfg(not(target_arch = "wasm32"))]
            backends: wgpu::Backends::PRIMARY,
            #[cfg(target_arch = "wasm32")]
            backends: wgpu::Backends::BROWSER_WEBGPU,
            flags: Default::default(),
            memory_budget_thresholds: Default::default(),
            backend_options: Default::default(),
            display: None,
        });

        let surface = instance.create_surface(window.clone()).unwrap();

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: true,
            })
            .await?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("audre-gpu"),
                required_features: wgpu::Features::empty(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                required_limits: adapter.limits(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await?;

        let gpu = Arc::new(Gpu::init(device.clone(), queue.clone()));
        GPU.with(|g| *g.borrow_mut() = Some(gpu.clone()));

        let surface_caps = surface.get_capabilities(&adapter);

        let surface_format = surface_caps
            .formats
            .iter()
            .find(|f| f.is_srgb())
            .copied()
            .unwrap_or(surface_caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: surface_caps.present_modes[0],
            alpha_mode: if surface_caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
            {
                wgpu::CompositeAlphaMode::PreMultiplied
            } else if surface_caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
            {
                wgpu::CompositeAlphaMode::PostMultiplied
            } else {
                surface_caps.alpha_modes[0]
            },
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let gains_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Gains Buffer"),
            contents: bytemuck::cast_slice(&[0u32; 4]),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });

        let gains_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Gains Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let gains_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Gains Bind Group"),
            layout: &gains_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gains_buffer.as_entire_binding(),
            }],
        });

        let dm_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Dark Mode Buffer"),
            contents: bytemuck::cast_slice(&[0u32; 4]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let dm_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Dark Mode Layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let dm_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Dark Mode Bind Group"),
            layout: &dm_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: dm_buffer.as_entire_binding(),
            }],
        });

        let move_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Move Settings Buffer"),
            contents: bytemuck::bytes_of(&MoveSettings::new(0.0, 0)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let move_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Move Settings Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let move_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Move Settings Bind Group"),
            layout: &move_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: move_buffer.as_entire_binding(),
            }],
        });

        let positions_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Position Layout Buffer"),
            contents: bytemuck::cast_slice(&[0u32; 8]),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });

        let dest_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Position Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let dest_bind_group = make_dest_group(&device, &dest_layout, &positions_buffer);

        let render_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Render Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&gains_layout),
                    Some(&dm_bind_group_layout),
                    Some(&move_layout),
                    Some(&dest_layout),
                ],
                immediate_size: 0,
            });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Render Pipeline"),
            layout: Some(&render_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            is_surface_configured: false,
            window,
            gpu,
            dark_mode: false,
            dm_buffer,
            dm_bind_group,
            render_pipeline,
            gains: None,
            bar_values: Vec::new(),
            bars_dirty: true,
            gains_buffer,
            gains_layout,
            gains_bind_group,
            move_buffer,
            move_bind_group,
            dest_layout,
            dest_bind_group,
            positions: Vec::new(),
            positions_buffer,
            queued: None,
            shown_order: Vec::new(),
            motion: None,
        })
    }

    pub fn gpu(&self) -> Arc<Gpu> {
        self.gpu.clone()
    }

    pub fn set_bytes(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        let g = get_gains(bytes.to_vec())?;
        self.cancel_motion();
        self.shown_order.clear();
        self.gains = Some(g);
        self.rebuild_bars();
        self.reset_positions();
        self.sync_gpu_buffer();
        Ok(())
    }

    pub fn set_gains(&mut self, gains: Vec<u8>) {
        self.cancel_motion();
        self.shown_order.clear();
        self.gains = Some(gains);
        self.rebuild_bars();
        self.reset_positions();
        self.sync_gpu_buffer();
    }

    pub fn set_dark_mode(&mut self, on: bool) {
        self.dark_mode = on;
        self.queue.write_buffer(
            &self.dm_buffer,
            0,
            bytemuck::cast_slice(&[on as u32, 0, 0, 0]),
        );
        self.window.request_redraw();
    }

    fn bar_bytes(&self) -> u64 {
        ((self.bar_values.len() * std::mem::size_of::<u32>()) as u64).max(MIN_BUFFER_SIZE)
    }

    fn sync_gpu_buffer(&mut self) {
        let needed = self.bar_bytes();
        if needed > self.gains_buffer.size() {
            self.gains_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Gains Buffer"),
                size: needed.next_power_of_two(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.bars_dirty = true;
        }
        self.rebuild_bind_group();
    }

    fn write_move(&self, time: f32, active: bool) {
        self.queue.write_buffer(
            &self.move_buffer,
            0,
            bytemuck::bytes_of(&MoveSettings::new(time, active as u32)),
        );
    }

    fn sync_positions(&mut self) {
        let needed = (self.positions.len() * 2 * std::mem::size_of::<u32>()) as u64;
        if needed > self.positions_buffer.size() {
            self.positions_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Position Layout Buffer"),
                size: needed.next_power_of_two().max(MIN_BUFFER_SIZE),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.dest_bind_group =
                make_dest_group(&self.device, &self.dest_layout, &self.positions_buffer);
        }
        if !self.positions.is_empty() {
            let mut layout = Vec::with_capacity(self.positions.len() * 2);
            for &position in &self.positions {
                layout.extend_from_slice(&[position, position]);
            }
            self.queue
                .write_buffer(&self.positions_buffer, 0, bytemuck::cast_slice(&layout));
        }
    }

    fn sync_dest(&mut self, dest: &[u32]) {
        let needed = (self.positions.len() * 2 * std::mem::size_of::<u32>()) as u64;
        if needed > self.positions_buffer.size() {
            self.positions_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Position Layout Buffer"),
                size: needed.next_power_of_two().max(MIN_BUFFER_SIZE),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.dest_bind_group =
                make_dest_group(&self.device, &self.dest_layout, &self.positions_buffer);
        }
        if !dest.is_empty() {
            let mut layout = Vec::with_capacity(self.positions.len() * 2);
            for (&position, &destination) in self.positions.iter().zip(dest) {
                layout.extend_from_slice(&[position, destination]);
            }
            self.queue
                .write_buffer(&self.positions_buffer, 0, bytemuck::cast_slice(&layout));
        }
    }

    fn reset_positions(&mut self) {
        self.positions = (0..self.bar_values.len() as u32).collect();
        self.sync_positions();
    }

    fn cancel_motion(&mut self) {
        self.queued = None;
        if let Some(m) = self.motion.take() {
            self.write_move(0.0, false);
            self.positions = m.positions;
            self.sync_positions();
            self.shown_order = m.order;
            self.gains = Some(m.gains);
        }
    }

    fn apply_final(&mut self, order: Vec<u32>, gains: Vec<u8>) {
        self.shown_order = order;
        self.gains = Some(gains);
    }

    pub fn set_move(&mut self, order: Vec<u32>, gains: Vec<u8>) {
        if self.motion.is_some() {
            self.queued = Some((order, gains));
        } else {
            self.start_motion(order, gains);
        }
    }

    fn start_motion(&mut self, order: Vec<u32>, gains: Vec<u8>) {
        let count = self.bar_values.len();
        let n = order.len();

        if count == 0 || n == 0 {
            self.apply_final(order, gains);
            return;
        }

        if self.positions.len() != count {
            self.reset_positions();
        }

        if self.shown_order.len() != n {
            self.shown_order = (0..n as u32).collect();
            let mut original = vec![0; n];
            for (&o, &g) in order.iter().zip(&gains) {
                original[o as usize] = g;
            }
            self.bar_values = bars(&original, count);
            self.bars_dirty = true;
        }

        let mut inverse = vec![0usize; n];

        for (i, &value) in order.iter().enumerate() {
            if (value as usize) < n {
                inverse[value as usize] = i;
            }
        }

        let mut dest = vec![0u32; count];
        let mut sorted: Vec<usize> = (0..count).collect();

        sorted.sort_by(|&a, &b| {
            let ca = a * n / count;
            let cb = b * n / count;

            let sa = (ca * count).div_ceil(n);
            let sb = (cb * count).div_ceil(n);
            let ea = ((ca + 1) * count).div_ceil(n);
            let eb = ((cb + 1) * count).div_ceil(n);

            let ka = inverse[ca] as f64 + (a - sa) as f64 / (ea - sa) as f64;
            let kb = inverse[cb] as f64 + (b - sb) as f64 / (eb - sb) as f64;

            ka.total_cmp(&kb)
        });

        for (slot, bar) in sorted.into_iter().enumerate() {
            dest[bar] = slot as u32;
        }

        self.flush_bars();

        self.sync_dest(&dest);

        self.write_move(0.0, true);

        self.motion = Some(Motion {
            started: Instant::now(),
            order,
            gains,
            positions: dest,
        });
    }

    fn rebuild_bars(&mut self) {
        self.cancel_motion();
        let Some(gains) = &self.gains else {
            return;
        };
        self.bar_values = bars(&gains, self.config.width as usize);
        self.bars_dirty = true;
    }

    fn rebuild_bind_group(&mut self) {
        let size = self.bar_bytes();
        self.gains_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Gains Bind Group"),
            layout: &self.gains_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.gains_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size),
                }),
            }],
        });
    }

    fn handle_key(&self, event_loop: &ActiveEventLoop, code: KeyCode, is_pressed: bool) {
        match (code, is_pressed) {
            (KeyCode::Escape, true) => event_loop.exit(),
            _ => {}
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        let max = self.device.limits().max_texture_dimension_2d;
        let (w, h) = (width.clamp(1, max), height.clamp(1, max));
        if self.is_surface_configured && w == self.config.width && h == self.config.height {
            return;
        }
        let width_changed = w != self.config.width;

        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.device, &self.config);
        self.is_surface_configured = true;

        if !width_changed && !self.bar_values.is_empty() {
            return;
        }
        self.rebuild_bars();
        self.reset_positions();
        self.sync_gpu_buffer();
    }

    fn flush_bars(&mut self) {
        if self.bars_dirty {
            if !self.bar_values.is_empty() {
                self.queue.write_buffer(
                    &self.gains_buffer,
                    0,
                    bytemuck::cast_slice(&self.bar_values),
                );
            }
            self.bars_dirty = false;
        }
    }

    fn update(&mut self) {
        self.flush_bars();

        let t = self
            .motion
            .as_ref()
            .map(|m| m.started.elapsed().as_secs_f32() / SWAP_DURATION);

        if let Some(t) = t {
            if t >= 1.0 {
                let m = self.motion.take().unwrap();
                let q = self.queued.take();
                self.positions = m.positions;
                self.sync_positions();
                self.write_move(0.0, false);
                self.apply_final(m.order, m.gains);
                self.flush_bars();
                if let Some((o, g)) = q {
                    self.start_motion(o, g);
                }
            } else {
                self.write_move(t, true);
            }
        }
    }

    fn render(&mut self) -> anyhow::Result<()> {
        self.window.request_redraw();

        if !self.is_surface_configured {
            return Ok(());
        }

        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(surface_texture) => surface_texture,
            wgpu::CurrentSurfaceTexture::Suboptimal(surface_texture) => surface_texture,
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                anyhow::bail!("Lost device");
            }
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Render Encoder"),
            });

        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            if !self.bar_values.is_empty() {
                render_pass.set_pipeline(&self.render_pipeline);
                render_pass.set_bind_group(0, &self.gains_bind_group, &[]);
                render_pass.set_bind_group(1, &self.dm_bind_group, &[]);
                render_pass.set_bind_group(2, &self.move_bind_group, &[]);
                render_pass.set_bind_group(3, &self.dest_bind_group, &[]);
                render_pass.draw(0..6, 0..self.bar_values.len() as u32);
            }
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(output);

        Ok(())
    }
}

pub struct App {
    #[cfg(target_arch = "wasm32")]
    proxy: Option<winit::event_loop::EventLoopProxy<UserEvent>>,
    state: Option<State>,
    bytes: Option<Vec<u8>>,
    jobs: Vec<Job>,
    dark_mode: bool,
}

impl App {
    pub fn new(
        #[cfg(target_arch = "wasm32")] event_loop: &EventLoop<UserEvent>,
        bytes: Option<Vec<u8>>,
    ) -> Self {
        #[cfg(target_arch = "wasm32")]
        let proxy = {
            let p = event_loop.create_proxy();
            PROXY.with(|g| *g.borrow_mut() = Some(p.clone()));
            Some(p)
        };
        Self {
            state: None,
            bytes,
            jobs: Vec::new(),
            dark_mode: false,
            #[cfg(target_arch = "wasm32")]
            proxy,
        }
    }

    fn flush_pending(&mut self) {
        let Some(state) = self.state.as_mut() else {
            return;
        };

        state.set_dark_mode(self.dark_mode);

        if let Some(b) = self.bytes.take() {
            if let Err(e) = state.set_bytes(&b) {
                log::error!("{e}");
            }
        }

        for job in self.jobs.drain(..) {
            spawn_job(state.gpu(), job);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        #[allow(unused_mut)]
        let mut window_attributes = Window::default_attributes();

        #[cfg(target_arch = "wasm32")]
        {
            use wasm_bindgen::JsCast;
            use winit::platform::web::WindowAttributesExtWebSys;

            const CANVAS_ID: &str = "vis-canvas";

            let window = wgpu::web_sys::window().unwrap_throw();
            let document = window.document().unwrap_throw();
            let canvas = document.get_element_by_id(CANVAS_ID).unwrap_throw();
            let html_canvas_element = canvas.unchecked_into();
            window_attributes = window_attributes.with_canvas(Some(html_canvas_element));
        }

        let window = Arc::new(event_loop.create_window(window_attributes).unwrap());

        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut state = pollster::block_on(State::init(window.clone())).unwrap();
            let size = window.inner_size();
            state.resize(size.width, size.height);
            self.state = Some(state);
            self.flush_pending();
        }

        #[cfg(target_arch = "wasm32")]
        {
            if let Some(proxy) = self.proxy.take() {
                wasm_bindgen_futures::spawn_local(async move {
                    let state = State::init(window)
                        .await
                        .expect("Unable to create canvas!!!");
                    assert!(proxy.send_event(UserEvent::StateReady(state)).is_ok());
                });
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::StateReady(state) => {
                #[cfg(target_arch = "wasm32")]
                {
                    let mut state = state;
                    let size = state.window.inner_size();
                    state.resize(size.width, size.height);
                    state.window.request_redraw();
                    self.state = Some(state);
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.state = Some(state);
                }
                self.flush_pending();
            }
            UserEvent::SetBytes(b) => match &mut self.state {
                Some(state) => {
                    if let Err(e) = state.set_bytes(&b) {
                        log::error!("{e}");
                    }
                }
                None => self.bytes = Some(b),
            },
            UserEvent::SetDarkMode(on) => {
                self.dark_mode = on;
                if let Some(state) = &mut self.state {
                    state.set_dark_mode(on);
                }
            }
            UserEvent::Optimize(job) => match &self.state {
                Some(state) => spawn_job(state.gpu(), job),
                None => self.jobs.push(job),
            },
            UserEvent::SetGains(g) => {
                if let Some(state) = &mut self.state {
                    state.set_gains(g);
                }
            }
            UserEvent::SetMove(o, g) => {
                if let Some(state) = &mut self.state {
                    state.set_move(o, g);
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        let state = match &mut self.state {
            Some(canvas) => canvas,
            None => return,
        };

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => state.resize(size.width, size.height),
            WindowEvent::RedrawRequested => {
                state.update();
                if let Err(e) = state.render() {
                    log::error!("{e}");
                    event_loop.exit();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: key_state,
                        ..
                    },
                ..
            } => state.handle_key(event_loop, code, key_state.is_pressed()),
            _ => {}
        }
    }
}

pub fn run_app() -> anyhow::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        env_logger::init();
    }
    #[cfg(target_arch = "wasm32")]
    {
        console_log::init_with_level(log::Level::Info).unwrap_throw();
        console_error_panic_hook::set_once();
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut app = App::new(Some(std::fs::read(
            std::env::args().nth(1).context("no file specified")?,
        )?));
        event_loop.run_app(&mut app)?;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let app = App::new(&event_loop, None);
        event_loop.spawn_app(app);
    }

    Ok(())
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn start_window() -> Result<(), wasm_bindgen::JsValue> {
    run_app().map_err(|e| wasm_bindgen::JsValue::from_str(&e.to_string()))
}
