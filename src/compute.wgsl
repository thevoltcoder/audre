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
