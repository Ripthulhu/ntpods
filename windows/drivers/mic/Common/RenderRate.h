#pragma once
#include "RenderClock.h"
#include "RenderProvider.h"

// Version 1. Positive ppm advances the shared virtual clock faster.
struct NTPODS_PLAYBACK_RATE_SET { unsigned Version, Generation; int RatePpm; };
static_assert(sizeof(NTPODS_PLAYBACK_RATE_SET) == 12, "playback rate set size");

// Validate and change the clock under the same lock as producer transitions.
inline NTSTATUS RenderApplyRate(const RenderProvider* provider, RenderClock* clock,
    const NTPODS_PLAYBACK_RATE_SET& input, unsigned long long lastSourcePacketHns,
    unsigned long long real)
{
    if (input.Version != 1 || !RenderClockRateValid(input.RatePpm)) return STATUS_INVALID_PARAMETER;
    if (input.Generation != provider->Ring.Generation) return STATUS_REVISION_MISMATCH;
    // Allow cancellation after a stall. A running timer alone can keep
    // completing silent packets even after ACX stops submitting audio.
    constexpr auto freshHns = 250 * 10000ull;
    if (input.RatePpm && (!provider->Online || !provider->Open || !provider->Ready ||
        provider->Streams != 1 || !lastSourcePacketHns || real < lastSourcePacketHns ||
        real - lastSourcePacketHns > freshHns)) return STATUS_DEVICE_NOT_READY;
    return RenderClockSetRate(clock, real, input.RatePpm) ? STATUS_SUCCESS : STATUS_DEVICE_BUSY;
}
