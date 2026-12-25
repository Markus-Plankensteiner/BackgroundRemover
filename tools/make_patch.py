"""Writes the difference between a downloaded model and its optimized version into a small file.

Usage: make_patch.py <original.onnx> <optimized.onnx> <patch>

The app downloads the original from its author and applies the patch, so no weights are passed on here.
Format (zstd compressed): "BRP1", then steps until the end. Step 0 copies from the original: position u64,
length u64. Step 1 holds new bytes: length u64, bytes. All numbers are little endian. See src/patch.rs.
"""
import hashlib
import struct
import sys

import numpy as np
import onnx
import zstandard


def places(data, model, smallest):
    """Position and bytes of every larger tensor in the file."""
    out = []
    # The nodes come before or after the weights, so each run is searched on its own. Within a run the
    # tensors are stored in order, which keeps the search short.
    for run in (model.graph.initializer, [a.t for n in model.graph.node for a in n.attribute if a.HasField("t")]):
        at = 0
        for t in run:
            raw = t.raw_data
            if len(raw) < smallest:
                continue
            # Searching for the whole tensor at once would be slow.
            p = data.find(raw[:4096], at)
            while p >= 0 and data[p : p + len(raw)] != raw:
                p = data.find(raw[:4096], p + 1)
            assert p >= 0
            at = p + len(raw)
            out.append((p, raw))
    return out


def main():
    source_file, target_file, patch_file = sys.argv[1:4]
    source, target = open(source_file, "rb").read(), open(target_file, "rb").read()
    steps, new = [], 0
    if len(source) == len(target):
        # Only a few bytes differ.
        a, b = np.frombuffer(source, np.uint8), np.frombuffer(target, np.uint8)
        at = 0
        for i in np.flatnonzero(a != b):
            i = int(i)
            if i < at:
                continue
            steps += [(0, at, i - at), (1, target[i : i + 1])]
            at = i + 1
            new += 1
        steps.append((0, at, len(source) - at))
    else:
        known = {}
        for p, raw in places(source, onnx.load(source_file, load_external_data=False), 64):
            known.setdefault(hashlib.sha256(raw).digest(), p)
        at = 0
        for p, raw in sorted(places(target, onnx.load(target_file, load_external_data=False), 64), key=lambda x: x[0]):
            q = known.get(hashlib.sha256(raw).digest())
            if q is None or p < at:
                continue
            if p > at:
                steps.append((1, target[at:p]))
                new += p - at
            steps.append((0, q, len(raw)))
            at = p + len(raw)
        if at < len(target):
            steps.append((1, target[at:]))
            new += len(target) - at
    out, check = bytearray(b"BRP1"), bytearray()
    for s in steps:
        if s[0] == 0 and s[2]:
            out += struct.pack("<BQQ", 0, s[1], s[2])
            check += source[s[1] : s[1] + s[2]]
        elif s[0] == 1:
            out += struct.pack("<BQ", 1, len(s[1])) + s[1]
            check += s[1]
    assert check == target
    packed = zstandard.ZstdCompressor(level=19).compress(bytes(out))
    open(patch_file, "wb").write(packed)
    print(patch_file, len(steps), "steps,", new, "new bytes, patch", len(packed), "bytes")
    print("  original ", len(source), hashlib.sha256(source).hexdigest())
    print("  optimized", len(target), hashlib.sha256(target).hexdigest())


main()
