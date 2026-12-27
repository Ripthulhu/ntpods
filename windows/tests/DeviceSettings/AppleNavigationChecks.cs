using System.Text.RegularExpressions;
using System.Xml.Linq;
using NTPods.WinUI.Controls;

internal static class AppleNavigationChecks
{
    public static void Run(Action<bool, string> check)
    {
        var repository = new DirectoryInfo(AppContext.BaseDirectory);
        while (repository is not null && !File.Exists(Path.Combine(repository.FullName, "windows", "device-models.json")))
            repository = repository.Parent;
        if (repository is null) throw new InvalidOperationException("Cannot locate the device UI sources.");
        string ui = Path.Combine(repository.FullName, "windows", "winui", "NTPods.WinUI");
        var page = XDocument.Load(Path.Combine(ui, "Pages", "DevicePage.xaml"));
        XNamespace x = "http://schemas.microsoft.com/winfx/2006/xaml";
        var named = page.Descendants().Where(e => e.Attribute(x + "Name") is not null).ToArray();
        check(named.Select(e => (string)e.Attribute(x + "Name")!).Distinct().Count() == named.Length,
            "Device navigation must keep one instance of each named control.");
        var source = File.ReadAllText(Path.Combine(ui, "Pages", "DevicePage.xaml.cs"));
        var window = File.ReadAllText(Path.Combine(ui, "MainWindow.xaml.cs"));
        check(window.Contains("VirtualKey.Left, Modifiers = VirtualKeyModifiers.Menu, ScopeOwner = SettingsView") &&
            window.Contains("VirtualKey.GoBack, ScopeOwner = SettingsView"),
            "The Settings Back shortcuts must be scoped to Settings so they cannot intercept device navigation.");
        var appSettings = XDocument.Load(Path.Combine(ui, "Pages", "SettingsPage.xaml"));
        check((string?)appSettings.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "SerialText").Attribute("Visibility") == "Collapsed" &&
            named.Single(e => (string?)e.Attribute(x + "Name") == "RevealSerialButton").Name.LocalName == "ToggleButton" &&
            named.Single(e => (string?)e.Attribute(x + "Name") == "AboutSerial").Attribute("AutomationProperties.Name") != null,
            "Serial numbers start hidden from assistive technology and About exposes both the toggle state and field label.");
        foreach (var host in new[] { "DeviceBody", "DetailSections", "ProtectionHost", "OffListeningHost" })
            check((string?)named.Single(e => (string?)e.Attribute(x + "Name") == host).Attribute("IsTabStop") == "False",
                $"{host} must leave keyboard focus to its controls.");
        foreach (var side in new[] { "Left", "Right" })
        {
            var value = named.Single(e => (string?)e.Attribute(x + "Name") == side + "HoldValue");
            check((string?)value.Attribute("TextWrapping") == "Wrap" && (int?)value.Attribute("MaxWidth") is > 0 and <= 156 &&
                source.Contains($"AutomationProperties.SetHelpText({side}HoldButton, {side}HoldValue.Text)"),
                "Both hold actions must fit narrow rows and be available to assistive technology.");
        }
        var phone = XDocument.Load(Path.Combine(ui, "Controls", "CompanionSetupCard.xaml"));
        check(!page.Descendants().Attributes().Any(a => a.Value.Contains("CompanionSetup") ||
            a.Value.Contains("PhoneConnection")) && appSettings.Descendants().Count(e =>
                e.Name.LocalName == "CompanionSetupCard") == 1,
            "Phone link management belongs only in app settings.");
        check((string?)phone.Root?.Attribute("Visibility") == "Collapsed" &&
            (string?)phone.Descendants().Single(e => e.Name.LocalName == "Button").Attribute("Click") == "Forget_Click",
            "Start hidden and allow only removal of a saved phone link.");
        var routes = Regex.Matches(source, "\\[\"([^\"]+)\"\\] = ").Select(m => m.Groups[1].Value).ToHashSet();
        foreach (var route in routes)
            check(SelectedDevicePresentation.DetailAvailable(route, true, true, true) &&
                !SelectedDevicePresentation.DetailAvailable(route, false, true, true),
                $"An open {route} page must close when its navigation row disappears.");
        check(!SelectedDevicePresentation.DetailAvailable("left", true, false, true) &&
            !SelectedDevicePresentation.DetailAvailable("right", true, false, true) &&
            !SelectedDevicePresentation.DetailAvailable("transparency", true, true, false) &&
            SelectedDevicePresentation.DetailAvailable("about", true, false, false) &&
            source.Contains("SelectedDevicePresentation.DetailAvailable(_page, origin?.Visibility") &&
            source.Contains("DeviceSettingsCard.ShowHoldSide(_page == \"right\")"),
            "Recheck the active group and required hold pickers after reports change on the same pair.");
        foreach (var button in page.Descendants().Where(e => e.Name.LocalName == "Button" && e.Attribute("Tag") is not null))
        {
            check((string)button.Attribute("Tag")! == "rename" || routes.Contains((string)button.Attribute("Tag")!),
                "Every device navigation row must have a destination.");
            check((string?)button.Attribute("Style") is "{StaticResource AppleNavigationButton}" or "{StaticResource AppleGroupedNavigationButton}",
                "Device navigation must use the filled Apple list appearance.");
        }
        var sections = named.Single(e => (string?)e.Attribute(x + "Name") == "DeviceSections");
        check((string?)sections.Elements().First().Attribute(x + "Name") == "NameButton",
            "Name must be the first settings row after the compact battery hero.");
        var triplePress = named.Single(e => (string?)e.Attribute(x + "Name") == "StemShortcuts");
        check(triplePress.Parent == sections &&
            triplePress.ElementsBeforeSelf().Any(e => (string?)e.Attribute(x + "Name") == "PressHoldGroup") &&
            triplePress.ElementsAfterSelf().Any(e => (string?)e.Attribute(x + "Name") == "CallControlsButton"),
            "Triple Press belongs on the main device page between Press and Hold and Call Controls.");
        var shortcuts = XDocument.Load(Path.Combine(ui, "Controls", "StemShortcutCard.xaml"));
        foreach (var side in new[] { "Left", "Right" })
        {
            var picker = shortcuts.Descendants().Single(e => (string?)e.Attribute(x + "Name") == side + "StemAction");
            check((string?)picker.Attribute("SelectionChanged") == "StemAction_Changed" &&
                ((string?)picker.Attribute("AutomationProperties.Name"))?.Contains($"[Stem_{side}]") == true &&
                picker.Descendants().Attributes("Text").Select(a => a.Value).SequenceEqual(
                    new[] { "Stem_Previous", "Apple_HearingAid", "FeatureCaSwitch_Header" }.Select(key =>
                        $"{{Binding [{key}], Source={{StaticResource Loc}}}}")),
                "Each triple-press picker needs a distinct accessible name and the three actions in wire order.");
        }
        XElement Named(string name) => named.Single(e => (string?)e.Attribute(x + "Name") == name);
        string[] mainOrder = ["HealthSections", "NoiseControlCard", "PressHoldGroup", "StemShortcuts",
            "CallControlsButton", "AudioSection", "VolumeCard", "ConnectionSection", "CompanionCard",
            "MicrophoneButton", "MicCard", "FindSection", "AccessibilityButton", "AboutButton"];
        check(sections.Descendants().Select(e => (string?)e.Attribute(x + "Name"))
            .Where(name => mainOrder.Contains(name)).SequenceEqual(mainOrder),
            "Audio, connections, microphone and Find belong in the device flow before Accessibility and About.");
        foreach (var (group, controls) in new (string, string[])[]
        {
            ("AudioRows", ["HeadTrackingButton", "GameModeHost", "FeaturesCard", "EqualizerButton", "PlaybackButton"]),
            ("ConnectionRows", ["EarDetectionRows", "AutoPauseHost", "MultipointButton"]),
            ("FindRows", ["FinderButton", "CaseButton"]),
            ("AboutRows", ["HardwareButton", "AboutButton"])
        })
        {
            var children = Named(group).Elements().ToArray();
            check(children.Length == controls.Length * 2 - 1 &&
                children.Where((_, i) => i % 2 == 0).SequenceEqual(controls.Select(Named)) &&
                children.Where((_, i) => i % 2 != 0).All(e => (string?)e.Attribute("Style") == "{StaticResource InsetDivider}") &&
                source.Contains($"UpdateDividers({group})"),
                $"{group} must hide dividers with unsupported rows and retain keyboard order.");
        }
        check(Named("OneBudGroup").Descendants().Any(e => (string?)e.Attribute("Style") == "{StaticResource SectionTitle}"),
            "The Listening Mode heading must hide along with the one-bud setting.");
        var body = named.Single(e => (string?)e.Attribute(x + "Name") == "DeviceBody");
        var dongle = named.Single(e => (string?)e.Attribute(x + "Name") == "DongleCard");
        check((string?)body.Attribute("Visibility") == "Collapsed" &&
            (string?)body.Parent?.Attribute(x + "Name") == "MainSections" &&
            body.ElementsAfterSelf().Contains(dongle),
            "The dongle picker must remain reachable after the device settings collapse for an unselected receiver.");
        foreach (var (screen, group, reveal) in new[] {
            (page, "AboutSerialGroup", "RevealSerialButton"), (appSettings, "SerialRow", "RevealInfo") })
        {
            var row = screen.Descendants().Single(e => (string?)e.Attribute(x + "Name") == group);
            check((string?)row.Attribute("Visibility") == "Collapsed" &&
                row.Descendants().Any(e => (string?)e.Attribute(x + "Name") == reveal),
                "Serial number actions must start hidden until the selected device supplies a serial number.");
        }
        foreach (string control in new[] { "HearingProtectionButton", "HearingAidButton", "LeftHoldButton", "RightHoldButton" })
            check(named.Single(e => (string?)e.Attribute(x + "Name") == control).Ancestors()
                .Any(e => e.Name.LocalName == "Border" && (string?)e.Attribute("Style") == "{StaticResource Card}"),
                "Hearing Health and Press and Hold rows must share filled inset groups.");
        check((string?)named.Single(e => (string?)e.Attribute(x + "Name") == "SubpageNavigation").Attribute("Height") == "64" &&
            (string?)named.Single(e => (string?)e.Attribute(x + "Name") == "SubpageBackButton").Attribute("Style") == "{StaticResource CircleButton}",
            "Subpages must retain the Apple scaffold height and round Back target.");
        foreach (var (control, destination) in new[]
        {
            ("AccommodationsButton", "AccessibilityPage"), ("AccommodationsCard", "AccommodationsPage"),
            ("TransparencyCard", "TransparencyPage"), ("MicCard", "DeviceSections"),
            ("DeviceSettingsCard", "PlaybackPage"), ("HearingAidCard", "HearingPage"),
            ("En352Rows", "ProtectionPage"), ("ChargeToFullButton", "OptimizedGroup"),
            ("ChargeToFullError", "ChargeToFullRow"),
            ("HardwareDiagnosticsCard", "HardwarePage"), ("HeartRateCard", "HeartRatePage"),
            ("HeadTrackingCard", "HeadTrackingPage"), ("NearbyFinderCard", "FinderPage"),
            ("NearbyCaseCard", "CasePage"), ("MultipointCard", "MultipointPage"), ("EqualizerCard", "EqualizerPage")
        })
        {
            var element = named.Single(e => (string?)e.Attribute(x + "Name") == control);
            check(element.Ancestors().Any(e => (string?)e.Attribute(x + "Name") == destination),
                "Existing controls must remain reachable in the intended Apple submenu.");
        }
        var settings = XDocument.Load(Path.Combine(ui, "Controls", "DeviceSettingsCard.xaml"));
        var protection = settings.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "LoudSoundReductionRow");
        string protectionOwner = (string?)protection.Parent?.Attribute(x + "Name") ?? "";
        var settingsSource = File.ReadAllText(Path.Combine(ui, "Controls", "DeviceSettingsCard.xaml.cs"));
        check(source.Contains("DeviceSettingsCard.PlaceQuickControls(GameModeHost, AutoPauseHost)") &&
            settingsSource.Contains("SettingsRows.Children.Remove(PlaybackGameModeRow)") &&
            settingsSource.Contains("SettingsRows.Children.Remove(AutoPauseRow)") &&
            settings.Descendants().Count(e => (string?)e.Attribute("Toggled") == "PlaybackGameMode_Toggled") == 1 &&
            settings.Descendants().Count(e => (string?)e.Attribute("Toggled") == "AutoPause_Toggled") == 1,
            "Direct Game Mode and Automatic pause must reuse the controls that own their pending writes.");
        foreach (string input in new[] { "PlaybackPicker", "PlaybackGameTargetPicker", "PlaybackQualityPicker", "PlaybackKbps" })
            check(settings.Descendants().Single(e => (string?)e.Attribute(x + "Name") == input)
                .Ancestors().All(e => e.Name.LocalName != "Expander"),
                "Advanced Audio must open directly to playback settings.");
        foreach (var card in new[] { "HeartRate", "HearingAid", "Equalizer", "NearbyCase", "Multipoint", "HardwareDiagnostics" })
        {
            var detail = XDocument.Load(Path.Combine(ui, "Controls", card + "Card.xaml"));
            check(!detail.Root!.Elements().Any(e => e.Name.LocalName == "Expander"),
                $"{card} must show its controls on the first click.");
        }
        var hearing = XDocument.Load(Path.Combine(ui, "Controls", "HearingAidCard.xaml"));
        var tuning = hearing.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "AmpSlider");
        var thresholds = hearing.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "AudiogramGrid");
        check(XNode.DocumentOrderComparer.Compare(tuning, thresholds) < 0 &&
            !tuning.Ancestors().Contains(thresholds.Ancestors().First(e => e.Name.LocalName == "Border")) &&
            thresholds.ElementsAfterSelf().Any(e => (string?)e.Attribute("Click") == "ApplyAudiogram_Click"),
            "Live adjustments must precede the separate, explicitly applied audiogram editor.");
        check(protectionOwner.Length > 0 && settingsSource.Contains($"{protectionOwner}.Children.Remove(LoudSoundReductionRow)") &&
            !settingsSource.Contains("LoudSoundReductionRow.Parent"),
            "Hearing Protection must detach from its declared container before an Expander creates its visual parent.");
        check(File.ReadAllText(Path.Combine(ui, "Controls", "AccommodationsCard.xaml.cs"))
            .Contains("TransparencyButton.IsEnabled = DeviceModels.Find(_snapshot.Model).CustomTransparency;"),
            "Supported USB and native models must both reach Custom Transparency.");
        var transparency = XDocument.Load(Path.Combine(ui, "Controls", "TransparencyCard.xaml"));
        check(transparency.Descendants().Count(e => e.Name.LocalName == "Slider") == 5,
            "Transparency must expose the five captured sliders without adding arbitrary curve editors.");
        check(!transparency.Descendants().Any(e => e.Name.LocalName == "Expander"),
            "Transparency is a dedicated screen and must not add a redundant expander.");
        var transparencyOptions = transparency.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "Options");
        check(transparencyOptions.Name.LocalName == "StackPanel" &&
            !transparencyOptions.Descendants().Any(e => e.Name.LocalName == "ContentControl"),
            "Transparency inputs must remain direct layout children without a focusable content wrapper hiding automation descendants.");
        var transparencySource = File.ReadAllText(Path.Combine(ui, "Controls", "TransparencyCard.xaml.cs"));
        foreach (string input in new[] { "EnableSwitch", "Amplification", "Balance", "Tone", "Ambient", "OwnVoice", "BoostSwitch" })
        {
            var control = transparencyOptions.Descendants().Single(e => (string?)e.Attribute(x + "Name") == input);
            check(control.Attribute("AutomationProperties.Name") is not null && (string?)control.Attribute("IsTabStop") != "False" &&
                (string?)control.Attribute("AutomationProperties.AccessibilityView") != "Raw" &&
                transparencySource.Contains(input + ".IsEnabled"),
                "Every Transparency input must have an accessible name, native tab access and its own availability guard.");
        }
        var app = XDocument.Load(Path.Combine(ui, "App.xaml"));
        var ctStyle = app.Descendants().Single(e => (string?)e.Attribute(x + "Key") == "TransparencySlider");
        foreach (string track in new[] { "HorizontalTrackRect", "HorizontalDecreaseRect" })
        {
            var rectangle = ctStyle.Descendants().Single(e => (string?)e.Attribute(x + "Name") == track);
            check((string?)rectangle.Attribute("Height") == "6" && (string?)rectangle.Attribute("MaxHeight") == "6" &&
                (string?)rectangle.Attribute("VerticalAlignment") == "Center" &&
                (string?)rectangle.Attribute("RadiusX") == "3" && (string?)rectangle.Attribute("RadiusY") == "3",
                "Native slider layout must not enlarge the six-DIP CT track or flatten its rounded caps.");
        }
        var thumbStyle = app.Descendants().Single(e => (string?)e.Attribute(x + "Key") == "TransparencySliderThumbStyle");
        var thumbRoot = thumbStyle.Descendants().Single(e => e.Name.LocalName == "ControlTemplate").Elements().Single();
        check(thumbRoot.Name.LocalName == "Grid" && (string?)thumbRoot.Attribute("Background") == "Transparent" &&
            (string?)thumbRoot.Attribute("IsHitTestVisible") != "False",
            "The native Thumb template must retain a hit-testable root so drag capture and pressed glass can activate.");
        check(ctStyle.Descendants().Any(e => (string?)e.Attribute(x + "Name") == "HorizontalThumb" &&
            (string?)e.Attribute("Width") == "40" && (string?)e.Attribute("Height") == "24") &&
            transparencyOptions.Descendants().Where(e => e.Name.LocalName == "Slider").All(e =>
                (string?)e.Attribute("Style") == "{StaticResource TransparencySlider}" && e.Ancestors().Any(parent =>
                    parent.Name.LocalName == "Border" && (string?)parent.Attribute("Padding") == "24,16")),
            "The CT-specific native slider must retain a 40-by-24 thumb and padded groups.");
        check(transparencyOptions.Descendants().Where(e => e.Name.LocalName == "Slider").All(slider =>
            slider.Parent!.Elements().Single(e => e.Name.LocalName == "TextBlock").Attribute("Margin")?.Value == "0,0,0,8"),
            "Each CT caption must keep clear of the rounded corner with an eight-DIP gap before its track.");
        foreach (double width in new[] { 220d, 320, 576 })
        foreach (double fraction in new[] { 0d, .5, 1 })
        foreach (double progress in new[] { 0d, .5, 1 })
        {
            double inset = TransparencySliderMetrics.CardInset + TransparencySliderMetrics.SliderMargin;
            double travel = width - 2 * inset - TransparencySliderMetrics.Width;
            double center = inset + TransparencySliderMetrics.Width / 2 + fraction * travel;
            double half = TransparencySliderMetrics.Width * TransparencySliderMetrics.Scale(progress) / 2;
            check(center - half >= 24 && center + half <= width - 24,
                "The entire pressed glass thumb must stay inside the 24-DIP card inset at both endpoints.");
        }
        var accommodations = XDocument.Load(Path.Combine(ui, "Controls", "AccommodationsCard.xaml"));
        var cardSource = File.ReadAllText(Path.Combine(ui, "Controls", "AccommodationsCard.xaml.cs"));
        int callback = cardSource.IndexOf("void ApplyResult(", StringComparison.Ordinal);
        int dispatch = cardSource.IndexOf("DispatcherQueue.TryEnqueue", callback, StringComparison.Ordinal);
        check(dispatch > callback && cardSource.IndexOf("IsLoaded", callback, StringComparison.Ordinal) > dispatch,
            "The pipe reader must dispatch the result to the UI thread before checking whether the card is loaded.");
        var optimization = accommodations.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "OptimizationSlider");
        check((string?)optimization.Attribute("Minimum") == "0" && (string?)optimization.Attribute("Maximum") == "2" &&
            (string?)optimization.Attribute("StepFrequency") == "1", "Optimization must have exactly three fixed choices.");
        check((string?)optimization.Attribute("Style") == "{StaticResource TransparencySlider}" &&
            optimization.Ancestors().Any(e => e.Name.LocalName == "Border" && (string?)e.Attribute("Padding") == "24,16"),
            "Optimization uses the shared inset track and keeps the pressed thumb clear of card edges.");
        check(!accommodations.Descendants().Any(e => ((string?)e.Attribute(x + "Name")) is "CustomizeAudio" or "PlaySample"),
            "Unverified setup and sample actions must not appear as working controls.");
        check(accommodations.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "TuningPicker")
            .Elements().Count(e => e.Name.LocalName == "RadioButton") == 4,
            "Audio tuning must expose Audiogram and the three stock choices together.");
        var tuningRows = accommodations.Descendants().Where(e => e.Name.LocalName == "RadioButton").ToArray();
        check(tuningRows.All(e => (string?)e.Attribute("Width") == "{Binding ActualWidth, ElementName=TuningPicker}") &&
            tuningRows.Take(3).All(e => (string?)e.Attribute("BorderThickness") == "0,0,0,1") &&
            (string?)tuningRows[3].Attribute("BorderThickness") == "0",
            "Tuning rows must span their group with dividers only between choices.");
        var choiceTemplate = app.Descendants().Single(e => (string?)e.Attribute(x + "Key") == "AppleChoiceRow");
        check(choiceTemplate.Descendants().Any(e => e.Name.LocalName == "ContentPresenter" &&
            (string?)e.Attribute("HorizontalContentAlignment") == "{TemplateBinding HorizontalContentAlignment}") &&
            choiceTemplate.Descendants().Any(e => e.Name.LocalName == "Border" &&
                (string?)e.Attribute("Grid.ColumnSpan") == "2" &&
                (string?)e.Attribute("BorderThickness") == "{TemplateBinding BorderThickness}"),
            "Choice dividers must span the label and checkmark columns instead of sizing to the label.");
        var modes = XDocument.Load(Path.Combine(ui, "Controls", "NoiseControlCard.xaml"));
        check(new[] { "OffIcon", "TransparencyIcon", "AdaptiveIcon", "AncIcon" }.All(name =>
            (string?)modes.Descendants().Single(e => (string?)e.Attribute(x + "Name") == name).Attribute("Foreground") ==
                "{ThemeResource AppleSecondaryBrush}"),
            "Unselected listening icons must use an explicit contrasting foreground in both themes.");
        foreach (string theme in new[] { "Light", "Dark" })
        {
            var palette = app.Descendants().Single(e => (string?)e.Attribute(x + "Key") == theme);
            double foreground = Luminance((string)palette.Elements().Single(e => (string?)e.Attribute(x + "Key") == "AppleSecondaryBrush").Attribute("Color")!);
            double background = Luminance((string)palette.Elements().Single(e => (string?)e.Attribute(x + "Key") == "AppleTrackBrush").Attribute("Color")!);
            check((Math.Max(foreground, background) + .05) / (Math.Min(foreground, background) + .05) >= 3,
                "Unselected listening icons must retain at least 3:1 contrast against their rail.");
        }
        var iconSource = File.ReadAllText(Path.Combine(ui, "Controls", "ListeningModeIcon.cs"));
        check(iconSource.Contains("ActualThemeChanged += (_, _) => { _rendered = null; ObserveForeground(); }") &&
            !iconSource.Contains("ActualThemeChanged += (_, _) => LoadSource()"),
            "Changing theme must redraw cached listening artwork without reloading it during a gesture.");
        var battery = XDocument.Load(Path.Combine(ui, "Controls", "BatteryCard.xaml"));
        var island = XDocument.Load(Path.Combine(ui, "Popup", "IslandView.xaml"));
        var pairingCard = XDocument.Load(Path.Combine(ui, "Popup", "ConnectPromptView.xaml"));
        foreach (var panel in new[] { island, battery, pairingCard })
        {
            var gauges = panel.Descendants().Where(e => e.Name.LocalName == "BatteryRing").ToArray();
            check(gauges.Length == 3 && gauges.All(e => e.Attribute("Foreground") != null &&
                e.Attribute("Track") != null && e.Attribute("Width") != null &&
                (string?)e.Attribute("Width") == (string?)e.Attribute("Height")),
                $"Battery readouts in {panel.Root?.Attribute(x + "Class")} need square vector gauges with a visible track.");
        }
        int iconHeight = (int)island.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "DeviceImage").Attribute("Height")!;
        foreach (string art in Directory.EnumerateFiles(Path.Combine(ui, "Assets"), "airpods_*_buds.png"))
        {
            Span<byte> header = new byte[24];
            using var png = File.OpenRead(art);
            png.ReadExactly(header);
            check(System.Buffers.Binary.BinaryPrimitives.ReadInt32BigEndian(header[20..]) >= 4 * iconHeight,
                $"{Path.GetFileName(art)} must cover the Dynamic Island slot at 400% scaling.");
        }
        check((string?)battery.Descendants().Single(e => (string?)e.Attribute(x + "Name") == "BatteryLayout").Attribute("MaxWidth") == "350" &&
            new[] { "LeftArtwork", "RightArtwork", "LeftCell", "RightCell", "CaseCell" }.All(name =>
                battery.Descendants().Any(e => (string?)e.Attribute(x + "Name") == name)),
            "The compact two-column hero must retain independent artwork and battery readings.");
        var transparencyRow = accommodations.Descendants().Single(e => (string?)e.Attribute("Click") == "Transparency_Click");
        string? rowName = (string?)transparencyRow.Attribute(x + "Name");
        check(transparencyRow.Name.LocalName == "Button" && !string.IsNullOrEmpty(rowName) &&
            source.Contains($"AccommodationsCard.FindName(\"{rowName}\")") &&
            (string?)transparencyRow.Attribute("IsTabStop") != "False",
            "Back from Transparency must be able to refocus the navigation row inside Headphone Accommodations.");
        Console.WriteLine("Apple device navigation reachability checks passed.");
    }

    private static double Luminance(string color)
    {
        int rgb = Convert.ToInt32(color[^6..], 16);
        double Channel(int shift)
        {
            double value = ((rgb >> shift) & 255) / 255d;
            return value <= .04045 ? value / 12.92 : Math.Pow((value + .055) / 1.055, 2.4);
        }
        return .2126 * Channel(16) + .7152 * Channel(8) + .0722 * Channel(0);
    }
}
