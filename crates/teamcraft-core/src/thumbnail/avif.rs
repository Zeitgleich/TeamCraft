//! AVIF for the native [`super::PictureCodec`] (#2588): the `image` crate reads no AVIF without a C
//! library, and a platform without its own AVIF decoder (Android before 12) would show a file card.
//!
//! Adapted from immich's AVIF decoder (immich-app/immich#32809, AGPL-3.0,
//! `native/crates/codecs/src/avif.rs`): the container through `mp4parse`, the AV1 pictures through
//! `rav1d`, YUV to RGB through `yuv`, and its orientation table and alpha handling. Unlike it: no
//! `unsafe` (the properties `mp4parse` hands out only as raw pointers are read by
//! [`ItemProperties`] here), no ICC profiles (the other formats' thumbnails ignore them too), and HDR
//! (PQ, HLG) tone-mapped to sRGB by a small curve ([`ToneMap`]) instead of colour-managed profiles.
//!
//! Untrusted input: the size comes from the header and is checked against the pixel limit before
//! anything is decoded, the decoder enforces the same limit on the frames themselves, and the decode
//! runs on its own thread, so a panic in the decoder is a picture without a thumbnail, not a crash.
//! Grids, layered pictures and image sequences (animated AVIF) are `None`: the platform's fallback
//! stays.

use std::borrow::Cow;
use std::ops::Range;
use std::thread;

use image::metadata::Orientation;
use image::{DynamicImage, GrayAlphaImage, GrayImage, RgbImage, RgbaImage};
use mp4parse::{Feature, ParseStrictness};
use rav1d::pixel::YUVRange;
use rav1d::{Decoder, Picture, PixelLayout, PlanarImageComponent, Rav1dError, Settings};
use yuv::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

/// Stack of the decode thread: rav1d decodes on the caller's thread and needs more than a small
/// worker thread has (immich saw it overflow on Android).
const DECODER_STACK_BYTES: usize = 16 * 1024 * 1024;
/// Rows converted at a time from 10- and 12-bit pictures, through a 16-bit buffer this high.
const BAND_ROWS: usize = 64;
/// Pictures taken from the decoder for one item at most: a still item has one.
const MAX_PICTURES: usize = 16;
/// Properties of the file read at most: real files have a dozen.
const MAX_PROPERTIES: usize = 1024;
/// Container features that make the picture something else than its primary item's AV1 frame.
const UNSUPPORTED: [Feature; 6] = [
  Feature::Grid,
  Feature::A1lx,
  Feature::A1op,
  Feature::Lsel,
  Feature::Clap,
  Feature::Ipro,
];
/// Brightness of SDR white in nits (ITU-R BT.2408): HDR pictures are scaled so it is 1.0.
const SDR_WHITE_NITS: f32 = 203.0;
/// The brightest an HDR picture is taken to be: the usual mastering peak; brighter clips.
const HDR_PEAK_NITS: f32 = 1000.0;
/// Steps of the table from linear light to sRGB.
const SRGB_STEPS: usize = 4096;

/// Whether `bytes` start with a file type box naming an AVIF brand (`avis`: image sequences).
pub(super) fn is_avif(bytes: &[u8]) -> bool {
  let Some(size) = bytes
    .first_chunk::<4>()
    .map(|size| u32::from_be_bytes(*size) as usize)
  else {
    return false;
  };
  bytes.get(4..8) == Some(b"ftyp")
    && bytes.get(8..size.min(bytes.len())).is_some_and(|brands| {
      // The second field is the minor version.
      brands
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .any(|(index, brand)| index != 1 && matches!(brand, b"avif" | b"avis"))
    })
}

/// Width and height of the primary picture from its header, turned upright.
pub(super) fn upright_size(bytes: &[u8]) -> Option<(u32, u32)> {
  let properties = ItemProperties::read(bytes)?;
  let (width, height) = properties
    .size
    .filter(|&(width, height)| width > 0 && height > 0)?;
  Some(if properties.quarter_turns % 2 == 1 {
    (height, width)
  } else {
    (width, height)
  })
}

/// The primary picture decoded and turned upright, if its header is within `max_pixels`.
pub(super) fn decode_upright(bytes: &[u8], max_pixels: u64) -> Option<DynamicImage> {
  let properties = ItemProperties::read(bytes)?;
  let (width, height) = properties.size?;
  if width == 0 || height == 0 || u64::from(width) * u64::from(height) > max_pixels {
    return None;
  }
  let decoded = thread::scope(|scope| {
    thread::Builder::new()
      .name("avif-decode".to_owned())
      .stack_size(DECODER_STACK_BYTES)
      .spawn_scoped(scope, || decode(bytes, max_pixels, &properties))
      .ok()
      .map(|decoding| decoding.join())
  });
  match decoded {
    Some(Ok(image)) => image,
    Some(Err(_)) => {
      tracing::warn!("the AVIF decoder panicked; the picture has no thumbnail");
      None
    },
    None => None,
  }
}

/// [`decode_upright`] on the decode thread.
fn decode(bytes: &[u8], max_pixels: u64, properties: &ItemProperties) -> Option<DynamicImage> {
  let container = mp4parse::read_avif(&mut &*bytes, ParseStrictness::Normal).ok()?;
  if container.sequence.is_some()
    || UNSUPPORTED
      .iter()
      .any(|&feature| container.unsupported_features.contains(feature))
  {
    return None;
  }
  // The header may lie about the size; the decoder holds the frames to the limit too.
  let frame_size_limit = u32::try_from(max_pixels).unwrap_or(u32::MAX);
  let color = decode_picture(container.primary_item_coded_data()?, frame_size_limit)?;
  let alpha = match container.alpha_item_coded_data() {
    Some(item) => Some(decode_picture(item, frame_size_limit)?),
    None => None,
  };
  let is_premultiplied = container.premultiplied_alpha;
  // The container holds a copy of the file.
  drop(container);
  if alpha
    .as_ref()
    .is_some_and(|alpha| (alpha.width(), alpha.height()) != (color.width(), color.height()))
  {
    return None;
  }
  let colour = Colour::of(properties.maybe_nclx, &color)?;
  let mut image = to_image(&color, alpha.as_ref(), colour, is_premultiplied)?;
  image.apply_orientation(properties.orientation());
  Some(image)
}

/// The picture of one AV1 item.
fn decode_picture(item: &[u8], frame_size_limit: u32) -> Option<Picture> {
  // rav1d takes empty data for a caller's bug.
  if item.is_empty() {
    return None;
  }
  let mut settings = Settings::new();
  // One thread: the frame is decoded on the decode thread, whose panics are caught; a worker's
  // panic would leave it waiting. One frame context, which has the frame once its data is in (the
  // abort of memorysafety/rav1d#1497 on errors with one context is fixed in 1.1.1).
  settings.set_n_threads(1);
  settings.set_max_frame_delay(1);
  // A scalable picture comes back as its top layer alone.
  settings.set_all_layers(false);
  settings.set_frame_size_limit(frame_size_limit);
  let mut decoder = Decoder::with_settings(&settings).ok()?;
  let mut maybe_picture = None;
  let mut sent = decoder.send_data(item.into(), None, None, None);
  for _ in 0..MAX_PICTURES {
    match sent {
      Err(Rav1dError::TryAgain) => {
        maybe_picture = decoder.get_picture().ok().or(maybe_picture);
        sent = decoder.send_pending_data();
      },
      _ => break,
    }
  }
  sent.ok()?;
  for _ in 0..MAX_PICTURES {
    match decoder.get_picture() {
      Ok(picture) => maybe_picture = Some(picture),
      Err(_) => break,
    }
  }
  maybe_picture
}

/// RGB, or gray, pixels of the decoded pictures, alpha straight.
fn to_image(
  color: &Picture,
  alpha: Option<&Picture>,
  colour: Colour,
  is_premultiplied: bool,
) -> Option<DynamicImage> {
  let (width, height) = (color.width(), color.height());
  let is_gray = color.pixel_layout() == PixelLayout::I400;
  let channels = usize::from(if is_gray { 1u8 } else { 3 }) + usize::from(alpha.is_some());
  let pixels = (width as usize).checked_mul(height as usize)?;
  let mut samples = vec![0u8; pixels.checked_mul(channels)?];
  let tone_map = (color.bit_depth() > 8)
    .then(|| ToneMap::new(color.bit_depth(), colour))
    .flatten();
  if is_gray {
    write_gray(color, colour.range, tone_map.as_ref(), &mut samples, channels)?;
  } else if color.bit_depth() > 8 {
    write_deep_rgb(color, colour, tone_map.as_ref(), &mut samples, channels)?;
  } else {
    write_rgb(color, colour, &mut samples, channels)?;
  }
  if let Some(alpha) = alpha {
    write_alpha(alpha, &mut samples, channels, is_premultiplied)?;
  }
  Some(match (is_gray, alpha.is_some()) {
    (true, false) => DynamicImage::ImageLuma8(GrayImage::from_raw(width, height, samples)?),
    (true, true) => DynamicImage::ImageLumaA8(GrayAlphaImage::from_raw(width, height, samples)?),
    (false, false) => DynamicImage::ImageRgb8(RgbImage::from_raw(width, height, samples)?),
    (false, true) => DynamicImage::ImageRgba8(RgbaImage::from_raw(width, height, samples)?),
  })
}

/// 8-bit YUV (or GBR) to 8-bit RGB, into the first three of each pixel's `channels`.
fn write_rgb(picture: &Picture, colour: Colour, out: &mut [u8], channels: usize) -> Option<()> {
  let rows = 0..picture.height() as usize;
  let (y_plane, y_stride) = plane8(picture, PlanarImageComponent::Y, &rows)?;
  let (u_plane, u_stride) = plane8(picture, PlanarImageComponent::U, &rows)?;
  let (v_plane, v_stride) = plane8(picture, PlanarImageComponent::V, &rows)?;
  let image = YuvPlanarImage {
    y_plane,
    y_stride,
    u_plane,
    u_stride,
    v_plane,
    v_stride,
    width: picture.width(),
    height: picture.height(),
  };
  let stride = picture.width() * u32::try_from(channels).ok()?;
  let range = colour.range;
  let has_alpha = channels == 4;
  match (picture.pixel_layout(), colour.maybe_matrix, has_alpha) {
    (PixelLayout::I420, Some(matrix), false) => yuv::yuv420_to_rgb(&image, out, stride, range, matrix),
    (PixelLayout::I420, Some(matrix), true) => yuv::yuv420_to_rgba(&image, out, stride, range, matrix),
    (PixelLayout::I422, Some(matrix), false) => yuv::yuv422_to_rgb(&image, out, stride, range, matrix),
    (PixelLayout::I422, Some(matrix), true) => yuv::yuv422_to_rgba(&image, out, stride, range, matrix),
    (PixelLayout::I444, Some(matrix), false) => yuv::yuv444_to_rgb(&image, out, stride, range, matrix),
    (PixelLayout::I444, Some(matrix), true) => yuv::yuv444_to_rgba(&image, out, stride, range, matrix),
    (PixelLayout::I444, None, false) => yuv::gbr_to_rgb(&image, out, stride, range),
    (PixelLayout::I444, None, true) => yuv::gbr_to_rgba(&image, out, stride, range),
    _ => return None,
  }
  .ok()
}

/// 10- or 12-bit YUV (or GBR) to 8-bit RGB, a band of rows at a time through 16-bit RGB: narrowed,
/// or tone-mapped when the picture is HDR.
fn write_deep_rgb(
  picture: &Picture,
  colour: Colour,
  tone_map: Option<&ToneMap>,
  out: &mut [u8],
  channels: usize,
) -> Option<()> {
  let (width, height) = (picture.width() as usize, picture.height() as usize);
  let depth = picture.bit_depth();
  let max = (1u16 << depth) - 1;
  let narrowed: Vec<u8> = (0..=u32::from(max))
    .map(|code| ((code * 255 + u32::from(max) / 2) / u32::from(max)) as u8)
    .collect();
  let (y_all, y_stride) = plane16(picture, PlanarImageComponent::Y)?;
  let (u_all, u_stride) = plane16(picture, PlanarImageComponent::U)?;
  let (v_all, v_stride) = plane16(picture, PlanarImageComponent::V)?;
  let mut wide = vec![0u16; width * 3 * BAND_ROWS.min(height)];
  for start in (0..height).step_by(BAND_ROWS) {
    let rows = start..(start + BAND_ROWS).min(height);
    let chroma = chroma_rows(picture.pixel_layout(), &rows);
    let image = YuvPlanarImage {
      y_plane: rows_of(&y_all, y_stride, &rows)?,
      y_stride,
      u_plane: rows_of(&u_all, u_stride, &chroma)?,
      u_stride,
      v_plane: rows_of(&v_all, v_stride, &chroma)?,
      v_stride,
      width: picture.width(),
      height: u32::try_from(rows.len()).ok()?,
    };
    let wide = wide.get_mut(..width * 3 * rows.len())?;
    to_rgb16(picture.pixel_layout(), colour, depth, &image, wide)?;
    let band = out.get_mut(rows.start * width * channels..rows.end * width * channels)?;
    for (rgb, pixel) in wide
      .as_chunks::<3>()
      .0
      .iter()
      .zip(band.chunks_exact_mut(channels))
    {
      let [r, g, b] = rgb.map(|sample| sample.min(max));
      let converted = match tone_map {
        Some(tone_map) => tone_map.rgb([r, g, b]),
        None => [r, g, b].map(|sample| narrowed[usize::from(sample)]),
      };
      pixel[..3].copy_from_slice(&converted);
    }
  }
  Some(())
}

/// One band of a deep picture to 16-bit RGB at its own depth.
fn to_rgb16(
  layout: PixelLayout,
  colour: Colour,
  depth: usize,
  image: &YuvPlanarImage<'_, u16>,
  wide: &mut [u16],
) -> Option<()> {
  let stride = image.width * 3;
  let range = colour.range;
  let Some(matrix) = colour.maybe_matrix else {
    return (layout == PixelLayout::I444).then(|| gbr_to_rgb16(image, depth, range, wide))?;
  };
  let convert = match (layout, depth) {
    (PixelLayout::I420, 10) => yuv::i010_to_rgb10,
    (PixelLayout::I420, 12) => yuv::i012_to_rgb12,
    (PixelLayout::I422, 10) => yuv::i210_to_rgb10,
    (PixelLayout::I422, 12) => yuv::i212_to_rgb12,
    (PixelLayout::I444, 10) => yuv::i410_to_rgb10,
    (PixelLayout::I444, 12) => yuv::i412_to_rgb12,
    _ => return None,
  };
  convert(image, wide, stride, range, matrix).ok()
}

/// GBR samples (the identity matrix: lossless pictures) to RGB, scaled to full range.
fn gbr_to_rgb16(
  image: &YuvPlanarImage<'_, u16>,
  depth: usize,
  range: YuvRange,
  wide: &mut [u16],
) -> Option<()> {
  let level = Level::new(depth, range);
  let width = image.width as usize;
  for row in 0..image.height as usize {
    let g = image.y_plane.get(row * image.y_stride as usize..)?.get(..width)?;
    let b = image.u_plane.get(row * image.u_stride as usize..)?.get(..width)?;
    let r = image.v_plane.get(row * image.v_stride as usize..)?.get(..width)?;
    let out = wide.get_mut(row * width * 3..(row + 1) * width * 3)?;
    for (index, pixel) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
      *pixel = [r[index], g[index], b[index]].map(|sample| level.full(sample));
    }
  }
  Some(())
}

/// Gray pictures through a table of every sample value, tone-mapped when HDR.
fn write_gray(
  picture: &Picture,
  range: YuvRange,
  tone_map: Option<&ToneMap>,
  out: &mut [u8],
  channels: usize,
) -> Option<()> {
  let depth = picture.bit_depth();
  let level = Level::new(depth, range);
  let table: Vec<u8> = (0..=level.max)
    .map(|code| {
      let full = level.full(code);
      match tone_map {
        Some(tone_map) => tone_map.rgb([full; 3])[0],
        None => ((u32::from(full) * 255 + u32::from(level.max) / 2) / u32::from(level.max)) as u8,
      }
    })
    .collect();
  for_each_sample(picture, |index, sample| {
    if let Some(pixel) = out.get_mut(index * channels) {
      *pixel = table[usize::from(sample.min(level.max))];
    }
  })
}

/// The alpha picture's samples into the last of each pixel's `channels`, then the colour divided
/// by it when it was premultiplied: thumbnails keep straight alpha.
fn write_alpha(alpha: &Picture, out: &mut [u8], channels: usize, is_premultiplied: bool) -> Option<()> {
  let level = Level::new(alpha.bit_depth(), yuv_range(alpha.color_range()));
  let table: Vec<u8> = (0..=level.max)
    .map(|code| ((u32::from(level.full(code)) * 255 + u32::from(level.max) / 2) / u32::from(level.max)) as u8)
    .collect();
  for_each_sample(alpha, |index, sample| {
    if let Some(value) = out.get_mut(index * channels + channels - 1) {
      *value = table[usize::from(sample.min(level.max))];
    }
  })?;
  if is_premultiplied {
    for pixel in out.chunks_exact_mut(channels) {
      let (color, alpha) = pixel.split_at_mut(channels - 1);
      let alpha = u16::from(alpha[0]);
      for sample in color {
        *sample = match alpha {
          0 => 0,
          alpha => ((u16::from(*sample) * 255 + alpha / 2) / alpha).min(255) as u8,
        };
      }
    }
  }
  Some(())
}

/// Calls `visit` with each luma sample of `picture` and its pixel's index, row by row.
fn for_each_sample(picture: &Picture, mut visit: impl FnMut(usize, u16)) -> Option<()> {
  let (width, height) = (picture.width() as usize, picture.height() as usize);
  if picture.bit_depth() > 8 {
    let (plane, stride) = plane16(picture, PlanarImageComponent::Y)?;
    for row in 0..height {
      let samples = plane.get(row * stride as usize..)?.get(..width)?;
      for (column, &sample) in samples.iter().enumerate() {
        visit(row * width + column, sample);
      }
    }
  } else {
    let (plane, stride) = plane8(picture, PlanarImageComponent::Y, &(0..height))?;
    for row in 0..height {
      let samples = plane.get(row * stride as usize..)?.get(..width)?;
      for (column, &sample) in samples.iter().enumerate() {
        visit(row * width + column, u16::from(sample));
      }
    }
  }
  Some(())
}

/// `rows` of an 8-bit plane and its stride.
fn plane8<'a>(
  picture: &'a Picture,
  component: PlanarImageComponent,
  rows: &Range<usize>,
) -> Option<(&'a [u8], u32)> {
  let stride = picture.stride(component);
  let rows = match component {
    PlanarImageComponent::Y => rows.clone(),
    _ => chroma_rows(picture.pixel_layout(), rows),
  };
  Some((rows_of(picture.plane(component), stride, &rows)?, stride))
}

/// A deep plane as 16-bit samples (borrowed where aligned) and its stride in samples. rav1d
/// documents the stride in pixels but gives bytes.
fn plane16(picture: &Picture, component: PlanarImageComponent) -> Option<(Cow<'_, [u16]>, u32)> {
  let bytes = picture.plane(component);
  let samples = match bytemuck::try_cast_slice::<u8, u16>(bytes) {
    Ok(samples) => Cow::Borrowed(samples),
    Err(_) => Cow::Owned(
      bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect(),
    ),
  };
  Some((samples, picture.stride(component) / 2))
}

/// The chroma rows of luma `rows`: half as many for 4:2:0. Bands start on even rows, so each has
/// its subsampled rows to itself.
fn chroma_rows(layout: PixelLayout, rows: &Range<usize>) -> Range<usize> {
  match layout {
    PixelLayout::I420 => rows.start / 2..rows.end.div_ceil(2),
    _ => rows.clone(),
  }
}

/// `rows` of a plane with `stride`; the plane runs on past the picture's rows.
fn rows_of<'a, T>(plane: &'a [T], stride: u32, rows: &Range<usize>) -> Option<&'a [T]> {
  let stride = stride as usize;
  plane.get(stride * rows.start..(stride * rows.end).min(plane.len()))
}

fn yuv_range(range: YUVRange) -> YuvRange {
  match range {
    YUVRange::Full => YuvRange::Full,
    YUVRange::Limited => YuvRange::Limited,
  }
}

/// The colour description of a picture: the container's (MIAF 7.3.6.4: it overrides the AV1
/// stream's), else the stream's.
#[derive(Clone, Copy, Debug)]
struct Colour {
  primaries: u16,
  transfer: u16,
  /// `None`: the samples are GBR, not YUV.
  maybe_matrix: Option<YuvStandardMatrix>,
  range: YuvRange,
}

impl Colour {
  /// `None` for matrices `yuv` can't convert (YCgCo, ICtCp, chroma-derived).
  fn of(maybe_nclx: Option<Nclx>, picture: &Picture) -> Option<Self> {
    let nclx = maybe_nclx.unwrap_or_else(|| Nclx {
      primaries: picture.color_primaries() as u16,
      transfer: picture.transfer_characteristic() as u16,
      matrix: picture.matrix_coefficients() as u16,
      is_full_range: picture.color_range() == YUVRange::Full,
    });
    let maybe_matrix = match nclx.matrix {
      0 => None,
      1 => Some(YuvStandardMatrix::Bt709),
      // Unspecified is taken as BT.601, as browsers do.
      2 | 5 | 6 => Some(YuvStandardMatrix::Bt601),
      4 => Some(YuvStandardMatrix::Fcc),
      7 => Some(YuvStandardMatrix::Smpte240),
      // Constant luminance (10) is rare; its matrix is close.
      9 | 10 => Some(YuvStandardMatrix::Bt2020),
      _ => return None,
    };
    Some(Self {
      primaries: nclx.primaries,
      transfer: nclx.transfer,
      maybe_matrix,
      range: if nclx.is_full_range {
        YuvRange::Full
      } else {
        YuvRange::Limited
      },
    })
  }
}

/// Sample values of one depth and range, and their full-range equivalents.
struct Level {
  max: u16,
  low: u16,
  span: u16,
}

impl Level {
  fn new(depth: usize, range: YuvRange) -> Self {
    let max = (1u16 << depth.clamp(8, 12)) - 1;
    match range {
      YuvRange::Full => Self {
        max,
        low: 0,
        span: max,
      },
      YuvRange::Limited => {
        let shift = depth.clamp(8, 12) - 8;
        Self {
          max,
          low: 16 << shift,
          span: 219 << shift,
        }
      },
    }
  }

  /// `code` scaled to the full range of the depth.
  fn full(&self, code: u16) -> u16 {
    let above = u32::from(code.saturating_sub(self.low).min(self.span));
    ((above * u32::from(self.max) + u32::from(self.span) / 2) / u32::from(self.span)) as u16
  }
}

/// PQ or HLG pictures to sRGB: to light (SDR white as 1.0), into BT.709 primaries, the brightest
/// channel compressed by an extended Reinhard curve up to [`HDR_PEAK_NITS`], then encoded as sRGB.
/// Simple, not colour-managed: the thumbnail looks right, not like a graded SDR version.
struct ToneMap {
  /// Light of each sample value: display light for PQ, scene light for HLG.
  light: Vec<f32>,
  is_hlg: bool,
  maybe_gamut: Option<[[f32; 3]; 3]>,
  peak: f32,
  srgb: Vec<u8>,
}

impl ToneMap {
  /// `None` for SDR pictures.
  fn new(depth: usize, colour: Colour) -> Option<Self> {
    let max = f32::from((1u16 << depth.clamp(8, 12)) - 1);
    let is_hlg = match colour.transfer {
      16 => false,
      18 => true,
      _ => return None,
    };
    let light = (0..=max as u32)
      .map(|code| {
        let signal = code as f32 / max;
        if is_hlg {
          hlg_scene_light(signal)
        } else {
          pq_nits(signal) / SDR_WHITE_NITS
        }
      })
      .collect();
    let maybe_gamut = match colour.primaries {
      // BT.2020 and Display P3 to BT.709, in linear light.
      9 => Some([
        [1.6605, -0.5876, -0.0728],
        [-0.1246, 1.1329, -0.0083],
        [-0.0182, -0.1006, 1.1187],
      ]),
      12 => Some([
        [1.2249, -0.2247, 0.0],
        [-0.0420, 1.0419, 0.0],
        [-0.0197, -0.0786, 1.0979],
      ]),
      _ => None,
    };
    let srgb = (0..SRGB_STEPS)
      .map(|step| (srgb_encode(step as f32 / (SRGB_STEPS - 1) as f32) * 255.0).round() as u8)
      .collect();
    Some(Self {
      light,
      is_hlg,
      maybe_gamut,
      peak: HDR_PEAK_NITS / SDR_WHITE_NITS,
      srgb,
    })
  }

  /// A pixel of full-range samples at the picture's depth, as sRGB.
  fn rgb(&self, samples: [u16; 3]) -> [u8; 3] {
    let mut light = samples.map(|sample| self.light.get(usize::from(sample)).copied().unwrap_or(0.0));
    if self.is_hlg {
      // The HLG reference OOTF for a 1000-nit display: system gamma 1.2 on the scene luminance.
      let luminance = 0.2627 * light[0] + 0.6780 * light[1] + 0.0593 * light[2];
      let gain = HDR_PEAK_NITS / SDR_WHITE_NITS * luminance.max(0.0).powf(0.2);
      light = light.map(|channel| channel * gain);
    }
    if let Some(gamut) = &self.maybe_gamut {
      light = gamut.map(|row| (row[0] * light[0] + row[1] * light[1] + row[2] * light[2]).max(0.0));
    }
    let brightest = light[0].max(light[1]).max(light[2]);
    if brightest > 0.0 {
      let compressed = brightest * (1.0 + brightest / (self.peak * self.peak)) / (1.0 + brightest);
      light = light.map(|channel| channel * compressed / brightest);
    }
    light.map(|channel| {
      let step = (channel.clamp(0.0, 1.0) * (SRGB_STEPS - 1) as f32).round() as usize;
      self.srgb[step.min(SRGB_STEPS - 1)]
    })
  }
}

/// SMPTE ST 2084 (PQ): a signal in 0..=1 to display light in nits.
fn pq_nits(signal: f32) -> f32 {
  const M1: f32 = 0.159_301_76;
  const M2: f32 = 78.84375;
  const C1: f32 = 0.835_937_5;
  const C2: f32 = 18.851_563;
  const C3: f32 = 18.6875;
  let power = signal.powf(1.0 / M2);
  10_000.0 * ((power - C1).max(0.0) / (C2 - C3 * power)).powf(1.0 / M1)
}

/// ARIB STD-B67 (HLG): a signal in 0..=1 to scene light in 0..=1.
fn hlg_scene_light(signal: f32) -> f32 {
  const A: f32 = 0.178_832_77;
  const B: f32 = 0.284_668_92;
  const C: f32 = 0.559_910_7;
  if signal <= 0.5 {
    signal * signal / 3.0
  } else {
    (((signal - C) / A).exp() + B) / 12.0
  }
}

/// IEC 61966-2-1: linear light in 0..=1 to the sRGB signal.
fn srgb_encode(light: f32) -> f32 {
  if light <= 0.003_130_8 {
    light * 12.92
  } else {
    1.055 * light.powf(1.0 / 2.4) - 0.055
  }
}

/// The primary item's properties `mp4parse` keeps private or hands out only as raw pointers: its
/// size, turn, mirror and colour description (HEIF, ISO/IEC 23008-12 §§ 6.5.3, 6.5.10, 6.5.12,
/// 6.5.5). Read from the `meta` box's `pitm`, `ipco` and `ipma`; a malformed box ends the reading.
#[derive(Debug, Default)]
struct ItemProperties {
  /// `ispe`: the coded size, before any turn.
  size: Option<(u32, u32)>,
  /// `irot`: quarter turns counterclockwise.
  quarter_turns: u8,
  /// `imir`.
  maybe_mirror: Option<Mirror>,
  /// `colr` of type `nclx`.
  maybe_nclx: Option<Nclx>,
}

/// The axis an `imir` mirrors about, as libavif and mp4parse read its bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mirror {
  /// Bit 0: top and bottom exchanged.
  TopBottom,
  /// Bit 1: left and right exchanged.
  LeftRight,
}

/// The CICP code points of a `colr` box (ITU-T H.273).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Nclx {
  primaries: u16,
  transfer: u16,
  matrix: u16,
  is_full_range: bool,
}

impl ItemProperties {
  /// `None` without a `meta` box, a primary item or its properties.
  fn read(file: &[u8]) -> Option<Self> {
    let (_, meta) = boxes(file).find(|(kind, _)| kind == b"meta")?;
    // `meta` is a full box: version and flags first.
    let mut maybe_primary = None;
    let mut properties = Vec::new();
    let mut maybe_ipma = None;
    for (kind, payload) in boxes(meta.get(4..)?) {
      match &kind {
        b"pitm" => maybe_primary = primary_item(payload),
        b"iprp" => {
          for (kind, payload) in boxes(payload) {
            match &kind {
              b"ipco" => properties = boxes(payload).take(MAX_PROPERTIES).collect(),
              b"ipma" => maybe_ipma = Some(payload),
              _ => {},
            }
          }
        },
        _ => {},
      }
    }
    let mut item = Self::default();
    for index in associations(maybe_ipma?, maybe_primary?)? {
      let Some((kind, payload)) = index.checked_sub(1).and_then(|index| properties.get(index)) else {
        continue;
      };
      item.add(kind, payload);
    }
    Some(item)
  }

  fn add(&mut self, kind: &[u8; 4], payload: &[u8]) {
    let mut reader = Reader(payload);
    match kind {
      b"ispe" => {
        // A full box: version and flags first.
        self.size = (|| {
          reader.u32()?;
          Some((reader.u32()?, reader.u32()?))
        })();
      },
      b"irot" => self.quarter_turns = reader.u8().map_or(0, |angle| angle & 3),
      b"imir" => {
        self.maybe_mirror = reader.u8().map(|axis| {
          if axis & 1 == 0 {
            Mirror::TopBottom
          } else {
            Mirror::LeftRight
          }
        });
      },
      b"colr" if payload.get(..4) == Some(b"nclx") => {
        reader.u32();
        self.maybe_nclx = (|| {
          Some(Nclx {
            primaries: reader.u16()?,
            transfer: reader.u16()?,
            matrix: reader.u16()?,
            is_full_range: reader.u8()? & 0x80 != 0,
          })
        })();
      },
      _ => {},
    }
  }

  /// The EXIF orientation of turning counterclockwise as `irot` counts, then mirroring as `imir`
  /// says (MIAF puts `irot` before `imir`).
  fn orientation(&self) -> Orientation {
    use Mirror::{LeftRight, TopBottom};
    match (self.quarter_turns, self.maybe_mirror) {
      (0, Some(LeftRight)) | (2, Some(TopBottom)) => Orientation::FlipHorizontal,
      (0, Some(TopBottom)) | (2, Some(LeftRight)) => Orientation::FlipVertical,
      (1, None) => Orientation::Rotate270,
      (1, Some(LeftRight)) | (3, Some(TopBottom)) => Orientation::Rotate270FlipH,
      (1, Some(TopBottom)) | (3, Some(LeftRight)) => Orientation::Rotate90FlipH,
      (2, None) => Orientation::Rotate180,
      (3, None) => Orientation::Rotate90,
      _ => Orientation::NoTransforms,
    }
  }
}

/// The primary item's id from a `pitm` box.
fn primary_item(pitm: &[u8]) -> Option<u32> {
  let mut reader = Reader(pitm);
  let version = reader.u8()?;
  reader.skip(3)?;
  if version == 0 {
    reader.u16().map(u32::from)
  } else {
    reader.u32()
  }
}

/// The (1-based) property indices `ipma` associates with `item`.
fn associations(ipma: &[u8], item: u32) -> Option<Vec<usize>> {
  let mut reader = Reader(ipma);
  let version = reader.u8()?;
  let flags = reader.take(3)?;
  let has_large_indices = flags[2] & 1 == 1;
  let entries = reader.u32()?;
  for _ in 0..entries {
    let id = if version == 0 {
      u32::from(reader.u16()?)
    } else {
      reader.u32()?
    };
    let count = reader.u8()?;
    let mut indices = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
      // The top bit marks an essential property.
      let index = if has_large_indices {
        usize::from(reader.u16()? & 0x7fff)
      } else {
        usize::from(reader.u8()? & 0x7f)
      };
      indices.push(index);
    }
    if id == item {
      return Some(indices);
    }
  }
  None
}

/// The ISOBMFF boxes in `bytes`, as their type and payload, up to the first that doesn't fit.
fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
  std::iter::from_fn(move || {
    let mut reader = Reader(bytes);
    let size = reader.u32()?;
    let kind: [u8; 4] = reader.take(4)?.try_into().ok()?;
    let (header, size) = match size {
      // A 64-bit size follows the type.
      1 => (16, usize::try_from(reader.u64()?).ok()?),
      // To the end of the enclosing box.
      0 => (8, bytes.len()),
      size => (8, size as usize),
    };
    let payload = bytes.get(header..size)?;
    bytes = bytes.get(size..)?;
    Some((kind, payload))
  })
}

/// Big-endian fields from the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
  fn take(&mut self, count: usize) -> Option<&'a [u8]> {
    let (taken, rest) = self.0.split_at_checked(count)?;
    self.0 = rest;
    Some(taken)
  }

  fn skip(&mut self, count: usize) -> Option<()> {
    self.take(count).map(|_| ())
  }

  fn u8(&mut self) -> Option<u8> {
    self.take(1).map(|bytes| bytes[0])
  }

  fn u16(&mut self) -> Option<u16> {
    Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
  }

  fn u32(&mut self) -> Option<u32> {
    Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
  }

  fn u64(&mut self) -> Option<u64> {
    Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
  }
}

#[cfg(test)]
mod tests {
  use image::{GenericImageView, Rgba};

  use super::*;
  use crate::thumbnail::{MAX_PIXELS, image_dimensions, redrawn, thumbnail, without_metadata};

  /// A picture of `tests/fixtures/avif` (see make.sh there): 64 × 48, the left half red, the right
  /// half blue, a white 8 × 8 square in the top-left corner.
  macro_rules! fixture {
    ($name:literal) => {
      include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/avif/",
        $name,
        ".avif"
      ))
    };
  }

  const EIGHT_BIT: &[u8] = fixture!("8bit-420");
  const TEN_BIT: &[u8] = fixture!("10bit-420");
  const TWELVE_BIT_444: &[u8] = fixture!("12bit-444");
  const GRAY: &[u8] = fixture!("gray");
  const LOSSLESS_RGB: &[u8] = fixture!("lossless-rgb");
  const ALPHA: &[u8] = fixture!("alpha");
  const ALPHA_PREMULTIPLIED: &[u8] = fixture!("alpha-premultiplied");
  const TURNED: &[u8] = fixture!("irot90");
  const TURNED_MIRRORED: &[u8] = fixture!("irot90-imir1");
  const MIRRORED: &[u8] = fixture!("imir0");
  const HDR_PQ: &[u8] = fixture!("hdr-pq");
  const HDR_HLG: &[u8] = fixture!("hdr-hlg");
  const GRID: &[u8] = fixture!("grid");
  const ANIMATED: &[u8] = fixture!("animated");
  const GOLOMB_OVERFLOW: &[u8] = fixture!("fuzz-golomb-overflow");

  #[test]
  fn depths_layouts_and_lossless_decode_to_their_colours() {
    for (name, bytes) in [
      ("8-bit 4:2:0", EIGHT_BIT),
      ("10-bit 4:2:0", TEN_BIT),
      ("12-bit 4:4:4", TWELVE_BIT_444),
      ("lossless RGB", LOSSLESS_RGB),
    ] {
      let image = decode_upright(bytes, MAX_PIXELS).unwrap_or_else(|| panic!("{name}"));
      assert_eq!(image.dimensions(), (64, 48), "{name}");
      assert!(!image.color().has_alpha(), "{name}");
      assert_close(image.get_pixel(2, 2), [255, 255, 255], name);
      assert_close(image.get_pixel(16, 30), [220, 30, 30], name);
      assert_close(image.get_pixel(48, 30), [30, 30, 220], name);
    }
  }

  #[test]
  fn monochrome_pictures_stay_gray() {
    let image = decode_upright(GRAY, MAX_PIXELS).unwrap();
    assert!(matches!(image, DynamicImage::ImageLuma8(_)));
    let [white, red, blue] = [(2, 2), (16, 30), (48, 30)].map(|(x, y)| image.get_pixel(x, y).0[0]);
    assert!(white > 240, "{white}");
    // BT.601 luma of the red and the blue half.
    assert!(red.abs_diff(87) < 10, "{red}");
    assert!(blue.abs_diff(50) < 10, "{blue}");
  }

  #[test]
  fn alpha_comes_out_straight() {
    for (name, bytes) in [("alpha", ALPHA), ("premultiplied", ALPHA_PREMULTIPLIED)] {
      let image = decode_upright(bytes, MAX_PIXELS).unwrap();
      assert!(matches!(image, DynamicImage::ImageRgba8(_)), "{name}");
      assert_eq!(image.get_pixel(10, 30).0[3], 0, "{name}: transparent half");
      let opaque = image.get_pixel(48, 30);
      assert_eq!(opaque.0[3], 255, "{name}: opaque half");
      assert_close(opaque, [30, 30, 220], name);
    }
  }

  #[test]
  fn turned_and_mirrored_pictures_come_out_upright() {
    // `irot` 1 turns a quarter counterclockwise: the top-left square ends up bottom left.
    let turned = decode_upright(TURNED, MAX_PIXELS).unwrap();
    assert_eq!(turned.dimensions(), (48, 64));
    assert_close(turned.get_pixel(2, 61), [255, 255, 255], "turned");
    assert_close(turned.get_pixel(24, 10), [30, 30, 220], "turned: blue on top");
    // Then left and right exchanged: bottom right.
    let mirrored = decode_upright(TURNED_MIRRORED, MAX_PIXELS).unwrap();
    assert_close(mirrored.get_pixel(45, 61), [255, 255, 255], "turned and mirrored");
    // Top and bottom exchanged: bottom left.
    let flipped = decode_upright(MIRRORED, MAX_PIXELS).unwrap();
    assert_eq!(flipped.dimensions(), (64, 48));
    assert_close(flipped.get_pixel(2, 45), [255, 255, 255], "mirrored");
    assert_close(flipped.get_pixel(2, 2), [220, 30, 30], "mirrored");

    assert_eq!(upright_size(TURNED), Some((48, 64)));
    assert_eq!(image_dimensions(TURNED, "image/avif"), Some((48, 64)));
    assert_eq!(image_dimensions(EIGHT_BIT, "image/avif"), Some((64, 48)));
  }

  /// immich's table (`turns_counterclockwise_then_mirrors`): 1 2 / 3 4 after each `irot` and `imir`.
  #[test]
  fn orientations_turn_counterclockwise_then_mirror() {
    use Mirror::{LeftRight, TopBottom};
    for (quarter_turns, maybe_mirror, expected) in [
      (0, None, [1, 2, 3, 4]),
      (0, Some(LeftRight), [2, 1, 4, 3]),
      (0, Some(TopBottom), [3, 4, 1, 2]),
      (1, None, [2, 4, 1, 3]),
      (1, Some(LeftRight), [4, 2, 3, 1]),
      (1, Some(TopBottom), [1, 3, 2, 4]),
      (2, None, [4, 3, 2, 1]),
      (2, Some(LeftRight), [3, 4, 1, 2]),
      (2, Some(TopBottom), [2, 1, 4, 3]),
      (3, None, [3, 1, 4, 2]),
      (3, Some(LeftRight), [1, 3, 2, 4]),
      (3, Some(TopBottom), [4, 2, 3, 1]),
    ] {
      let properties = ItemProperties {
        quarter_turns,
        maybe_mirror,
        ..ItemProperties::default()
      };
      let mut square = DynamicImage::ImageLuma8(GrayImage::from_raw(2, 2, vec![1, 2, 3, 4]).unwrap());
      square.apply_orientation(properties.orientation());
      assert_eq!(
        square.as_bytes(),
        expected,
        "{quarter_turns} quarter turns, {maybe_mirror:?}"
      );
    }
  }

  #[test]
  fn hdr_is_tone_mapped_keeping_its_hues() {
    for (name, bytes) in [("PQ", HDR_PQ), ("HLG", HDR_HLG)] {
      let image = decode_upright(bytes, MAX_PIXELS).unwrap();
      let [white, red, blue] = [(2, 2), (16, 30), (48, 30)].map(|(x, y)| image.get_pixel(x, y).0);
      assert!(
        white[0] > 200 && white[1] > 200 && white[2] > 200,
        "{name}: {white:?}"
      );
      assert!(red[0] > 100 && red[0] > 2 * red[2], "{name}: {red:?}");
      assert!(blue[2] > 100 && blue[2] > 2 * blue[0], "{name}: {blue:?}");
    }
  }

  #[test]
  fn grids_and_sequences_are_left_to_the_platform() {
    assert!(is_avif(GRID) && is_avif(ANIMATED));
    assert_eq!(decode_upright(GRID, MAX_PIXELS), None);
    assert_eq!(decode_upright(ANIMATED, MAX_PIXELS), None);
  }

  #[test]
  fn pictures_over_the_pixel_limit_are_not_decoded() {
    assert_eq!(decode_upright(EIGHT_BIT, 64 * 48 - 1), None);
    assert!(decode_upright(EIGHT_BIT, 64 * 48).is_some());
    // A header that claims 20000 × 20000 pixels is refused before decoding.
    let mut bomb = EIGHT_BIT.to_vec();
    let ispe = bomb.windows(4).position(|window| window == b"ispe").unwrap();
    bomb[ispe + 8..ispe + 12].copy_from_slice(&20_000u32.to_be_bytes());
    bomb[ispe + 12..ispe + 16].copy_from_slice(&20_000u32.to_be_bytes());
    assert_eq!(upright_size(&bomb), Some((20_000, 20_000)));
    assert_eq!(decode_upright(&bomb, MAX_PIXELS), None);
    // A header that understates the size: the decoder holds the frame to the limit.
    let mut small = EIGHT_BIT.to_vec();
    small[ispe + 8..ispe + 12].copy_from_slice(&8u32.to_be_bytes());
    small[ispe + 12..ispe + 16].copy_from_slice(&8u32.to_be_bytes());
    assert_eq!(decode_upright(&small, 64), None);
  }

  #[test]
  fn truncated_and_damaged_files_never_panic() {
    for bytes in [EIGHT_BIT, TEN_BIT, ALPHA, TURNED] {
      let expected = upright_size(bytes);
      for end in 0..bytes.len() {
        let cut = &bytes[..end];
        if let Some(size) = upright_size(cut) {
          assert_eq!(Some(size), expected, "cut at {end}");
        }
        assert_eq!(decode_upright(cut, MAX_PIXELS), None, "cut at {end}");
      }
      for index in 0..bytes.len() {
        let mut damaged = bytes.to_vec();
        damaged[index] ^= 0xa5;
        let _ = upright_size(&damaged);
        let _ = decode_upright(&damaged, MAX_PIXELS);
      }
    }
    for junk in [
      &b""[..],
      b"\0\0\0\x18ftypavif",
      b"\0\0\0\x08ftyp\xff\xff\xff\xffmeta",
      &[0xff; 64],
    ] {
      assert_eq!(upright_size(junk), None);
      assert_eq!(decode_upright(junk, MAX_PIXELS), None);
    }
  }

  /// The fuzzer's input that overflows rav1d's `read_golomb`: with overflow checks (debug builds,
  /// tests) rav1d panics on the decode thread, which costs the thumbnail and nothing else.
  #[test]
  fn a_panic_in_the_decoder_stays_on_its_thread() {
    assert!(is_avif(GOLOMB_OVERFLOW));
    let _ = decode_upright(GOLOMB_OVERFLOW, MAX_PIXELS);
    let _ = thumbnail(GOLOMB_OVERFLOW, "image/avif");
  }

  #[test]
  fn the_native_codec_makes_avif_thumbnails() {
    let opaque = thumbnail(EIGHT_BIT, "image/avif").unwrap();
    assert_eq!(image::guess_format(&opaque).unwrap(), image::ImageFormat::Jpeg);
    let transparent = thumbnail(ALPHA, "image/avif").unwrap();
    assert_eq!(
      image::guess_format(&transparent).unwrap(),
      image::ImageFormat::Png
    );
    let (clean, media_type) = without_metadata(TURNED).unwrap();
    assert_eq!(media_type, "image/png");
    assert_eq!(image::load_from_memory(&clean).unwrap().dimensions(), (48, 64));
    assert_eq!(thumbnail(GRID, "image/avif"), None);
  }

  #[test]
  fn pictures_are_redrawn_for_platforms_without_a_decoder() {
    let opaque = redrawn(TURNED, 32).unwrap();
    assert_eq!(image::guess_format(&opaque).unwrap(), image::ImageFormat::Jpeg);
    assert_eq!(image::load_from_memory(&opaque).unwrap().dimensions(), (24, 32));
    let transparent = redrawn(ALPHA, 4096).unwrap();
    assert_eq!(
      image::guess_format(&transparent).unwrap(),
      image::ImageFormat::Png
    );
    assert_eq!(
      image::load_from_memory(&transparent).unwrap().dimensions(),
      (64, 48)
    );
    assert_eq!(redrawn(GRID, 4096), None);
    assert_eq!(redrawn(b"%PDF-1.7", 4096), None);
  }

  fn assert_close(pixel: Rgba<u8>, expected: [u8; 3], name: &str) {
    let close = pixel.0[..3]
      .iter()
      .zip(expected)
      .all(|(&got, want)| got.abs_diff(want) <= 24);
    assert!(close, "{name}: {:?}, expected about {expected:?}", pixel.0);
  }
}
