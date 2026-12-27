#pragma once
#include "RenderDiagnostics.h"
#include "RenderProvider.h"

// Version 1 requests a refresh. Version 2 cancels an unread one for this generation.
struct NTPODS_PLAYBACK_VOLUME_SYNC {
    unsigned Version, Generation;
    int ExpectedLevel, LowerLevel;
};
static_assert(sizeof(NTPODS_PLAYBACK_VOLUME_SYNC) == 16, "volume sync ABI");

struct RenderVolumeSync {
    unsigned long long LastWriteHns, LastAudioHns, RequestedHns;
    int PendingLevel, EchoLower, EchoLevel, EchoStep;
    bool HostChoice;
};

constexpr auto RenderVolumeSyncCooldown = 2000 * 10000ull;

inline int RenderVolumeSyncUpperStep(int lower, int expected)
{
    // The host level can fall between AVRCP steps. Use the same signed 16.16
    // taper as the daemon without floating point under the driver spin lock.
    static constexpr int levels[128] = {
        -4161536, -3753941, -3465525, -3242136, -3059780, -2905697, -2772285, -2654649,
        -2549448, -2454304, -2367460, -2287583, -2213639, -2144806, -2080423, -2019950,
        -1962939, -1909015, -1857861, -1809206, -1762816, -1718492, -1676056, -1635353,
        -1596249, -1558622, -1522365, -1487381, -1453585, -1420897, -1389248, -1358573,
        -1328815, -1299920, -1271840, -1244530, -1217948, -1192057, -1166822, -1142211,
        -1118193, -1094741, -1071828, -1049430, -1027525, -1006091, -985108, -964559,
        -944425, -924689, -905337, -886354, -867726, -849440, -831483, -813845,
        -796513, -779478, -762729, -746257, -730053, -714108, -698415, -682965,
        -667751, -652766, -638002, -623455, -609117, -594982, -581045, -567301,
        -553743, -540367, -527169, -514143, -501286, -488592, -476058, -463680,
        -451453, -439375, -427442, -415650, -403995, -392476, -381088, -369829,
        -358696, -347686, -336796, -326024, -315367, -304823, -294390, -284064,
        -273845, -263729, -253715, -243801, -233984, -224263, -214636, -205101,
        -195657, -186301, -177033, -167850, -158750, -149733, -140797, -131941,
        -123162, -114460, -105834, -97281, -88802, -80393, -72056, -63787,
        -55587, -47453, -39386, -31383, -23444, -15568, -7753, 0,
    };
    for (unsigned step = 1; step < 128; ++step) {
        if (levels[step - 1] == lower) return levels[step];
    }
    return expected;
}

inline bool RenderVolumeSyncPlaying(const RenderVolumeSync& sync, unsigned long long now)
{
    return sync.LastAudioHns && now >= sync.LastAudioHns && now - sync.LastAudioHns <= 250 * 10000ull;
}

inline void RenderVolumeSyncResetStream(RenderVolumeSync* sync)
{
    sync->LastAudioHns = 0;
    sync->PendingLevel = 0;
}

inline unsigned RenderVolumeSyncWrite(RenderVolumeSync* sync, const RenderDiagnostics& previous,
    RenderVolumeState& volume, bool hostLevel, unsigned long long now, const int* remoteLevel = nullptr)
{
    unsigned changed = 0;
    if (remoteLevel) {
        const int level = *remoteLevel;
        // A delayed SET has no origin ID. Never let a matching reply undo a
        // quieter choice, but allow a lower remote setting. Rounding can cost one bit.
        const auto matches = [level](int value) { return level >= value - 1 && level <= value + 1; };
        if (sync->EchoLower && now >= sync->RequestedHns && now - sync->RequestedHns < RenderVolumeSyncCooldown &&
            (volume.Muted || level > volume.Level) &&
            (matches(sync->EchoLower) || matches(sync->EchoLevel) || matches(sync->EchoStep))) {
            if (volume.Initialized) return 0;
            volume.PendingHostLevel = true;
        }
        changed = RenderAssignVolume(&volume, level, true);
    }
    sync->LastWriteHns = now;
    sync->PendingLevel = 0;
    // An equal first SET on re-subscription can retain the PC's previous level.
    if (volume.Level != previous.Level || volume.Muted)
        sync->HostChoice = hostLevel && !RenderVolumeSilent(&volume) && RenderVolumeSyncPlaying(*sync, now);
    return changed;
}

inline bool RenderVolumeSyncReady(const RenderVolumeSync& sync, const RenderProvider& provider,
    const RenderDiagnostics& diagnostics, unsigned long long now)
{
    return sync.HostChoice && provider.Online && provider.Open && provider.Ready &&
        provider.Streams == 1 && diagnostics.Generation == provider.Ring.Generation &&
        diagnostics.VolumeFlags == (RenderDiagnosticInitialized | RenderDiagnosticSubscribed) &&
        sync.LastWriteHns && now >= sync.LastWriteHns && now - sync.LastWriteHns >= 500 * 10000ull &&
        RenderVolumeSyncPlaying(sync, now);
}

inline bool RenderVolumeSyncRequest(RenderVolumeSync* sync, const RenderProvider& provider,
    const RenderDiagnostics& diagnostics, const NTPODS_PLAYBACK_VOLUME_SYNC& request, unsigned long long now)
{
    if (request.Generation != provider.Ring.Generation) return false;
    if (request.Version == 2) {
        if (request.ExpectedLevel || request.LowerLevel) return false;
        sync->PendingLevel = 0;
        return true;
    }
    if (request.Version != 1 || request.ExpectedLevel != diagnostics.Level || request.LowerLevel <= RenderVolumeMinimum ||
        request.LowerLevel >= diagnostics.Level || diagnostics.Level - request.LowerLevel > 2 * 65536 ||
        (sync->RequestedHns && (now < sync->RequestedHns || now - sync->RequestedHns < RenderVolumeSyncCooldown)) ||
        !RenderVolumeSyncReady(*sync, provider, diagnostics, now)) return false;
    sync->EchoLower = 0;
    sync->PendingLevel = request.LowerLevel;
    sync->RequestedHns = now;
    return true;
}

inline bool RenderVolumeSyncTake(RenderVolumeSync* sync, const RenderProvider& provider,
    const RenderDiagnostics& diagnostics, unsigned long long now, int* level)
{
    const int lower = sync->PendingLevel;
    sync->PendingLevel = 0;
    if (!lower || now < sync->RequestedHns || now - sync->RequestedHns > 250 * 10000ull ||
        *level != diagnostics.Level || *level <= lower ||
        !RenderVolumeSyncReady(*sync, provider, diagnostics, now)) return false;
    // Only this private GET sees the lower step. The next one reads the live level.
    sync->EchoLower = lower;
    sync->EchoLevel = *level;
    sync->EchoStep = RenderVolumeSyncUpperStep(lower, *level);
    *level = lower;
    return true;
}
