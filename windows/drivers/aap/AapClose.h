#pragma once

#define IOCTL_LP_GET_AAP_CLOSE CTL_CODE(FILE_DEVICE_NTPODS, 0x807, METHOD_BUFFERED, FILE_READ_DATA)
#define LP_AAP_CLOSE_VERSION 1u

typedef struct _LP_AAP_CLOSE_OUTPUT {
    ULONG Version;
    ULONG AapGeneration;
    ULONG State;
    ULONG Reason;
} LP_AAP_CLOSE_OUTPUT;

enum {
    LpAapCloseNone = 0,
    LpAapCloseHci = 1,
    LpAapCloseL2capRequest = 2,
    LpAapCloseRadioPoweredDown = 3,
    LpAapCloseHardwareRemoval = 4,
    LpAapCloseOtherIndication = 5,
    LpAapCloseLocalRequest = 6
};

// HciDisconnect is zero in the WDK. Reserve zero on the wire for no recorded close.
static __inline ULONG LpAapIndicationReason(L2CAP_DISCONNECT_REASON reason)
{
    switch (reason) {
    case HciDisconnect:          return LpAapCloseHci;
    case L2capDisconnectRequest: return LpAapCloseL2capRequest;
    case RadioPoweredDown:       return LpAapCloseRadioPoweredDown;
    case HardwareRemoval:        return LpAapCloseHardwareRemoval;
    default:                     return LpAapCloseOtherIndication;
    }
}

// The state, channel and reason change together under the state spin lock.
static __inline VOID LpAapBeginOpen(PDEVICE_CONTEXT ctx, BTH_ADDR address, USHORT psm)
{
    ctx->State = LpConnecting;
    ctx->AapCloseReason = LpAapCloseNone;
    ctx->RemoteAddress = address;
    ctx->Psm = psm;
    ctx->LastAapDisconnect = NULL;
}

static __inline VOID LpAapLocalClose(PDEVICE_CONTEXT ctx)
{
    // Cleanup can run again after an indication or a failed close.
    if (ctx->State == LpConnected && ctx->ChannelHandle != NULL) {
        ctx->AapCloseReason = LpAapCloseLocalRequest;
    }
    ctx->State = LpDisconnected;
    ctx->ChannelHandle = NULL;
    ctx->RemoteAddress = 0;
}

static __inline VOID LpAapRemoteClose(PDEVICE_CONTEXT ctx, L2CAP_CHANNEL_HANDLE handle,
                                     L2CAP_DISCONNECT_REASON reason)
{
    if (handle == NULL || (ctx->ChannelHandle != NULL && handle != ctx->ChannelHandle)) return;
    // OPEN and CLOSE can still be in flight while no channel is published.
    ctx->LastAapDisconnect = handle;
    if (ctx->ChannelHandle == NULL) return;
    if (ctx->State == LpConnected) ctx->AapCloseReason = LpAapIndicationReason(reason);
    ctx->State = LpDisconnected;
    ctx->ChannelHandle = NULL;
    ctx->AttConnected = FALSE;
}
