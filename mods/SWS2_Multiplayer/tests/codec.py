"""Wire codec for the tests: the game's native Network byte format and the mod's messages,
with the schemas read from Lua/MP_Protocol.lua (the Rust server checks its own copy
against the same file in mp-proto's matches_lua test).

Byte format:
  datagram = length prefix + body; prefix < 128: one byte, else (0x80 | n >> 7), (n & 0x7F)
  body: values in write order, little endian, strings UTF-8 and 0-terminated
"""
import math
import os
import re
import struct

from lupa import luajit21 as lj

LUA_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "Lua")
MAX_BODY = 0x3FFF


def patch_scripts():
    """The files of Lua/Patches in mod.lua's order. (The one for a map mod needs its own test.)"""
    with open(os.path.join(LUA_DIR, "mod.lua"), encoding="utf-8") as f:
        return [name for name in re.findall(r'"(Patches/[^"]+\.lua)"', f.read()) if "UBahnSimBerlin" not in name]


def load_patches(L):
    """To be run after the modules a test loads: each section needs its module."""
    for name in patch_scripts():
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            L.execute(f.read())


class WireError(Exception):
    pass


def frame(body: bytes) -> bytes:
    n = len(body)
    if n < 0x80:
        return bytes([n]) + body
    if n <= MAX_BODY:
        return bytes([0x80 | (n >> 7), n & 0x7F]) + body
    raise WireError(f"packet body too long ({n} bytes)")


def unframe(data: bytes) -> bytes:
    if not data:
        raise WireError("empty datagram")
    if data[0] & 0x80:
        if len(data) < 2:
            raise WireError("truncated length prefix")
        n, offset = ((data[0] & 0x7F) << 7) | data[1], 2
    else:
        n, offset = data[0], 1
    if len(data) - offset != n:
        raise WireError(f"length prefix says {n} bytes, datagram has {len(data) - offset}")
    return data[offset:]


class Writer:
    def __init__(self):
        self.buf = bytearray()

    def u8(self, v):  self.buf += struct.pack("<B", v)
    def u16(self, v): self.buf += struct.pack("<H", v)
    def u32(self, v): self.buf += struct.pack("<I", v)
    def i8(self, v):  self.buf += struct.pack("<b", v)
    def i16(self, v): self.buf += struct.pack("<h", v)
    def i32(self, v): self.buf += struct.pack("<i", v)

    def str(self, v):
        data = v.encode("utf-8")
        if b"\0" in data:
            raise WireError("string contains a 0 byte")
        self.buf += data + b"\0"

    def bytes(self) -> bytes:
        return bytes(self.buf)


class Reader:
    def __init__(self, body: bytes):
        self.body = body
        self.pos = 0

    def _take(self, fmt, size):
        if self.pos + size > len(self.body):
            raise WireError("end of packet reached")
        (v,) = struct.unpack_from(fmt, self.body, self.pos)
        self.pos += size
        return v

    def u8(self):  return self._take("<B", 1)
    def u16(self): return self._take("<H", 2)
    def u32(self): return self._take("<I", 4)
    def i8(self):  return self._take("<b", 1)
    def i16(self): return self._take("<h", 2)
    def i32(self): return self._take("<i", 4)

    def str(self):
        end = self.body.find(b"\0", self.pos)
        if end < 0:
            raise WireError("unterminated string")
        v = self.body[self.pos:end].decode("utf-8", errors="replace")
        self.pos = end + 1
        return v

    def remaining(self):
        return len(self.body) - self.pos


def _load():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    for script in ("MP_Config.lua", "MP_Protocol.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())

    def fields(t):
        out = []
        for f in t.values():
            out.append((f[1], f[2], fields(f[3])) if f[2] == "list" else (f[1], f[2]))
        return out

    msgs = {k: int(v) for k, v in L.eval("MP_Msg").items()}
    schema = {int(k): fields(v) for k, v in L.eval("MP_Protocol.SCHEMA").items()}
    return int(L.eval("MP_Config.PACKET_HEADER")), msgs, schema


HEADER, _MSGS, SCHEMA = _load()
Msg = type("Msg", (), dict(_MSGS))
NAMES = {v: k for k, v in _MSGS.items()}
RANGES = {"u8": (0, 0xFF), "u16": (0, 0xFFFF), "u32": (0, 0xFFFFFFFF), "i32": (-2**31, 2**31 - 1)}
DEFAULTS = {"u8": 0, "u16": 0, "u32": 0, "i32": 0, "str": "", "fix": 0}


def name(msg_type):
    return NAMES.get(msg_type, str(msg_type))


def _write_fields(w, schema, data):
    for field in schema:
        key, kind = field[0], field[1]
        value = data.get(key)
        if kind == "list":
            items = (value or [])[:255]
            w.u8(len(items))
            for item in items:
                _write_fields(w, field[2], item)
            continue
        if value is None:
            value = DEFAULTS[kind]
        if kind == "fix":
            w.i32(max(-2**31, min(2**31 - 1, math.floor(value * 1000 + 0.5))))
        elif kind == "str":
            w.str(str(value).replace("\0", " "))
        else:
            lo, hi = RANGES[kind]
            getattr(w, kind)(max(lo, min(hi, math.floor(value))))


def _read_fields(r, schema):
    data = {}
    for field in schema:
        key, kind = field[0], field[1]
        if kind == "list":
            data[key] = [_read_fields(r, field[2]) for _ in range(r.u8())]
        elif kind == "fix":
            data[key] = r.i32() / 1000
        else:
            data[key] = getattr(r, kind)()
    return data


def encode(msg_type, data=None, reliable_seq=None) -> bytes:
    """Complete datagram (with length prefix)."""
    w = Writer()
    w.u8(HEADER)
    if reliable_seq is None:
        w.u8(msg_type)
    else:
        w.u8(Msg.RELIABLE)
        w.u16(reliable_seq)
        w.u8(msg_type)
    _write_fields(w, SCHEMA[msg_type], data or {})
    return frame(w.bytes())


def decode(body: bytes):
    """Body (without length prefix) -> (msg_type, reliable_seq or None, data)."""
    r = Reader(body)
    if r.u8() != HEADER:
        raise WireError("not a multiplayer packet")
    msg_type, seq = r.u8(), None
    if msg_type == Msg.RELIABLE:
        seq = r.u16()
        msg_type = r.u8()
    schema = SCHEMA.get(msg_type)
    if schema is None:
        raise WireError(f"unknown message type {msg_type}")
    return msg_type, seq, _read_fields(r, schema)


def roundtrip(msg_type, data, reliable=False):
    """data through the wire and back, as the receiving side decodes it."""
    return decode(unframe(encode(msg_type, data, 1 if reliable else None)))[2]
