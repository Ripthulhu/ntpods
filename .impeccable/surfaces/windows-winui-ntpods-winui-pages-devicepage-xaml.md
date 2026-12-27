---
version: 1
slug: "windows-winui-ntpods-winui-pages-devicepage-xaml"
primary_target: "windows/winui/NTPods.WinUI/Pages/DevicePage.xaml"
related_targets: ["windows/winui/NTPods.WinUI/MainWindow.xaml","windows/winui/NTPods.WinUI/Pages/SettingsPage.xaml"]
---

# Device settings

Mode: Operate. Native WinUI main window, device page and app settings.

## Layout

The visual authority is LibrePods' Apple `StyledScaffold`, `StyledList`,
`StyledListItem`, `StyledSwitch`, `BatteryView` and Apple settings screens.
Use their bundled Roboto Flex face, centered 22-DIP bold title, 48-DIP round
navigation/actions, filled 28-DIP inset groups and 58-DIP list rows. Keep 16-DIP
side insets and section gaps in a centered 608-DIP maximum outer column.
Subpage bars are 64 DIP high; the main header reserves connection status below
the title. Preserve native Windows input, keyboard, focus and automation behavior.

Cap the hero at 350 DIP: grouped buds on the left, case on the right, and gauges
directly beneath their artwork. Preserve separate per-ear artwork wrappers,
percentages and freshness; near-equal readings must not be merged. Headphones use
one centered image and reading. Name follows the hero immediately and shows its
actual value plus chevron. Group Hearing Health and Press and Hold rows within
filled cards with inset dividers. Standalone navigation rows use the same filled
appearance. The listening rail remains outside any group and retains its glass.

After Name, show Hearing Health, Listening Mode, Heart Rate, Press and Hold,
Triple Press and Call Controls. Group spatial settings, Game Mode with its saved
target, Personalized Volume, Conversation Awareness, Volume while speaking,
Equalizer and Advanced Audio in one list. Follow Audio with Windows volume on
native pairs. Connection includes detection, auto-connect, pause on removal
and Shared with. Keep microphone side and the Windows microphone expander
adjacent, followed by sleep, charging, Find, Accessibility, Off Listening Mode,
Hardware checks and About. Hide empty groups and orphaned dividers.

Use one instance of each control and retain pending writes and cleanup.
Show detail pages directly under the centered title. Back restores the
originating control and scroll offset at each level of navigation.
Keep app settings in the header menu.

The scroll area spans the window, including its margins. Keep the scrollbar at
the window edge. Reserve the main status/action row so Connect or Repair cannot
shift the title or body. Keep Connect available for a control-only connection
until its audio output is ready. Settings labels wrap; titles and names trim.

Show EN 352 Protection when the selected Pro 3 pair reports it. Over USB
on Pro 2 and Pro 3, show Refresh until Loud Sound Reduction has a current
reading. Disable read-only values and wait for confirmed changes.
Place Charge to Full Now inside Optimized Charge Limit for eligible native
sessions. Display the requested end time separately from actual battery readings.

Supported unreported preferences allow an explicit choice. Automatic ear detection
always uses the standard switch, including when showing the user's saved choice.
Show Connect to this PC automatically directly below it only for a supported
native pair with a current Smart Routing report. Explain that Windows can still reconnect.
Show case sounds and volume only for valid current readings. Put left and right
triple presses in Stems, separate bud and case meters in Find and verified
firmware downloads in About. Keep Hearing Aid requests reversible.
Keep sent choices separate from device reports in tooltips and accessible
help. Send paired hold actions only when both choices are valid. Saved choices stay with their pair
and never send automatically when loaded.

Read supported settings automatically on connection. Reserve Apply for audiogram
thresholds. Coalesce live gestures with one write in flight and retain the latest
valid choice for the next write. Numeric edits commit only complete, valid values.
Preserve untouched settings from the current pair's confirmed profile; retire
queued edits on failure, a changed pair or connection. Loading a report never writes it.

Reuse Hearing Aid, Headphone Accommodations and Hardware checks through their
subpages for USB dongles. Prefer a connected native session; otherwise use the dongle's own
reported model and session, without exposing unrelated native controls. Changing
the USB target clears drafts and confirmations. Keep the experimental opt-in.

The existing dongle group owns the native board picker. Show it for multiple
boards or a missing selected board, retaining selection by serial across USB
re-enumeration. Keep the group visible for control-only attachment. AirPods link,
control readiness and USB audio availability are separate from route ownership.
Codec/profile edits require idle audio; Game Mode stays live. Reuse the shared
insets, text, native focus and wrapping labels without adding a takeover action
until firmware supplies a guarded request and confirmed ownership readback.

## Headphone Accommodations

Keep the shared path Accessibility → Headphone Accommodations → Transparency.
Follow the shared Apple page and captured controls: master, Audio tuning
choice group, fixed Slight / Moderate / Strong Optimization slider for stock choices, independent
Phone / Media switch rows and Transparency.
Put Audiogram before the three stock tunings, using the saved hearing profile as
its validated source without changing that profile. Hide Optimization for Audiogram.
Unknown curves stay Custom settings; never infer Audiogram or a level from them.
Remember destination choices per pair while off,
including across fresh sessions. Send user changes live. Show the last successful local
choice without a routine warning or reconnect, keeping it separate from device
readback. Fresh reports supersede it; a changed connection discards it.
Omit unverified Customize Audio and Play Sample actions.
On USB, show Equalizer only for a supported pair with a current EQ report.
Open directly to the sliders. Keep the preset label in sync with the displayed
bands and confirmation in accessibility help and tooltips. Use 12-DIP helper
text for the description, preset and band summary.

Transparency uses an independent master group, five independent slider groups
(Amplification, Balance, Tone, Ambient Noise Reduction and Own Voice Amplification),
then a Conversation Boost group. Do not wrap the subpage in another expander. Follow the verified PersonalAudio
conversion; preserve noncanonical custom gains and disable only combined sliders
that cannot represent them. Preserve untouched EQ and per-ear fields. Use live
edits, shared theme resources and native keyboard input.
Keep the five native Sliders and two switches exposed to automation and tab focus.
Transparency and Optimization share the 40-by-24-DIP glass thumb: white at rest, refracting on press, with
a directional rim and a restrained shadow. The five cards use 24-DIP horizontal
and 16-DIP vertical padding with an eight-DIP caption-to-track gap. Keep the full
1.5× pressed thumb inside that inset, with the native high-contrast fallback.
Optimization retains exactly three stops, with labels aligned beneath the track.

## Listening modes

Modes share one draggable glass capsule. Adaptive expands within the rail to
expose its continuous 0–100 strength range. Show Off according to the model and
Allow Off setting; hide it while Adaptive is expanded. Keep requested and
confirmed values separate, coalesce changes during dragging and send the final
value on release. Preserve the geometry and motion documented in DESIGN.md.

## Listen on

Show Phone connection only in App Settings for an existing link. Explain that
Unlink phone removes the link and this version cannot recreate it. Keep device
preferences and stem shortcuts available without linking. Reserve call controls
and Listen on for the matching linked pair.

The selected route supplies the main header and battery hero, including independent
reading ages. Header Connect uses the selected dongle's guarded request when
appropriate. Collapse dongle-specific controls and diagnostics together; show the
board picker when selection is ambiguous or missing. Label Bluetooth audio-source
pairing separately from linking LibrePods. Do not repeat ordinary batteries,
listening modes or reconnect actions inside the dongle group.

Place the compact card after Connection for a
linked phone matching the selected pair. Reuse `Card` and `QuietButton`:
12 DIP card padding, equal destination columns with an 8 DIP gap, and Phone and
This PC actions with native icons, wrapping 14-DIP labels and 48-DIP minimum
height. Keep both actions neutral; neither indicates the current audio owner.
Reserve a 20-DIP progress slot beside the title so transfer progress does not
shift the content. Animate it only during an active transfer. Routine pending,
busy and unavailable guidance belongs in tooltips and accessible help. Show an
unconfirmed switch once as an inline error.

Use companion-link readiness independently of PC audio ownership. Require the
selected pair and current session; disable actions during microphone use,
pending playback changes or a transfer. Clear pending requests on pair or session
changes and accept only matching results. After 80 seconds without a result,
request fresh status once before allowing another explicit choice. Never retry
the audio transfer automatically.

## State changes

Use the existing section and artwork transition helpers. Animate actual device
and visibility changes without restarting motion on every snapshot. Keep the
decoded image visible while replacement artwork loads, and keep cached readings
tied to the correct pair. Dim unavailable artwork independently of stale battery
values. Earbuds use three readouts; headphones use one centered readout.
Use the secondary theme brush at full opacity for stale USB battery text so
it remains readable in light, dark and Windows high-contrast appearances.

Pair AirPods is available in the header menu and empty state without the daemon.
Automatic pairing uses the bottom connection card with the advertised model or discovered name,
shared fallback artwork, Connect and close. It works from the tray and never
activates automatically. The card stays white with dark text and a blue Connect
button in light and dark appearance; high contrast uses Windows system colors.
The card uses the island's staged, interruptible motion
and reduced-motion preference. A lid-open report can show the card before the
pairing gesture. Connect shows the gesture while discovery finds a single AirPods
endpoint to pair automatically. Keep device lists out of this card. If several
AirPods are available, wait and ask the user to close the other cases. A Classic
invitation already identifies its displayed endpoint and can pair it directly.
Allow 60 seconds for discovery and pairing. Transient pairing failures keep the gesture visible.
Closing the case cancels and dismisses its lid invitation; reopening can show it again, even during dismissal. Keep unrelated Classic and reconnect cards independent.
Manual discovery remains available for renamed devices. Suppress duplicate lid
invitations and repeated Classic invitations. Pause expiry while interacting or
pairing. Pause background Classic scans while a card or dialog is open, but allow
its requested scan. Inhibit discovery during microphone capture and shutdown.

## Checks

Opening Find for a compatible case starts a foreground search using the selected
pair’s verified earbud identity. Keep Start and Stop available and respect Stop
until the next visit. Show separate verified signals, trends and last-heard ages
for the buds and case. Dim stale readings. Release the foreground search when
the view loses focus, hides, unloads, changes pairs or loses the daemon. Only a
matched case can be kept awake. Put the optional 24-hour switch, countdown and
battery cost together. Keep the switch available to turn off a saved preference
if the match becomes unavailable. Never connect audio or play sounds on opening.

Hardware checks use a collapsed expander and load saved data automatically. Show saved per-ear
results with neutral text and separate device timestamps from the time read.
Cached flags do not establish a current fault. Keep raw device data in secondary
details. Confirm sound-producing in-case requests before sending; show the next
physical action and each ear's new-result progress. Stop waiting only ends host
observation, so it must not claim to stop the firmware check.

Do not show a blanket missing-audiogram or Experimental warning over a validated
stored hearing profile. Missing-profile and failed-write handling must reflect
the actual state; retain backend editing and enrollment guards.
Keep Apply audiogram directly below the thresholds. Tuning changes use the
reported thresholds until the user applies a complete, valid audiogram.
Keep the loaded profile visible while waiting for the Media Assist report.
When Conversation Boost differs between ears, name the active side and offer
On or Off for both ears. Compare backups only against a confirmed profile for
the same pair and, over USB, the same board. Keep read-only Loud Sound
Reduction reports visible with the switch disabled.

Keep backend behavior, localization, themes and error handling intact. Visual
tests must use an isolated renderer and must not send commands to AirPods.
Compare light, dark, narrow, disconnected and unsupported-feature states. Include
switching pairs, long translated labels, stale readings and interrupted motion.
See docs/WINDOWS-VALIDATION.md for test results.

Reference: LibrePods rewrite commit `34076c85`, `android/imgs/settings-1.png`,
`settings-2.png` and `presentation/components/apple/NoiseControlSettings.kt`.
