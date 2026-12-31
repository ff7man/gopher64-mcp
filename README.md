# gopher64-mcp

An agentic, developer-focused build of [Gopher64](https://github.com/gopher64/gopher64) (cross-platform Rust + `parallel-rdp` Vulkan Nintendo 64 emulator) with a built-in **Model Context Protocol (MCP) server**, **headless Vulkan execution**, **CLI PNG screenshots & MP4/WebM/GIF video+audio recording**, **programmatic controller input injection**, **live ROM reload/reset**, and a **MIPS64 VR4300 GDB stub** capable of debugging N64 ROMs as they load via PI DMA.

Full CLI, MCP, and GDB documentation: **[AGENTIC.md](./AGENTIC.md)**

---

## Agentic & Developer Features

* **Built-in MCP Server (`gopher64 mcp`)**: Self-contained JSON-RPC 2.0 stdio MCP server with 16 tools (`launch_rom`, `screenshot`, `record_start`, `record_stop`, `press_buttons`, `set_input`, `clear_input`, `step_frames`, `step_instructions`, `pause`, `resume`, `reset_rom`, `get_registers`, `read_memory`, `write_memory`, `set_breakpoint`, `get_logs`, `status`, `stop_rom`) — no external Python or Node runtime required.
* **Headless Vulkan Rendering (`--headless`)**: Runs `parallel-rdp` directly on Vulkan/MoltenVK offscreen with zero SDL window popup, zero audio device contention, and zero desktop focus theft.
* **Screenshots & Video + N64 Audio Recording**: Capture atomic PNG screenshots (`--screenshot`, `ctl screenshot`) and 4:3 resolution-normalized `.mp4` (H.264 + AAC), `.webm` (VP9 + Opus), or `.gif` clips (`--record`, `ctl record-start`/`record-stop`) with 48 kHz resampled N64 AI audio (requires `ffmpeg` on `PATH` for video encoding).
* **Live CLI Control (`gopher64 ctl`) & Input Scripting**: Step exact frames or CPU instructions, press/hold N64 buttons and analog sticks, inspect registers and memory, read `libdragon` `debugf`/ISViewer logs (`--force-is-viewer`), and trigger soft NMI resets, cold reboots, or `--reload` from disk.
* **MIPS64 VR4300 GDB Remote Serial Protocol (`--gdb`)**:
  * `--gdb-wait` halts at `0xBFC00000` before PIF/IPL3 runs; `--halt-at-entry` runs PIF + IPL3 and halts automatically at the ROM header entry point (e.g. `0x80000400`).
  * **DMA-safe execution breakpoints (`Z0`/`Z1`)** survive IPL3 and overlay PI DMA transfers.
  * **CPU + PI DMA hardware watchpoints (`Z2`/`Z3`/`Z4`)** trap on both CPU memory accesses and cartridge-to-RDRAM PI DMA loads (`watch *(int*)0x80000400`).

---

## Downloads

Prebuilt binaries for **Windows**, **Linux**, and **macOS** are available on the [**Releases**](https://github.com/ff7man/gopher64-mcp/releases/latest) page:

* **Windows (x86_64 & ARM64)**:
  * `gopher64-cli-windows-x86_64.exe` / `gopher64-cli-windows-aarch64.exe` — Console executable for MCP (`gopher64 mcp`), CLI (`--headless`), and `gopher64 ctl`
  * `gopher64-windows-x86_64.exe` / `gopher64-windows-aarch64.exe` — Full GUI + CLI build
* **Linux (x86_64 & ARM64)**:
  * `gopher64-linux-x86_64` / `gopher64-linux-aarch64` — Full GUI + headless CLI + MCP build
  * `gopher64-cli-linux-x86_64` / `gopher64-cli-linux-aarch64` — Lightweight CLI/headless/MCP build
* **macOS (Apple Silicon ARM64)**:
  * `gopher64-macos-aarch64.zip` — `Gopher64.app` bundle containing `Contents/MacOS/gopher64` (GUI), `Contents/MacOS/gopher64-cli` (CLI/MCP), and bundled `libMoltenVK.dylib`

---

## Quick Start

### 1. MCP Client Configuration (`mcp_config.json`)
```json
{
  "mcpServers": {
    "gopher64": {
      "command": "/path/to/gopher64-cli",
      "args": ["mcp"]
    }
  }
}
```

### 2. One-Shot Headless Screenshot & Video Capture
```bash
gopher64 rom.z64 \
  --headless --force-is-viewer --frames 180 \
  --input-script "wait:60,press:START:10,wait:60" \
  --screenshot boot.png \
  --record boot.mp4
```

### 3. Live `gopher64 ctl` Control
```bash
gopher64 rom.z64 --headless --agent --paused &
gopher64 ctl step-frame 60 --screenshot frame60.png
gopher64 ctl resume
gopher64 ctl press START --frames 6 --wait
gopher64 ctl record-start clip.mp4 --frames 180 --wait
gopher64 ctl reset --reload
gopher64 ctl quit
```

### 4. GDB Load-Time Debugging
```bash
gopher64 rom.z64 --headless --agent --gdb 1234 --gdb-wait &
gdb rom.elf \
  -ex "target remote 127.0.0.1:1234" \
  -ex "watch *(int*)0x80000400" \
  -ex "break _start" \
  -ex "continue"
```

---

## Building from Source

```bash
git clone --recursive https://github.com/ff7man/gopher64-mcp.git
cd gopher64-mcp
# CLI / headless / MCP build (no Slint GUI dependency):
cargo build --release --no-default-features
# Or full GUI + CLI + MCP build:
cargo build --release
```

* **macOS**: `brew install molten-vk ffmpeg gdb` (`MACOSX_DEPLOYMENT_TARGET=15.0`)
* **Linux**: Install [SDL3 build dependencies](https://wiki.libsdl.org/SDL3/README-linux#build-dependencies), `clang`, `llvm`, and `ffmpeg`
* **Windows**: Install Rust (`msvc`), LLVM/Clang (`clang-cl`), and `ffmpeg`

---

## License & Upstream Credits

Based on [**Gopher64**](https://github.com/gopher64/gopher64) by Logan McNaughton (`loganmc10`) and contributors, with portions adapted from [mupen64plus](https://github.com/mupen64plus/mupen64plus-core) and [ares](https://github.com/ares-emulator/ares), and [`parallel-rdp`](https://github.com/Themaister/parallel-rdp-standalone) by Hans-Kristian Arntzen.

Licensed under the **GPLv3** license — see [LICENSE](./LICENSE).
