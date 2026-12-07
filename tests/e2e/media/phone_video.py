#!/usr/bin/env python3
"""A phone's MP4, made from test patterns, for desktop_video.rs.

        phone_video.py OUT.mp4

WebKitGTK plays some valid MP4 files from a `blob:` URL only to their first frame and then stops
without an error, while it plays the same file from a web server in full. A phone's camera writes
such files: this script writes one with the same layout, from ffmpeg's test patterns:

- H.264 High 1280x720 with full-range colour (`yuvj420p`) at about 8 Mbit/s, a variable frame rate
  (every ninth frame left out) and no B-frames, plus AAC stereo at 48 kHz;
- the audio track first, starting a little after the video, so its edit list begins with an empty
  edit; the video track without an edit list;
- the `moov` at the front, followed by a free box of the room the writer reserved for it (about
  390 KB), then an `mdat` with a 64-bit size;
- the media interleaved in runs of half a second, the audio's run first, one sample per chunk, with
  64-bit chunk offsets.

ffmpeg (with libx264) writes the streams; the layout is rewritten here. Exits 2 when ffmpeg or its
libx264 is missing.
"""

import os
import shutil
import struct
import subprocess
import sys
import tempfile

DURATION_SECONDS = 3
#: Room for the moov at the front of the file, as a phone's writer reserves it.
RESERVED_BYTES = 400_000
#: The writer's interleave: runs of this many seconds per track.
INTERLEAVE_SECONDS = 0.5
CONTAINERS = {b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts", b"dinf"}


class Box:
    def __init__(self, kind, payload=b"", children=None):
        self.kind = kind
        self.payload = payload
        self.children = children

    def find(self, kind):
        return next((child for child in self.children if child.kind == kind), None)

    def serialize(self):
        if self.children is None:
            body = self.payload
        else:
            body = b"".join(child.serialize() for child in self.children)
        return struct.pack(">I4s", 8 + len(body), self.kind) + body


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    if shutil.which("ffmpeg") is None:
        print("ffmpeg is missing", file=sys.stderr)
        sys.exit(2)
    with tempfile.TemporaryDirectory() as directory:
        encoded = os.path.join(directory, "encoded.mp4")
        if not encode(encoded):
            print("ffmpeg could not encode H.264 (libx264 missing?)", file=sys.stderr)
            sys.exit(2)
        with open(encoded, "rb") as handle:
            data = handle.read()
    with open(sys.argv[1], "wb") as out:
        out.write(phone_layout(data))


def encode(path):
    """Test patterns as H.264 and AAC; the audio track first and starting 30 ms late."""
    command = [
        "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
        "-f", "lavfi", "-i", f"testsrc2=size=1280x720:rate=30000/1001:duration={DURATION_SECONDS}",
        "-itsoffset", "0.03",
        "-f", "lavfi", "-i", f"anullsrc=channel_layout=stereo:sample_rate=48000:duration={DURATION_SECONDS}",
        "-map", "1:a", "-map", "0:v",
        "-vf", "select='not(eq(mod(n\\,9)\\,4))'", "-fps_mode", "vfr",
        "-c:v", "libx264", "-profile:v", "high", "-bf", "0", "-pix_fmt", "yuvj420p", "-g", "30",
        "-b:v", "8M",
        "-c:a", "aac", "-ac", "2", "-b:a", "128k",
        "-video_track_timescale", "90000", "-movie_timescale", "10000",
        path,
    ]
    return subprocess.run(command, check=False).returncode == 0


def phone_layout(data):
    top = parse(data, 0, len(data))
    ftyp = next(box for box in top if box.kind == b"ftyp")
    moov = next(box for box in top if box.kind == b"moov")
    traks = [child for child in moov.children if child.kind == b"trak"]
    handlers = [trak.find(b"mdia").find(b"hdlr").payload[8:12] for trak in traks]
    samples = []
    for index, trak in enumerate(traks):
        samples += samples_of(trak, data, index)
        if handlers[index] == b"vide":
            trak.children = [child for child in trak.children if child.kind != b"edts"]
    audio_first = {index: 0 if handler == b"soun" else 1 for index, handler in enumerate(handlers)}
    samples.sort(key=lambda sample: (int(sample[0] // INTERLEAVE_SECONDS), audio_first[sample[1]], sample[0]))
    counts = [sum(1 for sample in samples if sample[1] == index) for index in range(len(traks))]
    for index, trak in enumerate(traks):
        table = trak.find(b"mdia").find(b"minf").find(b"stbl")
        table.children = [child for child in table.children if child.kind not in (b"stsc", b"stco", b"co64")]
        table.children.append(Box(b"stsc", struct.pack(">II", 0, 1) + struct.pack(">III", 1, 1, 1)))
        table.children.append(Box(b"co64", bytes(8 + 8 * counts[index])))
    head = len(ftyp.serialize())
    free_bytes = RESERVED_BYTES - len(moov.serialize())
    at = head + RESERVED_BYTES + 16
    offsets = [[] for _ in traks]
    for _, track, payload in samples:
        offsets[track].append(at)
        at += len(payload)
    for index, trak in enumerate(traks):
        co64 = trak.find(b"mdia").find(b"minf").find(b"stbl").find(b"co64")
        co64.payload = struct.pack(">II", 0, counts[index]) + b"".join(struct.pack(">Q", offset) for offset in offsets[index])
    media = b"".join(sample[2] for sample in samples)
    return b"".join([
        ftyp.serialize(),
        moov.serialize(),
        struct.pack(">I4s", free_bytes, b"free") + bytes(free_bytes - 8),
        struct.pack(">I4sQ", 1, b"mdat", 16 + len(media)),
        media,
    ])


def parse(data, start, end):
    boxes = []
    at = start
    while at + 8 <= end:
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        header = 8
        if size == 1:
            size = struct.unpack(">Q", data[at + 8:at + 16])[0]
            header = 16
        elif size == 0:
            size = end - at
        if kind in CONTAINERS:
            boxes.append(Box(kind, children=parse(data, at + header, at + size)))
        else:
            boxes.append(Box(kind, payload=data[at + header:at + size]))
        at += size
    return boxes


def samples_of(trak, data, track):
    """(decode time in seconds, track, bytes) of every sample of `trak`."""
    table = trak.find(b"mdia").find(b"minf").find(b"stbl")
    mdhd = trak.find(b"mdia").find(b"mdhd").payload
    timescale = struct.unpack(">I", mdhd[12:16] if mdhd[0] == 0 else mdhd[20:24])[0]
    stsz = table.find(b"stsz").payload
    fixed, count = struct.unpack(">II", stsz[4:12])
    sizes = [fixed] * count if fixed else list(struct.unpack(f">{count}I", stsz[12:12 + 4 * count]))
    stsc = entries(table.find(b"stsc").payload, ">III")
    if table.find(b"co64") is not None:
        chunks = [entry[0] for entry in entries(table.find(b"co64").payload, ">Q")]
    else:
        chunks = [entry[0] for entry in entries(table.find(b"stco").payload, ">I")]
    times = []
    clock = 0
    for run, delta in entries(table.find(b"stts").payload, ">II"):
        for _ in range(run):
            times.append(clock)
            clock += delta
    samples = []
    sample = 0
    for number, offset in enumerate(chunks, start=1):
        per_chunk = next(entry[1] for entry in reversed(stsc) if entry[0] <= number)
        for _ in range(min(per_chunk, count - sample)):
            samples.append((times[sample] / timescale, track, data[offset:offset + sizes[sample]]))
            offset += sizes[sample]
            sample += 1
    return samples


def entries(payload, layout):
    width = struct.calcsize(layout)
    count = struct.unpack(">I", payload[4:8])[0]
    return [struct.unpack(layout, payload[8 + index * width:8 + (index + 1) * width]) for index in range(count)]


if __name__ == "__main__":
    main()
