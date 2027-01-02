# UI toolkit progress

What the toolkit (`crates/metallium-window`) has and what it does not have yet. Update this file in the same change that adds, removes or changes a control: move the line from **Not implemented** to **Implemented**, and show it in the Toolkit app.

Last checked against the code: 2027-01-02.

## Implemented

### Controls
- [x] Button (`button`)
- [x] Switch, and a row with a switch (`switch`, `switch_row`)
- [x] Checkbox (`checkbox`)
- [x] Radio button (`radio`)
- [x] Dropdown: the list drops down from its box over the page (`dropdown`, `Pick::List`). It is drawn once and only more of it uncovered as it opens
- [x] Number stepper, repeating while held (`stepper`, `Stepper`)
- [x] Slider, fine slider, hue slider, slider showing the wallpaper (`slider`, `slider_fine`, `hue_slider`, `slider_magic`)
- [x] Progress bar, with a known amount (`progress`)
- [x] Colour swatch (`swatch`)
- [x] Picture choice (`picture_choice`)
- [x] Tile and card (`tile`, `card`, `magic_tile`)
- [x] Button with a symbol instead of a word (`icon_button`)

### Lists and layout
- [x] List row with icon, second line, value and chevron (`list_row`, `row`)
- [x] Page title, section heading, group heading, large figure (`title`, `section`, `heading`, `hero`)
- [x] Single-line text, left, right or centred (`text`, `text_right`, `text_centered`)
- [x] Wrapped paragraphs (`paragraph`, `wrap`)
- [x] "..." for text too long for its line (`text_fit`, `elide`)
- [x] Margins, row height, safe area (`margin`, `row_height`, `safe`, `content`)
- [x] List rows cut their own long text with "..." (`row`, `list_row`)

### Lists and pictures
- [x] Swipe a row for actions (`SwipeRow`, `row_actions`, `action_at`)
- [x] Select several items, from a long press (`Selection`, `View::long_press`)
- [x] Drag to reorder (`Reorder`, `drag_handle`)
- [x] Grid (`Grid`)
- [x] Sideways scrolling strip (`HScroll`, `strip`, `DragAxis`)
- [x] Picture with pinch to zoom, move and double tap (`Zoom`, `zoomed_picture`)

### Getting around
- [x] Tabs as Windows Phone's pivot: names over the pages, chosen one first; the page follows the finger and goes round; the names drag too; sliders, strips, swipe rows, zoomed pictures and selected text keep their fingers by themselves; the pages on both sides are drawn ahead, so a swipe starts at once; the slide goes by a fine clock and the app draws in step with the screen; the names are kept pictures that only move, so a slide draws nothing again (60 a second on the phone) (`Tabs`, `tabs`, `pivot`)
- [x] Search box (`search_box`, `search_parts`, `matches`)

### Text input
- [x] Single-line text field with cursor and hint (`TextField`, `text_field`)
- [x] The box typed in is black with a Magic edge; text, placeholder, dots and cursor are Magic; the edge fades from grey to Magic and back, by itself (`Frame::field_frame`, as the lock screen draws its boxes)
- [x] Field of several lines: wraps, Enter breaks the line, tap places the cursor (`TextField::multiline`)
- [x] Selecting part of a text (long press a word, drag the ends), cut, copy, paste, select all and clear (`select_at`, `field_menu`)
- [x] Dragging to scroll inside a long field (`takes_drags`, `pointer`)
- [x] Password field with Show (`TextField::password`, `reveal`)
- [x] Number and email fields (`TextField::number`, `email`)
- [x] On-screen keyboard: two symbol layers, shift, repeating backspace, haptics
- [x] Keyboard layouts English, German, French, Spanish; accented letters on a held key
- [x] Emoji page, 30 colour emoji
- [x] Word suggestions and fixes for one slipped letter, tapped to accept (English text fields; never passwords). No automatic autocorrect, on purpose
- [x] Number pad and email keyboard, asked for by the field
- [x] The lock screen's keyboard is unchanged: one layout, no suggestions
- [x] Hardware keys (`keymap`)

### Pickers (`AppWindow::pick`, `View::picked`)
- [x] Date (`Pick::Date`)
- [x] Time, 24 hours (`Pick::Time`)
- [x] One of a list is a dropdown, not a page (`Pick::List`, `dropdown.rs`)
- [x] Full colour: hue, saturation, brightness (`Pick::Color`)

### Messages
- [x] Dialog box, one or two buttons, a card from the top with nothing darkened (`AppWindow::dialog`, `View::answered`)
- [x] Short pop-up notice inside an app (`AppWindow::notice`)
- [x] Panel that slides up from the bottom (`AppWindow::sheet`, `View::sheet_chosen`). Moved without being drawn again
- [x] Spinner for work of unknown length (`spinner`)

### Menus and touch
- [x] Long-press context menu (`Menu`, `View::context_menu`). Drawn once, then grown and faded in as a whole; what moves over the page takes one step a picture of the screen
- [x] Scrolling with fling, spring-back and a position bar (`Scroll`, `scrolled`)
- [x] Smooth scrolling: only the pieces are moved while a page scrolls, the page behind them is sent again only when it changed (about 50 frames a second on the phone)
- [x] Pull down to refresh (`View::refresh`, `can_refresh`)
- [x] Quick swipe left or right on a page (`View::swipe`)
- [x] Back (`View::back`)
- [x] Raw touches for an app's own drawing (`View::pointer`)

### App window
- [x] Page transitions: forward, back, rise (`transition`)
- [x] Full screen (`set_fullscreen`)
- [x] Surfaces for a viewfinder or video (`surface`, `see_through`)
- [x] Vibration (`vibrate`)
- [x] Animation (`View::animating`), timed between the clock's ticks so that it does not stutter at 60 pictures a second (`Frame::animation`; the toolkit's own movement too)
- [x] Own drawing with the command list (`list`, `polygon`)

### Look
- [x] Follows Look & feel by itself: Magic, wallpaper, particles
- [x] Icons: Wi-Fi, Bluetooth, display, look, sound, battery, storage, apps, user, time, about, lock, chevron, check, airplane, record, code, letter, add, delete, search, share, edit, close, play
- [x] An app's own tile icon (`res/icon`)

### Time
- [x] Time zones with summer time, local time and date (`clock::local`, `civil`, `date_text`)
- [x] Large time figures (`clock::figures`)

### Accessibility and languages (Settings > Accessibility & language)
- [x] Larger text (118 %)
- [x] High contrast
- [x] Western European letters, the euro sign, emoji in text
- [x] Translations of the system's own words into German, French, Spanish, Dutch, and tables for an app's own (`lang`)

## Not implemented

- [ ] Screen reader: the system has no speech voice yet
- [ ] Right-to-left languages: the fonts have no Hebrew or Arabic, and there is no text shaping
- [ ] Sideways (landscape) screen: the window service and touch would have to turn with it
- [ ] Translations of the apps' own texts (only the system's words are translated)
- [ ] Automatic autocorrect, suggestions in other languages than English
- [ ] Emoji beyond the 30 on the keyboard

## Where Magic goes
Magic shows what is chosen or on: the chosen item of a dropdown, the radio dot, the stepper's number, switches, checkboxes, sliders. The date and time pickers have none. What is pressed to act (buttons, Done, Cancel, minus, plus, the dropdown's box) is grey.
