# Gopher64-MCP: Agentic CLI, MCP Server & GDB Guide

`gopher64-mcp` extends [Gopher64](https://github.com/gopher64/gopher64) with:
- A built-in **Model Context Protocol (`gopher64 mcp`)** JSON-RPC 2.0 server over stdio
- **Headless Vulkan** rendering (`--headless`) with no window or focus theft
- **CLI PNG screenshot capture** and **MP4 / WebM / GIF video + 48 kHz N64 audio recording**
- **Live CLI remote control (`gopher64 ctl`)** over Unix domain sockets or localhost TCP
- **Deterministic controller button & analog stick injection** (`ctl press`, `ctl input`, `--input-script`)
- **ROM soft reset, cold hard reset, and live disk reload** (`ctl reset --reload`)
- **MIPS64 VR4300 GDB Remote Serial Protocol server** (`--gdb`, `--gdb-wait`, `--halt-at-entry`, DMA-safe breakpoints, and cartridge-to-RDRAM PI DMA watchpoints)
- **ISViewer (`libdragon` `debugf`) capture** (`--force-is-viewer`, `ctl logs`)

> **Windows note**: Use `gopher64-cli-windows-x86_64.exe` (or `arm64`) for terminal CLI, `ctl`, and `mcp` workflows so Windows attaches the standard console `stdin`/`stdout` streams. On macOS, `Gopher64.app/Contents/MacOS/gopher64-cli` provides the lightweight CLI/MCP binary alongside the GUI binary.

---

## 1. Model Context Protocol (`gopher64 mcp`)

Configure any MCP client (Claude Code, Claude Desktop, Cursor, Antigravity, etc.):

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

### Exposed MCP Tools
| Tool | Description |
| :--- | :--- |
| `launch_rom` | Launch an N64 ROM (`headless: true` by default; optional `paused`, `halt_at_entry`, `gdb_port`, `gdb_wait`, `overclock`) |
| `status` | Query VR4300 PC, frame count, COP0 registers, VI state, inputs, recording status, and breakpoints |
| `screenshot` | Capture a PNG screenshot (returns inline base64 `image/png` to multimodal MCP clients + saves optional file) |
| `record_start` | Record `.mp4` (H.264/AAC), `.webm` (VP9/Opus), or `.gif` video (set `frames` + `wait: true` for one-call clip capture) |
| `record_stop` | Stop an active video recording and finalize the output container |
| `press_buttons` | Tap N64 buttons (`A,B,Z,START,L,R,DU,DD,DL,DR,CU,CD,CL,CR`) and optional stick for `N` frames |
| `set_input` / `clear_input` | Continuously hold or clear controller buttons and analog stick (`-85..85`) |
| `pause` / `resume` | Pause or resume VR4300 CPU execution |
| `step_frames` | Advance exact VI frames deterministically (with optional screenshot on completion) |
| `step_instructions` | Step exact VR4300 instructions and pause |
| `reset_rom` | Reset N64 (`soft`, `soft_immediate`, `hard`, or `reload` to re-read a recompiled `.z64` from disk) |
| `get_registers` | Read all 32 64-bit VR4300 GPRs, `PC`, `HI`, `LO`, and `COP0` registers |
| `read_memory` / `write_memory` | Cache-coherent (`ICache`/`DCache`) virtual or physical memory inspection and patching |
| `set_breakpoint` | Add or remove DMA-safe execution breakpoints |
| `get_logs` | Read captured ISViewer (`libdragon` `debugf`/`printf` at `0x13FF0000`) logs |
| `stop_rom` | Cleanly shut down the managed emulator session |

---

## 2. One-Shot Headless Screenshots, Video Recording & Scripted Inputs

Run a ROM headlessly on Vulkan (no SDL window, no speaker audio, no focus theft), inject deterministic inputs, record an `.mp4` / `.webm` / `.gif` video (with N64 game audio, requires `ffmpeg` on `PATH`) and/or PNG screenshot, and exit:

```bash
gopher64 /path/to/rom.z64 \
  --headless \
  --force-is-viewer \
  --frames 180 \
  --input-script "wait:60,press:START:10,wait:60,press:A:5" \
  --record ./clip.mp4 \
  --screenshot ./out.png
```

Optional video flags: `--record-fps 30`, `--record-size 640x480`, `--record-no-audio`.

### `--input-script` actions (comma-separated)
- `wait:<frames>` — advance `<frames>` VI frames with neutral input
- `press:<buttons>[:<frames>]` — press `+`-separated buttons (default 5 frames), e.g. `press:START:10`, `press:A+Z:6`
- `stick:<x>:<y>:<frames>` — hold analog stick (`-85..85`) for `<frames>`
- `hold:<buttons>:<frames>[:<x>:<y>]` — hold buttons and optional stick for `<frames>`
- `screenshot:<path.png>` — capture a PNG at this exact point in the script
- `record_start:<path.mp4>` / `record_stop` — start or stop video recording mid-script
- `reset` / `hard_reset` — soft NMI reset or cold hardware reset

Valid button names (case-insensitive): `A`, `B`, `Z`, `START` (`S`), `L`, `R`, `DU`, `DD`, `DL`, `DR`, `CU`, `CD`, `CL`, `CR`, `NONE`.

---

## 3. Live Agent Control (`--agent` + `gopher64 ctl`)

Start an interactive or headless session with `--agent` (uses `/tmp/gopher64.sock` on Linux/macOS, or `127.0.0.1:5564` on Windows; override via `--control-socket` / `--control-port`):

```bash
# Headless background daemon (start paused or running):
gopher64 /path/to/rom.z64 --headless --agent --paused &

# Or windowed (with speaker audio muted via --no-audio):
gopher64 /path/to/rom.z64 --agent --no-audio &
```

Drive and inspect the running emulator with `gopher64 ctl`:

```bash
# Inspect PC, frame counter, COP0 regs, VI state, active inputs, recording state, breakpoints
gopher64 ctl status

# Advance exact VI frames deterministically (and optionally snap a PNG on completion)
gopher64 ctl step-frame 60 --screenshot ./frame60.png

# Step exact VR4300 CPU instructions while paused
gopher64 ctl step 10

# Tap buttons for N frames (--wait blocks until those frames finish executing)
gopher64 ctl resume
gopher64 ctl press START --frames 6 --wait

# Hold buttons / analog stick continuously, then clear
gopher64 ctl input --buttons A,R -x 0 -y 80
gopher64 ctl clear-input

# Capture a PNG screenshot at any time (running or paused)
gopher64 ctl screenshot ./live.png

# Record a 3-second (180-frame) MP4/WebM/GIF clip synchronously, or start/stop manually
gopher64 ctl record-start ./clip.mp4 --frames 180 --wait
gopher64 ctl record-start ./open_clip.webm --fps 30
gopher64 ctl record-stop

# Read / write guest memory (cache-coherent with VR4300 ICache/DCache) & dump registers
gopher64 ctl regs
gopher64 ctl mem-read 0x80000400 64
gopher64 ctl mem-write 0x80000400 00000000

# Read captured ISViewer (libdragon debugf/printf) logs
gopher64 ctl logs

# Reset ROM: soft NMI reset, --hard cold reboot, or --reload (re-reads recompiled .z64 from disk!)
gopher64 ctl reset
gopher64 ctl reset --hard
gopher64 ctl reset --reload

# Shut down cleanly
gopher64 ctl quit
```

---

## 4. GDB Debugging (Including Debugging the ROM as It Loads)

Start `gopher64` with the MIPS64 VR4300 GDB Remote Serial Protocol server:

```bash
# Option A: Halt at reset vector 0xBFC00000 BEFORE PIF/IPL3 runs (catch PI DMA loads & early boot)
gopher64 /path/to/rom.z64 --headless --agent --gdb 1234 --gdb-wait

# Option B: Run PIF + IPL3 automatically and halt at the ROM header entry point (e.g. 0x80000400 _start)
gopher64 /path/to/rom.z64 --headless --agent --gdb 1234 --halt-at-entry
```

Connect with multiarch `gdb` or `mips64-elf-gdb`:

```bash
gdb /path/to/rom.elf -ex "target remote 127.0.0.1:1234"
```

### Key N64 Load-Time Debugging Features
- **DMA-safe execution breakpoints (`Z0`/`Z1`)**: Stored in the emulator's PC matcher rather than patching RDRAM opcodes, so you can set `break _start` or `break main` at `0xBFC00000` *before* IPL3 or overlays DMA code from cartridge ROM into RDRAM without your breakpoints being overwritten.
- **CPU + PI DMA hardware watchpoints (`Z2`/`Z3`/`Z4`)**: Setting `watch *(int*)0x80000400` at `0xBFC00000` traps on the exact PI DMA transfer from cartridge ROM into RDRAM as the ROM loads, as well as normal CPU loads/stores.
- **Guest `break` trapping**: Divide-by-zero traps and `__builtin_trap()` halt directly at the faulting PC in GDB (`monitor trap-break off` to pass through to guest handlers).
- **Custom GDB `monitor` commands**:
  - `monitor status` — JSON status dump
  - `monitor entry` — set temporary breakpoint at ROM header entry point
  - `monitor reset [soft|hard|reload]` — reset or reload recompiled `.z64` without leaving GDB
  - `monitor screenshot ./snap.png` — save a PNG screenshot from GDB
  - `monitor record-start ./clip.mp4 [frames]` / `monitor record-stop` — record video from GDB
  - `monitor press START 6` / `monitor input A,R 0 80` / `monitor clear-input` — inject controller inputs from GDB
  - `monitor logs` — print captured ISViewer (`debugf`) output
