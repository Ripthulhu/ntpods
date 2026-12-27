#pragma once
#include <string.h>

static_assert(sizeof(unsigned int) == 4 && sizeof(unsigned short) == 2,
    "PCM conversion requires 32-bit and 16-bit unsigned integers");

// Kernel render callbacks cannot use floating-point arithmetic. S16 / 32768
// is exactly representable as IEEE FLOAT32, including both integer extrema.
static inline unsigned int RenderS16FloatBits(unsigned short sample)
{
    if (!sample) return 0;
    const unsigned int sign = (unsigned int)(sample & 0x8000u) << 16;
    const unsigned int magnitude = sign ? 0x10000u - sample : sample;
    unsigned exponent = 0;
    for (unsigned int top = magnitude; top > 1; top >>= 1) ++exponent;
    return sign | ((exponent + 112u) << 23) |
        ((magnitude - (1u << exponent)) << (23u - exponent));
}

// The v4 stereo reader can consume a surround endpoint. Clamp each input to
// [-1, 1] in Q26 so the weighted sum fits a signed 32-bit accumulator.
static inline int RenderFloatQ26(unsigned bits)
{
    const unsigned exponent = (bits >> 23) & 255u;
    if (exponent == 255 || exponent < 100) return 0;
    unsigned magnitude = 1u << 26;
    if (exponent < 127) {
        const unsigned mantissa = (bits & 0x7fffffu) | 0x800000u;
        if (exponent >= 124) magnitude = mantissa << (exponent - 124);
        else {
            const unsigned shift = 124 - exponent;
            magnitude = (mantissa + (1u << (shift - 1))) >> shift;
        }
    }
    return bits >> 31 ? -(int)magnitude : (int)magnitude;
}

static inline unsigned RenderQ31FloatBits(int value)
{
    if (!value) return 0;
    const unsigned sign = (unsigned)value & 0x80000000u;
    unsigned magnitude = sign ? 0u - (unsigned)value : (unsigned)value;
    unsigned exponent = 127;
    while (magnitude < 0x80000000u) {
        magnitude <<= 1;
        --exponent;
    }
    // Drop the implicit leading bit and round to nearest, ties to even.
    const unsigned fraction = magnitude & 0x7fffffffu;
    return sign | ((exponent << 23) + ((fraction + 127u + ((fraction >> 8) & 1u)) >> 8));
}

static inline void RenderDownmixStereo(void* out, const void* input, unsigned frames, unsigned channels)
{
    if (!out || !input || (channels != 6 && channels != 8)) return;
    auto destination = static_cast<unsigned char*>(out);
    auto source = static_cast<const unsigned char*>(input);
    for (unsigned frame = 0; frame < frames; ++frame) {
        int samples[8] = {};
        for (unsigned channel = 0; channel < channels; ++channel) {
            unsigned bits;
            memcpy(&bits, source, sizeof(bits));
            samples[channel] = RenderFloatQ26(bits);
            source += sizeof(bits);
        }
        // Windows places center and LFE after the front pair. Each side
        // receives 30/32 at coherent full scale, including rear and side channels.
        const int common = samples[2] * (channels == 6 ? 8 : 7) + samples[3] * 3;
        for (unsigned side = 0; side < 2; ++side) {
            const int mix = channels == 6
                ? samples[side] * 11 + common + samples[4 + side] * 8
                : samples[side] * 10 + common + (samples[4 + side] + samples[6 + side]) * 5;
            const unsigned bits = RenderQ31FloatBits(mix);
            memcpy(destination, &bits, sizeof(bits));
            destination += sizeof(bits);
        }
    }
}
