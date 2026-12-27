using System.Text.Json;
using System.Text.Json.Serialization;
using System.Globalization;
using System.Numerics;

namespace NTPods.WinUI.Ipc;

// Keep wire names and event/cmd tags in sync with windows/ipc/src/lib.rs.

/// Battery levels (percent), each optional — a packet may carry only some.
public sealed class Battery
{
    [JsonPropertyName("left")] public byte? Left { get; set; }
    [JsonPropertyName("right")] public byte? Right { get; set; }
    [JsonPropertyName("case")] public byte? Case { get; set; }
    [JsonPropertyName("headphone")] public byte? Headphone { get; set; }

    [JsonPropertyName("left_charging")] public bool LeftCharging { get; set; }
    [JsonPropertyName("right_charging")] public bool RightCharging { get; set; }
    [JsonPropertyName("case_charging")] public bool CaseCharging { get; set; }
    [JsonPropertyName("headphone_charging")] public bool HeadphoneCharging { get; set; }
}

public sealed class BatteryObservation
{
    [JsonPropertyName("timestamp_ms")] public ulong? TimestampMs { get; set; }
    [JsonRequired, JsonPropertyName("live")] public bool Live { get; set; }
    // Explicit absence must survive retaining a cached percentage; age alone does not imply absence.
    [JsonPropertyName("present")] public bool? Present { get; set; }
    [JsonPropertyName("connected_bud")] public bool ConnectedBud { get; set; }
}

public sealed class BatteryFreshness
{
    [JsonRequired, JsonPropertyName("left")] public BatteryObservation Left { get; set; } = new();
    [JsonRequired, JsonPropertyName("right")] public BatteryObservation Right { get; set; } = new();
    [JsonRequired, JsonPropertyName("case")] public BatteryObservation Case { get; set; } = new();
    [JsonRequired, JsonPropertyName("headphone")] public BatteryObservation Headphone { get; set; } = new();
    [JsonIgnore] public bool IsValid => Left is not null && Right is not null && Case is not null && Headphone is not null;
}

public sealed record BatteryHealthReport
{
    [JsonRequired, JsonPropertyName("received_ms")] public long ReceivedMs { get; init; }
    [JsonPropertyName("cycles")] public ushort? Cycles { get; init; }
    [JsonPropertyName("capacity_deci_mah")] public uint? CapacityDeciMah { get; init; }
    [JsonPropertyName("charging_seconds")] public uint? ChargingSeconds { get; init; }
    [JsonPropertyName("wireless_seconds")] public uint? WirelessSeconds { get; init; }
    [JsonPropertyName("temperature_c")] public short[]? TemperatureC { get; init; }
    [JsonIgnore] public bool IsValid => ReceivedMs is > 0 and <= 253402300799999 &&
        Cycles != ushort.MaxValue && (CapacityDeciMah is null or (> 0 and <= 655340)) &&
        (Cycles != null || CapacityDeciMah != null || ChargingSeconds != null || WirelessSeconds != null || TemperatureC != null) &&
        ChargingSeconds != uint.MaxValue && WirelessSeconds != uint.MaxValue &&
        (TemperatureC is null || TemperatureC is [var low, var average, var high] &&
            low > short.MinValue && low <= average && average <= high && high < short.MaxValue);
}

public sealed record BatteryHealth
{
    [JsonRequired, JsonPropertyName("session")] public ulong Session { get; init; }
    [JsonRequired, JsonPropertyName("pending")] public bool Pending { get; init; }
    [JsonRequired, JsonPropertyName("unavailable")] public bool Unavailable { get; init; }
    [JsonPropertyName("reconnect_required")] public bool ReconnectRequired { get; init; }
    [JsonPropertyName("left")] public BatteryHealthReport? Left { get; init; }
    [JsonPropertyName("right")] public BatteryHealthReport? Right { get; init; }
    [JsonPropertyName("case")] public BatteryHealthReport? Case { get; init; }
    [JsonIgnore] public bool CanRead => !Pending && !ReconnectRequired;
    [JsonIgnore] public bool IsValid => !(Pending && (Unavailable || ReconnectRequired)) && Left is not { IsValid: false } &&
        Right is not { IsValid: false } && Case is not { IsValid: false };
}

public sealed record PlaybackBitrate
{
    [JsonRequired, JsonPropertyName("best_effort")] public bool BestEffort { get; init; } = true;
    [JsonRequired, JsonPropertyName("kbps")] public uint Kbps { get; init; } = 256;
    [JsonPropertyName("variable")] public bool Variable { get; init; }
    public bool IsValidFor(string mode) => mode switch
    {
        "aac" => !Variable && Kbps is >= 96 and <= 512,
        "aac_eld" => Kbps is >= 128 and <= 256 && (!Variable || BestEffort && Kbps == 256),
        _ => false
    };
}

public sealed record PlaybackLinkSettings
{
    [JsonRequired, JsonPropertyName("mode")] public string Mode { get; init; } = "off";
    [JsonRequired, JsonPropertyName("kbps")] public ushort Kbps { get; init; } = 174;
    [JsonIgnore] public bool IsValid => Mode is "off" or "automatic" or "manual" && Kbps is >= 128 and <= 256;

    public static PlaybackLinkSettings? FromInput(string mode, double kbps) =>
        double.IsFinite(kbps) && kbps == Math.Truncate(kbps) && kbps is >= 128 and <= 256 &&
        mode is "off" or "automatic" or "manual" ? new() { Mode = mode, Kbps = (ushort)kbps } : null;
}

public sealed record HearingAidSettings
{
    [JsonRequired, JsonPropertyName("left_eq")] public float[] LeftEq { get; init; } = [];
    [JsonRequired, JsonPropertyName("right_eq")] public float[] RightEq { get; init; } = [];
    [JsonRequired, JsonPropertyName("left_amplification")] public float LeftAmplification { get; init; }
    [JsonRequired, JsonPropertyName("right_amplification")] public float RightAmplification { get; init; }
    [JsonRequired, JsonPropertyName("left_tone")] public float LeftTone { get; init; }
    [JsonRequired, JsonPropertyName("right_tone")] public float RightTone { get; init; }
    [JsonRequired, JsonPropertyName("left_conversation_boost")] public bool LeftConversationBoost { get; init; }
    [JsonRequired, JsonPropertyName("right_conversation_boost")] public bool RightConversationBoost { get; init; }
    [JsonRequired, JsonPropertyName("left_ambient_noise_reduction")] public float LeftAmbientNoiseReduction { get; init; }
    [JsonRequired, JsonPropertyName("right_ambient_noise_reduction")] public float RightAmbientNoiseReduction { get; init; }
    [JsonRequired, JsonPropertyName("own_voice")] public float OwnVoice { get; init; }
    [JsonIgnore] public bool IsValid => ValidCurve(LeftEq) && ValidCurve(RightEq) &&
        InRange(LeftAmplification, -1.5f, 1.5f) && InRange(RightAmplification, -1.5f, 1.5f) &&
        InRange(LeftTone, -1, 1) && InRange(RightTone, -1, 1) &&
        InRange(LeftAmbientNoiseReduction, 0, 1) && InRange(RightAmbientNoiseReduction, 0, 1) &&
        InRange(OwnVoice, 0, 1);

    private static bool InRange(float value, float min, float max) => float.IsFinite(value) && value >= min && value <= max;
    private static bool ValidCurve(float[]? curve) => curve is { Length: 8 } && curve.All(value => InRange(value, 0, 90));

    public bool SameValues(HearingAidSettings? other) => other is not null &&
        LeftEq.SequenceEqual(other.LeftEq) && RightEq.SequenceEqual(other.RightEq) &&
        this with { LeftEq = other.LeftEq, RightEq = other.RightEq } == other;
}

public sealed record TransparencySettings
{
    [JsonRequired, JsonPropertyName("enabled")] public bool Enabled { get; init; }
    [JsonRequired, JsonPropertyName("left_eq")] public float[] LeftEq { get; init; } = [];
    [JsonRequired, JsonPropertyName("right_eq")] public float[] RightEq { get; init; } = [];
    [JsonRequired, JsonPropertyName("own_voice")] public float OwnVoice { get; init; }
    [JsonRequired, JsonPropertyName("left_amplification")] public float LeftAmplification { get; init; }
    [JsonRequired, JsonPropertyName("right_amplification")] public float RightAmplification { get; init; }
    [JsonRequired, JsonPropertyName("left_tone")] public float LeftTone { get; init; }
    [JsonRequired, JsonPropertyName("right_tone")] public float RightTone { get; init; }
    [JsonRequired, JsonPropertyName("left_conversation_boost")] public bool LeftConversationBoost { get; init; }
    [JsonRequired, JsonPropertyName("right_conversation_boost")] public bool RightConversationBoost { get; init; }
    [JsonRequired, JsonPropertyName("left_ambient_noise_reduction")] public float LeftAmbientNoiseReduction { get; init; }
    [JsonRequired, JsonPropertyName("right_ambient_noise_reduction")] public float RightAmbientNoiseReduction { get; init; }
    [JsonIgnore] public bool IsValid =>
        float.IsFinite(LeftAmplification) && LeftAmplification is >= -1 and <= 2 &&
        float.IsFinite(RightAmplification) && RightAmplification is >= -1 and <= 2 &&
        float.IsFinite(LeftTone) && LeftTone is >= -1 and <= 1 &&
        float.IsFinite(RightTone) && RightTone is >= -1 and <= 1 &&
        float.IsFinite(LeftAmbientNoiseReduction) && LeftAmbientNoiseReduction is >= 0 and <= 1 &&
        float.IsFinite(RightAmbientNoiseReduction) && RightAmbientNoiseReduction is >= 0 and <= 1 &&
        float.IsFinite(OwnVoice) && OwnVoice is >= 0 and <= 1 &&
        LeftEq is { Length: 8 } && RightEq is { Length: 8 } &&
        LeftEq.Concat(RightEq).All(v => float.IsFinite(v) && v is >= 0 and <= 100);

    public bool SameValues(TransparencySettings? other) => other is not null &&
        LeftEq.SequenceEqual(other.LeftEq) && RightEq.SequenceEqual(other.RightEq) &&
        this with { LeftEq = other.LeftEq, RightEq = other.RightEq } == other;
}

public sealed record AccommodationsPreset
{
    [JsonRequired, JsonPropertyName("tuning")] public required string Tuning { get; init; }
    [JsonRequired, JsonPropertyName("optimization")] public required string Optimization { get; init; }
    [JsonIgnore] public bool IsValid => Tuning is "balanced_tone" or "vocal_range" or "brightness" &&
        Optimization is "slight" or "moderate" or "strong";
}

public sealed record AccommodationsSelection
{
    [JsonRequired, JsonPropertyName("phone")] public bool Phone { get; init; }
    [JsonRequired, JsonPropertyName("media")] public bool Media { get; init; }
    [JsonRequired, JsonPropertyName("preset")] public AccommodationsPreset? Preset { get; init; }
    [JsonPropertyName("audiogram")] public bool Audiogram { get; init; }
    [JsonIgnore] public bool IsValid => Preset is not { IsValid: false } && (!Audiogram || Preset is null);
}

public sealed record HeadphoneAccommodationsState
{
    [JsonRequired, JsonPropertyName("session")] public ulong Session { get; init; }
    [JsonRequired, JsonPropertyName("revision")] public ulong Revision { get; init; }
    [JsonPropertyName("edit_version")] public ulong EditVersion { get; init; }
    [JsonPropertyName("requested")] public AccommodationsSelection? Requested { get; init; }
    [JsonPropertyName("audiogram")] public bool Audiogram { get; init; }
    [JsonPropertyName("audiogram_available")] public bool AudiogramAvailable { get; init; }
    [JsonRequired, JsonPropertyName("phone")] public bool? Phone { get; init; }
    [JsonRequired, JsonPropertyName("media")] public bool? Media { get; init; }
    [JsonRequired, JsonPropertyName("preset")] public AccommodationsPreset? Preset { get; init; }
    [JsonRequired, JsonPropertyName("editable")] public bool Editable { get; init; }
    [JsonRequired, JsonPropertyName("pending")] public bool Pending { get; init; }
    [JsonRequired, JsonPropertyName("result")] public string? Result { get; init; }
    [JsonRequired, JsonPropertyName("error")] public string? Error { get; init; }
    [JsonIgnore] public bool IsValid => Preset is not { IsValid: false } && Requested is not { IsValid: false } &&
        (!Audiogram || Preset is null) &&
        (Requested is null || Session != 0 && EditVersion != 0) &&
        Result is null or "reported" or "no_change" or "not_sent" or "sent" or "unconfirmed" or "confirmed" &&
        (!Editable || Session != 0 && Phone.HasValue && Media.HasValue);
}

public sealed class GetHeadphoneAccommodationsCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_headphone_accommodations";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
}

public sealed class SetHeadphoneAccommodationsCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_headphone_accommodations";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("session")] public ulong Session { get; init; }
    [JsonPropertyName("revision")] public ulong Revision { get; init; }
    [JsonPropertyName("edit_version")] public ulong EditVersion { get; init; }
    [JsonPropertyName("audiogram")] public bool Audiogram { get; init; }
    [JsonPropertyName("phone")] public bool? Phone { get; init; }
    [JsonPropertyName("media")] public bool? Media { get; init; }
    [JsonPropertyName("preset")] public AccommodationsPreset? Preset { get; init; }
}

public sealed record HardwareDiagnosticEar
{
    [JsonRequired, JsonPropertyName("measured_at_unix_seconds")] public ulong MeasuredAtUnixSeconds { get; init; }
    [JsonPropertyName("first_use_unix_seconds")] public uint? FirstUseUnixSeconds { get; init; }
    [JsonRequired, JsonPropertyName("general")] public byte General { get; init; }
    [JsonRequired, JsonPropertyName("measurement")] public byte Measurement { get; init; }
    [JsonRequired, JsonPropertyName("component_failures")] public byte? ComponentFailures { get; init; }
    [JsonRequired, JsonPropertyName("unknown_bits")] public uint UnknownBits { get; init; }
    [JsonIgnore] public bool IsValid => General <= 7 && Measurement <= 7 &&
        (ComponentFailures is null || (MeasuredAtUnixSeconds != 0 && Measurement <= 1));
}

public sealed record HardwareDiagnostics
{
    [JsonRequired, JsonPropertyName("read_at_unix_seconds")] public ulong ReadAtUnixSeconds { get; init; }
    [JsonRequired, JsonPropertyName("left")] public required HardwareDiagnosticEar Left { get; init; }
    [JsonRequired, JsonPropertyName("right")] public required HardwareDiagnosticEar Right { get; init; }
    [JsonIgnore] public bool IsValid => Left is { IsValid: true } && Right is { IsValid: true };
}

public sealed record HearingMetadata
{
    [JsonRequired, JsonPropertyName("read_at_unix_seconds")] public ulong ReadAtUnixSeconds { get; init; }
    [JsonRequired, JsonPropertyName("test_mode_raw")] public byte? TestModeRaw { get; init; }
    [JsonRequired, JsonPropertyName("dosimetry_sensitivity_raw")] public float? DosimetrySensitivityRaw { get; init; }
    [JsonRequired, JsonPropertyName("dosimetry_volume_curve_raw")] public float[]? DosimetryVolumeCurveRaw { get; init; }
    [JsonIgnore] public bool IsValid => (DosimetrySensitivityRaw is null || float.IsFinite(DosimetrySensitivityRaw.Value)) &&
        (DosimetryVolumeCurveRaw is null || DosimetryVolumeCurveRaw.Length == 17 && DosimetryVolumeCurveRaw.All(float.IsFinite));

    public bool SameValues(HearingMetadata? other) => other is not null && ReadAtUnixSeconds == other.ReadAtUnixSeconds &&
        TestModeRaw == other.TestModeRaw && DosimetrySensitivityRaw == other.DosimetrySensitivityRaw &&
        (DosimetryVolumeCurveRaw is null ? other.DosimetryVolumeCurveRaw is null :
            other.DosimetryVolumeCurveRaw is not null && DosimetryVolumeCurveRaw.SequenceEqual(other.DosimetryVolumeCurveRaw));
}

public sealed record HardwareCheckState
{
    [JsonRequired, JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonRequired, JsonPropertyName("phase")] public required string Phase { get; init; }
    [JsonRequired, JsonPropertyName("left_updated")] public bool LeftUpdated { get; init; }
    [JsonRequired, JsonPropertyName("right_updated")] public bool RightUpdated { get; init; }
    [JsonRequired, JsonPropertyName("error")] public string? Error { get; init; }
    [JsonIgnore] public bool IsValid => RequestId != 0 &&
        Phase is "waiting_case_close" or "waiting_result" or "completed" or "timed_out" or "cancelled" or "error" &&
        (Phase == "completed") == (LeftUpdated && RightUpdated) &&
        (Phase != "waiting_case_close" || !LeftUpdated && !RightUpdated) &&
        (Phase == "error" ? !string.IsNullOrWhiteSpace(Error) : Error is null);
}

public sealed record NearbyFinderState
{
    [JsonPropertyName("revision")] public ulong Revision { get; init; }
    [JsonPropertyName("active")] public bool Active { get; init; }
    [JsonPropertyName("paused")] public bool Paused { get; init; }
    [JsonPropertyName("available_identity")] public bool AvailableIdentity { get; init; }
    [JsonPropertyName("rssi")] public short? Rssi { get; init; }
    [JsonPropertyName("trend")] public string Trend { get; init; } = "unknown";
    [JsonPropertyName("last_heard_age_ms")] public ulong? LastHeardAgeMs { get; init; }
}

public sealed record CaseKeepAwakeState
{
    [JsonPropertyName("revision")] public ulong Revision { get; init; }
    [JsonPropertyName("supported")] public bool Supported { get; init; }
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
    [JsonPropertyName("active")] public bool Active { get; init; }
    [JsonPropertyName("remaining_ms")] public ulong? RemainingMs { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("save_failed")] public bool SaveFailed { get; init; }
    [JsonIgnore] public bool IsValid => (!Active || Supported) &&
        (RemainingMs is null || Enabled && RemainingMs <= 86_400_000);
}

public sealed class DongleAudioState
{
    [JsonPropertyName("requested_codec")] public byte RequestedCodec { get; init; }
    [JsonPropertyName("codec")] public byte Codec { get; init; }
    [JsonPropertyName("variable")] public bool Variable { get; init; }
    [JsonPropertyName("requested_bitrate")] public uint RequestedBitrate { get; init; }
    [JsonPropertyName("bitrate")] public uint Bitrate { get; init; }
    [JsonPropertyName("game_mode_requested")] public bool GameModeRequested { get; init; }
    [JsonPropertyName("game_mode_state")] public string GameModeState { get; init; } = "off";
    [JsonPropertyName("input")] public byte Input { get; init; }
    [JsonPropertyName("pending")] public bool Pending { get; init; }
    [JsonPropertyName("streaming")] public bool Streaming { get; init; }
    [JsonPropertyName("microphone_active")] public bool MicrophoneActive { get; init; }
    [JsonPropertyName("game_mode_supported")] public bool GameModeSupported { get; init; }
    [JsonPropertyName("reported_delay_tenths_ms")] public ushort? ReportedDelayTenthsMs { get; init; }
    [JsonPropertyName("priming_ms")] public ushort PrimingMs { get; init; }
    [JsonIgnore] public bool IsValid => RequestedCodec <= 3 && Codec <= 3 && Input <= 2 && PrimingMs == 100 &&
        GameModeState is "off" or "pending" or "unconfirmed" or "confirmed" or "failed" or "unsupported" or "restoring";
}

public sealed class DonglePerformanceState
{
    [JsonPropertyName("input")] public byte Input { get; init; }
    [JsonPropertyName("codec")] public byte Codec { get; init; }
    [JsonPropertyName("flags")] public byte Flags { get; init; }
    [JsonPropertyName("uptime_ms")] public uint? UptimeMs { get; init; }
    [JsonPropertyName("pcm_used")] public uint? PcmUsed { get; init; }
    [JsonPropertyName("pcm_capacity")] public uint? PcmCapacity { get; init; }
    [JsonPropertyName("pcm_high_water")] public uint? PcmHighWater { get; init; }
    [JsonPropertyName("underflow_frames")] public uint? UnderflowFrames { get; init; }
    [JsonPropertyName("dropped_frames")] public uint? DroppedFrames { get; init; }
    [JsonPropertyName("encoded_units")] public uint? EncodedUnits { get; init; }
    [JsonPropertyName("encode_us")] public uint? EncodeUs { get; init; }
    [JsonPropertyName("encode_max_us")] public uint? EncodeMaxUs { get; init; }
    [JsonPropertyName("send_failures")] public uint? SendFailures { get; init; }
    [JsonPropertyName("recoveries")] public uint? Recoveries { get; init; }
    [JsonPropertyName("heap_capacity")] public uint? HeapCapacity { get; init; }
    [JsonPropertyName("heap_allocated")] public uint? HeapAllocated { get; init; }
    [JsonPropertyName("heap_remaining")] public uint? HeapRemaining { get; init; }
    [JsonPropertyName("heap_arena")] public uint? HeapArena { get; init; }
    [JsonIgnore] public bool IsValid => Input <= 2 && Codec <= 3 && (Flags & ~15) == 0 &&
        !(PcmUsed > PcmCapacity) && !(PcmHighWater > PcmCapacity) && !(HeapAllocated > HeapCapacity) && !(HeapRemaining > HeapCapacity);
}

public sealed class DongleHealthState
{
    [JsonPropertyName("transparency")] public TransparencySettings? Transparency { get; set; }
    [JsonPropertyName("transparency_pending")] public bool TransparencyPending { get; set; }
    [JsonPropertyName("transparency_error")] public string? TransparencyError { get; set; }
    [JsonPropertyName("headphone_accommodations")] public HeadphoneAccommodationsState? HeadphoneAccommodations { get; set; }
    [JsonPropertyName("available")] public bool Available { get; set; }
    [JsonPropertyName("model")] public string Model { get; set; } = "";
    [JsonPropertyName("firmware")] public string Firmware { get; set; } = "";
    [JsonPropertyName("earbuds_in_case")] public bool? EarbudsInCase { get; set; }
    [JsonPropertyName("device_controls")] public Dictionary<byte, uint> DeviceControls { get; set; } = new();
    [JsonPropertyName("device_controls_requested")] public Dictionary<byte, uint> DeviceControlsRequested { get; set; } = new();
    [JsonPropertyName("device_controls_pending")] public Dictionary<byte, uint> DeviceControlsPending { get; set; } = new();
    [JsonPropertyName("device_settings_pending")] public bool DeviceSettingsPending { get; set; }
    [JsonPropertyName("device_settings_error")] public string? DeviceSettingsError { get; set; }
    [JsonPropertyName("eq")] public Equalizer? Eq { get; set; }
    [JsonPropertyName("eq_pending")] public Equalizer? EqPending { get; set; }
    [JsonPropertyName("allow_off_requested")] public bool? AllowOffRequested { get; set; }
    [JsonPropertyName("adaptive_strength_requested")] public uint? AdaptiveStrengthRequested { get; set; }
    [JsonPropertyName("anc_unconfirmed")] public bool AncUnconfirmed { get; set; }
    [JsonPropertyName("audio")] public DongleAudioState? Audio { get; set; }
    [JsonPropertyName("performance")] public DonglePerformanceState? Performance { get; set; }
    [JsonPropertyName("nearby_finder")] public NearbyFinderState NearbyFinder { get; set; } = new();
    [JsonPropertyName("hearing_aid_enabled")] public bool? HearingAidEnabled { get; set; }
    [JsonPropertyName("hearing_aid_revision")] public ulong HearingAidRevision { get; set; }
    [JsonPropertyName("hearing_aid_enrolled")] public bool? HearingAidEnrolled { get; set; }
    [JsonPropertyName("media_assist_enabled")] public bool? MediaAssistEnabled { get; set; }
    [JsonPropertyName("media_assist_revision")] public ulong MediaAssistRevision { get; set; }
    [JsonPropertyName("media_assist_available")] public bool MediaAssistAvailable { get; set; }
    [JsonPropertyName("hearing_aid_settings")] public HearingAidSettings? HearingAidSettings { get; set; }
    [JsonPropertyName("hearing_aid_editable")] public bool HearingAidEditable { get; set; }
    [JsonPropertyName("hearing_aid_pending")] public bool HearingAidPending { get; set; }
    [JsonPropertyName("hearing_aid_error")] public string? HearingAidError { get; set; }
    [JsonPropertyName("hardware_diagnostics")] public HardwareDiagnostics? HardwareDiagnostics { get; set; }
    [JsonPropertyName("hardware_diagnostics_pending")] public bool HardwareDiagnosticsPending { get; set; }
    [JsonPropertyName("hardware_diagnostics_error")] public string? HardwareDiagnosticsError { get; set; }
    [JsonPropertyName("loud_sound_reduction_available")] public bool LoudSoundReductionAvailable { get; set; }
    [JsonPropertyName("loud_sound_reduction")] public bool? LoudSoundReduction { get; set; }
    [JsonPropertyName("loud_sound_reduction_writable")] public bool LoudSoundReductionWritable { get; set; }
    [JsonPropertyName("loud_sound_reduction_pending")] public bool LoudSoundReductionPending { get; set; }
    [JsonPropertyName("loud_sound_reduction_error")] public string? LoudSoundReductionError { get; set; }
    [JsonPropertyName("hearing_metadata")] public HearingMetadata? HearingMetadata { get; set; }
    [JsonPropertyName("hearing_metadata_pending")] public bool HearingMetadataPending { get; set; }
    [JsonPropertyName("hearing_metadata_error")] public string? HearingMetadataError { get; set; }
    [JsonPropertyName("hardware_check")] public HardwareCheckState? HardwareCheck { get; set; }
    [JsonIgnore] public bool IsValid => Model is not null && Firmware is not null && DeviceControls is not null &&
        DeviceControlsRequested is not null && DeviceControlsPending is not null && NearbyFinder is not null &&
        DeviceControls.Count <= 32 && DeviceControlsRequested.Count <= 32 && DeviceControlsPending.Count <= 32 &&
        Eq is not { IsValid: false } && EqPending is not { IsValid: false } &&
        NearbyFinder.Rssi is null or (>= -126 and <= 20) &&
        NearbyFinder.Trend is "unknown" or "stronger" or "steady" or "weaker" &&
        (!NearbyFinder.Active || NearbyFinder.AvailableIdentity) &&
        Audio is not { IsValid: false } && Performance is not { IsValid: false } && Transparency is not { IsValid: false } &&
        HearingAidSettings is not { IsValid: false } && HardwareDiagnostics is not { IsValid: false } &&
        HearingMetadata is not { IsValid: false } && HeadphoneAccommodations is not { IsValid: false } && HardwareCheck is not { IsValid: false };
}

/// The daemon's authoritative state, pushed on connect and on every change.
public sealed class DongleDevice
{
    [JsonPropertyName("serial")] public string Serial { get; init; } = "";
    [JsonPropertyName("usb_audio_available")] public bool UsbAudioAvailable { get; init; }
    [JsonIgnore] public bool IsValid => Serial is { Length: > 0 and <= 64 } && Serial.All(c => c is >= '!' and <= '~');
}

public sealed class DongleState
{
    [JsonIgnore] public bool Attached => Present || Ambiguous || AvailableDevices is { Length: > 0 };
    [JsonPropertyName("serial")] public string? Serial { get; set; }
    [JsonPropertyName("available_devices")] public DongleDevice[] AvailableDevices { get; set; } = [];
    [JsonPropertyName("usb_audio_available")] public bool UsbAudioAvailable { get; set; }
    [JsonPropertyName("paired_device_id")] public string? PairedDeviceId { get; set; }
    [JsonPropertyName("present")] public bool Present { get; set; }
    [JsonPropertyName("ambiguous")] public bool Ambiguous { get; set; }
    [JsonPropertyName("session")] public ulong Session { get; set; }
    [JsonPropertyName("generation")] public uint Generation { get; set; }
    [JsonPropertyName("pair_token")] public ulong PairToken { get; set; }
    [JsonPropertyName("selected")] public bool Selected { get; set; }
    [JsonPropertyName("connected")] public bool Connected { get; set; }
    [JsonPropertyName("controls_ready")] public bool ControlsReady { get; set; }
    [JsonPropertyName("streaming")] public bool Streaming { get; set; }
    [JsonPropertyName("phone_connected")] public bool PhoneConnected { get; set; }
    [JsonPropertyName("microphone_active")] public bool MicrophoneActive { get; set; }
    [JsonPropertyName("phone_pairing")] public bool PhonePairing { get; set; }
    [JsonPropertyName("usb_playback")] public bool UsbPlayback { get; set; }
    [JsonPropertyName("anc")] public byte Anc { get; set; }
    [JsonPropertyName("battery")] public Battery Battery { get; set; } = new();
    [JsonPropertyName("battery_age_ms")] public uint?[] BatteryAgeMs { get; set; } = [null, null, null];
    [JsonPropertyName("battery_age_as_of_ms")] public ulong? BatteryAgeAsOfMs { get; set; }
    [JsonPropertyName("battery_present")] public byte BatteryPresent { get; set; }
    [JsonPropertyName("battery_case_source")] public byte BatteryCaseSource { get; set; }
    [JsonPropertyName("codec")] public byte Codec { get; set; }
    [JsonPropertyName("capabilities")] public ushort Capabilities { get; set; }
    [JsonPropertyName("pending")] public bool Pending { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
    [JsonPropertyName("health")] public DongleHealthState Health { get; set; } = new();
    [JsonIgnore] public bool IsValid => (Serial is null || new DongleDevice { Serial = Serial }.IsValid) &&
        AvailableDevices is not null && AvailableDevices.All(d => d is { IsValid: true }) &&
        AvailableDevices.Select(d => d.Serial).Distinct(StringComparer.Ordinal).Count() == AvailableDevices.Length &&
        (PairedDeviceId is null || PairedDeviceId.Length == 12 && PairedDeviceId.All(Uri.IsHexDigit) && PairedDeviceId.Any(c => c != '0')) &&
        Battery is not null && BatteryAgeMs is { Length: 3 } &&
        (BatteryPresent & ~7) == 0 && (BatteryCaseSource & ~7) == 0 &&
        ((Capabilities & 64) != 0 ?
            ValidBatteryObservation(1, Battery.Left, Battery.LeftCharging, 0) &&
            ValidBatteryObservation(2, Battery.Right, Battery.RightCharging, 1) &&
            ValidBatteryObservation(4, Battery.Case, Battery.CaseCharging, 2) : BatteryCaseSource == 0);

    private bool ValidBatteryObservation(int bit, int? level, bool charging, int component) =>
        (BatteryPresent & bit) != 0 ? level is >= 0 and <= 100 && BatteryAgeMs[component] is not null : !charging;
}

public sealed record SpatialState
{
    [JsonRequired, JsonPropertyName("mode")] public string Mode { get; set; } = "off";
    [JsonRequired, JsonPropertyName("profile")] public string Profile { get; set; } = "default";
    [JsonRequired, JsonPropertyName("channel_mask")] public uint ChannelMask { get; set; }
    [JsonRequired, JsonPropertyName("active")] public bool Active { get; set; }
    [JsonRequired, JsonPropertyName("tracking")] public bool Tracking { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
    [JsonPropertyName("edit_error")] public string? EditError { get; set; }
    [JsonRequired, JsonPropertyName("room")] public string Room { get; set; } = "";
    [JsonPropertyName("calibration")] public string? Calibration { get; set; }
    [JsonPropertyName("calibration_error")] public string? CalibrationError { get; set; }

    [JsonIgnore] public bool IsValid =>
        Mode is "off" or "fixed" or "tracked" && Profile is "default" or "h3" or "h20" &&
        Calibration is null or "ready" or "neutral" or "up" or "return" or "calibrated" or "failed" &&
        TryRoom(ChannelMask == 0 ? 3u : ChannelMask, Room, out _);

    private static bool Int(string text, out int value) =>
        int.TryParse(text, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out value);

    internal static bool TryRoom(uint mask, string? room, out int width, Action<int, int, int, int>? speaker = null)
    {
        width = 100;
        if (mask is not (3 or 0x3f or 0x60f or 0x63f) || room is null || room.Length > 256 ||
            room.Any(c => c is < ' ' or > '~')) return false;
        if (room.Length == 0) return true;
        var words = room.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        if (words.Length < 2 || words[0] != "ROOM" || !Int(words[1], out width) || width is < 50 or > 500)
            return false;
        uint remaining = mask;
        for (int i = 2; i < words.Length; i++)
        {
            var fields = words[i].Split(',');
            int gain = 0;
            if (fields.Length is not (3 or 4) || fields[0].StartsWith('-') ||
                !Int(fields[0], out int bit) || bit is < 0 or > 10 || (remaining & (1u << bit)) == 0 ||
                !Int(fields[1], out int azimuth) || azimuth is < -180 or > 180 ||
                !Int(fields[2], out int elevation) || elevation is < -90 or > 90 ||
                (fields.Length == 4 && !Int(fields[3], out gain)) || gain is < -24 or > 0 ||
                (bit == 3 && (azimuth != 0 || elevation != 0))) return false;
            remaining &= ~(1u << bit);
            speaker?.Invoke(bit, azimuth, elevation, gain);
        }
        return true;
    }

    internal static (int? Yaw, int? Pitch, int? Roll, int Mask, int Active, ulong? Peaks)? ParsePose(string pose)
    {
        if (pose.Length > 120 || pose.Any(c => c is < ' ' or > '~')) return null;
        var fields = pose.Split(' ');
        if (fields.Length is not (6 or 7) || fields[0] != "ROOM_POSE" ||
            !Int(fields[4], out int mask) || mask is not (3 or 0x3f or 0x60f or 0x63f) ||
            fields[5].StartsWith('-') || !Int(fields[5], out int active) || (active & ~mask) != 0) return null;
        static int? Angle(string s, int limit) => Int(s, out int value) && value >= -limit && value <= limit ? value : null;
        var yaw = Angle(fields[1], 180);
        var pitch = Angle(fields[2], 90);
        var roll = Angle(fields[3], 180);
        if ((yaw is null && fields[1] != "none") || (pitch is null && fields[2] != "none") ||
            (roll is null && fields[3] != "none") || pitch.HasValue != roll.HasValue ||
            (pitch.HasValue && !yaw.HasValue)) return null;
        ulong? peaks = null;
        if (fields.Length == 7)
        {
            var levels = fields[6].Split(',');
            if (levels.Length != BitOperations.PopCount((uint)mask)) return null;
            // Store each level as six bits above the -60 dBFS floor in channel mask order.
            ulong packed = 0;
            for (int i = 0; i < levels.Length; i++)
            {
                if (!Int(levels[i], out int db) || db is < -60 or > 0) return null;
                packed |= (ulong)(db + 60) << (6 * i);
            }
            peaks = packed;
        }
        return (yaw, pitch, roll, mask, active, peaks);
    }
}

public sealed class Snapshot
{
    [JsonIgnore] internal ulong SessionEpoch { get; set; }
    [JsonPropertyName("dongle")] public DongleState Dongle { get; set; } = new();
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    // Artwork is scoped to the board and pair. Local preferences follow the paired AirPods.
    [JsonIgnore] public string PreferenceDeviceId => Dongle is { Selected: true, Ambiguous: false, PairedDeviceId: { } peer }
        && DeviceId.StartsWith("dongle:", StringComparison.Ordinal) ? peer : DeviceId;
    [JsonPropertyName("connected")] public bool Connected { get; set; }

    /// The daemon detected a stale AAP session; Connected alone does not imply usable controls.
    [JsonPropertyName("link_stale")] public bool LinkStale { get; set; }
    [JsonPropertyName("dev_name")] public string DevName { get; set; } = "";
    [JsonPropertyName("battery")] public Battery Battery { get; set; } = new();
    [JsonPropertyName("battery_freshness")] public BatteryFreshness? BatteryFreshness { get; set; }
    [JsonPropertyName("battery_health")] public BatteryHealth? BatteryHealth { get; set; }
    [JsonPropertyName("charge_limit_fresh")] public bool ChargeLimitFresh { get; set; }
    [JsonPropertyName("charge_to_full_requested_until")] public uint? ChargeToFullRequestedUntil { get; set; }
    [JsonPropertyName("charge_to_full_failed")] public bool ChargeToFullFailed { get; set; }
    [JsonPropertyName("battery_live")] public bool BatteryLive { get; set; }
    [JsonPropertyName("battery_timestamp_ms")] public ulong? BatteryTimestampMs { get; set; }
    [JsonPropertyName("battery_source")] public string BatterySource { get; set; } = "";
    [JsonPropertyName("ble_scan_while_connected")] public bool BleScanWhileConnected { get; set; }

    /// 0 = unknown, 1 = Off, 2 = Noise Cancellation, 3 = Transparency, 4 = Adaptive.
    [JsonPropertyName("anc")] public byte Anc { get; set; }
    [JsonPropertyName("anc_unconfirmed")] public bool AncUnconfirmed { get; set; }

    [JsonPropertyName("mic_recording")] public bool MicRecording { get; set; }
    [JsonPropertyName("mic_capture_active")] public bool MicCaptureActive { get; set; }
    [JsonPropertyName("mic_uplink_active")] public bool MicUplinkActive { get; set; }
    [JsonPropertyName("mic_state")] public string MicState { get; set; } = "unavailable";
    [JsonPropertyName("mic_error")] public string? MicError { get; set; }
    [JsonPropertyName("mic_available")] public bool MicAvailable { get; set; }
    [JsonPropertyName("auto_mode")] public bool AutoMode { get; set; }
    [JsonPropertyName("mic_mode")] public string MicMode { get; set; } = "automatic";
    [JsonPropertyName("mic_stop_delay_secs")] public uint MicStopDelaySecs { get; set; }
    [JsonPropertyName("mic_manual_active")] public bool MicManualActive { get; set; }
    [JsonPropertyName("playback_mode")] public string PlaybackMode { get; set; } = "windows";
    [JsonPropertyName("playback_preferred_mode")] public string? PlaybackPreferredMode { get; set; }
    [JsonPropertyName("playback_state")] public string PlaybackState { get; set; } = "windows";
    [JsonPropertyName("audio_output_ready")] public bool AudioOutputReady { get; set; }
    [JsonPropertyName("playback_error")] public string? PlaybackError { get; set; }
    [JsonPropertyName("playback_available")] public bool PlaybackAvailable { get; set; }
    [JsonPropertyName("playback_native_driver")] public bool PlaybackNativeDriver { get; set; }
    [JsonPropertyName("playback_aac_bitrate")] public PlaybackBitrate PlaybackAacBitrate { get; set; } = new();
    [JsonPropertyName("playback_aac_eld_bitrate")] public PlaybackBitrate PlaybackAacEldBitrate { get; set; } = new();
    [JsonPropertyName("playback_link")] public PlaybackLinkSettings? PlaybackLink { get; set; }
    [JsonPropertyName("playback_game_mode")] public bool? PlaybackGameMode { get; set; }
    [JsonPropertyName("playback_game_target_ms")] public ushort? PlaybackGameTargetMs { get; set; }
    [JsonPropertyName("playback_game_adaptive")] public bool? PlaybackGameAdaptive { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("spatial")] public SpatialState? Spatial { get; set; }
    [JsonPropertyName("playback_bitrate_kbps")] public uint? PlaybackBitrateKbps { get; set; }
    [JsonPropertyName("playback_delay_reporting")] public bool PlaybackDelayReporting { get; set; }
    [JsonPropertyName("playback_delay_tenths_ms")] public ushort? PlaybackDelayTenthsMs { get; set; }
    [JsonPropertyName("playback_buffer_target_ms")] public ushort? PlaybackBufferTargetMs { get; set; }
    [JsonPropertyName("playback_buffer_error")] public string? PlaybackBufferError { get; set; }
    [JsonPropertyName("conversational_awareness")] public bool ConversationalAwareness { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("audio_owned")] public bool? AudioOwned { get; set; }
    [JsonPropertyName("conversation_ducking")] public bool ConversationDucking { get; set; }
    [JsonPropertyName("conversational_awareness_pending")] public bool? ConversationalAwarenessPending { get; set; }
    [JsonPropertyName("conversation_volume")] public byte ConversationVolume { get; set; } = 25;
    [JsonPropertyName("adaptive_volume")] public bool AdaptiveVolume { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("hearing_aid_boost_requested")] public bool? HearingAidBoostRequested { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("hearing_aid_requested")] public bool? HearingAidRequested { get; set; }
    [JsonPropertyName("hearing_aid_enabled")] public bool? HearingAidEnabled { get; set; }
    [JsonPropertyName("hearing_aid_revision")] public ulong HearingAidRevision { get; set; }
    [JsonPropertyName("hearing_aid_enrolled")] public bool? HearingAidEnrolled { get; set; }
    [JsonPropertyName("media_assist_enabled")] public bool? MediaAssistEnabled { get; set; }
    [JsonPropertyName("media_assist_revision")] public ulong MediaAssistRevision { get; set; }
    [JsonPropertyName("media_assist_available")] public bool MediaAssistAvailable { get; set; }
    [JsonPropertyName("hearing_aid_settings")] public HearingAidSettings? HearingAidSettings { get; set; }
    [JsonPropertyName("hearing_aid_editable")] public bool HearingAidEditable { get; set; }
    [JsonPropertyName("hearing_aid_pending")] public bool HearingAidPending { get; set; }
    [JsonPropertyName("hearing_aid_error")] public string? HearingAidError { get; set; }
    [JsonPropertyName("hardware_diagnostics")] public HardwareDiagnostics? HardwareDiagnostics { get; set; }
    [JsonPropertyName("hardware_diagnostics_pending")] public bool HardwareDiagnosticsPending { get; set; }
    [JsonPropertyName("hardware_diagnostics_error")] public string? HardwareDiagnosticsError { get; set; }
    [JsonPropertyName("hearing_metadata")] public HearingMetadata? HearingMetadata { get; set; }
    [JsonPropertyName("hearing_metadata_pending")] public bool HearingMetadataPending { get; set; }
    [JsonPropertyName("hearing_metadata_error")] public string? HearingMetadataError { get; set; }
    [JsonPropertyName("hardware_check")] public HardwareCheckState? HardwareCheck { get; set; }
    [JsonPropertyName("earbuds_in_case")] public bool? EarbudsInCase { get; set; }
    [JsonPropertyName("loud_sound_reduction")] public bool? LoudSoundReduction { get; set; }
    [JsonPropertyName("loud_sound_reduction_writable")] public bool LoudSoundReductionWritable { get; set; }
    [JsonPropertyName("loud_sound_reduction_pending")] public bool LoudSoundReductionPending { get; set; }
    [JsonPropertyName("loud_sound_reduction_error")] public string? LoudSoundReductionError { get; set; }
    [JsonPropertyName("transparency")] public TransparencySettings? Transparency { get; set; }
    [JsonPropertyName("headphone_accommodations")] public HeadphoneAccommodationsState? HeadphoneAccommodations { get; set; }
    [JsonPropertyName("transparency_pending")] public bool TransparencyPending { get; set; }
    [JsonPropertyName("transparency_error")] public string? TransparencyError { get; set; }
    [JsonPropertyName("allow_off")] public bool AllowOff { get; set; }
    /// Last successfully sent choice on Pro 3, which may not acknowledge this setting.
    [JsonPropertyName("allow_off_requested")] public bool? AllowOffRequested { get; set; }
    [JsonPropertyName("device_controls")] public Dictionary<byte, uint> DeviceControls { get; set; } = new();
    [JsonPropertyName("device_controls_requested")] public Dictionary<byte, uint> DeviceControlsRequested { get; set; } = new();
    [JsonPropertyName("device_controls_pending")] public Dictionary<byte, uint> DeviceControlsPending { get; set; } = new();
    [JsonPropertyName("aacp_capabilities")] public Dictionary<byte, uint> AacpCapabilities { get; set; } = new();
    /// Successfully sent strength, awaiting an actual device report.
    [JsonPropertyName("adaptive_strength_requested")] public uint? AdaptiveStrengthRequested { get; set; }
    [JsonPropertyName("device_settings_error")] public string? DeviceSettingsError { get; set; }
    [JsonPropertyName("eq")] public Equalizer? Eq { get; set; }
    [JsonPropertyName("eq_pending")] public Equalizer? EqPending { get; set; }
    [JsonPropertyName("auto_pause")] public bool AutoPause { get; set; } = true;
    [JsonPropertyName("volume")] public byte Volume { get; set; }
    [JsonPropertyName("muted")] public bool Muted { get; set; }
    [JsonPropertyName("heart_rate")] public ushort? HeartRate { get; set; }
    [JsonPropertyName("heart_rate_enabled")] public bool HeartRateEnabled { get; set; }
    [JsonPropertyName("heart_rate_timestamp_ms")] public ulong? HeartRateTimestampMs { get; set; }
    [JsonPropertyName("head_tracking_enabled")] public bool HeadTrackingEnabled { get; set; }
    [JsonPropertyName("head_tracking_state")] public string HeadTrackingState { get; set; } = "idle";
    [JsonPropertyName("head_tracking_error")] public string? HeadTrackingError { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("nearby_finder")] public NearbyFinderState? NearbyFinder { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("case_finder")] public NearbyFinderState? CaseFinder { get; set; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("case_keep_awake")] public CaseKeepAwakeState? CaseKeepAwake { get; set; }

    // AAP 0x1D metadata includes the serial number; keep it behind the Settings reveal toggle.
    [JsonPropertyName("model")] public string Model { get; set; } = "";
    [JsonPropertyName("firmware")] public string Firmware { get; set; } = "";
    [JsonPropertyName("serial")] public string Serial { get; set; } = "";

    /// Hosts reported by AAP 0x2E, including connections Windows cannot observe.
    [JsonPropertyName("multipoint")] public List<ConnectedDevice> Multipoint { get; set; } = new();
}

public sealed record Equalizer
{
    [JsonRequired, JsonPropertyName("mode")] public byte Mode { get; init; }
    [JsonRequired, JsonPropertyName("low")] public byte Low { get; init; }
    [JsonRequired, JsonPropertyName("mid")] public byte Mid { get; init; }
    [JsonRequired, JsonPropertyName("high")] public byte High { get; init; }

    [JsonIgnore] public bool IsValid => Mode is 1 or 2 && Low <= 100 && Mid <= 100 && High <= 100;
}

/// One host connected to the AirPods, as reported by the buds themselves.
public sealed class ConnectedDevice
{
    [JsonPropertyName("address")] public string Address { get; set; } = "";
    [JsonPropertyName("is_this_pc")] public bool IsThisPc { get; set; }
    [JsonPropertyName("name")] public string Name { get; set; } = "";

    /// "pc", "laptop", "phone", "watch", "tablet", "audio" or "unknown".
    [JsonPropertyName("kind")] public string Kind { get; set; } = "unknown";

    /// Segoe Fluent Icons glyph for this kind.
    public string Glyph => Kind switch
    {
        "pc" => "\uE977",      // Devices2 (desktop)
        "laptop" => "\uE7F8",  // Laptop
        "phone" => "\uE8EA",   // CellPhone
        "tablet" => "\uE70A",  // Tablet
        "watch" => "\uE916",   // Stopwatch glyph used for watches
        "audio" => "\uE7F6",   // Headphone
        _ => "\uE783",         // Error/unknown
    };

    public string Detail => IsThisPc ? Address : Address;
}

/// AAP control-command feature ids (the `id` byte of a 0x09 control command).
public static class Feature
{
    public const byte AdaptiveVolume = 0x26;         // 38
    public const byte ConversationalAwareness = 0x28; // 40
    public const byte AllowOff = 0x34;                // 52
}

/// Raw AACP control identifiers.
public static class ControlId
{
    public const byte SmartRoutingMode = 0x20;
    public const byte AdaptiveNoiseStrength = 0x2E; // 46
    public const byte GainSwipe = 0x2F;
    public const byte En352Protection = 0x37;
}

// ---------------------------------------------------------------------------
// Commands (app → daemon). Each carries its snake_case `cmd` tag literally.
// ---------------------------------------------------------------------------

public sealed class HelloCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "hello";
    [JsonPropertyName("kind")] public string Kind => "app"; // "tray" | "app"
}

public sealed class GetStateCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_state";
}

public sealed class SelectDongleCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "select_dongle";
    [JsonPropertyName("serial")] public string Serial { get; init; } = "";
}

public sealed class DongleControlCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "dongle_control";
    [JsonPropertyName("session")] public ulong Session { get; init; }
    [JsonPropertyName("generation")] public uint Generation { get; init; }
    [JsonPropertyName("opcode")] public byte Opcode { get; init; }
    [JsonPropertyName("argument")] public byte Argument { get; init; }
}

public sealed class DongleHealthCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "dongle_health";
    [JsonPropertyName("session")] public ulong Session { get; init; }
    [JsonPropertyName("generation")] public uint Generation { get; init; }
    [JsonPropertyName("command")] public required object Command { get; init; }
}

public sealed class PingCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "ping";
}

public sealed class SetBleScanWhileConnectedCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_ble_scan_while_connected";
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
}

public sealed class SetAncCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_anc";
    [JsonPropertyName("mode")] public byte Mode { get; init; } // 1..=4
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
}

public sealed class SetMicModeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_mic_mode";
    [JsonPropertyName("auto")] public bool Auto { get; init; }
    [JsonPropertyName("manual")] public bool Manual { get; init; }
}

public sealed class SetMicPolicyCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_mic_policy";
    [JsonPropertyName("mode")] public string Mode { get; init; } = "automatic";
    [JsonPropertyName("stop_delay_secs")] public uint StopDelaySecs { get; init; }
}

public sealed class SetMicManualActiveCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_mic_manual_active";
    [JsonPropertyName("active")] public bool Active { get; init; }
}

public sealed class ToggleMicManualCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "toggle_mic_manual";
}

public sealed class SetPlaybackModeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_playback_mode";
    [JsonPropertyName("mode")] public string Mode { get; init; } = "windows";
}

public sealed class RetryPlaybackCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "retry_playback";
}

public sealed class SetPlaybackBitrateCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_playback_bitrate";
    [JsonPropertyName("mode")] public string Mode { get; init; } = "aac";
    [JsonPropertyName("best_effort")] public bool BestEffort { get; init; } = true;
    [JsonPropertyName("kbps")] public uint Kbps { get; init; } = 256;
    [JsonPropertyName("variable")] public bool Variable { get; init; }
}

public sealed class SetSpatialCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_spatial";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("mode")] public string Mode { get; init; } = "off";
    [JsonPropertyName("profile")] public string Profile { get; init; } = "default";
}

public sealed class SetSpatialRoomCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_spatial_room";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("channel_mask")] public uint ChannelMask { get; init; }
    [JsonPropertyName("room")] public string Room { get; init; } = "";
}

public sealed class RecenterSpatialCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "recenter_spatial";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
}

public sealed class CalibrateSpatialCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "calibrate_spatial";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("stage")] public string Stage { get; init; } = "";
}

public sealed class SetPlaybackGameModeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_playback_game_mode";
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
    [JsonPropertyName("target_ms"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public ushort? TargetMs { get; init; }
    [JsonPropertyName("adaptive"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public bool? Adaptive { get; init; }

    public static IReadOnlyList<ushort> TargetsMs { get; } = [15, 30, 60];

    public static SetPlaybackGameModeCmd? ForTarget(Snapshot state, ushort targetMs) =>
        state.PlaybackNativeDriver && state.PlaybackGameMode is bool enabled &&
        state.PlaybackGameTargetMs is ushort saved && saved != targetMs && TargetsMs.Contains(targetMs)
            ? new() { Enabled = enabled, TargetMs = targetMs,
                Adaptive = targetMs == 60 && state.PlaybackGameAdaptive.HasValue ? false : null } : null;

    public static bool CanAdapt(Snapshot state) => state.PlaybackNativeDriver && state.PlaybackMode == "aac_eld" &&
        state.PlaybackGameMode.HasValue && state.PlaybackGameTargetMs is 15 or 30 && state.PlaybackGameAdaptive.HasValue;

    public static SetPlaybackGameModeCmd? ForAdaptive(Snapshot state, bool adaptive) =>
        CanAdapt(state) && state.PlaybackGameAdaptive != adaptive
            ? new() { Enabled = state.PlaybackGameMode == true, Adaptive = adaptive } : null;

    public bool Matches(Snapshot state) => state.PlaybackGameMode == Enabled &&
        (TargetMs is null || state.PlaybackGameTargetMs == TargetMs) &&
        (Adaptive is null || state.PlaybackGameAdaptive == Adaptive);
}

public sealed class SetDongleEqCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_dongle_eq";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("pair_token")] public required ulong PairToken { get; init; }
    [JsonPropertyName("expected")] public required Equalizer Expected { get; init; }
    [JsonPropertyName("requested")] public required Equalizer Requested { get; init; }
}

public sealed class SetDongleAudioProfileCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_dongle_audio_profile";
    [JsonPropertyName("codec")] public byte Codec { get; init; }
    [JsonPropertyName("variable")] public bool Variable { get; init; }
    [JsonPropertyName("bitrate")] public uint Bitrate { get; init; }
}

public sealed class GetDonglePerformanceCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_dongle_performance";
}

public sealed class SetPlaybackLinkCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_playback_link";
    [JsonPropertyName("settings")] public PlaybackLinkSettings Settings { get; init; } = new();
}

public sealed class SetPlaybackBufferCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_playback_buffer";
    [JsonPropertyName("target_ms")] public ushort? TargetMs { get; init; }
    [JsonPropertyName("restore_ms")] public ushort? RestoreMs { get; init; }
}

public sealed class SetFeatureCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_feature";
    [JsonPropertyName("feature")] public byte Feature { get; init; }
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class SetControlCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_control";
    [JsonPropertyName("id")] public byte Id { get; init; }
    [JsonPropertyName("value")] public byte Value { get; init; }
}

public sealed class SetDeviceControlCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_device_control";
    [JsonPropertyName("id")] public byte Id { get; init; }
    [JsonPropertyName("value")] public uint Value { get; init; }
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
}

public sealed class ChargeToFullCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "charge_to_full";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("session")] public required ulong Session { get; init; }
}

public sealed class SetEqCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_eq";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("mode")] public byte Mode { get; init; }
    [JsonPropertyName("low")] public byte Low { get; init; }
    [JsonPropertyName("mid")] public byte Mid { get; init; }
    [JsonPropertyName("high")] public byte High { get; init; }
}

public sealed class SetAutoPauseCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_auto_pause";
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class RefreshDeviceSettingsCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "refresh_device_settings";
}

public sealed class CompanionLinkCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_link";
    [JsonPropertyName("peer_address")] public required string PeerAddress { get; init; }
    [JsonPropertyName("secret_hex")] public required string SecretHex { get; init; }
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionStatusCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_status";
}

public sealed class CompanionBeginPairingCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_begin_pairing";
    [JsonPropertyName("peer_address")] public required string PeerAddress { get; init; }
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("code")] public required string Code { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionCancelPairingCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_cancel_pairing";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionSwitchCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_switch";
    [JsonPropertyName("target")] public required string Target { get; init; }
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionForgetCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_forget";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionSetPreferenceCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_set_preference";
    [JsonPropertyName("key")] public required string Key { get; init; }
    [JsonPropertyName("value")] public required JsonElement Value { get; init; }
    [JsonPropertyName("device_id")] public string? DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class CompanionCallConsentCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "companion_call_consent";
    [JsonPropertyName("enabled")] public bool Enabled { get; init; }
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed record ConversationPolicy
{
    [JsonPropertyName("mode")] public string Mode { get; init; } = "abs_cap";
    [JsonPropertyName("first")] public string First { get; init; } = "25";
    [JsonPropertyName("second")] public string Second { get; init; } = "15";
    [JsonPropertyName("pause_media")] public bool PauseMedia { get; init; }
    [JsonIgnore] public bool IsValid => Mode is "abs_cap" or "relative" &&
        Percent(First, out var first) && Percent(Second, out var second) && second <= first;

    internal static bool Percent(string? text, out decimal value)
    {
        value = 0;
        return text is { Length: > 0 and <= 13 } &&
            System.Text.RegularExpressions.Regex.IsMatch(text, @"\A(?:0|[1-9][0-9]?|100)(?:\.[0-9]{0,8}[1-9])?\z") &&
            decimal.TryParse(text, System.Globalization.NumberStyles.AllowDecimalPoint,
                System.Globalization.CultureInfo.InvariantCulture, out value) && value <= 100;
    }
}

internal enum StemAction { Previous, Hearing, Conversation }

internal sealed record StemAssignment(string Value, StemAction Left, StemAction Right)
{
    public static readonly StemAssignment Native = new("native", StemAction.Previous, StemAction.Previous);
    public static readonly StemAssignment Default = new("hearing_aid_left", StemAction.Hearing, StemAction.Conversation);
    private static readonly StemAssignment[] Choices =
    [
        Native, Default,
        new("hearing_aid_right", StemAction.Conversation, StemAction.Hearing),
        new("previous_hearing", StemAction.Previous, StemAction.Hearing),
        new("previous_conversation", StemAction.Previous, StemAction.Conversation),
        new("hearing_previous", StemAction.Hearing, StemAction.Previous),
        new("hearing_hearing", StemAction.Hearing, StemAction.Hearing),
        new("conversation_previous", StemAction.Conversation, StemAction.Previous),
        new("conversation_conversation", StemAction.Conversation, StemAction.Conversation),
    ];

    public static StemAssignment? Parse(string? value) => Choices.FirstOrDefault(c => c.Value == value);
    public bool Uses(StemAction action) => Left == action || Right == action;
    public StemAssignment WithSide(bool left, StemAction action) =>
        Choices.Single(c => c.Left == (left ? action : Left) && c.Right == (left ? Right : action));
}

public sealed class CompanionPreference
{
    [JsonPropertyName("key")] public string Key { get; init; } = "";
    [JsonPropertyName("rev")] public string Rev { get; init; } = "";
    [JsonPropertyName("origin")] public string Origin { get; init; } = "";
    [JsonPropertyName("value")] public JsonElement Value { get; init; }
    [JsonIgnore] public bool IsValid => Rev is { Length: 16 } && Rev.Any(c => c != '0') &&
        Rev.All(c => c is >= '0' and <= '9' or >= 'a' and <= 'f') &&
        (Origin == "pc" || (Origin == "android" && Key != "stem_shortcuts")) && ValidValue(Key, Value);

    public static bool ValidValue(string key, JsonElement value)
    {
        if (key is "host_auto_pause" or "connection_popup_enabled" or "cache_disconnected_battery" or
            "call_takeover_enabled" or "call_return_enabled") return value.ValueKind is JsonValueKind.True or JsonValueKind.False;
        if (key == "conversation_policy") return ExactObject(value, "mode", "first", "second", "pause_media") &&
            value.Deserialize<ConversationPolicy>(Wire.Json) is { IsValid: true };
        if (key == "desired_hold_actions")
        {
            if (!ExactObject(value, "left", "right") || !String(value.GetProperty("left"), out var left) ||
                !String(value.GetProperty("right"), out var right)) return false;
            return left == "unset" && right == "unset" || left is "listening" or "assistant" && right is "listening" or "assistant";
        }
        if (!String(value, out var text)) return false;
        return key switch
        {
            "theme" => text is "system" or "light" or "dark",
            "stem_shortcuts" => StemAssignment.Parse(text) is not null,
            "desired_microphone_side" => text is "unset" or "auto" or "right" or "left",
            "desired_ear_detection" or "desired_case_sounds" or "desired_allow_off" => text is "unset" or "on" or "off",
            "desired_swipe_duration" => text is "unset" or "0" or "1" or "2",
            "desired_case_volume" => text == "unset" || System.Text.RegularExpressions.Regex.IsMatch(text!, @"\A(?:0|[1-9][0-9]?|100)\z"),
            "desired_noise_modes_cycle" => text == "unset" || text is { Length: 2 } && text[0] == '0' &&
                "35679abcdef".Contains(text[1]),
            _ => false,
        };
    }

    private static bool String(JsonElement value, out string? text)
    {
        text = value.ValueKind == JsonValueKind.String ? value.GetString() : null;
        return text is not null;
    }

    private static bool ExactObject(JsonElement value, params string[] keys) => value.ValueKind == JsonValueKind.Object &&
        value.EnumerateObject().Count() == keys.Length && keys.All(key => value.TryGetProperty(key, out _));
}

public sealed class CompanionPreferences
{
    [JsonPropertyName("device_id")] public string? DeviceId { get; init; }
    [JsonPropertyName("records")] public CompanionPreference[] Records { get; init; } = [];
    [JsonPropertyName("local_call_consent")] public bool LocalCallConsent { get; init; }
    [JsonPropertyName("peer_prefs")] public bool PeerPrefs { get; init; }
    [JsonPropertyName("peer_calls")] public bool PeerCalls { get; init; }
    [JsonPropertyName("error")] public string? Error { get; init; }
    [JsonIgnore] public bool IsValid => Records is { Length: <= 16 } && Records.All(record => record is { IsValid: true }) &&
        Records.Select(record => record.Key).Distinct(StringComparer.Ordinal).Count() == Records.Length && Error is null or { Length: <= 512 };
    public bool Matches(string deviceId) => DeviceId is { Length: > 0 } &&
        string.Equals(DeviceId.Replace(":", ""), deviceId.Replace(":", ""), StringComparison.OrdinalIgnoreCase);
    public JsonElement? Find(string key) => Records.FirstOrDefault(record => record.Key == key)?.Value;
    public bool? Boolean(string key) => Find(key) is { ValueKind: JsonValueKind.True or JsonValueKind.False } value ? value.GetBoolean() : null;
    [JsonIgnore] public bool LocalCallTakeoverEnabled => LocalCallConsent && Boolean("call_takeover_enabled") == true;
    [JsonIgnore] public ConversationPolicy? Conversation => Find("conversation_policy") is { } value ? value.Deserialize<ConversationPolicy>(Wire.Json) : null;
}

public sealed class CompanionStatus
{
    [JsonPropertyName("linked")] public bool Linked { get; init; }
    [JsonPropertyName("connected")] public bool Connected { get; init; }
    [JsonPropertyName("device_id")] public string? DeviceId { get; init; }
    [JsonPropertyName("peer_address")] public string? PeerAddress { get; init; }
    [JsonPropertyName("held_away")] public bool HeldAway { get; init; }
    [JsonPropertyName("phase")] public string Phase { get; init; } = "idle";
    [JsonPropertyName("error")] public string? Error { get; init; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull), JsonPropertyName("pairing")] public CompanionPairingStatus? Pairing { get; init; }
}

[JsonUnmappedMemberHandling(JsonUnmappedMemberHandling.Disallow)]
public sealed class CompanionPairingStatus
{
    [JsonRequired, JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonRequired, JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonRequired, JsonPropertyName("peer_address")] public string PeerAddress { get; init; } = "";
    [JsonRequired, JsonPropertyName("phase")] public string Phase { get; init; } = "";
    [JsonRequired, JsonPropertyName("remaining_ms")] public uint RemainingMs { get; init; }
    [JsonIgnore] public bool IsValid => RequestId != 0 && DeviceId is { Length: 12 } && DeviceId.All(Uri.IsHexDigit) &&
        DeviceId.Any(c => c != '0') && !DeviceId.All(c => c is 'f' or 'F') &&
        !DeviceId.Equals("020000000000", StringComparison.OrdinalIgnoreCase) && PeerAddress is { Length: 17 } &&
        PeerAddress.Where((_, i) => i % 3 == 2).All(c => c == ':') &&
        PeerAddress.Replace(":", "").All(Uri.IsHexDigit) && PeerAddress.Any(c => c is not ('0' or ':')) &&
        !PeerAddress.All(c => c is 'f' or 'F' or ':') && PeerAddress != "02:00:00:00:00:00" &&
        !DeviceId.Equals(PeerAddress.Replace(":", ""), StringComparison.OrdinalIgnoreCase) && RemainingMs <= 120_000 &&
        Phase is "waiting" or "authenticating" or "completed" or "failed" or "expired" or "cancelled";
}

public sealed class SetConversationVolumeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_conversation_volume";
    [JsonPropertyName("percent")] public byte Percent { get; init; }
}

public sealed class StepVolumeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "step_volume";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("delta")] public int Delta { get; init; }
}

public sealed class SetVolumeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_volume";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("percent")] public byte Percent { get; init; }
}

public sealed class ToggleMuteCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "toggle_mute";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
}

public sealed class SetHeartRateCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_heart_rate";
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class SetHeadTrackingCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_head_tracking";
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class StartNearbyFinderCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "start_nearby_finder";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
}

public sealed class StopNearbyFinderCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "stop_nearby_finder";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
}

public sealed class SetCaseKeepAwakeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_case_keep_awake";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("enabled")] public required bool Enabled { get; init; }
    [JsonPropertyName("request_id")] public required ulong RequestId { get; init; }
}

public sealed class DongleLoudSoundReductionCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "dongle_loud_sound_reduction";
    [JsonPropertyName("pair_token")] public required ulong PairToken { get; init; }
    [JsonPropertyName("on")] public bool? On { get; init; }
}

public sealed class GetLoudSoundReductionCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_loud_sound_reduction";
}

public sealed class GetTransparencyCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_transparency";
}

public sealed class SetTransparencyCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_transparency";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("expected")] public TransparencySettings? Expected { get; init; }
    [JsonPropertyName("settings")] public required TransparencySettings Settings { get; init; }
}

public sealed class SetLoudSoundReductionCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_loud_sound_reduction";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class ReadBatteryHealthCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "read_battery_health";
    [JsonPropertyName("device_id")] public required string DeviceId { get; init; }
    [JsonPropertyName("session")] public required ulong Session { get; init; }
}

public sealed class GetHardwareDiagnosticsCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_hardware_diagnostics";
}

public sealed class GetHearingMetadataCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_hearing_metadata";
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
}

public sealed class StartHardwareCheckCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "start_hardware_check";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("buds_in_case_confirmed")] public bool BudsInCaseConfirmed { get; init; }
}

public sealed class CancelHardwareCheckCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "cancel_hardware_check";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
}

public sealed class ProbeHearingTestModeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "probe_hearing_test_mode";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("device_id")] public string DeviceId { get; init; } = "";
    [JsonPropertyName("enable_check")] public bool EnableCheck { get; init; }
}

public sealed record HearingTestModeProbeResult
{
    [JsonPropertyName("initial_state")] public byte? InitialState { get; init; }
    [JsonPropertyName("enabled_state")] public byte? EnabledState { get; init; }
    [JsonPropertyName("final_state")] public byte? FinalState { get; init; }
    [JsonRequired, JsonPropertyName("enable_sent")] public bool EnableSent { get; init; }
    [JsonRequired, JsonPropertyName("disable_sent")] public bool DisableSent { get; init; }
    [JsonRequired, JsonPropertyName("restoration_verified")] public bool RestorationVerified { get; init; }
    [JsonPropertyName("error")] public string? Error { get; init; }
    [JsonIgnore] public bool IsValid => (InitialState is null or <= 5) && (EnabledState is null or <= 5)
        && (FinalState is null or <= 5) && (!DisableSent || EnableSent || !string.IsNullOrEmpty(Error))
        && (!RestorationVerified || InitialState is not null && FinalState == InitialState);
}

public sealed class GetHearingAidCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "get_hearing_aid";
}

public sealed class SetHearingAidCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_hearing_aid";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("on")] public bool On { get; init; }
    [JsonPropertyName("expected")] public HearingAidSettings? Expected { get; init; }
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    [JsonPropertyName("expected_boost_request")] public bool? ExpectedBoostRequest { get; init; }
    [JsonPropertyName("settings")] public HearingAidSettings? Settings { get; init; }
}

public sealed class SetHearingAidModeCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_hearing_aid_mode";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class SetMediaAssistCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_media_assist";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
    [JsonPropertyName("on")] public bool On { get; init; }
}

public sealed class ConnectCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "connect";
    [JsonPropertyName("device_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? DeviceId { get; init; }
}

public sealed class PairingCompletedCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "pairing_completed";
    [JsonPropertyName("address")] public string Address { get; init; } = "";
}

public sealed class DisconnectCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "disconnect";
}

/// Restart audio services while preserving the AAP control session.
public sealed class RebuildAudioCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "rebuild_audio";
}

public sealed class RepairConnectionCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "repair_connection";
}

public sealed class SetNameCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "set_name";
    [JsonPropertyName("name")] public string Name { get; init; } = "";
    [JsonPropertyName("request_id")] public ulong RequestId { get; init; }
}

public sealed class ShutdownCmd
{
    [JsonPropertyName("cmd")] public string Cmd => "shutdown";
}

// ---------------------------------------------------------------------------
// Event parsing (daemon → app). Dispatched on the `event` tag.
// ---------------------------------------------------------------------------

public sealed class MotionReport
{
    [JsonPropertyName("timestamp_ns")] public ulong? TimestampNs { get; set; }
    [JsonPropertyName("attitude_q15")] public short[]? AttitudeQ15 { get; set; }
    [JsonPropertyName("gyro_raw")] public short[]? GyroRaw { get; set; }
    [JsonPropertyName("user_acceleration_raw")] public short[]? UserAccelerationRaw { get; set; }
    [JsonPropertyName("gravity_raw")] public short[]? GravityRaw { get; set; }
    [JsonPropertyName("counter")] public uint? Counter { get; set; }
    [JsonIgnore] public bool IsValid => TimestampNs is null or <= long.MaxValue &&
        AttitudeQ15 is { Length: 3 } && GyroRaw is { Length: 3 } &&
        UserAccelerationRaw is { Length: 3 } && GravityRaw is { Length: 3 };
}

public abstract record DaemonEvent
{
    public sealed record Companion(CompanionStatus Status) : DaemonEvent;
    public sealed record Preferences(CompanionPreferences Value) : DaemonEvent;
    /// Full state, pushed on connect and whenever it changes.
    public sealed record State(Snapshot Snapshot) : DaemonEvent;

    /// A transient notification rendered in the island.
    public sealed record Overlay(string Title, string Body) : DaemonEvent;

    /// BLE proximity notification; the UI checks connection state before offering Connect.
    public sealed record ConnectPrompt(string Name) : DaemonEvent;
    public sealed record PairingNearby(ushort Model, bool LidOpen) : DaemonEvent;
    public sealed record PairedLid(string DeviceId, bool LidOpen, ulong Sequence) : DaemonEvent;
    public sealed record CommandResult(string Command, ulong RequestId, bool Ok, string Message) : DaemonEvent;
    public sealed record HearingTestModeProbe(ulong RequestId, string DeviceId, bool EnableCheck, HearingTestModeProbeResult Result) : DaemonEvent;
    public sealed record SpatialPose(string Pose) : DaemonEvent;
    public sealed record HeadTracking(ulong TimestampMs, short Horizontal, short Vertical, MotionReport? Motion = null) : DaemonEvent
    {
        public void Deconstruct(out ulong timestampMs, out short horizontal, out short vertical) =>
            (timestampMs, horizontal, vertical) = (TimestampMs, Horizontal, Vertical);
    }
}

public static class Wire
{
    public static readonly JsonSerializerOptions Json = new()
    {
        DefaultIgnoreCondition = JsonIgnoreCondition.Never,
    };

    /// Serialize a command as one NDJSON line (trailing '\n').
    public static string ToLine(object command)
        => JsonSerializer.Serialize(command, command.GetType(), Json) + "\n";

    /// Parse one NDJSON line into a DaemonEvent, or null if unrecognized.
    public static DaemonEvent? ParseEvent(string line)
    {
        line = line.Trim();
        if (line.Length == 0) return null;

        try
        {
            using var doc = JsonDocument.Parse(line);
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object ||
                !root.TryGetProperty("event", out var tagProp) ||
                tagProp.ValueKind != JsonValueKind.String) return null;
            var tag = tagProp.GetString();

            switch (tag)
            {
                case "companion_preferences":
                    if (!root.TryGetProperty("preferences", out var preferences) || preferences.ValueKind != JsonValueKind.Object ||
                        preferences.Deserialize<CompanionPreferences>(Json) is not { IsValid: true } preferenceState) return null;
                    return new DaemonEvent.Preferences(preferenceState);
                case "companion_status":
                    if (!root.TryGetProperty("status", out var companion) || companion.ValueKind != JsonValueKind.Object ||
                        companion.Deserialize<CompanionStatus>(Json) is not { } companionStatus ||
                        companionStatus.Pairing is { IsValid: false }) return null;
                    return new DaemonEvent.Companion(companionStatus);
                case "state":
                    // Serde flattens Snapshot beside the event tag; deserialize the whole object.
                    var snap = root.Deserialize<Snapshot>(Json) ?? new Snapshot();
                    if (snap.Dongle is not { IsValid: true } || snap.Dongle.Health is not { IsValid: true } ||
                        snap.Battery is null || snap.BatterySource is null || snap.BatteryFreshness is { IsValid: false } ||
                        snap.BatteryHealth is { IsValid: false } ||
                        snap.DeviceControls is null || snap.DeviceControlsRequested is null || snap.DeviceControlsPending is null || snap.AacpCapabilities is null ||
                        snap.MicMode is not ("automatic" or "keep_active" or "manual") || snap.MicStopDelaySecs > 3600 ||
                        snap.PlaybackMode is not ("windows" or "aac" or "aac_eld") ||
                        snap.PlaybackPreferredMode is not (null or "windows" or "aac" or "aac_eld") ||
                        snap.PlaybackState is not ("windows" or "unavailable" or "disconnected" or "starting" or "ready" or "stopping" or "error") ||
                        snap.PlaybackAacBitrate is null || !snap.PlaybackAacBitrate.IsValidFor("aac") ||
                        snap.PlaybackAacEldBitrate is null || !snap.PlaybackAacEldBitrate.IsValidFor("aac_eld") ||
                        snap.PlaybackLink is { IsValid: false } ||
                        snap.Spatial is { IsValid: false } ||
                        (snap.PlaybackGameTargetMs is ushort gameTarget && !SetPlaybackGameModeCmd.TargetsMs.Contains(gameTarget)) ||
                        snap.PlaybackBitrateKbps is < 96 or > 512 ||
                        snap.HeadTrackingState is not ("idle" or "starting" or "streaming" or "error" or "waiting_for_ear") ||
                        snap.CaseKeepAwake is { IsValid: false } ||
                        snap.AdaptiveStrengthRequested is > 100 || snap.ConversationVolume > 100 ||
                        snap.Transparency is { IsValid: false } || snap.HeadphoneAccommodations is { IsValid: false } || snap.HearingAidSettings is { IsValid: false } ||
                        snap.HardwareDiagnostics is { IsValid: false } || snap.HearingMetadata is { IsValid: false } ||
                        snap.HardwareCheck is { IsValid: false } ||
                        snap.Eq is { IsValid: false } || snap.EqPending is { IsValid: false }) return null;
                    return new DaemonEvent.State(snap);

                case "overlay":
                    return new DaemonEvent.Overlay(
                        GetStr(root, "title"),
                        GetStr(root, "body"));

                case "connect_prompt":
                    return new DaemonEvent.ConnectPrompt(GetStr(root, "name"));

                case "pairing_nearby":
                    if (!root.TryGetProperty("model", out var model) || model.ValueKind != JsonValueKind.Number ||
                        !model.TryGetUInt16(out var modelId) || !root.TryGetProperty("lid_open", out var lidOpen) ||
                        lidOpen.ValueKind is not (JsonValueKind.True or JsonValueKind.False)) return null;
                    return new DaemonEvent.PairingNearby(modelId, lidOpen.GetBoolean());

                case "paired_lid":
                    if (!root.TryGetProperty("device_id", out var deviceId) || deviceId.ValueKind != JsonValueKind.String ||
                        deviceId.GetString() is not { Length: 12 } pairedId ||
                        pairedId.Any(c => c is not (>= '0' and <= '9' or >= 'a' and <= 'f')) ||
                        !root.TryGetProperty("lid_open", out var pairedLidOpen) ||
                        pairedLidOpen.ValueKind is not (JsonValueKind.True or JsonValueKind.False) ||
                        !root.TryGetProperty("sequence", out var sequence) || sequence.ValueKind != JsonValueKind.Number ||
                        !sequence.TryGetUInt64(out var number) || number == 0) return null;
                    return new DaemonEvent.PairedLid(pairedId, pairedLidOpen.GetBoolean(), number);

                case "hearing_test_mode_probe":
                    if (!root.TryGetProperty("request_id", out var probeRequest) || probeRequest.ValueKind != JsonValueKind.Number || !probeRequest.TryGetUInt64(out var probeId) ||
                        !root.TryGetProperty("device_id", out var probeTarget) || probeTarget.ValueKind != JsonValueKind.String ||
                        probeTarget.GetString() is not { Length: 12 } probeDevice || !probeDevice.All(Uri.IsHexDigit) ||
                        !root.TryGetProperty("enable_check", out var enableCheck) || enableCheck.ValueKind is not (JsonValueKind.True or JsonValueKind.False) ||
                        !root.TryGetProperty("result", out var probeResult) || probeResult.ValueKind != JsonValueKind.Object ||
                        probeResult.Deserialize<HearingTestModeProbeResult>(Json) is not { IsValid: true } parsedProbe) return null;
                    return new DaemonEvent.HearingTestModeProbe(probeId, probeDevice, enableCheck.GetBoolean(), parsedProbe);

                case "command_result":
                    if (!root.TryGetProperty("ok", out var ok) || ok.ValueKind is not (JsonValueKind.True or JsonValueKind.False)) return null;
                    if (!root.TryGetProperty("request_id", out var requestId) || requestId.ValueKind != JsonValueKind.Number || !requestId.TryGetUInt64(out var id)) return null;
                    return new DaemonEvent.CommandResult(GetStr(root, "command"), id, ok.GetBoolean(), GetStr(root, "message"));

                case "spatial_pose":
                    if (!root.TryGetProperty("pose", out var poseField) || poseField.ValueKind != JsonValueKind.String ||
                        poseField.GetString() is not { } pose || SpatialState.ParsePose(pose) is null) return null;
                    return new DaemonEvent.SpatialPose(pose);

                case "head_tracking":
                    if (!root.TryGetProperty("timestamp_ms", out var time) || time.ValueKind != JsonValueKind.Number || !time.TryGetUInt64(out var stamp) ||
                        !root.TryGetProperty("horizontal", out var horizontal) || horizontal.ValueKind != JsonValueKind.Number || !horizontal.TryGetInt16(out var h) ||
                        !root.TryGetProperty("vertical", out var vertical) || vertical.ValueKind != JsonValueKind.Number || !vertical.TryGetInt16(out var v)) return null;
                    MotionReport? motion = null;
                    if (root.TryGetProperty("motion", out var rawMotion) && rawMotion.ValueKind != JsonValueKind.Null)
                    {
                        if (rawMotion.ValueKind != JsonValueKind.Object ||
                            rawMotion.EnumerateObject().Any(p => p.Name is not ("timestamp_ns" or "attitude_q15" or "gyro_raw" or "user_acceleration_raw" or "gravity_raw" or "counter")) ||
                            rawMotion.EnumerateObject().Select(p => p.Name).Distinct(StringComparer.Ordinal).Count() != rawMotion.EnumerateObject().Count() ||
                            rawMotion.Deserialize<MotionReport>(Json) is not { IsValid: true } parsedMotion) return null;
                        motion = parsedMotion;
                    }
                    return new DaemonEvent.HeadTracking(stamp, h, v, motion);

                default:
                    return null;
            }
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private static string GetStr(JsonElement el, string name)
        => el.TryGetProperty(name, out var p) && p.ValueKind == JsonValueKind.String
            ? p.GetString() ?? ""
            : "";
}
