use crate::agent::{self, ControlRequest, ControlResponse, ResetMode};
use clap::Args as ClapArgs;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(ClapArgs, Debug)]
pub struct McpArgs {
    /// Connect to an already-running gopher64 TCP control port (HOST:PORT) instead of spawning on demand
    #[arg(long)]
    pub addr: Option<String>,
    /// Connect to an already-running gopher64 Unix control socket instead of spawning on demand
    #[arg(long)]
    pub socket: Option<PathBuf>,
}

struct ManagedEmulator {
    child: Option<Child>,
    tcp_addr: Option<String>,
    unix_socket: Option<PathBuf>,
    gdb_port: Option<u16>,
}

impl ManagedEmulator {
    fn new(external_addr: Option<String>, external_socket: Option<PathBuf>) -> Self {
        Self {
            child: None,
            tcp_addr: external_addr,
            unix_socket: external_socket,
            gdb_port: None,
        }
    }

    fn stop_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Some(ref addr) = self.tcp_addr {
                let _ = agent::send_control_request(Some(addr), None, &ControlRequest::Quit);
            }
            let deadline = Instant::now() + Duration::from_millis(800);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch(
        &mut self,
        rom_path: &str,
        headless: bool,
        paused: bool,
        gdb_port: Option<u16>,
        gdb_wait: bool,
        halt_at_entry: bool,
        overclock: Option<bool>,
    ) -> Result<Value, String> {
        self.stop_child();

        let exe = std::env::current_exe()
            .map_err(|e| format!("failed to locate gopher64 executable: {e}"))?;

        // Reserve an ephemeral localhost TCP port for cross-platform control
        let probe = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("failed to bind ephemeral port: {e}"))?;
        let port = probe
            .local_addr()
            .map_err(|e| format!("failed to read ephemeral port: {e}"))?
            .port();
        drop(probe);

        let mut cmd = Command::new(exe);
        cmd.arg(rom_path)
            .arg("--force-is-viewer")
            .arg("--control-port")
            .arg(port.to_string());

        if headless {
            cmd.arg("--headless");
        } else {
            cmd.arg("--no-audio");
        }
        if paused {
            cmd.arg("--paused");
        }
        if halt_at_entry {
            cmd.arg("--halt-at-entry");
        }
        if let Some(gp) = gdb_port {
            cmd.arg("--gdb").arg(format!("127.0.0.1:{gp}"));
            if gdb_wait {
                cmd.arg("--gdb-wait");
            }
        }
        if let Some(oc) = overclock {
            cmd.arg("--overclock")
                .arg(if oc { "true" } else { "false" });
        }

        // Redirect child stdout/stderr away from MCP stdio transport!
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to launch gopher64: {e}"))?;

        let addr = format!("127.0.0.1:{port}");
        let start = Instant::now();
        let mut last_err = String::from("timed out waiting for emulator control port");
        while start.elapsed() < Duration::from_secs(10) {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("gopher64 exited immediately with status {status}"));
            }
            match agent::send_control_request(Some(&addr), None, &ControlRequest::Status) {
                Ok(resp) if resp.ok => {
                    self.child = Some(child);
                    self.tcp_addr = Some(addr.clone());
                    self.unix_socket = None;
                    self.gdb_port = gdb_port;
                    return Ok(json!({
                        "launched": true,
                        "control_addr": addr,
                        "gdb_addr": gdb_port.map(|p| format!("127.0.0.1:{p}")),
                        "status": resp.data,
                    }));
                }
                Ok(resp) => {
                    last_err = resp.error.unwrap_or_else(|| "unknown error".into());
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }

        let _ = child.kill();
        let _ = child.wait();
        Err(format!(
            "failed to connect to launched emulator: {last_err}"
        ))
    }

    fn send(&self, req: &ControlRequest) -> Result<ControlResponse, String> {
        if self.tcp_addr.is_none() && self.unix_socket.is_none() {
            // Fallback to default socket/port if user started an external `--agent` instance
            return agent::send_control_request(None, None, req).map_err(|e| {
                format!(
                    "No active ROM session (call launch_rom first, or start gopher64 --agent): {e}"
                )
            });
        }
        agent::send_control_request(self.tcp_addr.as_deref(), self.unix_socket.as_deref(), req)
            .map_err(|e| format!("control request failed: {e}"))
    }
}

impl Drop for ManagedEmulator {
    fn drop(&mut self) {
        self.stop_child();
    }
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "launch_rom",
            "description": "Launch an N64 ROM (.z64, .n64, .v64, .zip, .7z) in a managed Gopher64 instance (headless Vulkan by default) with optional GDB server and entry-point/boot halting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rom_path": { "type": "string", "description": "Path to the N64 ROM file" },
                    "headless": { "type": "boolean", "description": "Run headless on Vulkan without opening a window (default: true)", "default": true },
                    "paused": { "type": "boolean", "description": "Start paused at 0xBFC00000 (default: false)", "default": false },
                    "halt_at_entry": { "type": "boolean", "description": "Run PIF+IPL3 and halt automatically at the ROM header entry point (e.g. 0x80000400)", "default": false },
                    "gdb_port": { "type": "integer", "description": "Optional TCP port on 127.0.0.1 for MIPS64 GDB Remote Serial Protocol debugging" },
                    "gdb_wait": { "type": "boolean", "description": "Halt at 0xBFC00000 waiting for GDB client attachment", "default": false },
                    "overclock": { "type": "boolean", "description": "Enable 125 MHz VR4300 overclock" }
                },
                "required": ["rom_path"]
            }
        },
        {
            "name": "status",
            "description": "Query running emulator status: VR4300 PC, frame count, instruction count, COP0 Cause/Status/EPC/BadVAddr, VI registers, P1 inputs, video recording status, and active breakpoints.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "screenshot",
            "description": "Capture the current N64 rendered frame as a PNG screenshot (works both while running and while paused/halted in GDB).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional file path to save the PNG (defaults to a temporary PNG path)" },
                    "return_image": { "type": "boolean", "description": "Include base64 PNG image directly in the MCP tool result (default: true)", "default": true }
                }
            }
        },
        {
            "name": "record_start",
            "description": "Record N64 video (.mp4, .webm, or .gif) with 48 kHz game audio. Set `frames` and `wait: true` to record a fixed-length clip synchronously in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Output video path (.mp4, .webm, or .gif)" },
                    "frames": { "type": "integer", "description": "Optional number of VI frames to record before auto-stopping" },
                    "fps": { "type": "integer", "description": "Output frame rate (default: 60 NTSC / 50 PAL)" },
                    "size": { "type": "string", "description": "Output resolution WxH (default: 640x480)" },
                    "no_audio": { "type": "boolean", "description": "Disable N64 audio track", "default": false },
                    "wait": { "type": "boolean", "description": "Block until `frames` completes and return the finalized video summary", "default": false }
                },
                "required": ["path"]
            }
        },
        {
            "name": "record_stop",
            "description": "Stop an active video recording and finalize the MP4/WebM/GIF file.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "press_buttons",
            "description": "Press N64 controller button(s) (A,B,Z,START,L,R,DU,DD,DL,DR,CU,CD,CL,CR) and optional analog stick for N frames, then release.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "buttons": { "type": "string", "description": "Comma or '+' separated buttons, e.g. 'START' or 'A+Z'" },
                    "frames": { "type": "integer", "description": "Number of VI frames to hold (default: 5)", "default": 5 },
                    "port": { "type": "integer", "description": "Controller port 1-4 (default: 1)", "default": 1 },
                    "stick_x": { "type": "integer", "description": "Optional analog stick X (-85..85)" },
                    "stick_y": { "type": "integer", "description": "Optional analog stick Y (-85..85)" },
                    "wait": { "type": "boolean", "description": "Wait until those frames finish executing (default: true)", "default": true }
                },
                "required": ["buttons"]
            }
        },
        {
            "name": "set_input",
            "description": "Continuously hold N64 controller buttons and/or analog stick position until changed or cleared.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "buttons": { "type": "string", "description": "Buttons to hold (or 'none' to release buttons)" },
                    "stick_x": { "type": "integer", "description": "Analog stick X (-85..85)" },
                    "stick_y": { "type": "integer", "description": "Analog stick Y (-85..85)" },
                    "port": { "type": "integer", "description": "Controller port 1-4 (default: 1)", "default": 1 }
                }
            }
        },
        {
            "name": "clear_input",
            "description": "Release all held and queued programmatic controller inputs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "port": { "type": "integer", "description": "Optional controller port 1-4; omit to clear all ports" }
                }
            }
        },
        {
            "name": "pause",
            "description": "Pause VR4300 CPU execution.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "resume",
            "description": "Resume VR4300 CPU execution.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "step_frames",
            "description": "Advance an exact number of VI frames and pause (optionally capturing a PNG screenshot).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "frames": { "type": "integer", "description": "Number of VI frames to advance (default: 1)", "default": 1 },
                    "screenshot": { "type": "string", "description": "Optional output PNG path on completion" }
                }
            }
        },
        {
            "name": "step_instructions",
            "description": "Execute an exact number of VR4300 CPU instructions and pause.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "instructions": { "type": "integer", "description": "Number of instructions to step (default: 1)", "default": 1 }
                }
            }
        },
        {
            "name": "reset_rom",
            "description": "Reset the N64: 'soft' (NMI reset button), 'soft_immediate', 'hard' (cold boot to 0xBFC00000), or 'reload' (re-read recompiled ROM from disk and cold boot).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": {
                        "type": "string",
                        "enum": ["soft", "soft_immediate", "hard", "reload"],
                        "default": "hard"
                    }
                }
            }
        },
        {
            "name": "get_registers",
            "description": "Dump all 32 64-bit VR4300 GPRs, PC, HI, LO, and COP0 control registers.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "read_memory",
            "description": "Side-effect-free read of N64 virtual (or physical) memory, coherent with VR4300 DCache.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "type": "string", "description": "Hex or decimal address, e.g. '0x80000400'" },
                    "len": { "type": "integer", "description": "Number of bytes to read" },
                    "phys": { "type": "boolean", "description": "Treat address as raw physical address", "default": false }
                },
                "required": ["addr", "len"]
            }
        },
        {
            "name": "write_memory",
            "description": "Write hex bytes to N64 virtual (or physical) memory with full DCache and decoded ICache coherency.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "type": "string", "description": "Hex or decimal address, e.g. '0x80000400'" },
                    "hex": { "type": "string", "description": "Even-length hex byte string" },
                    "phys": { "type": "boolean", "description": "Treat address as raw physical address", "default": false }
                },
                "required": ["addr", "hex"]
            }
        },
        {
            "name": "set_breakpoint",
            "description": "Add or remove a DMA-safe execution breakpoint on a VR4300 virtual address.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "type": "string", "description": "Hex virtual address, e.g. '0x80000400'" },
                    "remove": { "type": "boolean", "description": "Remove breakpoint instead of adding", "default": false }
                },
                "required": ["addr"]
            }
        },
        {
            "name": "get_logs",
            "description": "Read captured ISViewer debug output (libdragon debugf/printf at 0x13FF0000).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "clear": { "type": "boolean", "description": "Clear log buffer after reading", "default": false }
                }
            }
        },
        {
            "name": "stop_rom",
            "description": "Cleanly shut down the running Gopher64 emulator session.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn tool_result_ok(data: Value) -> Value {
    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_result_err(msg: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg.into() }],
        "isError": true
    })
}

fn forward_resp(res: Result<ControlResponse, String>) -> Value {
    match res {
        Ok(resp) if resp.ok => tool_result_ok(resp.data.unwrap_or_else(|| json!({"ok": true}))),
        Ok(resp) => tool_result_err(resp.error.unwrap_or_else(|| "command failed".into())),
        Err(e) => tool_result_err(e),
    }
}

fn call_tool(emu: &mut ManagedEmulator, name: &str, args: &Value) -> Value {
    match name {
        "launch_rom" => {
            let Some(rom_path) = args.get("rom_path").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'rom_path'");
            };
            let headless = args
                .get("headless")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let paused = args.get("paused").and_then(Value::as_bool).unwrap_or(false);
            let halt_at_entry = args
                .get("halt_at_entry")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let gdb_port = args
                .get("gdb_port")
                .and_then(Value::as_u64)
                .map(|p| p as u16);
            let gdb_wait = args
                .get("gdb_wait")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let overclock = args.get("overclock").and_then(Value::as_bool);
            match emu.launch(
                rom_path,
                headless,
                paused,
                gdb_port,
                gdb_wait,
                halt_at_entry,
                overclock,
            ) {
                Ok(v) => tool_result_ok(v),
                Err(e) => tool_result_err(e),
            }
        }
        "status" => forward_resp(emu.send(&ControlRequest::Status)),
        "screenshot" => {
            let return_image = args
                .get("return_image")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let user_path = args.get("path").and_then(Value::as_str).map(PathBuf::from);
            let target_path = user_path.clone().unwrap_or_else(|| {
                std::env::temp_dir().join(format!("gopher64_mcp_snap_{}.png", std::process::id()))
            });
            let path_str = target_path.display().to_string();
            match emu.send(&ControlRequest::Screenshot { path: path_str }) {
                Ok(resp) if resp.ok => {
                    let meta = resp.data.unwrap_or_else(|| json!({"ok": true}));
                    let mut content = vec![json!({
                        "type": "text",
                        "text": serde_json::to_string_pretty(&meta).unwrap_or_default()
                    })];
                    if return_image && let Ok(png_bytes) = std::fs::read(&target_path) {
                        content.push(json!({
                            "type": "image",
                            "data": base64_encode(&png_bytes),
                            "mimeType": "image/png"
                        }));
                    }
                    if user_path.is_none() {
                        let _ = std::fs::remove_file(&target_path);
                    }
                    json!({ "content": content, "isError": false })
                }
                Ok(resp) => {
                    tool_result_err(resp.error.unwrap_or_else(|| "screenshot failed".into()))
                }
                Err(e) => tool_result_err(e),
            }
        }
        "record_start" => {
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'path'");
            };
            let frames = args.get("frames").and_then(Value::as_u64);
            let fps = args.get("fps").and_then(Value::as_u64).map(|v| v as u32);
            let size = args.get("size").and_then(Value::as_str).map(String::from);
            let no_audio = args
                .get("no_audio")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            forward_resp(emu.send(&ControlRequest::RecordStart {
                path: path.to_string(),
                frames,
                fps,
                size,
                no_audio,
                wait,
            }))
        }
        "record_stop" => forward_resp(emu.send(&ControlRequest::RecordStop)),
        "press_buttons" => {
            let Some(buttons) = args.get("buttons").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'buttons'");
            };
            let frames = args.get("frames").and_then(Value::as_u64).unwrap_or(5);
            let port = args.get("port").and_then(Value::as_u64).unwrap_or(1) as usize;
            let stick_x = args.get("stick_x").and_then(Value::as_i64).map(|v| v as i8);
            let stick_y = args.get("stick_y").and_then(Value::as_i64).map(|v| v as i8);
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(true);
            forward_resp(emu.send(&ControlRequest::Press {
                buttons: buttons.to_string(),
                frames,
                port,
                stick_x,
                stick_y,
                wait,
            }))
        }
        "set_input" => {
            let buttons = args
                .get("buttons")
                .and_then(Value::as_str)
                .map(String::from);
            let stick_x = args.get("stick_x").and_then(Value::as_i64).map(|v| v as i8);
            let stick_y = args.get("stick_y").and_then(Value::as_i64).map(|v| v as i8);
            let port = args.get("port").and_then(Value::as_u64).unwrap_or(1) as usize;
            forward_resp(emu.send(&ControlRequest::Input {
                buttons,
                stick_x,
                stick_y,
                port,
            }))
        }
        "clear_input" => {
            let port = args.get("port").and_then(Value::as_u64).map(|v| v as usize);
            forward_resp(emu.send(&ControlRequest::ClearInput { port }))
        }
        "pause" => forward_resp(emu.send(&ControlRequest::Pause)),
        "resume" => forward_resp(emu.send(&ControlRequest::Resume)),
        "step_frames" => {
            let frames = args.get("frames").and_then(Value::as_u64).unwrap_or(1);
            let screenshot = args
                .get("screenshot")
                .and_then(Value::as_str)
                .map(String::from);
            forward_resp(emu.send(&ControlRequest::StepFrame { frames, screenshot }))
        }
        "step_instructions" => {
            let instructions = args
                .get("instructions")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            forward_resp(emu.send(&ControlRequest::Step { instructions }))
        }
        "reset_rom" => {
            let mode = match args.get("mode").and_then(Value::as_str) {
                Some("soft") => ResetMode::Soft,
                Some("soft_immediate") => ResetMode::SoftImmediate,
                Some("reload") => ResetMode::Reload,
                _ => ResetMode::Hard,
            };
            forward_resp(emu.send(&ControlRequest::Reset { mode }))
        }
        "get_registers" => forward_resp(emu.send(&ControlRequest::Regs)),
        "read_memory" => {
            let Some(addr) = args.get("addr").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'addr'");
            };
            let Some(len) = args.get("len").and_then(Value::as_u64) else {
                return tool_result_err("missing required parameter 'len'");
            };
            let phys = args.get("phys").and_then(Value::as_bool).unwrap_or(false);
            forward_resp(emu.send(&ControlRequest::MemRead {
                addr: addr.to_string(),
                len: len as usize,
                phys,
            }))
        }
        "write_memory" => {
            let Some(addr) = args.get("addr").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'addr'");
            };
            let Some(hex) = args.get("hex").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'hex'");
            };
            let phys = args.get("phys").and_then(Value::as_bool).unwrap_or(false);
            forward_resp(emu.send(&ControlRequest::MemWrite {
                addr: addr.to_string(),
                hex: hex.to_string(),
                phys,
            }))
        }
        "set_breakpoint" => {
            let Some(addr) = args.get("addr").and_then(Value::as_str) else {
                return tool_result_err("missing required parameter 'addr'");
            };
            let remove = args.get("remove").and_then(Value::as_bool).unwrap_or(false);
            forward_resp(emu.send(&ControlRequest::Breakpoint {
                addr: addr.to_string(),
                remove,
            }))
        }
        "get_logs" => {
            let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
            forward_resp(emu.send(&ControlRequest::Logs { clear }))
        }
        "stop_rom" => {
            if emu.child.is_some() {
                emu.stop_child();
                emu.tcp_addr = None;
                tool_result_ok(json!({ "stopped": true }))
            } else {
                forward_resp(emu.send(&ControlRequest::Quit))
            }
        }
        other => tool_result_err(format!("unknown tool '{other}'")),
    }
}

enum Framing {
    Line,
    ContentLength,
}

fn read_rpc_message<R: BufRead>(reader: &mut R) -> std::io::Result<Option<(Value, Framing)>> {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(len_str) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let len: usize = len_str
                .trim()
                .parse()
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            // Consume remaining header lines until blank line
            loop {
                let mut hdr = String::new();
                let hn = reader.read_line(&mut hdr)?;
                if hn == 0 || hdr == "\r\n" || hdr == "\n" {
                    break;
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body)?;
            let val: Value = serde_json::from_slice(&body)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(Some((val, Framing::ContentLength)));
        } else {
            let val: Value = serde_json::from_str(trimmed)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(Some((val, Framing::Line)));
        }
    }
}

fn write_rpc_message<W: Write>(
    writer: &mut W,
    msg: &Value,
    framing: &Framing,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    match framing {
        Framing::Line => {
            writer.write_all(&bytes)?;
            writer.write_all(b"\n")?;
        }
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n", bytes.len())?;
            writer.write_all(&bytes)?;
        }
    }
    writer.flush()
}

pub fn run_mcp_server(args: McpArgs) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut emu = ManagedEmulator::new(args.addr, args.socket);

    while let Some((msg, framing)) = read_rpc_message(&mut reader)? {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no response
        let Some(req_id) = id else {
            continue;
        };

        let response = match method {
            "initialize" => {
                let client_proto = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2024-11-05");
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": client_proto,
                        "capabilities": {
                            "tools": {}
                        },
                        "serverInfo": {
                            "name": "gopher64-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": tools_schema()
                }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let tool_args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = call_tool(&mut emu, tool_name, &tool_args);
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": result
                })
            }
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "resources": [] }
            }),
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "prompts": [] }
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}")
                }
            }),
        };

        write_rpc_message(&mut writer, &response, &framing)?;
    }

    Ok(())
}
