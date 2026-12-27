using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;

internal static class UiInteractionChecks
{
    public static void Run(Action<bool, string> check)
    {
        foreach (double scale in new[] { 1d, 1.25, 1.5, 2, 3 })
        {
            var minimum = WindowSizing.Minimum(scale, 16, 39, 8000, 8000);
            check(minimum.Width - 16 >= 420 * scale && minimum.Height - 39 >= 540 * scale,
                "The minimum client area must preserve logical size at each monitor scale.");
            check(minimum.Width == (int)Math.Ceiling(420 * scale) + 16,
                "Window borders must be added once outside the scaled client area.");
        }
        check(WindowSizing.Minimum(2, 16, 39, 800, 1000) == (800, 1000),
            "A small monitor must cap the minimum to its available work area.");
        check(WindowSizing.Minimum(1, 16, 39, 1920, 1040) == (436, 579),
            "Moving back to a 100% monitor must restore the smaller minimum.");
        check(WindowSizing.Minimum(double.NaN, 0, 0, 1920, 1040) == (420, 540),
            "Unavailable DPI must use the standard scale.");

        var reduction = new Snapshot { Model = "A3063", Connected = true };
        check(DeviceModels.ShouldReadLoudSoundReduction(reduction, false, false), "An unknown setting is read when first opened.");
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, true, false), "Ordinary snapshots must not repeatedly retry a read.");
        reduction.LoudSoundReduction = true;
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, false, false) &&
            DeviceModels.ShouldReadLoudSoundReduction(reduction, true, true),
            "Explicit refresh must reread an already cached value while automatic rendering leaves it alone.");
        reduction.LoudSoundReductionPending = true;
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, true, true), "Refresh must not overlap a pending ATT transaction.");
        reduction.LoudSoundReductionPending = false;
        reduction.LinkStale = true;
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, true, true), "Refresh must not use a stale connection.");
        reduction.LinkStale = false; reduction.Connected = false;
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, true, true), "Refresh must not connect a sleeping pair.");
        reduction.Connected = true; reduction.Model = "A2083";
        check(!DeviceModels.ShouldReadLoudSoundReduction(reduction, true, true), "Explicit refresh still respects model support.");

        var identity = new DeviceViewIdentity();
        check(!identity.Update(new Snapshot()) && !identity.Update(new Snapshot { DeviceId = "pro3", Model = "A3063" }),
            "Initial state is covered by the app entrance, not a device-switch transition.");
        check(!identity.Update(new Snapshot { DeviceId = "pro3", Model = "a3063", Connected = true }) &&
              !identity.Update(new Snapshot { DeviceId = "pro3", BatteryLive = true }) && !identity.Update(new Snapshot()),
            "Status and partial battery reports must not restart the device transition.");
        check(!identity.Update(new Snapshot { DeviceId = "pro3", Model = "A3064" }) &&
              !identity.Update(new Snapshot { DeviceId = "pro3", Model = "A3063" }),
            "A dominant-bud change within the same model family must not animate the page.");
        check(identity.Update(new Snapshot { DeviceId = "pro1", Model = "A2083" }),
            "A different paired device must reveal its header, artwork and controls together.");
        check(!identity.Update(new Snapshot { DeviceId = "pro1", Model = "A2083", LinkStale = true }),
            "A stale-link report must not animate the page.");
        check(identity.Update(new Snapshot { DeviceId = "pro3", Model = "A3063" }) &&
              identity.Update(new Snapshot { DeviceId = "pro1", Model = "A2083" }),
            "Rapid switches must follow the newest identity without delaying its state.");
        check(identity.Update(new Snapshot { DeviceId = "pro1", Model = "A2698" }) &&
              !identity.Update(new Snapshot { DeviceId = "pro1", Model = "A2698" }),
            "Corrected model metadata needs one transition; repeated reports do not.");
        check(identity.Update(new Snapshot { DeviceId = "max" }) &&
              identity.Update(new Snapshot { DeviceId = "max", Model = "A2096" }),
            "Model metadata arriving after identity must also reveal the changed artwork and capabilities.");

        string model = DeviceArt.ResolveModel("A3063", "", "");
        string nearby = DeviceArt.ResolveModel("", model, "A2083");
        check(nearby == model && DeviceArt.CaseImage(nearby) == DeviceArt.CaseImage(model),
            "Nearby reports without model metadata must retain the connected device artwork.");
        check(DeviceArt.ResolveModel("", "", "A3063") == model,
            "Opening the app during nearby charging must use the saved model.");
        check(DeviceArt.ResolveModel("A2083", model, model) == "A2083",
            "New model metadata must replace previously cached artwork.");
        string unknown = DeviceArt.ResolveModel("unsupported", model, model);
        check(DeviceArt.CaseImage(unknown) == DeviceArt.CaseImage("A2698") && DeviceArt.ResolveModel("", unknown, model) == unknown,
            "An explicit unknown model retains its identity while using the shared in-ear artwork fallback.");
        check(DeviceArt.CaseImage(DeviceArt.ResolveModel("", "", "")) == DeviceArt.CaseImage("A2698"),
            "A first-time unknown device uses the same bundled artwork fallback.");
        check(DeviceArt.SettingsLeftImage(nearby) == DeviceArt.SettingsLeftImage(model) &&
            DeviceArt.SettingsRightImage(unknown) == DeviceArt.SettingsRightImage("A2698") &&
            DeviceArt.SettingsCaseImage(unknown) == DeviceArt.SettingsCaseImage("A2698"),
            "Apple settings artwork must retain the same cached-model and unknown-model fallback rules.");

        var volume = new VolumeEditState();
        var frame = new VolumeFrame();
        for (byte value = 1; value <= 95; value++)
        {
            volume.Update(value, true);
            check(!frame.Update(visible: false, changed: true), "Hidden edits should never schedule a paint.");
        }
        check(frame.Update(visible: true) && frame.Scheduled && volume.Displayed == 95,
            "Reopening should schedule the latest level.");
        check(!frame.Update(true, changed: true) && frame.Take() && !frame.Take(),
            "Multiple updates before a frame need one paint.");
        check(!frame.Update(true) && frame.Update(true, changed: true) && frame.Update(false) &&
            !frame.Take() && frame.Update(true) && frame.Take(), "Hiding cancels a callback without losing the pending level.");
        var board = new DongleState { Present = true, Selected = true, Connected = true,
            Session = 3, Generation = 7, PairToken = 4, Serial = "pc", UsbAudioAvailable = true };
        check(!board.HasOutputVolume && SetDongleVolumeCmd.For(board, percent: 42) is null,
            "Awaiting Core Audio readback must not display zero or accept volume writes.");
        board.OutputVolume = new() { Percent = 68, Muted = false };
        check(board.HasOutputVolume && board.OutputVolume.Percent == 68 &&
            SetDongleVolumeCmd.For(board, percent: 42) is { Session: 3, Generation: 7, PairToken: 4, Percent: 42, Muted: null } &&
            SetDongleVolumeCmd.For(board, muted: true) is { Percent: null, Muted: true },
            "The connected USB volume and mute commands target the displayed board and session.");
        board.OutputVolume = new() { Percent = 55, Muted = true };
        check(board.OutputVolume.Muted && SetDongleVolumeCmd.For(board, muted: false) is { Muted: false },
            "A muted physical output preserves its level and can be unmuted explicitly.");
        board.Health.AudioOwned = true;
        board.Streaming = board.UsbPlayback = true;
        volume.Update(55, true, board.PcPlaybackOwned);
        volume.BeginInteraction();
        volume.Request(75);
        board.UsbPlayback = false;
        board.PhoneConnected = true;
        volume.Update(55, true, board.PcPlaybackOwned);
        check(volume.Displayed == 75, "A connected phone alone is not a handoff.");
        board.Health.Audio = new() { Streaming = true, Input = 2 };
        volume.Update(55, true, board.PcPlaybackOwned);
        check(!volume.Request(80) && volume.Displayed == 55, "An active phone relay retires a PC drag even with dongle ownership.");
        volume.EndInteraction();
        board.PairToken = 0;
        check(!board.HasOutputVolume && SetDongleVolumeCmd.For(board, muted: false) is null,
            "A reconnect cannot unmute before it identifies the selected pair.");
        board.PairToken = 4;
        board.Generation = 0;
        check(!board.HasOutputVolume && SetDongleVolumeCmd.For(board, percent: 33) is null,
            "A stale endpoint reading cannot enable volume before the new control session.");
        board.Generation = 7;
        board.Connected = false;
        check(!board.HasOutputVolume && SetDongleVolumeCmd.For(board, percent: 33) is null,
            "Disconnect disables controls even when a previous endpoint reading is retained.");
        board.Connected = true;
        board.Ambiguous = true;
        check(SetDongleVolumeCmd.For(board, muted: true) is null,
            "Multiple unselected USB boards must never receive a default-endpoint volume change.");
        volume.Update(30, true);
        volume.BeginInteraction();
        volume.Request(42);
        volume.RetireRoute();
        volume.Update(25, true);
        volume.RetireRoute();
        check(!volume.Request(80) && volume.Requested is null && volume.Displayed == 25,
            "A refused write followed by a connection change must not continue a drag on the new endpoint.");
        volume.EndInteraction();
        check(volume.Request(26) && volume.Displayed == 26, "After release a new gesture must work.");
        volume.Update(20, true);
        volume.BeginInteraction();
        volume.Request(40);
        volume.Request(70);
        volume.Update(40, true);
        check(volume.Displayed == 70, "A delayed volume reply must not pull an active drag backwards.");
        volume.Update(70, true);
        check(volume.Requested == 70, "A matching intermediate reply must not release an active gesture.");
        volume.Update(40, true);
        volume.EndInteraction();
        check(volume.Displayed == 70 && volume.Requested == 70, "Release must retain the final value until confirmed.");
        volume.Update(70, true);
        check(volume.Requested is null && volume.Displayed == 70, "The final report releases the local edit.");
        volume.Update(65, true);
        check(volume.Displayed == 65, "Volume changes elsewhere must appear after the edit settles.");
        volume.BeginInteraction();
        volume.Request(70);
        volume.Update(69, true);
        check(volume.Displayed == 70, "Rounding must not interrupt a drag.");
        volume.EndInteraction();
        check(volume.Displayed == 69 && volume.Requested is null, "A rounded readback settles the gesture.");
        volume.Request(70);
        volume.Update(69, true);
        check(volume.Requested is null, "A repeated rounded readback also settles a keyboard edit.");
        volume.Update(55, true);
        check(volume.Displayed == 55, "A stem edit follows a rounded volume reply immediately.");
        volume.Request(70);
        volume.Update(65, true);
        check(volume.Displayed == 65 && volume.Requested is null, "A changed endpoint level supersedes an unconfirmed edit.");
        volume.Request(80);
        volume.Update(65, true);
        check(volume.Displayed == 80, "Keyboard and automation edits also survive delayed reports.");
        volume.Cancel();
        check(volume.Displayed == 65 && !volume.Interacting, "A timeout or failed send restores the last reported volume.");
        volume.BeginInteraction();
        volume.Request(0);
        volume.Update(0, true);
        volume.EndInteraction();
        check(volume.Displayed == 0 && volume.Requested is null, "Zero volume can be confirmed before release.");
        volume.BeginInteraction();
        volume.Request(100);
        volume.Update(30, false);
        check(volume.Displayed == 30 && volume.Requested is null && !volume.Interacting,
            "Disconnect must discard the gesture instead of replaying it after reconnect.");

        volume.Update(30, true, owned: true);
        check(!volume.Request(90), "Reconnect must not carry a drag across the offline interval.");
        volume.EndInteraction();
        volume.BeginInteraction();
        volume.Request(80);
        volume.Update(30, true, owned: null);
        check(volume.Displayed == 80, "Unknown ownership alone must not interrupt a drag.");
        volume.Update(30, true, owned: false);
        check(!volume.Request(90) && volume.Displayed == 30, "A handoff retires the drag even if the endpoint level is unchanged.");
        volume.EndInteraction();
        check(volume.Request(40), "A new gesture may explicitly adjust the idle PC endpoint.");
        volume.Update(30, true, owned: true);
        check(volume.Requested is null && volume.Displayed == 30, "Returning PC audio must not revive the idle edit.");

        var normal = TrayMenuLayout.Fit(1900, 1030, 260, 440, 0, 0, 1920, 1040);
        check(normal == (1660, 590, 260, 440), "A normal tray menu retains its position above the tray.");
        var tall = TrayMenuLayout.Fit(1900, 1000, 780, 1500, 0, 0, 1920, 1040);
        check(tall == (1140, 0, 780, 1040), "A scaled menu taller than the monitor needs a bounded scroll viewport.");
        var leftMonitor = TrayMenuLayout.Fit(-10, 830, 260, 440, -1920, -200, 1920, 1040);
        check(leftMonitor == (-260, 390, 260, 440), "A monitor with negative coordinates must use its own work area.");
        var narrow = TrayMenuLayout.Fit(-1800, -150, 260, 500, -1920, -200, 200, 300);
        check(narrow == (-1920, -200, 200, 300), "Oversized menus must stay inside both work-area axes.");
        CheckTrayIcon(check);
        Console.WriteLine("Volume edit, tray icon and viewport checks passed.");
    }

    private static void CheckTrayIcon(Action<bool, string> check)
    {
        using var ico = new BinaryReader(typeof(UiInteractionChecks).Assembly.GetManifestResourceStream("app.ico")!);
        check(ico.ReadUInt16() == 0 && ico.ReadUInt16() == 1, "The executable and tray share a Windows icon.");
        int count = ico.ReadUInt16();
        var frames = new List<int>();
        for (int i = 0; i < count; ++i)
        {
            ico.BaseStream.Position = 6 + i * 16;
            int width = ico.ReadByte();
            check(ico.ReadByte() == width, "The application icon must use square frames.");
            frames.Add(width == 0 ? 256 : width);
        }
        check(frames.Contains(256), "Keep a high-resolution icon for the Windows shell.");
        foreach (int pixels in new[] { 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 80, 128, 256 })
        {
            check(TrayIconLayout.SourcePixels(pixels) == frames.Where(frame => frame >= pixels).Min(),
                "The tray must use an exact or larger frame at fractional display scales.");
            foreach (float width in new[] { 30f, 104f, 170f })
            {
                var ink = new System.Drawing.RectangleF(9, 20, width, 70);
                var (scale, x, y) = TrayIconLayout.Fit(pixels, ink);
                check(scale > 0 && ink.Width * scale < pixels && ink.Height * scale < pixels &&
                    Math.Abs((ink.Left + ink.Right) * scale + 2 * x - pixels) < 0.001f &&
                    Math.Abs((ink.Top + ink.Bottom) * scale + 2 * y - pixels) < 0.001f,
                    "One to three battery digits must fit and stay centered despite font bearings.");
            }
        }
    }
}
