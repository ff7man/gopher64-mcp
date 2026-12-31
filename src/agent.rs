use crate::{cheats, device, gdb, png_encode, ui, video_record};
use clap::{Args as ClapArgs, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

const GPR_NAMES: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6",
    "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp",
    "ra",
];

pub const DEFAULT_CONTROL_SOCKET: &str = "/tmp/gopher64.sock";
pub const DEFAULT_CONTROL_PORT: u16 = 5564;
const MAX_IS_VIEWER_LOG_BYTES: usize = 256 * 1024;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetMode {
    Soft,
    SoftImmediate,
    Hard,
    Reload,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlRequest {
    Status,
    Screenshot {
        path: String,
    },
    RecordStart {
        path: String,
        #[serde(default)]
        frames: Option<u64>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        size: Option<String>,
        #[serde(default)]
        no_audio: bool,
        #[serde(default)]
        wait: bool,
    },
    RecordStop,
    Reset {
        #[serde(default = "default_reset_mode")]
        mode: ResetMode,
    },
    Pause,
    Resume,
    Step {
        #[serde(default = "default_one")]
        instructions: u64,
    },
    StepFrame {
        #[serde(default = "default_one")]
        frames: u64,
        screenshot: Option<String>,
    },
    Press {
        buttons: String,
        #[serde(default = "default_press_frames")]
        frames: u64,
        #[serde(default = "default_port")]
        port: usize,
        #[serde(default)]
        stick_x: Option<i8>,
        #[serde(default)]
        stick_y: Option<i8>,
        #[serde(default)]
        wait: bool,
    },
    Input {
        #[serde(default)]
        buttons: Option<String>,
        #[serde(default)]
        stick_x: Option<i8>,
        #[serde(default)]
        stick_y: Option<i8>,
        #[serde(default = "default_port")]
        port: usize,
    },
    ClearInput {
        #[serde(default)]
        port: Option<usize>,
    },
    Regs,
    MemRead {
        addr: String,
        len: usize,
        #[serde(default)]
        phys: bool,
    },
    MemWrite {
        addr: String,
        hex: String,
        #[serde(default)]
        phys: bool,
    },
    Breakpoint {
        addr: String,
        #[serde(default)]
        remove: bool,
    },
    Logs {
        #[serde(default)]
        clear: bool,
    },
    Quit,
}

fn default_reset_mode() -> ResetMode {
    ResetMode::Soft
}
fn default_one() -> u64 {
    1
}
fn default_press_frames() -> u64 {
    5
}
fn default_port() -> usize {
    1
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ControlResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl ControlResponse {
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            error: None,
            data: Some(data),
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            data: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TimedInput {
    pub buttons: u16,
    pub stick: Option<(i8, i8)>,
    pub frames_left: u64,
    pub completion_tx: Option<Sender<ControlResponse>>,
}

#[derive(Clone, Default)]
pub struct PortOverride {
    pub active: bool,
    pub held_buttons: u16,
    pub held_stick: (i8, i8),
    pub queue: VecDeque<TimedInput>,
}

impl PortOverride {
    pub fn has_override(&self) -> bool {
        self.active || !self.queue.is_empty()
    }

    pub fn current_data(&self) -> u32 {
        if let Some(front) = self.queue.front() {
            let (sx, sy) = front.stick.unwrap_or(self.held_stick);
            pack_controller_word(front.buttons | self.held_buttons, sx, sy)
        } else {
            pack_controller_word(self.held_buttons, self.held_stick.0, self.held_stick.1)
        }
    }
}

#[derive(Clone, Debug)]
pub enum ScriptAction {
    Wait {
        frames: u64,
    },
    Hold {
        buttons: u16,
        stick: (i8, i8),
        frames: u64,
    },
    Screenshot {
        path: PathBuf,
    },
    RecordStart {
        path: PathBuf,
    },
    RecordStop,
    Reset {
        mode: ResetMode,
    },
}

pub struct PendingFrameWait {
    pub frames_left: u64,
    pub screenshot: Option<PathBuf>,
    pub pause_after: bool,
    pub tx: Sender<ControlResponse>,
}

pub struct PendingStepWait {
    pub instructions_left: u64,
    pub tx: Sender<ControlResponse>,
}

#[derive(Default)]
pub struct AgentState {
    pub rom_path: Option<PathBuf>,
    pub game_settings: Option<ui::GameSettings>,
    pub entry_point_vaddr: u64,
    pub halt_at_entry: bool,
    pub halted_at_entry_fired: bool,
    pub paused: bool,
    pub frame_count: u64,
    pub instruction_count: u64,
    pub target_frames: Option<u64>,
    pub exit_screenshot: Option<PathBuf>,
    pub screenshot_every: Option<u64>,
    pub screenshot_dir: Option<PathBuf>,
    pub startup_record_path: Option<PathBuf>,
    pub record_fps: Option<u32>,
    pub record_size: (u32, u32),
    pub record_no_audio: bool,
    pub recorder: Option<video_record::VideoRecorder>,
    pub ports: [PortOverride; 4],
    pub script: VecDeque<ScriptAction>,
    pub active_script_hold: Option<(u16, (i8, i8), u64)>,
    pub force_is_viewer: bool,
    pub is_viewer_logs: String,
    pub is_viewer_log_file: Option<PathBuf>,
    pub control_rx: Option<Receiver<(ControlRequest, Sender<ControlResponse>)>>,
    pub control_socket_path: Option<PathBuf>,
    pub has_pending_work: Arc<AtomicBool>,
    pub pending_frame_waits: Vec<PendingFrameWait>,
    pub pending_step_wait: Option<PendingStepWait>,
    pub pending_reset: Option<(ResetMode, Option<Sender<ControlResponse>>)>,
    pub trap_check_needed: bool,
    pub poll_ticker: u32,
}

impl AgentState {
    pub fn update_trap_flag(&mut self) {
        self.trap_check_needed = self.paused
            || (self.halt_at_entry && !self.halted_at_entry_fired)
            || self.pending_step_wait.is_some()
            || self.pending_reset.is_some();
    }
}

pub fn pack_controller_word(buttons: u16, stick_x: i8, stick_y: i8) -> u32 {
    (buttons as u32) | ((stick_x as u8 as u32) << 16) | ((stick_y as u8 as u32) << 24)
}

pub fn parse_buttons(spec: &str) -> Result<u16, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(0);
    }
    let mut mask = 0u16;
    for raw in trimmed
        .split([',', '+', '|', ' '])
        .filter(|s| !s.is_empty())
    {
        use ui::input_profile::*;
        let bit = match raw.to_ascii_uppercase().as_str() {
            "A" => A_BUTTON,
            "B" => B_BUTTON,
            "Z" => Z_TRIG,
            "S" | "START" => START_BUTTON,
            "L" => L_TRIG,
            "R" => R_TRIG,
            "DU" | "UP" | "DPAD_UP" | "U_DPAD" => U_DPAD,
            "DD" | "DOWN" | "DPAD_DOWN" | "D_DPAD" => D_DPAD,
            "DL" | "LEFT" | "DPAD_LEFT" | "L_DPAD" => L_DPAD,
            "DR" | "RIGHT" | "DPAD_RIGHT" | "R_DPAD" => R_DPAD,
            "CU" | "C_UP" | "U_CBUTTON" => U_CBUTTON,
            "CD" | "C_DOWN" | "D_CBUTTON" => D_CBUTTON,
            "CL" | "C_LEFT" | "L_CBUTTON" => L_CBUTTON,
            "CR" | "C_RIGHT" | "R_CBUTTON" => R_CBUTTON,
            other => {
                return Err(format!(
                    "Unknown N64 button '{other}' (valid: A,B,Z,START,L,R,DU,DD,DL,DR,CU,CD,CL,CR)"
                ));
            }
        };
        mask |= 1u16 << bit;
    }
    Ok(mask)
}

pub fn format_buttons(mask: u16) -> Vec<&'static str> {
    use ui::input_profile::*;
    let table: [(usize, &str); 14] = [
        (A_BUTTON, "A"),
        (B_BUTTON, "B"),
        (Z_TRIG, "Z"),
        (START_BUTTON, "START"),
        (L_TRIG, "L"),
        (R_TRIG, "R"),
        (U_DPAD, "DU"),
        (D_DPAD, "DD"),
        (L_DPAD, "DL"),
        (R_DPAD, "DR"),
        (U_CBUTTON, "CU"),
        (D_CBUTTON, "CD"),
        (L_CBUTTON, "CL"),
        (R_CBUTTON, "CR"),
    ];
    let mut out = Vec::new();
    for (bit, name) in table {
        if (mask & (1u16 << bit)) != 0 {
            out.push(name);
        }
    }
    out
}

pub fn parse_hex_or_dec_u64(s: &str) -> Result<u64, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|e| format!("invalid hex address '{s}': {e}"))
    } else {
        t.parse::<u64>()
            .or_else(|_| u64::from_str_radix(t, 16))
            .map_err(|e| format!("invalid integer '{s}': {e}"))
    }
}

pub fn parse_input_script(script: &str) -> Result<VecDeque<ScriptAction>, String> {
    let mut actions = VecDeque::new();
    for token in script.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let parts: Vec<&str> = token.split(':').collect();
        match parts[0].to_ascii_lowercase().as_str() {
            "wait" => {
                let frames = parts
                    .get(1)
                    .ok_or("wait requires frame count (wait:60)")?
                    .parse::<u64>()
                    .map_err(|e| format!("invalid wait frames: {e}"))?;
                actions.push_back(ScriptAction::Wait { frames });
            }
            "press" => {
                let btn_str = parts
                    .get(1)
                    .ok_or("press requires buttons (press:START:10)")?;
                let buttons = parse_buttons(btn_str)?;
                let frames = parts
                    .get(2)
                    .unwrap_or(&"5")
                    .parse::<u64>()
                    .map_err(|e| format!("invalid press frames: {e}"))?;
                actions.push_back(ScriptAction::Hold {
                    buttons,
                    stick: (0, 0),
                    frames,
                });
            }
            "stick" => {
                if parts.len() < 4 {
                    return Err("stick requires stick:<x>:<y>:<frames>".into());
                }
                let x = parts[1]
                    .parse::<i8>()
                    .map_err(|e| format!("invalid stick x: {e}"))?;
                let y = parts[2]
                    .parse::<i8>()
                    .map_err(|e| format!("invalid stick y: {e}"))?;
                let frames = parts[3]
                    .parse::<u64>()
                    .map_err(|e| format!("invalid stick frames: {e}"))?;
                actions.push_back(ScriptAction::Hold {
                    buttons: 0,
                    stick: (x, y),
                    frames,
                });
            }
            "hold" => {
                if parts.len() < 3 {
                    return Err("hold requires hold:<buttons>:<frames>[:<x>:<y>]".into());
                }
                let buttons = parse_buttons(parts[1])?;
                let frames = parts[2]
                    .parse::<u64>()
                    .map_err(|e| format!("invalid hold frames: {e}"))?;
                let x = parts
                    .get(3)
                    .map(|v| v.parse::<i8>())
                    .transpose()
                    .map_err(|e| format!("invalid stick x: {e}"))?
                    .unwrap_or(0);
                let y = parts
                    .get(4)
                    .map(|v| v.parse::<i8>())
                    .transpose()
                    .map_err(|e| format!("invalid stick y: {e}"))?
                    .unwrap_or(0);
                actions.push_back(ScriptAction::Hold {
                    buttons,
                    stick: (x, y),
                    frames,
                });
            }
            "screenshot" | "snap" => {
                let path = parts
                    .get(1..)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.join(":"))
                    .ok_or("screenshot requires path (screenshot:/tmp/out.png)")?;
                actions.push_back(ScriptAction::Screenshot {
                    path: PathBuf::from(path),
                });
            }
            "record_start" => {
                let path = parts
                    .get(1..)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.join(":"))
                    .ok_or("record_start requires path (record_start:/tmp/out.mp4)")?;
                actions.push_back(ScriptAction::RecordStart {
                    path: PathBuf::from(path),
                });
            }
            "record_stop" => {
                actions.push_back(ScriptAction::RecordStop);
            }
            "reset" => {
                actions.push_back(ScriptAction::Reset {
                    mode: ResetMode::Soft,
                });
            }
            "hard_reset" => {
                actions.push_back(ScriptAction::Reset {
                    mode: ResetMode::Hard,
                });
            }
            other => {
                return Err(format!(
                    "unknown input-script step '{other}' (valid: wait, press, stick, hold, screenshot, record_start, record_stop, reset, hard_reset)"
                ));
            }
        }
    }
    Ok(actions)
}

pub fn init_startup_recording(device: &mut device::Device) {
    if let Some(path) = device.agent.startup_record_path.take() {
        let source_fps = if device.cart.pal { 50 } else { 60 };
        let (mut w, mut h) = device.agent.record_size;
        if w == 0 || h == 0 {
            w = 640;
            h = 480;
        }
        match video_record::VideoRecorder::start(
            path,
            w,
            h,
            source_fps,
            device.agent.record_fps,
            !device.agent.record_no_audio,
            None,
            false,
            None,
        ) {
            Ok(rec) => device.agent.recorder = Some(rec),
            Err(e) => eprintln!("[gopher64-video] Failed to start recording: {e}"),
        }
    }
}

pub fn stop_active_recording(
    device: &mut device::Device,
) -> Option<Result<video_record::RecordingSummary, String>> {
    let rec = device.agent.recorder.take()?;
    let pause_after = rec.pause_on_finish;
    let completion_tx = rec.completion_tx.clone();
    let res = rec.finish();
    if pause_after {
        device.agent.paused = true;
        device.agent.update_trap_flag();
    }
    if let Some(tx) = completion_tx {
        let resp = match &res {
            Ok(summary) => ControlResponse::ok(serde_json::to_value(summary).unwrap_or_default()),
            Err(e) => ControlResponse::err(e.clone()),
        };
        let _ = tx.send(resp);
    }
    Some(res)
}

pub fn finalize_recording_on_exit(device: &mut device::Device) {
    if let Some(Err(e)) = stop_active_recording(device) {
        eprintln!("[gopher64-video] Error finalizing recording on exit: {e}");
    }
}

pub fn rom_entry_point_vaddr(rom: &[u8]) -> u64 {
    if rom.len() >= 12 {
        let raw = u32::from_be_bytes(rom[8..12].try_into().unwrap());
        gdb::canonical_vaddr(raw as u64)
    } else {
        gdb::canonical_vaddr(0x8000_0400)
    }
}

pub fn start_control_servers(
    device: &mut device::Device,
    unix_socket: Option<&Path>,
    tcp_port: Option<u16>,
) -> std::io::Result<()> {
    #[cfg(not(unix))]
    let _ = unix_socket;
    #[cfg(unix)]
    let has_unix = unix_socket.is_some();
    #[cfg(not(unix))]
    let has_unix = false;

    if !has_unix && tcp_port.is_none() {
        return Ok(());
    }
    let (tx, rx) = channel::<(ControlRequest, Sender<ControlResponse>)>();
    let has_pending = Arc::new(AtomicBool::new(false));
    device.agent.control_rx = Some(rx);
    device.agent.has_pending_work = Arc::clone(&has_pending);

    #[cfg(unix)]
    if let Some(sock_path) = unix_socket {
        if sock_path.exists() {
            let _ = std::fs::remove_file(sock_path);
        }
        if let Some(parent) = sock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let listener = std::os::unix::net::UnixListener::bind(sock_path)?;
        eprintln!(
            "[gopher64-agent] Control socket listening at {}",
            sock_path.display()
        );
        device.agent.control_socket_path = Some(sock_path.to_path_buf());
        let tx_unix = tx.clone();
        let pending_unix = Arc::clone(&has_pending);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx_conn = tx_unix.clone();
                let pending_conn = Arc::clone(&pending_unix);
                std::thread::spawn(move || {
                    handle_control_stream(stream, tx_conn, pending_conn);
                });
            }
        });
    }

    if let Some(port) = tcp_port {
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
        let local = listener.local_addr()?;
        eprintln!("[gopher64-agent] Control TCP server listening at {local}");
        let tx_tcp = tx;
        let pending_tcp = has_pending;
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx_conn = tx_tcp.clone();
                let pending_conn = Arc::clone(&pending_tcp);
                std::thread::spawn(move || {
                    handle_control_stream(stream, tx_conn, pending_conn);
                });
            }
        });
    }

    Ok(())
}

pub fn cleanup_control_servers(device: &mut device::Device) {
    if let Some(path) = device.agent.control_socket_path.take() {
        let _ = std::fs::remove_file(path);
    }
}

fn handle_control_stream<S>(
    mut stream: S,
    tx: Sender<(ControlRequest, Sender<ControlResponse>)>,
    has_pending: Arc<AtomicBool>,
) where
    S: std::io::Read + std::io::Write,
{
    let mut line = String::new();
    {
        let mut reader = BufReader::new(&mut stream);
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            return;
        }
    }
    let resp = match serde_json::from_str::<ControlRequest>(line.trim()) {
        Ok(req) => {
            let (resp_tx, resp_rx) = channel();
            if tx.send((req, resp_tx)).is_err() {
                ControlResponse::err("emulator is shutting down")
            } else {
                has_pending.store(true, Ordering::Release);
                match resp_rx.recv() {
                    Ok(r) => r,
                    Err(_) => ControlResponse::err("emulator closed before completing command"),
                }
            }
        }
        Err(e) => ControlResponse::err(format!("invalid JSON request: {e}")),
    };
    if let Ok(mut json) = serde_json::to_vec(&resp) {
        json.push(b'\n');
        let _ = stream.write_all(&json);
        let _ = stream.flush();
    }
}

pub fn append_is_viewer_log(device: &mut device::Device, text: &str) {
    device.agent.is_viewer_logs.push_str(text);
    if device.agent.is_viewer_logs.len() > MAX_IS_VIEWER_LOG_BYTES {
        let excess = device.agent.is_viewer_logs.len() - MAX_IS_VIEWER_LOG_BYTES;
        let cut = device
            .agent
            .is_viewer_logs
            .char_indices()
            .find(|(idx, _)| *idx >= excess)
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        device.agent.is_viewer_logs.drain(0..cut);
    }
    if let Some(path) = &device.agent.is_viewer_log_file
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = f.write_all(text.as_bytes());
    }
}

pub fn controller_input(device: &device::Device, channel: usize) -> Option<ui::input::InputData> {
    if channel >= 4 {
        return None;
    }
    if channel == 0
        && let Some((btns, (sx, sy), _)) = device.agent.active_script_hold
    {
        return Some(ui::input::InputData {
            data: pack_controller_word(btns, sx, sy),
            pak_change_pressed: false,
        });
    }
    let port = &device.agent.ports[channel];
    if port.has_override() {
        return Some(ui::input::InputData {
            data: port.current_data(),
            pak_change_pressed: false,
        });
    }
    None
}

pub fn take_screenshot_to_path(
    device: &device::Device,
    path: &Path,
) -> Result<(u32, u32, bool), String> {
    if let Some((rgba, width, height)) = ui::video::capture_screen() {
        png_encode::save_rgba_png(path, &rgba, width, height)
            .map_err(|e| format!("failed to write PNG {}: {e}", path.display()))?;
        Ok((width, height, true))
    } else {
        // VI not active yet (e.g. early boot): emit a valid 320x240 blank PNG
        let width = 320u32;
        let height = if device.cart.pal { 288u32 } else { 240u32 };
        let mut blank = vec![0u8; (width * height * 4) as usize];
        for px in blank.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        png_encode::save_rgba_png(path, &blank, width, height)
            .map_err(|e| format!("failed to write blank PNG {}: {e}", path.display()))?;
        Ok((width, height, false))
    }
}

pub fn build_status_json(device: &device::Device) -> serde_json::Value {
    let pc = gdb::canonical_vaddr(device.cpu.pc);
    let port0 = &device.agent.ports[0];
    let cur_word = port0.current_data();
    let cur_buttons = (cur_word & 0xFFFF) as u16;
    let stick_x = ((cur_word >> 16) & 0xFF) as u8 as i8;
    let stick_y = ((cur_word >> 24) & 0xFF) as u8 as i8;

    serde_json::json!({
        "running": device.cpu.running,
        "paused": device.agent.paused || device.debug.halted,
        "agent_paused": device.agent.paused,
        "gdb_enabled": device.debug.enabled,
        "gdb_listen": if device.debug.enabled { Some(&device.debug.listen_addr) } else { None },
        "gdb_attached": device.debug.is_attached(),
        "gdb_halted": device.debug.halted,
        "headless": device.ui.video.headless,
        "frame": device.agent.frame_count,
        "instructions": device.agent.instruction_count,
        "elapsed_seconds": device.vi.elapsed_time,
        "pc": format!("{pc:#018x}"),
        "pc_phys": format!("{:#010x}", device.cpu.pc_phys),
        "entry_point": format!("{:#018x}", device.agent.entry_point_vaddr),
        "rom_path": device.agent.rom_path.as_ref().map(|p| p.display().to_string()),
        "game_id": device.ui.game_id,
        "cop0": {
            "status": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_STATUS_REG]),
            "cause": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG]),
            "epc": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_EPC_REG]),
            "badvaddr": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_BADVADDR_REG]),
            "errorepc": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_ERROREPC_REG]),
            "count": (device.cpu.cop0.regs[device::cop0::COP0_COUNT_REG] >> 1) & 0xFFFF_FFFF,
        },
        "vi": {
            "status": format!("{:#010x}", device.vi.regs[0]),
            "origin": format!("{:#010x}", device.vi.regs[1]),
            "width": device.vi.regs[2],
        },
        "p1_input": {
            "buttons": format_buttons(cur_buttons),
            "stick_x": stick_x,
            "stick_y": stick_y,
            "queued_presses": port0.queue.len(),
        },
        "recording": match &device.agent.recorder {
            Some(rec) => serde_json::json!({
                "active": true,
                "path": rec.output_path.display().to_string(),
                "width": rec.width,
                "height": rec.height,
                "fps": rec.target_fps,
                "frames_recorded": rec.frames_recorded,
                "source_vi_frames": rec.source_vi_frames,
                "max_frames": rec.max_frames,
            }),
            None => serde_json::json!({ "active": false }),
        },
        "breakpoints": device.debug.breakpoints.iter().map(|b| format!("{b:#018x}")).collect::<Vec<_>>(),
    })
}

pub fn build_regs_json(device: &device::Device) -> serde_json::Value {
    let mut gprs = serde_json::Map::new();
    for (i, name) in GPR_NAMES.iter().enumerate() {
        let val = if i == 0 { 0 } else { device.cpu.gpr[i] };
        gprs.insert(
            (*name).to_string(),
            serde_json::json!(format!("{val:#018x}")),
        );
    }
    serde_json::json!({
        "pc": format!("{:#018x}", gdb::canonical_vaddr(device.cpu.pc)),
        "hi": format!("{:#018x}", device.cpu.hi),
        "lo": format!("{:#018x}", device.cpu.lo),
        "gpr": gprs,
        "cop0": {
            "index": format!("{:#010x}", device.cpu.cop0.regs[device::cop0::COP0_INDEX_REG]),
            "status": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_STATUS_REG]),
            "cause": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG]),
            "epc": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_EPC_REG]),
            "badvaddr": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_BADVADDR_REG]),
            "errorepc": format!("{:#018x}", device.cpu.cop0.regs[device::cop0::COP0_ERROREPC_REG]),
            "count": format!("{:#010x}", (device.cpu.cop0.regs[device::cop0::COP0_COUNT_REG] >> 1) & 0xFFFF_FFFF),
        }
    })
}

pub fn perform_reset(device: &mut device::Device, mode: ResetMode) -> Result<String, String> {
    match mode {
        ResetMode::Soft => {
            device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG] |= device::cop0::COP0_CAUSE_IP4;
            device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG] &=
                !device::cop0::COP0_CAUSE_EXCCODE_MASK;
            device::events::create_event(
                device,
                device::events::EVENT_TYPE_NMI,
                device.cpu.clock_rate / 2, // 0.5s NMI pre-reset notice
            );
            Ok("scheduled soft NMI reset".to_string())
        }
        ResetMode::SoftImmediate => {
            device::exceptions::reset_event(device);
            Ok("executed immediate soft reset to 0xBFC00000".to_string())
        }
        ResetMode::Hard | ResetMode::Reload => {
            ui::video::idle();
            let new_rom = if mode == ResetMode::Reload {
                let path = device
                    .agent
                    .rom_path
                    .as_ref()
                    .ok_or_else(|| "no ROM path recorded for reload".to_string())?;
                let bytes = device::get_rom_contents(path)
                    .ok_or_else(|| format!("failed to reload ROM file from {}", path.display()))?;
                Some(bytes)
            } else {
                None
            };

            let rom_bytes = new_rom.unwrap_or_else(|| device.cart.rom.clone());
            let settings = device
                .agent
                .game_settings
                .clone()
                .unwrap_or(ui::GameSettings {
                    overclock: device.cpu.overclock,
                    disable_expansion_pak: device.rdram.size == 0x400000,
                    cheats: Default::default(),
                    load_savestate_slot: None,
                    rng_seed: None,
                });

            // Reset core hardware subsystems using a fresh template Device while preserving:
            // - device.rdram.mem allocation pointer (held by parallel-rdp)
            // - device.ui (window/Vulkan/audio/saves)
            // - device.debug (GDB connection & breakpoints)
            // - device.agent (control server & state)
            let fresh = device::Device::new(false);
            device.cpu = fresh.cpu;
            device.cpu.running = true;
            device.cpu.overclock = settings.overclock;
            device.pif = fresh.pif;
            device.memory = fresh.memory;
            device.rsp = fresh.rsp;
            device.rdp = fresh.rdp;
            device.mi = fresh.mi;
            device.pi = fresh.pi;
            device.vi = fresh.vi;
            device.ai = fresh.ai;
            device.si = fresh.si;
            device.ri = fresh.ri;
            device.vru = fresh.vru;
            device.cart.is_viewer_buffer.fill(0);
            device.cart.latch = 0;
            device.cart.sc64 = fresh.cart.sc64;
            device.cart.flashram = fresh.cart.flashram;

            // Zero RDRAM in-place without reallocating!
            device.rdram.mem.fill(0);
            device.rdram.regs = [[0; device::rdram::RDRAM_REGS_COUNT]; 4];
            let rdram_size = device.rdram.size;
            device.rdram.mem[0x318..0x31C].copy_from_slice(&rdram_size.to_ne_bytes());
            device.rdram.mem[0x3F0..0x3F4].copy_from_slice(&rdram_size.to_ne_bytes());
            device.ri.regs[device::ri::RI_MODE_REG] = 0x0e;
            device.ri.regs[device::ri::RI_CONFIG_REG] = 0x40;

            device::cart::rom::init(device, &rom_bytes);
            device.agent.entry_point_vaddr = rom_entry_point_vaddr(&device.cart.rom);
            device.agent.halted_at_entry_fired = false;
            device.agent.frame_count = 0;
            device.agent.instruction_count = 0;

            device::init_rng_rtc(device, settings.rng_seed);
            device::mi::init(device);
            device::pif::init(device);
            if device::pif::vru_enabled(device) {
                device::controller::vru::init(device);
            }
            device::memory::init(device);
            device::cache::init(device);
            device::rsp_interface::init(device);
            device::rdp::init(device);
            device::cpu::init(device);
            device::vi::init(device);
            for (reg, &val) in device.vi.regs.iter().enumerate() {
                ui::video::set_register(reg as u32, val);
            }
            ui::audio::reset_game_audio(device);

            if !crate::retroachievements::get_hardcore() {
                cheats::init(
                    device,
                    &ui::storage::get_game_crc(&rom_bytes),
                    settings.cheats,
                );
            }

            device.agent.update_trap_flag();
            device.debug.update_trap_flag();

            Ok(match mode {
                ResetMode::Reload => format!(
                    "reloaded ROM from disk and cold-reset to 0xBFC00000 (entry {:#018x})",
                    device.agent.entry_point_vaddr
                ),
                _ => format!(
                    "cold-reset to 0xBFC00000 (entry {:#018x})",
                    device.agent.entry_point_vaddr
                ),
            })
        }
    }
}

pub fn handle_gdb_monitor(device: &mut device::Device, cmd: &str) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    if parts.is_empty() {
        return "Commands: status, reset [soft|hard|reload], screenshot <path>, record-start <path> [frames], record-stop, press <btns> [frames], input <btns> <x> <y>, clear-input, logs, entry, trap-break <on|off>\n".to_string();
    }
    match parts[0] {
        "status" => format!(
            "{}\n",
            serde_json::to_string_pretty(&build_status_json(device)).unwrap_or_default()
        ),
        "entry" => {
            let ep = device.agent.entry_point_vaddr;
            device.debug.temp_breakpoints.insert(ep);
            device.debug.update_trap_flag();
            format!("Set temporary breakpoint at ROM entry point {ep:#018x}\n")
        }
        "reset" => {
            let mode = match parts.get(1).copied() {
                Some("hard") => ResetMode::Hard,
                Some("reload") => ResetMode::Reload,
                Some("now") | Some("immediate") => ResetMode::SoftImmediate,
                _ => ResetMode::SoftImmediate,
            };
            match perform_reset(device, mode) {
                Ok(msg) => format!("OK: {msg}\n"),
                Err(e) => format!("ERROR: {e}\n"),
            }
        }
        "screenshot" | "snap" => {
            let Some(path) = parts.get(1) else {
                return "Usage: monitor screenshot <path.png>\n".to_string();
            };
            match take_screenshot_to_path(device, Path::new(path)) {
                Ok((w, h, active)) => {
                    format!("Saved {w}x{h} screenshot to {path} (vi_active={active})\n")
                }
                Err(e) => format!("ERROR: {e}\n"),
            }
        }
        "record-start" => {
            let Some(path) = parts.get(1) else {
                return "Usage: monitor record-start <path.mp4|webm|gif> [frames]\n".to_string();
            };
            let max_frames = parts.get(2).and_then(|s| s.parse::<u64>().ok());
            let _ = stop_active_recording(device);
            let source_fps = if device.cart.pal { 50 } else { 60 };
            let (mut w, mut h) = device.agent.record_size;
            if w == 0 || h == 0 {
                w = 640;
                h = 480;
            }
            match video_record::VideoRecorder::start(
                PathBuf::from(path),
                w,
                h,
                source_fps,
                device.agent.record_fps,
                !device.agent.record_no_audio,
                max_frames,
                false,
                None,
            ) {
                Ok(rec) => {
                    device.agent.recorder = Some(rec);
                    format!("Started video recording to {path} (max_frames={max_frames:?})\n")
                }
                Err(e) => format!("ERROR: {e}\n"),
            }
        }
        "record-stop" => match stop_active_recording(device) {
            Some(Ok(summary)) => format!(
                "Stopped recording: {} ({} frames, {:.2}s, {} bytes)\n",
                summary.path, summary.frames_recorded, summary.duration_secs, summary.bytes
            ),
            Some(Err(e)) => format!("ERROR: {e}\n"),
            None => "No recording is currently active\n".to_string(),
        },
        "press" => {
            let Some(btns) = parts.get(1) else {
                return "Usage: monitor press <BUTTONS> [frames]\n".to_string();
            };
            let frames = parts
                .get(2)
                .and_then(|f| f.parse::<u64>().ok())
                .unwrap_or(5);
            match parse_buttons(btns) {
                Ok(mask) => {
                    device.agent.ports[0].queue.push_back(TimedInput {
                        buttons: mask,
                        stick: None,
                        frames_left: frames.max(1),
                        completion_tx: None,
                    });
                    format!("Queued press {btns} for {frames} frames on P1\n")
                }
                Err(e) => format!("ERROR: {e}\n"),
            }
        }
        "input" => {
            let btns = parts.get(1).copied().unwrap_or("none");
            let sx = parts.get(2).and_then(|s| s.parse::<i8>().ok()).unwrap_or(0);
            let sy = parts.get(3).and_then(|s| s.parse::<i8>().ok()).unwrap_or(0);
            match parse_buttons(btns) {
                Ok(mask) => {
                    device.agent.ports[0].active = true;
                    device.agent.ports[0].held_buttons = mask;
                    device.agent.ports[0].held_stick = (sx, sy);
                    format!("Set P1 held input buttons={btns} stick=({sx},{sy})\n")
                }
                Err(e) => format!("ERROR: {e}\n"),
            }
        }
        "clear-input" => {
            device.agent.ports[0] = PortOverride::default();
            "Cleared P1 input override\n".to_string()
        }
        "logs" => {
            if device.agent.is_viewer_logs.is_empty() {
                "(no ISViewer output captured)\n".to_string()
            } else {
                format!("{}\n", device.agent.is_viewer_logs)
            }
        }
        "trap-break" => {
            let enable = !matches!(parts.get(1).copied(), Some("off" | "0" | "false"));
            device.debug.trap_guest_break = enable;
            format!("trap_guest_break = {enable}\n")
        }
        _ => "Unknown monitor command. Run `monitor` with no args for help.\n".to_string(),
    }
}

fn process_control_requests(device: &mut device::Device) {
    device
        .agent
        .has_pending_work
        .store(false, Ordering::Release);
    loop {
        let next = device
            .agent
            .control_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        let Some((req, tx)) = next else {
            break;
        };
        dispatch_control_request(device, req, tx);
    }

    if let Some((mode, maybe_tx)) = device.agent.pending_reset.take() {
        let res = perform_reset(device, mode);
        if let Some(tx) = maybe_tx {
            let resp = match res {
                Ok(msg) => ControlResponse::ok(serde_json::json!({
                    "message": msg,
                    "status": build_status_json(device),
                })),
                Err(e) => ControlResponse::err(e),
            };
            let _ = tx.send(resp);
        }
        device.agent.update_trap_flag();
    }
}

fn dispatch_control_request(
    device: &mut device::Device,
    req: ControlRequest,
    tx: Sender<ControlResponse>,
) {
    match req {
        ControlRequest::Status => {
            let _ = tx.send(ControlResponse::ok(build_status_json(device)));
        }
        ControlRequest::Screenshot { path } => {
            let p = PathBuf::from(&path);
            let resp = match take_screenshot_to_path(device, &p) {
                Ok((w, h, vi_active)) => ControlResponse::ok(serde_json::json!({
                    "path": p.display().to_string(),
                    "width": w,
                    "height": h,
                    "vi_active": vi_active,
                    "frame": device.agent.frame_count,
                    "pc": format!("{:#018x}", gdb::canonical_vaddr(device.cpu.pc)),
                })),
                Err(e) => ControlResponse::err(e),
            };
            let _ = tx.send(resp);
        }
        ControlRequest::RecordStart {
            path,
            frames,
            fps,
            size,
            no_audio,
            wait,
        } => {
            if wait && frames.is_none() {
                let _ = tx.send(ControlResponse::err(
                    "--wait on record-start requires --frames <N>",
                ));
                return;
            }
            let (default_w, default_h) = if device.agent.record_size.0 > 0 {
                device.agent.record_size
            } else {
                (640, 480)
            };
            let (w, h) = match size {
                Some(ref s) => match video_record::parse_dimensions(s) {
                    Ok(dims) => dims,
                    Err(e) => {
                        let _ = tx.send(ControlResponse::err(e));
                        return;
                    }
                },
                None => (default_w, default_h),
            };
            let _ = stop_active_recording(device);
            let source_fps = if device.cart.pal { 50 } else { 60 };
            let target_fps = fps.or(device.agent.record_fps);
            let was_paused = device.agent.paused;
            let pause_on_finish = wait && was_paused;
            let completion_tx = if wait { Some(tx.clone()) } else { None };

            match video_record::VideoRecorder::start(
                PathBuf::from(&path),
                w,
                h,
                source_fps,
                target_fps,
                !(no_audio || device.agent.record_no_audio),
                frames,
                pause_on_finish,
                completion_tx,
            ) {
                Ok(rec) => {
                    let actual_fps = rec.target_fps;
                    let has_audio = rec.record_audio;
                    device.agent.recorder = Some(rec);
                    if wait {
                        device.agent.paused = false;
                        device.debug.halted = false;
                        device.agent.update_trap_flag();
                        device.debug.update_trap_flag();
                    } else {
                        let _ = tx.send(ControlResponse::ok(serde_json::json!({
                            "recording": true,
                            "path": path,
                            "width": w,
                            "height": h,
                            "fps": actual_fps,
                            "audio": has_audio,
                            "max_frames": frames,
                        })));
                    }
                }
                Err(e) => {
                    let _ = tx.send(ControlResponse::err(e));
                }
            }
        }
        ControlRequest::RecordStop => {
            if let Some(mut rec) = device.agent.recorder.take() {
                // Clear completion_tx so we don't double-send if someone stops a --wait recording early
                let prev_wait_tx = rec.completion_tx.take();
                let res = rec.finish();
                let resp = match res {
                    Ok(summary) => {
                        ControlResponse::ok(serde_json::to_value(&summary).unwrap_or_default())
                    }
                    Err(e) => ControlResponse::err(e),
                };
                if let Some(wtx) = prev_wait_tx {
                    let _ = wtx.send(ControlResponse::err(
                        "recording stopped early via record-stop",
                    ));
                }
                let _ = tx.send(resp);
            } else {
                let _ = tx.send(ControlResponse::err("no recording is currently active"));
            }
        }
        ControlRequest::Reset { mode } => match perform_reset(device, mode) {
            Ok(msg) => {
                let _ = tx.send(ControlResponse::ok(serde_json::json!({
                    "message": msg,
                    "status": build_status_json(device),
                })));
            }
            Err(e) => {
                let _ = tx.send(ControlResponse::err(e));
            }
        },
        ControlRequest::Pause => {
            device.agent.paused = true;
            device.agent.update_trap_flag();
            let _ = tx.send(ControlResponse::ok(build_status_json(device)));
        }
        ControlRequest::Resume => {
            device.agent.paused = false;
            device.debug.halted = false;
            device.debug.wait_for_attach = false;
            device.agent.update_trap_flag();
            device.debug.update_trap_flag();
            let _ = tx.send(ControlResponse::ok(build_status_json(device)));
        }
        ControlRequest::Step { instructions } => {
            let count = instructions.max(1);
            device.agent.paused = false;
            device.debug.halted = false;
            device.agent.pending_step_wait = Some(PendingStepWait {
                instructions_left: count,
                tx,
            });
            device.agent.update_trap_flag();
            device.debug.update_trap_flag();
        }
        ControlRequest::StepFrame { frames, screenshot } => {
            let count = frames.max(1);
            device.agent.paused = false;
            device.debug.halted = false;
            device.agent.pending_frame_waits.push(PendingFrameWait {
                frames_left: count,
                screenshot: screenshot.map(PathBuf::from),
                pause_after: true,
                tx,
            });
            device.agent.update_trap_flag();
            device.debug.update_trap_flag();
        }
        ControlRequest::Press {
            buttons,
            frames,
            port,
            stick_x,
            stick_y,
            wait,
        } => {
            if !(1..=4).contains(&port) {
                let _ = tx.send(ControlResponse::err("port must be 1..=4"));
                return;
            }
            let mask = match parse_buttons(&buttons) {
                Ok(m) => m,
                Err(e) => {
                    let _ = tx.send(ControlResponse::err(e));
                    return;
                }
            };
            let stick = if stick_x.is_some() || stick_y.is_some() {
                Some((stick_x.unwrap_or(0), stick_y.unwrap_or(0)))
            } else {
                None
            };
            let dur = frames.max(1);
            if wait {
                // Ensure emulator runs if paused? Only unpause if not halted by GDB
                device.agent.ports[port - 1].queue.push_back(TimedInput {
                    buttons: mask,
                    stick,
                    frames_left: dur,
                    completion_tx: Some(tx),
                });
            } else {
                device.agent.ports[port - 1].queue.push_back(TimedInput {
                    buttons: mask,
                    stick,
                    frames_left: dur,
                    completion_tx: None,
                });
                let _ = tx.send(ControlResponse::ok(serde_json::json!({
                    "queued": true,
                    "port": port,
                    "buttons": format_buttons(mask),
                    "frames": dur,
                })));
            }
        }
        ControlRequest::Input {
            buttons,
            stick_x,
            stick_y,
            port,
        } => {
            if !(1..=4).contains(&port) {
                let _ = tx.send(ControlResponse::err("port must be 1..=4"));
                return;
            }
            let p = &mut device.agent.ports[port - 1];
            if let Some(b_str) = buttons {
                match parse_buttons(&b_str) {
                    Ok(mask) => p.held_buttons = mask,
                    Err(e) => {
                        let _ = tx.send(ControlResponse::err(e));
                        return;
                    }
                }
            }
            if let Some(sx) = stick_x {
                p.held_stick.0 = sx;
            }
            if let Some(sy) = stick_y {
                p.held_stick.1 = sy;
            }
            p.active = p.held_buttons != 0 || p.held_stick != (0, 0);
            let _ = tx.send(ControlResponse::ok(serde_json::json!({
                "port": port,
                "active": p.active,
                "buttons": format_buttons(p.held_buttons),
                "stick_x": p.held_stick.0,
                "stick_y": p.held_stick.1,
            })));
        }
        ControlRequest::ClearInput { port } => {
            if let Some(port_num) = port {
                if !(1..=4).contains(&port_num) {
                    let _ = tx.send(ControlResponse::err("port must be 1..=4"));
                    return;
                }
                device.agent.ports[port_num - 1] = PortOverride::default();
            } else {
                device.agent.ports = Default::default();
            }
            let _ = tx.send(ControlResponse::ok(serde_json::json!({ "cleared": true })));
        }
        ControlRequest::Regs => {
            let _ = tx.send(ControlResponse::ok(build_regs_json(device)));
        }
        ControlRequest::MemRead { addr, len, phys } => {
            let parsed_addr = match parse_hex_or_dec_u64(&addr) {
                Ok(a) => a,
                Err(e) => {
                    let _ = tx.send(ControlResponse::err(e));
                    return;
                }
            };
            if let Some(bytes) = gdb::debug_read_bytes(device, parsed_addr, len, phys) {
                let mut hex = String::with_capacity(bytes.len() * 2);
                for b in &bytes {
                    use std::fmt::Write;
                    let _ = write!(&mut hex, "{b:02x}");
                }
                let ascii: String = bytes
                    .iter()
                    .map(|&b| {
                        if (0x20..=0x7E).contains(&b) {
                            b as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                let _ = tx.send(ControlResponse::ok(serde_json::json!({
                    "addr": format!("{parsed_addr:#018x}"),
                    "len": bytes.len(),
                    "hex": hex,
                    "ascii": ascii,
                })));
            } else {
                let _ = tx.send(ControlResponse::err(format!(
                    "unmapped or unreadable address {parsed_addr:#x}"
                )));
            }
        }
        ControlRequest::MemWrite { addr, hex, phys } => {
            let parsed_addr = match parse_hex_or_dec_u64(&addr) {
                Ok(a) => a,
                Err(e) => {
                    let _ = tx.send(ControlResponse::err(e));
                    return;
                }
            };
            let clean_hex: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
            if !clean_hex.len().is_multiple_of(2) {
                let _ = tx.send(ControlResponse::err("hex string must have even length"));
                return;
            }
            let mut bytes = Vec::with_capacity(clean_hex.len() / 2);
            for chunk in clean_hex.as_bytes().as_chunks::<2>().0 {
                let (Some(hi), Some(lo)) = (
                    (chunk[0] as char).to_digit(16),
                    (chunk[1] as char).to_digit(16),
                ) else {
                    let _ = tx.send(ControlResponse::err("invalid hex digit"));
                    return;
                };
                bytes.push(((hi << 4) | lo) as u8);
            }
            if gdb::debug_write_bytes(device, parsed_addr, &bytes, phys) {
                let _ = tx.send(ControlResponse::ok(serde_json::json!({
                    "addr": format!("{parsed_addr:#018x}"),
                    "written": bytes.len(),
                })));
            } else {
                let _ = tx.send(ControlResponse::err(format!(
                    "failed to write to address {parsed_addr:#x}"
                )));
            }
        }
        ControlRequest::Breakpoint { addr, remove } => {
            let parsed_addr = match parse_hex_or_dec_u64(&addr) {
                Ok(a) => gdb::canonical_vaddr(a),
                Err(e) => {
                    let _ = tx.send(ControlResponse::err(e));
                    return;
                }
            };
            if remove {
                device.debug.breakpoints.remove(&parsed_addr);
            } else {
                device.debug.breakpoints.insert(parsed_addr);
            }
            device.debug.update_trap_flag();
            let _ = tx.send(ControlResponse::ok(serde_json::json!({
                "breakpoint": format!("{parsed_addr:#018x}"),
                "active": !remove,
                "all_breakpoints": device.debug.breakpoints.iter().map(|b| format!("{b:#018x}")).collect::<Vec<_>>(),
            })));
        }
        ControlRequest::Logs { clear } => {
            let logs = device.agent.is_viewer_logs.clone();
            if clear {
                device.agent.is_viewer_logs.clear();
            }
            let _ = tx.send(ControlResponse::ok(serde_json::json!({
                "logs": logs,
                "len": logs.len(),
            })));
        }
        ControlRequest::Quit => {
            device.cpu.running = false;
            device.agent.paused = false;
            device.debug.halted = false;
            device.agent.update_trap_flag();
            device.debug.update_trap_flag();
            let _ = tx.send(ControlResponse::ok(serde_json::json!({ "quitting": true })));
        }
    }
}

/// Fast periodic poll called every 4096 instructions during free-running execution.
#[inline]
pub fn poll_periodic(device: &mut device::Device) {
    if device.agent.has_pending_work.load(Ordering::Acquire) {
        process_control_requests(device);
    }
    if device.debug.enabled {
        device.debug.poll_counter = device.debug.poll_counter.wrapping_add(1);
        if (device.debug.poll_counter & 0xF) == 0 {
            gdb::poll(device);
        }
    }
}

/// Called right before fetching/executing the instruction at `device.cpu.pc`
/// whenever `device.debug.trap_check_needed || device.agent.trap_check_needed` is true.
/// Returns `true` if the CPU should execute the current instruction, or `false` to re-loop.
pub fn before_instruction(device: &mut device::Device) -> bool {
    if device.agent.has_pending_work.load(Ordering::Acquire) {
        process_control_requests(device);
    }
    if !device.cpu.running {
        return false;
    }

    let cur_pc = gdb::canonical_vaddr(device.cpu.pc);

    // Check `--halt-at-entry` once when ROM finishes IPL3 boot and reaches header entry point
    if device.agent.halt_at_entry
        && !device.agent.halted_at_entry_fired
        && cur_pc == device.agent.entry_point_vaddr
    {
        device.agent.halted_at_entry_fired = true;
        eprintln!(
            "[gopher64-agent] Reached ROM entry point {cur_pc:#018x} after IPL3 load; halting."
        );
        if device.debug.enabled {
            device.debug.halted = true;
            if device.debug.is_attached() {
                device.debug.pending_stop_reply = Some("T05swbreak:;".to_string());
            }
        } else {
            device.agent.paused = true;
        }
        device.agent.update_trap_flag();
        device.debug.update_trap_flag();
    }

    // Check GDB execution breakpoints unless skipping this exact PC for one instruction
    if !device.debug.halted && !device.agent.paused {
        if device.debug.skip_bp_once == Some(cur_pc) {
            device.debug.skip_bp_once = None;
            device.debug.update_trap_flag();
        } else if device.debug.breakpoints.contains(&cur_pc)
            || device.debug.temp_breakpoints.remove(&cur_pc)
        {
            if device.debug.enabled && device.debug.is_attached() {
                device.debug.halted = true;
                device.debug.single_step = false;
                device.debug.pending_stop_reply = Some("T05swbreak:;".to_string());
            } else {
                device.agent.paused = true;
            }
            device.agent.update_trap_flag();
            device.debug.update_trap_flag();
        }
    }

    if device.debug.halted || device.agent.paused {
        gdb::send_pending_stop_reply(device);
        halt_loop(device);
        return false;
    }

    true
}

/// Called right after an instruction executes when single-stepping or watchpoints are active.
pub fn after_instruction(device: &mut device::Device) {
    if let Some((kind, vaddr)) = device.debug.watchpoint_hit.take() {
        let tag = match kind {
            gdb::WatchKind::Write => "watch",
            gdb::WatchKind::Read => "rwatch",
            gdb::WatchKind::Access => "awatch",
        };
        device.debug.single_step = false;
        if device.debug.enabled && device.debug.is_attached() {
            device.debug.halted = true;
            device.debug.pending_stop_reply = Some(format!("T05{tag}:{vaddr:x};"));
        } else {
            device.agent.paused = true;
        }
        device.debug.update_trap_flag();
        device.agent.update_trap_flag();
    } else if device.debug.single_step {
        device.debug.single_step = false;
        device.debug.halted = true;
        device.debug.pending_stop_reply = Some("T05".to_string());
        device.debug.update_trap_flag();
    }

    if let Some(mut wait) = device.agent.pending_step_wait.take() {
        wait.instructions_left = wait.instructions_left.saturating_sub(1);
        if wait.instructions_left == 0 {
            device.agent.paused = true;
            device.agent.update_trap_flag();
            let _ = wait.tx.send(ControlResponse::ok(build_status_json(device)));
        } else {
            device.agent.pending_step_wait = Some(wait);
        }
    }
}

fn halt_loop(device: &mut device::Device) {
    while device.cpu.running && (device.debug.halted || device.agent.paused) {
        if !device.ui.video.headless && !device.ui.video.window.is_null() {
            unsafe { sdl3_sys::events::SDL_PumpEvents() };
            let cb = unsafe { ui::video::rdp_check_callback() };
            if !cb.emu_running {
                device.cpu.running = false;
                break;
            }
        }
        gdb::poll(device);
        process_control_requests(device);
        if !device.debug.halted && !device.agent.paused {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Called once every VI screen update (1 emulated frame).
pub fn on_frame(device: &mut device::Device) {
    device.agent.frame_count += 1;
    let frame = device.agent.frame_count;

    // Advance timed per-port controller presses
    let mut completed_press_txs = Vec::new();
    for port in &mut device.agent.ports {
        if let Some(front) = port.queue.front_mut() {
            front.frames_left = front.frames_left.saturating_sub(1);
            if front.frames_left == 0
                && let Some(done) = port.queue.pop_front()
                && let Some(tx) = done.completion_tx
            {
                completed_press_txs.push(tx);
            }
        }
    }

    // Advance CLI `--input-script`
    advance_script_on_frame(device);

    // Capture frame into active video recorder (if any)
    if device.agent.recorder.is_some() {
        let captured = ui::video::capture_screen();
        let reached_limit = if let Some(rec) = device.agent.recorder.as_mut() {
            let view = captured
                .as_ref()
                .map(|(buf, w, h)| (buf.as_slice(), *w, *h));
            match rec.on_vi_frame(view) {
                Ok(done) => done,
                Err(e) => {
                    eprintln!("[gopher64-video] Frame write error: {e}");
                    true
                }
            }
        } else {
            false
        };
        if reached_limit {
            let _ = stop_active_recording(device);
        }
    }

    // Periodic `--screenshot-every`
    if let Some(every) = device.agent.screenshot_every
        && every > 0
        && frame.is_multiple_of(every)
    {
        let dir = device
            .agent
            .screenshot_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let path = dir.join(format!("frame_{frame:06}.png"));
        if let Err(e) = take_screenshot_to_path(device, &path) {
            eprintln!("[gopher64-agent] Periodic screenshot failed: {e}");
        }
    }

    // Notify any `--wait` press callers
    if !completed_press_txs.is_empty() {
        let status = build_status_json(device);
        for tx in completed_press_txs {
            let _ = tx.send(ControlResponse::ok(status.clone()));
        }
    }

    // Advance any `step-frame` waiters
    if !device.agent.pending_frame_waits.is_empty() {
        let mut remaining = Vec::new();
        let mut finished = Vec::new();
        for mut w in device.agent.pending_frame_waits.drain(..) {
            w.frames_left = w.frames_left.saturating_sub(1);
            if w.frames_left == 0 {
                finished.push(w);
            } else {
                remaining.push(w);
            }
        }
        device.agent.pending_frame_waits = remaining;

        for w in finished {
            if w.pause_after {
                device.agent.paused = true;
                device.agent.update_trap_flag();
            }
            let snap_info = if let Some(ref path) = w.screenshot {
                match take_screenshot_to_path(device, path) {
                    Ok((width, height, vi_active)) => Some(serde_json::json!({
                        "path": path.display().to_string(),
                        "width": width,
                        "height": height,
                        "vi_active": vi_active,
                    })),
                    Err(e) => Some(serde_json::json!({ "error": e })),
                }
            } else {
                None
            };
            let mut payload = build_status_json(device);
            if let (Some(obj), Some(snap)) = (payload.as_object_mut(), snap_info) {
                obj.insert("screenshot".to_string(), snap);
            }
            let _ = w.tx.send(ControlResponse::ok(payload));
        }
    }

    // Check `--frames <N>` one-shot exit target
    if let Some(target) = device.agent.target_frames
        && frame >= target
    {
        if let Some(path) = device.agent.exit_screenshot.clone() {
            match take_screenshot_to_path(device, &path) {
                Ok((w, h, active)) => {
                    eprintln!(
                        "[gopher64-agent] Saved {w}x{h} screenshot to {} at frame {frame} (vi_active={active})",
                        path.display()
                    );
                }
                Err(e) => eprintln!("[gopher64-agent] Screenshot error: {e}"),
            }
        }
        device.cpu.running = false;
        return;
    }

    process_control_requests(device);
    gdb::poll(device);
}

fn advance_script_on_frame(device: &mut device::Device) {
    if let Some((_, _, ref mut frames_left)) = device.agent.active_script_hold {
        *frames_left = frames_left.saturating_sub(1);
        if *frames_left > 0 {
            return;
        }
        device.agent.active_script_hold = None;
    }

    while let Some(action) = device.agent.script.pop_front() {
        match action {
            ScriptAction::Wait { frames } => {
                if frames > 0 {
                    device.agent.active_script_hold = Some((0, (0, 0), frames));
                    break;
                }
            }
            ScriptAction::Hold {
                buttons,
                stick,
                frames,
            } => {
                if frames > 0 {
                    device.agent.active_script_hold = Some((buttons, stick, frames));
                    break;
                }
            }
            ScriptAction::Screenshot { path } => {
                if let Err(e) = take_screenshot_to_path(device, &path) {
                    eprintln!("[gopher64-agent] Script screenshot failed: {e}");
                }
            }
            ScriptAction::RecordStart { path } => {
                let _ = stop_active_recording(device);
                let source_fps = if device.cart.pal { 50 } else { 60 };
                let (mut w, mut h) = device.agent.record_size;
                if w == 0 || h == 0 {
                    w = 640;
                    h = 480;
                }
                match video_record::VideoRecorder::start(
                    path,
                    w,
                    h,
                    source_fps,
                    device.agent.record_fps,
                    !device.agent.record_no_audio,
                    None,
                    false,
                    None,
                ) {
                    Ok(rec) => device.agent.recorder = Some(rec),
                    Err(e) => eprintln!("[gopher64-video] Script record_start failed: {e}"),
                }
            }
            ScriptAction::RecordStop => {
                if let Some(Err(e)) = stop_active_recording(device) {
                    eprintln!("[gopher64-video] Script record_stop failed: {e}");
                }
            }
            ScriptAction::Reset { mode } => {
                if let Err(e) = perform_reset(device, mode) {
                    eprintln!("[gopher64-agent] Script reset failed: {e}");
                }
                break;
            }
        }
    }
}

// ======================= `gopher64 ctl` CLI Client =======================

#[derive(ClapArgs, Debug)]
pub struct CtlArgs {
    /// Unix domain socket path of the running gopher64 instance (defaults to $GOPHER64_SOCKET or /tmp/gopher64.sock)
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Connect via TCP (HOST:PORT) instead of Unix domain socket
    #[arg(long)]
    pub addr: Option<String>,
    #[command(subcommand)]
    pub command: CtlCommand,
}

#[derive(Subcommand, Debug)]
pub enum CtlCommand {
    /// Query emulator status (PC, frame, COP0, VI, input, breakpoints)
    Status,
    /// Capture a PNG screenshot from the running emulator
    Screenshot {
        /// Output PNG file path
        path: PathBuf,
    },
    /// Start recording video (.mp4, .webm, or .gif) with N64 audio from the running emulator
    RecordStart {
        /// Output video file path (.mp4, .webm, .gif)
        path: PathBuf,
        /// Stop automatically after N VI frames (optional)
        #[arg(short, long)]
        frames: Option<u64>,
        /// Output frame rate (defaults to 60 NTSC / 50 PAL)
        #[arg(long)]
        fps: Option<u32>,
        /// Output canvas resolution WxH (default 640x480)
        #[arg(long)]
        size: Option<String>,
        /// Omit N64 audio track
        #[arg(long)]
        no_audio: bool,
        /// Block until --frames completes and the video file is finalized
        #[arg(short, long)]
        wait: bool,
    },
    /// Stop an active video recording and finalize the output file
    RecordStop,
    /// Reset the emulated N64 (soft NMI reset, hard cold reboot, or reload ROM from disk)
    Reset {
        /// Cold-reset all hardware back to 0xBFC00000
        #[arg(long)]
        hard: bool,
        /// Reload the ROM file from disk and cold-reset
        #[arg(long)]
        reload: bool,
        /// Execute soft reset immediately without 0.5s pre-NMI delay
        #[arg(long)]
        immediate: bool,
    },
    /// Pause CPU execution
    Pause,
    /// Resume CPU execution
    Resume,
    /// Step N CPU instructions and pause
    Step {
        #[arg(default_value_t = 1)]
        instructions: u64,
    },
    /// Advance N VI frames and pause (with optional screenshot)
    StepFrame {
        #[arg(default_value_t = 1)]
        frames: u64,
        #[arg(long)]
        screenshot: Option<PathBuf>,
    },
    /// Press controller button(s) for N frames, then release
    Press {
        /// Comma or '+' separated buttons: A,B,Z,START,L,R,DU,DD,DL,DR,CU,CD,CL,CR
        buttons: String,
        /// Number of VI frames to hold the button(s)
        #[arg(short, long, default_value_t = 5)]
        frames: u64,
        /// Controller port (1-4)
        #[arg(short, long, default_value_t = 1)]
        port: usize,
        /// Optional analog stick X (-85..85)
        #[arg(long, allow_hyphen_values = true)]
        stick_x: Option<i8>,
        /// Optional analog stick Y (-85..85)
        #[arg(long, allow_hyphen_values = true)]
        stick_y: Option<i8>,
        /// Block until the press finishes executing all frames
        #[arg(short, long)]
        wait: bool,
    },
    /// Hold controller button(s) and/or analog stick position until changed or cleared
    Input {
        /// Buttons to hold (use "none" to release held buttons)
        #[arg(short, long)]
        buttons: Option<String>,
        /// Analog stick X (-85..85)
        #[arg(short = 'x', long, allow_hyphen_values = true)]
        stick_x: Option<i8>,
        /// Analog stick Y (-85..85)
        #[arg(short = 'y', long, allow_hyphen_values = true)]
        stick_y: Option<i8>,
        /// Controller port (1-4)
        #[arg(short, long, default_value_t = 1)]
        port: usize,
    },
    /// Clear held/queued programmatic inputs
    ClearInput {
        /// Optional port (1-4); omit to clear all ports
        #[arg(short, long)]
        port: Option<usize>,
    },
    /// Dump all VR4300 GPR, HI/LO, PC, and COP0 registers
    Regs,
    /// Read memory bytes at a virtual (or --phys) address
    MemRead {
        /// Hex or decimal address (e.g. 0x80000400)
        addr: String,
        /// Number of bytes to read
        len: usize,
        /// Interpret address as raw physical address
        #[arg(long)]
        phys: bool,
    },
    /// Write hex bytes to a virtual (or --phys) address with cache coherency
    MemWrite {
        /// Hex or decimal address (e.g. 0x80000400)
        addr: String,
        /// Even-length hex string of bytes to write
        hex: String,
        /// Interpret address as raw physical address
        #[arg(long)]
        phys: bool,
    },
    /// Add or remove an execution breakpoint
    Breakpoint {
        /// Hex or decimal virtual address (e.g. 0x80212be0)
        addr: String,
        /// Remove breakpoint instead of adding
        #[arg(long)]
        remove: bool,
    },
    /// Read captured ISViewer (libdragon debugf/printf) logs
    Logs {
        /// Clear the log buffer after reading
        #[arg(long)]
        clear: bool,
    },
    /// Cleanly shut down the running emulator
    Quit,
}

pub fn run_ctl_client(ctl: CtlArgs) -> std::io::Result<()> {
    let req = match ctl.command {
        CtlCommand::Status => ControlRequest::Status,
        CtlCommand::Screenshot { path } => {
            let abs = if path.is_absolute() {
                path
            } else {
                std::env::current_dir()?.join(path)
            };
            ControlRequest::Screenshot {
                path: abs.display().to_string(),
            }
        }
        CtlCommand::RecordStart {
            path,
            frames,
            fps,
            size,
            no_audio,
            wait,
        } => {
            let abs = if path.is_absolute() {
                path
            } else {
                std::env::current_dir()?.join(path)
            };
            ControlRequest::RecordStart {
                path: abs.display().to_string(),
                frames,
                fps,
                size,
                no_audio,
                wait,
            }
        }
        CtlCommand::RecordStop => ControlRequest::RecordStop,
        CtlCommand::Reset {
            hard,
            reload,
            immediate,
        } => {
            let mode = if reload {
                ResetMode::Reload
            } else if hard {
                ResetMode::Hard
            } else if immediate {
                ResetMode::SoftImmediate
            } else {
                ResetMode::Soft
            };
            ControlRequest::Reset { mode }
        }
        CtlCommand::Pause => ControlRequest::Pause,
        CtlCommand::Resume => ControlRequest::Resume,
        CtlCommand::Step { instructions } => ControlRequest::Step { instructions },
        CtlCommand::StepFrame { frames, screenshot } => {
            let abs_snap = match screenshot {
                Some(p) if p.is_absolute() => Some(p.display().to_string()),
                Some(p) => Some(std::env::current_dir()?.join(p).display().to_string()),
                None => None,
            };
            ControlRequest::StepFrame {
                frames,
                screenshot: abs_snap,
            }
        }
        CtlCommand::Press {
            buttons,
            frames,
            port,
            stick_x,
            stick_y,
            wait,
        } => ControlRequest::Press {
            buttons,
            frames,
            port,
            stick_x,
            stick_y,
            wait,
        },
        CtlCommand::Input {
            buttons,
            stick_x,
            stick_y,
            port,
        } => ControlRequest::Input {
            buttons,
            stick_x,
            stick_y,
            port,
        },
        CtlCommand::ClearInput { port } => ControlRequest::ClearInput { port },
        CtlCommand::Regs => ControlRequest::Regs,
        CtlCommand::MemRead { addr, len, phys } => ControlRequest::MemRead { addr, len, phys },
        CtlCommand::MemWrite { addr, hex, phys } => ControlRequest::MemWrite { addr, hex, phys },
        CtlCommand::Breakpoint { addr, remove } => ControlRequest::Breakpoint { addr, remove },
        CtlCommand::Logs { clear } => ControlRequest::Logs { clear },
        CtlCommand::Quit => ControlRequest::Quit,
    };

    let parsed = send_control_request(ctl.addr.as_deref(), ctl.socket.as_deref(), &req)?;
    let pretty = serde_json::to_string_pretty(&parsed).map_err(std::io::Error::other)?;
    println!("{pretty}");
    if !parsed.ok {
        return Err(std::io::Error::other(
            parsed.error.unwrap_or_else(|| "command failed".to_string()),
        ));
    }
    Ok(())
}

pub fn send_control_request(
    addr: Option<&str>,
    socket: Option<&Path>,
    req: &ControlRequest,
) -> std::io::Result<ControlResponse> {
    let mut payload = serde_json::to_vec(req).map_err(std::io::Error::other)?;
    payload.push(b'\n');

    let resolved_addr = addr
        .map(String::from)
        .or_else(|| std::env::var("GOPHER64_ADDR").ok());

    let mut resp_line = String::new();
    if let Some(tcp_addr) = resolved_addr {
        let mut stream = std::net::TcpStream::connect(&tcp_addr)?;
        stream.write_all(&payload)?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut resp_line)?;
    } else {
        #[cfg(unix)]
        {
            let socket_path = socket
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("GOPHER64_SOCKET").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from(DEFAULT_CONTROL_SOCKET));
            let mut stream =
                std::os::unix::net::UnixStream::connect(&socket_path).map_err(|e| {
                    std::io::Error::new(
                        e.kind(),
                        format!(
                            "Could not connect to gopher64 control socket at {}: {e}",
                            socket_path.display()
                        ),
                    )
                })?;
            stream.write_all(&payload)?;
            stream.flush()?;
            let mut reader = BufReader::new(stream);
            reader.read_line(&mut resp_line)?;
        }
        #[cfg(not(unix))]
        {
            let _ = socket;
            let default_addr = format!("127.0.0.1:{DEFAULT_CONTROL_PORT}");
            let mut stream = std::net::TcpStream::connect(&default_addr).map_err(|e| {
                std::io::Error::new(
                    e.kind(),
                    format!("Could not connect to gopher64 control port at {default_addr}: {e}"),
                )
            })?;
            stream.write_all(&payload)?;
            stream.flush()?;
            let mut reader = BufReader::new(stream);
            reader.read_line(&mut resp_line)?;
        }
    }

    serde_json::from_str(resp_line.trim()).map_err(std::io::Error::other)
}
