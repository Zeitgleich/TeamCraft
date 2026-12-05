#!/usr/bin/env bash
# Makes the AVIF test pictures of src/thumbnail/avif.rs with avifenc (libavif 1.2.1, Debian
# trixie's libavif-bin), from the PNGs make-sources.py writes. Run from this directory:
#   python3 make-sources.py
#   podman run --rm -v "$PWD:/fx:Z" -w /fx docker.io/library/debian:trixie \
#     bash -c 'apt-get update -qq && apt-get install -y -qq libavif-bin && bash make.sh'
# 64 x 48 pictures: left half red, right half blue, a white 8 x 8 square in the top-left corner (it
# shows where a turn or mirror moved the top-left), alpha.png with a transparent left half.
set -euo pipefail
E="avifenc -q 80 -s 6 --ignore-exif --ignore-xmp"
$E -y 420 colors.png 8bit-420.avif
$E -y 420 -d 10 deep.png 10bit-420.avif
$E -d 12 -y 444 deep.png 12bit-444.avif
$E -y 400 colors.png gray.avif
$E -y 420 alpha.png alpha.avif
$E --premultiply alpha.png alpha-premultiplied.avif
$E --irot 1 colors.png irot90.avif
$E --irot 1 --imir 1 colors.png irot90-imir1.avif
$E --imir 0 colors.png imir0.avif
avifenc -s 6 --ignore-exif --ignore-xmp -l colors.png lossless-rgb.avif
$E -d 10 --cicp 9/16/9 deep.png hdr-pq.avif
$E -d 10 --cicp 9/18/9 deep.png hdr-hlg.avif
$E -y 420 --grid 2x2 big.png grid.avif
$E --timescale 10 colors.png alpha.png animated.avif
rm -f colors.png alpha.png deep.png big.png
# fuzz-golomb-overflow.avif is no avifenc output: the fuzzer's input that overflowed rav1d's
# `read_golomb` (recon.rs) in a build with overflow checks; kept as a regression test.
