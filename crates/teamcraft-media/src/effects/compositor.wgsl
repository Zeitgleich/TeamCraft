// Background effects on I420 frames (PLAN.md §8): the person's mask smoothed over time, its edge
// refined against the picture, a blurred or replaced background, composited and written back as
// I420. Compute passes over storage buffers only, so the same shader runs on Vulkan, Metal, D3D12
// and in browsers (WebGPU).
//
// The mask (256x144 from the segmenter) is far coarser than the frame. Its edge is placed with a
// fast guided filter (He and Sun, 2015) on the frame's luma: on a grid of a quarter of the frame
// size, each pixel gets a linear model `alpha = a * luma + b` fitted to the mask in a window
// around it; the composite applies the averaged models to the full-resolution luma, so the edge
// follows hair and shoulders in the picture, not the mask's grid (#2701). Over time, the mask is
// smoothed where the picture stands still and follows at once where it moves, so a still person's
// edge doesn't wobble and a moving one doesn't trail. As in video calls elsewhere, the blurred
// background leaves the person out (no coloured halo of the person in it), and the background's
// light wraps a little over the person's edge, so the edge reads as one picture, not a cut-out.
//
// The input frame is I420, or RGBA (the browser's canvas picture, #1295): the output is I420
// either way, so the conversion to I420 happens here, on the GPU, in the composite passes. With no
// background (mode 0) those passes only convert.
//
// Colours are BT.601 limited range, like the encoders. The frame width must be a multiple of 8
// (four packed chroma bytes per invocation).

struct Params {
  width: u32,
  height: u32,
  mask_width: u32,
  mask_height: u32,
  small_width: u32,
  small_height: u32,
  image_width: u32,
  image_height: u32,
  guide_width: u32,
  guide_height: u32,
  // 0: no background (the frame as it is), 1: blur, 2: background image.
  mode: u32,
  // Background blur radius in small-buffer pixels.
  radius: u32,
  // Guided filter window radius in guide pixels.
  guide_radius: u32,
  // 0 on the first frame: no history to smooth with, no previous picture to compare.
  has_history: u32,
  // Guided filter regularization: luma variance below it counts as flat (no edge to follow).
  epsilon: f32,
  edge_low: f32,
  edge_high: f32,
  // 0: the frame is I420, 1: RGBA.
  input_format: u32,
  // Weight of the new mask against the history where the picture stands still and where it moves.
  still_weight: f32,
  moving_weight: f32,
  // Luma change (0..1) between frames from which the picture counts as moving, partly and fully.
  motion_low: f32,
  motion_high: f32,
  // How much of the background shows through the person's edge (light wrapping).
  light_wrap: f32,
  _padding: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
// The input frame: I420 bytes packed four to a word, or one RGBA pixel per word.
@group(0) @binding(1) var<storage, read> frame: array<u32>;
// The segmenter's person probability, mask_width x mask_height.
@group(0) @binding(2) var<storage, read> mask_in: array<f32>;
// The mask smoothed over time, mask_width x mask_height.
@group(0) @binding(3) var<storage, read_write> masks: array<f32>;
// Two small_width x small_height RGB sections for the blurred background.
@group(0) @binding(4) var<storage, read_write> small: array<vec4<f32>>;
// The background image, RGBA8 packed.
@group(0) @binding(5) var<storage, read> image: array<u32>;
// The output frame, I420 bytes packed four to a word.
@group(0) @binding(6) var<storage, read_write> output: array<u32>;
// Three guide_width x guide_height sections: 0 (luma, its change since the last frame, the mask
// at this pixel), 1 the guided filter's (a, b), 2 those averaged over the window.
@group(0) @binding(7) var<storage, read_write> guide: array<vec4<f32>>;

fn small_size() -> u32 {
  return params.small_width * params.small_height;
}

fn guide_size() -> u32 {
  return params.guide_width * params.guide_height;
}

fn gaussian(offset: f32, radius: u32) -> f32 {
  let sigma = max(f32(radius) * 0.5, 0.5);
  return exp(-offset * offset / (2.0 * sigma * sigma));
}

// Luma (0..1) of an RGB colour (0..255).
fn luma_unit(rgb: vec3<f32>) -> f32 {
  return dot(rgb, vec3<f32>(0.299, 0.587, 0.114)) / 255.0;
}

// ---- Mask ---------------------------------------------------------------------------------

// The frame's luma on the guide grid (a box average), and how much it changed since the last
// frame.
@compute @workgroup_size(8, 8)
fn guide_luma(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.guide_width || id.y >= params.guide_height) {
    return;
  }
  let step_x = max(params.width / params.guide_width, 1u);
  let step_y = max(params.height / params.guide_height, 1u);
  var sum = 0.0;
  for (var dy = 0u; dy < step_y; dy++) {
    for (var dx = 0u; dx < step_x; dx++) {
      sum += luma_unit(frame_rgb(id.x * step_x + dx, id.y * step_y + dy));
    }
  }
  let luma = sum / f32(step_x * step_y);
  let index = id.y * params.guide_width + id.x;
  var motion = 1.0;
  if (params.has_history != 0u) {
    motion = abs(luma - guide[index].x);
  }
  guide[index] = vec4<f32>(luma, motion, 0.0, 0.0);
}

// The largest luma change on the guide grid around a mask pixel.
fn motion_near(x: u32, y: u32) -> f32 {
  let centre = vec2<i32>(
    i32((f32(x) + 0.5) * f32(params.guide_width) / f32(params.mask_width)),
    i32((f32(y) + 0.5) * f32(params.guide_height) / f32(params.mask_height)),
  );
  let limit = vec2<i32>(i32(params.guide_width) - 1, i32(params.guide_height) - 1);
  var motion = 0.0;
  for (var dy = -1; dy <= 1; dy++) {
    for (var dx = -1; dx <= 1; dx++) {
      let point = clamp(centre + vec2<i32>(dx, dy), vec2<i32>(0), limit);
      motion = max(motion, guide[u32(point.y) * params.guide_width + u32(point.x)].y);
    }
  }
  return motion;
}

// The new mask blended into the history: slowly where the picture stands still (the segmenter's
// jitter averages out), at once where it moves (no trail).
@compute @workgroup_size(8, 8)
fn smooth_mask(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.mask_width || id.y >= params.mask_height) {
    return;
  }
  let index = id.y * params.mask_width + id.x;
  let current = clamp(mask_in[index], 0.0, 1.0);
  if (params.has_history == 0u) {
    masks[index] = current;
    return;
  }
  let moving = smoothstep(params.motion_low, params.motion_high, motion_near(id.x, id.y));
  let weight = mix(params.still_weight, params.moving_weight, moving);
  masks[index] = mix(masks[index], current, weight);
}

// Bilinear sample of the smoothed mask at a position in mask pixels.
fn mask_at(position: vec2<f32>) -> f32 {
  let base = vec2<i32>(floor(position));
  let fraction = position - floor(position);
  let limit = vec2<i32>(i32(params.mask_width) - 1, i32(params.mask_height) - 1);
  var values: array<f32, 4>;
  for (var corner = 0u; corner < 4u; corner++) {
    let point = clamp(base + vec2<i32>(i32(corner & 1u), i32(corner >> 1u)), vec2<i32>(0), limit);
    values[corner] = masks[u32(point.y) * params.mask_width + u32(point.x)];
  }
  return mix(mix(values[0], values[1], fraction.x), mix(values[2], values[3], fraction.x), fraction.y);
}

// The smoothed mask on the guide grid.
@compute @workgroup_size(8, 8)
fn guide_mask(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.guide_width || id.y >= params.guide_height) {
    return;
  }
  let position = vec2<f32>(
    (f32(id.x) + 0.5) * f32(params.mask_width) / f32(params.guide_width) - 0.5,
    (f32(id.y) + 0.5) * f32(params.mask_height) / f32(params.guide_height) - 0.5,
  );
  let index = id.y * params.guide_width + id.x;
  guide[index].z = mask_at(position);
}

// The guided filter's linear model per guide pixel: over the window, the mask as `a * luma + b`
// by least squares. Where the luma is flat, `a` is about 0 and `b` the mask's average; across an
// edge in the picture, the model follows that edge.
@compute @workgroup_size(8, 8)
fn guide_coefficients(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.guide_width || id.y >= params.guide_height) {
    return;
  }
  let radius = i32(params.guide_radius);
  let limit = vec2<i32>(i32(params.guide_width) - 1, i32(params.guide_height) - 1);
  var sums = vec4<f32>(0.0);
  for (var dy = -radius; dy <= radius; dy++) {
    for (var dx = -radius; dx <= radius; dx++) {
      let point = clamp(vec2<i32>(id.xy) + vec2<i32>(dx, dy), vec2<i32>(0), limit);
      let texel = guide[u32(point.y) * params.guide_width + u32(point.x)];
      let luma = texel.x;
      let person = texel.z;
      sums += vec4<f32>(luma, person, luma * person, luma * luma);
    }
  }
  let means = sums / f32((2 * radius + 1) * (2 * radius + 1));
  let variance = max(means.w - means.x * means.x, 0.0);
  let covariance = means.z - means.x * means.y;
  let a = covariance / (variance + params.epsilon);
  let b = means.y - a * means.x;
  guide[guide_size() + id.y * params.guide_width + id.x] = vec4<f32>(a, b, 0.0, 0.0);
}

// The models averaged over the window, so neighbouring pixels agree.
@compute @workgroup_size(8, 8)
fn guide_average(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.guide_width || id.y >= params.guide_height) {
    return;
  }
  let radius = i32(params.guide_radius);
  let limit = vec2<i32>(i32(params.guide_width) - 1, i32(params.guide_height) - 1);
  var sum = vec4<f32>(0.0);
  for (var dy = -radius; dy <= radius; dy++) {
    for (var dx = -radius; dx <= radius; dx++) {
      let point = clamp(vec2<i32>(id.xy) + vec2<i32>(dx, dy), vec2<i32>(0), limit);
      sum += guide[guide_size() + u32(point.y) * params.guide_width + u32(point.x)];
    }
  }
  guide[2u * guide_size() + id.y * params.guide_width + id.x] =
    sum / f32((2 * radius + 1) * (2 * radius + 1));
}

// ---- Background blur ------------------------------------------------------------------------

fn frame_byte(index: u32) -> f32 {
  return f32((frame[index >> 2u] >> ((index & 3u) * 8u)) & 0xffu);
}

fn frame_rgb(x: u32, y: u32) -> vec3<f32> {
  if (params.input_format == 1u) {
    return unpack4x8unorm(frame[y * params.width + x]).rgb * 255.0;
  }
  let width = params.width;
  let luma_size = width * params.height;
  let chroma_index = (y / 2u) * (width / 2u) + x / 2u;
  let luma = frame_byte(y * width + x) - 16.0;
  let u = frame_byte(luma_size + chroma_index) - 128.0;
  let v = frame_byte(luma_size + luma_size / 4u + chroma_index) - 128.0;
  return clamp(
    vec3<f32>(
      1.164 * luma + 1.596 * v,
      1.164 * luma - 0.392 * u - 0.813 * v,
      1.164 * luma + 2.017 * u,
    ),
    vec3<f32>(0.0),
    vec3<f32>(255.0),
  );
}

// Box-filters the frame into the small buffer (section 0), weighted by how much each pixel is
// background (in `w`): the blur then spreads the background, not the person.
@compute @workgroup_size(8, 8)
fn downsample(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.small_width || id.y >= params.small_height) {
    return;
  }
  let step_x = params.width / params.small_width;
  let step_y = params.height / params.small_height;
  var sum = vec3<f32>(0.0);
  for (var dy = 0u; dy < step_y; dy++) {
    for (var dx = 0u; dx < step_x; dx++) {
      sum += frame_rgb(id.x * step_x + dx, id.y * step_y + dy);
    }
  }
  let position = vec2<f32>(
    (f32(id.x) + 0.5) * f32(params.mask_width) / f32(params.small_width) - 0.5,
    (f32(id.y) + 0.5) * f32(params.mask_height) / f32(params.small_height) - 0.5,
  );
  // Never quite 0: where only the person is around, the blur shows the person rather than nothing.
  let weight = max(1.0 - mask_at(position), 0.01);
  small[id.y * params.small_width + id.x] = vec4<f32>(sum / f32(step_x * step_y) * weight, weight);
}

@compute @workgroup_size(8, 8)
fn blur_horizontal(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.small_width || id.y >= params.small_height) {
    return;
  }
  let radius = i32(params.radius);
  var sum = vec4<f32>(0.0);
  var weights = 0.0;
  for (var offset = -radius; offset <= radius; offset++) {
    let x = clamp(i32(id.x) + offset, 0, i32(params.small_width) - 1);
    let weight = gaussian(f32(offset), params.radius);
    sum += small[id.y * params.small_width + u32(x)] * weight;
    weights += weight;
  }
  small[small_size() + id.y * params.small_width + id.x] = sum / weights;
}

@compute @workgroup_size(8, 8)
fn blur_vertical(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.small_width || id.y >= params.small_height) {
    return;
  }
  let radius = i32(params.radius);
  var sum = vec4<f32>(0.0);
  var weights = 0.0;
  for (var offset = -radius; offset <= radius; offset++) {
    let y = clamp(i32(id.y) + offset, 0, i32(params.small_height) - 1);
    let weight = gaussian(f32(offset), params.radius);
    sum += small[small_size() + u32(y) * params.small_width + id.x] * weight;
    weights += weight;
  }
  small[id.y * params.small_width + id.x] = sum / weights;
}

// ---- Composite ------------------------------------------------------------------------------

// The person's share at a frame pixel of colour `rgb`: the averaged models, sampled bilinearly
// from the guide grid, applied to the pixel's own luma, then the edge mapping.
fn person_at(x: u32, y: u32, rgb: vec3<f32>) -> f32 {
  let position = vec2<f32>(
    (f32(x) + 0.5) * f32(params.guide_width) / f32(params.width) - 0.5,
    (f32(y) + 0.5) * f32(params.guide_height) / f32(params.height) - 0.5,
  );
  let base = vec2<i32>(floor(position));
  let fraction = position - floor(position);
  let limit = vec2<i32>(i32(params.guide_width) - 1, i32(params.guide_height) - 1);
  let offset = 2u * guide_size();
  var values: array<vec2<f32>, 4>;
  for (var corner = 0u; corner < 4u; corner++) {
    let point = clamp(base + vec2<i32>(i32(corner & 1u), i32(corner >> 1u)), vec2<i32>(0), limit);
    values[corner] = guide[offset + u32(point.y) * params.guide_width + u32(point.x)].xy;
  }
  let model = mix(mix(values[0], values[1], fraction.x), mix(values[2], values[3], fraction.x), fraction.y);
  let person = clamp(model.x * luma_unit(rgb) + model.y, 0.0, 1.0);
  return smoothstep(params.edge_low, params.edge_high, person);
}

fn blurred_at(x: u32, y: u32) -> vec3<f32> {
  let position = vec2<f32>(
    (f32(x) + 0.5) * f32(params.small_width) / f32(params.width) - 0.5,
    (f32(y) + 0.5) * f32(params.small_height) / f32(params.height) - 0.5,
  );
  let base = vec2<i32>(floor(position));
  let fraction = position - floor(position);
  let limit = vec2<i32>(i32(params.small_width) - 1, i32(params.small_height) - 1);
  var values: array<vec3<f32>, 4>;
  for (var corner = 0u; corner < 4u; corner++) {
    let point = clamp(base + vec2<i32>(i32(corner & 1u), i32(corner >> 1u)), vec2<i32>(0), limit);
    let value = small[u32(point.y) * params.small_width + u32(point.x)];
    values[corner] = value.rgb / max(value.w, 0.0001);
  }
  return mix(mix(values[0], values[1], fraction.x), mix(values[2], values[3], fraction.x), fraction.y);
}

// The background image scaled to cover the frame (cropped, aspect kept), nearest sample.
fn image_at(x: u32, y: u32) -> vec3<f32> {
  let scale = max(
    f32(params.width) / f32(params.image_width),
    f32(params.height) / f32(params.image_height),
  );
  let source = vec2<f32>(
    (f32(x) + 0.5 - f32(params.width) * 0.5) / scale + f32(params.image_width) * 0.5,
    (f32(y) + 0.5 - f32(params.height) * 0.5) / scale + f32(params.image_height) * 0.5,
  );
  let point = clamp(
    vec2<u32>(source),
    vec2<u32>(0u),
    vec2<u32>(params.image_width - 1u, params.image_height - 1u),
  );
  return unpack4x8unorm(image[point.y * params.image_width + point.x]).rgb * 255.0;
}

fn composited(x: u32, y: u32) -> vec3<f32> {
  if (params.mode == 0u) {
    return frame_rgb(x, y);
  }
  var background: vec3<f32>;
  if (params.mode == 2u) {
    background = image_at(x, y);
  } else {
    background = blurred_at(x, y);
  }
  let rgb = frame_rgb(x, y);
  return mix(background, rgb, person_at(x, y, rgb) * wrapped(x, y));
}

// The light wrapping: 1 inside the person, less towards the edge of the (soft, coarse) mask.
fn wrapped(x: u32, y: u32) -> f32 {
  let position = vec2<f32>(
    (f32(x) + 0.5) * f32(params.mask_width) / f32(params.width) - 0.5,
    (f32(y) + 0.5) * f32(params.mask_height) / f32(params.height) - 0.5,
  );
  return 1.0 - params.light_wrap * (1.0 - mask_at(position));
}

fn to_byte(value: f32) -> u32 {
  return u32(clamp(round(value), 0.0, 255.0));
}

fn luma_of(rgb: vec3<f32>) -> f32 {
  return 0.257 * rgb.r + 0.504 * rgb.g + 0.098 * rgb.b + 16.0;
}

// Four horizontal pixels per invocation, packed into one output word.
@compute @workgroup_size(8, 8)
fn composite_luma(@builtin(global_invocation_id) id: vec3<u32>) {
  let x0 = id.x * 4u;
  if (x0 >= params.width || id.y >= params.height) {
    return;
  }
  var word = 0u;
  for (var i = 0u; i < 4u; i++) {
    word |= to_byte(luma_of(composited(x0 + i, id.y))) << (i * 8u);
  }
  output[(id.y * params.width + x0) / 4u] = word;
}

// Four horizontal chroma samples (an 8x2 pixel block) per invocation, into the U and V planes.
@compute @workgroup_size(8, 8)
fn composite_chroma(@builtin(global_invocation_id) id: vec3<u32>) {
  let chroma_width = params.width / 2u;
  let cx0 = id.x * 4u;
  if (cx0 >= chroma_width || id.y >= params.height / 2u) {
    return;
  }
  var u_word = 0u;
  var v_word = 0u;
  for (var i = 0u; i < 4u; i++) {
    let x = (cx0 + i) * 2u;
    let y = id.y * 2u;
    let rgb = (composited(x, y) + composited(x + 1u, y) + composited(x, y + 1u) + composited(x + 1u, y + 1u)) * 0.25;
    let u = -0.148 * rgb.r - 0.291 * rgb.g + 0.439 * rgb.b + 128.0;
    let v = 0.439 * rgb.r - 0.368 * rgb.g - 0.071 * rgb.b + 128.0;
    u_word |= to_byte(u) << (i * 8u);
    v_word |= to_byte(v) << (i * 8u);
  }
  let luma_size = params.width * params.height;
  let offset = id.y * chroma_width + cx0;
  output[(luma_size + offset) / 4u] = u_word;
  output[(luma_size + luma_size / 4u + offset) / 4u] = v_word;
}
