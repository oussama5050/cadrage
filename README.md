# Cadrage

A screen recorder for Windows. It records the screen, a region, a window, a game, a meeting,
a camera or only sound, takes screenshots, and edits and compresses the results.

The engine is written in Rust and the interface uses Tauri. The setup is under 4 MB, and recording
1080p at 60 fps on a graphics card takes about 195 MB of memory for the whole program.

![The record page in the Compact look](docs/images/record.png)

## Contents

- [Install](#install)
- [Features](#features)
- [Test results](#test-results)
- [What was not tested](#what-was-not-tested)
- [Shortcuts](#shortcuts)
- [Build it yourself](#build-it-yourself)
- [Licence](#licence)

## Install

Cadrage needs 64-bit Windows 10 or 11.

Download one of these files from the [releases page](https://github.com/oussama5050/cadrage/releases).

| File | For |
|---|---|
| `Cadrage_0.1.2_x64-setup.exe` | Installs for your user, without administrator rights. Adds Cadrage to the Start menu. |
| `Cadrage_0.1.2_x64-portable.zip` | Needs no installation. Extract it anywhere and open `cadrage.exe`. Its settings stay in its own folder. |

The files are not signed, so Windows SmartScreen may warn about an unknown publisher.

The interface uses Microsoft Edge WebView2, which is part of Windows 11 and of most Windows 10
computers. The setup downloads it if it is missing. The portable copy does not.

## Features

### Record

- **Full screen**, one of several screens, or all of them in one video
- **Region**, drawn with the mouse, free or as 16:9, 4:3, 9:16 or 1:1
- **Window**, which is followed when it moves
- **Game**, up to 144 fps, started with a shortcut inside the game
- **Meeting**, which brings quiet and loud voices to the same level
- **Camera**, alone or in a circle or rectangle over the video
- **Sound only**, as MP3 or WAV

Computer sound and microphone have their own device, volume and mute. Each can be turned on in the
middle of a recording, and saved on a separate track for editing.

A small bar shows the time and the size of the file. It pauses and stops, mutes the microphone or the
computer sound, and is never in the video. Its menu shows the time left on the disk, volumes, drawing
tools and a text to read.

<img src="docs/images/bar.png" width="301" alt="The floating bar">

Recordings can start or stop at a set time. Shortcuts and mouse clicks can be shown in the video;
the letters you type never are, so passwords stay private.

### Take screenshots

Capture the screen, a region, a window, or a long page that scrolls by itself. Add arrows, boxes,
drawings and text, hide private parts, crop, and copy the text out of a picture. Screenshots you
did not save stay in the history for 7, 15 or 30 days.

![A screenshot with an arrow, a box and a hidden word](docs/images/screenshot.png)

### Edit and compress

Trim, split, remove parts and join files. Remove background noise, or adjust the voices of a
meeting afterwards. The result is always a new file; the original does not change.

![The edit page](docs/images/edit.png)

Compress one video or many in one go. A copy is kept only if it is at least 10% smaller.

![The files page](docs/images/files.png)

### Two looks, two languages

The interface comes in English and French. Settings switches between Compact, above, and Classic:

![The record page in the Classic look](docs/images/classic.png)

### Formats

| Format | Recording | Compressing |
|---|---|---|
| H.264 | Every computer | Every computer |
| H.265 | Needs a graphics card that supports it | Needs a graphics card that supports it |
| AV1 | Needs NVIDIA RTX 40, AMD RX 7000, Intel Arc or newer | Every computer, but slow without such a card |

H.264 is the default, because the file survives when the program or the computer stops suddenly.
An H.265 or AV1 recording is lost in that case.

## Test results

Measured in December 2026 on one Windows 11 desktop computer. "Graphics card" means a separate card,
and "integrated graphics" the graphics inside the processor. Most recordings were short, from a
few seconds to about a minute. Other computers will give other numbers.

Memory, recording and file size were measured again for version 0.1.2. The other numbers come from
version 0.1.0, because those parts have not changed since.

### Memory

Whole program, including the WebView2 processes of the interface. This is memory that only
Cadrage uses.

| State | Memory |
|---|---|
| Record page | 125 MB |
| Files page with 30 videos | 173 MB |
| Recording 1080p at 60 fps | 194 MB |
| Waiting beside the clock | 153 MB |

The engine alone, without the interface:

| Work | Peak |
|---|---|
| Recording 1080p at 60 fps, graphics card | 47 MB |
| Recording 1080p at 30 fps, integrated graphics | 155 MB |
| Recording 1080p at 30 fps, no graphics card (simulated) | 375 MB |
| Compressing 1080p, graphics card | 109 MB |
| Compressing 1080p, no graphics card (simulated) | 351 MB |

Memory did not grow during a 30 second recording. From these numbers, a computer with 8 GB should
have enough memory, also without a graphics card. It was not tried on one.

### Recording

| Test | Result |
|---|---|
| 1080p at 60 fps | No frame lost |
| 1080p at 144 fps | No frame lost, 0 to 15 of 721 repeated in three runs |
| 4K at 60 fps | No frame lost or repeated |
| 4K at 120 fps, H.265 | No frame lost, at most 1 of 601 repeated |
| 1080p at 120 fps with every processor core busy (version 0.1.0) | No frame lost, 1 repeated |
| 1080p at 60 fps on integrated graphics, H.264 | No frame lost |
| 1080p at 60 fps on integrated graphics, H.265 | None lost in two runs, 28 of 301 in two others |
| 1080p at 60 fps without a graphics card (simulated) | No frame lost |
| Sound compared with picture (version 0.1.0) | About 0.02 s apart |
| Program killed while recording H.264 | The file still plays |

### Sound

| Test | Before | After |
|---|---|---|
| Soft and loud speech of one person, Meeting mode | 22 dB apart | About 3 dB apart |
| A loud and a quiet speaker (computer voice), Meeting mode | About 27 dB apart | About 4 dB apart |
| Room noise in the same recording | −61 dB | About −72 dB |
| Added noise between sentences, noise removal | −35 dB | −66 dB |

### Files and pictures

| Test | Result |
|---|---|
| Compressing two videos, 78 s together | 148 MB to 46 MB in about 7 s |
| Recording text that stands still and scrolls, 1600x900 at 30 fps, "Standard" | 0.7 Mbit/s; 2.1 Mbit/s in version 0.1.1 |
| AV1 compared with H.264, both "Smallest" | About 38% smaller at similar quality |
| Sound after cutting and joining | About 0.003 s apart |
| Long page | One picture 4926 pixels high in 7 s |
| Numbers read from a picture | 149 of 150 right |

There are 56 automatic tests. `cargo test` runs them.

## What was not tested

- AMD graphics cards and processors
- A computer that really has no graphics card, or only 8 GB of memory
- Several real screens, and display scales other than 100%
- Real games. Some games in exclusive full screen may give a black picture
- Real calls with other people
- Recordings of many minutes or hours
- Recording in AV1

[docs/FEATURES.md](docs/FEATURES.md) explains how each part works, with its known limits.

## Shortcuts

All of them can be changed in Settings.

| Action | Shortcut |
|---|---|
| Start or stop recording | Ctrl + Shift + F9 |
| Pause | Ctrl + Shift + F10 |
| Screenshot of a region | Ctrl + Shift + F8 |
| Draw on the screen | Ctrl + Shift + F7 |
| Mute the microphone | Ctrl + Shift + F6 |

Videos and sound go to `Videos\Cadrage`, screenshots to `Pictures\Cadrage`. Both can be changed.

## Build it yourself

You need Windows, [Rust](https://rustup.rs) 1.95 or newer with the Visual Studio C++ build tools,
and [NASM](https://www.nasm.us) for the AV1 encoder.

```
cargo run --release --bin cadrage
cargo test
```

To make the setup and the portable copy in `dist`, you also need Python 3.11 and Node.js:

```
python tools/package.py
```

| Folder | Content |
|---|---|
| `crates/recorder-core` | Capture, sound, encoding, editing |
| `crates/recorder-app` | The program and its interface |
| `crates/recorder-cli` | The engine on the command line |

## Licence

Copyright © 2026 oussama5050

Cadrage is free software under the [GNU General Public License, version 3](LICENSE). You may use,
study, change and share it. If you share a changed version, you must share its source code under
the same licence. It comes without any warranty.

Cadrage uses other open source software. [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) lists it.
