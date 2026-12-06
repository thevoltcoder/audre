@group(0) @binding(0) var<storage, read> gains: array<u32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) level: f32,
};

@vertex
fn vs_main(
    @builtin(vertex_index) vi: u32,
    @builtin(instance_index) ii: u32,
) -> VsOut {
    let count = f32(arrayLength(&gains));
    let level = f32(gains[ii]) / 255.0;

    var corners = array<vec2<f32>, 6>(
        vec2(0.0, -1.0), vec2(1.0, -1.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0),  vec2(1.0, -1.0), vec2(1.0, 1.0),
    );
    let c = corners[vi];

    let x0 = f32(ii) / count;
    let x1 = f32(ii + 1u) / count;
    let x = mix(x0, x1, c.x) * 2.0 - 1.0;
    let y = c.y * level;

    var out: VsOut;
    out.pos = vec4(x, y, 0.0, 1.0);
    out.level = level;
    return out;
}

@group(1) @binding(0) var<uniform> dark_mode: u32;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return select(vec4<f32>(vec3<f32>(0.0), 1.0), vec4<f32>(1.0), dark_mode != 0u);
}
