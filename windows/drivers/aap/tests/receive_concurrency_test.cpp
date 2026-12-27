// Exercise the real IOCTL dispatch without loading a kernel driver.
#include <cassert>
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <future>
#include <mutex>
#include <vector>
#include "../Policy.h"

#define _NTPODSAAP_H_
#ifndef NTPODS_EXPERIMENTAL_PLAYBACK
#define NTPODS_EXPERIMENTAL_PLAYBACK 1
#endif
#ifndef _Use_decl_annotations_
#define _Use_decl_annotations_
#endif
#ifndef _In_
#define _In_
#endif
#define UNREFERENCED_PARAMETER(x) (void)(x)
using ULONG = uint32_t;
using LONG = int32_t;
using ULONG_PTR = uintptr_t;
using NTSTATUS = int32_t;
using BTH_ADDR = uint64_t;
using USHORT = uint16_t;
using PVOID = void*;
using BOOLEAN = bool;
using VOID = void;
constexpr NTSTATUS STATUS_SUCCESS = 0, STATUS_CANCELLED = -1,
    STATUS_DEVICE_NOT_READY = -2, STATUS_INVALID_DEVICE_REQUEST = -3,
    STATUS_BUFFER_TOO_SMALL = -4, STATUS_INVALID_PARAMETER = -5,
    STATUS_NOT_SUPPORTED = -6, STATUS_DEVICE_NOT_CONNECTED = -7, STATUS_IO_TIMEOUT = -8;
constexpr ULONG LpDisconnected = 0, LpConnecting = 1, LpConnected = 2;
using L2CAP_CHANNEL_HANDLE = void*;
enum L2CAP_DISCONNECT_REASON : int {
    HciDisconnect, L2capDisconnectRequest, RadioPoweredDown, HardwareRemoval
};
constexpr BOOLEAN FALSE = false;
constexpr ULONG FILE_DEVICE_NTPODS = 0x8000, FILE_READ_DATA = 1, METHOD_BUFFERED = 0;
#define CTL_CODE(d,f,m,a) (((d)<<16)|((a)<<14)|((f)<<2)|(m))
#define NT_SUCCESS(x) ((x) >= 0)
constexpr ULONG IOCTL_LP_CONNECT = 1, IOCTL_LP_DISCONNECT = 2,
    IOCTL_LP_SEND = 3, IOCTL_LP_RECEIVE = 4, IOCTL_LP_GET_STATUS = 5,
    IOCTL_LP_ATT_SEND = 6, IOCTL_LP_ATT_RECEIVE = 7,
    IOCTL_LP_PLAYBACK_SEND = 8, IOCTL_LP_PLAYBACK_RECEIVE = 9,
    IOCTL_LP_PLAYBACK_STATUS = 10, IOCTL_LP_PLAYBACK_MPM = 11,
    IOCTL_LP_PLAYBACK_OPEN = 12, IOCTL_LP_PLAYBACK_CLOSE = 13, IOCTL_LP_PLAYBACK_LISTEN = 14;
#pragma pack(push, 1)
struct LP_CONNECT_INPUT { uint64_t BluetoothAddress; uint16_t Psm; };
using PLP_CONNECT_INPUT = LP_CONNECT_INPUT*;
struct LP_CONNECT_OUTPUT { ULONG Success; LONG Status; };
using PLP_CONNECT_OUTPUT = LP_CONNECT_OUTPUT*;
struct LP_RECEIVE_INPUT { ULONG TimeoutMs; };
using PLP_RECEIVE_INPUT = LP_RECEIVE_INPUT*;
struct LP_STATUS_OUTPUT {
    ULONG State; uint64_t ConnectedAddress;
    ULONG AttServerRegistered, AttIndicationCount;
    LONG AttAcceptStatus; ULONG AttChannelOpen; LONG AttRegisterStatus;
};
using PLP_STATUS_OUTPUT = LP_STATUS_OUTPUT*;
#pragma pack(pop)
struct Context;
struct Queue { Context* device; };
struct Request {
    ULONG AapGeneration = 0;
    std::atomic<bool> cancelled{false};
    bool completed = false;
    NTSTATUS status = STATUS_SUCCESS;
    ULONG_PTR information = 0;
    Queue* forwarded = nullptr;
    std::vector<uint8_t> input, output;
};
using WDFREQUEST = Request*;
using WDFQUEUE = Queue*;
using WDFDEVICE = Context*;
using WDFFILEOBJECT = Context*;
using WDFWAITLOCK = std::mutex*;
struct Context {
    std::mutex operation, aapSend, aapReceive, attReceive, state;
    WDFWAITLOCK OperationLock = &operation, AapSendLock = &aapSend, AapReceiveLock = &aapReceive,
        AttReceiveLock = &attReceive, Lock = &state;
    Queue aap{this}, send{this}, att{this}, control{this}, status{this}, router{this};
    WDFQUEUE AapSendQueue = &send, AapReceiveQueue = &aap, AttReceiveQueue = &att, ControlQueue = &control,
        StatusQueue = &status;
    std::atomic<LONG> Ready{1}, Stopping{0};
    bool HasBthInterface = true, AttConnected = true;
    ULONG AapGeneration = 7, AapCloseReason = 0;
    L2CAP_CHANNEL_HANDLE ChannelHandle = this, LastAapDisconnect = nullptr;
    USHORT Psm = 0x1001;
    ULONG State = 2; uint64_t RemoteAddress = 1; LONG AttAcceptStatus = 0;
    struct { WDFQUEUE Queue = nullptr; } Playback;
    unsigned disarms = 0;
    NTSTATUS playbackClose = STATUS_SUCCESS, controlClose = STATUS_SUCCESS;
};
using PDEVICE_CONTEXT = Context*;
#include "../AapClose.h"
static_assert(IOCTL_LP_GET_AAP_CLOSE == 0x8000601Cu);
static_assert(sizeof(LP_AAP_CLOSE_OUTPUT) == 16 && sizeof(LP_STATUS_OUTPUT) == 32);
static Request* LpPacketContext(WDFREQUEST r) { return r; }
static PDEVICE_CONTEXT DeviceGetContext(WDFDEVICE d) { return d; }
static WDFDEVICE WdfIoQueueGetDevice(WDFQUEUE q) { return q->device; }
static WDFDEVICE WdfFileObjectGetDevice(WDFFILEOBJECT f) { return f; }
static void WdfWaitLockAcquire(WDFWAITLOCK l, void*) { l->lock(); }
static void WdfWaitLockRelease(WDFWAITLOCK l) { l->unlock(); }
static void WdfSpinLockAcquire(WDFWAITLOCK l) { l->lock(); }
static void WdfSpinLockRelease(WDFWAITLOCK l) { l->unlock(); }
static LONG InterlockedExchange(std::atomic<LONG>* p, LONG v) { return p->exchange(v); }
static LONG InterlockedCompareExchange(std::atomic<LONG>* p, LONG v, LONG expected) {
    p->compare_exchange_strong(expected, v); return expected;
}
static bool WdfRequestIsCanceled(WDFREQUEST r) { return r->cancelled; }
static void WdfRequestCompleteWithInformation(WDFREQUEST r, NTSTATUS s, ULONG_PTR n) {
    assert(!r->completed); r->status = s; r->information = n; r->completed = true;
}
static void WdfRequestComplete(WDFREQUEST r, NTSTATUS s) {
    WdfRequestCompleteWithInformation(r, s, 0);
}
static NTSTATUS WdfRequestForwardToIoQueue(WDFREQUEST r, WDFQUEUE q) {
    assert(!r->completed); r->forwarded = q; return STATUS_SUCCESS;
}
static NTSTATUS retrieve(std::vector<uint8_t>& data, size_t min, PVOID* p, size_t* n) {
    if (data.size() < min) return STATUS_BUFFER_TOO_SMALL;
    *p = data.data(); *n = data.size(); return STATUS_SUCCESS;
}
static NTSTATUS WdfRequestRetrieveInputBuffer(WDFREQUEST r, size_t m, PVOID* p, size_t* n) {
    return retrieve(r->input, m, p, n);
}
static NTSTATUS WdfRequestRetrieveOutputBuffer(WDFREQUEST r, size_t m, PVOID* p, size_t* n) {
    return retrieve(r->output, m, p, n);
}
struct ReceiveGate {
    std::mutex lock;
    std::condition_variable changed;
    bool entered = false, released = false;
    WDFREQUEST parent = nullptr;
    NTSTATUS receive(WDFREQUEST r, ULONG* n) {
        std::unique_lock<std::mutex> guard(lock);
        entered = true; parent = r; changed.notify_all();
        changed.wait(guard, [&] { return released; });
        *n = 4; return STATUS_SUCCESS;
    }
    void wait() {
        std::unique_lock<std::mutex> guard(lock);
        assert(changed.wait_for(guard, std::chrono::seconds(2), [&] { return entered; }));
    }
    void release() {
        std::lock_guard<std::mutex> guard(lock); released = true; changed.notify_all();
    }
    void reset() {
        std::lock_guard<std::mutex> guard(lock); entered = released = false; parent = nullptr;
    }
} aapGate, attGate, attSendGate;
static WDFREQUEST lastSendParent;
static NTSTATUS LpSend(PDEVICE_CONTEXT, PVOID, ULONG, WDFREQUEST r) {
    lastSendParent = r; return STATUS_SUCCESS;
}
static NTSTATUS LpAttSend(PDEVICE_CONTEXT, PVOID, ULONG, WDFREQUEST r) {
    ULONG unused;
    return attSendGate.receive(r, &unused);
}
static NTSTATUS LpReceive(PDEVICE_CONTEXT, PVOID, ULONG, ULONG* n, ULONG, WDFREQUEST r) {
    return aapGate.receive(r, n);
}
static NTSTATUS LpAttReceive(PDEVICE_CONTEXT, PVOID, ULONG, ULONG* n, ULONG, WDFREQUEST r) {
    return attGate.receive(r, n);
}
static NTSTATUS LpConnect(PDEVICE_CONTEXT, BTH_ADDR, USHORT, WDFREQUEST) { return STATUS_SUCCESS; }
static unsigned disconnects, attCloses;
static NTSTATUS LpDisconnect(PDEVICE_CONTEXT c) {
    ++disconnects;
    std::lock_guard<std::mutex> guard(c->state);
    LpAapLocalClose(c);
    c->AttConnected = false;
    return c->controlClose;
}
#if NTPODS_EXPERIMENTAL_PLAYBACK
static void LpPlaybackCaptureChannels(PDEVICE_CONTEXT, WDFREQUEST) { assert(false); }
static void LpEvtPlaybackIoctl(WDFQUEUE, WDFREQUEST, size_t, size_t, ULONG) { assert(false); }
static NTSTATUS LpPlaybackDisarm(PDEVICE_CONTEXT c) {
    ++c->disarms;
    return c->playbackClose;
}
#endif
static NTSTATUS LpCloseAttChannel(PDEVICE_CONTEXT) { ++attCloses; return STATUS_SUCCESS; }
static void LpStopChannels(PDEVICE_CONTEXT c) { c->Stopping = 1; }
#include "../Ioctl.c"

static void submit(Context& c, Request& r, ULONG code) {
    LpEvtIoDispatch(&c.router, &r, r.output.size(), r.input.size(), code);
    if (r.forwarded == c.ControlQueue || r.forwarded == c.AapSendQueue)
        LpEvtIoDeviceControl(r.forwarded, &r, r.output.size(), r.input.size(), code);
    else if (r.forwarded == c.StatusQueue)
        LpEvtIoStatus(r.forwarded, &r, r.output.size(), r.input.size(), code);
}
static void receive(Request& r, ULONG code) {
    assert(r.forwarded);
    LpEvtIoReceive(r.forwarded, &r, r.output.size(), r.input.size(), code);
}
static LP_AAP_CLOSE_OUTPUT readClose(Context& c) {
    Request r;
    r.output.resize(32, 0xAA);
    submit(c, r, IOCTL_LP_GET_AAP_CLOSE);
    assert(r.completed && r.forwarded == c.StatusQueue && r.status == STATUS_SUCCESS);
    assert(r.information == 16 && r.output[16] == 0xAA);
    LP_AAP_CLOSE_OUTPUT snapshot;
    std::memcpy(&snapshot, r.output.data(), sizeof(snapshot));
    assert(snapshot.Version == 1);
    return snapshot;
}
static void aapCloseReasons() {
    const L2CAP_DISCONNECT_REASON indications[] = {
        HciDisconnect, L2capDisconnectRequest, RadioPoweredDown, HardwareRemoval,
        static_cast<L2CAP_DISCONNECT_REASON>(37)
    };
    ULONG expected = 0;
    for (auto reason : indications) {
        Context c;
        auto channel = c.ChannelHandle;
        LpAapRemoteClose(&c, nullptr, HardwareRemoval);
        LpAapRemoteClose(&c, &expected, HardwareRemoval);
        assert(!c.LastAapDisconnect);
        auto active = readClose(c);
        assert(active.State == LpConnected && active.Reason == 0 && c.AttConnected);
        LpAapRemoteClose(&c, channel, reason);
        assert(!c.AttConnected && !c.ChannelHandle);
        LpAapRemoteClose(&c, channel, RadioPoweredDown);
        LpAapLocalClose(&c);
        auto closed = readClose(c);
        ++expected;
        assert(closed.AapGeneration == 7 && closed.State == LpDisconnected && closed.Reason == expected);

        LpAapBeginOpen(&c, 1, 0x1001);
        LpAapRemoteClose(&c, channel, HardwareRemoval);
        assert(c.LastAapDisconnect == channel && readClose(c).Reason == 0);
        c.ChannelHandle = &expected;
        ++c.AapGeneration;
        c.State = LpConnected;
        LpAapRemoteClose(&c, channel, HardwareRemoval);
        auto replacement = readClose(c);
        assert(replacement.AapGeneration == 8 && replacement.State == LpConnected && !replacement.Reason);
        LpAapLocalClose(&c);
        c.ChannelHandle = &expected; // a failed CLOSE can restore a handle for retry
        LpAapRemoteClose(&c, c.ChannelHandle, HciDisconnect);
        auto local = readClose(c);
        assert(local.State == LpDisconnected && local.Reason == 6);
    }

    Context c;
    auto reject = [&](size_t input, size_t output, bool cancelled, NTSTATUS error) {
        Request r;
        r.input.resize(input);
        r.output.resize(output);
        r.cancelled = cancelled;
        submit(c, r, IOCTL_LP_GET_AAP_CLOSE);
        assert(r.completed && r.status == error && r.information == 0);
    };
    reject(1, 16, false, STATUS_INVALID_PARAMETER);
    reject(0, 15, false, STATUS_BUFFER_TOO_SMALL);
    reject(0, 16, true, STATUS_CANCELLED);
    c.Stopping = 1;
    reject(0, 16, false, STATUS_DEVICE_NOT_READY);
}
#if NTPODS_EXPERIMENTAL_PLAYBACK
static void disconnectWithRetainedHandle() {
    for (auto playback : {STATUS_SUCCESS, STATUS_IO_TIMEOUT}) {
        for (auto control : {STATUS_SUCCESS, STATUS_DEVICE_NOT_CONNECTED}) {
            Context c;
            c.playbackClose = playback;
            c.controlClose = control;
            const auto before = disconnects;
            Request pending;
            pending.input.resize(8);
            LpEvtIoDispatch(&c.router, &pending, 0, pending.input.size(), IOCTL_LP_SEND);
            assert(pending.forwarded == c.AapSendQueue);
            Request close;
            submit(c, close, IOCTL_LP_DISCONNECT);
            assert(c.disarms == 1 && disconnects == before + 1);
            assert(close.completed && close.information == 0);
            assert(close.status == (NT_SUCCESS(playback) ? control : playback));

            // A duplicate handle can query the same device before file cleanup.
            Request retained;
            LP_STATUS_OUTPUT snapshot{};
            retained.output.resize(sizeof(snapshot));
            submit(c, retained, IOCTL_LP_GET_STATUS);
            assert(retained.status == STATUS_SUCCESS && retained.information == sizeof(snapshot));
            std::memcpy(&snapshot, retained.output.data(), sizeof(snapshot));
            assert(snapshot.State == LpDisconnected && !snapshot.AttChannelOpen);
            LpEvtIoDeviceControl(pending.forwarded, &pending, 0, pending.input.size(), IOCTL_LP_SEND);
            assert(pending.completed && pending.status == STATUS_DEVICE_NOT_CONNECTED);
        }
    }
}
#endif
int main() {
    aapCloseReasons();
    // Keep portable security/bounds helpers compiled with the same strict warnings.
    assert(LpIsAllowedUserSid(L"S-1-5-21-1-2-3-1001", 19));
    assert(LpReceiveTimeout(1000) == 100);
    Context c;
    Request aap, att, send;
    aap.output.resize(128); att.output.resize(128); send.input.resize(8);
    submit(c, aap, IOCTL_LP_RECEIVE);
    submit(c, att, IOCTL_LP_ATT_RECEIVE);
    assert(aap.forwarded == c.AapReceiveQueue && att.forwarded == c.AttReceiveQueue);
    auto aapWork = std::async(std::launch::async, [&] { receive(aap, IOCTL_LP_RECEIVE); });
    aapGate.wait();
    auto attWork = std::async(std::launch::async, [&] { receive(att, IOCTL_LP_ATT_RECEIVE); });
    attGate.wait();
    auto sendWork = std::async(std::launch::async, [&] { submit(c, send, IOCTL_LP_SEND); });
    assert(sendWork.wait_for(std::chrono::seconds(2)) == std::future_status::ready);
    sendWork.get();
    assert(send.completed && send.status == STATUS_SUCCESS && lastSendParent == &send);
    assert(aapGate.parent == &aap && attGate.parent == &att);
    aap.cancelled = true;
    aapGate.release(); aapWork.get();
    assert(aap.status == STATUS_CANCELLED && aap.information == 0);
    assert(!att.completed); // Canceling AAP did not cancel the separate ATT read.
    attGate.release(); attWork.get();
    assert(att.status == STATUS_SUCCESS && att.information == 4);

    // A pending ATT open/send owns the real control handler's OperationLock.
    Request attSend; attSend.input.resize(8);
    auto blockedControl = std::async(std::launch::async, [&] { submit(c, attSend, IOCTL_LP_ATT_SEND); });
    attSendGate.wait();
    Request bufferControl; bufferControl.input.resize(8);
    auto urgent = std::async(std::launch::async, [&] { submit(c, bufferControl, IOCTL_LP_SEND); });
    assert(urgent.wait_for(std::chrono::seconds(2)) == std::future_status::ready);
    urgent.get();
    assert(bufferControl.forwarded == c.AapSendQueue && bufferControl.status == STATUS_SUCCESS);
    assert(lastSendParent == &bufferControl);
    Request status; status.output.resize(sizeof(LP_STATUS_OUTPUT));
    auto statusWork = std::async(std::launch::async, [&] {
        submit(c, status, IOCTL_LP_GET_STATUS);
        assert(readClose(c).State == LpConnected);
    });
    assert(statusWork.wait_for(std::chrono::seconds(2)) == std::future_status::ready);
    statusWork.get();
    assert(status.forwarded == c.StatusQueue && status.status == STATUS_SUCCESS);
    assert(status.information == sizeof(LP_STATUS_OUTPUT));
    LP_STATUS_OUTPUT snapshot;
    std::memcpy(&snapshot, status.output.data(), sizeof(snapshot));
    assert(snapshot.State == c.State && snapshot.ConnectedAddress == c.RemoteAddress);
    assert(snapshot.AttChannelOpen == 1 && snapshot.AttAcceptStatus == c.AttAcceptStatus);
    assert(snapshot.AttServerRegistered == 0 && snapshot.AttIndicationCount == 0);
    assert(snapshot.AttRegisterStatus == STATUS_NOT_SUPPORTED);
    aapGate.reset();
    Request liveMic; liveMic.output.resize(128);
    submit(c, liveMic, IOCTL_LP_RECEIVE);
    auto liveMicWork = std::async(std::launch::async, [&] { receive(liveMic, IOCTL_LP_RECEIVE); });
    aapGate.wait(); aapGate.release();
    assert(liveMicWork.wait_for(std::chrono::seconds(2)) == std::future_status::ready);
    liveMicWork.get();
    assert(liveMic.status == STATUS_SUCCESS && liveMic.information == 4);
    assert(blockedControl.wait_for(std::chrono::milliseconds(0)) == std::future_status::timeout);
    attSendGate.release(); blockedControl.get();
    assert(attSend.status == STATUS_SUCCESS);

    attSendGate.reset();
    Request aborted; aborted.input.resize(8);
    auto cancel = std::async(std::launch::async, [&] { submit(c, aborted, IOCTL_LP_ATT_SEND); });
    attSendGate.wait();
    aborted.cancelled = true;
    attSendGate.release(); cancel.get();
    assert(aborted.status == STATUS_CANCELLED && attCloses == 1 && disconnects == 0);

    // A reconnect in the forwarding window must not retarget old packets.
    for (ULONG code : {IOCTL_LP_SEND, IOCTL_LP_ATT_SEND, IOCTL_LP_RECEIVE, IOCTL_LP_ATT_RECEIVE}) {
        Request old;
        const bool reading = code == IOCTL_LP_RECEIVE || code == IOCTL_LP_ATT_RECEIVE;
        if (reading) old.output.resize(16); else old.input.resize(8);
        LpEvtIoDispatch(&c.router, &old, old.output.size(), old.input.size(), code);
        assert(old.AapGeneration == c.AapGeneration);
        ++c.AapGeneration;
        if (reading) receive(old, code);
        else LpEvtIoDeviceControl(old.forwarded, &old, 0, old.input.size(), code);
        assert(old.status == STATUS_DEVICE_NOT_CONNECTED && old.information == 0);
    }
    assert(lastSendParent == &bufferControl);

    Request shortStatus; shortStatus.output.resize(sizeof(LP_STATUS_OUTPUT) - 1);
    submit(c, shortStatus, IOCTL_LP_GET_STATUS);
    assert(shortStatus.status == STATUS_BUFFER_TOO_SMALL && shortStatus.information == 0);
    Request malformedStatus; malformedStatus.input.resize(1); malformedStatus.output.resize(sizeof(snapshot));
    submit(c, malformedStatus, IOCTL_LP_GET_STATUS);
    assert(malformedStatus.status == STATUS_INVALID_PARAMETER && malformedStatus.information == 0);
    Request cancelledStatus; cancelledStatus.cancelled = true; cancelledStatus.output.resize(sizeof(snapshot));
    submit(c, cancelledStatus, IOCTL_LP_GET_STATUS);
    assert(cancelledStatus.status == STATUS_CANCELLED && cancelledStatus.information == 0);
    c.Ready = 0;
    Request notReadyStatus; notReadyStatus.output.resize(sizeof(snapshot));
    submit(c, notReadyStatus, IOCTL_LP_GET_STATUS);
    assert(notReadyStatus.status == STATUS_DEVICE_NOT_READY && notReadyStatus.information == 0);
    c.Ready = 1;

    // Status must not combine fields from different connection-state updates.
    c.RemoteAddress = c.State + 0x100000000ull;
    c.AttAcceptStatus = (LONG)c.State;
    std::atomic<bool> stopUpdates{false};
    auto stateWork = std::async(std::launch::async, [&] {
        while (!stopUpdates) {
            std::lock_guard<std::mutex> guard(c.state);
            c.State = (c.State + 1) % 3;
            c.RemoteAddress = c.State + 0x100000000ull;
            c.AttAcceptStatus = (LONG)c.State;
        }
    });
    for (unsigned i = 0; i < 1000; ++i) {
        Request current; current.output.resize(sizeof(snapshot));
        submit(c, current, IOCTL_LP_GET_STATUS);
        assert(current.status == STATUS_SUCCESS);
        std::memcpy(&snapshot, current.output.data(), sizeof(snapshot));
        assert(snapshot.ConnectedAddress == snapshot.State + 0x100000000ull);
        assert(snapshot.AttAcceptStatus == (LONG)snapshot.State);
    }
    stopUpdates = true; stateWork.get();

    Request malformed; malformed.input.resize(3); malformed.output.resize(128);
    submit(c, malformed, IOCTL_LP_RECEIVE); receive(malformed, IOCTL_LP_RECEIVE);
    assert(malformed.status == STATUS_INVALID_PARAMETER && malformed.information == 0);
    Request oversized; oversized.output.resize(LP_MAX_PACKET_BYTES + 1);
    submit(c, oversized, IOCTL_LP_ATT_RECEIVE); receive(oversized, IOCTL_LP_ATT_RECEIVE);
    assert(oversized.status == STATUS_BUFFER_TOO_SMALL);
    Request cancelled; cancelled.cancelled = true; cancelled.output.resize(128);
    submit(c, cancelled, IOCTL_LP_RECEIVE); receive(cancelled, IOCTL_LP_RECEIVE);
    assert(cancelled.status == STATUS_CANCELLED);
    LpEvtIoStop(&c.aap, nullptr, 0);
    Request stopped; stopped.output.resize(128);
    submit(c, stopped, IOCTL_LP_RECEIVE); receive(stopped, IOCTL_LP_RECEIVE);
    assert(stopped.status == STATUS_DEVICE_NOT_READY);
    Request stoppedStatus; stoppedStatus.output.resize(sizeof(snapshot));
    submit(c, stoppedStatus, IOCTL_LP_GET_STATUS);
    assert(stoppedStatus.status == STATUS_DEVICE_NOT_READY && stoppedStatus.information == 0);
#if NTPODS_EXPERIMENTAL_PLAYBACK
    disconnectWithRetainedHandle();
#endif
    puts("AAP concurrent receive/status, blocked ATT control, cancellation and boundary checks passed");
}
