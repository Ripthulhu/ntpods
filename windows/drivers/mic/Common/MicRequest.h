#pragma once
#include "MicRing.h"

enum class MicRequestKind { Unknown, BadSize, Write, WriteForCapture, Status, Flush };
static_assert(sizeof(unsigned) == 4, "Microphone control words must be 32 bits");

static inline MicRequestKind MicValidateRequest(unsigned code, size_t input, size_t output)
{
    switch (code) {
    case 0x0022A000u:
        return MicPcmWriteLengthValid(input) && output == 0
            ? MicRequestKind::Write : MicRequestKind::BadSize;
    case 0x00226004u:
        return input == 0 && output >= 4
            ? MicRequestKind::Status : MicRequestKind::BadSize;
    case 0x0022A008u:
        return input == 0 && output == 0
            ? MicRequestKind::Flush : MicRequestKind::BadSize;
    case 0x0022A00Cu:
        return input > sizeof(unsigned) && MicPcmWriteLengthValid(input - sizeof(unsigned)) && output == 0
            ? MicRequestKind::WriteForCapture : MicRequestKind::BadSize;
    default:
        return MicRequestKind::Unknown;
    }
}

// The producer may keep the Bluetooth uplink alive across multiple Windows
// capture sessions. All changes to the session and its ring share one lock.
struct MicCapture {
    MicRing Ring;
    unsigned Streams;
    unsigned Generation;
};

static inline void MicCaptureChange(MicCapture* capture, bool started)
{
    if (started) {
        if (capture->Streams++ != 0) return;
    } else {
        if (!capture->Streams || --capture->Streams != 0) return;
    }
    if (++capture->Generation == 0) ++capture->Generation;
    MicRingFlush(&capture->Ring);
}

static inline bool MicProducerCurrent(const void* owner, const void* requester)
{
    return owner && owner == requester;
}

static inline size_t MicCaptureStatus(const MicCapture* capture, unsigned reads, void* out, size_t capacity,
                                      const void* owner, const void* requester)
{
    // A status poll can still be in flight when the control device is removed.
    if (!MicProducerCurrent(owner, requester)) return 0;
    const unsigned words[] = { reads, capture->Streams, capture->Generation };
    const size_t count = capacity < sizeof(words) ? capacity / sizeof(unsigned) : 3;
    const size_t bytes = count * sizeof(unsigned);
    if (bytes) memcpy(out, words, bytes);
    return bytes;
}

static inline bool MicCaptureWrite(MicCapture* capture, const void* data, size_t length,
                                    unsigned packetSize, bool tagged)
{
    if (!data) return false;
    unsigned generation = capture->Generation;
    if (tagged) {
        if (length <= sizeof(generation)) return false;
        memcpy(&generation, data, sizeof(generation));
        data = (const unsigned char*)data + sizeof(generation);
        length -= sizeof(generation);
    }
    if (!MicPcmWriteLengthValid(length)) return false;
    // A close and reopen can both occur before the producer's next poll.
    // Discard the old PCM without treating the healthy device as disconnected.
    if (!capture->Streams || generation != capture->Generation) return true;
    return MicRingWrite(&capture->Ring, data, length, packetSize);
}
