"""Turn RNNoise's model source (rnnoise_data*.c) into the binary weight blob
that rnnoise_model_from_buffer() reads: the same bytes RNNoise's own
src/write_weights.c writes, made by reading the numbers as text (nothing from
the download is compiled or run).

Format (src/nnet.h, src/write_weights.c): for each array of rnnoise_arrays,
in its order, a 64-byte header {char head[4]="DNNw"; int version=0; int type;
int size; int block_size; char name[44]} (little-endian), the array's bytes,
then zeros up to block_size (size rounded up to 64).

usage: python -I make_blob.py rnnoise_data_little.c weights_blob.bin
"""
import re
import struct
import sys

src, out = sys.argv[1], sys.argv[2]
text = open(src, encoding="utf-8").read()

TYPES = {"WEIGHT_TYPE_float": 0, "WEIGHT_TYPE_int": 1, "WEIGHT_TYPE_qweight": 2, "WEIGHT_TYPE_int8": 3}
CTYPES = {"float": ("<f", 4), "opus_int8": ("<b", 1), "int": ("<i", 4)}

# every array: its C type, name, declared length and values
arrays = {}
for m in re.finditer(r"static const (float|opus_int8|int) (\w+)\[(\d+)\] = \{(.*?)\};", text, re.S):
    ctype, name, n, body = m.group(1), m.group(2), int(m.group(3)), m.group(4)
    values = [v for v in (x.strip() for x in body.split(",")) if v]
    assert len(values) == n, (name, len(values), n)
    arrays[name] = (ctype, values)

declared_type = dict(re.findall(r"#define WEIGHTS_(\w+)_TYPE (WEIGHT_TYPE_\w+)", text))

# Arrays only defined without DISABLE_DEBUG_FLOAT: RNNoise's configure defines
# it unless --enable-dnn-debug-float, so the default build (and the app's
# wasm) leaves them out and computes with the int8 weights
debug = set(re.findall(r"#ifndef DISABLE_DEBUG_FLOAT\s+#define WEIGHTS_(\w+)_DEFINED", text))

# rnnoise_arrays, in order, as the default build has it
table = text[text.index("const WeightArray rnnoise_arrays[] = {"):]
table = table[: table.index("{NULL, 0, 0, NULL}")]
order = re.findall(r'\{"(\w+)",\s+WEIGHTS_\w+_TYPE, sizeof\(\w+\), \w+\}', table)
assert order and set(order) == set(arrays), (len(order), len(arrays))
assert debug and debug <= set(order), debug
order = [n for n in order if n not in debug]

blob = bytearray()
for name in order:
    ctype, values = arrays[name]
    fmt, width = CTYPES[ctype]
    if ctype == "float":
        data = b"".join(struct.pack(fmt, float(v)) for v in values)
    else:
        data = b"".join(struct.pack(fmt, int(v)) for v in values)
    assert len(data) == len(values) * width
    size = len(data)
    block = (size + 63) // 64 * 64
    assert len(name) < 43, name
    head = b"DNNw" + struct.pack("<iiii", 0, TYPES[declared_type[name]], size, block) + name.encode().ljust(44, b"\0")
    assert len(head) == 64
    blob += head + data + bytes(block - size)

open(out, "wb").write(blob)
print(f"{len(order)} arrays, {len(blob)} bytes")
