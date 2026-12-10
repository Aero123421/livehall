"""Use the livehall C library from Python (ctypes + NumPy).

    cargo build --release -p livehall-ffi
    python3 examples/python/livehall_ctypes.py
"""
import ctypes
import pathlib
import sys

import numpy as np

root = pathlib.Path(__file__).resolve().parents[2]
name = {"darwin": "liblivehall_c.dylib", "win32": "livehall_c.dll"}.get(sys.platform, "liblivehall_c.so")
lib = ctypes.CDLL(str(root / "target" / "release" / name))

lib.lh_create.restype = ctypes.c_void_p
lib.lh_create.argtypes = [ctypes.c_double, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t]
lib.lh_process.argtypes = [ctypes.c_void_p] + [ctypes.POINTER(ctypes.c_float)] * 4 + [ctypes.c_uint32]
lib.lh_set_seat.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
lib.lh_wait.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
lib.lh_destroy.argtypes = [ctypes.c_void_p]

fs = 48000.0
err = ctypes.create_string_buffer(256)
eng = lib.lh_create(fs, b"hall", err, 256)
if not eng:
    raise RuntimeError(err.value.decode())

x = np.zeros(int(fs * 3), dtype=np.float32)
x[0] = 0.5  # a click: the output is the binaural impulse response
out_l = np.zeros_like(x)
out_r = np.zeros_like(x)
ptr = lambda a: a.ctypes.data_as(ctypes.POINTER(ctypes.c_float))
lib.lh_process(eng, ptr(x), ptr(x), ptr(out_l), ptr(out_r), len(x))
print("energy L/R:", float((out_l ** 2).sum()), float((out_r ** 2).sum()))

lib.lh_set_seat(eng, b"back")
lib.lh_wait(eng, 10000)

# Another PA in the same hall: a rig id from lh_rigs_json(), fitted to the venue.
lib.lh_rigs_json.restype = ctypes.c_void_p
lib.lh_string_free.argtypes = [ctypes.c_void_p]
lib.lh_set_rig.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t]
p = lib.lh_rigs_json()
rigs = [r["id"] for r in __import__("json").loads(ctypes.string_at(p))]
lib.lh_string_free(p)
notes = ctypes.create_string_buffer(512)
rc = lib.lh_set_rig(eng, b"touring-large", notes, 512)
print("rigs:", ", ".join(rigs))
print("touring-large: rc", rc, "| notes:", notes.value.decode() or "(none)")
lib.lh_wait(eng, 10000)
lib.lh_destroy(eng)
