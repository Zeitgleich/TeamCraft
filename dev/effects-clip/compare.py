#!/usr/bin/env python3
"""Alpha against the true coverage of the synthetic person: mean absolute error over the edge band
(pixels within 24 px of the true edge) and the share of the band that is badly wrong (> 0.5)."""
import sys
import numpy as np


def pgm(path):
  data = open(path, "rb").read()
  header, rest = data.split(b"\n", 3)[:3], data.split(b"\n", 3)[3]
  w, h = map(int, header[1].split())
  return np.frombuffer(rest, np.uint8).reshape(h, w).astype(np.float32) / 255


def band(truth, radius=24):
  edge = (truth > 0.02) & (truth < 0.98)
  edge |= np.abs(np.diff(truth > 0.5, axis=1, prepend=False)) > 0
  edge |= np.abs(np.diff(truth > 0.5, axis=0, prepend=False)) > 0
  out = edge.copy()
  for _ in range(radius):
    grown = out.copy()
    grown[1:] |= out[:-1]
    grown[:-1] |= out[1:]
    grown[:, 1:] |= out[:, :-1]
    grown[:, :-1] |= out[:, 1:]
    out = grown
  return out


base = sys.argv[1]
for version in sys.argv[2:]:
  errors, wrong = [], []
  for frame in ("0000", "0030", "0060"):
    truth = pgm(f"{base}/truth_{frame}.pgm")
    alpha = pgm(f"{base}/{version}/alpha_{frame}.pgm")
    mask = band(truth)
    difference = np.abs(alpha - truth)[mask]
    errors.append(difference.mean())
    wrong.append((difference > 0.5).mean())
  print(f"{version}: edge band error {np.mean(errors):.4f}, badly wrong {np.mean(wrong) * 100:.2f} %")
