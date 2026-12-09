#pragma once

// SHA-256 (FIPS 180-4) for duplicate detection. Portable C++, plus the ARMv8
// SHA-2 instructions on 64-bit ARM phones that have them. The accelerated
// path is used only after it reproduces the portable digest of a fixed
// message, so a miscompiled or misbehaving instruction path can never make
// two different files look identical.

#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>

#if defined(__aarch64__) && defined(__linux__)
#include <arm_neon.h>
#include <sys/auxv.h>
#ifndef HWCAP_SHA2
#define HWCAP_SHA2 (1 << 6)
#endif
#define SOCKETSWEEP_ARM_SHA2 1
#endif

namespace sha256 {

using Digest = std::array<std::uint8_t, 32>;

alignas(16) static const std::uint32_t K[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
};

inline std::uint32_t rotr(std::uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }

inline void blocks_portable(std::uint32_t state[8], const std::uint8_t* data, size_t blocks) {
    while (blocks--) {
        std::uint32_t w[64];
        for (int i = 0; i < 16; ++i) {
            w[i] = (std::uint32_t(data[4 * i]) << 24) | (std::uint32_t(data[4 * i + 1]) << 16) |
                   (std::uint32_t(data[4 * i + 2]) << 8) | std::uint32_t(data[4 * i + 3]);
        }
        for (int i = 16; i < 64; ++i) {
            const std::uint32_t s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
            const std::uint32_t s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        std::uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
        std::uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
        for (int i = 0; i < 64; ++i) {
            const std::uint32_t t1 = h + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) +
                                     ((e & f) ^ (~e & g)) + K[i] + w[i];
            const std::uint32_t t2 = (rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) +
                                     ((a & b) ^ (a & c) ^ (b & c));
            h = g; g = f; f = e; e = d + t1;
            d = c; c = b; b = a; a = t1 + t2;
        }
        state[0] += a; state[1] += b; state[2] += c; state[3] += d;
        state[4] += e; state[5] += f; state[6] += g; state[7] += h;
        data += 64;
    }
}

#ifdef SOCKETSWEEP_ARM_SHA2
__attribute__((target("sha2")))
inline void blocks_arm(std::uint32_t state[8], const std::uint8_t* data, size_t blocks) {
    uint32x4_t abcd = vld1q_u32(&state[0]);
    uint32x4_t efgh = vld1q_u32(&state[4]);
    while (blocks--) {
        const uint32x4_t abcd_saved = abcd, efgh_saved = efgh;
        uint32x4_t m0 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data)));
        uint32x4_t m1 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 16)));
        uint32x4_t m2 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 32)));
        uint32x4_t m3 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 48)));
        // Four rounds per step; the schedule for rounds 16..63 is extended
        // in place, four words at a time, from the previous sixteen.
#define SOCKETSWEEP_SHA_ROUNDS(m, k)                                      \
        do {                                                              \
            const uint32x4_t t = vaddq_u32(m, vld1q_u32(&K[k]));          \
            const uint32x4_t previous = abcd;                             \
            abcd = vsha256hq_u32(abcd, efgh, t);                          \
            efgh = vsha256h2q_u32(efgh, previous, t);                     \
        } while (0)
#define SOCKETSWEEP_SHA_EXTEND(a, b, c, d) a = vsha256su1q_u32(vsha256su0q_u32(a, b), c, d)
        for (int k = 0; k < 48; k += 16) {
            SOCKETSWEEP_SHA_ROUNDS(m0, k);      SOCKETSWEEP_SHA_EXTEND(m0, m1, m2, m3);
            SOCKETSWEEP_SHA_ROUNDS(m1, k + 4);  SOCKETSWEEP_SHA_EXTEND(m1, m2, m3, m0);
            SOCKETSWEEP_SHA_ROUNDS(m2, k + 8);  SOCKETSWEEP_SHA_EXTEND(m2, m3, m0, m1);
            SOCKETSWEEP_SHA_ROUNDS(m3, k + 12); SOCKETSWEEP_SHA_EXTEND(m3, m0, m1, m2);
        }
        SOCKETSWEEP_SHA_ROUNDS(m0, 48);
        SOCKETSWEEP_SHA_ROUNDS(m1, 52);
        SOCKETSWEEP_SHA_ROUNDS(m2, 56);
        SOCKETSWEEP_SHA_ROUNDS(m3, 60);
#undef SOCKETSWEEP_SHA_ROUNDS
#undef SOCKETSWEEP_SHA_EXTEND
        abcd = vaddq_u32(abcd, abcd_saved);
        efgh = vaddq_u32(efgh, efgh_saved);
        data += 64;
    }
    vst1q_u32(&state[0], abcd);
    vst1q_u32(&state[4], efgh);
}
#endif

using BlockFunction = void (*)(std::uint32_t*, const std::uint8_t*, size_t);

class Hasher {
public:
    explicit Hasher(BlockFunction blocks) : blocks_(blocks) {}

    void update(const void* input, size_t length) {
        auto data = static_cast<const std::uint8_t*>(input);
        total_ += length;
        if (used_ > 0) {
            const size_t take = length < 64 - used_ ? length : 64 - used_;
            std::memcpy(buffer_ + used_, data, take);
            used_ += take;
            data += take;
            length -= take;
            if (used_ < 64) return;
            blocks_(state_, buffer_, 1);
            used_ = 0;
        }
        if (length >= 64) {
            blocks_(state_, data, length / 64);
            data += length - length % 64;
            length %= 64;
        }
        std::memcpy(buffer_, data, length);
        used_ = length;
    }

    Digest finish() {
        const std::uint64_t bits = total_ * 8;
        const std::uint8_t pad = 0x80;
        update(&pad, 1);
        const std::uint8_t zero[64] = {};
        update(zero, used_ <= 56 ? 56 - used_ : 120 - used_);
        std::uint8_t length[8];
        for (int i = 0; i < 8; ++i) length[i] = static_cast<std::uint8_t>(bits >> (56 - 8 * i));
        update(length, 8);
        Digest digest{};
        for (int i = 0; i < 8; ++i) {
            digest[4 * i] = static_cast<std::uint8_t>(state_[i] >> 24);
            digest[4 * i + 1] = static_cast<std::uint8_t>(state_[i] >> 16);
            digest[4 * i + 2] = static_cast<std::uint8_t>(state_[i] >> 8);
            digest[4 * i + 3] = static_cast<std::uint8_t>(state_[i]);
        }
        return digest;
    }

private:
    BlockFunction blocks_;
    std::uint32_t state_[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                               0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    std::uint8_t buffer_[64] = {};
    size_t used_ = 0;
    std::uint64_t total_ = 0;
};

// Picks the block function once: the ARMv8 instructions when the CPU reports
// them and they reproduce the portable digest of a multi-block message.
inline BlockFunction best_blocks() {
    static const BlockFunction chosen = [] {
#ifdef SOCKETSWEEP_ARM_SHA2
        if (::getauxval(AT_HWCAP) & HWCAP_SHA2) {
            std::uint8_t message[1000];
            for (size_t i = 0; i < sizeof(message); ++i) message[i] = static_cast<std::uint8_t>(i * 131 + 7);
            Hasher portable(blocks_portable), accelerated(blocks_arm);
            portable.update(message, sizeof(message));
            accelerated.update(message, sizeof(message));
            if (portable.finish() == accelerated.finish()) return static_cast<BlockFunction>(blocks_arm);
        }
#endif
        return static_cast<BlockFunction>(blocks_portable);
    }();
    return chosen;
}

inline bool accelerated() {
#ifdef SOCKETSWEEP_ARM_SHA2
    return best_blocks() == static_cast<BlockFunction>(blocks_arm);
#else
    return false;
#endif
}

} // namespace sha256
