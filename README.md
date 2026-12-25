# Background Remover

Removes the background of pictures and splits them into separate parts, on your own graphics card. Drop a picture onto
the window, straight from the browser if you like, and drag the finished cutout into any other app or folder.

Your pictures never leave the computer. The AI models are downloaded once, when they are needed for the first time.

![Removing a background, and splitting a picture into parts](assets/screenshot.png)

## What it can do

**Remove background** works without any input. Two models are available:

| Model | Good for | Download | Graphics memory |
| --- | --- | --- | --- |
| BEN3 (default) | People, animals, products | 216 MB | 2.6 GB |
| Lucida | Glass, glow, smoke, logos and drawings, because see-through areas stay see-through | 471 MB | 3.4 GB |

Lucida sometimes finds no subject at all in ordinary photos. The app then suggests BEN3.

**Split into parts** cuts a picture into the things in it. Click parts to select them, then save, copy or drag them. If
something is missing in the list, click it in the picture or draw a frame around it. To correct a part, select it. Then
Shift + click adds what is under the pointer, for instance another part, and a right-click takes something away. Every part
gets its precise edges, including hair, from the background model.

You can also describe what you want in English, such as "cat" or "man with axe and red cape". What the thing holds or wears
becomes part of the cutout. A comma separates several searches. If nothing clearly matches, the app offers its closest
guess.

| Model | Used for | Download | Graphics memory |
| --- | --- | --- | --- |
| SAM 2.1 | Automatic splitting and clicks | 456 MB | 1.7 GB |
| SAM 3 (optional) | Finding things by words | 1.4 GB | 2.2 GB |

Only one model is in graphics memory at a time, and it leaves after a minute without work. The settings can change that
to right away or ten minutes. The number at the top right shows the current use, and a click on it frees the memory at
once. If the graphics card has no room left, the processor does the work, which takes longer.

## Getting pictures in and out

- **In:** drag pictures from a browser or folder, paste with Ctrl+V (pictures, files, or the address of a picture), or
  open them with Ctrl+O. Several at once are fine.
- **Out:** drag the preview, the picture itself or a part into any program that takes files. Or press Save, or Ctrl+C.
  Dragging one selected part takes all selected parts along.
- Results are PNG files with transparency. They go to `Pictures\Background Remover` unless you choose another folder.

Some websites do not hand out their pictures to other programs. In that case use "Copy image" in the browser and paste.

## Keys

| Key | What it does |
| --- | --- |
| Ctrl + O, Ctrl + V | Open, paste |
| Ctrl + C | Copy the picture without its background, or all selected parts as one picture |
| Ctrl + S, Ctrl + Shift + S | Save, save under a new name |
| Ctrl + A, Delete, Esc | Select all parts, remove the selected ones, clear the selection |
| Space (hold) | Show the original |
| Mouse wheel, middle button | Zoom, move the picture |
| Ctrl + drag | Draw a frame even when it starts on a part |
| Shift + click, right-click | Add to the selected part, take away from it |

## Get the program

`background-remover.exe` is a single file for Windows 11 and needs no installation. It is made for any graphics card with
DirectX 12, from NVIDIA, AMD or Intel, and so far tested on an NVIDIA card. To build it you need
[Rust](https://rustup.rs) and the Visual Studio C++ build tools. In the project folder, run:

```powershell
powershell -ExecutionPolicy Bypass -File tools\get-runtime.ps1
```

```powershell
cargo build --release
```

The first command fetches ONNX Runtime and DirectML and is needed only once. The finished program is
`target\release\background-remover.exe`. It is not signed, so Windows may show a warning on other computers. There,
"More info" and then "Run anyway" starts it.

Settings and models are in `%LOCALAPPDATA%\BackgroundRemover`. To remove the app, delete that folder and the program.

## Internet use

The app connects to the internet only for two things: to download models from Hugging Face, and to fetch a picture whose
address you drop or paste. No account or API key is needed. If a download fails, the message has a button that opens the
model's page.

## Tests

`cargo test --lib` runs the unit tests. The programs in `examples/` check the rest without disturbing the user:

| Example | What it checks |
| --- | --- |
| `ui_check` | The whole window with simulated input and real dragging, on a desktop that is never shown. Saves pictures of it |
| `exchange_check` | Clipboard (a private one), dragging, and pictures from the web |
| `first_start` | The finished program with an empty data folder, including the download |
| `engine_check` | The models on one picture, on the graphics card or the processor |
| `bench` | Speed and graphics memory of a single model file |

## Source overview

| File | Content |
| --- | --- |
| `app.rs`, `ui.rs`, `ui/` | The window and what its buttons do |
| `worker.rs` | Background work, one job at a time |
| `engine.rs`, `runtime.rs` | Running the models |
| `models.rs`, `patch.rs` | Downloads, checksums and the changes to the models |
| `matting.rs`, `parts.rs`, `words.rs` | Edges, sorting out parts, text for SAM 3 |
| `exchange.rs`, `web.rs` | Dragging, clipboard and pictures from the web |

## How the models fit into so little memory

The original files need up to 6.5 GB on the graphics card. After the download, the app rewrites the calculation steps
around the weights, and the weights stay as they are. `tools/optimize_models.py` has the changes and the reason for each
one. `assets/patches` holds only the difference to the originals, so this project passes on no weights.

## Licences

The models and libraries have their own licences, in the folder `licences` and behind a link in the settings. All of them
allow commercial use. The DINOv3 License (BEN3) and the SAM License (SAM 3) come from Meta and have extra conditions, for
instance no military use. Read them before you build a product on top of the results.

The interface uses [Slint](https://slint.dev) under its royalty-free licence, which asks for the "Made with Slint" badge
in the settings to stay. All other libraries are listed in `Cargo.toml` and are under permissive licences.
