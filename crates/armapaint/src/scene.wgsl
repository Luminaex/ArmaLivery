struct Globals {
    view_projection: mat4x4f,
    // xyz: the viewer; w: how far lines move towards it, as a share of their distance
    eye: vec4f,
    // xyz: towards the light; w: 1 lit, 0 plain texture colours
    light: vec4f,
}

struct Material {
    // linear colour and alpha, multiplied with the texture
    colour: vec4f,
    alpha_cutoff: f32,
}

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var texture_sampler: sampler;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var texture: texture_2d<f32>;

struct SurfaceVertex {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
}

@vertex
fn surface_vertex(@location(0) position: vec3f, @location(1) normal: vec3f, @location(2) uv: vec2f) -> SurfaceVertex {
    return SurfaceVertex(globals.view_projection * vec4f(position, 1), position, normal, uv);
}

@fragment
fn surface_fragment(in: SurfaceVertex) -> @location(0) vec4f {
    let colour = textureSample(texture, texture_sampler, in.uv) * material.colour;
    if colour.a < material.alpha_cutoff {
        discard;
    }
    var light = 1.0;
    if globals.light.w > 0 {
        // both sides are drawn, so the normal is turned towards the viewer
        let normal = normalize(in.normal) * sign(dot(in.normal, globals.eye.xyz - in.world));
        light = mix(0.15, 0.5, normal.y * 0.5 + 0.5) + 0.5 * max(dot(normal, globals.light.xyz), 0.0);
    }
    return vec4f(to_srgb(colour.rgb * light), colour.a);
}

// The edge of a mask as a dashed line, two points wide at any distance, and the material's colour inside.
@fragment
fn mask_fragment(in: SurfaceVertex) -> @location(0) vec4f {
    let across = dpdx(in.uv);
    let down = dpdy(in.uv);
    let here = textureSample(texture, texture_sampler, in.uv).r;
    let right = textureSample(texture, texture_sampler, in.uv + across).r;
    let left = textureSample(texture, texture_sampler, in.uv - across).r;
    let below = textureSample(texture, texture_sampler, in.uv + down).r;
    let above = textureSample(texture, texture_sampler, in.uv - down).r;
    let least = min(here, min(min(left, right), min(above, below)));
    let most = max(here, max(max(left, right), max(above, below)));
    if least < 0.5 && most >= 0.5 {
        let is_dark = fract((in.clip.x + in.clip.y) / 12.0) < 0.5;
        return vec4f(vec3f(select(1.0, 0.0, is_dark)), 1.0);
    }
    return vec4f(to_srgb(material.colour.rgb), material.colour.a * here);
}

struct LineVertex {
    @builtin(position) clip: vec4f,
    @location(0) colour: vec4f,
}

@vertex
fn line_vertex(@location(0) position: vec3f, @location(1) colour: vec4f) -> LineVertex {
    let nearer = mix(position, globals.eye.xyz, globals.eye.w);
    return LineVertex(globals.view_projection * vec4f(nearer, 1), colour);
}

@fragment
fn line_fragment(in: LineVertex) -> @location(0) vec4f {
    return in.colour;
}

// The window's surface takes sRGB values as they are.
fn to_srgb(linear: vec3f) -> vec3f {
    let low = linear * 12.92;
    let high = 1.055 * pow(linear, vec3f(1.0 / 2.4)) - 0.055;
    return select(high, low, linear <= vec3f(0.0031308));
}
