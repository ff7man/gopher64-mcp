use crate::device;
use rustc_hash::FxHashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

const TARGET_XML: &[u8] = br#"<?xml version="1.0"?>
<!DOCTYPE target SYSTEM "gdb-target.dtd">
<target version="1.0">
  <architecture>mips:4000</architecture>
  <feature name="org.gnu.gdb.mips.cpu">
    <reg name="r0" bitsize="64" regnum="0"/>
    <reg name="r1" bitsize="64" regnum="1"/>
    <reg name="r2" bitsize="64" regnum="2"/>
    <reg name="r3" bitsize="64" regnum="3"/>
    <reg name="r4" bitsize="64" regnum="4"/>
    <reg name="r5" bitsize="64" regnum="5"/>
    <reg name="r6" bitsize="64" regnum="6"/>
    <reg name="r7" bitsize="64" regnum="7"/>
    <reg name="r8" bitsize="64" regnum="8"/>
    <reg name="r9" bitsize="64" regnum="9"/>
    <reg name="r10" bitsize="64" regnum="10"/>
    <reg name="r11" bitsize="64" regnum="11"/>
    <reg name="r12" bitsize="64" regnum="12"/>
    <reg name="r13" bitsize="64" regnum="13"/>
    <reg name="r14" bitsize="64" regnum="14"/>
    <reg name="r15" bitsize="64" regnum="15"/>
    <reg name="r16" bitsize="64" regnum="16"/>
    <reg name="r17" bitsize="64" regnum="17"/>
    <reg name="r18" bitsize="64" regnum="18"/>
    <reg name="r19" bitsize="64" regnum="19"/>
    <reg name="r20" bitsize="64" regnum="20"/>
    <reg name="r21" bitsize="64" regnum="21"/>
    <reg name="r22" bitsize="64" regnum="22"/>
    <reg name="r23" bitsize="64" regnum="23"/>
    <reg name="r24" bitsize="64" regnum="24"/>
    <reg name="r25" bitsize="64" regnum="25"/>
    <reg name="r26" bitsize="64" regnum="26"/>
    <reg name="r27" bitsize="64" regnum="27"/>
    <reg name="r28" bitsize="64" regnum="28"/>
    <reg name="r29" bitsize="64" regnum="29"/>
    <reg name="r30" bitsize="64" regnum="30"/>
    <reg name="r31" bitsize="64" regnum="31"/>
    <reg name="lo" bitsize="64" regnum="33"/>
    <reg name="hi" bitsize="64" regnum="34"/>
    <reg name="pc" bitsize="64" regnum="37"/>
  </feature>
  <feature name="org.gnu.gdb.mips.cp0">
    <reg name="status" bitsize="64" regnum="32"/>
    <reg name="badvaddr" bitsize="64" regnum="35"/>
    <reg name="cause" bitsize="64" regnum="36"/>
  </feature>
  <feature name="org.gnu.gdb.mips.fpu">
    <reg name="f0" bitsize="64" type="ieee_double" regnum="38"/>
    <reg name="f1" bitsize="64" type="ieee_double" regnum="39"/>
    <reg name="f2" bitsize="64" type="ieee_double" regnum="40"/>
    <reg name="f3" bitsize="64" type="ieee_double" regnum="41"/>
    <reg name="f4" bitsize="64" type="ieee_double" regnum="42"/>
    <reg name="f5" bitsize="64" type="ieee_double" regnum="43"/>
    <reg name="f6" bitsize="64" type="ieee_double" regnum="44"/>
    <reg name="f7" bitsize="64" type="ieee_double" regnum="45"/>
    <reg name="f8" bitsize="64" type="ieee_double" regnum="46"/>
    <reg name="f9" bitsize="64" type="ieee_double" regnum="47"/>
    <reg name="f10" bitsize="64" type="ieee_double" regnum="48"/>
    <reg name="f11" bitsize="64" type="ieee_double" regnum="49"/>
    <reg name="f12" bitsize="64" type="ieee_double" regnum="50"/>
    <reg name="f13" bitsize="64" type="ieee_double" regnum="51"/>
    <reg name="f14" bitsize="64" type="ieee_double" regnum="52"/>
    <reg name="f15" bitsize="64" type="ieee_double" regnum="53"/>
    <reg name="f16" bitsize="64" type="ieee_double" regnum="54"/>
    <reg name="f17" bitsize="64" type="ieee_double" regnum="55"/>
    <reg name="f18" bitsize="64" type="ieee_double" regnum="56"/>
    <reg name="f19" bitsize="64" type="ieee_double" regnum="57"/>
    <reg name="f20" bitsize="64" type="ieee_double" regnum="58"/>
    <reg name="f21" bitsize="64" type="ieee_double" regnum="59"/>
    <reg name="f22" bitsize="64" type="ieee_double" regnum="60"/>
    <reg name="f23" bitsize="64" type="ieee_double" regnum="61"/>
    <reg name="f24" bitsize="64" type="ieee_double" regnum="62"/>
    <reg name="f25" bitsize="64" type="ieee_double" regnum="63"/>
    <reg name="f26" bitsize="64" type="ieee_double" regnum="64"/>
    <reg name="f27" bitsize="64" type="ieee_double" regnum="65"/>
    <reg name="f28" bitsize="64" type="ieee_double" regnum="66"/>
    <reg name="f29" bitsize="64" type="ieee_double" regnum="67"/>
    <reg name="f30" bitsize="64" type="ieee_double" regnum="68"/>
    <reg name="f31" bitsize="64" type="ieee_double" regnum="69"/>
    <reg name="fcsr" bitsize="64" group="float" regnum="70"/>
    <reg name="fir" bitsize="64" group="float" regnum="71"/>
  </feature>
</target>"#;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum WatchKind {
    Write,  // Z2
    Read,   // Z3
    Access, // Z4
}

#[derive(Clone, Debug)]
pub struct Watchpoint {
    pub vaddr: u64,
    pub phys_start: u64,
    pub phys_end: u64,
    pub len: u64,
    pub kind: WatchKind,
}

#[derive(Default)]
pub struct DebugState {
    pub enabled: bool,
    pub listen_addr: String,
    pub listener: Option<TcpListener>,
    pub client: Option<TcpStream>,
    pub rx_buf: Vec<u8>,
    pub no_ack_mode: bool,
    pub halted: bool,
    pub wait_for_attach: bool,
    pub single_step: bool,
    pub skip_bp_once: Option<u64>,
    pub breakpoints: FxHashSet<u64>,
    pub temp_breakpoints: FxHashSet<u64>,
    pub watchpoints: Vec<Watchpoint>,
    pub has_watchpoints: bool,
    pub watchpoint_hit: Option<(WatchKind, u64)>,
    pub pending_stop_reply: Option<String>,
    pub trap_guest_break: bool,
    pub guest_break_hit: bool,
    pub trap_check_needed: bool,
    pub poll_counter: u32,
}

impl DebugState {
    pub fn update_trap_flag(&mut self) {
        self.has_watchpoints = !self.watchpoints.is_empty();
        self.trap_check_needed = self.halted
            || self.wait_for_attach
            || self.single_step
            || self.skip_bp_once.is_some()
            || !self.breakpoints.is_empty()
            || !self.temp_breakpoints.is_empty()
            || self.watchpoint_hit.is_some()
            || self.guest_break_hit;
    }

    pub fn is_attached(&self) -> bool {
        self.client.is_some()
    }
}

/// Canonicalizes 32-bit or 64-bit MIPS virtual addresses to 64-bit sign-extended form.
/// E.g., `0x80212be0` and `0xffffffff80212be0` both become `0xffffffff80212be0`.
#[inline(always)]
pub fn canonical_vaddr(addr: u64) -> u64 {
    if (addr >> 32) == 0 && (addr & 0x8000_0000) != 0 {
        (addr as u32 as i32 as i64) as u64
    } else {
        addr
    }
}

pub fn init_server(device: &mut device::Device, addr: &str, wait: bool) -> std::io::Result<()> {
    let bind_addr = if addr.contains(':') {
        addr.to_string()
    } else {
        format!("127.0.0.1:{addr}")
    };
    let listener = TcpListener::bind(&bind_addr)?;
    listener.set_nonblocking(true)?;
    let local = listener.local_addr()?;
    eprintln!("[gopher64-gdb] Listening for GDB on {local} (wait={wait})");

    device.debug.enabled = true;
    device.debug.listen_addr = local.to_string();
    device.debug.listener = Some(listener);
    device.debug.wait_for_attach = wait;
    device.debug.halted = wait;
    device.debug.trap_guest_break = true;
    device.debug.update_trap_flag();
    Ok(())
}

/// Side-effect-free virtual-to-physical translation for GDB and CLI inspection.
pub fn debug_translate_vaddr(
    device: &device::Device,
    vaddr: u64,
    allow_raw_phys: bool,
) -> Option<(u64, bool)> {
    let addr = canonical_vaddr(vaddr);
    // KSEG0 (0xFFFFFFFF_80000000..0xFFFFFFFF_9FFFFFFF) & KSEG1 (0xFFFFFFFF_A0000000..0xFFFFFFFF_BFFFFFFF)
    if (addr & 0xFFFF_FFFF_C000_0000) == 0xFFFF_FFFF_8000_0000 {
        let phys = addr & 0x1FFF_FFFF;
        let cached = (addr & 0x2000_0000) == 0;
        return Some((phys, cached));
    }
    // Homebrew 64-bit physical mirror
    if (addr & 0xFFFF_FFFF_0000_0000) == 0x9000_0000_0000_0000 {
        return Some((addr & 0x1FFF_FFFF, false));
    }
    // Read-only TLB scan
    let aligned = addr & !3;
    for entry in &device.cpu.cop0.tlb_entries {
        if entry.v_even != 0 && aligned >= entry.start_even && aligned <= entry.end_even {
            let offset = addr - entry.start_even;
            return Some((entry.phys_even + offset, entry.c_even != 2));
        }
        if entry.v_odd != 0 && aligned >= entry.start_odd && aligned <= entry.end_odd {
            let offset = addr - entry.start_odd;
            return Some((entry.phys_odd + offset, entry.c_odd != 2));
        }
    }
    if allow_raw_phys && vaddr < 0x2000_0000 {
        return Some((vaddr, false));
    }
    None
}

pub fn debug_read_byte(device: &device::Device, vaddr: u64, allow_raw_phys: bool) -> Option<u8> {
    let (phys, cached) = debug_translate_vaddr(device, vaddr, allow_raw_phys)?;
    let p = phys as usize;

    // RDRAM (0x0000_0000 .. rdram.size)
    if p < device.rdram.size as usize {
        if cached {
            let line_idx = device::cache::dcache_line(canonical_vaddr(vaddr));
            if device::cache::dcache_hit(device, line_idx, phys) {
                let word = device.memory.dcache[line_idx].words[(p >> 2) & 3];
                return Some(word.to_be_bytes()[p & 3]);
            }
        }
        return device.rdram.mem.get(p ^ device.byte_swap).copied();
    }

    // RSP DMEM/IMEM (0x0400_0000 .. 0x0400_1FFF)
    if (0x0400_0000..0x0404_0000).contains(&p) {
        return Some(device.rsp.mem[p & 0x1FFF]);
    }

    // RSP Regs
    if (0x0404_0000..0x0404_0020).contains(&p) {
        let reg = (p & 0x1F) >> 2;
        return device.rsp.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0408_0000..0x0408_0008).contains(&p) {
        let reg = (p & 0x7) >> 2;
        return device.rsp.regs2.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }

    // DPC / MI / VI / AI / PI / RI / SI registers
    if (0x0410_0000..0x0410_0020).contains(&p) {
        let reg = (p & 0x1F) >> 2;
        return device.rdp.regs_dpc.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0430_0000..0x0430_0010).contains(&p) {
        let reg = (p & 0xF) >> 2;
        return device.mi.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0440_0000..0x0440_0038).contains(&p) {
        let reg = (p & 0x3F) >> 2;
        return device.vi.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0450_0000..0x0450_0018).contains(&p) {
        let reg = (p & 0x1F) >> 2;
        return device.ai.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0460_0000..0x0460_0034).contains(&p) {
        let reg = (p & 0x3F) >> 2;
        return device.pi.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0470_0000..0x0470_0020).contains(&p) {
        let reg = (p & 0x1F) >> 2;
        return device.ri.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }
    if (0x0480_0000..0x0480_001C).contains(&p) {
        let reg = (p & 0x1F) >> 2;
        return device.si.regs.get(reg).map(|w| w.to_be_bytes()[p & 3]);
    }

    // ISViewer (0x13FF_0000 .. 0x13FF_FFFF)
    if (0x13FF_0000..=0x13FF_FFFF).contains(&p)
        && (device.agent.force_is_viewer || device.cart.rom.len() <= 0x03FF_0000)
    {
        return device.cart.is_viewer_buffer.get(p & 0xFFFF).copied();
    }

    // Cartridge ROM (0x1000_0000 .. 0x1FBF_FFFF)
    if (0x1000_0000..0x1FC0_0000).contains(&p) {
        let offset = p - 0x1000_0000;
        if let Some(&b) = device.ui.storage.saves.romsave.data.get(&(offset as u32)) {
            return Some(b);
        }
        return Some(*device.cart.rom.get(offset).unwrap_or(&0));
    }

    // PIF ROM & RAM (0x1FC0_0000 .. 0x1FC0_07FF)
    if (0x1FC0_0000..0x1FC0_0800).contains(&p) {
        let offset = p & 0x7FF;
        if offset < 0x7C0 {
            return device.pif.rom.get(offset).copied();
        } else {
            return device.pif.ram.get(offset - 0x7C0).copied();
        }
    }

    None
}

pub fn debug_read_bytes(
    device: &device::Device,
    vaddr: u64,
    len: usize,
    allow_raw_phys: bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let b = debug_read_byte(device, vaddr.wrapping_add(i as u64), allow_raw_phys)?;
        out.push(b);
    }
    Some(out)
}

pub fn debug_write_bytes(
    device: &mut device::Device,
    vaddr: u64,
    data: &[u8],
    allow_raw_phys: bool,
) -> bool {
    for (i, &byte) in data.iter().enumerate() {
        let cur_vaddr = vaddr.wrapping_add(i as u64);
        let Some((phys, _cached)) = debug_translate_vaddr(device, cur_vaddr, allow_raw_phys) else {
            return false;
        };
        let p = phys as usize;
        if p < device.rdram.size as usize {
            device.rdram.mem[p ^ device.byte_swap] = byte;

            // Keep DCache coherent if line is resident
            let canon_v = canonical_vaddr(cur_vaddr);
            let kseg0_v = canonical_vaddr(0x8000_0000 | phys);
            for cand_v in [canon_v, kseg0_v] {
                let dline = device::cache::dcache_line(cand_v);
                if device::cache::dcache_hit(device, dline, phys) {
                    let word_idx = (p >> 2) & 3;
                    let mut bytes = device.memory.dcache[dline].words[word_idx].to_be_bytes();
                    bytes[p & 3] = byte;
                    device.memory.dcache[dline].words[word_idx] = u32::from_be_bytes(bytes);
                }
                let iline = device::cache::icache_line(cand_v);
                if device::cache::icache_hit(device, iline, phys) {
                    let word_idx = (p >> 2) & 7;
                    let mut bytes = device.memory.icache[iline].words[word_idx].to_be_bytes();
                    bytes[p & 3] = byte;
                    let new_word = u32::from_be_bytes(bytes);
                    device.memory.icache[iline].words[word_idx] = new_word;
                    device.memory.icache[iline].instruction[word_idx] =
                        device::cpu::decode_opcode(device, new_word);
                }
            }
        } else if (0x0400_0000..0x0400_2000).contains(&p) {
            let rsp_off = p & 0x1FFF;
            device.rsp.mem[rsp_off] = byte;
            if rsp_off >= 0x1000 {
                let aligned = rsp_off & !3;
                let word =
                    u32::from_be_bytes(device.rsp.mem[aligned..aligned + 4].try_into().unwrap());
                device.rsp.cpu.instructions[(aligned & 0xFFF) / 4] =
                    device::rsp_cpu::decode_opcode(device, word);
            }
        } else if (0x1FC0_07C0..0x1FC0_0800).contains(&p) {
            device.pif.ram[(p & 0x7FF) - 0x7C0] = byte;
        } else {
            return false;
        }
    }
    true
}

pub fn check_watchpoint_phys(
    device: &mut device::Device,
    phys_addr: u64,
    len: u64,
    is_write: bool,
) {
    if !device.debug.has_watchpoints || len == 0 {
        return;
    }
    let access_end = phys_addr.saturating_add(len);
    for wp in &device.debug.watchpoints {
        let kind_matches = match wp.kind {
            WatchKind::Write => is_write,
            WatchKind::Read => !is_write,
            WatchKind::Access => true,
        };
        if kind_matches && phys_addr < wp.phys_end && access_end > wp.phys_start {
            device.debug.watchpoint_hit = Some((wp.kind, wp.vaddr));
            device.debug.trap_check_needed = true;
            return;
        }
    }
}

pub fn notify_guest_break(device: &mut device::Device) -> bool {
    if device.debug.enabled && device.debug.is_attached() && device.debug.trap_guest_break {
        device.debug.guest_break_hit = true;
        device.debug.halted = true;
        device.debug.pending_stop_reply = Some("T05swbreak:;".to_string());
        device.debug.update_trap_flag();
        return true;
    }
    false
}

fn read_reg(device: &device::Device, idx: usize) -> u64 {
    match idx {
        0 => 0,
        1..=31 => device.cpu.gpr[idx],
        32 => device.cpu.cop0.regs[device::cop0::COP0_STATUS_REG],
        33 => device.cpu.lo,
        34 => device.cpu.hi,
        35 => device.cpu.cop0.regs[device::cop0::COP0_BADVADDR_REG],
        36 => device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG],
        37 => canonical_vaddr(device.cpu.pc),
        38..=69 => device.cpu.cop1.fgr[idx - 38],
        70 => device.cpu.cop1.fcr31 as u64,
        71 => device.cpu.cop1.fcr0 as u64,
        _ => 0,
    }
}

fn write_reg(device: &mut device::Device, idx: usize, val: u64) {
    match idx {
        0 => {}
        1..=31 => device.cpu.gpr[idx] = val,
        32 => device.cpu.cop0.regs[device::cop0::COP0_STATUS_REG] = val,
        33 => device.cpu.lo = val,
        34 => device.cpu.hi = val,
        35 => device.cpu.cop0.regs[device::cop0::COP0_BADVADDR_REG] = val,
        36 => device.cpu.cop0.regs[device::cop0::COP0_CAUSE_REG] = val,
        37 => {
            device.cpu.pc = canonical_vaddr(val);
            device.cpu.branch_state.state = device::cpu::State::Step;
        }
        38..=69 => device.cpu.cop1.fgr[idx - 38] = val,
        70 => device.cpu.cop1.fcr31 = val as u32,
        71 => device.cpu.cop1.fcr0 = val as u32,
        _ => {}
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for chunk in bytes.as_chunks::<2>().0 {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn send_packet(device: &mut device::Device, payload: &[u8]) {
    let Some(stream) = device.debug.client.as_mut() else {
        return;
    };
    let checksum: u8 = payload.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.push(b'$');
    frame.extend_from_slice(payload);
    frame.push(b'#');
    frame.extend_from_slice(format!("{checksum:02x}").as_bytes());
    if stream.write_all(&frame).is_err() || stream.flush().is_err() {
        device.debug.client = None;
        device.debug.no_ack_mode = false;
    }
}

pub fn send_pending_stop_reply(device: &mut device::Device) {
    if let Some(reply) = device.debug.pending_stop_reply.take() {
        send_packet(device, reply.as_bytes());
    }
}

fn accept_client_if_any(device: &mut device::Device) {
    if device.debug.client.is_some() {
        return;
    }
    let Some(listener) = device.debug.listener.as_ref() else {
        return;
    };
    if let Ok((stream, peer)) = listener.accept() {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_nonblocking(true);
        eprintln!("[gopher64-gdb] Client connected from {peer}");
        device.debug.client = Some(stream);
        device.debug.rx_buf.clear();
        device.debug.no_ack_mode = false;
        device.debug.halted = true;
        device.debug.wait_for_attach = false;
        device.debug.pending_stop_reply = None;
        device.debug.update_trap_flag();
    }
}

/// Polls the GDB TCP socket without blocking. Processes packets or async Ctrl-C (0x03).
pub fn poll(device: &mut device::Device) {
    if !device.debug.enabled {
        return;
    }
    accept_client_if_any(device);
    let Some(stream) = device.debug.client.as_mut() else {
        return;
    };

    let mut tmp = [0u8; 4096];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => {
                eprintln!("[gopher64-gdb] Client disconnected");
                device.debug.client = None;
                device.debug.no_ack_mode = false;
                device.debug.single_step = false;
                if !device.debug.wait_for_attach {
                    device.debug.halted = false;
                }
                device.debug.update_trap_flag();
                return;
            }
            Ok(n) => {
                device.debug.rx_buf.extend_from_slice(&tmp[..n]);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => {
                device.debug.client = None;
                device.debug.no_ack_mode = false;
                if !device.debug.wait_for_attach {
                    device.debug.halted = false;
                }
                device.debug.update_trap_flag();
                return;
            }
        }
    }

    while !device.debug.rx_buf.is_empty() {
        let first = device.debug.rx_buf[0];
        if first == b'+' || first == b'-' {
            device.debug.rx_buf.remove(0);
            continue;
        }
        if first == 0x03 {
            // Async interrupt (Ctrl-C in GDB)
            device.debug.rx_buf.remove(0);
            if !device.debug.halted {
                device.debug.halted = true;
                device.debug.single_step = false;
                device.debug.update_trap_flag();
                send_packet(device, b"T02");
            }
            continue;
        }
        if first != b'$' {
            device.debug.rx_buf.remove(0);
            continue;
        }
        let Some(hash_pos) = device.debug.rx_buf.iter().position(|&b| b == b'#') else {
            break; // wait for complete packet
        };
        if device.debug.rx_buf.len() < hash_pos + 3 {
            break; // wait for 2-byte checksum
        }

        let packet_bytes = device.debug.rx_buf[1..hash_pos].to_vec();
        device.debug.rx_buf.drain(0..hash_pos + 3);

        if !device.debug.no_ack_mode
            && let Some(s) = device.debug.client.as_mut()
        {
            let _ = s.write_all(b"+");
        }

        handle_packet(device, &packet_bytes);
    }
}

fn unescape_binary(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'}' && i + 1 < raw.len() {
            out.push(raw[i + 1] ^ 0x20);
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

fn handle_packet(device: &mut device::Device, raw: &[u8]) {
    // Handle binary write `X addr,len:BIN` before UTF-8 conversion
    if raw.first() == Some(&b'X') {
        if let Some(colon) = raw.iter().position(|&b| b == b':')
            && let Ok(header) = std::str::from_utf8(&raw[1..colon])
            && let Some((addr_s, len_s)) = header.split_once(',')
            && let (Ok(addr), Ok(len)) = (
                u64::from_str_radix(addr_s, 16),
                usize::from_str_radix(len_s, 16),
            )
        {
            let data = unescape_binary(&raw[colon + 1..]);
            if data.len() == len && (len == 0 || debug_write_bytes(device, addr, &data, false)) {
                send_packet(device, b"OK");
            } else {
                send_packet(device, b"E14");
            }
        } else {
            send_packet(device, b"E22");
        }
        return;
    }

    let Ok(cmd) = std::str::from_utf8(raw) else {
        send_packet(device, b"");
        return;
    };

    if cmd.starts_with("qSupported") {
        send_packet(
            device,
            b"PacketSize=4096;QStartNoAckMode+;qXfer:features:read+;swbreak+;hwbreak+",
        );
    } else if cmd == "QStartNoAckMode" {
        device.debug.no_ack_mode = true;
        send_packet(device, b"OK");
    } else if let Some(rest) = cmd.strip_prefix("qXfer:features:read:target.xml:") {
        if let Some((off_s, len_s)) = rest.split_once(',')
            && let (Ok(off), Ok(len)) = (
                usize::from_str_radix(off_s, 16),
                usize::from_str_radix(len_s, 16),
            )
        {
            if off >= TARGET_XML.len() {
                send_packet(device, b"l");
            } else {
                let end = (off + len).min(TARGET_XML.len());
                let mut resp = Vec::with_capacity(1 + end - off);
                resp.push(if end >= TARGET_XML.len() { b'l' } else { b'm' });
                resp.extend_from_slice(&TARGET_XML[off..end]);
                send_packet(device, &resp);
            }
        } else {
            send_packet(device, b"E22");
        }
    } else if cmd == "?" {
        send_packet(device, b"T05");
    } else if cmd.starts_with("Hg") || cmd.starts_with("Hc") {
        send_packet(device, b"OK");
    } else if cmd == "qC" {
        send_packet(device, b"QC1");
    } else if cmd == "qfThreadInfo" {
        send_packet(device, b"m1");
    } else if cmd == "qsThreadInfo" {
        send_packet(device, b"l");
    } else if cmd == "qAttached" {
        send_packet(device, b"1");
    } else if cmd == "qOffsets" {
        send_packet(device, b"");
    } else if cmd == "qSymbol::" {
        send_packet(device, b"OK");
    } else if cmd == "vMustReplyEmpty" {
        send_packet(device, b"");
    } else if cmd == "vCont?" {
        send_packet(device, b"vCont;c;C;s;S");
    } else if let Some(action) = cmd.strip_prefix("vCont;") {
        let primary = action.split(';').next().unwrap_or("");
        let op = primary.split(':').next().unwrap_or("");
        if op == "s" || op == "S" {
            resume_step(device);
        } else if op == "c" || op == "C" {
            resume_continue(device);
        } else {
            send_packet(device, b"");
        }
    } else if cmd == "g" {
        let mut hex = String::with_capacity(72 * 16);
        for i in 0..72 {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{:016x}", read_reg(device, i));
        }
        send_packet(device, hex.as_bytes());
    } else if let Some(hex) = cmd.strip_prefix('G') {
        if let Some(bytes) = decode_hex(hex) {
            for (i, chunk) in bytes.as_chunks::<8>().0.iter().enumerate().take(72) {
                write_reg(device, i, u64::from_be_bytes(*chunk));
            }
            send_packet(device, b"OK");
        } else {
            send_packet(device, b"E22");
        }
    } else if let Some(reg_s) = cmd.strip_prefix('p') {
        if let Ok(idx) = usize::from_str_radix(reg_s, 16) {
            let reply = format!("{:016x}", read_reg(device, idx));
            send_packet(device, reply.as_bytes());
        } else {
            send_packet(device, b"E22");
        }
    } else if let Some(rest) = cmd.strip_prefix('P') {
        if let Some((reg_s, val_s)) = rest.split_once('=')
            && let (Ok(idx), Ok(val)) = (
                usize::from_str_radix(reg_s, 16),
                u64::from_str_radix(val_s, 16),
            )
        {
            write_reg(device, idx, val);
            send_packet(device, b"OK");
        } else {
            send_packet(device, b"E22");
        }
    } else if let Some(rest) = cmd.strip_prefix('m') {
        if let Some((addr_s, len_s)) = rest.split_once(',')
            && let (Ok(addr), Ok(len)) = (
                u64::from_str_radix(addr_s, 16),
                usize::from_str_radix(len_s, 16),
            )
        {
            if let Some(bytes) = debug_read_bytes(device, addr, len, false) {
                let hex = encode_hex(&bytes);
                send_packet(device, hex.as_bytes());
            } else {
                send_packet(device, b"E14");
            }
        } else {
            send_packet(device, b"E22");
        }
    } else if let Some(rest) = cmd.strip_prefix('M') {
        if let Some((hdr, hex)) = rest.split_once(':')
            && let Some((addr_s, len_s)) = hdr.split_once(',')
            && let (Ok(addr), Ok(len), Some(bytes)) = (
                u64::from_str_radix(addr_s, 16),
                usize::from_str_radix(len_s, 16),
                decode_hex(hex),
            )
        {
            if bytes.len() == len && (len == 0 || debug_write_bytes(device, addr, &bytes, false)) {
                send_packet(device, b"OK");
            } else {
                send_packet(device, b"E14");
            }
        } else {
            send_packet(device, b"E22");
        }
    } else if let Some(addr_s) = cmd.strip_prefix('c') {
        if !addr_s.is_empty()
            && let Ok(addr) = u64::from_str_radix(addr_s, 16)
        {
            write_reg(device, 37, addr);
        }
        resume_continue(device);
    } else if let Some(addr_s) = cmd.strip_prefix('s') {
        if !addr_s.is_empty()
            && let Ok(addr) = u64::from_str_radix(addr_s, 16)
        {
            write_reg(device, 37, addr);
        }
        resume_step(device);
    } else if let Some(rest) = cmd.strip_prefix('Z') {
        handle_breakpoint_cmd(device, rest, true);
    } else if let Some(rest) = cmd.strip_prefix('z') {
        handle_breakpoint_cmd(device, rest, false);
    } else if let Some(hex_cmd) = cmd.strip_prefix("qRcmd,") {
        if let Some(cmd_bytes) = decode_hex(hex_cmd)
            && let Ok(mon_cmd) = std::str::from_utf8(&cmd_bytes)
        {
            let output = crate::agent::handle_gdb_monitor(device, mon_cmd.trim());
            let hex_out = encode_hex(output.as_bytes());
            send_packet(device, hex_out.as_bytes());
        } else {
            send_packet(device, b"E22");
        }
    } else if cmd == "D" || cmd.starts_with("D;") {
        send_packet(device, b"OK");
        device.debug.client = None;
        device.debug.no_ack_mode = false;
        device.debug.halted = false;
        device.debug.single_step = false;
        device.debug.update_trap_flag();
    } else if cmd == "k" || cmd.starts_with("vKill") {
        if cmd.starts_with("vKill") {
            send_packet(device, b"OK");
        }
        device.debug.client = None;
        device.debug.halted = false;
        device.agent.paused = false;
        device.cpu.running = false;
        device.debug.update_trap_flag();
        device.agent.update_trap_flag();
    } else {
        send_packet(device, b"");
    }
}

fn resume_continue(device: &mut device::Device) {
    let cur_pc = canonical_vaddr(device.cpu.pc);
    if device.debug.breakpoints.contains(&cur_pc) || device.debug.temp_breakpoints.contains(&cur_pc)
    {
        device.debug.skip_bp_once = Some(cur_pc);
    }
    device.debug.temp_breakpoints.remove(&cur_pc);
    device.debug.single_step = false;
    device.debug.halted = false;
    device.debug.watchpoint_hit = None;
    device.debug.guest_break_hit = false;
    device.agent.paused = false;
    device.debug.update_trap_flag();
    device.agent.update_trap_flag();
}

fn resume_step(device: &mut device::Device) {
    let cur_pc = canonical_vaddr(device.cpu.pc);
    if device.debug.breakpoints.contains(&cur_pc) || device.debug.temp_breakpoints.contains(&cur_pc)
    {
        device.debug.skip_bp_once = Some(cur_pc);
    }
    device.debug.temp_breakpoints.remove(&cur_pc);
    device.debug.single_step = true;
    device.debug.halted = false;
    device.debug.watchpoint_hit = None;
    device.debug.guest_break_hit = false;
    device.agent.paused = false;
    device.debug.update_trap_flag();
    device.agent.update_trap_flag();
}

fn handle_breakpoint_cmd(device: &mut device::Device, rest: &str, insert: bool) {
    let parts: Vec<&str> = rest.split(',').collect();
    if parts.len() < 2 {
        send_packet(device, b"E22");
        return;
    }
    let bp_type = parts[0];
    let Ok(raw_addr) = u64::from_str_radix(parts[1], 16) else {
        send_packet(device, b"E22");
        return;
    };
    let len = parts
        .get(2)
        .and_then(|s| s.split(';').next())
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .unwrap_or(4)
        .max(1);

    let vaddr = canonical_vaddr(raw_addr);
    match bp_type {
        "0" | "1" => {
            if insert {
                device.debug.breakpoints.insert(vaddr);
            } else {
                device.debug.breakpoints.remove(&vaddr);
            }
            device.debug.update_trap_flag();
            send_packet(device, b"OK");
        }
        "2" | "3" | "4" => {
            let kind = match bp_type {
                "2" => WatchKind::Write,
                "3" => WatchKind::Read,
                _ => WatchKind::Access,
            };
            let phys_start = debug_translate_vaddr(device, vaddr, true)
                .map(|(p, _)| p)
                .unwrap_or(vaddr & 0x1FFF_FFFF);
            let phys_end = phys_start.saturating_add(len);
            if insert {
                if !device
                    .debug
                    .watchpoints
                    .iter()
                    .any(|w| w.vaddr == vaddr && w.len == len && w.kind == kind)
                {
                    device.debug.watchpoints.push(Watchpoint {
                        vaddr,
                        phys_start,
                        phys_end,
                        len,
                        kind,
                    });
                }
            } else {
                device
                    .debug
                    .watchpoints
                    .retain(|w| !(w.vaddr == vaddr && w.len == len && w.kind == kind));
            }
            device.debug.update_trap_flag();
            send_packet(device, b"OK");
        }
        _ => send_packet(device, b""),
    }
}
