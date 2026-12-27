# Handoff: install llama.cpp from Zed

Delete this file when the work is done.

## State

Zed builds with these changes. The tests with `local_` in their name pass (29), including installing from small test archives. Not done: trying it in a running Zed, a real download from GitHub, the full `agent_ui` tests, clippy, and Windows.

## Done (all in `crates/agent_ui/src`)

- `local_engine_install.rs`: picks the download, downloads and unpacks it, and puts it in `<Zed data folder>/llama.cpp/program`. It replaces an earlier install and adds NVIDIA's libraries next to the program.
- `local_engine.rs`: `ProgramSource` says where `llama-server` comes from. Order: the path chosen in the settings, the one Zed installed, the PATH.
- `local_models.rs`: `install_engine` (starts the server afterwards), `cancel_install`, `detect_program`. `nvidia-smi` is now also asked for the used memory.
- `local_agents_ui.rs` and `local_server_ui.rs`: "Install llama.cpp" button on both tabs when no program is found, with progress and Cancel on the Server tab.
- `local_agents_ui.rs`, `render_memory`: one bar for GPU memory and one named RAM. A GPU without its own memory shows one bar named memory.

## Left

1. Require the SHA-256 that GitHub gives. Now it is checked when present, but a missing one is accepted (`asset.digest` in `install_build`).
2. Look at the page in a running Zed: the install button, progress, Cancel, errors, and the two memory bars.
3. Test on Windows: install, start, get an answer from a small model, stop. Check that stopping leaves no `llama-server.exe` behind.
4. Check that "fits" is right (`Hardware::fit` in `local_models.rs`). With a separate GPU, "fits" means it fits in GPU memory, and "tight" means it needs RAM too.
5. Run the `agent_ui` tests and clippy, and add a line about installing to `docs/src/ai/use-a-local-model.md`.

## Which download fits which PC

From the releases of `ggml-org/llama.cpp`. They are all marked as pre-release. Names as in b12939; the CUDA numbers can change, so the code only looks at the major version.

| PC | Files |
| --- | --- |
| Windows x64, NVIDIA, driver 580 or newer, RTX 20 or GTX 16 series or newer | `llama-<tag>-bin-win-cuda-13.5-x64.zip` and `cudart-llama-bin-win-cuda-13.5-x64.zip` |
| Windows x64, NVIDIA, older driver (from 528) or older GPU | `llama-<tag>-bin-win-cuda-12.4-x64.zip` and `cudart-llama-bin-win-cuda-12.4-x64.zip` |
| Windows ARM64, NVIDIA | `llama-<tag>-bin-win-cuda-13.5-arm64.zip` and `cudart-llama-bin-win-cuda-13.5-arm64.zip` |
| Windows, other or no GPU | `llama-<tag>-bin-win-vulkan-x64.zip` or `-arm64.zip` |
| Linux | `llama-<tag>-bin-ubuntu-vulkan-x64.tar.gz` or `-arm64.tar.gz` |
| macOS | `llama-<tag>-bin-macos-arm64.tar.gz` or `-x64.tar.gz` |

The driver and GPU limits (580, 528, compute capability 7.5) were not looked up again; check them in NVIDIA's CUDA documentation. The architecture is that of the Zed build, so an x64 Zed on an ARM PC picks the x64 file.
