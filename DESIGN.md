---
name: NTPods WinUI
description: Apple-style AirPods settings with native Windows controls.
colors:
  accent-light: "#0088FF"
  accent-dark: "#0091FF"
  toggle-light: "#34C759"
  toggle-dark: "#34C759"
  toggle-hover-light: "#30B851"
  toggle-hover-dark: "#34C759"
  toggle-pressed: "#248A3D"
  toggle-knob: "#FFFFFF"
  battery-light: "#35C759"
  battery-dark: "#2ED158"
  page-light: "#F2F2F7"
  page-dark: "#000000"
  group-light: "#FFFFFF"
  group-dark: "#1C1C1E"
  secondary-light: "#636366"
  secondary-dark: "#A1A1A6"
  divider-light: "#88888840"
  divider-dark: "#88888840"
  selected-light: "#FFFFFF"
  selected-dark: "#48484A"
  selected-text-light: "#000000"
  selected-text-dark: "#FFFFFF"
  track-light: "#E3E3E8"
  track-dark: "#1C1C1E"
  hover-light: "#E7E7EB"
  hover-dark: "#2C2C2E"
typography:
  page-title:
    fontSize: "22px"
    fontWeight: 800
  device-title:
    fontSize: "22px"
    fontWeight: 800
  section-title:
    fontSize: "14px"
    fontWeight: 600
  body:
    fontSize: "14px"
  status:
    fontSize: "12px"
  label:
    fontSize: "12px"
rounded:
  group: "28px"
  quiet-button: "18px"
  mode-button: "26px"
  mode-thumb: "27px"
  mode-track: "30px"
spacing:
  tight: "4px"
  compact: "8px"
  related: "12px"
  inset: "16px"
  group: "16px"
  section: "16px"
  settings-section: "16px"
  page-bottom: "32px"
components:
  group-light:
    backgroundColor: "{colors.group-light}"
    rounded: "{rounded.group}"
    padding: "16px"
  group-dark:
    backgroundColor: "{colors.group-dark}"
    rounded: "{rounded.group}"
    padding: "16px"
  setting-row:
    typography: "{typography.body}"
    padding: "15px 16px"
  setting-toggle:
    width: "64px"
  quiet-button:
    backgroundColor: "transparent"
    rounded: "{rounded.quiet-button}"
    padding: "8px 12px"
  listening-mode:
    backgroundColor: "transparent"
    rounded: "{rounded.mode-button}"
    height: "54px"
    padding: "0px"
  listening-track-light:
    backgroundColor: "{colors.track-light}"
    rounded: "{rounded.mode-track}"
    padding: "4px"
  listening-track-dark:
    backgroundColor: "{colors.track-dark}"
    rounded: "{rounded.mode-track}"
    padding: "4px"
---

# Design System: NTPods WinUI

## Overview

The device screens follow LibrePods' Apple screens and shared primitives: `AppleSettingsScreen`, `StyledScaffold`, `StyledList`, `StyledListItem`, `StyledSwitch` and `BatteryView`. Their filled inset groups, compact artwork, centered titles and typography are the visual authority. WinUI retains native input, focus, keyboard and automation behavior.

This record covers the main window, device page and app settings. `App.xaml` supplies the shared resources; the page and control XAML files supply the composition. The tray and island popup have separate layouts. All numeric lengths below are WinUI device-independent pixels (DIP), except the explicitly identified window pixel sizes. The portable frontmatter uses `px` to represent those logical lengths. Opaque XAML ARGB colors are written as equivalent CSS RGB hex values.

## Colors

Enabled switches use #34C759 in both appearances. Battery rings use #35C759 in light appearance and #2ED158 in dark appearance. Controls use the Apple source accents #0088FF and #0091FF.

The `page`, `group`, `track` and `selected` pairs define the surface layers. The `secondary` pair is for descriptions, status and metadata; `divider` separates rows. `hover` supplies expander and checked listening-button pointer states. Selected listening icons use `selected-text`.

Use the matching `Apple*` or `NTPodsAccentBrush` theme resource in XAML. Normal primary text and most standard control states inherit WinUI resources. High contrast replaces custom surface colors with Windows window, text, highlight and highlight-text resources; it does not use either fixed palette. Native controls use the same blue accent through the Windows accent shade resources.

## Typography

The app bundles the same Roboto Flex font as LibrePods. `AppleBodyFont` and the native content font resource use that file. Body text uses the 400 weight; centered scaffold titles use the 800 weight at 22 DIP. Windows provides shaping and fallback for missing glyphs. Keep the font's OFL notice with the payload.

Row labels and expander headings use 14 DIP at normal weight. Section captions use the 14-DIP semibold secondary role; helper copy, connection status, slider captions and battery readings use 12 DIP. Settings labels and descriptions wrap. Device names and scaffold titles use one line with ellipsis; the Name row retains the actual value separately.

## Layout

Keep the AirPods Dongle card below the shared settings. It stays reachable before
a pair is selected, when the device settings are hidden. The device header
reconnects the saved pair through the selected dongle.
Spatial audio uses the shared navigation row and a single inset action group.
When a bud needs calibration, name that side in the room’s playback status.
In the listening room, highlight each selected speaker. Ctrl-click toggles
individual channels, and the native speaker picker exposes the same selection.
Keep firmware counters behind the experimental settings preference.

Use native acrylic for the round Back and Settings buttons and the header
Connect action. A one-DIP rim catches light along the upper edge. Keep the two
dongle pairing actions in one group with independent hit targets. Show the pair
name once in the header. Keep appearance and local preferences in App Settings.
A 16-DIP fade at the top of each scrolling page softens content passing the
fixed header. High contrast removes the fade and uses system colors for glass
surfaces. Windows selects the solid material fallback when transparency is off.
Settings groups retain their filled backgrounds. Switch thumbs use acrylic
while pressed and sliders retain their existing lens behavior.
[Apple materials guidance](https://developer.apple.com/design/human-interface-guidelines/materials)


The device and app settings screens use a centered column with a maximum outer width of 608 DIP and 16-DIP side padding. Sections use 16-DIP gaps. The scroll area spans the window, including side margins, with its scrollbar at the edge. Body padding is 16 DIP above and 32 DIP below. These insets remain stable as the window narrows.

The scaffold has a centered 22-DIP title and 48-DIP round navigation or action buttons in symmetric side slots. Subpage bars are 64 DIP high. The main header reserves a 44-DIP connection-status row so showing Connect or Repair keeps the title and settings in place.

Navigation rows use filled 28-DIP groups, a 58-DIP minimum height and 16-DIP horizontal insets. The device name appears in the main header. Hearing Health and Press and Hold each share one filled group with inset dividers. Standalone navigation rows use the same fill and radius. Text and trailing values remain vertically centered; long labels can grow the row.

The battery hero is capped at 350 DIP. Bud artwork shares the left column and the case occupies the right, separated by 16 DIP. Independent left and right gauges sit below the buds and a third sits below the case. Stack the percentage and localized label beneath each ring so longer labels can wrap. Keep a present bud’s last reported percentage at full brightness while the selected pair’s audio and control links are up. The tray badge uses the lower of the current bud readings. Only fresh reports can indicate charging or nearby presence. Keep every reported percentage and freshness independent, including near-equal readings. Individual artwork wrappers preserve per-ear availability dimming. Headphones span the hero with one reading. Keep the device title in the header.

Filled groups have 16-DIP content insets, 28-DIP corners and no outer border. Repeated switch rows use a 58-DIP minimum height and a 12-DIP text/control gap. Switch tracks are 64 by 28 DIP with 39 by 24-DIP white knobs. Ordinary sliders use a six-DIP track and a white pill thumb; the listening-mode rail retains its separate glass control and motion. Standard inset dividers stop 16 DIP short of each side. Expanders use 16-DIP side padding and a 16-DIP header inset.

The window opens at 820 × 880 physical pixels. Its minimum outer size remains a 420 × 540 DIP client area plus window borders, capped at the monitor's work area.

## Device navigation

Keep the device page in listening order. Follow the battery hero with the listening rail and Windows volume. Group Playback and Spatial audio together with an inset divider and show the current codec and Game Mode status on Playback. Follow with audio features, equalizer, hearing health and the supported gesture, call and accessibility controls. Omit unsupported actions. Use the same names as LibrePods for shared settings.

Open settings in real subpages with a round Back action and centered scaffold title. Back, Alt+Left and the Go Back key restore the previous control and scroll position at each level. Changing boards or AirPods clears those positions. Show the microphone side on Microphone Mode when known. Hearing Health opens Hearing Protection or Hearing Aid. Audio keeps Personalized Volume and Conversation Awareness together and opens Equalizer. Accessibility contains Press Speed, Press and Hold Duration, Listening Mode options, Headphone Accommodations, Tone Volume, Volume Control and Volume Swipe Speed. Headphone Accommodations opens Transparency. Keep microphone, sensors, nearby tools and hardware checks below the listening controls. Reuse each control and preserve pending operations, device identity and cleanup when navigating.

Open Equalizer directly to its three sliders. On USB, show the row only after a supported pair reports its current EQ. Keep the Recommended sound or Custom EQ label in sync with the displayed bands while an edit is pending. Use 12-DIP helper text and put confirmation status in accessibility help and the tooltip.

Headphone Accommodations follows the shared Apple screen: master toggle, Audio tuning choices, independent Phone and Media switch rows and Transparency. Put Audiogram first, followed by Balanced Tone, Vocal Range and Brightness. Show the three fixed Optimization stops (Slight, Moderate, Strong) only for stock tunings. Audiogram uses the hearing profile saved on the selected AirPods and requires a complete validated source; it never rewrites that profile. Display received read-only flags and recognized selections while keeping editing disabled. Unmatched curves remain Custom settings, with no guessed Audiogram classification or Optimization value. Do not add Customize Audio or Play Sample until their decision flow and assets are verified. Send changes live and preserve unedited fields. Keep a successfully sent choice visible while awaiting a device report, without a routine warning or an automatic reconnect. Store requested choices separately from received values; fresh reports supersede them, and connection changes discard them. Remember Phone/Media choices per pair while the master is off; a fresh session must not reset them.

Transparency has an independent master group and five separate slider groups in order: Amplification, Balance, Tone, Ambient Noise Reduction and Own Voice Amplification, followed by a separate Conversation Boost group. The subpage has no redundant expander. Use the source-backed PersonalAudio conversion described in the protocol reference. Noncanonical per-ear gains remain visible but disable the combined gain controls; other adjustments preserve them. Preserve separate per-ear values and both EQ curves until the user edits the corresponding control. Read automatically on connection and send valid changes live, with one write in flight and the latest gesture retained until it can be sent. Transparency and Optimization share the inset glass slider style. Their slider groups use 24-DIP horizontal and 16-DIP vertical padding, with an eight-DIP caption-to-track gap. The enlarged pressed thumb stays within the horizontal inset. Its 40-by-24-DIP white resting thumb reveals a refracting lens, directional rim and restrained shadow during a press, using the existing AndroidLiquidGlass lens math and native rendering. Keep its keyboard and RangeValue automation exposed; availability gates each input directly, with no focusable content wrapper. See [the protocol reference](docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md) for verified layouts and limits.

## Selected dongle

The header, battery card, tray and connection popup all follow the selected
dongle. Keep each component's freshness separate. Retain the artwork for the
same board and AirPods across a reconnect. Only send commands for the current
session and control generation. Keep AirPods pairing and Bluetooth audio input
pairing distinct. Reveal the board picker when selection needs attention.

Keep the firmware updater in the AirPods Dongle group. Show the earbuds and
charging case as separate targets. Distinguish installed and staged versions,
and check the installed version again after reconnection.

## Elevation & Depth

The main groups use solid fills and tonal separation without shadows. The listening selector adds a refracting capsule with a fine directional rim and a soft, downward shadow. Its native fallback uses a solid fill and one-DIP divider-colored outline. Standard menus, tooltips and focus feedback retain their WinUI templates; the tray has its own XAML/acrylic window. The serial-number privacy cover uses a local acrylic brush; it is confined to that field.

## Shapes

Use the `group` radius for cards and expanders. An expanded group keeps rounded outer corners while joining its header and content without an internal corner. Quiet actions use the smaller `quiet-button` radius. Listening controls use the `mode-track`, `mode-thumb` and `mode-button` radii for the outer rail, moving selection and native mode hit targets respectively.

Groups have no outer border. Internal dividers are one DIP high. Battery gauges are 34 DIP circles, and the listening selector's icons fit within 28 DIP squares. `ListeningModeIcon` filters the original monochrome artwork at twice the display resolution; retain its native fallback. Device artwork uses uniform scaling without stretching.

## Components

- **Inset groups and expanders.** Reuse `Card`, `GroupExpander`, `SectionTitle` and `InsetDivider`. A card normally owns its padding; a group of rows sets card padding to zero so each row and divider controls its inset. Device adjustments and additional sensor controls use native expanders. Keep one rounded outer surface throughout expansion; the header must not abruptly change from rounded to square. Reveal content at its natural size through an animated viewport, with nearby cards moving alongside it. Open over 240 ms and close over 180 ms, continuing from the current height when interrupted. Disable closing content's interaction immediately, keep native expand/collapse events and keyboard behavior, and snap to the final layout when Windows animations are off.
- **Switch rows.** `SettingToggle` retains `DefaultToggleSwitchStyle`, aligns right, and removes the redundant on/off captions. Labels and accessible names come from the same localization resource. On, hover and pressed fills use the toggle color tokens. Routine confirmation, pending and unavailable explanations belong in tooltips and accessibility help, not repeated lines beneath every label.
- **Unreported preferences.** Known supported preferences can accept an explicit choice without a current report. Automatic ear detection always uses the standard switch, including saved choices. An unknown charging-case sounds setting uses an unselected native On/Off chooser in the same 144 DIP control slot as the reported switch. Show sent choices separately from confirmed reports in tooltips and accessibility help. Send paired hold actions only after both choices are valid; never guess the other side. Saved choices belong to their pair and never send automatically when loaded.
- **Hearing edits.** Open directly to the switches, Adjustments and Audiogram. Explain automatic saving above the thresholds. Commit only complete, validated audiograms. Batch tuning gestures, send Conversation Boost separately and preserve untouched values from the current pair’s confirmed profile.
- **Hearing Aid swipes.** Place Swipe to control amplification directly below Hearing Aid. Keep the switch disabled until Hearing Aid is on and the selected AirPods have reported the gesture setting. Keep the last successfully sent choice visible until a fresh report or disconnect. Leave playback volume controls separate.
- **Hearing profile presentation.** Show the validated profile without a missing-profile warning. Name the active side when Conversation Boost differs between ears. A choice applies to both. Keep backup and comparison below the audiogram. Require a confirmed profile, the same pair and the same board.
- **USB hearing controls.** Show EN 352 Protection only when the selected AirPods Pro 3 report it. On Pro 2 and Pro 3 with settings leases, show Refresh in place of the Loud Sound Reduction switch until a valid reading arrives. Keep read-only values visible and wait for confirmation before moving the switch. Keep Hearing Aid, Headphone Accommodations and Hardware checks behind the experimental opt-in and model gates. Changing the USB target clears drafts and confirmations.
- **Dongle selection.** Keep the native board picker in the existing dongle group when several boards are attached or the selected board is missing. Follow the hardware serial across USB personality changes and never silently select a different board. Keep AirPods connection separate from USB audio availability; control-only attachment retains the group and its supported actions. Codec/profile edits require idle audio, while Game Mode remains a live firmware control. Routine availability belongs in accessible help; do not claim route ownership from a connected link.
- **Hardware checks.** Load saved per-ear results and device metadata automatically on connection. Keep results in a collapsed expander and raw data in secondary details. Keep device timestamps distinct from the time read; cached flags are not a current health verdict. An in-case check requires explicit confirmation and verified support. Show the next physical action and separate new-result progress for each ear. Label cancellation Stop waiting because it does not stop the firmware check.
- **Find nearby.** Keep the page available for the selected pair even when the AirPods are disconnected. Opening it starts a silent search without taking over audio. Show separate signal strength and last-heard age for the AirPods and their verified case. Show a trend only when reported. Clear stale or paused readings and retain their ages. Avoid distance, direction and lost-device claims. Release the foreground search and case wake request when the page closes, the window loses focus, hides or minimizes, the pair changes or the daemon disconnects. The separate 24-hour option defaults off. Explain the battery cost, show time remaining, and wait for a verified case reopening after expiry.
- **Listening modes.** One draggable capsule marks the current mode. The rail contains only the modes supported by the model. Legacy ANC models offer Off directly; newer Pro models use the reported or saved Allow Off choice. Adaptive expands to three of five equal units within the same rail; Off is hidden during that expansion. Strength runs from 0 to 100 across the Adaptive region. The labels below the rail keep stable wrapping widths and move with the segment centers. Mode animations must not change the label row height or push other sections down. Disabled and disconnected states keep the same rail with dimmed icons; native button backgrounds must not create separate pills. Do not display a selected mode when its value is unknown.
- **Listening interaction.** The capsule follows the pointer continuously across Adaptive strength. Keep the full 0–100 range even when firmware reports rounded values. Coalesce live changes while dragging and send the final position on release, waiting for mode confirmation before sending strength. Requested values remain separate from device readback without persistent status copy. Native toggle buttons provide keyboard mode selection; a native slider provides keyboard and automation access to strength. Its focused state draws a two-DIP outline around the Adaptive region. A send in progress must not interrupt a gesture.
- **Listening material.** Follow the Apple selector in the pinned LibrePods rewrite: a transparent refracting capsule, a fine directional rim and a soft shadow. Its lens bends the rail beneath it; the selected icon stays sharp above the lens. Adaptive endpoint markers fade as the capsule covers them, including in the refracted source, so they do not collide with the icon or create colored fragments at the rim. Adaptive adds a translucent inset region rather than a solid selected button. Preserve the native opaque selection in high contrast and when the graphics surface is unavailable. Keep the existing desktop dimensions and let the glass and shadow extend beyond the rail during a gesture.
- **Listening motion.** Keep all selection icons loaded and crossfade them only when the mode changes. Pointer movement changes a retained translation without easing or reloading artwork. Keep the latest drag position and apply visual updates once per rendering callback, avoiding repeated layout work from high-rate mouse input. Mode widths, released positions and press expansion use LibrePods' critically damped springs (stiffness 1500, unit mass). Drag velocity stretches the capsule horizontally; release returns that stretch with damping 0.2. Interruptions retain the current position and velocity. Scale the artwork without changing the thumb's input bounds, and use the same interpolated geometry for drawing and hit testing. Reuse glass effects and their source links while dimensions remain unchanged. Drive active frames with a high-resolution clock and stop rendering when settled. Animation frames only draw; they never send device commands. Windows' animation preference disables spring motion and icon fades.
- **Battery readouts.** Display left, right and case readings independently, or one centered reading for headphones. Preserve a known percentage and its original age when a new report omits it; use an em dash when no reading is known. Tie cached data to the device identity. Dim stale readings independently of artwork: a connected, available bud stays bright, while a bud explicitly reported unavailable dims even if its partner is connected. USB battery text uses the secondary theme brush at full opacity when stale, retaining readable contrast and Windows high-contrast colors. Show the centered charging bolt only with a live reading. These controls send no device commands.
- **Artwork.** Reuse the closest bundled artwork when an exact model image is unavailable, without changing its capabilities or displayed name. Retain known artwork during nearby charging and missing model reports. Decode replacement images before assigning them; a slow or failed load must not blank the image. Visibility fades take 180 ms to show and 120 ms to hide. Keep the old bitmap through the hide animation and ignore obsolete load completions. Respect reduced motion.
- **Inputs and actions.** Keep native `TextBox`, `ComboBox`, `RadioButtons`, `Slider`, `Button`, `MenuFlyout` and `InfoBar` behavior. `QuietButton` is the transparent action variant. The device actions button uses it with a 40 DIP square target. The rename field, radio choices, application language field and ordinary sliders use their native control templates.
- **Microphone settings.** Use a collapsed `GroupExpander` titled Microphone for the enable switch, behavior, stop delay, manual controls and keyboard shortcut. Keep active capture, recovery and error status in its header so those states remain visible while the controls are closed. Opening or closing the section must not change microphone settings or stop capture. Capture a shortcut in a native dialog; preserve the previous binding on cancellation or conflict. The global shortcut starts or stops capture in Manual mode. Show confirmed microphone changes in the existing Dynamic Island, with a microphone icon and a slash when off. Announce readiness only after decoded audio arrives.
- **Navigation and status.** The device header's three-dot menu combines device actions and app settings. Settings stays accessible while the daemon is unavailable; Back returns focus to the menu button. Keep the space above the device name free of duplicate device tabs or a separate Settings row. The device header owns connection status; battery readouts own charge information. Show actionable errors once, keep active microphone and recovery information visible, and omit routine success messages.
- **Pairing.** Keep Pair AirPods in the header menu and empty state, available without the daemon. Opening a nearby unpaired case can show the bottom connection card before its pairing gesture, including while NTPods is in the tray. Keep this card white with dark text and a blue-text Connect action in both light and dark appearance; use a quiet gray Continue action after pairing. High contrast uses Windows system colors. Use the advertised model or discovered name, bundled model artwork, Connect and close. Slide the whole rounded card from the bottom; respect reduced motion. Automatic appearance must not activate the window; explicit clicks retain native keyboard behavior. Show the model-specific pairing gesture on the first lid card, before Connect; Connect starts discovery for a single matching AirPods endpoint. Keep the model name as the nearby and paired heading; show the setup gesture as the heading while waiting, then Connecting after selecting the endpoint. Keep device lists out of this card. If several matching AirPods are available, wait and ask the user to close the other cases. The advertised model selects the title, artwork and instructions; Windows discovery supplies the endpoint. An invitation already tied to a Windows endpoint can pair it directly. Allow 60 seconds for discovery and pairing; transient pairing failures keep the instructions visible. After pairing, retain the same card with a visible Paired state and fresh, identity-verified battery readings from that device, observed after this Connect attempt began, until Continue or close. Unknown and stale readings stay unknown. Closing the case cancels and dismisses its lid invitation; reopening can show it again, including during dismissal. Keep unrelated Classic and reconnect cards independent. Suppress duplicate lid invitations and repeated Classic invitations, and pause expiry during interaction, pairing or the Paired state. Keep manual selection for renamed devices. Pause background Classic discovery while a card or dialog is open; allow that card's requested scan. Inhibit discovery during microphone capture and shutdown.
- **Tray menu.** Preserve the custom XAML/acrylic window, shared listening icons and model-based mode availability. Open on the cursor's monitor, fit within its work area and scroll vertically when needed. Unlike the island, this menu takes focus for keyboard input and closes on Escape or deactivation.
- **Pairing artwork and content.** Reuse LibrePods' silent Pro-style loop for known Pro models. Show its decoded matching poster from the first visible frame, keeping it over the video until the card entrance finishes and playback advances, then fade it away over 120 ms. Repeated updates for the same model retain the player. Preserve the source frame rate and aspect ratio in a fitted viewport, without player letterboxing or still artwork showing behind it. Keep a model-identified lid invitation open until the case closes or the user dismisses it. Other models, reduced motion, high contrast and playback failures use the model's still artwork. Keep the player independent of Windows media controls, pause at dismissal and release after the card is hidden. Instructions, progress and paired content crossfade over 350 ms; repeated identical states do not restart motion. Reserve the maximum phase-heading height and retain the measured body height for each invitation, including with larger text, so shorter progress or success content cannot shrink the card. Queue only the latest status text during a text fade, keep outgoing content out of input and accessibility, and finish transitions immediately when hidden or animations are off. Preserve the card's separate outer slide.
- **Window and page transitions.** On opening, the content scales from 0.985 to 1 over 220 ms and fades from 0.88 to 1 over 140 ms. Device and app settings crossfade over 160 ms; only the active page accepts input. Interrupted page fades continue from their current opacity. Finish immediately when Windows animations are disabled.
- **Device and section transitions.** Reuse `SectionTransitions` when a device identity or feature visibility changes. Move remaining sections and reveal new ones over 180 ms; hide removed sections over 120 ms. Normal snapshots and expander frames must not restart these transitions or force another layout pass. Each pair retains its own readings and capabilities. Finish immediately with Windows animations disabled.
- **Scrollbars.** Preserve native scrollbar input and accessibility. Reveal immediately while scrolling or interacting with the bar, then fade over 120 ms after 400 ms idle. Hovering other page content must not keep the bar visible. Disable the fade when Windows animations are off.
- **Dynamic Island.** Place the non-activating black capsule on the primary monitor, 16 DIP below the top of the work area. Respect system high contrast. Use at most 420 DIP of width and at least 148 DIP of height, with 36 DIP corners. Pair model-specific artwork with a 13 DIP status caption above a 20 DIP bold device name. Give a notice icon 36 DIP. Connect, progress and Retry share a 108 DIP slot or a 48 DIP accessible icon below 376 DIP. Collapse an unused slot. Keep 28 DIP battery rings beside percentages, labels below, and a single centered readout for headphones. Measure 100% before choosing a stacked layout. Show charging only on live readings. A recently absent case keeps its level for 90 seconds from the original reading. This never renews charging, proximity or ownership. Dim cached readings and show a short age below each one. Share a single last-seen line when all three levels have the same age label. Keep missing levels as dashes. Collapse the footer for fresh readings.
- **Island motion.** Measure before opening. Expand from 96 by 34 DIP, finishing the width first and the height over 320 ms. Settle the payload from 96% scale and 8 DIP above its resting position, reaching full opacity by 45% expansion. Hold for four seconds, then retract over 220 ms. Resize over 180 ms and animate battery changes over 280 ms. Push the caption vertically over 200 ms, finishing the current push before handling the latest queued event. Freeze content on dismissal and let a new announcement reverse it. Battery refreshes leave the deadline alone. Hidden and closing actions immediately lose focus and input. Animate only while moving and honor reduced motion. Keep the pairing card’s separate 420 ms entrance.
- **Island events.** Settings groups case and connection notices, handoffs and listening changes under Dynamic Island. Require confirmed ownership changes for handoffs and confirmed listening changes for mode notices. Ignore initial state, duplicates, pending requests and temporary Conversation Awareness changes.
- **Island connection state.** Keep the island open during an explicit connection request and give the result four seconds. Hide Connect while the backend starts normal playback, with an 18-second limit. An owned case close grants the next opening four seconds for automatic return; repeated lid events must not extend that deadline. A fresh matching close dismisses the battery announcement before stale connection updates arrive. Ignore other pairs and old lid events. Suppress a duplicate announcement after the pairing card succeeds until a real close/open cycle. Listening-mode notices remain independent. The tray's Show batteries action uses existing readings without reconnecting audio.

Use [AGENTS.md](AGENTS.md) for change and review requirements, and
[PRODUCT.md](PRODUCT.md) for platform and feature constraints.

## Do's and Don'ts

- Reuse the native controls, shared theme resources and motion helpers. Preserve keyboard focus, accessible names, high contrast and reduced motion.
- Keep routine status in the control state, tooltip or accessible help. Show actionable errors once and keep active microphone or recovery state visible.
- Keep settings centered, side margins scrollable and the scrollbar at the window edge. State changes must not shift stable content.
- Check long translated labels, different models, missing readings and interrupted animations alongside light, dark and narrow layouts.
- Use the committed images in `docs/images` as appearance references, checking them against the current source before replacing them. Keep README screenshots prominent and the video secondary. Capture sharp images at high resolution and videos with 60 distinct frames per second; leave space between the app and island and remove capture-tool highlights. Preview data stays isolated from real device commands.
