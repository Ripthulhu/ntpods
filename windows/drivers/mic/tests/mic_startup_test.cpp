// The build supplies the two Device.cpp callbacks without the kernel headers.
#include <cassert>
#include <cstdio>

using NTSTATUS = int;
using VOID = void;
using WDFDRIVER = void*;
using PWDFDEVICE_INIT = void*;
using WDFOBJECT = void*;
struct CODEC_DEVICE_CONTEXT { void* Render; void* Capture; bool ExcludeD3Cold; };
using WDFDEVICE = CODEC_DEVICE_CONTEXT*;
using PCODEC_DEVICE_CONTEXT = WDFDEVICE;
struct WDF_OBJECT_ATTRIBUTES { void (*EvtCleanupCallback)(WDFOBJECT); };
struct WDF_DEVICE_PNP_CAPABILITIES { bool SurpriseRemovalOK; };
struct WDF_PNPPOWER_EVENT_CALLBACKS {
    int EvtDevicePrepareHardware, EvtDeviceReleaseHardware, EvtDeviceD0Entry, EvtDeviceD0Exit;
};
struct ACX_DEVICEINIT_CONFIG {};
struct ACX_DEVICE_CONFIG {};
constexpr NTSTATUS STATUS_SUCCESS = 0;
constexpr bool WdfTrue = true, WdfFalse = false;
constexpr int Codec_EvtDevicePrepareHardware = 1, Codec_EvtDeviceReleaseHardware = 2,
    Codec_EvtDeviceD0Entry = 3, Codec_EvtDeviceD0Exit = 4;
constexpr int CODEC_CAPTURE_COMPONENT_GUID = 0, MIC_CUSTOM_NAME = 0, captureCircuitName = 0;
#ifndef _In_
#define _In_
#define _Inout_
#endif
#define PAGED_CODE() ((void)0)
#define UNREFERENCED_PARAMETER(x) ((void)(x))
#define ASSERT assert
#define RETURN_IF_FAILED(expr) do { const auto result = (expr); if (result < 0) return result; } while (false)
#define RETURN_NTSTATUS_IF_FAILED RETURN_IF_FAILED
#define ACX_DEVICEINIT_CONFIG_INIT(p) *(p) = {}
#define ACX_DEVICE_CONFIG_INIT(p) *(p) = {}
#define WDF_PNPPOWER_EVENT_CALLBACKS_INIT(p) *(p) = {}
#define WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(p, type) *(p) = {}
#define WDF_DEVICE_PNP_CAPABILITIES_INIT(p) *(p) = {}

static CODEC_DEVICE_CONTEXT deviceContext;
static WDF_OBJECT_ATTRIBUTES attributesUsed;
static NTSTATUS captureStatus, controlStatus;
static bool initialized;
static unsigned controlAttempts, cleanups;
static void Codec_EvtDeviceContextCleanup(WDFOBJECT);
static NTSTATUS AcxDeviceInitInitialize(PWDFDEVICE_INIT, ACX_DEVICEINIT_CONFIG*) { return 0; }
static void WdfDeviceInitSetPnpPowerEventCallbacks(PWDFDEVICE_INIT, WDF_PNPPOWER_EVENT_CALLBACKS*) {}
static NTSTATUS WdfDeviceCreate(PWDFDEVICE_INIT*, WDF_OBJECT_ATTRIBUTES* attributes, WDFDEVICE* device)
{
    attributesUsed = *attributes;
    *device = &deviceContext;
    return 0;
}
static PCODEC_DEVICE_CONTEXT GetCodecDeviceContext(WDFDEVICE device) { return device; }
static NTSTATUS AcxDeviceInitialize(WDFDEVICE, ACX_DEVICE_CONFIG*) { return 0; }
static void WdfDeviceSetPnpCapabilities(WDFDEVICE, WDF_DEVICE_PNP_CAPABILITIES*) {}
static NTSTATUS CodecC_AddStaticCapture(WDFDEVICE, const int*, const int*, const int*) { return captureStatus; }
static void MicPipeInit() { initialized = true; }
static NTSTATUS MicPipeCreateControlDevice(WDFDEVICE device)
{
    assert(initialized && device == &deviceContext);
    ++controlAttempts;
    return controlStatus;
}
static void MicPipeDeleteControlDevice(WDFDEVICE device)
{
    assert(device == &deviceContext);
    ++cleanups;
}

#include "mic-callbacks.inc"

int main()
{
    captureStatus = -1;
    assert(Codec_EvtBusDeviceAdd(nullptr, nullptr) == -1);
    assert(!initialized && !controlAttempts);
    captureStatus = STATUS_SUCCESS;
    controlStatus = -2;
    assert(Codec_EvtBusDeviceAdd(nullptr, nullptr) == -2);
    assert(controlAttempts == 1 && attributesUsed.EvtCleanupCallback);
    attributesUsed.EvtCleanupCallback(&deviceContext);
    assert(cleanups == 1);
    controlStatus = STATUS_SUCCESS;
    assert(Codec_EvtBusDeviceAdd(nullptr, nullptr) == STATUS_SUCCESS);
    assert(controlAttempts == 2 && attributesUsed.EvtCleanupCallback);
    attributesUsed.EvtCleanupCallback(&deviceContext);
    assert(cleanups == 2);
    std::puts("ACX capture setup failure, cleanup and retry passed");
}
