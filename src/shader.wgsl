@group(0) @binding(0) var<storage, read> gains: array<u32>;
@group(1) @binding(0) var<uniform> dark_mode: u32;

struct MoveSettings {
    time: f32,
    act: u32,
    c0: vec3<f32>,
    c1: vec3<f32>,
}
@group(2) @binding(0) var<uniform> move_settings: MoveSettings;

struct BarLayout {
    position: u32,
    destination: u32,
}
@group(3) @binding(0) var<storage, read> layout_data: array<BarLayout>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) t: f32,
};

var<private> corners = array<vec2<f32>, 6>(
    vec2(0.0, -1.0), vec2(1.0, -1.0), vec2(0.0, 1.0),
    vec2(0.0, 1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
);

fn get_coords(slot: u32, vi: u32, count: f32, level: f32) -> vec2<f32> {
    let c = corners[vi];
    let x0 = f32(slot) / count;
    let x1 = f32(slot + 1u) / count;
    return vec2<f32>(mix(x0, x1, c.x) * 2.0 - 1.0, c.y * level);
}

fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t;
    return 1.0 - u * u * u;
}

@vertex
fn vs_main(
    @builtin(vertex_index) vi: u32,
    @builtin(instance_index) ii: u32,
) -> VsOut {
    let count = f32(arrayLength(&gains));
    let level = f32(gains[ii]) / 255.0;
    let source_slot = layout_data[ii].position;
    let destination = layout_data[ii].destination;
    var coords = get_coords(source_slot, vi, count, level);
    var t = -1.0;

    if (move_settings.act != 0u && destination != source_slot) {
        t = clamp(move_settings.time, 0.0, 1.0);
        coords = mix(coords, get_coords(destination, vi, count, level), ease_out(t));
    }

    var out: VsOut;
    out.pos = vec4<f32>(coords.x, coords.y, 0.0, 1.0);
    out.t = t;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let base = select(vec3<f32>(0.0), vec3<f32>(1.0), dark_mode != 0u);
    if (in.t < 0.0) {
        return vec4<f32>(base, 1.0);
    }
    let a = smoothstep(0.0, 0.5, in.t);
    let b = smoothstep(0.5, 1.0, in.t);
    return vec4<f32>(mix(mix(move_settings.c0, move_settings.c1, a), base, b), 1.0);
}
