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

// What a slot is made of: see `shine::Surface`.
struct Shiny {
    tint: vec3f,
    alpha_cutoff: f32,
    strength: f32,
    power: f32,
    even: vec2f,
    has_map: f32,
    finish_strength: f32,
    finish_power: vec2f,
    reflects: vec2f,
    surroundings: f32,
    paint: f32,
    glow: f32,
    pattern: f32,
    repeats: vec2f,
}

@group(1) @binding(0) var<uniform> shiny: Shiny;
// root of the light, sharpness and share of what is under them that is covered, see `paint_core::Layered`
@group(1) @binding(2) var finish_texture: texture_2d<f32>;
@group(1) @binding(3) var strength_texture: texture_2d<f32>;
@group(1) @binding(4) var bump_texture: texture_2d<f32>;
@group(1) @binding(5) var shadow_texture: texture_2d<f32>;
// height and how much is a mirror
@group(1) @binding(6) var detail_texture: texture_2d<f32>;
@group(1) @binding(7) var pattern_texture: texture_2d<f32>;

// Of the height of a finish with full relief, in texels: `shine::DEPTH`, for heights from 1 to 255 of which 128 is level.
const DEPTH: f32 = 2.4 * 255.0 / 127.0;
// How much a mirror reflects straight on, and how much more at the very edge: as the game's own chrome.
const MIRROR: vec2f = vec2f(0.75, 0.25);

// As `surface_fragment`, with the lights and reflections of the material. An approximation: the game's formula is not known.
@fragment
fn shiny_fragment(in: SurfaceVertex) -> @location(0) vec4f {
    let colour = textureSample(texture, texture_sampler, in.uv);
    let finish = textureSample(finish_texture, texture_sampler, in.uv).rgb;
    let map = textureSample(strength_texture, texture_sampler, in.uv).rg;
    let bump = textureSample(bump_texture, texture_sampler, in.uv).rg * 2 - 1;
    let detail = textureSample(detail_texture, texture_sampler, in.uv).rg;
    let texel = 1 / vec2f(textureDimensions(detail_texture));
    let right = textureSample(detail_texture, texture_sampler, in.uv + vec2f(texel.x, 0)).r;
    let left = textureSample(detail_texture, texture_sampler, in.uv - vec2f(texel.x, 0)).r;
    let below = textureSample(detail_texture, texture_sampler, in.uv + vec2f(0, texel.y)).r;
    let above = textureSample(detail_texture, texture_sampler, in.uv - vec2f(0, texel.y)).r;
    let slope = vec2f(right - left, below - above) / 2 * DEPTH;
    let patterns = textureSample(pattern_texture, texture_sampler, in.uv * shiny.repeats).rg;
    let shadow = textureSample(shadow_texture, texture_sampler, in.uv).r;
    let to_eye = normalize(globals.eye.xyz - in.world);
    let level = normalize(in.normal) * sign(dot(in.normal, to_eye));
    let normal = bumped(level, bump, slope, in.world, in.uv);
    if colour.a < shiny.alpha_cutoff {
        discard;
    }

    let own = select(shiny.even, map, shiny.has_map > 0) * (1 - finish.b);
    let strength = shiny.tint * (shiny.strength * own.x + shiny.finish_strength * finish.r * finish.r);
    let powers = shiny.finish_power;
    let power = max(shiny.power * own.y + powers.x * finish.b + (powers.y - powers.x) * finish.g, 1.0);

    let to_light = globals.light.xyz;
    let sun = max(dot(normal, to_light), 0.0);
    // the same as without materials
    let light = mix(0.15, 0.5, normal.y * 0.5 + 0.5) * shadow + 0.5 * sun;
    let highlight = pow(max(dot(normal, normalize(to_light + to_eye)), 0.0), power) * smoothstep(0.0, 0.1, sun);
    let edge = pow(1 - clamp(dot(normal, to_eye), 0.0, 1.0), 5.0);
    let reflects = mix(shiny.reflects, MIRROR, detail.g);
    let reflected = min(strength * (reflects.x + reflects.y * edge), vec3f(1));
    let around = surroundings(reflect(-to_eye, normal), sqrt(2 / (power + 2))) * mix(shiny.surroundings, 1.0, detail.g) * shadow;
    let pattern = select(1.0, 2 * select(patterns.g, patterns.r, shiny.pattern < 1.5), shiny.pattern > 0.5);
    let shown = colour.rgb * (light * shiny.paint * pattern + shiny.glow) + strength * highlight + reflected * around;
    return vec4f(to_srgb(min(shown, vec3f(1))), colour.a);
}

// The normal with that of the bump map and with the slope of the finishes, which are given along the texture to the right and down.
fn bumped(normal: vec3f, map: vec2f, slope: vec2f, world: vec3f, uv: vec2f) -> vec3f {
    let across = dpdx(world);
    let down = dpdy(world);
    let uv_across = dpdx(uv);
    let uv_down = dpdy(uv);
    let facing = sign(dot(cross(across, down), normal));
    // which way each of the two grows on the surface
    let along_u = (cross(down, normal) * uv_across.x + cross(normal, across) * uv_down.x) * facing;
    let along_v = (cross(down, normal) * uv_across.y + cross(normal, across) * uv_down.y) * facing;
    let scale = inverseSqrt(max(max(dot(along_u, along_u), dot(along_v, along_v)), 1e-30));
    let out = max(sqrt(max(1 - dot(map, map), 0.0)), 0.01);
    let bump = map - slope * out;
    return normalize((along_u * bump.x + along_v * bump.y) * scale + normal * out);
}

// A plain sky over plain ground, the less clear the larger `blur` is.
fn surroundings(direction: vec3f, blur: f32) -> vec3f {
    let sky = mix(vec3f(0.48, 0.55, 0.64), vec3f(0.10, 0.22, 0.45), sqrt(clamp(direction.y, 0.0, 1.0)));
    let ground = vec3f(0.11, 0.10, 0.085);
    return mix(ground, sky, smoothstep(-0.02 - blur, 0.02 + blur, direction.y));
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
