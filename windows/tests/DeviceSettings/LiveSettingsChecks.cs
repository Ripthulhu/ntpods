using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

internal static class LiveSettingsChecks
{
    public static void Run(Action<bool, string> check)
    {
        const byte routing = ControlId.SmartRoutingMode;
        var native = new Snapshot { Model = "A3063", DeviceId = "0123456789ab", Connected = true };
        native.DeviceControls[0x36] = 1;
        native.DeviceControlsRequested[routing] = 1;
        check(routing == 0x20 && !DeviceSettingStatus.ShowRow(native, routing) && !DeviceSettingStatus.CanEdit(native, routing),
            "Allow Auto Connect and cached requests cannot stand in for a Smart Routing report.");
        native.DeviceControls[routing] = 0x0101;
        check(!DeviceSettingStatus.ShowRow(native, routing) && !DeviceSettingStatus.CanEdit(native, routing),
            "Unknown Smart Routing payloads must remain hidden.");
        native.DeviceControls[routing] = 2;
        check(DeviceSettingStatus.ShowRow(native, routing) && DeviceSettingStatus.CanEdit(native, routing) &&
            DeviceSettingStatus.DisplayValue(native, routing) == 2 && DeviceSettingStatus.ToggleValue(routing, true) == 1 &&
            DeviceSettingStatus.ToggleValue(routing, false) == 2, "Current Smart Routing reports control the switch.");
        native.DeviceControlsPending[routing] = 1;
        check(DeviceSettingStatus.DisplayValue(native, routing) == 1 && native.DeviceControls[routing] == 2 &&
            !DeviceSettingStatus.CanChoose(native, routing), "Preview Smart Routing edits without replacing device reports.");
        native.DeviceControlsPending.Clear();
        native.LinkStale = true;
        check(!DeviceSettingStatus.ShowRow(native, routing), "A stale Smart Routing report must disappear.");
        native.LinkStale = false;
        native.Model = "A1523";
        check(!DeviceSettingStatus.ShowRow(native, routing) && !DeviceSettingStatus.CanEdit(native, routing),
            "A stray report cannot enable Smart Routing on unsupported models.");
        native.Model = "A3063";
        foreach (var target in new[] { "", "dongle:1:2", "000000000000", "FFFFFFFFFFFF", "invalid-pair" })
        {
            native.DeviceId = target;
            check(!DeviceSettingStatus.ShowRow(native, routing) && !DeviceSettingStatus.CanEdit(native, routing),
                "Only a selected native pair can change this PC's Smart Routing preference.");
        }
        var live = new LiveSettingEdit<LiveControlValue>();
        LiveControlValue old = new(0), first = new(10), final = new(90);
        check(LiveDeviceChoices.Hold(-1, 0) is null && LiveDeviceChoices.Hold(1, -1) is null &&
            LiveDeviceChoices.Hold(0, 1) == 0x0501 && LiveDeviceChoices.Hold(1, 0) == 0x0105 &&
            LiveDeviceChoices.Hold(0, 0) == 0x0505 && LiveDeviceChoices.Hold(1, 1) == 0x0101,
            "Noise Control is 5 and Assistant is 1; left occupies the second byte and right the first.");
        check(LiveDeviceChoices.HoldIndex(0x01050501, right: false) == 0 &&
            LiveDeviceChoices.HoldIndex(0x01050501, right: true) == 1 &&
            LiveDeviceChoices.HoldIndex(0x05010105, right: false) == 1 &&
            LiveDeviceChoices.HoldIndex(0x05010105, right: true) == 0,
            "Asymmetric current hold actions decode to the correct picker labels without using previous actions.");
        check(LiveDeviceChoices.HoldIndex(null, right: false) == -1 &&
            LiveDeviceChoices.HoldIndex(0x0000, right: true) == -1 &&
            LiveDeviceChoices.HoldIndex(0x0500, right: false) == -1,
            "Missing and unknown hold actions do not invent a picker selection.");
        check(LiveDeviceChoices.HoldSides(null, right: false) == (true, true) &&
            LiveDeviceChoices.HoldSides(null, right: true) == (true, true) &&
            LiveDeviceChoices.HoldSides(0x0501, right: false) == (true, false) &&
            LiveDeviceChoices.HoldSides(0x01050501, right: true) == (false, true),
            "Offer both choices until a complete pair allows one side to change independently.");
        check(LiveDeviceChoices.NoiseCycle(0) is null && LiveDeviceChoices.NoiseCycle(1) is null &&
            LiveDeviceChoices.NoiseCycle(3) == 3 && LiveDeviceChoices.NoiseCycle(6) == 6 && LiveDeviceChoices.NoiseCycle(0x13) is null,
            "Noise cycling requires at least two supported modes, never a partial mask.");
        check(!LiveDeviceChoices.CanToggleNoiseMode(6, 1) && !LiveDeviceChoices.CanToggleNoiseMode(6, 2) &&
            LiveDeviceChoices.CanToggleNoiseMode(6, 3) && LiveDeviceChoices.CanToggleNoiseMode(14, 2),
            "The last two selected modes stay checked until another listening mode is added.");
        const byte swipe = ControlId.GainSwipe;
        var gain = new Snapshot { Model = "A3063", Firmware = "9B47", Connected = true };
        gain.DeviceControlsRequested[swipe] = 1;
        check(!DeviceSettingStatus.CanChange(gain, swipe) && !DeviceSettingStatus.CanEdit(gain, swipe),
            "A retained gain swipe choice cannot stand in for a live report.");
        gain.DeviceControls[swipe] = 2;
        check(DeviceSettingStatus.CanChange(gain, swipe) && DeviceSettingStatus.DisplayValue(gain, swipe) == 1 &&
            DeviceSettingStatus.Text(gain, swipe) == Localize.Get("DeviceSetting.Sent") && gain.DeviceControls[swipe] == 2,
            "The retained gain swipe choice takes precedence without changing the report.");
        gain.DeviceControlsPending[swipe] = 2;
        check(!DeviceSettingStatus.CanChange(gain, swipe) && DeviceSettingStatus.DisplayValue(gain, swipe) == 2 &&
            DeviceSettingStatus.Text(gain, swipe) == Localize.Get("DeviceSetting.Pending"),
            "A newer gain swipe request blocks duplicate writes.");
        gain.DeviceControlsPending.Clear();
        gain.DeviceControlsRequested[swipe] = 3;
        check(DeviceSettingStatus.DisplayValue(gain, swipe) == 2 &&
            DeviceSettingStatus.Text(gain, swipe) == Localize.Get("DeviceSetting.Confirmed"),
            "An invalid retained choice cannot hide a valid gain swipe report.");
        gain.DeviceControlsRequested[swipe] = 1;
        gain.DeviceControls[swipe] = 0x0102;
        check(!DeviceSettingStatus.CanChange(gain, swipe) && DeviceSettingStatus.DisplayValue(gain, swipe) is null,
            "Opaque gain swipe reports stay read-only.");
        gain.DeviceControls[swipe] = 1;
        gain.LinkStale = true;
        check(!DeviceSettingStatus.CanChange(gain, swipe), "A stale link cannot change gain swipe.");
        var cycle = new Snapshot { Model = "A3063", Firmware = "9B47", Connected = true, AllowOffRequested = true };
        check(LiveDeviceChoices.SupportedNoiseCycle(cycle) == 15 &&
            LiveDeviceChoices.NoiseCycle(9, LiveDeviceChoices.SupportedNoiseCycle(cycle)) == 9,
            "A saved Allow Off choice permits cycling between Off and Adaptive.");
        cycle.DeviceControlsPending[Feature.AllowOff] = 2;
        check(LiveDeviceChoices.NoiseCycle(9, LiveDeviceChoices.SupportedNoiseCycle(cycle)) is null,
            "A pending Off change invalidates a queued cycle containing Off.");
        cycle.DeviceControlsPending.Clear();
        cycle.AllowOffRequested = false;
        check(LiveDeviceChoices.SupportedNoiseCycle(cycle) == 14 &&
            LiveDeviceChoices.NoiseCycle(7, LiveDeviceChoices.SupportedNoiseCycle(cycle)) is null,
            "Disabling Off rejects the entire stale edit instead of silently rewriting it.");
        cycle.Model = "A2084";
        cycle.AllowOffRequested = null;
        check(LiveDeviceChoices.SupportedNoiseCycle(cycle) == 7 &&
            LiveDeviceChoices.NoiseCycle(14, LiveDeviceChoices.SupportedNoiseCycle(cycle)) is null,
            "Legacy models retain Off but cannot inherit an Adaptive choice.");
        live.Update("pair/session1", true, old, null);
        check(live.Take() is null, "Hydration must never produce a write.");
        live.Edit(first);
        check(live.Take() == first, "A valid user edit is submitted once.");
        live.Edit(new(30)); live.Edit(final);
        live.Update("pair/session1", true, old, first);
        check(live.Take() is null && live.Displayed == final, "In-flight feedback must preserve the latest queued edit.");
        live.Update("pair/session1", true, first, null);
        check(live.Take() == final, "The final queued value must follow the completed request.");
        live.Update("pair/session1", true, final, null);
        check(!live.Busy && live.Take() is null, "The final reply must settle without another write.");
        live.Edit(first); live.Edit(null);
        check(live.Take() is null, "An invalid or incomplete combined edit cancels its queued candidate.");
        live.Edit(first); live.Take(); live.Edit(old);
        live.Update("pair/session1", true, first, null);
        check(live.Take() == old, "Returning to the old value while a request is pending must still send the final value.");
        live.Edit(final);
        live.Update("pair/session2", true, old, null);
        check(!live.Busy && live.Desired is null, "A new session discards pending and queued edits.");
        live.Edit(final); live.Update("other-pair/session2", true, old, null);
        check(live.Take() is null, "Pair changes must never inherit queued edits.");
        live.Edit(final); live.Update("other-pair/session2", false, old, null);
        check(live.Take() is null, "Unavailable controls must discard queued edits.");
        live.Update("other-pair/session2", true, old, null); live.Edit(first); live.Take(); live.Edit(final);
        live.Update("other-pair/session2", true, old, null, "Write failed");
        check(live.Take() is null && !live.Busy, "A failed request discards its queued successor without retrying.");
        live.Edit(first); live.Take(); live.Edit(final);
        live.Update("other-pair/session2", true, new(7), null);
        check(live.Take() is null && !live.Busy, "An unrelated changed report invalidates queued edits.");
        live.Edit(final);
        live.Update("other-pair/session2", true, new(8), null);
        check(live.Take() is null, "An external report during coalescing must invalidate the staged candidate.");
        live.Cancel(); check(live.Take() is null && !live.Busy, "Unloading cancels all local work.");

        var slow = new LiveSettingEdit<LiveControlValue>();
        var recent = new LiveSettingEdit<LiveControlValue>();
        slow.Update("pair", true, old, null, "Repeated error");
        recent.Update("pair", true, old, null);
        slow.Edit(first); slow.Take(100);
        slow.Edit(final);
        slow.Update("pair", true, old, null, "Repeated error");
        recent.Edit(first); recent.Take(10_000);
        check(!slow.Expire(11_099, 11_000) && slow.Requested == first,
            "An unchanged error cannot be mistaken for a correlated rejection before the request bound.");
        check(slow.Expire(11_100, 11_000) && !slow.Busy && slow.Desired is null,
            "An unacknowledged control expires at its own bound and discards its unsent successor.");
        check(!recent.Expire(11_100, 11_000) && recent.Requested == first,
            "Expiring an old control must not cancel a newer control's in-flight request.");
        recent.Edit(final);
        check(recent.Expire(21_000, 11_000) && !recent.Busy,
            "Editing or sending another control cannot extend an existing request's deadline.");
        recent.Edit(first); recent.Take(30_000);
        recent.Update("pair", true, first, null);
        recent.Edit(final);
        check(!recent.Expire(50_000, 11_000) && recent.Desired == final,
            "A completed request's old timeout must not discard a newly staged edit.");

        var speaking = new ConversationPolicy { Mode = "relative", First = "35", Second = "18.5", PauseMedia = true };
        var preferences = new CompanionPreferences { DeviceId = "0123456789ab", Records = [
            new() { Key = "conversation_policy", Origin = "pc", Rev = "0000000000000001",
                Value = System.Text.Json.JsonSerializer.SerializeToElement(speaking) }] };
        check(LiveDeviceChoices.Conversation(preferences, "0123456789AB", 2, 2) == speaking &&
            LiveDeviceChoices.Conversation(preferences, "abcdef012345", 2, 2) is null &&
            LiveDeviceChoices.Conversation(preferences, "0123456789ab", 2, 3) is null &&
            LiveDeviceChoices.Conversation(new(), "0123456789ab", 2, 2) is null,
            "Only a complete policy for this pair and daemon session can be edited.");
        var silence = LiveDeviceChoices.WithSpeakingLevel(speaking, 0, first: true);
        check(silence == (speaking with { First = "0", Second = "0" }) &&
            LiveDeviceChoices.WithSpeakingLevel(speaking, 70, first: false) == (speaking with { Second = "35" }),
            "The quieter stage cannot exceed the first and both keep the selected mode and pause choice.");
        var levels = new LiveSettingEdit<ConversationPolicy>();
        levels.Update("pair", true, speaking, null);
        levels.Edit(silence);
        check(levels.Take() == silence, "Submit the complete speaking policy.");
        levels.Edit(speaking);
        levels.Update("pair", true, speaking, null);
        check(levels.Take() is null, "Old readback cannot erase an in-flight reversal.");
        levels.Update("pair", true, silence, null);
        check(levels.Take() == speaking, "A reversal must follow the first confirmed policy.");
        levels.Edit(silence);
        levels.Update("pair", false, null, null);
        check(levels.Displayed is null && levels.Take() is null, "A stale session cannot replay speaking levels.");

        var eq = new EqualizerEditState();
        var recommended = new Equalizer { Mode = 1, Low = 50, Mid = 50, High = 50 };
        var custom = new Equalizer { Mode = 2, Low = 20, Mid = 60, High = 100 };
        var latest = custom with { Low = 70 };
        var snapshot = new Snapshot { DeviceId = "pair", Connected = true, Eq = recommended };
        eq.Update(snapshot, true, 1);
        check(eq.Take() is null, "An equalizer report is not a user edit.");
        eq.Edit(custom); check(eq.Take() == custom, "Equalizer changes submit complete three-band records.");
        eq.Edit(latest);
        eq.Update(new Snapshot { DeviceId = "pair", Connected = true, Eq = recommended, EqPending = custom }, true, 1);
        check(eq.Displayed == latest && eq.Take() is null, "EQ pending snapshots cannot erase the next slider value.");
        eq.Update(new Snapshot { DeviceId = "pair", Connected = true, Eq = custom }, true, 1);
        check(eq.Take() == latest, "EQ final band values follow the previous acknowledgement.");
        eq.Edit(custom); eq.Update(snapshot, true, 2);
        check(!eq.Dirty && eq.Requested is null, "A new client session invalidates EQ edits even for the same pair.");
        CheckDongleEq(check);
        var variable = new PlaybackBitrate { BestEffort = true, Kbps = 256, Variable = true };
        check(variable.IsValidFor("aac_eld"), "Variable bitrate commands retain their valid best-effort wire flag.");
        Console.WriteLine("Live setting queue checks passed.");
    }

    private static void CheckDongleEq(Action<bool, string> check)
    {
        var current = new Equalizer { Mode = 2, Low = 10, Mid = 40, High = 90 };
        var next = current with { Mid = 65 };
        var state = new Snapshot { Eq = EqualizerEditState.Recommended, Dongle = new() {
            Present = true, Selected = true, Session = 7, Generation = 3, PairToken = 21,
            Connected = true, ControlsReady = true,
            Health = new() { Available = true, Model = "A3063", Firmware = "9B47" }
        } };
        var health = state.Dongle.Health;
        Snapshot Project() => DongleHealthPresentation.Project(state);
        const string target = "dongle:7:3";
        object? Submit() => DongleHealthPresentation.Route(state, target,
            new SetDongleEqCmd { DeviceId = target, PairToken = 21, Expected = current, Requested = next });
        check(!DongleHealthPresentation.ShowDongleEq(Project()) && Submit() is null,
            "A native EQ report cannot enable a USB edit.");
        health.Eq = current;
        check(DongleHealthPresentation.ShowDongleEq(Project()) && Project().Eq == current &&
            Submit() is DongleHealthCmd { Session: 7, Generation: 3, Command: SetDongleEqCmd },
            "USB EQ uses the reported bands and the selected connection.");
        health.Firmware = "8A1";
        check(!DongleHealthPresentation.ShowDongleEq(Project()) && Submit() is null, "EQ requires firmware 9 or later.");
        health.Firmware = "9B47";
        state.Dongle.MicrophoneActive = true;
        check(Submit() is null, "Recording blocks USB EQ writes.");
        state.Dongle.MicrophoneActive = false;
        var edit = new EqualizerEditState();
        edit.Update(Project(), true);
        edit.Edit(next);
        health.Eq = current with { High = 60 };
        edit.Update(Project(), true);
        check(Submit() is null && edit.Take() is null, "Changing another band invalidates the entire draft.");
        health.Eq = current;
        health.EqPending = next;
        edit.Update(Project(), true);
        check(edit.Displayed == next && Project().Eq == current && Submit() is null,
            "Pending bands remain visible without replacing the device report or allowing a second write.");
        edit.Edit(EqualizerEditState.Recommended);
        state.Dongle.PairToken++;
        health.EqPending = null;
        edit.Update(Project(), true);
        check(!edit.Dirty && edit.Take() is null && Submit() is null, "Switching pairs discards the queued preset and old target.");
        state.Dongle.PairToken = 21;
        state.Dongle.Generation++;
        check(Submit() is null, "A reconnect invalidates the previous EQ target.");
    }
}
