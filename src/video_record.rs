use serde::Serialize;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;

const AUDIO_OUT_RATE: u32 = 48_000;
const MAX_AUDIO_FIFO_SAMPLES: usize = (AUDIO_OUT_RATE as usize) / 2; // 0.5s max queue

#[derive(Clone, Debug, Serialize)]
pub struct RecordingSummary {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames_recorded: u64,
    pub source_vi_frames: u64,
    pub duration_secs: f64,
    pub has_audio: bool,
    pub bytes: u64,
}

pub struct VideoRecorder {
    pub output_path: PathBuf,
    temp_video_path: PathBuf,
    temp_audio_path: Option<PathBuf>,
    audio_writer: Option<BufWriter<File>>,
    audio_samples_written: u64,
    audio_has_nonsilent: bool,
    audio_fifo: VecDeque<(i16, i16)>,
    audio_sample_accum: f64,
    last_audio_sample: (i16, i16),
    ffmpeg_bin: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    pub width: u32,
    pub height: u32,
    pub source_fps: u32,
    pub target_fps: u32,
    fps_accum: u32,
    pub record_audio: bool,
    pub frames_recorded: u64,
    pub source_vi_frames: u64,
    pub max_frames: Option<u64>,
    pub pause_on_finish: bool,
    pub completion_tx: Option<Sender<crate::agent::ControlResponse>>,
    scaled_buf: Vec<u8>,
}

fn find_ffmpeg() -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("GOPHER64_FFMPEG")
        && Path::new(&custom).exists()
    {
        return Ok(PathBuf::from(custom));
    }
    let candidates = [
        "ffmpeg",
        "ffmpeg.exe",
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
    ];
    for c in candidates {
        if let Ok(status) = Command::new(c)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            && status.success()
        {
            return Ok(PathBuf::from(c));
        }
    }
    Err("ffmpeg not found (install via `brew install ffmpeg` or set GOPHER64_FFMPEG)".to_string())
}

pub fn parse_dimensions(spec: &str) -> Result<(u32, u32), String> {
    let Some((w_s, h_s)) = spec.trim().split_once(['x', 'X']) else {
        return Err(format!(
            "invalid resolution '{spec}' (expected WxH, e.g. 640x480)"
        ));
    };
    let w = w_s
        .parse::<u32>()
        .map_err(|e| format!("invalid width '{w_s}': {e}"))?;
    let h = h_s
        .parse::<u32>()
        .map_err(|e| format!("invalid height '{h_s}': {e}"))?;
    if !(64..=3840).contains(&w) || !(64..=2160).contains(&h) {
        return Err(format!(
            "resolution {w}x{h} out of range (64x64..3840x2160)"
        ));
    }
    // Ensure even dimensions for yuv420p compatibility
    Ok((w & !1, h & !1))
}

impl VideoRecorder {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        output_path: PathBuf,
        width: u32,
        height: u32,
        source_fps: u32,
        target_fps: Option<u32>,
        record_audio: bool,
        max_frames: Option<u64>,
        pause_on_finish: bool,
        completion_tx: Option<Sender<crate::agent::ControlResponse>>,
    ) -> Result<Self, String> {
        let ffmpeg_bin = find_ffmpeg()?;
        let width = (width.max(64)) & !1;
        let height = (height.max(64)) & !1;
        let source_fps = source_fps.max(1);
        let fps = target_fps.unwrap_or(source_fps).clamp(1, source_fps);

        if let Some(parent) = output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }

        let ext = output_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp4")
            .to_ascii_lowercase();

        let is_gif = ext == "gif";
        let is_webm = ext == "webm";
        let use_audio = record_audio && !is_gif;

        let stem = output_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("recording");
        let parent_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let pid = std::process::id();

        let temp_video_path = parent_dir.join(format!(".{stem}.{pid}.video_tmp.{ext}"));
        let (temp_audio_path, audio_writer) = if use_audio {
            let pcm_path = parent_dir.join(format!(".{stem}.{pid}.audio_tmp.pcm"));
            let file = File::create(&pcm_path)
                .map_err(|e| format!("failed to create temp audio {}: {e}", pcm_path.display()))?;
            (Some(pcm_path), Some(BufWriter::new(file)))
        } else {
            (None, None)
        };

        let size_arg = format!("{width}x{height}");
        let fps_arg = fps.to_string();

        let mut cmd = Command::new(&ffmpeg_bin);
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size_arg,
            "-r",
            &fps_arg,
            "-i",
            "pipe:0",
        ]);

        if is_gif {
            cmd.args([
                "-vf",
                "split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer",
            ]);
        } else if is_webm {
            cmd.args([
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "6",
                "-b:v",
                "2M",
                "-pix_fmt",
                "yuv420p",
            ]);
        } else {
            cmd.args([
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ]);
        }
        cmd.arg(&temp_video_path);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn ffmpeg: {e}"))?;
        let stdin = child.stdin.take();

        eprintln!(
            "[gopher64-video] Recording started -> {} ({width}x{height} @ {fps}fps, audio={use_audio})",
            output_path.display()
        );

        Ok(Self {
            output_path,
            temp_video_path,
            temp_audio_path,
            audio_writer,
            audio_samples_written: 0,
            audio_has_nonsilent: false,
            audio_fifo: VecDeque::with_capacity(8192),
            audio_sample_accum: 0.0,
            last_audio_sample: (0, 0),
            ffmpeg_bin,
            child,
            stdin,
            width,
            height,
            source_fps,
            target_fps: fps,
            fps_accum: source_fps, // emit first frame immediately
            record_audio: use_audio,
            frames_recorded: 0,
            source_vi_frames: 0,
            max_frames,
            pause_on_finish,
            completion_tx,
            scaled_buf: vec![0u8; (width as usize) * (height as usize) * 4],
        })
    }

    /// Push raw N64 AI DMA stereo samples (at `in_freq` Hz) and resample to 48 kHz.
    pub fn push_n64_audio(&mut self, rdram: &[u8], dram_addr: usize, length: usize, in_freq: u64) {
        if !self.record_audio || length < 4 || in_freq == 0 {
            return;
        }
        let stereo_frames = length / 4;
        if stereo_frames == 0 {
            return;
        }

        let read_sample = |idx: usize| -> (i16, i16) {
            let base = dram_addr + idx * 4;
            let r_lo = *rdram.get(base).unwrap_or(&0) as i16;
            let r_hi = (*rdram.get(base + 1).unwrap_or(&0) as i16) << 8;
            let l_lo = *rdram.get(base + 2).unwrap_or(&0) as i16;
            let l_hi = (*rdram.get(base + 3).unwrap_or(&0) as i16) << 8;
            (l_lo | l_hi, r_lo | r_hi)
        };

        let out_frames =
            ((stereo_frames as u64 * AUDIO_OUT_RATE as u64) / in_freq.max(1)).max(1) as usize;
        let step = stereo_frames as f64 / out_frames as f64;

        for out_i in 0..out_frames {
            let src_pos = out_i as f64 * step;
            let idx0 = (src_pos as usize).min(stereo_frames - 1);
            let idx1 = (idx0 + 1).min(stereo_frames - 1);
            let frac = src_pos - idx0 as f64;
            let (l0, r0) = read_sample(idx0);
            let (l1, r1) = read_sample(idx1);
            let l = (l0 as f64 + (l1 as f64 - l0 as f64) * frac).round() as i16;
            let r = (r0 as f64 + (r1 as f64 - r0 as f64) * frac).round() as i16;
            if l != 0 || r != 0 {
                self.audio_has_nonsilent = true;
            }
            if self.audio_fifo.len() >= MAX_AUDIO_FIFO_SAMPLES {
                self.audio_fifo.pop_front();
            }
            self.audio_fifo.push_back((l, r));
        }
    }

    fn flush_frame_audio(&mut self) {
        let Some(writer) = self.audio_writer.as_mut() else {
            return;
        };
        self.audio_sample_accum += AUDIO_OUT_RATE as f64 / self.source_fps as f64;
        let needed = self.audio_sample_accum as usize;
        self.audio_sample_accum -= needed as f64;

        for _ in 0..needed {
            let (l, r) = if let Some(sample) = self.audio_fifo.pop_front() {
                self.last_audio_sample = sample;
                sample
            } else {
                // Smoothly decay last sample toward 0 to avoid clicks during silent gaps
                let l = ((self.last_audio_sample.0 as i32 * 248) >> 8) as i16;
                let r = ((self.last_audio_sample.1 as i32 * 248) >> 8) as i16;
                self.last_audio_sample = (l, r);
                (l, r)
            };
            let mut bytes = [0u8; 4];
            bytes[0..2].copy_from_slice(&l.to_le_bytes());
            bytes[2..4].copy_from_slice(&r.to_le_bytes());
            let _ = writer.write_all(&bytes);
            self.audio_samples_written += 1;
        }
    }

    /// Captures one VI frame (and frame-locked audio). Returns `true` if `max_frames` was reached.
    pub fn on_vi_frame(&mut self, rgba: Option<(&[u8], u32, u32)>) -> Result<bool, String> {
        self.source_vi_frames += 1;
        self.flush_frame_audio();

        self.fps_accum += self.target_fps;
        if self.fps_accum < self.source_fps {
            return Ok(self
                .max_frames
                .is_some_and(|max| self.source_vi_frames >= max));
        }
        self.fps_accum -= self.source_fps;

        scale_rgba_to_canvas(
            rgba,
            &mut self.scaled_buf,
            self.width as usize,
            self.height as usize,
        );

        if let Some(stdin) = self.stdin.as_mut() {
            stdin
                .write_all(&self.scaled_buf)
                .map_err(|e| format!("failed writing video frame to ffmpeg: {e}"))?;
            self.frames_recorded += 1;
        }

        Ok(self
            .max_frames
            .is_some_and(|max| self.source_vi_frames >= max))
    }

    pub fn finish(mut self) -> Result<RecordingSummary, String> {
        // Close video pipe and wait for ffmpeg video encode
        drop(self.stdin.take());
        if let Some(mut writer) = self.audio_writer.take() {
            let _ = writer.flush();
        }

        let output = self
            .child
            .wait_with_output()
            .map_err(|e| format!("failed waiting on ffmpeg: {e}"))?;
        if !output.status.success() {
            let _ = std::fs::remove_file(&self.temp_video_path);
            if let Some(ref pcm) = self.temp_audio_path {
                let _ = std::fs::remove_file(pcm);
            }
            let err_txt = String::from_utf8_lossy(&output.stderr);
            return Err(format!("ffmpeg video encode failed: {}", err_txt.trim()));
        }

        let ext = self
            .output_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp4")
            .to_ascii_lowercase();
        let is_webm = ext == "webm";

        let mut muxed_audio = false;
        if let Some(ref pcm_path) = self.temp_audio_path {
            if self.record_audio && self.audio_samples_written > 0 && self.frames_recorded > 0 {
                let stem = self
                    .output_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("recording");
                let parent_dir = self
                    .output_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let mux_tmp =
                    parent_dir.join(format!(".{stem}.{}.mux_tmp.{ext}", std::process::id()));

                let mut mux_cmd = Command::new(&self.ffmpeg_bin);
                mux_cmd.args(["-y", "-loglevel", "error", "-i"]);
                mux_cmd.arg(&self.temp_video_path);
                mux_cmd.args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i"]);
                mux_cmd.arg(pcm_path);
                mux_cmd.args(["-c:v", "copy"]);
                if is_webm {
                    mux_cmd.args(["-c:a", "libopus", "-b:a", "128k"]);
                } else {
                    mux_cmd.args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"]);
                }
                mux_cmd.arg("-shortest");
                mux_cmd.arg(&mux_tmp);

                if let Ok(mux_out) = mux_cmd.output()
                    && mux_out.status.success()
                {
                    let _ = std::fs::remove_file(&self.temp_video_path);
                    std::fs::rename(&mux_tmp, &self.output_path).map_err(|e| {
                        format!(
                            "failed moving final video {}: {e}",
                            self.output_path.display()
                        )
                    })?;
                    muxed_audio = true;
                } else {
                    let _ = std::fs::remove_file(&mux_tmp);
                }
            }
            let _ = std::fs::remove_file(pcm_path);
        }

        if !muxed_audio {
            std::fs::rename(&self.temp_video_path, &self.output_path).map_err(|e| {
                format!(
                    "failed moving encoded video to {}: {e}",
                    self.output_path.display()
                )
            })?;
        }

        let bytes = std::fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let duration_secs = if self.target_fps > 0 {
            self.frames_recorded as f64 / self.target_fps as f64
        } else {
            0.0
        };

        eprintln!(
            "[gopher64-video] Saved {} ({} frames, {:.2}s, {} bytes, audio={})",
            self.output_path.display(),
            self.frames_recorded,
            duration_secs,
            bytes,
            muxed_audio && self.audio_has_nonsilent
        );

        Ok(RecordingSummary {
            path: self.output_path.display().to_string(),
            width: self.width,
            height: self.height,
            fps: self.target_fps,
            frames_recorded: self.frames_recorded,
            source_vi_frames: self.source_vi_frames,
            duration_secs,
            has_audio: muxed_audio,
            bytes,
        })
    }
}

/// Scales an arbitrary VI scanout frame (e.g. 320x240, 640x240, 640x480) onto the fixed
/// `dst_w x dst_h` RGBA canvas using crisp nearest-neighbor scaling (or black if VI is off).
fn scale_rgba_to_canvas(
    src: Option<(&[u8], u32, u32)>,
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
) {
    let Some((src_bytes, sw, sh)) = src else {
        for px in dst.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        return;
    };
    let sw = sw as usize;
    let sh = sh as usize;
    if sw == 0 || sh == 0 || src_bytes.len() < sw * sh * 4 {
        for px in dst.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        return;
    }

    if sw == dst_w && sh == dst_h {
        dst.copy_from_slice(&src_bytes[..dst_w * dst_h * 4]);
        return;
    }

    for dy in 0..dst_h {
        let sy = (dy * sh) / dst_h;
        let src_row = &src_bytes[sy * sw * 4..(sy + 1) * sw * 4];
        let dst_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for dx in 0..dst_w {
            let sx = (dx * sw) / dst_w;
            let s_off = sx * 4;
            let d_off = dx * 4;
            dst_row[d_off..d_off + 4].copy_from_slice(&src_row[s_off..s_off + 4]);
        }
    }
}
