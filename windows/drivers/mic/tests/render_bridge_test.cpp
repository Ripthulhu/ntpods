#include "../Common/RenderPackets.h"
#include "../Common/RenderProvider.h"
#include "../Common/MicTiming.h"
#include "../Common/RenderClock.h"
#include "../Common/RenderVolume.h"
#include <algorithm>
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <deque>
#include <limits>
#include <random>
#include <vector>

static uint32_t float_oracle(unsigned sample)
{
    const int value = sample < 0x8000u ? (int)sample : (int)sample - 0x10000;
    const float converted = (float)value / 32768.0f;
    uint32_t bits;
    memcpy(&bits, &converted, sizeof(bits));
    return bits;
}

static void conversion_checks()
{
    assert(RENDER_FRAME_BYTES == 8 && RENDER_READ_MAX_BYTES == 480 * 8);
    assert(RENDER_RING_BYTES == 4800 * 8 && RENDER_PACKET_MAX_BYTES == 2400 * 8);
    for (unsigned sample = 0; sample <= 0xffffu; ++sample)
        assert(RenderS16FloatBits((uint16_t)sample) == float_oracle(sample));
    assert(RenderS16FloatBits(0) == 0);
    assert(RenderS16FloatBits(1) == 0x38000000u);
    assert(RenderS16FloatBits(0xffff) == 0xb8000000u);
    assert(RenderS16FloatBits(0x7fff) == 0x3f7ffe00u);
    assert(RenderS16FloatBits(0x8000) == 0xbf800000u);

    RenderRing ring = {};
    // An unaligned source and a wrapped destination must preserve channel order.
    const unsigned char input[] = {0xff, 0x01, 0x00, 0xff, 0xff, 0xff, 0x7f, 0x00, 0x80};
    ring.Head = ring.Tail = RENDER_RING_BYTES - 8;
    assert(RenderRingWrite(&ring, input + 1, 8, 4));
    uint32_t output[4] = {};
    assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
    const uint32_t expected[] = {0x38000000u, 0xb8000000u, 0x3f7ffe00u, 0xbf800000u};
    assert(std::equal(std::begin(output), std::end(output), std::begin(expected)));

    // FLOAT32 samples below the S16 floor, subnormals and negative zero are bytes.
    const uint32_t quiet[] = {0x00000001u, 0x80000000u, 0x30000000u, 0xb0000000u};
    assert(RenderRingWrite(&ring, quiet, sizeof(quiet), 8));
    assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
    assert(memcmp(output, quiet, sizeof(output)) == 0);
    assert(RenderRingWrite(&ring, input + 1, 8, 4));
    assert(RenderRingWrite(&ring, quiet, sizeof(quiet), 8));
    assert(ring.Count == 32);
    assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
    assert(memcmp(output, expected, sizeof(output)) == 0);
    assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
    assert(memcmp(output, quiet, sizeof(output)) == 0);
    for (unsigned frameBytes : {0u, 2u, 16u})
        assert(!RenderRingWrite(&ring, input, 8, frameBytes));
    assert(!RenderRingWrite(&ring, input, 6, 4));
    assert(!RenderRingWrite(&ring, input, 12, 8));
    assert(ring.Count == 0);

    // The largest PCM16 packet replaces exactly one queued frame and wraps.
    std::vector<uint16_t> maximum(RENDER_PACKET_MAX_BYTES / 2);
    for (unsigned i = 0; i < maximum.size(); ++i) maximum[i] = (uint16_t)(i * 13);
    assert(RenderRingWrite(&ring, input + 1, 4, 4));
    assert(RenderRingWrite(&ring, maximum.data(), RENDER_PACKET_MAX_BYTES, 4));
    assert(!RenderRingWrite(&ring, maximum.data(), RENDER_PACKET_MAX_BYTES + 4, 4));
    assert(ring.DroppedFrames == 1 && ring.Count == RENDER_RING_BYTES);
    uint32_t chunk[RENDER_READ_MAX_BYTES / 4];
    for (unsigned offset = 0; offset < maximum.size(); offset += RENDER_READ_MAX_BYTES / 4) {
        assert(RenderRingTake(&ring, chunk, sizeof(chunk)) == sizeof(chunk));
        for (unsigned i = 0; i < RENDER_READ_MAX_BYTES / 4; ++i)
            assert(chunk[i] == float_oracle(maximum[offset + i]));
    }
    assert(!ring.Count);
}

static void gated_packet_checks()
{
    for (unsigned frameBytes : {4u, 8u}) {
        for (unsigned scenario = 0; scenario < 6; ++scenario) {
            const uint16_t s16[] = {1, 0xffff, 0x7fff, 0x8000};
            const uint32_t f32[] = {0x00000001u, 0x80000000u, 0x30000000u, 0xb0000000u};
            unsigned char packet[16] = {};
            const unsigned length = 2 * frameBytes;
            memcpy(packet, frameBytes == 4 ? (const void*)s16 : (const void*)f32, length);
            RenderPackets submitted = {};
            if (scenario != 4)
                assert(RenderSubmit(&submitted, 0, false, 0, 0, 0, length, frameBytes) == RenderSubmitResult::Accepted);
            RenderVolumeState volume;
            RenderAssignVolume(&volume, -6 * 65536, true);
            volume.Subscribed = true;
            if (scenario == 0) volume.Initialized = false;
            if (scenario == 1) volume.Subscribed = false;
            if (scenario == 3) RenderAssignMute(&volume, true);
            if (scenario == 5) RenderVolumeDisconnect(&volume);
            const unsigned available = RenderPacketLength(&submitted, 0, length, frameBytes);
            const unsigned valid = RenderVolumeSilent(&volume) ? 0 : available;
            memset(packet + valid, 0, length - valid);
            RenderRing ring = {};
            assert(RenderRingWrite(&ring, packet, length, frameBytes));
            uint32_t output[4] = {};
            assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
            for (unsigned channel = 0; channel < 4; ++channel) {
                const uint32_t expected = scenario != 2 ? 0 : frameBytes == 4
                    ? float_oracle(s16[channel]) : f32[channel];
                assert(output[channel] == expected);
            }
        }
    }
}

static void native_layout_checks()
{
    using Result = RenderSubmitResult;
    for (unsigned stride : {0u, 2u, 4u, 8u, 12u, 16u, 24u, 32u, 36u}) {
        for (auto mask : {0ull, 3ull, 0x3full, 0x60full, 0x63full, 0x10000063full}) {
            const bool valid = ((stride == 4 || stride == 8) && mask == 3) ||
                (stride == 24 && (mask == 0x3f || mask == 0x60f)) || (stride == 32 && mask == 0x63f);
            assert(RenderSourceLayoutValid(stride, mask) == valid);
        }
    }
    for (unsigned stride : {24u, 32u}) {
        RenderPackets packets = {};
        const unsigned bytes = stride * 480;
        assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 19200 + stride, stride) == Result::Invalid);
        assert(RenderSubmit(&packets, 0, false, 0, 0, 0, bytes - 4, stride) == Result::Invalid);
        assert(RenderSubmit(&packets, 0, false, 0, 0x200, 8, bytes, stride) == Result::Invalid);
        assert(RenderSubmit(&packets, 0, false, 0, 0x200, stride, 19200, stride) == Result::Accepted);
        assert(RenderPacketLength(&packets, 0, 19200, stride) == stride);
        assert(RenderPacketLength(&packets, 0, 19200, stride) == 0);
        assert(MicBytesToHns(bytes, 48000 * stride) == 100000);
    }
}

static void native_reader_checks()
{
    RenderProvider provider = {};
    RenderProviderOnline(&provider, true);
    RenderProviderOpen(&provider, true);
    provider.Streams = 1;
    auto& ring = provider.Ring;
    assert(!RenderMultichannelReadValid(16, 0));
    assert(!RenderMultichannelReadValid(16 + 481 * 32, 481));
    assert(!RenderMultichannelReadValid(16, std::numeric_limits<unsigned>::max()));
    assert(RenderProviderReady(&provider, 1));
    const uint16_t pcm[] = {0x7fff, 0x8000};
    assert(RenderProviderWrite(&provider, pcm, sizeof(pcm), 4, 3));
    uint32_t converted[12] = {};
    assert(RenderRingTakeMultichannel(&ring, converted, sizeof(converted), ring.Generation, 1) == 24);
    assert(converted[0] == 1 && converted[1] == ring.Generation && converted[2] == 2 && converted[3] == 3);
    assert(converted[4] == float_oracle(pcm[0]) && converted[5] == float_oracle(pcm[1]));

    for (unsigned mask : {3u, 0x3fu, 0x60fu, 0x63fu}) {
        const unsigned channels = mask == 3 ? 2 : mask == 0x63f ? 8 : 6;
        const unsigned stride = channels * 4;
        const unsigned old = ring.Generation;
        assert(RenderProviderReady(&provider, 1));
        const unsigned generation = ring.Generation;
        const unsigned drops = ring.DroppedFrames;
        assert(old != generation && !RenderRingQueuedFrames(&ring));

        // Overflow across a packet boundary. Every sample identifies its channel and frame.
        std::vector<uint32_t> input(5281 * channels);
        for (unsigned i = 0; i < input.size(); ++i) input[i] = 0x3e000000u + i;
        for (unsigned i = 0; i < 11; ++i)
            assert(RenderProviderWrite(&provider, input.data() + i * 480 * channels, 480 * stride, stride, mask));
        assert(RenderProviderWrite(&provider, input.data() + 5280 * channels, stride, stride, mask));
        assert(RenderRingQueuedFrames(&ring) == 4800 && ring.Count == 4800 * stride);
        assert(ring.DroppedFrames - drops == 481);

        constexpr unsigned capacity = 16 + 480 * 32;
        std::vector<uint32_t> output(capacity / 4 + 1, 0xdeadbeefu);
        assert(!RenderRingTakeMultichannel(&ring, output.data(), capacity, old, 480));
        assert(!RenderRingTakeMultichannel(&ring, output.data(), capacity - 4, generation, 480));
        assert(!RenderRingTakeMultichannel(&ring, output.data(), capacity + 4, generation, 480));
        assert(!RenderRingTakeMultichannel(&ring, nullptr, capacity, generation, 480));
        if (mask == 3) {
            assert(!RenderProviderWrite(&provider, input.data(), 32, 32, 0x63f));
        } else {
            assert(!RenderProviderWrite(&provider, input.data(), 8, 8, 3));
        }
        assert(RenderRingQueuedFrames(&ring) == 4800 && ring.DroppedFrames - drops == 481);
        assert(std::all_of(output.begin(), output.end(), [](auto word) { return word == 0xdeadbeefu; }));
        unsigned offset = 481;
        while (offset < 5281) {
            const unsigned limit = offset == 481 ? 1 : 480;
            const unsigned frames = (std::min)(5281 - offset, limit);
            std::fill(output.begin(), output.end(), 0xdeadbeefu);
            const auto used = RenderRingTakeMultichannel(&ring, output.data(), 16 + limit * 32, generation, limit);
            assert(used == 16 + frames * stride);
            assert(output[0] == 1 && output[1] == generation && output[2] == channels && output[3] == mask);
            assert(!memcmp(output.data() + 4, input.data() + offset * channels, frames * stride));
            assert(output[used / 4] == 0xdeadbeefu);
            offset += frames;
            assert(RenderRingQueuedFrames(&ring) == 5281 - offset);
        }
        assert(!RenderRingTakeMultichannel(&ring, output.data(), capacity, generation, 480));
        if (channels == 6)
            assert(!RenderProviderWrite(&provider, input.data(), stride, stride, mask == 0x3f ? 0x60f : 0x3f));
    }
}

static void legacy_surround_checks()
{
    for (unsigned mask : {0x3fu, 0x60fu, 0x63fu}) {
        const unsigned channels = mask == 0x63f ? 8 : 6;
        const unsigned stride = channels * 4;
        RenderRing ring = {};
        ring.Head = ring.Tail = 4799 * stride;
        // Isolated inputs in Windows speaker order cross the ring boundary.
        float input[8 * 8] = {};
        for (unsigned i = 0; i < channels; ++i) input[i * channels + i] = 1.0f;
        assert(RenderRingWrite(&ring, input, channels * stride, stride, mask));
        float output[16] = {};
        RenderStereoRead read = {};
        assert(!RenderRingTake(&ring, output, sizeof(output)));
        assert(!RenderRingTakeCurrent(&ring, output, sizeof(output), ring.Generation - 1, &read));
        assert(RenderRingQueuedFrames(&ring) == channels);
        const auto bytes = RenderRingTakeCurrent(&ring, output, channels * 8, ring.Generation, &read);
        assert(bytes == channels * 8);
        RenderRingFlush(&ring); // A later stream can reuse the ring before the mix finishes.
        RenderFinishStereoRead(&read, output, bytes);
        const float weights[] = {11, 11, 8, 3, 8, 8};
        const float wide[] = {10, 10, 7, 3, 5, 5, 5, 5};
        for (unsigned i = 0; i < channels; ++i) {
            const float gain = (channels == 6 ? weights[i] : wide[i]) / 32.0f;
            assert(output[2 * i] == (i == 3 || !(i & 1) ? gain : 0.0f));
            assert(output[2 * i + 1] == (i == 2 || (i & 1) ? gain : 0.0f));
        }
        assert(!ring.Count && !ring.DroppedFrames);
        for (float sample : {-2.0f, -1.0f, 1.0f, 2.0f}) {
            std::fill_n(input, channels, sample);
            assert(RenderRingWrite(&ring, input, stride, stride, mask));
            assert(RenderRingTake(&ring, output, sizeof(output), &read) == 8);
            RenderFinishStereoRead(&read, output, 8);
            assert(output[0] == (sample < 0 ? -0.9375f : 0.9375f) && output[1] == output[0]);
        }
        std::fill_n(input, channels, 0.0f);
        input[0] = -0.5f;
        input[1] = 1.0f / 65536.0f;
        assert(RenderRingWrite(&ring, input, stride, stride, mask));
        assert(RenderRingTake(&ring, output, 8, &read) == 8);
        RenderFinishStereoRead(&read, output, 8);
        const float front = (channels == 6 ? 11.0f : 10.0f) / 32.0f;
        assert(output[0] == input[0] * front && output[1] == input[1] * front);
        const uint32_t invalid[] = {0x7fc00000, 0xff800000, 0x7f800000, 0x80000000, 0, 1, 0, 0};
        assert(RenderRingWrite(&ring, invalid, stride, stride, mask));
        assert(RenderRingTake(&ring, output, 8, &read) == 8);
        RenderFinishStereoRead(&read, output, 8);
        assert(output[0] == 0 && output[1] == 0);

        std::vector<float> full(480 * channels, 0.125f);
        std::vector<float> stereo(961, -1.0f);
        assert(RenderRingWrite(&ring, full.data(), 480 * stride, stride, mask));
        assert(RenderRingTake(&ring, stereo.data(), 3840, &read) == 3840);
        RenderFinishStereoRead(&read, stereo.data(), 3840);
        assert(std::all_of(stereo.begin(), stereo.end() - 1, [](float x) { return x == 0.1171875f; }));
        assert(stereo.back() == -1.0f && !read.Channels);
        assert(std::all_of(std::begin(read.Data), std::end(read.Data), [](auto x) { return x == 0; }));
    }
}

static void ring_checks()
{
    struct Guarded {
        uint64_t before = 0x1122334455667788ull;
        RenderRing ring = {};
        uint64_t after = 0x8877665544332211ull;
    } guarded;
    auto& ring = guarded.ring;
    std::deque<uint64_t> expected;
    std::mt19937 random(382);
    unsigned sample = 0, dropped = 0;
    for (unsigned step = 0; step < 20000; ++step) {
        if (step % 193 == 0) {
            RenderRingFlush(&ring);
            expected.clear();
            assert(std::all_of(ring.Data, ring.Data + sizeof(ring.Data), [](auto x) { return x == 0; }));
        } else if (random() % 3 != 0) {
            std::vector<uint64_t> data(1 + random() % (RENDER_PACKET_MAX_BYTES / 8));
            for (auto& frame : data) frame = ++sample;
            assert(RenderRingWrite(&ring, data.data(), (unsigned)data.size() * 8));
            expected.insert(expected.end(), data.begin(), data.end());
            while (expected.size() > RENDER_RING_BYTES / 8) { expected.pop_front(); ++dropped; }
        } else {
            std::vector<uint64_t> output(1 + random() % (RENDER_READ_MAX_BYTES / 8), 0xfefefefe);
            const unsigned count = RenderRingTake(&ring, output.data(), output.size() * 8) / 8;
            assert(count == (std::min)(expected.size(), output.size()));
            for (unsigned index = 0; index < count; ++index) {
                assert(output[index] == expected.front());
                expected.pop_front();
            }
            for (size_t index = count; index < output.size(); ++index) assert(output[index] == 0xfefefefe);
        }
        assert(ring.Count == expected.size() * 8);
        assert(ring.DroppedFrames == dropped);
        assert(guarded.before == 0x1122334455667788ull && guarded.after == 0x8877665544332211ull);
    }
    for (size_t length = 0; length <= RENDER_READ_MAX_BYTES + 8; ++length) {
        assert(RenderReadLengthValid(length) == (length != 0 && length <= RENDER_READ_MAX_BYTES && length % 8 == 0));
    }
    assert(!RenderReadLengthValid(std::numeric_limits<size_t>::max()));
    uint64_t output;
    assert(!RenderRingWrite(&ring, &output, 2));
    assert(!RenderRingWrite(&ring, &output, RENDER_PACKET_MAX_BYTES + 4));
    assert(RenderRingTake(&ring, &output, 3) == 0);
}

static void stalled_reader_checks()
{
    RenderProvider provider = {};
    RenderProviderOnline(&provider, true);
    RenderProviderOpen(&provider, true);
    assert(RenderProviderReady(&provider, 1));
    provider.Streams = 1;
    auto& ring = provider.Ring;
    const unsigned generation = ring.Generation;
    const unsigned baseline = std::numeric_limits<unsigned>::max() - 479;
    ring.DroppedFrames = baseline;

    // A 170 ms stall overwrites 70 ms. Only the newest 100 ms can be read.
    uint64_t packet[480], output[480];
    for (unsigned tick = 0; tick < 17; ++tick) {
        std::fill(std::begin(packet), std::end(packet), tick);
        assert(RenderProviderWrite(&provider, packet, sizeof(packet)));
        if (tick == 10) assert(ring.DroppedFrames == 0);
    }
    assert(ring.DroppedFrames - baseline == 7 * 480);
    assert(ring.Count == RENDER_RING_BYTES && ring.Generation == generation);
    for (unsigned tick = 7; tick < 17; ++tick) {
        assert(RenderRingTakeCurrent(&ring, output, sizeof(output), generation) == sizeof(output));
        assert(std::all_of(std::begin(output), std::end(output),
            [tick](auto frame) { return frame == tick; }));
    }
    assert(!RenderRingTakeCurrent(&ring, output, sizeof(output), generation));
    assert(ring.Count == 0 && ring.DroppedFrames - baseline == 7 * 480);

    assert(RenderProviderReady(&provider, 0));
    assert(RenderProviderReady(&provider, 1));
    assert(RenderProviderWrite(&provider, packet, sizeof(packet)));
    assert(!RenderRingTakeCurrent(&ring, output, sizeof(output), generation));
    assert(ring.Count == sizeof(packet) && ring.DroppedFrames - baseline == 7 * 480);
    RenderProviderOpen(&provider, false);
    RenderProviderOpen(&provider, true);
    assert(ring.Count == 0 && ring.DroppedFrames == 0);
}

static void delayed_render_checks()
{
    using Result = RenderSubmitResult;
    constexpr unsigned long long period = 100000; // 480 frames
    for (unsigned current : {1u, 0xffffffffu}) {
        RenderPackets packets = {};
        // After notifying Windows of current - 1, the freed slot belongs
        // to current + 1. Advancing immediately would reject its submission.
        assert(RenderPacketDelay(&packets, current, true, -1, period) == -10000);
        assert(RenderPacketDelay(&packets, current, false, -1, period) == -1);
        assert(RenderPacketDelay(&packets, current, true, -60000, period) == -60000);
        assert(RenderPacketDelay(&packets, current, true, -1, 20000) == -5000);
        assert(RenderSubmit(&packets, current, true, current + 1, 0, 0, 3840, 8) == Result::Accepted);
        assert(RenderPacketDelay(&packets, current, true, -1, period) == -1);
        assert(RenderPacketLength(&packets, current + 1, 3840, 8) == 3840);
        assert(RenderSubmit(&packets, current + 1, true, current + 1, 0, 0, 3840, 8) == Result::Late);
        packets.EndOfStream = true;
        assert(RenderPacketDelay(&packets, current, true, -1, period) == -1);
    }

    // Repeated callbacks 12 ms late must not permanently consume 2 ms
    // of queued audio each time. A larger stall still rebases.
    RenderClock clock = {};
    RenderClockReset(&clock, 0);
    RenderPackets packets = {};
    unsigned long long rebase = 0;
    for (unsigned n = 1; n <= 100; n += 3) {
        const auto now = n * period + 120000;
        unsigned long long slip = 0;
        const auto due = RenderClockTimerDelay(&clock, now, (n + 1) * period + rebase, &slip);
        rebase += RenderPacketRebase(slip, period);
        assert(slip == 20000 && !rebase);
        const auto delay = RenderPacketDelay(&packets, n, true, due, period);
        assert(delay == -10000);
        const auto next = RenderClockTimerDelay(&clock, now + 10000, (n + 2) * period, &slip);
        assert(next == -70000);
    }
    assert(RenderPacketRebase(10000, 40000) == 0);
    assert(RenderPacketRebase(10001, 40000) == 10001);
    assert(RenderPacketRebase(50001, 400000) == 50001);
}

static void render_recovery_checks()
{
    RenderClock clock = {};
    RenderClockReset(&clock, 0);
    unsigned long long offset = 0;
    assert(RenderClockSet(&clock, 0, 11, 10));
    RenderClockCommit(&clock, 0, 480);
    for (unsigned n = 1; n <= 10; ++n)
        RenderClockCommit(&clock, n * 110000ull, 480);
    assert(clock.Phase == RenderClockCompleted && !clock.SlowdownAcknowledged);
    assert(RenderClockSet(&clock, 1100000, 10, 0));
    assert(clock.SlowdownAcknowledged && clock.Phase == RenderClockCancelled);
    const auto settled = clock;
    const auto value = RenderClockValue(&clock, 1200000);

    // Nothing to repay on a minor slip. A large slip is repaid at 1%
    // only when the upcoming completion leaves enough time to refill.
    assert(RenderPacketSchedule(&clock, -1, 25000, 100000, true, &offset) == -1);
    assert(!offset && !clock.RecoverableHns);
    assert(RenderPacketSchedule(&clock, -1, 180000, 100000, true, &offset) == -1);
    assert(RenderPacketSchedule(&clock, -90000, 0, 100000, true, &offset) == -90000);
    unsigned long long ignored = 0;
    assert(RenderClockTimerDelay(&clock, 1200000, value + 100000, &ignored) == -100000);
    assert(!ignored && offset == 180000 && clock.RecoverableHns == offset);
    for (unsigned n = 0; n < 180; ++n) {
        assert(RenderPacketSchedule(&clock, -100000, 0, 100000, true, &offset) == -99000);
        assert(offset == (179 - n) * 1000 && clock.RecoverableHns == offset);
    }
    assert(RenderPacketSchedule(&clock, -100000, 0, 100000, true, &offset) == -100000);
    assert(RenderClockValue(&clock, 1200000) == value);
    assert(clock.ActualFrames == settled.ActualFrames && clock.NominalFrames == settled.NominalFrames);

    // Never collect more than 20 ms, or pay off an unrelated old rebase.
    assert(RenderPacketSchedule(&clock, -1, 220000, 50000, true, &offset) == -1);
    assert(clock.RecoverableHns == 200000 && offset == 220000);
    for (unsigned n = 0; n < 400; ++n)
        assert(RenderPacketSchedule(&clock, -50000, 0, 50000, true, &offset) == -49500);
    assert(offset == 20000 && !clock.RecoverableHns);
    for (unsigned period : {39999u, 100001u, 100000u}) {
        RenderPacketSchedule(&clock, -1, 30000, 100000, true, &offset);
        assert(clock.RecoverableHns == 30000);
        assert(RenderPacketSchedule(&clock, -100000, 0, period, period != 100000, &offset) == -100000);
        assert(!clock.RecoverableHns);
    }
    RenderPacketSchedule(&clock, -1, 250001, 100000, true, &offset);
    assert(!clock.RecoverableHns);
    RenderPacketSchedule(&clock, -1, 30000, 100000, true, &offset);
    assert(RenderClockSetRate(&clock, 1200000, 95));
    assert(!clock.RecoverableHns && !clock.SlowdownAcknowledged);
    clock = settled;
    RenderPacketSchedule(&clock, -1, 30000, 100000, true, &offset);
    RenderClockReset(&clock, 1200000);
    assert(!clock.RecoverableHns && !clock.SlowdownAcknowledged);
    assert(RenderClockSet(&clock, 1200000, 11, 10));
    assert(RenderClockSet(&clock, 1200000, 10, 0)); // cancelled before completion
    RenderPacketSchedule(&clock, -1, 30000, 100000, true, &offset);
    assert(!clock.RecoverableHns && !clock.SlowdownAcknowledged);
}

static void packet_checks()
{
    RenderPackets packets = {};
    using Result = RenderSubmitResult;
    assert(RenderSubmit(&packets, 0, false, 0, 0, 9999, 1920) == Result::Accepted);
    assert(RenderSubmit(&packets, 0, false, 2, 0, 0, 1920) == Result::Overrun);
    assert(RenderSubmit(&packets, 0, false, 1, 0x200, 480, 1920) == Result::Accepted);
    assert(RenderSubmit(&packets, 1, true, 2, 0, 0, 1920) == Result::Ended);
    assert(RenderPacketLength(&packets, 0, 1920) == 1920);
    assert(RenderPacketLength(&packets, 0, 1920) == 0);
    assert(RenderPacketLength(&packets, 1, 1920) == 480);
    assert(RenderPacketLength(&packets, 3, 1920) == 0);
    assert(RenderSubmit(&packets, 1, true, 2, 0, 0, 1920) == Result::Ended);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 1, true, 1, 0, 0, 1920) == Result::Late);
    assert(RenderSubmit(&packets, 1, true, 0, 0, 0, 1920) == Result::Late);
    assert(RenderSubmit(&packets, 1, true, 2, 0x200, 0, 1920) == Result::Accepted);
    assert(RenderPacketLength(&packets, 2, 1920) == 0);
    assert(RenderSubmit(&packets, 2, true, 3, 0, 0, 1920) == Result::Ended);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 1, true, 2, 0x200, 1921, 1920) == Result::Invalid);
    assert(RenderSubmit(&packets, 1, true, 2, 0x200, 2, 1920) == Result::Invalid);
    assert(RenderSubmit(&packets, 1, true, 2, 0x400, 0, 1920) == Result::Invalid);
    assert(RenderSubmit(&packets, 0xffffffffu, true, 0, 0, 0, 1920) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 1920) == 1920);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 9600) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 1920) == 0);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 9600) == Result::Accepted);
    RenderResetPackets(&packets);
    assert(RenderPacketLength(&packets, 0, 1920) == 0);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 1920) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 1920) == 1920);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 0, false, 0, 0x200, 4, 1920, 4) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 1920, 4) == 4);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 0, false, 0, 0x200, 4, 3840, 8) == Result::Invalid);
    assert(RenderSubmit(&packets, 0, false, 0, 0x200, 8, 3840, 8) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 3840, 8) == 8);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 19204, 4) == Result::Invalid);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 19200, 4) == Result::Accepted);
    assert(RenderPacketLength(&packets, 0, 19200, 4) == 19200);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 19200, 8) == Result::Accepted);
    RenderResetPackets(&packets);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 19208, 8) == Result::Invalid);
    assert(RenderSubmit(&packets, 0, false, 0, 0, 0, 3840, 0) == Result::Invalid);
    assert(RenderPacketLength(&packets, 0, 3840, 0) == 0);

    for (unsigned current : {0u, 0xffffffffu}) {
        RenderResetPackets(&packets);
        const unsigned next = current + 1;
        assert(RenderSubmit(&packets, current, false, current, 0, 0, 1920) == Result::Accepted);
        assert(RenderSubmit(&packets, current, false, next, 0, 0, 1920) == Result::Accepted);
        assert(RenderSubmit(&packets, current, false, current, 0x200, 480, 1920) == Result::Accepted);
        assert(RenderPacketLength(&packets, current, 1920) == 480);
        assert(RenderPacketLength(&packets, next, 1920) == 0);
    }
}

static void pause_restart_generation_checks()
{
    RenderRing ring = {};
    uint64_t oldPacket[480], newPacket[480], output[480];
    std::fill(std::begin(oldPacket), std::end(oldPacket), 0x11112222u);
    std::fill(std::begin(newPacket), std::end(newPacket), 0x33334444u);
    assert(RenderRingWrite(&ring, oldPacket, sizeof(oldPacket)));
    assert(RenderRingTake(&ring, output, 256) == 256);
    const unsigned observedGeneration = ring.Generation;
    const unsigned observedDrops = ring.DroppedFrames;

    // Last-client Pause and Run can both occur before the next status read.
    RenderRingFlush(&ring);
    RenderRingFlush(&ring);
    assert(RenderRingWrite(&ring, newPacket, sizeof(newPacket)));
    assert(ring.Generation == observedGeneration + 2);
    assert(ring.DroppedFrames == observedDrops);
    // A read already in flight still carries the old generation. Do not
    // consume the new stream's onset even if it fits a single read.
    const unsigned tail = ring.Tail;
    std::fill(std::begin(output), std::end(output), 0xaaaabbbbu);
    assert(RenderRingTakeCurrent(&ring, output, sizeof(output), observedGeneration) == 0);
    assert(ring.Tail == tail && ring.Count == sizeof(newPacket) && ring.DroppedFrames == observedDrops);
    assert(std::all_of(std::begin(output), std::end(output), [](auto x) { return x == 0xaaaabbbbu; }));
    assert(RenderRingTakeCurrent(&ring, output, sizeof(output), ring.Generation) == sizeof(newPacket));
    assert(std::equal(std::begin(newPacket), std::end(newPacket), std::begin(output)));

    ring.Generation = std::numeric_limits<unsigned>::max();
    RenderRingFlush(&ring);
    assert(ring.Generation == 0 && ring.Count == 0);
    // Zero after wrap is a real generation. Check partial reads and the same
    // bounds as READ_PCM, including a wrapped stereo pair.
    ring.Head = ring.Tail = RENDER_RING_BYTES - RENDER_FRAME_BYTES;
    const uint64_t onset[] = {0x1122334455667788ull, 0x8877665544332211ull};
    assert(RenderRingWrite(&ring, onset, sizeof(onset)));
    assert(!RenderRingTakeCurrent(&ring, output, sizeof(onset), std::numeric_limits<unsigned>::max()));
    assert(!RenderRingTakeCurrent(&ring, output, RENDER_FRAME_BYTES - 1, 0));
    assert(!RenderRingTakeCurrent(&ring, output, RENDER_READ_MAX_BYTES + RENDER_FRAME_BYTES, 0));
    assert(!RenderRingTakeCurrent(&ring, nullptr, RENDER_FRAME_BYTES, 0));
    assert(RenderRingTakeCurrent(&ring, output, RENDER_FRAME_BYTES, 0) == RENDER_FRAME_BYTES);
    assert(output[0] == onset[0] && ring.Count == RENDER_FRAME_BYTES);
    assert(RenderRingTake(&ring, output, sizeof(output)) == RENDER_FRAME_BYTES);
    assert(output[0] == onset[1] && ring.Count == 0);
    RenderRingFlush(&ring);
    assert(ring.Generation == 1);
}

static void stereo_clock_checks()
{
    const unsigned bytesPerSecond = 48000 * 8;
    const unsigned packetBytes = 480 * 8;
    RenderRing ring = {};
    uint64_t packet[480], output[480];
    unsigned totalFrames = 0;
    for (unsigned tick = 0; tick < 6000; ++tick) {
        for (unsigned i = 0; i < 480; ++i) packet[i] = tick * 480 + i;
        assert(RenderRingWrite(&ring, packet, sizeof(packet)));
        assert(RenderRingTake(&ring, output, sizeof(output)) == packetBytes);
        assert(std::equal(std::begin(packet), std::end(packet), std::begin(output)));
        totalFrames += 480;
        const auto elapsed = MicBytesToHns((uint64_t)(tick + 1) * packetBytes, bytesPerSecond);
        assert(MicPositionBytes(0, elapsed, 0, bytesPerSecond) / 8 == totalFrames);
    }
    assert(totalFrames == 60 * 48000 && ring.Count == 0 && ring.DroppedFrames == 0);
    assert(MicBytesToHns(packetBytes, bytesPerSecond) == 100000);
    assert(MicPositionBytes(38400, 200000, 100000, bytesPerSecond) == 42240);
}

static void provider_checks()
{
    RenderProvider first = {}, second = {};
    const uint64_t sample = 0x1234abcd;
    uint64_t output = 0;
    RenderProviderOnline(&first, true);
    RenderProviderOnline(&second, true);
    first.Streams = second.Streams = 1;
    assert(!RenderProviderReady(&first, 1));
    RenderProviderOpen(&first, true);
    RenderProviderOpen(&second, true);
    assert(!RenderProviderWrite(&first, &sample, sizeof(sample)));
    assert(!RenderProviderConnected(&first) && first.Ring.Count == 0);
    assert(!RenderProviderReady(&first, 2));
    assert(RenderProviderReady(&first, 1));
    assert(RenderProviderConnected(&first) && !RenderProviderConnected(&second));
    assert(RenderProviderWrite(&first, &sample, sizeof(sample)));
    assert(first.Ring.Count == sizeof(sample) && second.Ring.Count == 0);

    // Reconfiguring a codec clears old PCM while preserving the open endpoint.
    const unsigned generation = first.Ring.Generation;
    assert(RenderProviderReady(&first, 0));
    assert(RenderProviderConnected(&first) && first.Ring.Count == 0);
    assert(first.Ring.Generation == generation + 1);
    assert(!RenderProviderWrite(&first, &sample, sizeof(sample)));
    assert(RenderRingTake(&first.Ring, &output, sizeof(output)) == 0);
    assert(RenderProviderReady(&first, 1));
    assert(RenderProviderWrite(&first, &sample, sizeof(sample)));
    assert(RenderRingTake(&first.Ring, &output, sizeof(output)) == sizeof(output));
    assert(output == sample);

    RenderProviderOpen(&first, false);
    assert(!RenderProviderConnected(&first) && !first.Ready && first.Ring.Count == 0);
    RenderProviderOpen(&first, true);
    assert(!RenderProviderConnected(&first));
    assert(RenderProviderReady(&first, 1));
    assert(RenderProviderWrite(&first, &sample, sizeof(sample)));
    RenderProviderOnline(&first, false);
    assert(!RenderProviderConnected(&first) && !first.Ready && first.Ring.Count == 0);
    assert(!RenderProviderReady(&first, 1));
    RenderProviderOnline(&first, true);
    assert(!RenderProviderConnected(&first));
    assert(RenderProviderReady(&first, 1));
    first.Streams = 0;
    assert(!RenderProviderWrite(&first, &sample, sizeof(sample)));
    assert(first.Ring.Count == 0);
}

static void restart_during_adjustment_checks()
{
    for (unsigned interval : {9u, 11u}) {
        RenderProvider provider = {};
        RenderClock clock = {};
        RenderProviderOnline(&provider, true);
        RenderProviderOpen(&provider, true);
        provider.Streams = 1;
        assert(RenderProviderReady(&provider, 1));
        const auto previous = provider.Ring.Generation;
        RenderClockReset(&clock, 0);
        assert(RenderClockSet(&clock, 0, interval, 20));
        uint16_t pcm[480] = {0x4000u, 0xc000u};
        assert(RenderProviderWrite(&provider, pcm, sizeof(pcm), 4));
        RenderClockCommit(&clock, 50000, 240);
        const auto now = 50000ull + interval * 2500u;
        assert(RenderClockNow(&clock, now) == 75000);
        assert(RenderProviderReady(&provider, 0));
        RenderClockReset(&clock, now);
        assert(!RenderProviderWrite(&provider, pcm, sizeof(pcm), 4));
        assert(RenderProviderReady(&provider, 1));
        RenderClockReset(&clock, now);
        // Half of the next 5 ms period has elapsed. A reset keeps that phase.
        assert(RenderClockDeadline(&clock, now, 100000) == now + 25000);
        assert(clock.Phase == RenderClockIdle && provider.Ring.Count == 0);
        assert(!RenderProviderWrite(&provider, pcm, sizeof(pcm) - 1, 4));
        assert(RenderProviderWrite(&provider, pcm, sizeof(pcm), 4));
        uint32_t output[480] = {};
        assert(!RenderRingTakeCurrent(&provider.Ring, output, sizeof(output), previous));
        assert(RenderRingTakeCurrent(&provider.Ring, output, sizeof(output), provider.Ring.Generation)
            == sizeof(output));
        assert(output[0] == float_oracle(0x4000u) && output[1] == float_oracle(0xc000u));
        assert(provider.Ring.Count == 0 && provider.Ring.DroppedFrames == 0);
    }
}

static void finite_clock_checks()
{
    constexpr uint64_t epoch = 1234567890123ull;
    for (unsigned interval : {9u, 11u}) {
        RenderClock clock = {};
        RenderClockReset(&clock, epoch);
        assert(RenderClockNow(&clock, epoch) == epoch);
        assert(!RenderClockSet(&clock, epoch, 8, 40));
        assert(!RenderClockSet(&clock, epoch, interval, 0));
        assert(!RenderClockSet(&clock, epoch, interval, 501));
        assert(!RenderClockSet(&clock, epoch, 10, 1));
        assert(RenderClockSet(&clock, epoch, interval, 40));
        assert(clock.Phase == RenderClockArmed && clock.IntervalTenths == 10);
        const auto start = epoch + 100000;
        RenderClockCommit(&clock, start, 480);
        assert(clock.Phase == RenderClockActive && clock.ActualFrames == 0);
        assert(RenderClockNow(&clock, start) == start);
        uint64_t real = start;
        uint64_t previousPosition = 0;
        unsigned packets = 0;
        while (clock.Phase == RenderClockActive) {
            // Completion deadline and presentation use the very same map.
            const auto virtualDue = start + (uint64_t)(++packets) * 100000;
            const auto due = RenderClockDeadline(&clock, real, virtualDue);
            assert(due - real == interval * 10000);
            assert(RenderClockNow(&clock, due - 1) < virtualDue);
            assert(RenderClockNow(&clock, due) == virtualDue);
            const auto position = MicPositionBytes(0, RenderClockNow(&clock, due) - start, 0, 192000);
            assert(position >= previousPosition && position == (uint64_t)packets * 1920);
            previousPosition = position;
            real = due;
            RenderClockCommit(&clock, real, 480);
            assert(packets <= 40);
        }
        assert(packets == 40 && clock.Phase == RenderClockCompleted && clock.IntervalTenths == 10);
        assert(clock.ActualFrames == 19200);
        assert(clock.NominalFrames == (interval == 9 ? 17280u : 21120u));
        const auto value = RenderClockNow(&clock, real);
        assert(RenderClockNow(&clock, real + 10000000) == value + 10000000);
        assert(RenderClockSet(&clock, real + 10000000, 10, 0));
        assert(clock.Phase == RenderClockCancelled);
        assert(RenderClockNow(&clock, real + 10000000) == value + 10000000);

        // Cancellation and provider/generation reset preserve position, with
        // no finite adjustment surviving the new source generation.
        real += 20000000;
        assert(RenderClockSet(&clock, real, interval, 100));
        RenderClockCommit(&clock, real, 480);
        const auto beforeCancel = RenderClockNow(&clock, real + 300000);
        assert(RenderClockSet(&clock, real + 300000, 10, 0));
        assert(RenderClockNow(&clock, real + 300000) == beforeCancel);
        assert(RenderClockNow(&clock, real + 400000) == beforeCancel + 100000);
        assert(RenderClockSet(&clock, real + 400000, interval, 100));
        RenderClockCommit(&clock, real + 400000, 480);
        const auto beforeReset = RenderClockNow(&clock, real + 600000);
        RenderClockReset(&clock, real + 600000);
        assert(clock.Phase == RenderClockIdle && clock.IntervalTenths == 10);
        assert(clock.ActualFrames == 0 && clock.DeadlineReal == 0);
        assert(RenderClockNow(&clock, real + 600000) == beforeReset);
        assert(RenderClockNow(&clock, real + 700000) == beforeReset + 100000);
    }
}

static void clock_expiry_and_delay_checks()
{
    constexpr uint64_t epoch = 1234567890123ull;
    for (unsigned interval : {9u, 11u}) {
        RenderClock clock = {};
        RenderClockReset(&clock, epoch);
        assert(RenderClockSet(&clock, epoch, interval, 500));
        RenderClockCommit(&clock, epoch, 480);
        const auto expiry = epoch + 100000000;
        const auto expiryValue = RenderClockValue(&clock, expiry);
        // Timer inversion must account for the switch to nominal at expiry.
        assert(RenderClockValue(&clock, expiry + 12345) == expiryValue + 12345);
        assert(RenderClockDeadline(&clock, expiry - 100, expiryValue + 12345) == expiry + 12345);
        const auto before = RenderClockNow(&clock, expiry - 1);
        assert(clock.Phase == RenderClockActive);
        assert(RenderClockNow(&clock, expiry + 20000000) == expiryValue + 20000000);
        assert(clock.Phase == RenderClockExpired && clock.IntervalTenths == 10);
        assert(clock.ActualFrames == 0 && clock.NominalFrames == 480000);
        assert(expiryValue >= before && expiryValue - before <= 2);
        RenderClockCommit(&clock, expiry + 30000000, 480);
        assert(clock.Phase == RenderClockExpired && clock.ActualFrames == 0);

        RenderClockReset(&clock, expiry + 40000000);
        assert(RenderClockSet(&clock, expiry + 40000000, interval, 20));
        // No first packet: expiry is still local and finite, no speed change.
        const auto idleStart = RenderClockNow(&clock, expiry + 40000000);
        assert(RenderClockNow(&clock, expiry + 240000000) == idleStart + 200000000);
        assert(clock.Phase == RenderClockExpired && clock.ActualFrames == 0);
    }

    RenderClock clock = {};
    RenderClockReset(&clock, epoch);
    assert(RenderClockSet(&clock, epoch, 9, 10));
    RenderClockCommit(&clock, epoch, 480);
    // 100 ms elapsed would accrue >10 ms from the requested rate alone, but
    // only one actual packet arrived. It cannot count as a completed budget.
    assert(RenderClockNow(&clock, epoch + 1000000) - epoch == 1100000);
    assert(clock.Phase == RenderClockActive);
    RenderClockCommit(&clock, epoch + 1000000, 480);
    assert(clock.Phase == RenderClockActive && clock.ActualFrames == 480 && clock.NominalFrames == 4800);
    const auto virtualNow = RenderClockNow(&clock, epoch + 1000000);
    unsigned long long glitch = 17;
    assert(RenderClockTimerDelay(&clock, epoch + 1000000, virtualNow - 300, &glitch) == -1);
    assert(glitch == 17);
    assert(RenderClockTimerDelay(&clock, epoch + 1000000, virtualNow - 10300, &glitch) == -1);
    assert(glitch == 10317);
    assert(RenderClockTimerDelay(&clock, epoch + 1000000, virtualNow + 100000, &glitch) < 0);
    assert(glitch == 10317);

    // A late slow packet can fulfill a real frame deficit. Completion still
    // happens on that commit, not on a query that merely predicts the drift.
    RenderClockReset(&clock, epoch + 2000000);
    assert(RenderClockSet(&clock, epoch + 2000000, 11, 20));
    RenderClockCommit(&clock, epoch + 2000000, 480);
    (void)RenderClockNow(&clock, epoch + 2400000);
    assert(clock.Phase == RenderClockActive);
    const auto before = RenderClockNow(&clock, epoch + 2400000);
    RenderClockCommit(&clock, epoch + 2400000, 480);
    assert(clock.Phase == RenderClockCompleted && clock.ActualFrames == 480 && clock.NominalFrames == 1920);
    assert(RenderClockNow(&clock, epoch + 2400000) == before);

    RenderClockReset(&clock, epoch + 3000000);
    assert(RenderClockSet(&clock, epoch + 3000000, 9, 100));
    RenderClockCommit(&clock, epoch + 3000000, 480);
    const auto packetStart = RenderClockNow(&clock, epoch + 3000000);
    const auto armedDue = RenderClockDeadline(&clock, epoch + 3000000, packetStart + 100000);
    assert(RenderClockSet(&clock, epoch + 3045000, 10, 0));
    // An already armed fast timer is now early. The render callback rechecks
    // this deadline and rearms rather than publishing premature completion.
    assert(RenderClockNow(&clock, armedDue) < packetStart + 100000);
    glitch = 0;
    assert(RenderClockTimerDelay(&clock, armedDue, packetStart + 100000, &glitch) == -5000);
    assert(RenderClockNow(&clock, armedDue + 5000) == packetStart + 100000);
}

static void fractional_clock_checks()
{
    constexpr uint64_t epoch = (1ull << 54) + 71;
    for (int ppm : {-1000, -92, -1, 1, 92, 1000}) {
        RenderClock clock = {};
        RenderClockReset(&clock, epoch);
        assert(RenderClockSetRate(&clock, epoch, ppm));
        assert(!RenderClockSetRate(&clock, epoch + 100, 1001));
        assert(!RenderClockSetRate(&clock, epoch + 100, -1001));
        const auto expiry = epoch + 150000000;
        const uint64_t atExpiry = epoch + 150ull * (unsigned)(1000000 + ppm);
        assert(clock.RatePpm == ppm && clock.RateDeadlineReal == expiry);
        assert(RenderClockNow(&clock, epoch - 1) == epoch);
        assert(RenderClockValue(&clock, expiry) == atExpiry);
        assert(RenderClockValue(&clock, expiry + epoch) == atExpiry + epoch);
        for (auto target : {epoch + 1, epoch + 100000, atExpiry - 1, atExpiry, atExpiry + 1, atExpiry + epoch}) {
            const auto due = RenderClockDeadline(&clock, epoch, target);
            assert(RenderClockValue(&clock, due - 1) < target);
            assert(RenderClockValue(&clock, due) >= target);
            unsigned long long glitch = 0;
            const auto delay = RenderClockTimerDelay(&clock, epoch, target, &glitch);
            assert(delay == (due == epoch + 1 ? -2 : -(long long)(due - epoch)));
            auto wake = clock;
            assert(RenderClockTimerDelay(&wake, due - 1, target, &glitch) == -2);
            assert(RenderClockTimerDelay(&wake, due, target, &glitch) == -1);
            assert(!glitch);
        }
        RenderClockCommit(&clock, expiry - 1, 480);
        assert(clock.RatePpm == ppm && clock.Phase == RenderClockIdle);
        assert(RenderClockNow(&clock, expiry + 777) == atExpiry + 777);
        assert(!clock.RatePpm && !clock.RateDeadlineReal && clock.Phase == RenderClockIdle);
        assert(RenderClockValue(&clock, expiry - 1) == atExpiry);
    }

    // Uneven updates, including time at nominal speed, must retain sub-HNS
    // phase. Compare an hour of packet deadlines with one exact time integral.
    RenderClock clock = {};
    RenderClockReset(&clock, epoch);
    uint64_t real = epoch, integral = 0;
    std::mt19937 random(17);
    for (unsigned step = 0; step < 720; ++step) {
        const int ppm = step % 7 ? (int)(random() % 2001) - 1000 : 0;
        const auto elapsed = 50000000ull + random() % 10000;
        const auto start = epoch + integral / 1000000;
        assert(RenderClockSetRate(&clock, real, ppm));
        assert(RenderClockNow(&clock, real) == start);
        assert(clock.RateDeadlineReal == (ppm ? real + 150000000 : 0));
        const auto rate = (unsigned)(1000000 + ppm);
        for (uint64_t offset = 100000; offset < 49000000; offset += 100000) {
            const auto due = RenderClockDeadline(&clock, real, start + offset);
            const auto atDue = integral + (due - real) * rate;
            const auto target = (start + offset - epoch) * 1000000;
            assert(atDue - rate < target && atDue >= target);
        }
        integral += elapsed * rate;
        real += elapsed;
        assert(RenderClockNow(&clock, real) == epoch + integral / 1000000);
    }
}

static void fractional_clock_transition_checks()
{
    // Two half-HNS corrections still add up across an expired rate and a
    // nominal gap. A delayed update must not extend the expired adjustment.
    RenderClock expired = {};
    assert(RenderClockSetRate(&expired, 0, 1000));
    assert(RenderClockSetRate(&expired, 500, -1000));
    const auto expiry = expired.RateDeadlineReal;
    assert(RenderClockSetRate(&expired, expiry + 10000, 1000));
    assert(RenderClockNow(&expired, expiry + 10500) == expiry + 10501 - 150000);

    for (unsigned interval : {9u, 11u}) {
        RenderClock clock = {};
        RenderClockReset(&clock, 500);
        assert(RenderClockSetRate(&clock, 500, 1000));
        assert(RenderClockSetRate(&clock, 1000, 1000));
        assert(RenderClockSetRate(&clock, 900, 1000));
        assert(RenderClockNow(&clock, 1000) == 1000);
        assert(RenderClockNow(&clock, 1500) == 1501);
        assert(RenderClockSet(&clock, 1500, interval, 1));
        assert(!clock.RatePpm && !clock.RateDeadlineReal);
        assert(!RenderClockSetRate(&clock, 1500, 1));
        assert(clock.Phase == RenderClockArmed);
        RenderClockCommit(&clock, 1500, 480);
        assert(!RenderClockSetRate(&clock, 1500, -1));
        assert(!RenderClockSetRate(&clock, 1500, 0));
        assert(clock.Phase == RenderClockActive);
        const auto end = 1500ull + interval * 10000;
        RenderClockCommit(&clock, end, 480);
        assert(clock.Phase == RenderClockCompleted);
        assert(RenderClockSetRate(&clock, end, -1000));
        assert(clock.Phase == RenderClockCompleted && clock.ActualFrames == 480);
        assert(RenderClockNow(&clock, end + 1000) == 102500);
        assert(RenderClockSet(&clock, end + 1000, 10, 0));
        assert(!clock.RatePpm && !clock.RateDeadlineReal && clock.Phase == RenderClockCancelled);
        assert(RenderClockNow(&clock, end + 2000) == 103500);
        assert(RenderClockSetRate(&clock, end + 2000, -1));
        RenderClockReset(&clock, end + 2001);
        assert(!clock.RatePpm && !clock.RateDeadlineReal && !clock.RateFraction);
        assert(RenderClockNow(&clock, end + 3001) == 104500);
    }
}

static void long_render_clock_checks()
{
    constexpr uint64_t epoch = 1234567890123ull;
    for (unsigned frames : {192u, 240u, 480u}) {
        RenderClock clock = {};
        RenderClockReset(&clock, epoch);
        unsigned long long glitch = 0;
        const auto period = MicBytesToHns(frames * 8, 48000 * 8);
        // Sample isolated late callbacks across the 32-bit ACX packet wrap.
        // Each overdue completion is queued immediately, then the next one
        // must still match the original frame clock.
        for (uint64_t packet = 0xffffff00ull; packet < 0x100000100ull; packet += 4) {
            const auto due = epoch + MicBytesToHns(packet * frames * 8, 48000 * 8);
            const auto now = due + glitch + 10000;
            assert(RenderClockTimerDelay(&clock, now, due + glitch, &glitch) == -1);
            assert(RenderClockTimerDelay(&clock, now, due + period + glitch, &glitch)
                == -(long long)(period - 10000));
            assert(MicPositionBytes(0, due + period - epoch, glitch, 48000 * 8)
                == (packet + 1) * frames * 8);
        }
        assert(glitch == 0);
        const auto stalled = epoch + 0x100000100ull * period;
        assert(RenderClockTimerDelay(&clock, stalled + 10001, stalled, &glitch) == -1);
        assert(glitch == 10001);
        assert(RenderClockTimerDelay(&clock, stalled + 10001, stalled + period + glitch, &glitch)
            == -(long long)period);
    }
}

static void shared_clock_queue_checks()
{
    for (unsigned interval : {9u, 10u, 11u}) {
        RenderClock clock = {};
        RenderRing ring = {};
        uint64_t packet[480] = {}, output[480] = {};
        RenderClockReset(&clock, 0);
        uint64_t producerDue = 100000, consumerDue = 500000;
        auto completion = producerDue;
        unsigned produced = 0, consumed = 0;
        // The fractional shift in each direction exceeds the 40 ms reserve.
        const auto duration = interval == 10 ? 1100000000ull : 100000000ull;
        for (uint64_t real = 0; real <= duration; real += 10000) {
            if (interval == 10 && real % 50000000 == 0) {
                assert(RenderClockSetRate(&clock, real, real < duration / 2 ? 1000 : -1000));
                completion = RenderClockDeadline(&clock, real, producerDue);
            } else if (interval != 10 && real == 10000000) {
                assert(RenderClockSet(&clock, real, interval, 100));
            }
            const auto now = RenderClockNow(&clock, real);
            if (real >= completion) {
                assert(now >= producerDue);
                std::fill(std::begin(packet), std::end(packet), ++produced);
                assert(RenderRingWrite(&ring, packet, sizeof(packet)));
                RenderClockCommit(&clock, real, 480);
                producerDue += 100000;
                completion = RenderClockDeadline(&clock, real, producerDue);
            }
            if (now >= consumerDue) {
                assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
                ++consumed;
                assert(std::all_of(std::begin(output), std::end(output),
                    [consumed](auto frame) { return frame == consumed; }));
                consumerDue += 100000;
            }
            if (interval == 10 && real == duration / 2) assert(produced == 5505);
            assert(ring.DroppedFrames == 0 && ring.Count <= 5 * sizeof(packet));
        }
        assert(clock.Phase == (interval == 10 ? RenderClockIdle : RenderClockCompleted));
        assert(produced - consumed == 4);
    }
}

static void finite_phase_limit_checks()
{
    constexpr uint64_t epoch = (1ull << 54) + 71;
    for (unsigned interval : {9u, 11u}) {
        for (unsigned delta : {1u, 3u, 110u, 111u, 500u}) {
            RenderClock clock = {};
            RenderClockReset(&clock, epoch);
            assert(RenderClockSet(&clock, epoch, interval, delta));
            RenderClockCommit(&clock, epoch, 192);
            const auto end = epoch + delta * interval * 10000ull;
            const auto position = epoch + delta * 100000ull;
            assert(RenderClockDeadline(&clock, epoch, position) == end);
            assert(RenderClockDeadline(&clock, epoch, position + 35000) == end + 35000);
            assert(RenderClockEffectiveInterval(&clock, end - 1) == interval);
            assert(RenderClockEffectiveInterval(&clock, end) == 10);
            for (unsigned packet = 1; packet < delta; ++packet) {
                RenderClockCommit(&clock, epoch + packet * interval * 10000ull, 480);
                assert(clock.Phase == RenderClockActive);
            }
            // A late query cannot by itself complete the command or apply
            // more adjustment than requested. The next packet confirms it.
            assert(RenderClockNow(&clock, end + 5000) == position + 5000);
            assert(clock.Phase == RenderClockActive);
            RenderClockCommit(&clock, end + 5000, 480);
            assert(clock.Phase == RenderClockCompleted);
            assert(RenderClockNow(&clock, end + 200000) == position + 200000);
        }
    }
    // Completing ten packets after a stall does not prove a 10 ms lead.
    for (uint64_t last : {912500ull, 2000000ull}) {
        RenderClock clock = {};
        RenderClockReset(&clock, epoch);
        assert(RenderClockSet(&clock, epoch, 9, 10));
        for (unsigned i = 0; i < 10; ++i)
            RenderClockCommit(&clock, epoch + i * 90000ull, 480);
        RenderClockCommit(&clock, epoch + last, 480);
        assert(clock.Phase == RenderClockActive && clock.ActualFrames == 4800);
        assert(RenderClockNow(&clock, epoch + last) == epoch + last + 100000);
        (void)RenderClockNow(&clock, epoch + 100000000);
        assert(clock.Phase == RenderClockExpired);
    }
}

static void eld_transition_queue_checks()
{
    constexpr unsigned reserveMs = 20;
    for (unsigned frames : {192u, 240u, 480u}) {
        RenderClock clock = {};
        RenderClockReset(&clock, 0);
        RenderRing ring = {};
        uint64_t packet[480], output[480];
        unsigned produced = 0, consumed = 0;
        const auto period = MicBytesToHns(frames * RENDER_FRAME_BYTES, 48000 * RENDER_FRAME_BYTES);
        uint64_t real = 0, completion = period, consumerDue = reserveMs * 10000ull;

        // A 110 ms drain and refill each span 1100 ms of PCM. Use an
        // independent real timeline to check both ACX and 10 ms ELD deadlines.
        for (unsigned ms = 1; ms <= 2600; ++ms) {
            const unsigned interval = ms > 200 && ms <= 1300 ? 11 :
                ms > 1400 && ms <= 2500 ? 9 : 10;
            real += interval * 1000ull;
            const auto now = RenderClockNow(&clock, real);
            assert(now == ms * 10000ull);
            if (ms == 199 || ms == 1399) {
                assert(RenderClockSet(&clock, real, ms == 199 ? 11 : 9, 110));
                assert(clock.Phase == RenderClockArmed);
            }
            if (now % period == 0) {
                assert(completion == real);
                for (unsigned i = 0; i < frames; ++i) packet[i] = ++produced;
                assert(RenderRingWrite(&ring, packet, frames * RENDER_FRAME_BYTES));
                RenderClockCommit(&clock, real, frames);
                completion = RenderClockDeadline(&clock, real, now + period);
            }
            assert(!ring.DroppedFrames && RenderRingQueuedFrames(&ring) <= reserveMs * 48);
            if (now == consumerDue) {
                assert(RenderRingTake(&ring, output, sizeof(output)) == sizeof(output));
                for (auto frame : output) {
                    ++consumed;
                    assert(frame == consumed);
                }
                consumerDue += 100000;
            }
            if (ms == 1300 || ms == 2500) {
                assert(clock.Phase == RenderClockCompleted && clock.IntervalTenths == 10);
                assert(clock.ActualFrames == 1100 * 48);
                assert(clock.NominalFrames == (ms == 1300 ? 1210u : 990u) * 48);
                assert(RenderClockSet(&clock, real, 10, 0));
                assert(clock.Phase == RenderClockCancelled && RenderClockNow(&clock, real) == now);
            }
        }
        assert(real == 26000000 && consumed == 259 * 480);
        assert(RenderRingQueuedFrames(&ring) == 480);
    }
}

int main()
{
    conversion_checks();
    gated_packet_checks();
    native_layout_checks();
    native_reader_checks();
    legacy_surround_checks();
    ring_checks();
    stalled_reader_checks();
    packet_checks();
    delayed_render_checks();
    render_recovery_checks();
    pause_restart_generation_checks();
    stereo_clock_checks();
    provider_checks();
    restart_during_adjustment_checks();
    finite_clock_checks();
    clock_expiry_and_delay_checks();
    fractional_clock_checks();
    fractional_clock_transition_checks();
    long_render_clock_checks();
    shared_clock_queue_checks();
    finite_phase_limit_checks();
    eld_transition_queue_checks();
    std::puts("render bridge checks passed");
}
