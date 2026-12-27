using System.Text.Json;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class CompanionPairingChecks
{
    public static void Run(Action<bool, string> check)
    {
        const string id = "001122334455";
        var pair = new Snapshot { DeviceId = id, Connected = true, Model = "A3063", Firmware = "9B47" };
        pair.DeviceControls[Feature.ConversationalAwareness] = 2;
        var preferences = new CompanionPreferences { DeviceId = id };
        var companion = new CompanionControls();
        companion.Update(pair);
        check(!companion.HasPreferences(preferences), "Wait for the live service before using local settings.");
        companion.SetSession(1, true);
        companion.Apply(new CompanionStatus { Linked = false });
        check(!companion.Visible && companion.Begin("android", 1) is null &&
            companion.HasPreferences(preferences) && !companion.HasPreferences(new() { DeviceId = "001122334466" }),
            "The selected pair keeps its local preferences without exposing phone controls.");

        var stems = new StemShortcutEdit();
        stems.Update(pair, preferences);
        var choice = StemAssignment.Native.WithSide(true, StemAction.Conversation);
        var edit = stems.Begin(choice);
        check(edit is { DeviceId: id, Value: "conversation_previous" }, "Stem edits work without a linked phone.");
        var saved = new CompanionPreferences { DeviceId = id, Records = [new CompanionPreference
        {
            Key = StemShortcutEdit.Key, Origin = "pc", Rev = "0000000000000001",
            Value = JsonSerializer.SerializeToElement("conversation_previous")
        }] };
        companion.Apply(new CompanionStatus { Linked = true, DeviceId = id });
        companion.Apply(new CompanionStatus());
        stems.Update(pair, saved);
        check(!companion.Visible && companion.HasPreferences(saved) && stems.Visible &&
            stems.Pending is null && stems.Assignment == choice && stems.CanChoose(StemAssignment.Native),
            "Removing a phone link preserves both the local stem assignment and the native fallback.");
    }
}
