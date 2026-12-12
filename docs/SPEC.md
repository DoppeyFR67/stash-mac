# Stash for macOS: behaviour spec

This spec is derived from the Windows source (`Stash/`, cited as `file:line`). The Mac version matches it unless the **Mac** notes in a section say otherwise. Sizes are in points (Windows DIPs), unless marked "physical px".

## 0. Mac mapping (decided)
- **Hotkeys:** ⌃V shows or hides the history. ⌃⇧S toggles capture: it opens the overlay, closes it, or stops a recording. Both are registered with Carbon `RegisterEventHotKey`. They can be changed in Settings (§6), which records the new keys and re-registers them at once, or in `settings.toml` (read at launch).
  - With GuluGuluBeam's PC layout, the physical keys are Win+V and Win+Shift+S.
- **Shortcuts inside Stash:** Windows Ctrl becomes ⌘ (⌘C, ⌘S, ⌘Z, ⌘P, ⌘1–9, ⌘⌫). In the UI they are shown as "⌘P" and so on.
- **Data:**
  - `~/Library/Application Support/Stash/`: `history.json` (Windows schema, see §1), `images/<Id>.png`, `settings.toml`, `stash.log` (1 MB cap, one `.1` generation).
  - The preferences `record-microphone` and `start-at-login` live in `settings.toml`.
- **Captures:** `~/Pictures/Stash/`.
- **Fonts:** SF Pro replaces Segoe UI Variable; SF Mono digits replace tabular nums. **Icons:** SF Symbols replace Segoe Fluent glyphs (mapping in §6).
- **Accent:** `NSColor.controlAccentColor` (Accent). AccentLight is the accent mixed 45% toward white; AccentSoft is the accent at alpha 0x38.
- **Window material:** acrylic becomes frosted Liquid Glass (§0.2).

## 0.1 Formatting (`Core.cs:147-165`)
**`Ago`** (age of an item):

| Age | Text |
|---|---|
| < 45 s | "Just now" |
| < 60 min | "Nm ago" |
| < 24 h | "Nh ago" |
| < 2 days | "Yesterday" |
| < 7 days | weekday name |
| older, same year | "MMM d" |
| older, other year | "MMM d, yyyy" |

- **`Duration`:** "m:ss"; at 1 hour or more, "h:mm:ss".
- **`Size`:** "N B", "N KB" (no decimals) or "N.N MB", base 1024.

## 0.2 Apple design language (Mac)
- **Glass:** every Stash surface is frosted Liquid Glass: `NSGlassEffectView` (macOS 26 and later) over an `NSVisualEffectView` of the same shape at 85% opacity. Before macOS 26 the blur alone, with a 1 px separator border. There are two tones:
  - **Dark** (the capture overlay's labels and toolbar, the recording pill) uses the HUD material and the dark appearance, with white controls, in light mode too, because these sit over any screen content.
  - **System** (the history window, the toast) uses the popover material and follows light and dark mode.
  - Liquid Glass draws its own shadow. A window holding glass therefore leaves a 20 pt margin around it and has no window shadow. The pre-26 stand-ins get the window shadow.
- **Colours:** the System surfaces use AppKit's semantic colours, which follow the appearance and Increase Contrast:
  - text: `labelColor`;
  - meta, hints and icons: `secondaryLabelColor`;
  - hover and key caps: `quaternarySystemFillColor`;
  - pressed and thumbnail wells: `tertiarySystemFillColor`;
  - dividers: `separatorColor`;
  - selected rows: `selectedContentBackgroundColor`, with `alternateSelectedControlTextColor` on top;
  - links: `linkColor`;
  - armed or destructive: `systemRedColor`.

  The Dark surfaces resolve the same colours in a forced-dark appearance. The fixed white values in §3–§5 still apply to the drawn toolbar and pill.
- **Corners:** continuous ("squircle") corners. Layers use `kCACornerCurveContinuous`; drawn paths use the same curve (`stash_geom::corner::continuous_rect`, smoothing 0.6). Nested shapes are concentric: an inner radius is the outer radius minus the inset.
- **Accessibility display settings:** read when a surface is built. The history window is rebuilt the next time it opens after they change.
  - **Reduce Transparency:** glass becomes a solid `windowBackgroundColor` surface with a 1 px separator border.
  - **Increase Contrast:** glass gets a 1 px `secondaryLabelColor` border.
  - **Reduce Motion:** windows fade without sliding, and the recording dot doesn't pulse.
- **VoiceOver:** every hand-drawn control is an accessibility element with a role, a label, its state and a press action. This covers the capture toolbar's tools, colours, sizes and buttons, the pill's buttons, and the history rows. Toasts and shortcut changes are announced.
- **Tooltips:** what the control does, then its shortcut in parentheses after a single space, as in Apple's pro apps, e.g. "Pen (P)". Where this spec quotes Windows tooltips with two spaces, the Mac uses one.
- **Snapshot tool** (development only):
  - Build it with `cargo build --release -p stash-mac --features snapshot`, then run `stash --snapshot DIR`.
  - It renders the history window (light, dark, Pinned, no results, Reduce Transparency, Increase Contrast), both toasts and the Settings window over a colourful backdrop with made-up data, and saves PNGs to DIR.
  - It captures only its own windows, so it needs no Screen Recording permission. Its data lives in `DIR/data`, it registers no hotkeys and it never reads the clipboard.

## 1. Clipboard watcher and history store
### Reading the clipboard
- **Trigger (Windows):** the clipboard listener, a 120 ms debounce, a single reader thread, and a `pending` flag that causes one re-read after the current work. A locked clipboard is retried every 30 ms, up to 10 times.
- **Trigger (Mac):** poll `changeCount` every 250 ms and read only when it changed. Keep the one-reader / one-pending model.
- **Ignore:**
  - Windows exclusion formats. **Mac:** `org.nspasteboard.ConcealedType`, `TransientType`, `AutoGeneratedType`.
  - Stash's own image writes, marked with a private type `local.stash.stored-image` holding a per-process random token.
  - Text over 10,000,000 chars, whitespace-only text, images over 120,000,000 px.
- **Priority:**
  1. **Files** (Mac: `public.file-url`, one or more).
  2. **Text** (`public.utf8-plain-text`), not whitespace-only. Also keep HTML (`public.html`) and RTF (`public.rtf`) as strings, each only if at most 2,000,000 chars, otherwise null.
  3. **Image:** `public.png` first, then `public.tiff` (preserve alpha). An image whose alpha is all 0 becomes opaque.

### Hashes (dedup)
| Kind | Hash |
|---|---|
| Text | `"T"` + UPPERCASE hex SHA-1 of the UTF-8 text |
| Files | `"F"` + SHA-1 of UTF-8 of the paths joined with `"\|"` |
| Image | `"I"` + SHA-1 of the BGRA pixels + `"{W}x{H}"` |

### `Touch(hash)`
- An item with the same hash gets `Created = now` and moves to index 0. Nothing else changes.
- **Text fast path:** if the top item is text with identical content, touch it without hashing.
- **Images:** encode the PNG off-thread to `images/{Id}.png` (Id is a 32-hex GUID, "N" format). If `Touch` then succeeds, delete the new PNG.
- Pinned items move too; there is no separate pinned section.

### Source app
- **Windows:** the clipboard owner exe. FileDescription (trimmed; if empty or more than 32 chars, the exe name without extension), plus its icon. Stash's own writes show as ("Stash", null).
- **Mac:** `NSWorkspace.frontmostApplication` (`localizedName`, bundle path, icon) at the time the change is detected.

### Retention, pins, clear
- **Insert:** at index 0, then walk the list counting unpinned items. Every unpinned item past the 500th is removed and its PNG deleted. Pinned items never count and never expire.
- **Remove:** deletes the item, its PNG and its thumbnail-cache entry.
- **TogglePin:** flips `Pinned` and saves.
- **ClearUnpinned:** removes every unpinned item and its PNG.

### Persistence
- **Save:** 600 ms debounce. Snapshot on the UI thread (Mac: shared `Arc` items, no serialization), serialize and write in the background atomically: `history.json.tmp`, then rename. One background write at a time; a save requested meanwhile is rescheduled.
- **Exit:** wait for an in-flight write; skip the save if nothing changed.
- **`history.json`:** a JSON array, PascalCase, enums as numbers, nulls written. Field order:
  `Id` (32-hex), `Kind` (0 Text, 1 Image, 2 Files), `Text`, `Html`, `Rtf`, `ImageFile` (`"<Id>.png"`), `ImageWidth`, `ImageHeight`, `Files` (string[]), `Created` (ISO-8601, local with offset), `SourceApp`, `SourceExe`, `Hash`, `Pinned`.
  - **Mac:** `SourceExe` holds the app bundle path.

### Thumbnails
- Decoded at most 640×300 px into an LRU of 8 MiB / 32 entries, with at most 2 decodes at once.
- **Mac:** ImageIO `CGImageSourceCreateThumbnailAtIndex`.
- `HasThumbnail` = an Image item, or a Files item with exactly one file with extension `.png .jpg .jpeg .gif .bmp .webp`.

### Writing to the clipboard (history paste)
| Kind | Mac pasteboard types |
|---|---|
| Text | `public.utf8-plain-text`, plus HTML and RTF unless plain text was requested |
| Image | `public.png` (the stored file's bytes) + `public.tiff` + the own-image marker |
| Files | file URLs |

**Mac:** a write is a single `clearContents` + `writeObjects` / `setData`, which can't be "busy" the way the Windows clipboard can.

## 2. History window
### Window
- 384×560, not resizable. Dark material, corner radius 10. It hides when it loses key status (a click outside). While hidden it releases its row resources.
- **Mac:** a non-activating `NSPanel` that becomes key without activating Stash, so the previous app keeps focus. It is System-tone glass (§0.2), radius 18, and follows light and dark mode.

### Open
- The hotkey toggles the window. Each time it opens:
  - search is cleared and the All filter selected;
  - relative times are refreshed;
  - the first row is selected and scrolled into view;
  - the search field gets focus.
- **Animation:** opacity 0→1 over 140 ms, and translate Y +12→0 over 240 ms, cubic ease-out.
  - **Mac:** with Reduce Motion, the fade only.
- **Paste target:** the frontmost app when opened by the hotkey, none when opened from the menu.

### Placement
- **Anchor on the text caret** of the target: x = caretX − 18, y = caret bottom + 6.
  - **Mac:** AX `kAXFocusedUIElement`, then `kAXSelectedTextRange`, then `kAXBoundsForRangeParameterizedAttribute`.
- **Otherwise anchor on the mouse:** x = mouseX − w/2, y = mouseY + 14.
- **Flip:** if the bottom would fall below the visible frame minus 10, place it above: y = anchorY − h − 10.
- Clamp to the visible frame of the anchor's screen, with a 10 pt margin.

### Layout, top to bottom
**Mac:** the layout follows the Mac conventions below instead of the Windows values in the rest of this subsection.
- **Header:** "Clipboard" (14 pt semibold) and the count (12 pt secondary), without the clipboard symbol. Capture and Clear are 28×28 borderless symbol buttons (14 pt, secondary). Their tooltips are "Capture region (⌃⇧S)", which shows the current shortcut, and "Clear everything except pinned".
- **Search:** AppKit's `NSSearchField` (large control size, placeholder "Search"), with its own magnifier, clear button and focus ring.
- **Filter:** an `NSSegmentedControl` with All | Pinned | Text | Images | Files, segments of equal width. It never takes keyboard focus; Tab still cycles it.
- **List:** the native overlay scroller. Rows are inset 8 at each side, radius 10, with a 2 gap and no background or border.
  - Hover: `quaternarySystemFillColor`.
  - **Selected:** the full row in `selectedContentBackgroundColor`, with its text, meta and symbols in `alternateSelectedControlTextColor` (like a source list). There is no accent bar.
  - Pin and Remove appear on hover (26×26, 12 pt symbols); "pin.fill" in the accent marks a pinned row otherwise.
- **Empty state** (AppKit "content unavailable" style): a 30 pt secondary symbol, a title (15 pt semibold) and a hint (12 pt secondary).
  - No history: `list.clipboard`, "No Clipboard History" / "Copy something and it will show up here."
  - Search text or a filter active: magnifier, "No Results" / "Try a different search or filter."
- **Footer:** a hairline separator, then hints written like menu shortcuts, without key caps: "↩ Paste", "⇧↩ Plain Text", "⌘P Pin", "⌫ Remove" (11.5 pt secondary).

**Header** (margin 16,12,10,2)
- Clipboard symbol (14 pt, AccentLight), "Clipboard" (14 pt semibold), count (12 pt Tertiary, left margin 9): "", "1 item" or "N items".
- Right: 30×30 icon buttons:
  - Capture (crop symbol), tooltip "Capture region  (⌃⇧S)";
  - Clear (trash), tooltip "Clear everything except pinned".

**Search** (margin 12,8,12,8)
- Height 36, radius 7, background `#0FFFFFFF`, 1 px border `#14FFFFFF`.
- Magnifier symbol (13 pt Tertiary) at x 12; placeholder "Search your clipboard" at x 36; text inset 34,0,12,0.
- A permanent 2 px accent underline, radius 1, inset 6 px at each side.

**Filter pills**
- All | Pinned | Text | Images | Files.
- 12 pt text, radius 13, padding 11,4,11,5, gap 4. Normal colour TextSecondary; hover `#0FFFFFFF`; selected: background `#1FFFFFFF`, border `#12FFFFFF`, white text.
- **Rules:**
  | Pill | Shows |
  |---|---|
  | Pinned | Pinned items |
  | Text | Kind = Text |
  | Images | `HasThumbnail` |
  | Files | Kind = Files |

**List**
- Pixel scrolling. Slim scroller: 4 px, thumb `#66FFFFFF`, radius 2, opacity 0.55 (1.0 on hover).
- Content padding 0,2,0,8.

**Row card**
- Margin 10,3,12,3; padding 12,10,12,9; radius 8; background `#0BFFFFFF`; border `#0AFFFFFF`.
- Hover background `#14FFFFFF`.
- Selected: background `#1EFFFFFF`, border `#1CFFFFFF`, plus a 3×18 accent bar (radius 1.5) at the left edge, vertically centred.

**Row content by kind**
- **Text:**
  - Optional colour swatch: 18×18, radius 5, border `#40FFFFFF`, 9 gap. Shown when the text is at most 8 chars and, trimmed, matches `^#?([0-9a-fA-F]{6}|[0-9a-fA-F]{3})$`.
  - Preview: 13 pt, line height 19, at most 3 lines (58 pt), ellipsis.
  - Preview text: the first 600 chars, CRLF→LF, tab→space, trailing spaces trimmed per line, empty lines dropped, the first 4 lines joined.
  - **Link:** under 2000 chars, no space after trimming, and an absolute http(s) URL. Shown in AccentLight; clicking still pastes.
- **Image, or a single image file:**
  - Thumbnail at most 324×150, aspect-fit, left-aligned, radius 6, background `#14FFFFFF`.
  - **"GIF" badge** for a single `.gif` file: top-left with margin 6, background `#CC000000`, radius 4, padding 5,1,5,2, 10 pt bold white.
- **Other files:**
  - 36×36 tile, radius 7, background `#14FFFFFF`, holding a symbol (16 pt AccentLight): folder for a single directory, otherwise document.
  - Title (13 pt): the file name, or "N items".
  - Subtitle (11.5 pt Tertiary): the parent folder, or the first 3 names comma-joined plus "…" if there are more.
- **Meta row** (top margin 8, min height 18):
  - App icon 14×14 (hidden if none), 7 gap.
  - Meta text (11.5 pt Tertiary), parts joined with "  ·  ": source app, Ago, "W × H" for images, "N,NNN chars" for text over 600.
  - Right side: a pin mark (11 pt AccentLight) when pinned. On hover it is replaced by two 26×26 buttons:
    - Pin / Unpin, tooltip "Pin  (⌘P)" or "Unpin  (⌘P)";
    - Delete, tooltip "Remove  (Del)".

**Empty state**
- 56 pt circle, background `#0FFFFFFF`, symbol 22 pt `#80FFFFFF`.
- No history: "Nothing here yet" (14 pt semibold) / "Copy something and it'll show up here." (12 pt Tertiary).
- Search text or a filter active: magnifier symbol, "No matches" / "Try a different search or filter."

**Footer**
- 1 px top divider `#14FFFFFF`, padding 16,9,12,10.
- Key caps: "↵" Paste · "⇧ ↵" Plain text · "⌘ P" Pin · "⌫" Remove.
- Key cap: background `#14FFFFFF`, border `#12FFFFFF`, radius 4, padding 5,0,5,1, text 10.5 pt TextSecondary. Hint text 11.5 pt Tertiary, 14 gap after.

### Search
- Live as you type, on the trimmed query, case-insensitive substring.
- Matches the source app for every kind, the full path for Files, and the text for Text. An image matches if the query is a substring of "image screenshot picture".
- After each change the first match is selected.

### Keys
Handled before the search field sees them.

| Key | Action |
|---|---|
| ↓ / ↑ | move selection ±1, clamped |
| PgDn / PgUp | move ±5, clamped |
| ↵ | paste |
| ⇧↵ | paste as plain text |
| Esc | clear the search if it has text, otherwise hide |
| Delete (forward delete) or ⌫ | remove the item, only when the search is empty; otherwise it edits the search |
| ⌘⌫ | always removes the item |
| ⌘P | pin / unpin; if the Pinned filter is active, refresh the list |
| Tab / ⇧Tab | cycle the filter pills, wrapping |
| ⌘1…⌘9 | paste the Nth item of the filtered list, with formatting |

Every other key types into the search field. After a removal the selection stays at the same index, clamped.

### Mouse
- A single click on a card pastes it. The pin and delete buttons don't paste.
- **Mac:** a right-click (or ⌃-click) selects the row and opens a menu: Paste (↩), Paste as Plain Text (⇧↩), —, Pin / Unpin (⌘P), —, Remove (⌫).

### VoiceOver (Mac)
- The list is an accessibility list holding one element per row. Elements are made only when VoiceOver asks for them. A row's label is its text, "Image" or its files title, then ", pinned" if pinned, then the meta text (source app, age, size).
  - Pressing a row pastes it.
  - The row's actions are Paste as Plain Text, Pin or Unpin, and Remove.
- The search field ("Search clipboard history"), the filter ("Show"), Capture and Clear Clipboard History have labels.
- The footer reads as one sentence: "Return to paste, Shift-Return to paste plain text, Command-P to pin, Delete to remove".

### Clear button
- **First click arms it:** the symbol turns `#FF6B63` (Mac: `systemRedColor`) and the count text shows "Click again to clear". It disarms after 3 s.
- **Second click** runs ClearUnpinned.

### Capture button
- Hides the window, then starts the capture.

### Paste flow
1. Guard against re-entry. Hide the window.
2. Write the pasteboard.
3. If the write fails, toast "Couldn’t copy this item" / "The clipboard or source file is unavailable."
4. For Image items, call `Touch(hash)`. Text and Files items come back through the watcher and are deduplicated.
5. **No target:** toast "Copied to clipboard" / ShortLabel / the cached thumbnail.
   - ShortLabel: Text = the first preview line, cut to 60 + "…"; Image = "Image · W × H"; Files = the files title.
6. **With a target:**
   1. Poll every 15 ms, up to 800 ms, until all modifiers are released (Mac: `CGEventSource.flagsState`).
   2. Wait 45 ms.
   3. Only if the target app is still frontmost and `changeCount` is unchanged since our write, post ⌘V with CGEvent. This needs Accessibility.
7. On an exception: toast "Couldn’t copy this item" / "See stash.log for details."

## 3. Capture session and overlay
### Toggle
- If a copy or save is running: set `captureAgain` and run another capture when it finishes.
- Else if recording: stop the recording.
- Else if an overlay is open: close it.
- Else: open a capture.

### Open
1. Remember the frontmost app.
2. Snapshot the window rectangles.
3. Freeze every display at native pixels, without the cursor.
4. Show one borderless overlay window per screen, above the menu bar and Dock, on all Spaces.
5. Make the overlay under the cursor key.

**Mac:**
- Freezing uses `SCScreenshotManager`, all displays in parallel.
- Overlay level: `CGShieldingWindowLevel()` or `.screenSaver`.
- Window rectangles come from `CGWindowListCopyWindowInfo(onScreenOnly | excludeDesktopElements)`: layer 0, alpha > 0, not Stash's pid, at least 8×8 px, front to back.

### Multi-monitor
- A selection lives on one screen. Starting a selection on another screen clears the others.
- Keys go to the overlay that owns the selection.
- Selection coordinates are physical px of that screen. K = backingScaleFactor.

### Window hover (only before a selection exists)
- The frontmost window rectangle containing the cursor, clipped to the screen.
- Drawn as a 2 px accent rectangle (radius 2, inset 1) with a hole cut in the dim layer.

### Layers
- The frozen image, nearest-neighbour scaled.
- Dim layer `#8C000000` (55% black), with an even-odd hole for the selection or the hovered window.
- **Hint pill:**
  - Text: "Drag to select · Click a window · Esc to cancel", 13 pt. The dots are `#66FFFFFF` with 10 pt margins; the last phrase is `#99FFFFFF`.
  - Top-centre, 28 from the top; background `#EB1C1C1C`, border `#26FFFFFF`, radius 19, padding 18,8,18,9.
  - Shadow: blur 20, y 4, opacity 0.45.
  - **Mac:** a Liquid Glass capsule (`NSGlassEffectView`, macOS 26+; radius = height / 2) with its own shadow; text 13 pt medium `#F2FFFFFF`. All Mac glass (here, the size label, the magnifier label, the toolbar and the recording pill) is frosted: the glass sits over a HUD `NSVisualEffectView` of the same shape at 85% opacity (within the window for the overlay, behind the window for the pill), so what is behind turns into soft colour and white controls stay readable over bright content. Before macOS 26 the glass is a HUD `NSVisualEffectView` with a `#C21F1F1F` tint and a `#26FFFFFF` border (the same stand-in everywhere below).

### Selection
**Press and drag**
- Mouse down enters Pending. Moving at least 4 pt starts Selecting, which hides the hint and clears other screens.
- The rectangle is normalised and clamped to the screen.

**Release**
- A click with no drag selects the hovered window's rectangle, or the whole screen if no window is hovered.
- A drag under 3×3 px is discarded.

**Visuals**
- 1 px white border with a black shadow (blur 5, opacity 0.8).
- **Size label** "W × H" in physical px:
  - 11.5 pt semibold `#F2FFFFFF`; pill background `#EB1C1C1C`, border `#26FFFFFF`, radius 6, padding 8,3,8,4.
  - Placed 8 above the top-left corner; inside at top + 8 if there is no room; x clamped 6 from the screen edges.
  - **Mac:** a Liquid Glass capsule, padding 10,3.5.
- **8 handles** (corners and edge midpoints): white circles of 10 pt with a 1 px `#70000000` stroke. Shown only with the Select tool.

**Adjusting** (Select tool)
- Handle hit radius 9. Dragging a handle resizes; the rectangle can flip.
- Dragging inside moves it, clamped to the screen.
- Double-click inside copies.
- Clicking outside starts a new selection.
- **Cursors:** corners = diagonal resize; edges = NS/EW resize; inside = move (open hand); outside = crosshair.
- Text tool: I-beam inside, arrow outside.
- With any other tool, clicks outside the selection are ignored.

**Right-click**
- While editing text: cancel the text.
- Else, if there is a selection or a drag: reset it, clear annotations and show the hint again.
- Else: close the capture.

### Magnifier (only while there is no selection)
- A 128×128 circle with background `#111111`, showing 15×15 physical px around the cursor (about 8.5×), nearest-neighbour.
- Centre square 9.5 with a 1.5 px white stroke and a dark glow; outer ring 2 px `#E6FFFFFF`.
- Shadow: blur 16, y 4, opacity 0.55.
- Label 8 below: a 10×10 colour swatch (radius 3, border `#66FFFFFF`) and `"{x}, {y}   #RRGGBB"` (11 pt `#E6FFFFFF`; x, y in physical px relative to the screen).
  - **Mac:** on a Liquid Glass capsule; the swatch is round.
- Position: cursor +26,+26. Flip left and/or up if it would come within 4 of an edge.
- Hidden when the mouse leaves the screen, unless a selection exists.

### Toolbar (after a selection exists; follows it while it moves)
**Placement**
- Centred under the selection with a 14 gap.
- If it doesn't fit (10 bottom margin), above with a 14 gap.
- If y < 10, inside the bottom of the selection.
- Clamped 10 from the screen edges.

**Look**
- The frozen image behind the bar is blurred (radius 40) under a `#C21F1F1F` tint.
- Border `#2EFFFFFF`, radius 12, shadow (blur 32, y 8, opacity 0.5), base `#1C1C1C`, inner margin 6.
- **Mac:** a Liquid Glass capsule (radius 24) over the frozen screen, with its own shadow; before macOS 26 the HUD stand-in with the border and shadow above. Hover and selected backgrounds are capsules (radius 18: the 6 margin plus 18 is the bar's 24, so the ends are concentric). Copy is AppKit's glass button (glass bezel, extra-large control size, capsule, symbol leading, semibold 13) tinted with the accent at 20% opacity, so the bar shows through, with a white label; it never takes keyboard focus, and its click runs after the event. Before macOS 26 Copy is drawn: a 36-high capsule in the accent at 20% (35% on hover) with a white symbol and text.

**Contents, left to right**
1. **Tools:** Select, Pen, Highlighter, Arrow, Rect, Text, Pixelate.
   - Buttons 36×36, radius 6, symbol 17 pt `#E6FFFFFF`; hover `#17FFFFFF`; selected = AccentSoft background with an AccentLight symbol.
2. Separator: 1×20 `#26FFFFFF`, margin 6.
3. **Seven colours:** Red `#FF453A` (default), Yellow `#FFD60A`, Green `#30D158`, Blue `#0A84FF`, Purple `#BF5AF2`, White `#FFFFFF`, Black `#141414`.
   - A 16 pt circle with a 1 px `#33FFFFFF` stroke inside a 26×36 hit area. Selected: a 23 pt white 2 px ring; hover shows the ring at 0.35.
4. Separator.
5. **Sizes:** Thin / Medium (default) / Thick, shown as 4 / 7 / 11 pt dots on 30-wide buttons.
6. Separator.
7. **Undo.**
8. Separator.
9. **"Record GIF"** text button: a red ring (14) around a red dot (7).
10. **"Record video"** text button: a red video symbol.
11. **Save** icon.
12. **Copy** accent button ("Copy" + symbol):
    - height 32, radius 6, semibold 13, text `#E6000000`;
    - 1 px gradient border from `#26FFFFFF` to `#1A000000`;
    - opacity 0.9 on hover, 0.78 when pressed.
13. **Close.**

**Tooltips**
- "Adjust selection  (V)", "Pen  (P)", "Highlighter  (H)", "Arrow  (A)", "Rectangle  (R)", "Text  (T)", "Pixelate  (B)"
- the colour names; "Thin" / "Medium" / "Thick"
- "Undo  (⌘Z)"
- "Record this area as a GIF  (G)", "Record this area as an MP4 video with sound  (M)"
- "Save as…  (⌘S)", "Copy to clipboard  (⌘C)", "Close  (Esc)"

Tool, colour and size reset to Select / Red / Medium for every capture.

**Mac:**
- The tooltips have one space before the shortcut.
- VoiceOver sees one element per tool, colour and size and per button:
  - tools, colours and sizes are radio buttons, with the selected one marked;
  - the other controls are buttons;
  - the labels are the tooltips without their shortcuts.

### Keys
- **While text is being edited**, session keys are ignored.
- **While a copy is in progress**, Esc closes and every other key is swallowed.

| Key | Action |
|---|---|
| Esc | close |
| ↵ or ⌘C | copy |
| ⌘S | save |
| ⌘Z | undo |
| V / P / H / A / R / T / B (no modifiers) | choose a tool; requires a selection |
| G | record GIF |
| M | record video |

### Tools (size index Thin / Medium / Thick)
**Pen**
- Width 2.5 / 4 / 7, round caps and joins, smoothed with quadratic midpoints.

**Highlighter**
- Rectangular tip, height 12 / 20 / 30, width 0.4× that.
- **Mac:** draw with alpha 0.45 in a separate layer below the other ink, with same-colour overlaps not darkening (stroke the union).

**Shared rules**
- Ink is clipped to the selection. Strokes render above shapes, text and pixelation.

**Arrow**
- A filled, tapered polygon plus a 1 px round-joined outline in the same colour. t = penSize + 1 (3.5 / 5 / 8).
- Geometry, with a = start, b = tip, v = unit vector a→b, n = perpendicular to v:
  - `head = min(len*0.6, max(15, t*4.2))`, `halfHead = head*0.6`
  - tail half-width = 0.3t; neck half-width = 0.7t
  - neck point = b − v·head·0.85; base = b − v·head
  - points: a+n·tail → neck+n·neck → base+n·halfHead → b → base−n·halfHead → neck−n·neck → a−n·tail

**Rectangle**
- Stroke penSize + 0.5 (3 / 4.5 / 7.5), radius 3, no fill.

**Shadows and limits**
- Arrow, Rect and Text get a drop shadow: blur 6, offset y 1.5, opacity 0.35.
- Shapes start only inside the selection; their points are clamped to it. A shape shorter than 4 is discarded.

**Pixelate**
- While dragging: a dashed rectangle (`#CCFFFFFF` 1 px, dash 4,3) with fill `#26FFFFFF`.
- On release:
  - Blocks of 8 / 14 / 22 physical px, aligned to the rectangle's top-left.
  - Each block is the average B, G, R of the **original frozen** pixels; partial edge blocks average their partial area.
  - Drawn nearest-neighbour and clipped to the rectangle.
  - Ignored if smaller than 2 px.

**Text**
- A click inside the selection opens a borderless text field at (click.x, click.y − 0.7·fontSize).
- Font: SF Pro Display semibold, 18 / 26 / 38, current colour, drop shadow, minimum width 10.
- ⇧↵ inserts a newline. **↵ or Esc commits.**
- The text also commits on a click anywhere (that click is consumed), a tool switch, or Copy / Save.
- Right-click cancels.
- Changing colour or size while editing applies to the field.
- Empty text is dropped. The committed text gets a 2 pt left margin.

**Undo**
- One stack across every annotation; disabled while editing text.
- Resetting the selection clears the annotations and the stack.

### Output
**Render**
- Commit the text first.
- No annotations: an exact physical-px crop.
- With annotations: the crop with the ink composited at physical resolution.

**Copy**
1. All overlays show "Copying screenshot…" in the hint, a wait cursor, no toolbar and no input.
2. Encode the PNG once into `images/` as a history item (source "Stash", no exe).
3. Write the pasteboard: PNG + TIFF + own marker.
4. Restore focus to the previous frontmost app, then close the overlays.
5. **The screenshot is always added to history.**
6. Toasts:
   - success: "Copied to clipboard" / `Screenshot  ·  W × H` / preview;
   - failure: "Screenshot copy failed" / "Check stash.log for details".

**Save**
1. Close the overlays first.
2. `NSSavePanel`:
   - title "Save screenshot", types png / jpeg;
   - default name `Screenshot yyyy-MM-dd HHmmss.png`;
   - directory `~/Pictures/Stash`, created if missing.
3. JPEG at quality 0.92. Write to a temp file in the same folder, then rename.
4. Toasts: "Screenshot saved" / file name / image, or "Couldn’t save screenshot" / the error.
5. Saving does **not** add to history or the clipboard.

**Record**
- Convert the selection to global coordinates, close the overlays, start the recording.

**Preview thumbnails** (toasts): fit within 128×88.

## 4. Recording
### File and start
- **File name:** `~/Pictures/Stash/Recording yyyy-MM-dd HHmmss.gif` or `.mp4`.
- **Start:**
  1. Show the frame and the pill.
  2. Wait 150 ms.
  3. Create and start the recorder.
  4. A 200 ms timer updates the time. GIF recordings stop automatically at 3:00; video has no limit.

### Frame
- 2 px `#FF453A` border, radius 3, drawn 4 px outside the region on every side.
- Click-through, non-activating, top level, and excluded from capture (Mac: excluded in `SCContentFilter`).

### Pill
Non-activating, excluded from capture.

**Container**
- Radius 23, background `#F51D1D1D`, border `#2EFFFFFF`, padding 6.
- Shadow: blur 24, y 6, opacity 0.5.
- **Mac:** a Liquid Glass capsule (radius 23, padding 7, dark appearance) with its own shadow; before macOS 26 the HUD stand-in (§3) with the shadow above. The pointer, mic and cancel buttons hover, press and check as circles (radius 16, concentric with the capsule).
- **Mac accessibility:**
  - Pointer and mic are toggle checkboxes with their on/off state. Stop and Cancel are buttons.
  - Each has a label and, as help, its tooltip.
  - With Reduce Motion the dot stays solid instead of pulsing.

**Contents, left to right**
1. **Dot:** 10 pt `#FF453A`, margins 11,0,10,0. Opacity 0.3 until the first frames are written, then it pulses 1 ↔ 0.25 over 700 ms, auto-reversing.
2. **Time:** "0:00", 13.5 pt semibold, monospaced digits, minimum width 38.
3. **Pointer toggle:** 32×32. Checked = AccentSoft background with an AccentLight symbol. Tooltip "Pointer stick: click to tap (with sound), drag to draw a fading line, right-click to put it away".
4. **Mic button** (video only):
   - symbol `mic.fill` when on, `mic.slash` when off; opacity 1 / 0.55;
   - tooltips "Microphone on (click to mute)" / "Microphone off (click to record your mic)";
   - starts from the saved preference, default off.
5. **Stop:**
   - background `#E8483F` (hover `#F05A51`, pressed `#C93C34`), radius 16, height 32, padding 13,0,15,0;
   - a white 10×10 square (radius 2.5) + "Stop" semibold;
   - tooltip "Stop and copy the GIF  (⌃⇧S)" or "…the video…".
6. **Cancel:** 32×32, symbol 12 pt, tooltip "Discard recording".

**Saving state**
- The controls are replaced by a 16 pt accent spinner and "Saving GIF…" or "Saving video…".

**Placement**
- Centred under the region, about 10 below it.
- If it would leave the visible frame, above the region; if that fails too, inside the region's bottom edge.
- x is clamped to the screen.

### Stop (Stop button or ⌃⇧S)
1. For video, grab the current region as the preview.
2. Close the stick and the frame; the pill switches to its saving state.
3. Wait for the recorder, then close the pill.
4. No file: toast "Recording failed" / "Check stash.log for details".
5. Otherwise put the file URL on the pasteboard.
6. Toast "GIF copied to clipboard" / "Video copied to clipboard", subtitle `m:ss  ·  size`, plus a thumbnail (the last frame for video, the first frame for GIF).
7. The watcher then records it as a Files item, with a thumbnail and the GIF badge for `.gif`.

### Cancel
- Stops the recorder, deletes the file and closes everything. No toast.

### GIF recorder
- **Rate and size:** 15 fps, full physical resolution, cursor included.
- **Pipeline:** capture feeds the encoder through a queue.
  - Queue capacity = clamp(32 MiB / nextPow2(frame bytes) − 3, 1, 8).
  - When the encoder falls behind, capture blocks; if the schedule slips, it re-bases to now, dropping frames.
- **Delays:** each frame's delay = next frame's timestamp − its own, in centiseconds with the rounding error carried forward, minimum 2 cs. The last frame gets 7 cs.
- **On failure or cancel**, delete the file.
- **Mac:** frames come from an SCStream (`sourceRect` = region, `minimumFrameInterval` 1/15, BGRA, `showsCursor`).
  - SCK delivers frames only when the screen changes, so repeat the last frame on schedule, or extend its delay.

### GIF encoder (port of `Gif/GifEncoder.cs`)
**Header**
- `GIF89a`, logical screen = region size, no global colour table (packed 0x70).
- NETSCAPE2.0 loop 0 (forever).

**Per frame**
1. Strip alpha.
2. Find the bounding box of pixels changed since the previous frame.
3. Nothing changed: add the delay to the pending frame.
4. The first frame is full, with no transparency.
5. Inside the box, pixels equal to the previous frame become the transparent index.
6. Palette, per frame, no dithering:
   - **exact:** if there are at most 256 colours (255 with transparency), use them directly (open-addressing hash, 2048 slots);
   - **otherwise median cut:** a 5-5-5 histogram (32768 bins); repeatedly split the box with the highest population × (range + 1) along its longest axis at the population median; each entry is the mean colour of its box.
   - Transparent index = the colour count.
7. Write:
   - Graphic Control Extension: disposal 1, transparency flag if used, delay 2..65535 cs (patched when the next changed frame arrives);
   - image descriptor = the changed rectangle;
   - local colour table always 256 entries (packed 0x87).
8. **LZW:** minimum code size 8, codes up to 12 bits, table size 5003, data sub-blocks of 254 bytes.

### Video recorder
- **Size and rate:** 30 fps, region w and h rounded down to even, minimum 2.
- **Encoding (Mac):**
  - AVAssetWriter, HEVC hardware, quality-based (tune to about the Windows VMAF of 97). Fallback H.264 High.
  - GOP 300, BT.709 limited range, cursor included.
- **Audio:**
  - AAC 48 kHz stereo, 192 kbit/s.
  - System audio is always captured; the mic is added only while the toggle is on, and can be toggled during the recording.
  - Mixed into one track. Silence or a missing source produces zeros, so audio and video stay in sync.
  - No system audio and no mic: no audio track.
- **Mac:** SCStream `capturesAudio` + `captureMicrophone` (macOS 15+). Volume compensation isn't needed. Stash's own process audio is excluded (`excludesCurrentProcessAudio`); the tap sounds are mixed in directly as a third source (§5 "Tap sound").

## 5. Pointer stick
### Window
- Covers the region exactly, top level, non-activating. **Not** excluded from capture, so it is recorded.
- Receives clicks (`ignoresMouseEvents = false`) with a near-transparent background. The cursor is hidden inside it.
- **Toggle:** the pill button shows or hides it; showing it brings the pill back in front.

**Mouse**
- Left down: press.
- Left up, or losing the mouse: release.
- Right up: put the stick away (toggle off).

**Update loop**
- At least 12 ms apart (about 80 Hz). dt = min(0.1, elapsed); the first frame uses 1/60.
- inside = mouse captured, or (mouse over the window and the cursor within the region).
- Redraw only when `Step` reports a change. A higher tap counter plays a tap sound.

**Show / hide**
- Showing resets the motion state and opens the sound output.
- Hiding stops the loop, disposes the sound and resets.

### Motion (`PointerStickMotion`)
**Constants**
| Name | Value |
|---|---|
| SlamTime | 0.045 s |
| MinContact | 0.045 s |
| ImpactLife | 0.3 s |
| TrailHold | 1.0 s |
| TrailFade | 2.0 s |
| LiftTau | 0.045 s |
| DrawAfter | 3 |
| PointSpacing | 1.5 |

**Helpers**
- `Approach(from, to, dt, tau) = to + (from − to)·e^(−dt/tau)`
- `EaseIn(t) = clamp(t)²`

**Positions**
- Tip = cursor.
- Anchor, with area = region size in points: `y = area.H + 150`, `x = cursor.X·0.6 + area.W·0.2 + 0.45·(y − cursor.Y)`.
  - Anchor.X follows with tau 0.22; Anchor.Y is immediate.
  - The anchor snaps to target on first placement or when Presence < 0.01.
- Presence moves toward 1 (inside) or 0 with tau 0.07, snapping within 0.002.

**Lift: 1 = hovering, 0 = contact**
- **Press:** slam duration = 0.045·max(0.3, startLift); Lift = startLift·(1 − EaseIn(t/dur)).
- **Contact:** Lift = 0, down, ImpactAge = overshoot past the duration, ImpactAt = cursor, Taps++.
- **Held:** stays down while held, and at least 0.045 s.
- **Release:** Lift approaches 1 with tau 0.045, snapping above 0.998.

**Trails**
- A trail starts while down and pressed once the cursor is more than 3 from ImpactAt; its first point is ImpactAt.
- Points are added at least 1.5 apart, each stamped with the clock.
- Points older than 3 s are removed from the start of each trail.
- Trails with fewer than 2 points are dropped, except the one being drawn.
- Point alpha = 1 if age < 1, else max(0, 1 − (age − 1)/2).

### Rendering
Draw order: trails → shadow → ring → stick → impact lines.

**Sprite** `Assets/pointer-stick.png` (164×1012)
- Hotspot (58, 40).
- Slices by row:

  | Slice | Rows |
  |---|---|
  | Hand | 0–214 |
  | Rod | 214–316 |
  | Collar | 316–394 |
  | Tube | 394–580 |
  | Grip | 580–1012 |

- GripMiddle = 796.
- The shadow sprite `pointer-stick-shadow.png` (164×1012) is sliced the same way.

**Stick transform**, in this order: translate to Tip → rotate by angle → translate (0, back) → scale.
- angle = atan2(−toHolder.x, toHolder.y) in degrees, where toHolder = Anchor − Tip and reach = |toHolder|.
- Slices are drawn from (−58, −40) downward, each 1 px taller than nominal.
- **Telescoping:** `extend = max(0, reach/scale − (796 − 40))/2` is added to both the Rod and Tube heights.
- **Hiding:** `back = (1 − Presence)²·(reach + 160)`.
- **Scale:** 0.7 pt per sprite px. Sprite scale = 0.7·(1 + 0.2·Lift)·(1 − squash).

**Impact effects** (while ImpactAge < 0.3 and Presence > 0.9)
- Rattle angle = 2.4°·sin(age·2π·24)·e^(−age/0.07).
- Squash = 0.07·e^(−age/0.035).

**Shadow**
- At Tip + (14, 22)·Lift + (2, 3); opacity 0.42 − 0.1·Lift; scale 0.7; no rattle.

**Ring**, with t = age/0.3
- grow = 1 − (1 − t)²; radius = 18 + 46·grow; opacity (1 − t)·0.9.
- A white circle of width 6(1 − t) + 1, then an ink `#16161A` circle of width 3(1 − t) + 0.5.

**Impact lines**
- 7 lines at i·36°, i = −3…3, around the pointing direction (−toHolder/reach).
- grow = 1 − (1 − t)³; r0 = 30 + 22·grow; r1 = r0 + 20·(1 − 0.6·grow).
- A white halo (width 7, round caps) then ink `#16161A` (width 3.4). Opacity 1 − t².

**Trails**
- Alpha is quantised to 24 levels.
- Runs at the same level are drawn as quadratic-Bézier paths through the midpoints.
- Two passes so joins don't show: first all white edges (width 9, max alpha 0.9), then all red `#FF3B30` lines (width 5, max alpha 1). Round caps and joins.

### Tap sound
- One of `tap1..5.wav` at random (48 kHz mono 16-bit, about 55 ms each). Overlapping taps mix.
- Played on the default output so system-audio capture records them.
- **Mac:** NSSound copies for what is heard live. ScreenCaptureKit does not record them, so the video mixes the same samples (decoded from the WAV, 48 kHz stereo) in itself at the host time of the tap, summing overlaps.

## 6. Toast, menu bar, startup, theme
### Toast
**Card**
- Radius 12, background `#F5232323`, border `#26FFFFFF`, padding 10,10,20,10, minimum width 250.
- Shadow: blur 24, y 6, opacity 0.45.
- **Mac:** System-tone glass (§0.2), which follows light and dark mode and draws its own shadow. The radius is concentric with the leading element: its radius plus the 10 padding, at most half the height. With the check mark the toast is therefore a capsule.

**Left element**
- With an image: a 64×44 thumbnail (aspect-fill, radius 7, background `#14FFFFFF`, 13 gap).
- Without: a 36 pt AccentSoft circle with a checkmark (15 pt AccentLight).
  - **Mac:** a solid accent circle with a white bold checkmark, which stays legible on glass in both modes.

**Text**
- Title 13.5 semibold; subtitle 12 Tertiary, 2 gap, hidden if empty; maximum width 320, ellipsis.

**Position and behaviour**
- On the screen under the cursor: centred horizontally, about 36 above the bottom of the visible frame.
- Click-through, non-activating. One at a time: a new toast replaces the old.

**Animation**
- Opacity 0→1 over 160 ms and slide y +14→0 over 260 ms (cubic ease-out).
- Held for 2100 ms from the start, then fades out over 260 ms.
- **Mac:** with Reduce Motion, fades only. VoiceOver announces the title and subtitle.

### Menu bar (replaces the tray)
**Icon**
- A template symbol (`list.clipboard` or a custom symbol). Tooltip `Stash  ·  ⌃V clipboard  ·  ⌃⇧S capture`.
  - **Mac:** `Stash · ⌃V clipboard · ⌃⇧S capture`, with the current shortcuts; it is updated when they change.

**Clicks**
- Left click toggles the history (no paste target).
- Right click, or ⌥-click, opens the menu.

**Menu items**
1. Header "Stash" + "N items".
2. Clipboard History (⌃V)
3. Capture Region (⌃⇧S)
4. —
5. Open Captures Folder
6. Clear Clipboard History… (a two-step confirm item: "Click again to clear (pins stay)" in `#FF6B63`)
7. Start at Login ✓
8. —
9. Quit Stash

**Mac:**
- Clear Clipboard History… asks in an alert ("Clear clipboard history?", Clear / Cancel).
- Start at Login is named **Open at Login**, as in System Settings.
- **Settings…** (⌘,) comes before Quit.
- Clipboard History and Capture Region show the current shortcuts.

### Settings window (Mac)
A standard titled window, "Stash Settings", with AppKit controls in the classic form layout: right-aligned labels and the controls beside them. It follows the system appearance, and VoiceOver reads it as it is. ⌘W closes it. Closing it, or switching to another window, cancels a shortcut being recorded.
- **Clipboard history:** and **Capture region:** are shortcut recorders (132 wide, showing e.g. "⌃⇧S").
  - A click starts recording. The button reads "Type Shortcut", and it shows the modifiers while they are held.
  - The global hotkeys are suspended while recording, so pressing the current shortcut records it instead of running it.
  - Esc cancels. A second click on the recorder also cancels.
  - A letter or digit needs ⌃, ⌥ or ⌘; an F-key works alone. A shortcut the other action already uses is refused. A refusal beeps and shows the reason in red under the recorders.
  - A new shortcut takes effect at once (the Carbon hotkey is re-registered) and is saved to `settings.toml`. The note confirms "Capture Region is now ⌃⇧X.", and VoiceOver announces it.
  - Otherwise the note reads "Click a shortcut, then press the new keys."
- **General:**
  - "Open Stash at login" works like the menu item.
  - "Record the microphone in videos" is the default the recording pill's mic button starts from.
- **Captures:** the folder (`~/Pictures/Stash`) and a **Show in Finder** button.

### Startup
- **Single instance:** a lock file. A second launch tells the running instance to show the history (Mac: distributed notification, or `applicationShouldHandleReopen`).
- **Launch at login:** a LaunchAgent (`~/Library/LaunchAgents/local.stash.mac.plist`), RunAtLoad, KeepAlive only on a crash (SuccessfulExit = false).
- **Start at Login toggle** (Mac: "Open at Login"): bootstrap or bootout plus write or remove the plist. The opt-out persists in `settings.toml`.
  - **Mac:** it stays a LaunchAgent rather than `SMAppService`. A `mainApp` login item loses the restart after a crash. Unregistering an `agent` service kills the running app, so the toggle couldn't turn itself off.
- **Exit order:** hotkeys → watcher (commit any pending read) → finish a pending screenshot copy → menu bar → save history.

### Theme
**Neutrals**
| Name | Value |
|---|---|
| TextPrimary | `#FFFFFFFF` |
| TextSecondary | `#C8FFFFFF` |
| TextTertiary | `#8CFFFFFF` |
| Card | `#0BFFFFFF` |
| CardHover | `#14FFFFFF` |
| CardSelected | `#1EFFFFFF` |
| HoverFill | `#17FFFFFF` |
| PressedFill | `#0DFFFFFF` |
| Divider | `#14FFFFFF` |

**Other colours**
- Armed / destructive `#FF6B63`; record red `#FF453A`.
- Tooltips use the system tooltips (Mac: single-spaced, §0.2).

**Buttons**
| Style | Size | Details |
|---|---|---|
| Icon button | 34×34 | 15 pt symbol `#E6FFFFFF`, radius 6; pressed symbol `#A6FFFFFF`; disabled opacity 0.35 |
| Small icon button | 26×26 | 12 pt symbol |
| Text button | height 34 | padding 11,0; 13 pt `#F2FFFFFF` |

**SF Symbols** (replacing the Fluent glyphs)
| Use | Symbol |
|---|---|
| clipboard | `list.clipboard` |
| capture | `crop` |
| delete | `trash` |
| search | `magnifyingglass` |
| pinned | `pin.fill` |
| pin | `pin` |
| unpin | `pin.slash` |
| folder | `folder` |
| document | `doc` |
| pen | `pencil.tip` |
| highlighter | `highlighter` |
| text | `textformat` |
| undo | `arrow.uturn.backward` |
| video | `video.fill` |
| save | `square.and.arrow.down` |
| copy | `doc.on.doc` |
| close | `xmark` |
| pointer | `hand.point.up.left.fill` |
| microphone | `mic.fill` / `mic.slash` |
| check | `checkmark` |
| power | `power` |
| select | `cursorarrow` |
| arrow | `arrow.up.right` |
| rectangle | `rectangle` |
| pixelate | `checkerboard.rectangle` |
