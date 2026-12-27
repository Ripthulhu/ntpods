// Render-only clock arithmetic, also exercised by the portable bridge tests.
#pragma once

enum RenderClockPhase : unsigned {
    RenderClockIdle = 0, RenderClockArmed = 1, RenderClockActive = 2,
    RenderClockCompleted = 3, RenderClockExpired = 4, RenderClockCancelled = 5
};

struct RenderClock {
    unsigned IntervalTenths, RequestedIntervalTenths, DeltaMs, Phase;
    unsigned long long RealOrigin, VirtualOrigin, StartReal, DeadlineReal;
    unsigned long long ActualFrames, NominalFrames;
    int RatePpm;
    unsigned RateFraction; // Millionths of a virtual HNS carried across rate changes.
    unsigned long long RateDeadlineReal;
    // Local timer slip only. Never change the shared virtual clock or
    // its sample budget to recover a delayed Windows notification.
    unsigned long long RecoverableHns;
    bool SlowdownAcknowledged;
};

static inline unsigned long long RenderClockScale(unsigned long long value,
    unsigned numerator, unsigned denominator)
{
    return value / denominator * numerator + value % denominator * numerator / denominator;
}

static inline unsigned long long RenderClockExpiry(const RenderClock* clock)
{
    if (clock->Phase != RenderClockActive) return clock->RateDeadlineReal;
    // At 11/10 or 9/10, ten ms of PCM shift the clock by one ms.
    // Cap the phase change even between ACX packets or during a late callback.
    // The longer watchdog still requires a real packet to confirm completion.
    const auto end = clock->StartReal + clock->DeltaMs * clock->IntervalTenths * 10000ull;
    return end < clock->DeadlineReal ? end : clock->DeadlineReal;
}

static inline unsigned long long RenderClockRateTicks(const RenderClock* clock,
    unsigned long long elapsed)
{
    // Scale only the bounded interval. Absolute QPC times can overflow
    // when converted to millionths of a HNS.
    return elapsed * (unsigned)(1000000 + clock->RatePpm) + clock->RateFraction;
}

static inline unsigned RenderClockEffectiveInterval(const RenderClock* clock, unsigned long long real)
{
    return clock->Phase == RenderClockActive && real < RenderClockExpiry(clock)
        ? clock->IntervalTenths : 10;
}

static inline unsigned long long RenderClockValue(const RenderClock* clock,
    unsigned long long real)
{
    // A QPC captured just before acquiring the context lock may precede a
    // concurrent transition. Keep that snapshot bounded by the new epoch.
    if (real <= clock->RealOrigin) return clock->VirtualOrigin;
    const auto expiry = RenderClockExpiry(clock);
    if (!expiry) return clock->VirtualOrigin + (real - clock->RealOrigin);
    const auto nominal = real > expiry ? real - expiry : 0;
    const auto elapsed = real - nominal - clock->RealOrigin;
    const auto adjusted = clock->RatePpm ? RenderClockRateTicks(clock, elapsed) / 1000000
        : RenderClockScale(elapsed, 10, clock->IntervalTenths);
    return clock->VirtualOrigin + adjusted + nominal;
}

static inline void RenderClockStop(RenderClock* clock, unsigned long long real, unsigned phase)
{
    clock->VirtualOrigin = RenderClockValue(clock, real);
    if (clock->RatePpm)
        clock->RateFraction = (unsigned)(RenderClockRateTicks(clock, real - clock->RealOrigin) % 1000000);
    clock->RealOrigin = real;
    clock->RatePpm = 0;
    clock->RateDeadlineReal = 0;
    clock->IntervalTenths = 10;
    clock->Phase = phase;
}

static inline unsigned long long RenderClockAdvance(RenderClock* clock, unsigned long long real)
{
    if (real < clock->RealOrigin) return clock->RealOrigin;
    if (clock->RatePpm && real >= clock->RateDeadlineReal) {
        RenderClockStop(clock, clock->RateDeadlineReal, clock->Phase);
    } else if ((clock->Phase == RenderClockArmed || clock->Phase == RenderClockActive)
        && real >= clock->DeadlineReal) {
        if (clock->Phase == RenderClockActive)
            clock->NominalFrames = RenderClockScale(clock->DeadlineReal - clock->StartReal, 48000, 10000000);
        // Restore at the deadline, even if the next query/packet arrives later.
        RenderClockStop(clock, clock->DeadlineReal, RenderClockExpired);
    }
    return real;
}

static inline unsigned long long RenderClockNow(RenderClock* clock, unsigned long long real)
{
    real = RenderClockAdvance(clock, real);
    return RenderClockValue(clock, real);
}

static inline void RenderClockReset(RenderClock* clock, unsigned long long real)
{
    real = RenderClockAdvance(clock, real);
    const auto value = RenderClockValue(clock, real);
    *clock = {};
    clock->IntervalTenths = clock->RequestedIntervalTenths = 10;
    clock->RealOrigin = real;
    clock->VirtualOrigin = value;
}

static inline bool RenderClockRateValid(int ppm)
{
    return ppm >= -1000 && ppm <= 1000;
}

static inline bool RenderClockSetRate(RenderClock* clock, unsigned long long real, int ppm)
{
    if (!RenderClockRateValid(ppm)) return false;
    real = RenderClockAdvance(clock, real);
    if (clock->Phase == RenderClockArmed || clock->Phase == RenderClockActive) return false;
    RenderClockStop(clock, real, clock->Phase);
    clock->RecoverableHns = 0;
    clock->SlowdownAcknowledged = false;
    clock->RatePpm = ppm;
    clock->RateDeadlineReal = ppm ? real + 150000000ull : 0;
    return true;
}

static inline bool RenderClockParametersValid(unsigned interval, unsigned deltaMs)
{
    return interval == 10 ? deltaMs == 0
        : ((interval == 9 || interval == 11) && deltaMs >= 1 && deltaMs <= 500);
}

static inline bool RenderClockSet(RenderClock* clock, unsigned long long real,
    unsigned interval, unsigned deltaMs)
{
    if (!RenderClockParametersValid(interval, deltaMs)) return false;
    real = RenderClockAdvance(clock, real);
    clock->RecoverableHns = 0;
    clock->SlowdownAcknowledged = interval == 10 && clock->Phase == RenderClockCompleted
        && clock->RequestedIntervalTenths == 11 && !clock->RatePpm;
    if (clock->Phase == RenderClockActive)
        clock->NominalFrames = RenderClockScale(real - clock->StartReal, 48000, 10000000);
    RenderClockStop(clock, real, RenderClockCancelled);
    clock->RateFraction = 0;
    if (interval == 10) return true;
    clock->RequestedIntervalTenths = interval;
    clock->DeltaMs = deltaMs;
    clock->ActualFrames = clock->NominalFrames = 0;
    clock->StartReal = 0;
    clock->DeadlineReal = real + 100000000ull; // local 10 second failsafe
    clock->Phase = RenderClockArmed;
    return true;
}

static inline void RenderClockCommit(RenderClock* clock, unsigned long long real, unsigned frames)
{
    real = RenderClockAdvance(clock, real);
    if (clock->Phase == RenderClockArmed) {
        // The just-finished packet ran at the old rate. Start counting at its
        // boundary, so the finite budget measures subsequent PCM completions.
        RenderClockStop(clock, real, RenderClockActive);
        clock->IntervalTenths = clock->RequestedIntervalTenths;
        clock->StartReal = real;
    } else if (clock->Phase == RenderClockActive) {
        clock->ActualFrames += frames;
        clock->NominalFrames = RenderClockScale(real - clock->StartReal, 48000, 10000000);
        const auto more = clock->IntervalTenths == 9 ? clock->ActualFrames : clock->NominalFrames;
        const auto less = clock->IntervalTenths == 9 ? clock->NominalFrames : clock->ActualFrames;
        const auto budget = (unsigned long long)clock->DeltaMs * 48;
        // A late refill callback may never show the exact lead once the
        // timer is nominal. Allow at most the scheduler's 1 ms catch-up
        // margin, with a positive lead and the full PCM span delivered.
        if ((more >= less && more - less >= budget) ||
            (real >= RenderClockExpiry(clock) && clock->ActualFrames >= budget * 10 &&
                more > less && more - less + 48 >= budget))
            RenderClockStop(clock, real, RenderClockCompleted);
    }
}

static inline unsigned long long RenderClockDeadline(RenderClock* clock,
    unsigned long long realNow, unsigned long long virtualDue)
{
    const auto virtualNow = RenderClockNow(clock, realNow);
    if (virtualDue <= virtualNow) return realNow;
    const auto expiry = RenderClockExpiry(clock);
    if (!expiry) return clock->RealOrigin + (virtualDue - clock->VirtualOrigin);
    const auto atExpiry = RenderClockValue(clock, expiry);
    if (virtualDue > atExpiry) return expiry + (virtualDue - atExpiry);
    // Invert from the epoch, rounding up, so fractional HNS cannot schedule a
    // completion before its presentation position. Do not accumulate rounding.
    const auto distance = virtualDue - clock->VirtualOrigin;
    if (clock->RatePpm) {
        const auto rate = (unsigned)(1000000 + clock->RatePpm);
        const auto ticks = distance * 1000000 - clock->RateFraction;
        return clock->RealOrigin + (ticks + rate - 1) / rate;
    }
    const unsigned interval = clock->IntervalTenths;
    const auto scaled = RenderClockScale(distance, interval, 10);
    return clock->RealOrigin + scaled + ((distance % 10) * interval % 10 != 0 ? 1 : 0);
}

static inline long long RenderClockTimerDelay(RenderClock* clock,
    unsigned long long realNow, unsigned long long virtualDue, unsigned long long* glitchHns)
{
    const auto virtualNow = RenderClockNow(clock, realNow);
    if (virtualDue <= virtualNow) {
        // The daemon uses absolute deadlines. Rebasing for every small miss
        // gradually consumes its PCM reserve. Allow 1 ms of catch-up, a
        // quarter of the advertised minimum period, then rebase larger stalls.
        const auto late = virtualNow - virtualDue;
        if (late > 10000) *glitchHns += late;
        return -1;
    }
    // StreamPassCallback reserves -1 for a due packet. A deadline still
    // one HNS ahead must rearm, including after a fractional rate change.
    const auto remaining = RenderClockDeadline(clock, realNow, virtualDue) - realNow;
    return remaining < 2 ? -2 : -(long long)remaining;
}
