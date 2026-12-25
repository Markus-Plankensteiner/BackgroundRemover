# Background Remover

Windows app that removes backgrounds and splits pictures into parts with local AI models. Rust, Slint for the window,
ONNX Runtime with DirectML for the models.

Start with [README.md](README.md). It covers what the app does, how to build it, and which source file does what. This
file has what you need on top of that to work on the code.

## Build

`runtime/` is not in version control. If it is missing, run `tools/get-runtime.ps1` once. Windows locks a program file
while it runs, so `cargo build --release` fails while the app is open from `target\release`. Ask the user to close it.
`cargo check`, `cargo test` and the examples build into `target\debug` and always work.

## Checks

| Command | When | Notes |
| --- | --- | --- |
| `cargo test --lib` | After every change | About a second once built |
| `cargo run --example ui_check -- <out> <picture with two cats> <other picture>` | After changes to the window or the worker | Needs `BACKGROUND_REMOVER_DATA` and all models in that folder. Takes a minute. Look at the pictures too |
| The same with `keys` at the end | After changes to shortcuts, text fields, or clicks that correct a part | Has its own clipboard |
| The same with `"find=man with hat"` at the end | After changes to the search by words | Searches the other picture. Look at the copied result |
| `cargo run --example exchange_check -- clipboard`, then `drag` | After changes to `exchange.rs` | Uses a clipboard and a desktop of its own |
| `cargo run --example engine_check -- <out> <picture> ben3 refine split "words=cat"` | After changes to the engine or the models | Add `cpu` to compare with the processor |
| `cargo run --example first_start -- target/release/background-remover.exe <new folder> <picture> <result.png>` | Before a release | Downloads 216 MB |

Rules for tests:

- Set `BACKGROUND_REMOVER_DATA` to a test folder. The Claude desktop app gives programs started from its shell a private
  copy of AppData, so without it you test against something the user never sees.
- Stay away from the user's clipboard, pointer and windows. `examples/shared/mod.rs` has a desktop that is never shown.
- Measure graphics memory one program at a time.

## How it runs

- **Main thread:** Slint and everything in `app.rs`. Other threads reach it through `on_ui`.
- **Worker thread:** owns the engine and does one job after another, so only one large model is ever loaded.
- **Pick thread:** SAM's small second half, on the processor. It answers clicks and hovering in about 0.03 seconds. Every
  click gets an answer, while a newer hover question replaces an older one.
- **Short threads:** opening pictures, downloads, saving.
- `app::ensure` is the center: it looks at what the user currently sees and starts whatever is missing for it. Call it
  after every change to the state.

## Things that are easy to break

- **Overflow on the graphics card.** DirectML really calculates in 16 bits where the processor quietly uses 32. BEN3
  returned an empty picture that way. Compare both results after any change to a model. `engine::valid` turns invalid
  numbers into an error, and the processor then takes over.
- **DirectML's gaps.** It has no `GridSample` of operator set 20 and refuses `Reshape` with `allowzero`. Such steps either
  fail or silently run on the processor and get very slow. `bench ... profile=file` shows where each step runs.
- **Scaling a part of a mask.** `Plane::scale_part` scales one direction after the other on purpose. `fast_image_resize`
  5.5 mixes up rows at some positions when it does both at once, and a release build does not notice.
- **Neighbours in the cutout.** The background models also see whoever stands next to the selected thing.
  `matting::strangers` takes them out again. Compare hair, fur and thin things with both models after changing it.
- **Keyboard.** A Slint text field keeps the keyboard until something takes it back, and then no shortcut works. Everything
  that can be clicked therefore counts up `Keyboard.returns`.
- **SAM 3 and descriptions.** It says that most descriptions are not in the picture at all, although the right thing gets
  the best score. `Engine::find` works around that. Try several pictures and wrong descriptions after changing it.
- **Checksums.** `models.rs` pins the exact revision and checksum of every download and of every patched file. After
  changing `tools/optimize_models.py`, write new patches with `tools/make_patch.py` and update them.
- **Dragging out.** Windows takes over the mouse until the button is released. `exchange::drag_out` therefore starts from
  a message of its own, and `app.rs` tells Slint afterwards that the button is up.
- **Licences.** The texts in `licences/` have to stay inside the program.
