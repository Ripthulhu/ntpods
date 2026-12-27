using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using System.Text.Json;

internal static class StemShortcutChecks
{
    public static void Run(Action<bool, string> check)
    {
        const string id = "001122334455";
        static CompanionPreferences Saved(string value) => new() { DeviceId = id, Records = [new CompanionPreference
        {
            Key = StemShortcutEdit.Key, Origin = "pc", Rev = "0000000000000001",
            Value = JsonSerializer.SerializeToElement(value)
        }] };
        var s = new Snapshot { DeviceId = id, Connected = true, Model = "A3063", Firmware = "9B47" };
        var p = new CompanionPreferences { DeviceId = id };
        var edit = new StemShortcutEdit();
        var previous = StemAssignment.Native;
        var left = previous.WithSide(true, StemAction.Conversation);
        var right = previous.WithSide(false, StemAction.Conversation);
        edit.Update(s, new());
        check(!edit.Visible && !edit.Enabled, "Do not infer a shortcut before the selected pair's preferences arrive.");
        foreach (var invalid in new[] { "000000000000", "FFFFFFFFFFFF", "00112233445g", "00:11:22:33:44:55" })
        {
            s.DeviceId = invalid;
            edit.Update(s, new() { DeviceId = invalid });
            check(!edit.Visible && edit.Begin(left) is null, "Only a valid native device identity can receive stem settings.");
        }
        s.DeviceId = id;
        edit.Update(s, new() { DeviceId = id, Error = "unavailable" });
        check(edit.Visible && !edit.Enabled && !edit.CanChoose(left) && edit.CurrentHelpKey == "CompanionSettings.Unavailable",
            "A preference load error cannot replace a saved opt-out with an automatic shortcut.");
        edit.Update(s, p);
        check(edit.Visible && edit.Assignment == right && !edit.CanChoose(left) && edit.CanChoose(previous),
            "An unenrolled pair defaults to Previous on the left and Conversation Awareness on the right, with edits awaiting a report.");
        s.DeviceControls[Feature.ConversationalAwareness] = 2;
        edit.Update(s, p);
        check(edit.CanChoose(left) && !edit.CanChoose(StemAssignment.Default) && edit.CurrentHelpKey == "Stem.MixedHelp",
            "The other bud can keep Previous without a hearing profile.");
        s.HearingAidEnabled = false;
        s.HearingAidEnrolled = true;
        s.MediaAssistAvailable = true;
        edit.Update(s, p);
        check(edit.Assignment == StemAssignment.Default && edit.Assignment.Left == StemAction.Hearing &&
            edit.Assignment.Right == StemAction.Conversation && edit.SupportsHearing && edit.Pending is null,
            "An enrolled pair defaults to left Hearing Aid and right Conversation Awareness without saving on render.");
        var optOut = edit.Begin(previous)!.Value;
        check(optOut.Value == "native" && !edit.Enabled, "Switching off restores both native triple presses.");
        edit.Update(s, Saved(optOut.Value));
        check(edit.Pending is null && !edit.Enabled && edit.CanChoose(StemAssignment.Default),
            "An explicit native choice overrides the enrolled default.");
        foreach (var first in Enum.GetValues<StemAction>())
        foreach (var second in Enum.GetValues<StemAction>())
        {
            var assignment = previous.WithSide(true, first).WithSide(false, second);
            edit.Update(s, Saved(assignment.Value));
            check(edit.Assignment.Left == first && edit.Assignment.Right == second && edit.Pending is null,
                "Each stored side must survive a refresh independently of the automatic default.");
        }
        edit.Update(s, p);
        var interrupted = edit.Begin(left)!.Value;
        edit.Update(s, new() { DeviceId = id, Error = "unavailable", Records = Saved(right.Value).Records });
        check(edit.Visible && edit.Assignment == previous && edit.Pending is null && !edit.Fail(interrupted.RequestId) &&
            edit.Begin(left) is null && edit.CurrentHelpKey == "CompanionSettings.Unavailable",
            "Unavailable preferences must clear pending shortcuts and ignore stale assignments.");
        edit.Update(s, p);
        check(edit.Assignment == StemAssignment.Default && edit.CanChoose(left),
            "A successful retry restores automatic shortcuts for the enrolled pair.");
        foreach (var model in new[] { "A3056", "A3531", "A3439" })
        {
            s.Model = model;
            edit.Update(s, p);
            check(edit.CanChoose(left) && edit.CanChoose(edit.Toggle) && !edit.SupportsHearing &&
                edit.Assignment == right && !edit.CanChoose(StemAssignment.Default),
                "Conversation shortcuts work on supported stems without offering Hearing Aid.");
        }
        foreach (var model in new[] { "A3053", "A3454", "unknown" })
        {
            s.Model = model;
            edit.Update(s, p);
            check(!edit.Visible && !edit.CanChoose(left), "A report alone cannot authorize stem shortcuts.");
        }
        s.Model = "A3063";
        s.HearingAidEnabled = null;
        s.HearingAidRequested = true;
        edit.Update(s, Saved("native"));
        check(edit.CanChoose(StemAssignment.Default), "A completed silent mode request still permits a reversal.");
        var pending = edit.Begin(StemAssignment.Default)!.Value;
        edit.Update(s, p);
        check(edit.Pending == pending.RequestId && edit.CurrentHelpKey == "DeviceSetting.Pending",
            "The same automatic default cannot acknowledge an explicit write.");
        check(edit.Fail(pending.RequestId) && edit.Failed, "An unconfirmed write shows a retryable failure.");
        var request = edit.Begin(left)!.Value;
        check(!edit.Failed && request.DeviceId == id && request.Value == "conversation_previous" && !edit.CanChoose(previous),
            "Only one pair-specific edit can be pending.");
        check(!edit.Fail(request.RequestId + 1), "Ignore an unrelated failure.");
        p = Saved(request.Value);
        edit.Update(s, p);
        check(edit.Pending is null && edit.Assignment == left, "The saved record confirms both sides.");
        s.MicCaptureActive = true;
        edit.Update(s, p);
        check(!edit.CanChoose(StemAssignment.Default) && edit.CanChoose(previous),
            "A live microphone prevents new overrides but permits native recovery.");
        s.Connected = false;
        edit.Update(s, p);
        check(edit.Visible && edit.CanChoose(previous), "Allow removal after a disconnect or downgrade.");
        var release = edit.Begin(previous)!.Value;
        s.DeviceId = "001122334466";
        edit.Update(s, p);
        check(!edit.Visible && !edit.Fail(release.RequestId) && edit.Assignment == previous,
            "A former pair's delayed reply must not affect its replacement.");
        s.DeviceId = id;
        s.Connected = true;
        s.Dongle.Present = true;
        edit.Update(s, p);
        check(!edit.Visible, "An attached unselected receiver cannot take over the direct shortcut preference.");
        s.Dongle.Present = false;
        s.Dongle.Selected = true;
        edit.Update(s, p);
        check(!edit.Visible, "A dongle route never acquires the direct stem mask.");
    }
}
