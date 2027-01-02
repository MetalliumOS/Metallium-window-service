# UI toolkit progress

What the toolkit (`crates/metallium-window`) has and what it does not have yet. Update this file in the same change that adds, removes or changes a control: move the line from **Not implemented** to **Implemented**, and show it in the Toolkit app.

Last checked against the code: 2027-01-02.

## Implemented

### Controls
- [x] Button (`button`)
- [x] Switch, and a row with a switch (`switch`, `switch_row`)
- [x] Checkbox (`checkbox`)
- [x] Radio button (`radio`)
- [x] Dropdown (`dropdown`, opening `Pick::List`)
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

### Text input
- [x] Single-line text field with cursor and hint (`TextField`, `text_field`)
- [x] Field of several lines: wraps, Enter breaks the line, tap places the cursor (`TextField::multiline`)
- [x] Copy, paste and clear from a long-press menu, on the whole field (`field_menu`)
- [x] On-screen keyboard: English QWERTY and two symbol layers, shift, repeating backspace, haptics
- [x] Hardware keys (`keymap`)

### Pickers (`AppWindow::pick`, `View::picked`)
- [x] Date (`Pick::Date`)
- [x] Time, 24 hours (`Pick::Time`)
- [x] One of a list (`Pick::List`)
- [x] Full colour: hue, saturation, brightness (`Pick::Color`)

### Messages
- [x] Dialog box, one or two buttons (`AppWindow::dialog`, `View::answered`)

### Menus and touch
- [x] Long-press context menu (`Menu`, `View::context_menu`)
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
- [x] Animation (`View::animating`)
- [x] Own drawing with the command list (`list`, `polygon`)

### Look
- [x] Follows Look & feel by itself: Magic, wallpaper, particles
- [x] Icons: Wi-Fi, Bluetooth, display, look, sound, battery, storage, apps, user, time, about, lock, chevron, check, airplane, record, code, letter, add, delete, search, share, edit, close, play
- [x] An app's own tile icon (`res/icon`)

### Time
- [x] Time zones with summer time, local time and date (`clock::local`, `civil`, `date_text`)
- [x] Large time figures (`clock::figures`)

## Not implemented

### Text
- [ ] Selecting part of a text
- [ ] Dragging to scroll inside a long text field (a tap on its top or bottom line moves it)
- [ ] Password field (the lock screen draws its own)
- [ ] List rows that cut their own long text

### Messages
- [ ] Short pop-up notice inside an app
- [ ] Panel that slides up from the bottom
- [ ] Spinner for work of unknown length

### Getting around
- [ ] Tabs (swipe between pages)
- [ ] Bottom action bar
- [ ] Search box

### Lists and pictures
- [ ] Swipe a row for actions
- [ ] Select several items
- [ ] Drag to reorder
- [ ] Grid
- [ ] Sideways scrolling
- [ ] Picture viewer with pinch to zoom

### Keyboard
- [ ] Other layouts and accented letters
- [ ] Emoji
- [ ] Suggestions and autocorrect
- [ ] Number pad and email keyboard on request

### Accessibility and languages
- [ ] Larger text
- [ ] Screen reader
- [ ] High contrast
- [ ] Translations
- [ ] Right-to-left languages
- [ ] Sideways (landscape) screen

## Suggested order
1. Tabs and a bottom action bar
2. Search box
3. Number pad and email keyboard, password field
4. Spinner and short pop-up notice

## Where Magic goes
Magic shows what is chosen or on: the row in a picker, the radio dot, the stepper's number, a picker's headline, switches, checkboxes, sliders. What is pressed to act (buttons, Done, Cancel, minus, plus, the dropdown's box) is grey.
