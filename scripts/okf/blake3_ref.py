"""Small, dependency-free BLAKE3 reference for OKF migration fixtures.

This is a pure-Python implementation of the BLAKE3 specification for the
32-byte hash and `derive_key` modes CodeRadar needs in the OKFgraph contract
(see docs/okf-migration-plan.md §4.3). It exists so the Phase 0 fixture
scripts and tests can verify the checked-in hash contract without network
access, model binaries, or adding a production dependency.

It is intentionally not a performance implementation. The official test
vectors are pinned in `tests/test_okf_phase0_fixtures.py`.
"""

from __future__ import annotations

import struct

IV = [
    0x6A09E667,
    0xBB67AE85,
    0x3C6EF372,
    0xA54FF53A,
    0x510E527F,
    0x9B05688C,
    0x1F83D9AB,
    0x5BE0CD19,
]

MSG_PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8]

CHUNK_START = 1 << 0
CHUNK_END = 1 << 1
PARENT = 1 << 2
ROOT = 1 << 3
DERIVE_KEY_CONTEXT = 1 << 5
DERIVE_KEY_MATERIAL = 1 << 6

BLOCK_LEN = 64
CHUNK_LEN = 1024
MASK32 = 0xFFFFFFFF


def _rotr32(x: int, n: int) -> int:
    return ((x >> n) | ((x << (32 - n)) & MASK32)) & MASK32


def _g(state: list[int], a: int, b: int, c: int, d: int, mx: int, my: int) -> None:
    state[a] = (state[a] + state[b] + mx) & MASK32
    state[d] = _rotr32(state[d] ^ state[a], 16)
    state[c] = (state[c] + state[d]) & MASK32
    state[b] = _rotr32(state[b] ^ state[c], 12)
    state[a] = (state[a] + state[b] + my) & MASK32
    state[d] = _rotr32(state[d] ^ state[a], 8)
    state[c] = (state[c] + state[d]) & MASK32
    state[b] = _rotr32(state[b] ^ state[c], 7)


def _round(state: list[int], m: list[int]) -> None:
    _g(state, 0, 4, 8, 12, m[0], m[1])
    _g(state, 1, 5, 9, 13, m[2], m[3])
    _g(state, 2, 6, 10, 14, m[4], m[5])
    _g(state, 3, 7, 11, 15, m[6], m[7])
    _g(state, 0, 5, 10, 15, m[8], m[9])
    _g(state, 1, 6, 11, 12, m[10], m[11])
    _g(state, 2, 7, 8, 13, m[12], m[13])
    _g(state, 3, 4, 9, 14, m[14], m[15])


def _permute(m: list[int]) -> list[int]:
    return [m[i] for i in MSG_PERMUTATION]


def _compress(
    cv: list[int],
    block_words: list[int],
    counter: int,
    block_len: int,
    flags: int,
) -> list[int]:
    state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter & MASK32,
        (counter >> 32) & MASK32,
        block_len & MASK32,
        flags & MASK32,
    ]
    block = list(block_words)
    for _ in range(7):
        _round(state, block)
        block = _permute(block)
    for i in range(8):
        state[i] ^= state[i + 8]
        state[i + 8] ^= cv[i]
    return state


def _words_from_le_bytes(data: bytes) -> list[int]:
    padded = data + b"\x00" * (BLOCK_LEN - len(data))
    return list(struct.unpack("<16I", padded))


def _words_to_le_bytes(words: list[int]) -> bytes:
    return struct.pack(f"<{len(words)}I", *words)


class _Output:
    __slots__ = ("input_cv", "block_words", "counter", "block_len", "flags")

    def __init__(
        self,
        input_cv: list[int],
        block_words: list[int],
        counter: int,
        block_len: int,
        flags: int,
    ) -> None:
        self.input_cv = input_cv
        self.block_words = block_words
        self.counter = counter
        self.block_len = block_len
        self.flags = flags

    def chaining_value(self) -> list[int]:
        return _compress(
            self.input_cv,
            self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        )[:8]

    def root_output_bytes(self, length: int = 32) -> bytes:
        output: list[int] = []
        output_block_counter = 0
        while len(output) * 4 < length:
            words = _compress(
                self.input_cv,
                self.block_words,
                output_block_counter,
                self.block_len,
                self.flags | ROOT,
            )
            output.extend(words[:8])
            output_block_counter += 1
        return _words_to_le_bytes(output)[:length]


class _ChunkState:
    __slots__ = ("cv", "chunk_counter", "block", "block_len", "blocks_compressed", "flags")

    def __init__(self, key_words: list[int], chunk_counter: int, flags: int) -> None:
        self.cv = list(key_words)
        self.chunk_counter = chunk_counter
        self.block = bytearray(BLOCK_LEN)
        self.block_len = 0
        self.blocks_compressed = 0
        self.flags = flags

    def length(self) -> int:
        return BLOCK_LEN * self.blocks_compressed + self.block_len

    def _start_flag(self) -> int:
        return CHUNK_START if self.blocks_compressed == 0 else 0

    def update(self, data: bytes) -> None:
        pos = 0
        while pos < len(data):
            if self.block_len == BLOCK_LEN:
                block_words = _words_from_le_bytes(bytes(self.block))
                self.cv = _compress(
                    self.cv,
                    block_words,
                    self.chunk_counter,
                    BLOCK_LEN,
                    self.flags | self._start_flag(),
                )[:8]
                self.blocks_compressed += 1
                self.block = bytearray(BLOCK_LEN)
                self.block_len = 0
            take = min(BLOCK_LEN - self.block_len, len(data) - pos)
            self.block[self.block_len : self.block_len + take] = data[pos : pos + take]
            self.block_len += take
            pos += take

    def output(self) -> _Output:
        return _Output(
            list(self.cv),
            _words_from_le_bytes(bytes(self.block[: self.block_len])),
            self.chunk_counter,
            self.block_len,
            self.flags | self._start_flag() | CHUNK_END,
        )


def _parent_output(
    left_cv: list[int],
    right_cv: list[int],
    key_words: list[int],
    flags: int,
) -> _Output:
    return _Output(
        list(key_words),
        list(left_cv) + list(right_cv),
        0,
        BLOCK_LEN,
        flags | PARENT,
    )


class Hasher:
    """Incremental BLAKE3 hasher (IV keyed, or derive_key keyed)."""

    def __init__(self, key_words: list[int] | None = None, flags: int = 0) -> None:
        self.key_words = list(key_words if key_words is not None else IV)
        self.flags = flags
        self.chunk_state = _ChunkState(self.key_words, 0, flags)
        self.cv_stack: list[list[int]] = []

    def _add_chunk_chaining_value(self, new_cv: list[int], total_chunks: int) -> None:
        while total_chunks & 1 == 0:
            left = self.cv_stack.pop()
            new_cv = _parent_output(left, new_cv, self.key_words, self.flags).chaining_value()
            total_chunks >>= 1
        self.cv_stack.append(new_cv)

    def update(self, data: bytes) -> "Hasher":
        pos = 0
        while pos < len(data):
            if self.chunk_state.length() == CHUNK_LEN:
                chunk_cv = self.chunk_state.output().chaining_value()
                total_chunks = self.chunk_state.chunk_counter + 1
                self._add_chunk_chaining_value(chunk_cv, total_chunks)
                self.chunk_state = _ChunkState(
                    self.key_words, self.chunk_state.chunk_counter + 1, self.flags
                )
            take = min(CHUNK_LEN - self.chunk_state.length(), len(data) - pos)
            self.chunk_state.update(data[pos : pos + take])
            pos += take
        return self

    def finalize(self, length: int = 32) -> bytes:
        output = self.chunk_state.output()
        remaining = len(self.cv_stack)
        while remaining > 0:
            remaining -= 1
            output = _parent_output(
                self.cv_stack[remaining],
                output.chaining_value(),
                self.key_words,
                self.flags,
            )
        return output.root_output_bytes(length)


def hash(data: bytes, length: int = 32) -> bytes:
    return Hasher().update(data).finalize(length)


def derive_key(context: str, key_material: bytes, length: int = 32) -> bytes:
    context_key = (
        Hasher(flags=DERIVE_KEY_CONTEXT)
        .update(context.encode("utf-8"))
        .finalize(32)
    )
    key_words = list(struct.unpack("<8I", context_key))
    return Hasher(key_words=key_words, flags=DERIVE_KEY_MATERIAL).update(key_material).finalize(
        length
    )


def hash_hex(data: bytes) -> str:
    return hash(data).hex()


def derive_key_hex(context: str, key_material: bytes) -> str:
    return derive_key(context, key_material).hex()
