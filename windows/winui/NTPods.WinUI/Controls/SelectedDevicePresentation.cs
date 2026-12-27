using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal static class SelectedDevicePresentation
{
    // These buttons stay visible inside a group or parent page that can disappear.
    public static bool DetailAvailable(string page, bool originVisible, bool holdVisible, bool accommodationsVisible) =>
        originVisible && (page switch
        {
            "left" or "right" => holdVisible,
            "transparency" => accommodationsVisible,
            _ => true
        });

    public static Snapshot Project(Snapshot state, ulong nowMs)
    {
        if (!DongleHealthPresentation.UsesDongle(state)) return state;
        var dongle = state.Dongle;
        bool selected = dongle.Selected && !dongle.Ambiguous;
        bool available = selected && dongle.Present && dongle.Session != 0 && dongle.Generation != 0;
        string peer = dongle.PairedDeviceId ?? (dongle.PairToken != 0 ? dongle.PairToken.ToString() : "");
        string identity = selected && peer.Length > 0
            ? $"dongle:{dongle.Serial}:{peer}"
            : $"dongle:{dongle.Session}:{dongle.Generation}";
        bool sameNativePair = selected && dongle.PairedDeviceId is { } paired &&
            string.Equals(paired, state.DeviceId.Replace(":", "").Replace("-", ""), StringComparison.OrdinalIgnoreCase);
        // Several IPC updates can reuse one HID report. Older daemons only supplied relative ages.
        ulong asOf = dongle.BatteryAgeAsOfMs ?? nowMs;
        BatteryObservation Observation(int component)
        {
            ulong? timestamp = selected && asOf <= nowMs && dongle.BatteryAgeMs[component] is uint age && age < asOf
                ? asOf - age : null;
            return new() {
                TimestampMs = timestamp,
                Live = available && timestamp.HasValue && DongleHealthPresentation.BatteryIsCurrent(dongle, component, nowMs - asOf),
                Present = (dongle.Capabilities & 64) != 0 ? (dongle.BatteryPresent & (1 << component)) != 0 : null,
                ConnectedBud = component < 2 && available && dongle.Connected && dongle.ControlsReady &&
                    (dongle.BatteryCaseSource & (1 << component)) == 0,
            };
        }
        var freshness = new BatteryFreshness { Left = Observation(0), Right = Observation(1), Case = Observation(2) };
        return new Snapshot {
            Dongle = dongle,
            DeviceId = identity,
            DevName = sameNativePair ? state.DevName : "",
            Model = !selected ? "" : !string.IsNullOrWhiteSpace(dongle.Health.Model) ? dongle.Health.Model : sameNativePair ? state.Model : "",
            Firmware = !selected ? "" : !string.IsNullOrWhiteSpace(dongle.Health.Firmware) ? dongle.Health.Firmware : sameNativePair ? state.Firmware : "",
            Connected = available && dongle.Connected,
            AudioOutputReady = available && dongle.Connected,
            PlaybackState = dongle.Pending ? "starting" : available && dongle.Connected ? "ready" : "disconnected",
            Battery = selected ? dongle.Battery : new(),
            BatterySource = !dongle.Connected && dongle.BatteryCaseSource != 0 &&
                (dongle.BatteryPresent & ~dongle.BatteryCaseSource) == 0 ? "ble_case" : "aap",
            MicCaptureActive = available && dongle.MicrophoneActive,
            BatteryLive = freshness.Left.Live || freshness.Right.Live || freshness.Case.Live,
            BatteryFreshness = freshness,
        };
    }

    public static string DisplayName(Snapshot device, string model)
    {
        string fallback = DeviceModels.Find(model) is { Name.Length: > 0 } profile
            ? profile.Name
            : DongleHealthPresentation.Attached(device.Dongle) ? Localize.Get("Dongle_Title") : "NTPods";
        return DeviceModels.DisplayName(device, fallback);
    }

    public static string PlaybackSummary(Snapshot health)
    {
        var dongle = health.Dongle;
        if (!dongle.Connected || !dongle.Selected || dongle.Ambiguous || !dongle.Present) return "";
        string codec = dongle.Codec switch { 1 => "SBC", 2 => "AAC", 3 => "AAC-ELD", _ => "" };
        if (!health.PlaybackAvailable || dongle.Health.Audio is not { GameModeState: "confirmed", GameModeRequested: true })
            return codec;
        string game = Localize.Get("Playback_GameMode");
        return codec.Length == 0 ? game : $"{codec} · {game}";
    }

    public static string MicrophoneSummary(Snapshot health) => DeviceSettingStatus.DisplayValue(health, 0x01) switch
    {
        0 => Localize.Get("DeviceControls.Automatic"),
        1 => Localize.Get("DeviceControls.Right"),
        2 => Localize.Get("DeviceControls.Left"),
        _ => ""
    };

    public static bool SupportsDongleConnect(DongleState dongle) =>
        dongle is { Present: true, Selected: true, Ambiguous: false } && (dongle.Capabilities & 1) != 0;

    public static DongleControlCmd? ConnectCommand(Snapshot state) => DongleHealthPresentation.UsesDongle(state) &&
        state.Dongle is { Pending: false, Session: not 0, Generation: not 0 } dongle &&
        SupportsDongleConnect(dongle) && !DongleHealthPresentation.Busy(dongle.Health)
            ? new DongleControlCmd { Session = dongle.Session, Generation = dongle.Generation, Opcode = 1 }
            : null;
}
