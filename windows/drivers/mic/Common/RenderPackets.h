#pragma once
#include "RenderRing.h"
#include "RenderClock.h"

enum class RenderSubmitResult { Accepted, Invalid, Ended, Late, Overrun };

struct RenderPackets {
    unsigned Number[2];
    unsigned Length[2];
    bool Ready[2];
    bool EndOfStream;
};

static inline void RenderResetPackets(RenderPackets* packets)
{
    memset(packets, 0, sizeof(*packets));
}

// A late timer can leave two completions due together. Windows may only
// refill the freed slot until the next completion advances current again.
// Give it up to 1 ms after notification, without shifting future deadlines.
static inline long long RenderPacketDelay(const RenderPackets* packets, unsigned current,
    bool completed, long long delay, unsigned long long periodHns)
{
    const unsigned next = current + 1;
    const unsigned slot = next % 2;
    if (!completed || packets->EndOfStream ||
        (packets->Ready[slot] && packets->Number[slot] == next)) return delay;
    const auto minimum = periodHns < 40000 ? (long long)(periodHns / 4) : 10000ll;
    return delay > -minimum ? -minimum : delay;
}

// A permanent rebase spends the sender's PCM reserve. Allow one quarter
// period for lateness and another for refill, capped at 5 ms and 1 ms.
static inline unsigned long long RenderPacketRebase(unsigned long long slipHns,
    unsigned long long periodHns)
{
    return slipHns <= periodHns / 4 && slipHns <= 50000 ? 0 : slipHns;
}

// Called once after notification, never on a timer's deadline recheck.
// Gradually undo a recent rebase after an acknowledged slow adjustment.
// Leave at least 90% of a period for Windows to refill the next slot.
static inline long long RenderPacketSchedule(RenderClock* clock, long long delay,
    unsigned long long slipHns, unsigned long long periodHns, bool healthy,
    unsigned long long* glitchHns)
{
    const auto rebase = RenderPacketRebase(slipHns, periodHns);
    *glitchHns += rebase;
    auto& balance = clock->RecoverableHns;
    if (!healthy || !clock->SlowdownAcknowledged || clock->Phase != RenderClockCancelled ||
        clock->RatePpm || periodHns < 40000 || periodHns > 100000 || slipHns > 250000) {
        balance = 0;
        return delay;
    }
    // Never recover more than the default 20 ms ELD source reserve.
    balance += rebase;
    if (balance > 200000) balance = 200000;
    if (balance > *glitchHns) balance = *glitchHns;
    const auto step = periodHns / 100;
    if (!balance || delay > -(long long)(periodHns * 9 / 10 + step)) return delay;
    const auto part = balance < step ? balance : step;
    *glitchHns -= part;
    balance -= part;
    return delay + (long long)part;
}

static inline RenderSubmitResult RenderSubmit(RenderPackets* packets, unsigned current,
    bool running, unsigned packet, unsigned flags, unsigned eosLength, unsigned packetSize,
    unsigned sourceFrameBytes = 4)
{
    if (packets->EndOfStream) return RenderSubmitResult::Ended;
    if (!RenderPacketSizeValid(packetSize, sourceFrameBytes) ||
        (flags & ~0x200u) || ((flags & 0x200u) && (eosLength > packetSize || eosLength % sourceFrameBytes))) {
        return RenderSubmitResult::Invalid;
    }
    const int delta = (int)(packet - current);
    if (delta < 0 || (running && delta == 0)) return RenderSubmitResult::Late;
    if (delta > 1) return RenderSubmitResult::Overrun;
    const unsigned index = packet % 2;
    packets->Number[index] = packet;
    packets->Length[index] = flags & 0x200u ? eosLength : packetSize;
    packets->Ready[index] = true;
    packets->EndOfStream = (flags & 0x200u) != 0;
    // While paused, the producer can shorten the current packet after
    // submitting its successor. That successor is now past the end.
    if (packets->EndOfStream && packet == current)
        packets->Ready[index ^ 1u] = false;
    return RenderSubmitResult::Accepted;
}

// Consume the matching generation only; a missed packet must not replay old audio.
static inline unsigned RenderPacketLength(RenderPackets* packets, unsigned current, unsigned packetSize,
    unsigned sourceFrameBytes = 4)
{
    if (!RenderPacketSizeValid(packetSize, sourceFrameBytes)) return 0;
    const unsigned index = current % 2;
    if (!packets->Ready[index] || packets->Number[index] != current) return 0;
    packets->Ready[index] = false;
    const unsigned length = packets->Length[index];
    return length <= packetSize && length % sourceFrameBytes == 0 ? length : 0;
}
