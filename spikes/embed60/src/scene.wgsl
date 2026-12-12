struct Clock { time: f32, _a: f32, _b: f32, _c: f32 }
@group(0) @binding(0) var<uniform> clock: Clock;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var image_sampler: sampler;

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}
fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2<f32>(1., 0.)), s.x),
               mix(hash(i + vec2<f32>(0., 1.)), hash(i + vec2<f32>(1., 1.)), s.x), s.y);
}
struct VertexOut { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }
@vertex
fn vs(@location(0) uv: vec2<f32>, @builtin(instance_index) layer: u32) -> VertexOut {
    let weight = uv.y * uv.y;
    let phase = f32(layer) * 2.31;
    let wind = noise(vec2<f32>(uv.x * 3. + phase, uv.y * 2. - clock.time * 0.35));
    let fine = noise(vec2<f32>(uv.y * 6. + clock.time * 0.7, phase));
    var out: VertexOut;
    out.position = vec4<f32>(uv.x * 2. - 1. + (wind - 0.5) * 0.075 * weight,
                            1. - uv.y * 2. + (fine - 0.5) * 0.025 * weight, 0., 1.);
    out.uv = uv;
    return out;
}
@fragment
fn fs(in: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(image, image_sampler, in.uv);
}
