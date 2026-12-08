#!/usr/bin/env python3
"""Synthetic clip for #2701: a person-like figure (shoulders, head, hair with strands) in front of a
textured wall, camera noise, still for the first half and swaying in the second. Masks imitate the
256x144 segmenter: area-downsampled truth, a little too wide, blurred, with per-frame jitter.
Writes clip.i420, masks.f32 and truth_NNNN.pgm (every 30th frame) into the given directory, for
`examples/effects_clip.rs` and `compare.py` (docs/performance.md, issue #2701)."""
import sys
import numpy as np

W, H = 1280, 720
MW, MH = 256, 144
FRAMES = 90
out = sys.argv[1]
rng = np.random.default_rng(7)

yy, xx = np.mgrid[0:H, 0:W].astype(np.float32)

# Wall: warm grey with a bookshelf of coloured spines on the right, a picture frame on the left.
wall = np.zeros((H, W, 3), np.float32)
wall[:] = (205, 198, 186)
shelf = (xx > 820) & (yy > 120) & (yy < 620)
spine = ((xx - 820) // 23).astype(int)
colours = rng.integers(40, 230, size=(64, 3))
wall[shelf] = colours[spine[shelf] % 64]
frame_box = (xx > 120) & (xx < 380) & (yy > 140) & (yy < 360)
wall[frame_box] = (90, 110, 150)
wall[(xx > 135) & (xx < 365) & (yy > 155) & (yy < 345)] = (170, 190, 215)


def figure(dx):
  """Coverage (0..1, antialiased) and colour of the person, head moved by dx pixels."""
  cx, cy = 640 + dx, 330
  # Shoulders: a wide rounded body.
  body = ((xx - (640 + dx * 0.3)) / 380) ** 2 + ((yy - 820) / 330) ** 2
  body_cov = np.clip((1 - body) * 60, 0, 1)
  head = ((xx - cx) / 120) ** 2 + ((yy - cy) / 160) ** 2
  head_cov = np.clip((1 - head) * 40, 0, 1)
  # Hair: a cap over the head's top with strands: the outline wiggles at high frequency.
  angle = np.arctan2(yy - cy, xx - cx)
  strands = 0.06 * np.sin(angle * 90) + 0.03 * np.sin(angle * 37 + 1.0)
  hair = ((xx - cx) / 138) ** 2 + ((yy - cy + 20) / 175) ** 2
  hair_cov = np.clip((1 + strands - hair) * 30, 0, 1) * (yy < cy - 10)
  cov = np.maximum(np.maximum(body_cov, head_cov), hair_cov)
  colour = np.zeros((H, W, 3), np.float32)
  colour[:] = (45, 50, 62)  # dark shirt
  colour[head_cov > 0] = (200, 160, 135)  # skin
  colour[hair_cov > 0.01] = (52, 38, 30)  # dark hair
  return cov, colour


def to_i420(rgb):
  r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
  y = 0.257 * r + 0.504 * g + 0.098 * b + 16
  u = -0.148 * r - 0.291 * g + 0.439 * b + 128
  v = 0.439 * r - 0.368 * g - 0.071 * b + 128
  sub = lambda p: p.reshape(H // 2, 2, W // 2, 2).mean(axis=(1, 3))
  return np.concatenate([y.ravel(), sub(u).ravel(), sub(v).ravel()]).round().clip(0, 255).astype(np.uint8)


def blur(m, radius):
  k = np.exp(-np.arange(-radius * 2, radius * 2 + 1) ** 2 / (2 * radius * radius))
  k /= k.sum()
  m = np.apply_along_axis(lambda r: np.convolve(r, k, mode="same"), 1, np.pad(m, ((0, 0), (radius * 2, radius * 2)), mode="edge"))[:, radius * 2:-radius * 2]
  m = np.apply_along_axis(lambda c: np.convolve(c, k, mode="same"), 0, np.pad(m, ((radius * 2, radius * 2), (0, 0)), mode="edge"))[radius * 2:-radius * 2, :]
  return m


with open(f"{out}/clip.i420", "wb") as clip, open(f"{out}/masks.f32", "wb") as masks:
  for index in range(FRAMES):
    dx = 0.0 if index < FRAMES // 2 else 60 * np.sin((index - FRAMES // 2) / 7.0)
    cov, colour = figure(dx)
    picture = wall * (1 - cov[..., None]) + colour * cov[..., None]
    picture += rng.normal(0, 2.0, picture.shape)
    clip.write(to_i420(picture.clip(0, 255)).tobytes())
    # The segmenter's view: coarse, a bit too wide (the halo), soft, jittering from frame to frame.
    coarse = cov.reshape(MH, H // MH, MW, W // MW).mean(axis=(1, 3))
    wide = np.maximum(coarse, blur(coarse, 1) * 1.6).clip(0, 1)
    jitter = blur(rng.normal(0, 1, (MH, MW)), 3) * 2.0
    mask = (blur(wide, 1) + jitter * (wide * (1 - wide)) * 4).clip(0, 1)
    masks.write(mask.astype("<f4").tobytes())
    if index % 30 == 0:
      with open(f"{out}/truth_{index:04d}.pgm", "wb") as truth:
        truth.write(f"P5\n{W} {H}\n255\n".encode() + (cov * 255).round().astype(np.uint8).tobytes())
print("ok")
