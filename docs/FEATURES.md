# Features and decisions

Windows desktop app. Rust core, Tauri UI.

## Features

### Capture
- Full screen, with monitor selection, or all screens in one video
- Region, with 4:3, 16:9, 9:16 and 1:1 presets
- Single window, following it when it moves
- Reuse the last region
- Webcam, alone or as an overlay
- Audio only
- Game mode with high frame rates
- Meeting mode: a window or the whole screen, with all voices equally loud

### Audio
- Choices: no sound, system only, microphone only, both mixed, both mixed plus separate tracks
- Device selection for each source
- Independent volume and mute for each source
- Optional separate tracks for system audio and microphone

### While recording
- Global shortcuts; show key presses and clicks in the video
- Teleprompter window that is excluded from the recording
- Timer and scheduled start/stop
- Floating bar: elapsed time, file size, time left on the disk, pause, stop, mute and volume
- Drawing on the screen
- Recovery of the recording after a crash or power loss

### Screenshots
- Full screen, region and window; save and copy
- Annotation: arrows, text, blur
- Scrolling capture
- Text extraction (OCR)

### Files and tools
- Recordings list: thumbnails, play, rename, delete
- Quick editor: trim, cut, merge
- Video compressor
- Microphone noise removal

### Quality and formats
- 30, 60 and 120+ fps; up to native 4K
- MP4 with H.264 (default), H.265 or AV1 where the hardware supports it
- MP3 or WAV for audio only
- Calm pictures take little room: each quality has a finest quantizer (`Quality::finest_quantizer`)
  besides its bitrate, so encoders stop where nobody sees a difference. Busy pictures still get
  the whole bitrate. Some drivers ignore the limit; their files stay as large as before.

### Interface
- English and French only
- Sidebar plus large record button, with our own colours, icons and name

## Engine decisions
- Capture uses Windows Graphics Capture directly, and encoding uses Media Foundation.
  Windows writes several audio tracks and uses the graphics card by itself.
- H.264 recordings are fragmented MP4, so they stay playable if the program is killed.
  Windows refuses H.265 and AV1 in fragments, so those are plain MP4 and are lost if the
  program is killed. The settings page says so, and H.264 stays the default.
- The codec list shows all three, but those that cannot be recorded are disabled with the
  reason. AV1 needs NVIDIA RTX 40, AMD RX 7000, Intel Arc or newer. A listed encoder must first
  encode a few pictures, because some drivers list an AV1 encoder that does not work.
- Finished videos can be converted to AV1 on every computer. `rav1e` does it on the processor
  when the graphics card cannot (building it needs NASM). In a test, 5 s took 7 s for
  "Smallest" and 17 s for 1080p 60 fps. "Smallest" was 28 to 38 % smaller than H.264 with
  the same measured quality. Random noise does not reach the estimated size.
- Without a graphics card, Windows draws and encodes H.264 with the processor. In a test,
  1080p 60 fps lost nothing; slower processors are not tested. H.265 is then not offered.
- Two looks, chosen in the settings: "Classic" (light, 980 x 704) and "Compact" (charcoal and
  red, 900 x 480, own title bar, a strip of tools on the record page). `ui/base.css` names
  colours by what they are for; a look changes those. The layout of the second one is in
  `ui/compact.css`. The size and the title bar are in `windows_setup::Frame`.
- A thin red line with stronger corners shows what will be recorded while the main window has
  the focus (`outline.rs`). Around a region it stays during the recording. It is never in
  recordings or screenshots.
- All screens together are one capture per screen, copied into one picture as they are arranged
  in Windows. H.264 stops at 4096 pixels of width, so wider desktops are saved in H.265, or
  refused if the graphics card cannot write it. A lost screen keeps its last picture.
- The camera is an ordinary window (`camera.html`) over the recorded area, so it is recorded with
  the screen. The Camera tab records that window alone, without mirroring. WebView2 moves a
  playing video to its own layer after a moment, which ignores `border-radius` and `clip-path`;
  a mask prevents that. The camera is off at every start.
- The live levels move while the record page can be seen, also behind another window, and during a
  recording, where they show the sound that is recorded. A minimized or hidden window opens no input.
- The microphone or the system sound can be turned on in the middle of a recording that began without
  it. With separate tracks it also gets its own, because files with them always have all three.
- The files page lists everything, or only videos, sounds or screenshots.
- "Record with" in the settings chooses the graphics card (default) or the processor for
  recordings. Without a graphics card, the first is disabled. Screenshots, editing and
  compressing always choose by themselves. Both options show the names Windows reports for
  this computer, read at every start and never stored.
- `CADRAGE_GRAPHICS=software`, or part of the name of a card such as `Intel`, selects what is
  used. Run `cargo test` with NVIDIA, Intel and software before a release.
- H.265 is tagged with the sRGB curve. With the BT.709 tag, Edge showed files from NVIDIA cards
  too dark.
- Key presses and clicks are drawn into the picture on the graphics card. Plain letters and
  digits are never shown, so passwords stay private. Neither are the app's own shortcuts.
- Separate tracks keep the original sound; muted sound is silent on every track. Windows plays
  the last sound track of a file and most other players the first enabled one, so the mix is
  written last and the others are marked as not enabled (`main_sound.rs`). Readers recognize
  the mix by its higher bit rate; in older files all rates are equal and the mix comes first.
- Meetings record the computer and the microphone, clean both, bring them to about -18 dB
  (`leveler.rs`) and keep both originals. These choices are separate from other recordings.
  Volume holds still in pauses, so noise is not raised. People who speak at once cannot be
  told apart, because the meeting program mixes them.
  Checked with a real voice: soft, normal and loud speech went from 22 dB
  apart to 3 dB, and the headphones left no echo.
- The Edit page can mix the originals again: automatic, by hand or original volume and noise
  removal for each. Listening first makes a short sound file in the data folder.
- The reminder to tell everyone about the recording is off by default.
- Windows stamps Bluetooth playback with the time the headphones will play it. The engine
  removes that delay (about 245 ms measured), so sound matches programs that do not
  compensate for it, such as games.

- Text recognition is the one in Windows: local, no download, one language at a time, and only
  languages installed in Windows. Pictures are doubled first, because small letters are read
  better then. Windows lists Arabic words from left to right; the engine puts them in order.
- Scrolling capture turns the mouse wheel and compares brightness in 160 columns to find how far
  the page moved. Bars that stay at the edges appear once. It ends when nothing moves, on Esc,
  when the mouse is moved, or at 30 000 rows or 60 million pixels.
- COM stays loaded once used. Unloading it while Windows still ran capture threads crashed the
  program once.

- Edited files are encoded again and written as plain MP4, which every player accepts. The
  first part decides picture size and frame rate; other shapes get black borders. Tracks
  stay separate only if every part has the same number of them.
- Noise removal is RNNoise through the `nnnoiseless` crate: local, no download, 10 ms delay.
  It keeps voices only, so it also damages music. Computer sound on its own track is left
  alone. In a test it lowered noise between sentences from -35 to -66 dB; before the
  first word it only removes a part (6 dB on pure noise).

- Memory: hidden and minimized windows ask WebView2 for its low memory target
  (`windows_setup::rest`). Lists load small pictures only near the visible part and keep them at
  the size on the screen. The README has the numbers.
- `tools/package.py` makes the setup (NSIS, per user) and the portable copy. `portable.txt` beside
  the program moves its data to the folder `data` there. The files are not signed.
- `THIRD-PARTY-LICENSES.txt` ships with both. Run `tools/third_party_licenses.py` after changing
  dependencies.

## Interface decisions
- Settings ends with About: version, project page, licence and used software. The logo leads there.
- Added on 2026-12-31:
  - The language moved from the sidebar to Settings, General.
  - Closing the window leaves the program beside the clock (can be turned off). Its icon has a
    menu; a left click opens the program, or shows and hides the bar while recording. Quit is
    disabled while recording. The bar also comes back when the main window is opened.
  - "Start with Windows" writes the `Run` value of the user with `--background`, off by default.
  - One copy runs per data folder; starting another one shows the first.
  - Click marks, keys and the preview use pine in Classic and charcoal in Compact.
- Added on 2026-12-30 after the first test:
  - The region picker has a Copy button (Ctrl + C) for screenshots, which saves no file.
  - Videos and sound go to `Videos\Cadrage`, screenshots to `Pictures\Cadrage`
    in the user folder, not in OneDrive; both can be changed and reset. The Files page lists both folders.
  - The floating bar is a pill of about 300 x 44 with the time, size, microphone, computer sound, pause and stop.
    The dots open the rest: time left, volumes, drawing and the text. The window always has the
    size of what is visible, and grows upwards when there is no room below. With less than
    10 minutes left on the disk, the time left takes the place of the size.
  - Cancelling a screenshot after drawing its region also keeps the picture in the history, with
    a short message. A setting turns this off. A cancelled long page is not kept.
  - Every screenshot goes to the history (`history` in the data folder) with its drawings, also
    one that is only copied. Saving takes it out. The rest is deleted after 7, 15 (default) or
    30 days, at the start of the program and with each new screenshot. While recording,
    screenshots are saved at once instead. The one that was open comes back at the next start.
  - Overlays leave one row of pixels free, because game helpers take a window that covers the
    whole screen for a game. "Game mode" (off by default) lets them cover all of it when a
    full-screen program is in front, so such helpers stay visible.
  - All five shortcuts can be changed and reset, including the new one that mutes the microphone.
  - Clicks are marked as Ring, Focus or Sparks. The preview in Settings (`ui/preview.js`)
    repeats the formulas of `input_display.rs`; change both together.
  - The bar sits in the bottom right corner and measures the file once a second.
    A recording needs 400 MB of free space to start, and is stopped and saved at 300 MB.
  - Files has a Compress button for each video, and one for other files. It can write H.265.
  - Several videos can be chosen and compressed one after the other. A file that fails is named
    and skipped; a full disk ends the work. A recording goes first, so the work waits for it.
    Stopping keeps the finished copies. Copies are named after the original with "(compressed)",
    and are not saved unless they are 10% smaller. "All" leaves out videos compressed before.
    The originals stay until the user presses the button that moves them to the Recycle Bin. It
    is offered only for files in the program's folder, and first checks that each copy can be
    read and is as long as its original.
- One Edit page holds the quick editor, the compressor and noise removal. It always writes a
  new file, never over the original.
- The page may only play files from the recordings folder or ones picked in the file dialog.
- Sound recordings are one mixed MP3 or WAV file. Separate tracks need a video file.
- A scheduled recording needs the app open; it keeps the computer awake until then.
- Pictures taken by shortcut during a recording are saved directly, because the editor
  would cover what is being recorded. The region picker is left out of recordings too.
- "Hide with blocks" uses few, large, averaged blocks, so hidden text cannot be recovered
  easily.
- `crates/recorder-app` is a Tauri 2 app with plain HTML, CSS and JavaScript in `ui/`, so
  there is no JavaScript build step. All interface text is in `ui/i18n.js`.
- Working name: Cadrage. Palette: mist, pine, tally red, lens yellow. Font: Bahnschrift,
  which comes with Windows. The signature is the to-scale map of the screens with
  viewfinder corners around what will be recorded.
- Windows: main, floating bar, region picker, drawing board, text to read. Only the drawing
  board appears in recordings. It owns the bar and the text, so drawings never cover them.
- Drawing works for screens and regions. Window and game recordings contain only that window.
- The Game tab records the window in front when the shortcut is pressed, at its own frame
  rate and without a countdown. The bar hides after 3 seconds and never takes the keyboard.
- The region tab keeps the last region, so there is no separate "last region" button.
- `CADRAGE_DATA_DIR` moves preferences and web data to another folder for tests.

## Known limits
- Text recognition confuses some signs, such as `$1,` read as `Sl`. The window says to check.
- Scrolling capture starts where the page is and only goes down. It needs a page that reacts to
  the mouse wheel. Parts that keep moving, such as videos, can end it early.
- The editor takes MP4, MP3 and WAV. Videos from phones that are stored rotated, and MP4 with
  codecs other than H.264, are not tested.
- The edit preview plays the original sound; noise removal is only heard in the new file.
- The interface was tested on one screen at 100% scale. Recording several screens was only
  tested with two windows as sources, not with real screens. Other scales are not tested.
- A phone used as camera through Windows took about 10 seconds to send its first picture.
- Video players that delay their picture for Bluetooth headphones may be recorded with sound
  slightly early. Not tested yet.
- Starting takes about 2 seconds, and longer when the processor is fully busy. Prepare the
  engine before the user presses record when building the interface. The app hides this
  behind its countdown.
- Recording AV1 is not tested. The files are
  written like the converted ones, which were tested in Edge and in Windows.
- AMD graphics cards are not tested.
- Game mode was tested with a plain test window, not with a real game. Games in exclusive
  full screen may hide the bar or give a black picture.
- Keys pressed in programs that run as administrator may not appear in the video.

## Checking the engine
```
cargo test
cargo run --release --example sync_test -- <new file.mp4> 10
cargo run --release --bin recorder-cli -- record <new file.mp4> --audio separate --seconds 5
cargo run --release --bin recorder-cli -- info <file.mp4>
cargo run --release --bin recorder-cli -- export <new.mp4> --clip 0,5,<a.mp4> --clip 2,4,<b.mp4>
cargo run --release --bin recorder-cli -- scroll <new.png> --region 110,90,970,840
cargo run --release --bin recorder-cli -- read <picture.png> --language en-US
cargo run --release --bin cadrage
```
`frame_test` records its own numbered window and counts lost and repeated pictures:
`cargo run --release --example frame_test -- <new.mp4> 120 h265 3840 2160`. With a separate
graphics card, no picture was dropped at 1080p 144 fps, 4K 60 fps, 4K 120 fps, or at
1080p 120 fps with every processor core busy; at most 4 of 720 were repeated.

`sync_test` shows a flashing square and beeps. Other loud sound can hide some beeps.
