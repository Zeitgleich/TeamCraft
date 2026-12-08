//! Runs `compositor.wgsl`: uploads the frame and mask, dispatches the passes and reads the result
//! back. Buffers are kept between frames (the mask history and the last picture's luma live on the
//! GPU) and rebuilt when the frame or mask size changes. The frame comes as I420 (the apps' cameras)
//! or as RGBA (the browser's canvas picture, [`Compositor::apply_rgba`]); what comes back is I420
//! either way, so the browser's picture is converted on the GPU, in the passes that composite it
//! (#1295).

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::{BackgroundEffect, BackgroundImage, BlurStrength, EffectsConfig, EffectsError, SegmentationMask};
use crate::video::{VideoFrame, VideoResolution};

const SHADER: &str = include_str!("compositor.wgsl");
/// The blurred background is computed at this fraction of the frame size.
const BACKGROUND_DOWNSCALE: u32 = 4;
/// The guided filter fits the mask's edge to the picture on a grid of this fraction of the frame
/// size; the composite applies it at the full size.
const GUIDE_DOWNSCALE: u32 = 4;
/// The guided filter's window radius, in guide pixels, at most: its cost grows with the square.
const MAX_GUIDE_RADIUS: u32 = 8;
const WORKGROUP: u32 = 8;

/// The GPU side of the effects.
pub struct Compositor {
  device: wgpu::Device,
  queue: wgpu::Queue,
  layout: wgpu::BindGroupLayout,
  pipelines: Pipelines,
  config: EffectsConfig,
  maybe_buffers: Option<Buffers>,
}

struct Pipelines {
  guide_luma: wgpu::ComputePipeline,
  smooth_mask: wgpu::ComputePipeline,
  guide_mask: wgpu::ComputePipeline,
  guide_coefficients: wgpu::ComputePipeline,
  guide_average: wgpu::ComputePipeline,
  downsample: wgpu::ComputePipeline,
  blur_horizontal: wgpu::ComputePipeline,
  blur_vertical: wgpu::ComputePipeline,
  composite_luma: wgpu::ComputePipeline,
  composite_chroma: wgpu::ComputePipeline,
}

/// Size-dependent GPU state.
struct Buffers {
  key: SizeKey,
  params: wgpu::Buffer,
  frame: wgpu::Buffer,
  mask_in: wgpu::Buffer,
  // Only used through the bind group; kept to own them alongside it.
  _masks: wgpu::Buffer,
  _small: wgpu::Buffer,
  _image: wgpu::Buffer,
  _guide: wgpu::Buffer,
  maybe_image: Option<Arc<BackgroundImage>>,
  output: wgpu::Buffer,
  staging: wgpu::Buffer,
  bind_group: wgpu::BindGroup,
  has_history: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SizeKey {
  width: u32,
  height: u32,
  mask_width: u32,
  mask_height: u32,
  format: InputFormat,
}

/// How the frame comes in (`Params::input_format` in the shader).
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputFormat {
  I420,
  /// One RGBA pixel per four bytes, row by row.
  Rgba,
}

/// A frame to composite.
struct Input<'a> {
  format: InputFormat,
  resolution: VideoResolution,
  timestamp_us: u64,
  data: &'a [u8],
}

/// Mirrors `Params` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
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
  mode: u32,
  radius: u32,
  guide_radius: u32,
  has_history: u32,
  epsilon: f32,
  edge_low: f32,
  edge_high: f32,
  input_format: u32,
  still_weight: f32,
  moving_weight: f32,
  motion_low: f32,
  motion_high: f32,
  light_wrap: f32,
  _padding: u32,
}

impl Compositor {
  /// Opens the default GPU (a software rasterizer counts too, e.g. lavapipe in CI).
  pub async fn new(config: EffectsConfig) -> Result<Self, EffectsError> {
    let instance = wgpu::Instance::default();
    let adapter = instance
      .request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
      })
      .await
      .map_err(|_| EffectsError::NoAdapter)?;
    let (device, queue) = adapter
      .request_device(&wgpu::DeviceDescriptor {
        label: Some("effects"),
        ..Default::default()
      })
      .await
      .map_err(gpu_error)?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
      label: Some("compositor"),
      source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("compositor"),
      entries: &[
        entry(0, wgpu::BufferBindingType::Uniform),
        entry(1, storage(true)),
        entry(2, storage(true)),
        entry(3, storage(false)),
        entry(4, storage(false)),
        entry(5, storage(true)),
        entry(6, storage(false)),
        entry(7, storage(false)),
      ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
      label: Some("compositor"),
      bind_group_layouts: &[Some(&layout)],
      immediate_size: 0,
    });
    let pipeline = |entry_point: &str| {
      device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry_point),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
      })
    };
    let pipelines = Pipelines {
      guide_luma: pipeline("guide_luma"),
      smooth_mask: pipeline("smooth_mask"),
      guide_mask: pipeline("guide_mask"),
      guide_coefficients: pipeline("guide_coefficients"),
      guide_average: pipeline("guide_average"),
      downsample: pipeline("downsample"),
      blur_horizontal: pipeline("blur_horizontal"),
      blur_vertical: pipeline("blur_vertical"),
      composite_luma: pipeline("composite_luma"),
      composite_chroma: pipeline("composite_chroma"),
    };
    Ok(Self {
      device,
      queue,
      layout,
      pipelines,
      config,
      maybe_buffers: None,
    })
  }

  /// Composites `frame` with `effect` behind the person in `mask`. `BackgroundEffect::None`
  /// returns the frame unchanged without touching the GPU.
  pub async fn apply(
    &mut self,
    frame: &VideoFrame,
    mask: &SegmentationMask,
    effect: &BackgroundEffect,
  ) -> Result<VideoFrame, EffectsError> {
    if *effect == BackgroundEffect::None {
      return Ok(frame.clone());
    }
    let input = Input {
      format: InputFormat::I420,
      resolution: frame.resolution(),
      timestamp_us: frame.timestamp_us(),
      data: frame.data(),
    };
    self.run(input, mask, effect).await
  }

  /// Composites an RGBA picture (`width` x `height`, row by row, as a canvas' `getImageData` gives
  /// it) with `effect` behind the person in `mask`, and returns it as I420: the browser's camera
  /// (#1295), whose picture isn't converted on the CPU first that way. `BackgroundEffect::None`
  /// only converts it. The picture must fit the GPU's buffers ([`Self::takes_rgba`]).
  pub async fn apply_rgba(
    &mut self,
    width: u32,
    height: u32,
    rgba: &[u8],
    timestamp_us: u64,
    mask: &SegmentationMask,
    effect: &BackgroundEffect,
  ) -> Result<VideoFrame, EffectsError> {
    let invalid = || EffectsError::InvalidPicture {
      width,
      height,
      bytes: rgba.len(),
    };
    let (Ok(frame_width), Ok(frame_height)) = (u16::try_from(width), u16::try_from(height)) else {
      return Err(invalid());
    };
    if height == 0
      || !height.is_multiple_of(2)
      || rgba.len() as u64 != u64::from(width) * u64::from(height) * 4
    {
      return Err(invalid());
    }
    let input = Input {
      format: InputFormat::Rgba,
      resolution: VideoResolution {
        width: frame_width,
        height: frame_height,
      },
      timestamp_us,
      data: rgba,
    };
    self.run(input, mask, effect).await
  }

  /// Whether an RGBA picture of this size fits the GPU's buffers for [`Self::apply_rgba`] (four
  /// bytes a pixel, not one and a half: 128 MiB by WebGPU's default limits, so beyond 4K); a
  /// larger one goes in as I420, converted on the CPU.
  pub fn takes_rgba(&self, width: u32, height: u32) -> bool {
    let bytes = u64::from(width) * u64::from(height) * 4;
    let limits = self.device.limits();
    bytes <= limits.max_storage_buffer_binding_size && bytes <= limits.max_buffer_size
  }

  async fn run(
    &mut self,
    input: Input<'_>,
    mask: &SegmentationMask,
    effect: &BackgroundEffect,
  ) -> Result<VideoFrame, EffectsError> {
    let (mode, radius) = match effect {
      BackgroundEffect::None => (0, 0),
      BackgroundEffect::Blur(BlurStrength::Light) => (1, 4),
      BackgroundEffect::Blur(BlurStrength::Strong) => (1, 10),
      BackgroundEffect::Image(_) => (2, 0),
    };
    let resolution = input.resolution;
    if !resolution.width.is_multiple_of(8) {
      return Err(EffectsError::UnsupportedWidth(resolution.width));
    }
    let key = SizeKey {
      width: u32::from(resolution.width),
      height: u32::from(resolution.height),
      mask_width: mask.width(),
      mask_height: mask.height(),
      format: input.format,
    };
    self.prepare(key, effect);
    let Some(buffers) = &mut self.maybe_buffers else {
      return Err(EffectsError::Gpu("buffers missing".into()));
    };
    let (image_width, image_height) = match &buffers.maybe_image {
      Some(image) => (image.width(), image.height()),
      None => (1, 1),
    };
    let (small_width, small_height) = small_size(key);
    let (guide_width, guide_height) = guide_size(key);
    let config = &self.config;
    let params = Params {
      width: key.width,
      height: key.height,
      mask_width: key.mask_width,
      mask_height: key.mask_height,
      small_width,
      small_height,
      image_width,
      image_height,
      guide_width,
      guide_height,
      mode,
      radius,
      guide_radius: guide_radius(config.edge_radius_px),
      has_history: u32::from(buffers.has_history),
      epsilon: config.edge_epsilon,
      edge_low: config.edge_low,
      edge_high: config.edge_high,
      input_format: match input.format {
        InputFormat::I420 => 0,
        InputFormat::Rgba => 1,
      },
      still_weight: config.still_weight,
      moving_weight: config.moving_weight,
      motion_low: config.motion_low,
      motion_high: config.motion_high,
      light_wrap: config.light_wrap,
      _padding: 0,
    };
    // Without a background the mask isn't used: its history stays as it is.
    let has_mask = mode != 0;
    buffers.has_history |= has_mask;
    self
      .queue
      .write_buffer(&buffers.params, 0, bytemuck::bytes_of(&params));
    self.queue.write_buffer(&buffers.frame, 0, input.data);
    if has_mask {
      self
        .queue
        .write_buffer(&buffers.mask_in, 0, bytemuck::cast_slice(mask.values()));
    }

    let mut encoder = self
      .device
      .create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("effects"),
      });
    {
      let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("effects"),
        timestamp_writes: None,
      });
      pass.set_bind_group(0, &buffers.bind_group, &[]);
      if has_mask {
        let mask_groups = (groups(key.mask_width), groups(key.mask_height));
        let guide_groups = (groups(guide_width), groups(guide_height));
        let mask_passes = [
          (&self.pipelines.guide_luma, guide_groups),
          (&self.pipelines.smooth_mask, mask_groups),
          (&self.pipelines.guide_mask, guide_groups),
          (&self.pipelines.guide_coefficients, guide_groups),
          (&self.pipelines.guide_average, guide_groups),
        ];
        for (pipeline, (x, y)) in mask_passes {
          pass.set_pipeline(pipeline);
          pass.dispatch_workgroups(x, y, 1);
        }
      }
      if mode == 1 {
        let small_groups = (groups(small_width), groups(small_height));
        for pipeline in [
          &self.pipelines.downsample,
          &self.pipelines.blur_horizontal,
          &self.pipelines.blur_vertical,
        ] {
          pass.set_pipeline(pipeline);
          pass.dispatch_workgroups(small_groups.0, small_groups.1, 1);
        }
      }
      pass.set_pipeline(&self.pipelines.composite_luma);
      pass.dispatch_workgroups(groups(key.width / 4), groups(key.height), 1);
      pass.set_pipeline(&self.pipelines.composite_chroma);
      pass.dispatch_workgroups(groups(key.width / 8), groups(key.height / 2), 1);
    }
    encoder.copy_buffer_to_buffer(&buffers.output, 0, &buffers.staging, 0, buffers.output.size());
    self.queue.submit(Some(encoder.finish()));

    let data = read_back(&self.device, &buffers.staging).await?;
    Ok(VideoFrame::new(resolution, input.timestamp_us, data)?)
  }

  /// (Re)creates the buffers for this size and uploads a changed background image.
  fn prepare(&mut self, key: SizeKey, effect: &BackgroundEffect) {
    let image = match effect {
      BackgroundEffect::Image(image) => Some(Arc::clone(image)),
      _ => None,
    };
    let is_current = self
      .maybe_buffers
      .as_ref()
      .is_some_and(|buffers| buffers.key == key && buffers.maybe_image == image);
    if is_current {
      return;
    }
    // New buffers start empty: the next frame starts the history afresh.
    self.maybe_buffers = Some(self.create_buffers(key, image));
  }

  fn create_buffers(&self, key: SizeKey, maybe_image: Option<Arc<BackgroundImage>>) -> Buffers {
    let device = &self.device;
    let frame_bytes = u64::from(key.width) * u64::from(key.height) * 3 / 2;
    let input_bytes = match key.format {
      InputFormat::I420 => frame_bytes,
      InputFormat::Rgba => u64::from(key.width) * u64::from(key.height) * 4,
    };
    let mask_values = u64::from(key.mask_width) * u64::from(key.mask_height);
    let (small_width, small_height) = small_size(key);
    let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
      device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage,
        mapped_at_creation: false,
      })
    };
    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    let params = buffer(
      "params",
      std::mem::size_of::<Params>() as u64,
      wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    );
    let frame = buffer("frame", input_bytes, storage);
    let mask_in = buffer("mask_in", mask_values * 4, storage);
    let masks = buffer("masks", mask_values * 4, wgpu::BufferUsages::STORAGE);
    let (guide_width, guide_height) = guide_size(key);
    let guide = buffer(
      "guide",
      u64::from(guide_width) * u64::from(guide_height) * 16 * 3,
      wgpu::BufferUsages::STORAGE,
    );
    let small = buffer(
      "small",
      u64::from(small_width) * u64::from(small_height) * 16 * 2,
      wgpu::BufferUsages::STORAGE,
    );
    let image_bytes: &[u8] = match &maybe_image {
      Some(image) => image.rgba(),
      None => &[0; 4],
    };
    let image = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("image"),
      contents: image_bytes,
      usage: wgpu::BufferUsages::STORAGE,
    });
    let output = buffer(
      "output",
      frame_bytes,
      wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    let staging = buffer(
      "staging",
      frame_bytes,
      wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("compositor"),
      layout: &self.layout,
      entries: &[
        binding(0, &params),
        binding(1, &frame),
        binding(2, &mask_in),
        binding(3, &masks),
        binding(4, &small),
        binding(5, &image),
        binding(6, &output),
        binding(7, &guide),
      ],
    });
    Buffers {
      key,
      params,
      frame,
      mask_in,
      _masks: masks,
      _small: small,
      _image: image,
      _guide: guide,
      maybe_image,
      output,
      staging,
      bind_group,
      has_history: false,
    }
  }
}

/// Maps the staging buffer and copies it out. Native waits on the device; browsers resolve the
/// mapping on their own event loop.
async fn read_back(device: &wgpu::Device, staging: &wgpu::Buffer) -> Result<Vec<u8>, EffectsError> {
  let slice = staging.slice(..);
  let (mapped, mapped_rx) = futures_channel::oneshot::channel();
  slice.map_async(wgpu::MapMode::Read, move |result| {
    // The receiver only goes away when the caller stopped waiting.
    let _ = mapped.send(result);
  });
  #[cfg(not(target_arch = "wasm32"))]
  device
    .poll(wgpu::PollType::wait_indefinitely())
    .map_err(gpu_error)?;
  #[cfg(target_arch = "wasm32")]
  let _ = device;
  mapped_rx
    .await
    .map_err(|_| EffectsError::Gpu("read-back cancelled".into()))?
    .map_err(gpu_error)?;
  let data = slice.get_mapped_range().map_err(gpu_error)?.to_vec();
  staging.unmap();
  Ok(data)
}

fn small_size(key: SizeKey) -> (u32, u32) {
  (
    (key.width / BACKGROUND_DOWNSCALE).max(1),
    (key.height / BACKGROUND_DOWNSCALE).max(1),
  )
}

fn guide_size(key: SizeKey) -> (u32, u32) {
  (
    (key.width / GUIDE_DOWNSCALE).max(1),
    (key.height / GUIDE_DOWNSCALE).max(1),
  )
}

/// The guided filter's window radius on the guide grid for a radius in frame pixels.
fn guide_radius(edge_radius_px: u32) -> u32 {
  ((edge_radius_px + GUIDE_DOWNSCALE / 2) / GUIDE_DOWNSCALE).clamp(1, MAX_GUIDE_RADIUS)
}

fn groups(size: u32) -> u32 {
  size.div_ceil(WORKGROUP)
}

fn storage(read_only: bool) -> wgpu::BufferBindingType {
  wgpu::BufferBindingType::Storage { read_only }
}

fn entry(index: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
  wgpu::BindGroupLayoutEntry {
    binding: index,
    visibility: wgpu::ShaderStages::COMPUTE,
    ty: wgpu::BindingType::Buffer {
      ty,
      has_dynamic_offset: false,
      min_binding_size: None,
    },
    count: None,
  }
}

fn binding(index: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
  wgpu::BindGroupEntry {
    binding: index,
    resource: buffer.as_entire_binding(),
  }
}

fn gpu_error(error: impl std::fmt::Display) -> EffectsError {
  EffectsError::Gpu(error.to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_edge_radius_is_converted_to_guide_pixels_within_bounds() {
    assert_eq!(guide_radius(12), 3);
    assert_eq!(guide_radius(0), 1, "at least one");
    assert_eq!(guide_radius(1_000), MAX_GUIDE_RADIUS);
  }
}
