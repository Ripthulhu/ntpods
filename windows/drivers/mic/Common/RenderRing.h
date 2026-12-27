// Interleaved 48 kHz FLOAT32. The v4 byte limits describe the stereo view.
#pragma once
#include <stddef.h>
#include <string.h>
#include "RenderPcm.h"

#define RENDER_FRAME_BYTES 8u
#define RENDER_READ_MAX_BYTES 3840u
#define RENDER_PACKET_MAX_BYTES 19200u
#define RENDER_RING_BYTES 38400u
#define RENDER_MAX_FRAME_BYTES 32u
#define RENDER_RING_FRAMES (RENDER_RING_BYTES / RENDER_FRAME_BYTES)

// ACX publishes one input byte limit for all layouts. PCM16 doubles in size
// in the stereo FLOAT32 ring, even when the packet wraps.
static_assert(RENDER_PACKET_MAX_BYTES <= RENDER_RING_BYTES / 2, "PCM16 packet must fit the ring");

struct NTPODS_PLAYBACK_MULTICHANNEL_HEADER {
    unsigned Version, Generation, Channels, ChannelMask;
};
static_assert(sizeof(NTPODS_PLAYBACK_MULTICHANNEL_HEADER) == 16, "multichannel PCM header ABI");

struct RenderRing {
    unsigned char Data[RENDER_RING_FRAMES * RENDER_MAX_FRAME_BYTES];
    unsigned Head, Tail, Count, DroppedFrames, Generation;
    unsigned FrameBytes, ChannelMask;
};

// Owned by the sequential control queue, never allocated on the kernel stack.
struct RenderStereoRead {
    unsigned char Data[RENDER_READ_MAX_BYTES / RENDER_FRAME_BYTES * RENDER_MAX_FRAME_BYTES];
    unsigned Channels;
};

static inline bool RenderSourceLayoutValid(unsigned sourceFrameBytes, unsigned long long channelMask)
{
    switch (sourceFrameBytes) {
    case 4:
    case 8: return channelMask == 3;
    case 24: return channelMask == 0x60f || channelMask == 0x3f;
    case 32: return channelMask == 0x63f;
    default: return false;
    }
}

static inline unsigned RenderSourcePacketLimit(unsigned sourceFrameBytes)
{
    switch (sourceFrameBytes) {
    case 4:
    case 8:
    case 24:
    case 32: return RENDER_PACKET_MAX_BYTES;
    default: return 0;
    }
}

static inline bool RenderPacketSizeValid(unsigned length, unsigned sourceFrameBytes)
{
    return length && length <= RenderSourcePacketLimit(sourceFrameBytes) && length % sourceFrameBytes == 0;
}

static inline bool RenderReadLengthValid(size_t length)
{
    return length != 0 && length <= RENDER_READ_MAX_BYTES && length % RENDER_FRAME_BYTES == 0;
}

static inline bool RenderMultichannelReadValid(size_t length, unsigned maxFrames)
{
    return maxFrames && maxFrames <= RENDER_READ_MAX_BYTES / RENDER_FRAME_BYTES &&
        length == sizeof(NTPODS_PLAYBACK_MULTICHANNEL_HEADER) + maxFrames * RENDER_MAX_FRAME_BYTES;
}

static inline unsigned RenderRingQueuedFrames(const RenderRing* ring)
{
    return ring->FrameBytes ? ring->Count / ring->FrameBytes : 0;
}

static inline void RenderRingFlush(RenderRing* ring)
{
    ++ring->Generation;
    ring->Head = ring->Tail = ring->Count = 0;
    ring->FrameBytes = ring->ChannelMask = 0;
    memset(ring->Data, 0, sizeof(ring->Data));
}

// Retain at most 100 ms; a stalled consumer never delays the Windows audio clock.
static inline bool RenderRingWrite(RenderRing* ring, const void* data, unsigned length,
    unsigned sourceFrameBytes = RENDER_FRAME_BYTES, unsigned channelMask = 3)
{
    if (!data || !RenderPacketSizeValid(length, sourceFrameBytes) ||
        !RenderSourceLayoutValid(sourceFrameBytes, channelMask) ||
        (ring->ChannelMask && ring->ChannelMask != channelMask))
        return false;
    // A generation has exactly one channel order, even after an empty read.
    ring->ChannelMask = channelMask;
    ring->FrameBytes = sourceFrameBytes == 4 ? RENDER_FRAME_BYTES : sourceFrameBytes;
    const unsigned capacity = RENDER_RING_FRAMES * ring->FrameBytes;
    const unsigned canonicalLength = length / sourceFrameBytes * ring->FrameBytes;
    const unsigned free = capacity - ring->Count;
    if (canonicalLength > free) {
        const unsigned drop = canonicalLength - free;
        ring->Tail = (ring->Tail + drop) % capacity;
        ring->Count -= drop;
        // STATUS reports a wrapping count per open reader. Saturating it
        // would hide subsequent overruns from the reader's unsigned delta.
        ring->DroppedFrames += drop / ring->FrameBytes;
    }
    if (sourceFrameBytes != 4) {
        const unsigned first = length < capacity - ring->Head ? length : capacity - ring->Head;
        memcpy(ring->Data + ring->Head, data, first);
        memcpy(ring->Data, (const unsigned char*)data + first, length - first);
        ring->Head = (ring->Head + length) % capacity;
    } else {
        const auto input = (const unsigned char*)data;
        for (unsigned index = 0; index < length; index += 2) {
            const auto bits = RenderS16FloatBits((unsigned short)(input[index] | ((unsigned)input[index + 1] << 8)));
            auto output = ring->Data + ring->Head;
            output[0] = (unsigned char)bits;
            output[1] = (unsigned char)(bits >> 8);
            output[2] = (unsigned char)(bits >> 16);
            output[3] = (unsigned char)(bits >> 24);
            ring->Head = (ring->Head + 4) % RENDER_RING_BYTES;
        }
    }
    ring->Count += canonicalLength;
    return true;
}

static inline unsigned RenderRingTakeFrames(RenderRing* ring, void* out, unsigned maxFrames)
{
    const unsigned available = RenderRingQueuedFrames(ring);
    const unsigned frames = maxFrames < available ? maxFrames : available;
    if (!frames) return 0;
    const unsigned capacity = RENDER_RING_FRAMES * ring->FrameBytes;
    const unsigned bytes = frames * ring->FrameBytes;
    const unsigned first = bytes < capacity - ring->Tail ? bytes : capacity - ring->Tail;
    memcpy(out, ring->Data + ring->Tail, first);
    memcpy((unsigned char*)out + first, ring->Data, bytes - first);
    ring->Tail = (ring->Tail + bytes) % capacity;
    ring->Count -= bytes;
    return frames;
}

static inline unsigned RenderRingTake(RenderRing* ring, void* out, size_t length,
    RenderStereoRead* read = nullptr)
{
    if (!out || !RenderReadLengthValid(length) || !ring->Count) return 0;
    if (ring->FrameBytes > RENDER_FRAME_BYTES) {
        if (!read) return 0;
        out = read->Data;
    }
    if (read) read->Channels = ring->FrameBytes / 4;
    const unsigned frames = RenderRingTakeFrames(ring, out, (unsigned)length / RENDER_FRAME_BYTES);
    return frames * RENDER_FRAME_BYTES;
}

// Check under the same lock as the dequeue. A post-read status check alone
// would discard the next stream's first samples after a rapid Pause and Run.
static inline unsigned RenderRingTakeCurrent(RenderRing* ring, void* out, size_t length,
    unsigned generation, RenderStereoRead* read = nullptr)
{
    return generation == ring->Generation ? RenderRingTake(ring, out, length, read) : 0;
}

// Downmix the private copy after releasing the producer's spin lock.
static inline void RenderFinishStereoRead(RenderStereoRead* read, void* out, size_t stereoBytes)
{
    if (!read || !out || (read->Channels != 6 && read->Channels != 8) ||
        !RenderReadLengthValid(stereoBytes)) return;
    const unsigned frames = (unsigned)stereoBytes / RENDER_FRAME_BYTES;
    RenderDownmixStereo(out, read->Data, frames, read->Channels);
    memset(read->Data, 0, frames * read->Channels * 4);
    read->Channels = 0;
}

static inline unsigned RenderRingTakeMultichannel(RenderRing* ring, void* out, size_t length,
    unsigned generation, unsigned maxFrames)
{
    if (!out || !RenderMultichannelReadValid(length, maxFrames) ||
        generation != ring->Generation || !ring->Count) return 0;
    const NTPODS_PLAYBACK_MULTICHANNEL_HEADER header = {
        1, generation, ring->FrameBytes / 4, ring->ChannelMask
    };
    memcpy(out, &header, sizeof(header));
    const unsigned frames = RenderRingTakeFrames(ring, (unsigned char*)out + sizeof(header), maxFrames);
    return (unsigned)sizeof(header) + frames * ring->FrameBytes;
}
