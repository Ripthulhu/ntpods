#define NOMINMAX
#include <windows.h>
#include <ks.h>
#include "../Common/RenderVolume.h"
#include "../Common/RenderVolumeSupport.h"
#include "../Common/RenderVolumeSync.h"
#include <assert.h>
#include <cmath>
#include <stdio.h>
#include <stdint.h>
#include <initializer_list>

static void cached_reconnect()
{
    RenderVolumeState volume;
    assert(!RenderAssignVolume(&volume, RenderVolumeMinimum, false));
    volume.Subscribed = true;
    assert(RenderAssignVolume(&volume, -5 * 65536, true) == RenderVolumeNotifyRemote);
    assert(volume.Initialized && volume.Level == RenderVolumeMinimum && RenderVolumeSilent(&volume));
    RenderAssignVolume(&volume, -5 * 65536, true);
    RenderVolumeDisconnect(&volume);
    assert(!RenderAssignVolume(&volume, -5 * 65536, false));
    volume.Subscribed = true;
    assert(RenderAssignVolume(&volume, -3 * 65536, true) == RenderVolumeNotifyRemote);
    assert(volume.Level == -5 * 65536 && !RenderVolumeSilent(&volume));
    RenderAssignMute(&volume, true);
    RenderVolumeDisconnect(&volume);
    volume.Subscribed = true;
    assert(RenderAssignVolume(&volume, -9 * 65536, true) == RenderVolumeNotifyRemote);
    assert(volume.Initialized && volume.Muted && volume.Level == -5 * 65536);
    assert(RenderVolumeSilent(&volume) && RenderRemoteVolume(&volume) == RenderVolumeMinimum);

    RenderAssignMute(&volume, false);
    RenderVolumeDisconnect(&volume);
    RenderAssignVolume(&volume, -12 * 65536, false);
    volume.Subscribed = true;
    assert(RenderAssignVolume(&volume, -3 * 65536, true) == RenderVolumeNotifyRemote);
    assert(!RenderVolumeSilent(&volume) && volume.Level == -12 * 65536);
    assert(RenderAssignVolume(&volume, -3 * 65536, true) == RenderVolumeLevelChanged);
    RenderVolumeDisconnect(&volume);
    RenderAssignVolume(&volume, -6 * 65536, false);
    assert(RenderAssignVolume(&volume, -16 * 65536, true) == RenderVolumeLevelChanged);
    assert(volume.Level == -16 * 65536); // Never override a quieter remote level.
}

static void handoff_volume_sync()
{
    const double floor = std::pow(10.0, -63.5 / 35.0);
    const auto stepLevel = [floor](int step) {
        return static_cast<int>(65536.0 * 35.0 * std::log10(floor + (1.0 - floor) * step / 127.0));
    };
    for (int step = 1; step <= 127; ++step) {
        assert(RenderVolumeSyncUpperStep(stepLevel(step - 1), INT32_MIN) == stepLevel(step));
    }
    constexpr int target = -6 * 65536;
    const int lower = stepLevel(84);
    constexpr auto ms = 10000ull;
    RenderProvider provider = {};
    provider.Online = provider.Open = provider.Ready = true;
    provider.Streams = 1;
    provider.Ring.Generation = 7;
    RenderDiagnostics diagnostics = {};
    RenderDiagnosticReset(&diagnostics, 7);
    RenderVolumeSync sync = {};
    RenderVolumeState volume;
    auto record = [&](unsigned t, bool host = false) {
        RenderVolumeSyncWrite(&sync, diagnostics, volume, host, t * ms);
        RenderDiagnosticVolume(&diagnostics, &volume, t * ms);
    };
    const NTPODS_PLAYBACK_VOLUME_SYNC request = {1, 7, target, lower};
    auto start = [&](unsigned t) {
        return RenderVolumeSyncRequest(&sync, provider, diagnostics, request, t * ms);
    };
    auto read = [&](unsigned t, bool notify, int expected) {
        int level = RenderRemoteVolume(&volume);
        assert(RenderVolumeSyncTake(&sync, provider, diagnostics, t * ms, &level) == notify);
        assert(level == expected);
    };
    auto remote = [&](unsigned t, int level) {
        const auto changed = RenderVolumeSyncWrite(&sync, diagnostics, volume, false, t * ms, &level);
        RenderDiagnosticVolume(&diagnostics, &volume, t * ms);
        return changed;
    };

    volume.Subscribed = true;
    RenderAssignVolume(&volume, target, true);
    record(1);
    sync.LastAudioHns = 600 * ms;
    assert(!start(600)); // Startup cache alone cannot establish the PC choice.
    RenderAssignVolume(&volume, lower, false);
    record(610, true);
    RenderAssignVolume(&volume, target, false);
    record(620, true);
    RenderVolumeDisconnect(&volume);
    record(630);
    RenderVolumeSyncResetStream(&sync);
    volume.Subscribed = true;
    RenderAssignVolume(&volume, target, true);
    record(700);
    assert(!start(1200)); // No audio yet.
    sync.LastAudioHns = 1150 * ms;
    assert(!start(1199));
    read(1200, false, target); // An old provider never sends the request.
    for (auto invalid : {INT32_MIN, RenderVolumeMinimum, target - 2 * 65536 - 1, target, 0, INT32_MAX}) {
        assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {1, 7, target, invalid}, 1200 * ms));
    }
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 7, target, lower}, 1200 * ms));
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {1, 6, target, lower}, 1200 * ms));
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {1, 7, target + 1, lower}, 1200 * ms));
    assert(start(1200) && !start(1201));
    read(1210, true, lower);
    assert(volume.Level == target && diagnostics.Level == target && !RenderVolumeSilent(&volume));
    read(1211, false, target);
    read(1212, false, target);

    sync.LastAudioHns = 3300 * ms;
    assert(start(3300));
    const auto pending = sync;
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 6, 0, 0}, 3301 * ms));
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 7, target, 0}, 3301 * ms));
    assert(!RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 7, 0, lower}, 3301 * ms));
    assert(sync.PendingLevel == lower);
    assert(RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 7, 0, 0}, 3302 * ms));
    read(3303, false, target);
    assert(!start(3304)); // Cancellation does not bypass the cooldown.
    RenderAssignMute(&volume, true);
    record(3305);
    assert(remote(3306, lower) == (RenderVolumeLevelChanged | RenderVolumeMuteChanged));
    assert(remote(3307, target) == RenderVolumeLevelChanged); // No lower GET, no echo guard.
    sync = pending;
    sync.LastAudioHns = 3600 * ms;
    read(3600, false, target); // Coalesced or ignored notification expires.
    sync = pending;
    RenderVolumeSyncResetStream(&sync);
    sync.LastAudioHns = 3310 * ms;
    read(3310, false, target);
    sync = pending;
    provider.Ready = false;
    read(3310, false, target);
    provider.Ready = true;
    sync = pending;
    RenderVolumeDisconnect(&volume);
    record(3310);
    read(3320, false, target);
    volume.Subscribed = true;
    RenderAssignVolume(&volume, target, true);
    record(3330);
    sync = pending;
    RenderAssignMute(&volume, true);
    record(3310);
    read(3320, false, RenderVolumeMinimum);
    RenderAssignMute(&volume, false);
    record(3330);
    assert(!sync.HostChoice);
    sync = pending;
    RenderAssignVolume(&volume, -14 * 65536, true);
    record(3310);
    read(3320, false, -14 * 65536);
    assert(!sync.HostChoice);

    RenderAssignVolume(&volume, target, false);
    record(3340, true);
    sync.LastAudioHns = 5400 * ms;
    assert(start(5400));
    read(5410, true, lower);
    RenderAssignVolume(&volume, -18 * 65536, false);
    record(5420, true);
    read(5430, false, -18 * 65536); // The follow-up cannot undo a new host choice.
    assert(RenderVolumeSyncRequest(&sync, provider, diagnostics, {2, 7, 0, 0}, 5440 * ms));
    for (int level : {lower, target, stepLevel(85), stepLevel(85) + 1}) {
        assert(!remote(5500, level));
        assert(volume.Level == -18 * 65536 && diagnostics.Level == volume.Level);
    }
    RenderVolumeDisconnect(&volume);
    record(5510);
    volume.Subscribed = true;
    record(5520);
    assert(remote(5530, stepLevel(85)) == RenderVolumeNotifyRemote);
    assert(volume.Initialized && volume.Level == -18 * 65536 && !RenderVolumeSilent(&volume));
    RenderAssignMute(&volume, true);
    record(5600);
    for (int level : {lower, lower - 1, target, stepLevel(85)}) {
        assert(!remote(5700, level));
        assert(volume.Muted && volume.Level == -18 * 65536);
    }
    assert(remote(5800, stepLevel(86)) == (RenderVolumeLevelChanged | RenderVolumeMuteChanged));
    assert(remote(5900, lower) == RenderVolumeLevelChanged); // Respect a quieter remote change.
    assert(!remote(7399, target));
    assert(remote(7400, target) == RenderVolumeLevelChanged);
}

int main()
{
    cached_reconnect();
    handoff_volume_sync();
    RenderVolumeState state;
    assert(RenderVolumeSilent(&state));
    RenderAssignVolume(&state, -10 * 65536, false);
    state.Subscribed = true;
    assert(RenderVolumeSilent(&state)); // Host writes do not initialize the service bridge.
    assert(RenderAssignVolume(&state, state.Level, true) == 0);
    assert(!RenderVolumeSilent(&state)); // Same-value first report still counts.
    assert(RenderAssignVolume(&state, state.Level, true) == 0); // Echo stops here.

    assert(RenderAssignMute(&state, true) == RenderVolumeMuteChanged);
    assert(state.Level == -10 * 65536 && RenderRemoteVolume(&state) == RenderVolumeMinimum);
    assert(RenderVolumeSilent(&state));
    assert(RenderAssignVolume(&state, RenderVolumeMinimum, true) == 0);
    assert(state.Level == -10 * 65536 && state.Muted);
    assert(RenderAssignVolume(&state, state.Level, true) == 0 && state.Muted);
    assert(RenderAssignMute(&state, false) == RenderVolumeMuteChanged);
    assert(RenderRemoteVolume(&state) == -10 * 65536 && !RenderVolumeSilent(&state));

    RenderAssignMute(&state, true);
    assert(RenderAssignVolume(&state, -12 * 65536 + 123, true) ==
        (RenderVolumeLevelChanged | RenderVolumeMuteChanged));
    assert(state.Level == -12 * 65536 + 123 && !state.Muted); // No half-dB rounding.
    RenderAssignMute(&state, true);
    assert(RenderAssignVolume(&state, RenderVolumeMinimum, false) == RenderVolumeLevelChanged);
    assert(state.Level == RenderVolumeMinimum && state.Muted);
    RenderAssignMute(&state, false);
    assert(RenderVolumeSilent(&state)); // Absolute-volume zero remains silent.

    RenderAssignVolume(&state, INT32_MAX, true);
    assert(state.Level == 0 && !state.Muted && !RenderVolumeSilent(&state));
    RenderAssignVolume(&state, INT32_MIN, true);
    assert(state.Level == RenderVolumeMinimum && state.Muted);
    RenderAssignVolume(&state, -5 * 65536, true);
    RenderVolumeDisconnect(&state);
    assert(RenderVolumeSilent(&state) && state.Level == -5 * 65536);
    state.Subscribed = true;
    assert(RenderVolumeSilent(&state)); // A new subscription needs a new report.
    RenderAssignVolume(&state, state.Level, true);
    assert(!RenderVolumeSilent(&state));
    RenderVolumeDisconnect(&state);
    RenderAssignVolume(&state, state.Level, true);
    assert(RenderVolumeSilent(&state)); // Report before subscription is also safe.
    state.Subscribed = true;
    assert(!RenderVolumeSilent(&state));
    assert(RenderVolumeChannel(UINT32_MAX) && RenderVolumeChannel(0) && RenderVolumeChannel(1));
    assert(!RenderVolumeChannel(2) && !RenderVolumeChannel(UINT32_MAX - 1));
    const int level = 0;
    assert(RenderVolumeValueValid(0, sizeof(level), &level));
    assert(!RenderVolumeValueValid(0, sizeof(level), nullptr));
    assert(!RenderVolumeValueValid(1, sizeof(level), &level));
    for (unsigned bytes = 0; bytes <= 8; ++bytes) {
        if (bytes != sizeof(level)) assert(!RenderVolumeValueValid(0, bytes, &level));
    }
    static_assert(sizeof(RenderVolumeSupport) == 88, "KS descriptor wire layout");
    for (bool mute : {false, true}) {
        const auto support = RenderDescribeVolume(mute);
        assert(support.Description.AccessFlags == (KSPROPERTY_TYPE_GET | KSPROPERTY_TYPE_SET | KSPROPERTY_TYPE_BASICSUPPORT));
        assert(support.Description.DescriptionSize == sizeof(support));
        assert(support.Description.PropTypeSet.Id == static_cast<ULONG>(mute ? VT_BOOL : VT_I4));
        assert(support.Description.MembersListCount == 1 && support.Description.Reserved == 0);
        assert(support.Members.Flags == 6 && support.Members.MembersCount == 2);
        assert(support.Members.MembersSize == sizeof(KSPROPERTY_STEPPING_LONG));
        for (const auto& range : support.Ranges) {
            assert(range.SteppingDelta == (mute ? 1u : RenderVolumeStep));
            assert(range.Bounds.SignedMinimum == (mute ? 0 : RenderVolumeMinimum));
            assert(range.Bounds.SignedMaximum == (mute ? 1 : RenderVolumeMaximum));
            assert(range.Reserved == 0);
        }
    }
    assert(RenderVolumeSupportBytes(4) == 4);
    assert(RenderVolumeSupportBytes(40) == 40);
    assert(RenderVolumeSupportBytes(88) == 88);
    assert(RenderVolumeSupportBytes(1000) == 88);
    for (unsigned capacity = 0; capacity < 88; ++capacity) {
        if (capacity != 4 && capacity != 40) assert(RenderVolumeSupportBytes(capacity) == 0);
    }
    puts("render volume tests passed");
}
