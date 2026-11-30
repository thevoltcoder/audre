#![cfg(feature = "gpu")]

use super::*;
use std::collections::VecDeque;
use wgpu::util::DeviceExt;

const SLOTS: usize = 2;
const MAX_ROUNDS: u32 = 512;
const INITIAL_ROUNDS: u32 = 8;
const WORK_PER_SUBMIT: u64 = 1 << 25;
const ORDER_EVERY: u64 = 4;

const SHADER: &str = r#"
struct Params {
    n: u32,
    pairs: u32,
    a: u32,
    c: u32,
    target_gain: f32,
    p0: u32,
    p1: u32,
    p2: u32,
};

@group(0) @binding(0) var<storage, read> params: array<Params>;
@group(0) @binding(1) var<storage, read> spec: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> order: array<u32>;
@group(0) @binding(3) var<storage, read_write> gains: array<f32>;
@group(0) @binding(4) var<storage, read_write> total: array<f32>;
@group(0) @binding(5) var<storage, read_write> score: array<f32>;
@group(0) @binding(6) var<storage, read_write> cursor: array<u32>;

var<workgroup> partial: array<f32, 256>;

fn mulmod(a: u32, b: u32, n: u32) -> u32 {
    var r = 0u;
    var x = a % n;
    var y = b;

    loop {
        if (y == 0u) {
            break;
        }

        if ((y & 1u) != 0u) {
            r = (r + x) % n;
        }

        x = (x + x) % n;
        y >>= 1u;
    }

    return r;
}

fn dotv(n: u32, t: u32, p: u32) -> f32 {
    let ia = t * 8u;
    let ib = (n + p) * 8u;
    var acc = vec4<f32>(0.0);

    for (var k = 0u; k < 8u; k++) {
        acc += spec[ia + k] * spec[ib + k];
    }

    return acc.x + acc.y + acc.z + acc.w;
}

@compute @workgroup_size(64)
fn pair_pass(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pr = params[cursor[0]];
    let i = gid.x;

    if (i >= pr.pairs) {
        return;
    }

    gains[i] = 0.0;

    if (total[0] >= pr.target_gain) {
        return;
    }

    let q0 = (mulmod(pr.a, i * 2u, pr.n) + pr.c) % pr.n;
    let q1 = (mulmod(pr.a, i * 2u + 1u, pr.n) + pr.c) % pr.n;

    let t0 = order[q0];
    let t1 = order[q1];

    let old0 = score[q0];
    let old1 = score[q1];

    let new0 = dotv(pr.n, t1, q0);
    let new1 = dotv(pr.n, t0, q1);

    let delta = new0 + new1 - old0 - old1;

    if (delta > 0.0) {
        order[q0] = t1;
        order[q1] = t0;

        score[q0] = new0;
        score[q1] = new1;

        gains[i] = delta;
    }
}

@compute @workgroup_size(256)
fn reduce_pass(@builtin(local_invocation_id) lid: vec3<u32>) {
    let pr = params[cursor[0]];

    var sum = 0.0;
    var i = lid.x;

    loop {
        if (i >= pr.pairs) {
            break;
        }

        sum += gains[i];
        i += 256u;
    }

    partial[lid.x] = sum;
    workgroupBarrier();

    for (var s = 128u; s > 0u; s >>= 1u) {
        if (lid.x < s) {
            partial[lid.x] += partial[lid.x + s];
        }

        workgroupBarrier();
    }

    if (lid.x == 0u) {
        total[0] += partial[0];
        cursor[0] += 1u;
    }
}
"#;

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

pub async fn run(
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

    let n_u32 = u32::try_from(n).map_err(|_| anyhow::anyhow!("too many audio chunks for GPU"))?;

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
            label: Some("rickify-gpu"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        })
        .await?;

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
        &device,
        "gains",
        pairs_total as u64 * 4,
        wgpu::BufferUsages::STORAGE,
    );

    let total_buf = zeroed_buffer(
        &device,
        "total",
        4,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
    );

    let cursor_buf = zeroed_buffer(
        &device,
        "cursor",
        4,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    );

    let params_buf = zeroed_buffer(
        &device,
        "params",
        MAX_ROUNDS as u64 * std::mem::size_of::<PairParams>() as u64,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    );

    let want_swaps = on_progress.is_some();

    let slot_size = 4 + if want_swaps { n as u64 * 4 } else { 0 };

    let slots: Vec<wgpu::Buffer> = (0..SLOTS)
        .map(|_| {
            zeroed_buffer(
                &device,
                "stats-staging",
                slot_size,
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            )
        })
        .collect();

    let order_staging = zeroed_buffer(
        &device,
        "order-staging",
        n as u64 * 4,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );

    queue.write_buffer(&total_buf, 0, bytemuck::bytes_of(&0.0f32));

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rickify-compute"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(SHADER)),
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

    let pair_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pair-bind-group"),
        layout: &pair_pipeline.get_bind_group_layout(0),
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
        layout: &reduce_pipeline.get_bind_group_layout(0),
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
                    pass.set_pipeline(&pair_pipeline);
                    pass.set_bind_group(0, &pair_bind_group, &[]);
                    pass.dispatch_workgroups(round.pairs.div_ceil(64), 1, 1);

                    pass.set_pipeline(&reduce_pipeline);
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

        let bytes = finish_map(&device, &slots[p.slot], p.size, p.rx, p.index).await?;

        let previous_gain = current_gain;
        current_gain = f32::from_le_bytes(bytes[0..4].try_into()?);

        if p.with_order {
            swap_ct = permutation_swaps(&decode_order(&bytes[4..])).len();
        }

        if let Some(cb) = on_progress.as_deref_mut() {
            cb(Progress {
                iterations: p.iterations,
                accuracy: start + current_gain / n as f32 * 100.0,
                swap_ct,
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

    let bytes = finish_map(&device, &order_staging, n as u64 * 4, rx, index).await?;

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
