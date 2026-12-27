#include "RenderPipe.h"
#if NTPODS_EXPERIMENTAL_PLAYBACK
#include "MicPipe.h"
#include "RenderPackets.h"
#include <ntstrsafe.h>

static_assert(IOCTL_NTPODS_PLAYBACK_READ_PCM == 0x00226400u, "playback PCM ABI");
static_assert(IOCTL_NTPODS_PLAYBACK_STATUS == 0x00226404u, "playback status ABI");
static_assert(IOCTL_NTPODS_PLAYBACK_SET_PROVIDER == 0x0022a408u, "playback provider ABI");
static_assert(sizeof(NTPODS_PLAYBACK_STATUS) == 48, "playback status size");
static_assert(sizeof(NTPODS_PLAYBACK_PROVIDER) == 8, "playback provider size");
static_assert(IOCTL_NTPODS_PLAYBACK_SET_CLOCK == 0x0022a40cu, "playback set clock ABI");
static_assert(IOCTL_NTPODS_PLAYBACK_QUERY_CLOCK == 0x00226410u, "playback query clock ABI");
static_assert(sizeof(NTPODS_PLAYBACK_CLOCK_SET) == 16, "playback clock set size");
static_assert(sizeof(NTPODS_PLAYBACK_CLOCK_SNAPSHOT) == 64, "playback clock snapshot size");
static_assert(offsetof(NTPODS_PLAYBACK_CLOCK_SNAPSHOT, RealTimeHns) == 16 &&
    offsetof(NTPODS_PLAYBACK_CLOCK_SNAPSHOT, VirtualTimeHns) == 24, "playback clock time offsets");
static_assert(IOCTL_NTPODS_PLAYBACK_WAIT_CHANGE == 0x00226414u, "playback notification ABI");
static_assert(sizeof(NTPODS_PLAYBACK_WAIT_CHANGE) == 8, "playback notification size");
static_assert(IOCTL_NTPODS_PLAYBACK_DIAGNOSTICS == 0x00226418u, "playback diagnostics ABI");
static_assert(IOCTL_NTPODS_PLAYBACK_READ_CURRENT == 0x0022641cu, "playback generation read ABI");
static_assert(sizeof(NTPODS_PLAYBACK_READ_CURRENT) == 8, "playback generation read size");
static_assert(IOCTL_NTPODS_PLAYBACK_READ_MULTICHANNEL_CURRENT == 0x00226420u, "multichannel read ABI");
static_assert(sizeof(NTPODS_PLAYBACK_READ_MULTICHANNEL_CURRENT) == 12, "multichannel read size");
static_assert(IOCTL_NTPODS_PLAYBACK_SET_RATE == 0x0022a424u, "playback set rate ABI");
static_assert(IOCTL_NTPODS_PLAYBACK_SYNC_VOLUME == 0x0022a428u, "playback volume sync ABI");

struct RENDER_CONTEXT {
    RenderProvider State;
    RenderClock Clock;
    RenderChanges Changes;
    RenderDiagnostics Diagnostics;
    RenderVolumeSync VolumeSync;
    ULONGLONG QpcFrequency;
    ULONGLONG LastSourcePacketHns;
    KSPIN_LOCK Lock;
    WDFDEVICE Control;
    WDFFILEOBJECT Reader;
    ACXJACK Jack;
    ACXEVENT VolumeEvent;
    ULONGLONG Address;
};
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(RENDER_CONTEXT, RenderContext);
struct RENDER_CONTROL_CONTEXT {
    WDFDEVICE Parent;
    RenderStereoRead StereoRead;
};
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(RENDER_CONTROL_CONTEXT, RenderControlContext);
struct RENDER_FILE_CONTEXT { BOOLEAN PowerHeld; };
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(RENDER_FILE_CONTEXT, RenderFileContext);

static ULONGLONG RenderRealTime(RENDER_CONTEXT* context)
{
    const auto qpc = (ULONGLONG)KeQueryPerformanceCounter(nullptr).QuadPart;
    return qpc / context->QpcFrequency * 10000000ull
        + qpc % context->QpcFrequency * 10000000ull / context->QpcFrequency;
}

// Call under the context lock whenever the ring generation changes. Retaining
// the offset also keeps an existing WASAPI stream continuous across re-prime.
static VOID RenderResetClock(RENDER_CONTEXT* context)
{
    context->LastSourcePacketHns = 0;
    RenderVolumeSyncResetStream(&context->VolumeSync);
    RenderClockReset(&context->Clock, RenderRealTime(context));
    RenderDiagnosticReset(&context->Diagnostics, context->State.Ring.Generation);
}

NTSTATUS RenderPipeInit(WDFDEVICE Device)
{
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, RENDER_CONTEXT);
    RENDER_CONTEXT* context = nullptr;
    NTSTATUS status = WdfObjectAllocateContext(Device, &attributes, (PVOID*)&context);
    if (!NT_SUCCESS(status)) return status;
    KeInitializeSpinLock(&context->Lock);
    LARGE_INTEGER frequency;
    (void)KeQueryPerformanceCounter(&frequency);
    context->QpcFrequency = (ULONGLONG)frequency.QuadPart;
    RenderRingFlush(&context->State.Ring);
    context->Changes.Sequence = 1;
    RenderResetClock(context);
    return STATUS_SUCCESS;
}

static VOID RenderNotify(RENDER_CONTEXT* context)
{
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    ACXJACK jack = context->Jack;
    if (jack) WdfObjectReference(jack);
    KeReleaseSpinLock(&context->Lock, irql);
    if (jack) {
        AcxJackChangeStateNotification(jack);
        WdfObjectDereference(jack);
    }
}

VOID RenderPipeSetEndpoint(WDFDEVICE Device, ACXJACK Jack, ACXEVENT VolumeEvent)
{
    auto context = RenderContext(Device);
    if (Jack) WdfObjectReference(Jack);
    if (VolumeEvent) WdfObjectReference(VolumeEvent);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    ACXJACK old = context->Jack;
    ACXEVENT oldEvent = context->VolumeEvent;
    context->Jack = Jack;
    context->VolumeEvent = VolumeEvent;
    KeReleaseSpinLock(&context->Lock, irql);
    if (old) WdfObjectDereference(old);
    if (oldEvent) WdfObjectDereference(oldEvent);
}

BOOLEAN RenderPipeConnected(WDFDEVICE Device)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    BOOLEAN connected = RenderProviderConnected(&context->State);
    KeReleaseSpinLock(&context->Lock, irql);
    return connected;
}

VOID RenderPipeSetOnline(WDFDEVICE Device, BOOLEAN Online)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    const bool wasConnected = RenderProviderConnected(&context->State);
    RenderProviderOnline(&context->State, Online != FALSE);
    RenderResetClock(context);
    const bool changed = wasConnected != RenderProviderConnected(&context->State);
    const auto request = RenderChangesAdvance(&context->Changes);
    const auto sequence = context->Changes.Sequence;
    KeReleaseSpinLock(&context->Lock, irql);
    RenderChangesComplete(request, sequence);
    if (changed) RenderNotify(context);
}

VOID RenderPipeStarted(WDFDEVICE Device)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    ++context->State.Streams;
    RenderRingFlush(&context->State.Ring);
    RenderResetClock(context);
    const auto request = RenderChangesAdvance(&context->Changes);
    const auto sequence = context->Changes.Sequence;
    KeReleaseSpinLock(&context->Lock, irql);
    RenderChangesComplete(request, sequence);
}

VOID RenderPipeStopped(WDFDEVICE Device)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    if (context->State.Streams) {
        --context->State.Streams;
        RenderRingFlush(&context->State.Ring);
        RenderResetClock(context);
    }
    const auto request = RenderChangesAdvance(&context->Changes);
    const auto sequence = context->Changes.Sequence;
    KeReleaseSpinLock(&context->Lock, irql);
    RenderChangesComplete(request, sequence);
}

RenderNotification RenderPipeWrite(WDFDEVICE Device, const void* Data, ULONG Length, ULONG SourceFrameBytes,
    ULONG ChannelMask, ULONG VolumeFlags, BOOLEAN Missing, ULONG SubmittedBytes, BOOLEAN Nonzero)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    RenderNotification notification = {};
    const auto dropped = context->State.Ring.DroppedFrames;
    if (RenderProviderWrite(&context->State, Data, Length, SourceFrameBytes, ChannelMask)) {
        // A provider reset must not split a packet from its clock and diagnostics.
        const auto now = RenderRealTime(context);
        if (!Missing && SubmittedBytes) context->LastSourcePacketHns = now;
        if (!Missing && SubmittedBytes && Nonzero &&
            VolumeFlags == (RenderDiagnosticInitialized | RenderDiagnosticSubscribed))
            context->VolumeSync.LastAudioHns = now;
        RenderDiagnosticPacket(&context->Diagnostics, now, VolumeFlags,
            Missing != FALSE, SubmittedBytes, Nonzero != FALSE);
        RenderClockCommit(&context->Clock, now, Length / SourceFrameBytes);
        if (Missing || SubmittedBytes != Length || dropped != context->State.Ring.DroppedFrames) {
            context->Clock.RecoverableHns = 0;
            context->Clock.SlowdownAcknowledged = false;
        }
        notification = RenderChangesPacket(&context->Changes);
    }
    KeReleaseSpinLock(&context->Lock, irql);
    return notification;
}

unsigned RenderPipeRecordVolume(WDFDEVICE Device, RenderVolumeState* State, bool HostLevel, const int* RemoteLevel)
{
    // Volume callbacks take their lock before this one; no path takes them in reverse.
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    const auto now = RenderRealTime(context);
    const unsigned changed = RenderVolumeSyncWrite(&context->VolumeSync, context->Diagnostics,
        *State, HostLevel, now, RemoteLevel);
    RenderDiagnosticVolume(&context->Diagnostics, State, now);
    KeReleaseSpinLock(&context->Lock, irql);
    return changed;
}

bool RenderPipeTakeVolumeSync(WDFDEVICE Device, int* Level)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    const bool notify = RenderVolumeSyncTake(&context->VolumeSync, context->State,
        context->Diagnostics, RenderRealTime(context), Level);
    KeReleaseSpinLock(&context->Lock, irql);
    return notify;
}

ULONGLONG RenderPipeAudioTime(WDFDEVICE Device, ULONGLONG RealTimeHns)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    const auto time = RenderClockNow(&context->Clock, RealTimeHns);
    KeReleaseSpinLock(&context->Lock, irql);
    return time;
}

LONGLONG RenderPipeTimerDelay(WDFDEVICE Device, ULONGLONG VirtualDueHns, ULONGLONG* GlitchHns,
    ULONGLONG PeriodHns, bool Completed)
{
    auto context = RenderContext(Device);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    ULONGLONG slip = 0;
    auto delay = RenderClockTimerDelay(&context->Clock, RenderRealTime(context), VirtualDueHns, &slip);
    if (PeriodHns) {
        const auto& state = context->State;
        const bool healthy = Completed && state.Online && state.Open && state.Ready && state.Streams == 1
            && RenderRingQueuedFrames(&state.Ring) <= 960;
        delay = RenderPacketSchedule(&context->Clock, delay, slip, PeriodHns, healthy, GlitchHns);
    }
    KeReleaseSpinLock(&context->Lock, irql);
    return delay;
}

static EVT_WDF_DEVICE_FILE_CREATE RenderFileCreate;
static VOID RenderFileCreate(WDFDEVICE Device, WDFREQUEST Request, WDFFILEOBJECT File)
{
    if (WdfFileObjectGetFileName(File)->Length) {
        WdfRequestComplete(Request, STATUS_OBJECT_NAME_NOT_FOUND);
        return;
    }
    WDFDEVICE parent = RenderControlContext(Device)->Parent;
    NTSTATUS status = WdfDeviceStopIdle(parent, TRUE);
    if (!NT_SUCCESS(status)) { WdfRequestComplete(Request, status); return; }
    auto context = RenderContext(parent);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    status = STATUS_SHARING_VIOLATION;
    if (Device != context->Control) status = STATUS_DELETE_PENDING;
    else if (!context->Reader) {
        context->Reader = File;
        RenderFileContext(File)->PowerHeld = TRUE;
        RenderProviderOpen(&context->State, true);
        RenderResetClock(context);
        status = STATUS_SUCCESS;
    }
    KeReleaseSpinLock(&context->Lock, irql);
    if (!NT_SUCCESS(status)) WdfDeviceResumeIdle(parent);
    WdfRequestComplete(Request, status);
}

static EVT_WDF_FILE_CLEANUP RenderFileCleanup;
static VOID RenderFileCleanup(WDFFILEOBJECT File)
{
    WDFDEVICE parent = RenderControlContext(WdfFileObjectGetDevice(File))->Parent;
    auto context = RenderContext(parent);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    const bool wasConnected = RenderProviderConnected(&context->State);
    WDFREQUEST request = nullptr;
    if (context->Reader == File) {
        context->Reader = nullptr;
        RenderProviderOpen(&context->State, false);
        RenderResetClock(context);
        request = RenderChangesAdvance(&context->Changes);
    }
    const bool changed = wasConnected != RenderProviderConnected(&context->State);
    const auto sequence = context->Changes.Sequence;
    KeReleaseSpinLock(&context->Lock, irql);
    RenderChangesComplete(request, sequence, STATUS_FILE_CLOSED);
    if (changed) RenderNotify(context);
    if (RenderFileContext(File)->PowerHeld) {
        RenderFileContext(File)->PowerHeld = FALSE;
        WdfDeviceResumeIdle(parent);
    }
}

static VOID RenderWaitChange(WDFQUEUE Queue, WDFREQUEST Request, size_t InputLength, size_t OutputLength)
{
    if (InputLength != sizeof(NTPODS_PLAYBACK_WAIT_CHANGE) || OutputLength != sizeof(ULONG)) {
        WdfRequestComplete(Request, STATUS_INVALID_BUFFER_SIZE);
        return;
    }
    NTPODS_PLAYBACK_WAIT_CHANGE* input = nullptr;
    NTSTATUS status = WdfRequestRetrieveInputBuffer(Request, InputLength, (PVOID*)&input, nullptr);
    if (!NT_SUCCESS(status)) { WdfRequestComplete(Request, status); return; }
    if (input->Version != 1) { WdfRequestComplete(Request, STATUS_INVALID_PARAMETER); return; }
    auto context = RenderContext(RenderControlContext(WdfIoQueueGetDevice(Queue))->Parent);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    status = !context->Reader || context->Reader != WdfRequestGetFileObject(Request)
        ? STATUS_FILE_CLOSED : RenderChangesWait(&context->Changes, Request, input->Sequence);
    const auto sequence = context->Changes.Sequence;
    KeReleaseSpinLock(&context->Lock, irql);
    if (status != STATUS_PENDING) RenderChangesComplete(Request, sequence, status);
}

static EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL RenderIoControl;
static VOID RenderIoControl(WDFQUEUE Queue, WDFREQUEST Request,
    size_t OutputLength, size_t InputLength, ULONG Code)
{
    if (Code == IOCTL_NTPODS_PLAYBACK_WAIT_CHANGE) {
        RenderWaitChange(Queue, Request, InputLength, OutputLength);
        return;
    }
    const BOOLEAN currentPcm = Code == IOCTL_NTPODS_PLAYBACK_READ_CURRENT;
    const BOOLEAN multichannel = Code == IOCTL_NTPODS_PLAYBACK_READ_MULTICHANNEL_CURRENT;
    const BOOLEAN pcm = Code == IOCTL_NTPODS_PLAYBACK_READ_PCM || currentPcm;
    const BOOLEAN statusRequest = Code == IOCTL_NTPODS_PLAYBACK_STATUS;
    const BOOLEAN provider = Code == IOCTL_NTPODS_PLAYBACK_SET_PROVIDER;
    const BOOLEAN setClock = Code == IOCTL_NTPODS_PLAYBACK_SET_CLOCK;
    const BOOLEAN setRate = Code == IOCTL_NTPODS_PLAYBACK_SET_RATE;
    const BOOLEAN syncVolume = Code == IOCTL_NTPODS_PLAYBACK_SYNC_VOLUME;
    const BOOLEAN queryClock = Code == IOCTL_NTPODS_PLAYBACK_QUERY_CLOCK;
    const BOOLEAN diagnostics = Code == IOCTL_NTPODS_PLAYBACK_DIAGNOSTICS;
    const BOOLEAN inputRequest = provider || setClock || setRate || syncVolume;
    if (!pcm && !multichannel && !statusRequest && !inputRequest && !queryClock && !diagnostics) {
        WdfRequestComplete(Request, STATUS_INVALID_DEVICE_REQUEST);
        return;
    }
    const size_t inputSize = syncVolume ? sizeof(NTPODS_PLAYBACK_VOLUME_SYNC)
        : setRate ? sizeof(NTPODS_PLAYBACK_RATE_SET)
        : setClock ? sizeof(NTPODS_PLAYBACK_CLOCK_SET) : sizeof(NTPODS_PLAYBACK_PROVIDER);
    const size_t outputSize = diagnostics ? sizeof(RenderDiagnostics)
        : queryClock ? sizeof(NTPODS_PLAYBACK_CLOCK_SNAPSHOT) : sizeof(NTPODS_PLAYBACK_STATUS);
    const size_t pcmInputSize = currentPcm ? sizeof(NTPODS_PLAYBACK_READ_CURRENT) : 0;
    if (multichannel ? InputLength != sizeof(NTPODS_PLAYBACK_READ_MULTICHANNEL_CURRENT)
            : pcm ? (InputLength != pcmInputSize || !RenderReadLengthValid(OutputLength))
            : inputRequest ? (InputLength != inputSize || OutputLength)
                           : (InputLength || OutputLength != outputSize)) {
        WdfRequestComplete(Request, STATUS_INVALID_BUFFER_SIZE);
        return;
    }
    // METHOD_BUFFERED aliases the request and PCM output.
    ULONG generation = 0, maxFrames = 0;
    if (multichannel) {
        NTPODS_PLAYBACK_READ_MULTICHANNEL_CURRENT* input = nullptr;
        const auto result = WdfRequestRetrieveInputBuffer(Request, InputLength, (PVOID*)&input, nullptr);
        if (!NT_SUCCESS(result)) { WdfRequestComplete(Request, result); return; }
        if (input->Version != 1) { WdfRequestComplete(Request, STATUS_INVALID_PARAMETER); return; }
        generation = input->Generation;
        maxFrames = input->MaxFrames;
        if (!RenderMultichannelReadValid(OutputLength, maxFrames)) {
            WdfRequestComplete(Request, STATUS_INVALID_BUFFER_SIZE);
            return;
        }
    } else if (currentPcm) {
        NTPODS_PLAYBACK_READ_CURRENT* input = nullptr;
        const auto result = WdfRequestRetrieveInputBuffer(Request, InputLength, (PVOID*)&input, nullptr);
        if (!NT_SUCCESS(result)) { WdfRequestComplete(Request, result); return; }
        if (input->Version != 1) { WdfRequestComplete(Request, STATUS_INVALID_PARAMETER); return; }
        generation = input->Generation;
    }
    PVOID buffer = nullptr;
    NTSTATUS status = inputRequest
        ? WdfRequestRetrieveInputBuffer(Request, InputLength, &buffer, nullptr)
        : WdfRequestRetrieveOutputBuffer(Request, OutputLength, &buffer, nullptr);
    ULONG_PTR bytes = 0;
    bool changed = false;
    ACXEVENT volumeEvent = nullptr;
    WDFREQUEST notification = nullptr;
    ULONG sequence = 0;
    auto control = RenderControlContext(WdfIoQueueGetDevice(Queue));
    auto context = RenderContext(control->Parent);
    if (NT_SUCCESS(status)) {
        KIRQL irql;
        KeAcquireSpinLock(&context->Lock, &irql);
        if (!context->Reader || context->Reader != WdfRequestGetFileObject(Request)) {
            status = STATUS_FILE_CLOSED;
        } else if (provider) {
            const auto input = static_cast<NTPODS_PLAYBACK_PROVIDER*>(buffer);
            const bool wasConnected = RenderProviderConnected(&context->State);
            if (input->Version != 1 || input->Ready > 1) status = STATUS_INVALID_PARAMETER;
            else if (!RenderProviderReady(&context->State, input->Ready)) status = STATUS_DEVICE_NOT_READY;
            else {
                RenderResetClock(context);
                notification = RenderChangesAdvance(&context->Changes);
                sequence = context->Changes.Sequence;
            }
            changed = wasConnected != RenderProviderConnected(&context->State);
        } else if (setClock) {
            const auto input = static_cast<NTPODS_PLAYBACK_CLOCK_SET*>(buffer);
            if (input->Version != 1 || !RenderClockParametersValid(input->IntervalTenths, input->DeltaMs))
                status = STATUS_INVALID_PARAMETER;
            else if (input->Generation != context->State.Ring.Generation)
                status = STATUS_REVISION_MISMATCH;
            else if (input->IntervalTenths != 10 && (!context->State.Online || !context->State.Ready || context->State.Streams != 1))
                status = STATUS_DEVICE_NOT_READY;
            else (void)RenderClockSet(&context->Clock, RenderRealTime(context), input->IntervalTenths, input->DeltaMs);
        } else if (setRate) {
            status = RenderApplyRate(&context->State, &context->Clock,
                *static_cast<const NTPODS_PLAYBACK_RATE_SET*>(buffer),
                context->LastSourcePacketHns, RenderRealTime(context));
        } else if (syncVolume) {
            const auto& input = *static_cast<const NTPODS_PLAYBACK_VOLUME_SYNC*>(buffer);
            if (!context->VolumeEvent || !RenderVolumeSyncRequest(&context->VolumeSync,
                    context->State, context->Diagnostics, input, RenderRealTime(context)))
                status = STATUS_DEVICE_NOT_READY;
            else if (input.Version == 1) {
                volumeEvent = context->VolumeEvent;
                WdfObjectReference(volumeEvent);
            }
        } else if (queryClock) {
            const auto real = RenderRealTime(context);
            const auto virtualTime = RenderClockNow(&context->Clock, real);
            const auto& clock = context->Clock;
            const auto nominal = clock.Phase == RenderClockActive
                ? RenderClockScale(real - clock.StartReal, 48000, 10000000) : clock.NominalFrames;
            const NTPODS_PLAYBACK_CLOCK_SNAPSHOT value = {1, context->State.Ring.Generation,
                RenderClockEffectiveInterval(&clock, real), clock.Phase, real, virtualTime, clock.RequestedIntervalTenths,
                clock.DeltaMs, clock.ActualFrames, nominal, clock.DeadlineReal};
            RtlCopyMemory(buffer, &value, sizeof(value));
            bytes = sizeof(value);
        } else if (diagnostics) {
            RtlCopyMemory(buffer, &context->Diagnostics, sizeof(context->Diagnostics));
            bytes = sizeof(context->Diagnostics);
        } else if (multichannel) {
            bytes = RenderRingTakeMultichannel(&context->State.Ring, buffer, OutputLength,
                generation, maxFrames);
        } else if (pcm) {
            bytes = currentPcm
                ? RenderRingTakeCurrent(&context->State.Ring, buffer, OutputLength, generation, &control->StereoRead)
                : RenderRingTake(&context->State.Ring, buffer, OutputLength, &control->StereoRead);
        } else {
            const auto& state = context->State;
            const NTPODS_PLAYBACK_STATUS value = {NTPODS_PLAYBACK_STATUS_VERSION, 48000, 2, 32,
                state.Online ? state.Streams : 0, RenderRingQueuedFrames(&state.Ring),
                state.Ring.DroppedFrames, state.Ring.Generation, context->Address,
                state.Ready ? 1u : 0u, state.Online ? 1u : 0u};
            RtlCopyMemory(buffer, &value, sizeof(value));
            bytes = sizeof(value);
        }
        KeReleaseSpinLock(&context->Lock, irql);
        if (pcm && bytes) RenderFinishStereoRead(&control->StereoRead, buffer, bytes);
    }
    RenderChangesComplete(notification, sequence);
    if (volumeEvent) {
        AcxEventGenerateEvent(volumeEvent);
        WdfObjectDereference(volumeEvent);
    }
    if (changed) RenderNotify(context);
    WdfRequestCompleteWithInformation(Request, status, bytes);
}

static EVT_WDF_OBJECT_CONTEXT_DESTROY RenderControlDestroy;
static VOID RenderControlDestroy(WDFOBJECT Object)
{
    WDFDEVICE parent = RenderControlContext(Object)->Parent;
    if (parent) WdfObjectDereference(parent);
}

NTSTATUS RenderPipeCreateControlDevice(WDFDEVICE Parent, ULONGLONG Address)
{
    if (!Address || Address >> 48) return STATUS_INVALID_PARAMETER;
    auto context = RenderContext(Parent);
    if (context->Control) return context->Address == Address ? STATUS_SUCCESS : STATUS_INVALID_DEVICE_STATE;
    WCHAR buffer[192], nameBuffer[64] = {}, linkBuffer[64] = {};
    MicPipeControlSddl(WdfDeviceGetDriver(Parent), buffer, RTL_NUMBER_OF(buffer));
    UNICODE_STRING sddl;
    RtlInitUnicodeString(&sddl, buffer);
    PWDFDEVICE_INIT init = WdfControlDeviceInitAllocate(WdfDeviceGetDriver(Parent), &sddl);
    if (!init) return STATUS_INSUFFICIENT_RESOURCES;
    WdfDeviceInitSetDeviceType(init, FILE_DEVICE_UNKNOWN);
    WdfDeviceInitSetCharacteristics(init, FILE_DEVICE_SECURE_OPEN, TRUE);
    WdfDeviceInitSetIoType(init, WdfDeviceIoBuffered);
    WdfDeviceInitSetExclusive(init, TRUE);
    WDF_FILEOBJECT_CONFIG config;
    WDF_FILEOBJECT_CONFIG_INIT(&config, RenderFileCreate, WDF_NO_EVENT_CALLBACK, RenderFileCleanup);
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, RENDER_FILE_CONTEXT);
    attributes.ExecutionLevel = WdfExecutionLevelPassive;
    attributes.SynchronizationScope = WdfSynchronizationScopeNone;
    WdfDeviceInitSetFileObjectConfig(init, &config, &attributes);
    NTSTATUS status = RtlStringCchPrintfW(nameBuffer, RTL_NUMBER_OF(nameBuffer), L"\\Device\\NTPodsPlayback_%012llx", Address);
    if (NT_SUCCESS(status)) status = RtlStringCchPrintfW(linkBuffer, RTL_NUMBER_OF(linkBuffer), L"\\DosDevices\\NTPodsPlayback_%012llx", Address);
    UNICODE_STRING name, link;
    RtlInitUnicodeString(&name, nameBuffer);
    RtlInitUnicodeString(&link, linkBuffer);
    if (NT_SUCCESS(status)) status = WdfDeviceInitAssignName(init, &name);
    if (!NT_SUCCESS(status)) { WdfDeviceInitFree(init); return status; }
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, RENDER_CONTROL_CONTEXT);
    attributes.ExecutionLevel = WdfExecutionLevelPassive;
    attributes.SynchronizationScope = WdfSynchronizationScopeNone;
    attributes.EvtDestroyCallback = RenderControlDestroy;
    WDFDEVICE control;
    status = WdfDeviceCreate(&init, &attributes, &control);
    if (!NT_SUCCESS(status)) { if (init) WdfDeviceInitFree(init); return status; }
    // The CDO can outlive PnP removal while an old provider handle is closing.
    WdfObjectReference(Parent);
    RenderControlContext(control)->Parent = Parent;
    status = WdfDeviceCreateSymbolicLink(control, &link);
    if (!NT_SUCCESS(status)) { WdfObjectDelete(control); return status; }
    WDF_IO_QUEUE_CONFIG queueConfig;
    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queueConfig, WdfIoQueueDispatchSequential);
    queueConfig.EvtIoDeviceControl = RenderIoControl;
    WDF_OBJECT_ATTRIBUTES_INIT(&attributes);
    // Forwarding a wait must not reenter RenderIoControl while its spin lock is held.
    attributes.SynchronizationScope = WdfSynchronizationScopeQueue;
    status = WdfIoQueueCreate(control, &queueConfig, &attributes, WDF_NO_HANDLE);
    if (!NT_SUCCESS(status)) { WdfObjectDelete(control); return status; }
    WDFQUEUE changes;
    WDF_IO_QUEUE_CONFIG_INIT(&queueConfig, WdfIoQueueDispatchManual);
    queueConfig.PowerManaged = WdfFalse;
    status = WdfIoQueueCreate(control, &queueConfig, WDF_NO_OBJECT_ATTRIBUTES, &changes);
    if (!NT_SUCCESS(status)) { WdfObjectDelete(control); return status; }
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    context->Address = Address;
    context->Control = control;
    context->Changes.Queue = changes;
    KeReleaseSpinLock(&context->Lock, irql);
    WdfControlFinishInitializing(control);
    return STATUS_SUCCESS;
}

VOID RenderPipeDeleteControlDevice(WDFDEVICE Parent)
{
    PAGED_CODE();
    auto context = RenderContext(Parent);
    KIRQL irql;
    KeAcquireSpinLock(&context->Lock, &irql);
    WDFDEVICE control = context->Control;
    context->Control = nullptr;
    context->Reader = nullptr;
    context->VolumeSync = {};
    RenderProviderOnline(&context->State, false);
    RenderProviderOpen(&context->State, false);
    RenderResetClock(context);
    const auto request = RenderChangesAdvance(&context->Changes);
    const auto sequence = context->Changes.Sequence;
    context->Changes.Queue = nullptr;
    KeReleaseSpinLock(&context->Lock, irql);
    RenderChangesComplete(request, sequence, STATUS_DEVICE_REMOVED);
    RenderNotify(context);
    if (control) WdfObjectDelete(control);
}
#endif
