//! 音频时长解析：直接读取容器 / 帧头计算时长，不依赖客户端上报或外部工具。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// 在阻塞线程中解析音频文件时长（秒）。
pub async fn probe_audio_duration(path: &Path) -> Result<f64, String> {
    let path: PathBuf = path.to_path_buf();
    tokio::task::spawn_blocking(move || probe_duration_sync(&path))
        .await
        .map_err(|err| format!("解析任务失败：{err}"))?
}

fn io_error(action: &str, err: std::io::Error) -> String {
    format!("{action}：{err}")
}

fn probe_duration_sync(path: &Path) -> Result<f64, String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut file = File::open(path).map_err(|err| io_error("无法打开音频文件", err))?;
    let seconds = match ext.as_str() {
        "wav" => wav_duration(&mut file)?,
        "flac" => flac_duration(&mut file)?,
        "ogg" | "opus" => ogg_duration(&mut file)?,
        "mp3" => mp3_duration(&mut file)?,
        "m4a" => mp4_duration(&mut file)?,
        "aac" => aac_duration(&mut file)?,
        _ => return Err("不支持的音频格式".to_string()),
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err("无法得到有效的音频时长".to_string());
    }
    let rounded = (seconds * 1000.0).round() / 1000.0;
    if rounded <= 0.0 {
        return Err("无法得到有效的音频时长".to_string());
    }
    Ok(rounded)
}

fn read_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| io_error("定位音频文件失败", err))?;
    file.read_exact(buf)
        .map_err(|err| io_error("读取音频文件失败", err))
}

/// 读取文件开头 10 字节；不足 10 字节时返回 None。
fn read_head(file: &mut File, len: u64) -> Result<Option<[u8; 10]>, String> {
    if len < 10 {
        return Ok(None);
    }
    let mut head = [0u8; 10];
    read_at(file, 0, &mut head)?;
    Ok(Some(head))
}

/// 跳过文件开头的 ID3v2 标签，返回音频数据起始偏移。
fn id3v2_end(file: &mut File) -> Result<u64, String> {
    let len = file
        .metadata()
        .map_err(|err| io_error("读取音频文件信息失败", err))?
        .len();
    let Some(head) = read_head(file, len)? else {
        return Ok(0);
    };
    if &head[0..3] != b"ID3".as_slice() {
        return Ok(0);
    }
    if head[3] == 0xFF || head[4] == 0xFF {
        return Err("ID3v2 版本无效".to_string());
    }
    let size_bytes = &head[6..10];
    if size_bytes.iter().any(|byte| byte & 0x80 != 0) {
        return Err("ID3v2 标签长度无效".to_string());
    }
    let size = ((size_bytes[0] as u64 & 0x7f) << 21)
        | ((size_bytes[1] as u64 & 0x7f) << 14)
        | ((size_bytes[2] as u64 & 0x7f) << 7)
        | (size_bytes[3] as u64 & 0x7f);
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    Ok((10 + size + footer).min(len))
}

// ------------------------------- WAV -------------------------------

fn wav_duration(file: &mut File) -> Result<f64, String> {
    let len = file
        .metadata()
        .map_err(|err| io_error("读取 WAV 文件信息失败", err))?
        .len();
    let mut head = [0u8; 12];
    read_at(file, 0, &mut head)?;
    if &head[0..4] != b"RIFF".as_slice() || &head[8..12] != b"WAVE".as_slice() {
        return Err("WAV 文件头无效".to_string());
    }
    let mut pos = 12u64;
    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u64> = None;
    while pos.saturating_add(8) <= len {
        let mut chunk = [0u8; 8];
        read_at(file, pos, &mut chunk)?;
        let id = &chunk[0..4];
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        let body = pos + 8;
        if id == b"fmt ".as_slice() {
            if size < 16 || body.saturating_add(16) > len {
                return Err("WAV fmt 块无效".to_string());
            }
            let mut fmt = [0u8; 16];
            read_at(file, body, &mut fmt)?;
            byte_rate = Some(u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]));
        } else if id == b"data".as_slice() {
            let available = len.saturating_sub(body);
            data_size = Some(size.min(available));
        }
        if byte_rate.is_some() && data_size.is_some() {
            break;
        }
        let advance = 8u64
            .saturating_add(size)
            .saturating_add(size & 1);
        if advance <= 8 || pos.saturating_add(advance) <= pos {
            break;
        }
        pos = pos.saturating_add(advance);
    }
    let byte_rate = byte_rate.ok_or_else(|| "WAV 缺少 fmt 块".to_string())?;
    let data_size = data_size.ok_or_else(|| "WAV 缺少 data 块".to_string())?;
    if byte_rate == 0 || data_size == 0 {
        return Err("WAV 音频数据为空".to_string());
    }
    Ok(data_size as f64 / byte_rate as f64)
}

// ------------------------------- FLAC -------------------------------

fn flac_streaminfo_duration(info: &[u8]) -> Result<f64, String> {
    if info.len() < 18 {
        return Err("FLAC STREAMINFO 不完整".to_string());
    }
    let bits = u64::from_be_bytes(info[10..18].try_into().unwrap());
    let sample_rate = (bits >> 44) & 0xFFFFF;
    let total_samples = bits & 0x0F_FFFF_FFFF;
    if sample_rate == 0 || total_samples == 0 {
        return Err("FLAC 缺少采样率或总采样数".to_string());
    }
    Ok(total_samples as f64 / sample_rate as f64)
}

fn flac_duration(file: &mut File) -> Result<f64, String> {
    let mut offset = id3v2_end(file)?;
    let mut sig = [0u8; 4];
    read_at(file, offset, &mut sig)?;
    if &sig != b"fLaC" {
        return Err("FLAC 文件头无效".to_string());
    }
    offset += 4;
    let mut header = [0u8; 4];
    read_at(file, offset, &mut header)?;
    let block_type = header[0] & 0x7f;
    let block_len = ((header[1] as usize) << 16)
        | ((header[2] as usize) << 8)
        | header[3] as usize;
    if block_type != 0 {
        return Err("FLAC 缺少 STREAMINFO".to_string());
    }
    if block_len < 34 {
        return Err("FLAC STREAMINFO 不完整".to_string());
    }
    let mut info = [0u8; 18];
    read_at(file, offset + 4, &mut info)?;
    flac_streaminfo_duration(&info)
}

// ------------------------------- OGG -------------------------------

#[cfg(test)]
fn ogg_page_header(granule: u64, serial: u32, seq: u32, payload_len: &[u8]) -> Vec<u8> {
    let mut page = Vec::with_capacity(27 + 1 + 1 + payload_len.len());
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(0);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&0u32.to_le_bytes());
    page.push(1);
    page.push(payload_len.len() as u8);
    page.extend_from_slice(payload_len);
    page
}

fn ogg_duration(file: &mut File) -> Result<f64, String> {
    let len = file
        .metadata()
        .map_err(|err| io_error("读取 OGG 文件信息失败", err))?
        .len();
    let mut pos = 0u64;
    let mut first_payload: Option<Vec<u8>> = None;
    let mut serial: Option<u32> = None;
    let mut max_granule: Option<u64> = None;
    let mut header = [0u8; 27];
    while pos.saturating_add(27) <= len {
        read_at(file, pos, &mut header)?;
        if &header[0..4] != b"OggS".as_slice() {
            return Err("OGG 页头无效".to_string());
        }
        let granule = u64::from_le_bytes(header[6..14].try_into().unwrap());
        let page_serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
        let segments = header[26] as usize;
        let table_start = pos + 27;
        if table_start.saturating_add(segments as u64) > len {
            return Err("OGG 段表不完整".to_string());
        }
        let mut seg_table = vec![0u8; segments];
        read_at(file, table_start, &mut seg_table)?;
        let payload_len: usize = seg_table.iter().map(|value| *value as usize).sum();
        let payload_start = table_start + segments as u64;
        if payload_start.saturating_add(payload_len as u64) > len {
            return Err("OGG 数据页不完整".to_string());
        }
        if first_payload.is_none() && payload_len > 0 {
            let take = payload_len.min(4096);
            let mut payload = vec![0u8; take];
            read_at(file, payload_start, &mut payload)?;
            serial = Some(page_serial);
            first_payload = Some(payload);
        }
        if Some(page_serial) == serial && granule != u64::MAX {
            max_granule = Some(match max_granule {
                Some(current) => current.max(granule),
                None => granule,
            });
        }
        let next = payload_start + payload_len as u64;
        if next <= pos {
            break;
        }
        pos = next;
    }
    let payload = first_payload.ok_or_else(|| "OGG 缺少数据页".to_string())?;
    let granule = max_granule.ok_or_else(|| "OGG 缺少有效 granule".to_string())?;

    if payload.starts_with(b"OpusHead") {
        if payload.len() < 12 {
            return Err("Opus 标识头不完整".to_string());
        }
        let pre_skip = u16::from_le_bytes([payload[10], payload[11]]) as u64;
        if granule <= pre_skip {
            return Err("Opus 音频时长为零".to_string());
        }
        return Ok((granule - pre_skip) as f64 / 48000.0);
    }
    if payload.len() >= 16 && payload[0] == 1 && &payload[1..7] == b"vorbis".as_slice() {
        let sample_rate = u32::from_le_bytes(payload[12..16].try_into().unwrap());
        if sample_rate == 0 {
            return Err("Vorbis 采样率无效".to_string());
        }
        return Ok(granule as f64 / sample_rate as f64);
    }
    if payload.starts_with(b"\x7fFLAC") {
        if let Some(idx) = payload.windows(4).position(|window| window == b"fLaC".as_slice()) {
            let info_start = idx + 8;
            if payload.len() >= info_start + 18 {
                return flac_streaminfo_duration(&payload[info_start..info_start + 18]);
            }
        }
        return Err("Ogg FLAC 缺少 STREAMINFO".to_string());
    }
    Err("不支持的 OGG 编码".to_string())
}

// ------------------------------- MP3 -------------------------------

struct ChunkReader<'a> {
    file: &'a mut File,
    buf: Vec<u8>,
    start: usize,
    end: usize,
    eof: bool,
}

impl<'a> ChunkReader<'a> {
    fn new(file: &'a mut File) -> Self {
        Self {
            file,
            buf: vec![0u8; 64 * 1024],
            start: 0,
            end: 0,
            eof: false,
        }
    }

    fn available(&self) -> usize {
        self.end - self.start
    }

    /// 尽量保证缓冲区至少有 `need` 字节；返回是否满足。
    fn fill(&mut self, need: usize) -> Result<bool, String> {
        if self.available() >= need {
            return Ok(true);
        }
        if self.start > 0 {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        while self.end < need && !self.eof {
            let read = self
                .file
                .read(&mut self.buf[self.end..])
                .map_err(|err| io_error("读取音频数据失败", err))?;
            if read == 0 {
                self.eof = true;
            } else {
                self.end += read;
            }
        }
        Ok(self.end >= need)
    }

    fn peek(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    fn consume(&mut self, count: usize) {
        self.start += count.min(self.available());
    }

    fn skip(&mut self, mut count: usize) -> Result<(), String> {
        let available = self.available();
        if count <= available {
            self.start += count;
            return Ok(());
        }
        count -= available;
        self.start = 0;
        self.end = 0;
        if count > 0 {
            self.file
                .seek(SeekFrom::Current(count as i64))
                .map_err(|err| io_error("跳过音频数据失败", err))?;
        }
        Ok(())
    }
}

const MPEG1_L1: [u32; 15] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const MPEG1_L2: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const MPEG1_L3: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const MPEG2_L1: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const MPEG2_L23: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
const MPEG1_RATES: [u32; 3] = [44100, 48000, 32000];
const MPEG2_RATES: [u32; 3] = [22050, 24000, 16000];
const MPEG25_RATES: [u32; 3] = [11025, 12000, 8000];

#[derive(Debug, Clone, Copy)]
struct Mp3Header {
    sample_rate: u32,
    samples_per_frame: u32,
    frame_len: usize,
    channels: u8,
    mpeg1: bool,
    has_crc: bool,
}

impl Mp3Header {
    fn side_info_len(&self) -> usize {
        match (self.mpeg1, self.channels) {
            (true, 1) => 17,
            (true, _) => 32,
            (false, 1) => 9,
            (false, _) => 17,
        }
    }
}

fn parse_mp3_header(bytes: &[u8]) -> Option<Mp3Header> {
    if bytes.len() < 4 || bytes[0] != 0xFF || (bytes[1] & 0xE0) != 0xE0 {
        return None;
    }
    let version_bits = (bytes[1] >> 3) & 0x03;
    if version_bits == 1 {
        return None;
    }
    let layer_bits = (bytes[1] >> 1) & 0x03;
    let layer = match layer_bits {
        3 => 1,
        2 => 2,
        1 => 3,
        _ => return None,
    };
    let mpeg1 = version_bits == 3;
    let has_crc = (bytes[1] & 0x01) == 0;
    let bitrate_index = ((bytes[2] >> 4) & 0x0F) as usize;
    if bitrate_index == 0 || bitrate_index == 15 {
        return None;
    }
    let rate_index = ((bytes[2] >> 2) & 0x03) as usize;
    if rate_index == 3 {
        return None;
    }
    let padding = ((bytes[2] >> 1) & 0x01) as u32;
    let bitrate_kbps = match (mpeg1, layer) {
        (true, 1) => MPEG1_L1[bitrate_index],
        (true, 2) => MPEG1_L2[bitrate_index],
        (true, _) => MPEG1_L3[bitrate_index],
        (false, 1) => MPEG2_L1[bitrate_index],
        (false, _) => MPEG2_L23[bitrate_index],
    };
    if bitrate_kbps == 0 {
        return None;
    }
    let sample_rate = match version_bits {
        3 => MPEG1_RATES[rate_index],
        2 => MPEG2_RATES[rate_index],
        0 => MPEG25_RATES[rate_index],
        _ => return None,
    };
    let bitrate = bitrate_kbps * 1000;
    let samples_per_frame = match layer {
        1 => 384,
        2 => 1152,
        _ if mpeg1 => 1152,
        _ => 576,
    };
    let frame_len = match layer {
        1 => ((12 * bitrate / sample_rate + padding) * 4) as usize,
        2 => (144 * bitrate / sample_rate + padding) as usize,
        _ if mpeg1 => (144 * bitrate / sample_rate + padding) as usize,
        _ => (72 * bitrate / sample_rate + padding) as usize,
    };
    if !(4..=8192).contains(&frame_len) {
        return None;
    }
    let channel_mode = (bytes[3] >> 6) & 0x03;
    let channels = if channel_mode == 3 { 1 } else { 2 };
    Some(Mp3Header {
        sample_rate,
        samples_per_frame,
        frame_len,
        channels,
        mpeg1,
        has_crc,
    })
}

fn mp3_duration(file: &mut File) -> Result<f64, String> {
    let file_len = file
        .metadata()
        .map_err(|err| io_error("读取 MP3 文件信息失败", err))?
        .len();
    let start = id3v2_end(file)?;
    file.seek(SeekFrom::Start(start))
        .map_err(|err| io_error("定位 MP3 音频数据失败", err))?;
    let mut reader = ChunkReader::new(file);
    let mut position = start;
    let mut total_seconds = 0.0f64;
    let mut frames = 0u64;

    loop {
        if !reader.fill(4)? {
            break;
        }
        let header = match parse_mp3_header(&reader.peek()[..4]) {
            Some(header) => header,
            None => {
                reader.consume(1);
                position += 1;
                continue;
            }
        };

        if frames == 0 {
            let side_offset = 4 + if header.has_crc { 2 } else { 0 } + header.side_info_len();
            if reader.fill(side_offset + 16)? {
                let peek = reader.peek();
                if peek.len() >= side_offset + 16 {
                    let tag = &peek[side_offset..side_offset + 4];
                    if tag == b"Xing".as_slice() || tag == b"Info".as_slice() {
                        let flags = u32::from_be_bytes(
                            peek[side_offset + 4..side_offset + 8].try_into().unwrap(),
                        );
                        if flags & 1 != 0 {
                            let header_frames = u32::from_be_bytes(
                                peek[side_offset + 8..side_offset + 12].try_into().unwrap(),
                            );
                            if header_frames > 0 {
                                return Ok(header_frames as f64 * header.samples_per_frame as f64
                                    / header.sample_rate as f64);
                            }
                        }
                    }
                }
            }
        }

        let frame_len = header.frame_len;
        let next_valid = if reader.fill(frame_len + 4)? {
            parse_mp3_header(&reader.peek()[frame_len..frame_len + 4]).is_some()
        } else {
            file_len.saturating_sub(position.saturating_add(frame_len as u64)) < 256
        };
        if !next_valid {
            reader.consume(1);
            position += 1;
            continue;
        }
        total_seconds += header.samples_per_frame as f64 / header.sample_rate as f64;
        frames += 1;
        reader.skip(frame_len)?;
        position = position.saturating_add(frame_len as u64);
    }

    if frames == 0 {
        return Err("未找到有效的 MP3 音频帧".to_string());
    }
    Ok(total_seconds)
}

// ------------------------------- M4A / MP4 -------------------------------

struct Mp4State {
    mvhd: Option<(u32, u64)>,
    mdhd: Option<(u32, u64)>,
}

fn parse_mp4_time_header(file: &mut File, payload: u64, end: u64) -> Result<Option<(u32, u64)>, String> {
    if payload.saturating_add(4) > end {
        return Ok(None);
    }
    let mut buf = [0u8; 32];
    let avail = (end - payload).min(32) as usize;
    read_at(file, payload, &mut buf[..avail])?;
    let version = buf[0];
    let (timescale, duration) = if version == 1 {
        if avail < 32 {
            return Ok(None);
        }
        (
            u32::from_be_bytes(buf[20..24].try_into().unwrap()),
            u64::from_be_bytes(buf[24..32].try_into().unwrap()),
        )
    } else {
        if avail < 20 {
            return Ok(None);
        }
        let duration = u32::from_be_bytes(buf[16..20].try_into().unwrap()) as u64;
        if duration == u32::MAX as u64 {
            return Ok(None);
        }
        (
            u32::from_be_bytes(buf[12..16].try_into().unwrap()),
            duration,
        )
    };
    if timescale == 0 || duration == 0 || duration == u64::MAX {
        return Ok(None);
    }
    Ok(Some((timescale, duration)))
}

fn parse_mp4_children(
    file: &mut File,
    mut pos: u64,
    end: u64,
    depth: u8,
    state: &mut Mp4State,
) -> Result<(), String> {
    if depth > 6 {
        return Ok(());
    }
    let mut header = [0u8; 16];
    while pos.saturating_add(8) <= end {
        read_at(file, pos, &mut header[..8])?;
        let size32 = u32::from_be_bytes(header[0..4].try_into().unwrap());
        let kind = [header[4], header[5], header[6], header[7]];
        let (header_len, box_size) = if size32 == 1 {
            if pos.saturating_add(16) > end {
                break;
            }
            read_at(file, pos + 8, &mut header[8..16])?;
            (16u64, u64::from_be_bytes(header[8..16].try_into().unwrap()))
        } else if size32 == 0 {
            (8u64, end - pos)
        } else {
            (8u64, size32 as u64)
        };
        if box_size < header_len {
            return Err("MP4 box 长度无效".to_string());
        }
        let box_end = pos.saturating_add(box_size).min(end);
        let payload = pos + header_len;
        if kind == *b"moov" || kind == *b"trak" || kind == *b"mdia" {
            parse_mp4_children(file, payload, box_end, depth + 1, state)?;
        } else if kind == *b"mvhd" {
            if let Some(value) = parse_mp4_time_header(file, payload, box_end)? {
                state.mvhd = Some(value);
            }
        } else if kind == *b"mdhd" && state.mdhd.is_none() {
            if let Some(value) = parse_mp4_time_header(file, payload, box_end)? {
                state.mdhd = Some(value);
            }
        }
        let next = pos.saturating_add(box_size);
        if next <= pos || next > end {
            break;
        }
        pos = next;
    }
    Ok(())
}

fn mp4_duration(file: &mut File) -> Result<f64, String> {
    let len = file
        .metadata()
        .map_err(|err| io_error("读取 M4A 文件信息失败", err))?
        .len();
    let mut state = Mp4State {
        mvhd: None,
        mdhd: None,
    };
    parse_mp4_children(file, 0, len, 0, &mut state)?;
    let (timescale, duration) = state
        .mvhd
        .or(state.mdhd)
        .ok_or_else(|| "M4A 缺少时长信息".to_string())?;
    Ok(duration as f64 / timescale as f64)
}

// ------------------------------- AAC (ADTS) -------------------------------

const AAC_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

struct AdtsHeader {
    frame_len: usize,
    sample_rate: u32,
    samples: u32,
}

fn parse_adts_header(bytes: &[u8]) -> Option<AdtsHeader> {
    if bytes.len() < 7 || bytes[0] != 0xFF || (bytes[1] & 0xF6) != 0xF0 {
        return None;
    }
    let protection_absent = (bytes[1] & 0x01) != 0;
    let rate_index = ((bytes[2] >> 2) & 0x0F) as usize;
    let sample_rate = *AAC_RATES.get(rate_index)?;
    let frame_len = (((bytes[3] & 0x03) as usize) << 11)
        | ((bytes[4] as usize) << 3)
        | (((bytes[5] >> 5) & 0x07) as usize);
    let header_len = if protection_absent { 7 } else { 9 };
    if frame_len < header_len {
        return None;
    }
    let blocks = (bytes[6] & 0x03) as u32 + 1;
    Some(AdtsHeader {
        frame_len,
        sample_rate,
        samples: blocks * 1024,
    })
}

fn is_adts_sync(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF6) == 0xF0
}

fn aac_duration(file: &mut File) -> Result<f64, String> {
    let file_len = file
        .metadata()
        .map_err(|err| io_error("读取 AAC 文件信息失败", err))?
        .len();
    let start = id3v2_end(file)?;
    file.seek(SeekFrom::Start(start))
        .map_err(|err| io_error("定位 AAC 音频数据失败", err))?;
    let mut reader = ChunkReader::new(file);
    let mut position = start;
    let mut total_seconds = 0.0f64;
    let mut frames = 0u64;

    loop {
        if !reader.fill(7)? {
            break;
        }
        let header = match parse_adts_header(&reader.peek()[..7]) {
            Some(header) => header,
            None => {
                reader.consume(1);
                position += 1;
                continue;
            }
        };
        let frame_len = header.frame_len;
        let next_valid = if reader.fill(frame_len + 2)? {
            is_adts_sync(&reader.peek()[frame_len..frame_len + 2])
        } else {
            file_len.saturating_sub(position.saturating_add(frame_len as u64)) < 64
        };
        if !next_valid {
            reader.consume(1);
            position += 1;
            continue;
        }
        total_seconds += header.samples as f64 / header.sample_rate as f64;
        frames += 1;
        reader.skip(frame_len)?;
        position = position.saturating_add(frame_len as u64);
    }

    if frames == 0 {
        return Err("未找到有效的 AAC 音频帧".to_string());
    }
    Ok(total_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe_bytes(ext: &str, bytes: &[u8]) -> Result<f64, String> {
        let path = std::env::temp_dir().join(format!(
            "guobeng-audio-{}.{ext}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, bytes).unwrap();
        let result = probe_duration_sync(&path);
        let _ = std::fs::remove_file(&path);
        result
    }

    fn wav_bytes(seconds: f64) -> Vec<u8> {
        let sample_rate = 8000u32;
        let byte_rate = sample_rate;
        let data_len = (seconds * byte_rate as f64) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.resize(out.len() + data_len as usize, 0x80);
        out
    }

    #[test]
    fn parses_wav_duration() {
        let value = probe_bytes("wav", &wav_bytes(1.5)).unwrap();
        assert_eq!(value, 1.5);
    }

    #[test]
    fn parses_flac_streaminfo() {
        let sample_rate = 44100u64;
        let total_samples = sample_rate * 3;
        let packed = (sample_rate << 44) | (1u64 << 41) | (15u64 << 36) | total_samples;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"fLaC");
        bytes.extend_from_slice(&[0x80, 0x00, 0x00, 34]);
        let mut info = [0u8; 34];
        info[10..18].copy_from_slice(&packed.to_be_bytes());
        bytes.extend_from_slice(&info);
        assert_eq!(probe_bytes("flac", &bytes).unwrap(), 3.0);
    }

    #[test]
    fn parses_ogg_opus_and_vorbis() {
        let mut opus_head = Vec::new();
        opus_head.extend_from_slice(b"OpusHead");
        opus_head.extend_from_slice(&[1, 2]);
        opus_head.extend_from_slice(&312u16.to_le_bytes());
        opus_head.extend_from_slice(&48000u32.to_le_bytes());
        opus_head.extend_from_slice(&0u16.to_le_bytes());
        opus_head.push(0);
        let mut opus = ogg_page_header(0, 7, 0, &opus_head);
        let audio = ogg_page_header(312 + 48000 * 5, 7, 1, &[0u8; 8]);
        opus.extend_from_slice(&audio);
        assert_eq!(probe_bytes("opus", &opus).unwrap(), 5.0);

        let mut vorbis_head = vec![1u8];
        vorbis_head.extend_from_slice(b"vorbis");
        vorbis_head.extend_from_slice(&0u32.to_le_bytes());
        vorbis_head.push(2);
        vorbis_head.extend_from_slice(&44100u32.to_le_bytes());
        vorbis_head.extend_from_slice(&[0u8; 4]);
        let mut vorbis = ogg_page_header(0, 9, 0, &vorbis_head);
        vorbis.extend_from_slice(&ogg_page_header(44100 * 2, 9, 1, &[0u8; 8]));
        assert_eq!(probe_bytes("ogg", &vorbis).unwrap(), 2.0);
    }

    fn mp3_frame() -> Vec<u8> {
        // MPEG-1 Layer III, 128kbps, 44100Hz, stereo, no CRC -> 417 字节/帧。
        let mut frame = vec![0u8; 417];
        frame[0..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame
    }

    #[test]
    fn parses_mp3_frames_and_xing() {
        let mut plain = Vec::new();
        for _ in 0..10 {
            plain.extend_from_slice(&mp3_frame());
        }
        let value = probe_bytes("mp3", &plain).unwrap();
        let expected = 10.0 * 1152.0 / 44100.0;
        assert!((value - expected).abs() < 0.002, "duration={value}");

        let mut xing = mp3_frame();
        xing[36..40].copy_from_slice(b"Xing");
        xing[40..44].copy_from_slice(&1u32.to_be_bytes());
        xing[44..48].copy_from_slice(&100u32.to_be_bytes());
        let value = probe_bytes("mp3", &xing).unwrap();
        assert!((value - 100.0 * 1152.0 / 44100.0).abs() < 0.002, "duration={value}");
    }

    #[test]
    fn parses_m4a_mvhd() {
        let mut mvhd = vec![0u8; 20];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&3500u32.to_be_bytes());
        let mut moov_payload = Vec::new();
        moov_payload.extend_from_slice(&((8 + mvhd.len()) as u32).to_be_bytes());
        moov_payload.extend_from_slice(b"mvhd");
        moov_payload.extend_from_slice(&mvhd);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&8u32.to_be_bytes());
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(&((8 + moov_payload.len()) as u32).to_be_bytes());
        bytes.extend_from_slice(b"moov");
        bytes.extend_from_slice(&moov_payload);
        assert_eq!(probe_bytes("m4a", &bytes).unwrap(), 3.5);
    }

    fn adts_frame(payload_len: usize) -> Vec<u8> {
        let frame_len = 7 + payload_len;
        let header = [
            0xFF,
            0xF1,
            (1 << 6) | (4 << 2),
            0x40 | ((frame_len >> 11) as u8 & 0x03),
            ((frame_len >> 3) & 0xFF) as u8,
            (((frame_len & 0x07) as u8) << 5),
            0x00,
        ];
        let mut frame = vec![0u8; frame_len];
        frame[..7].copy_from_slice(&header);
        frame
    }

    #[test]
    fn parses_aac_adts_frames() {
        let mut bytes = Vec::new();
        for _ in 0..5 {
            bytes.extend_from_slice(&adts_frame(8));
        }
        let value = probe_bytes("aac", &bytes).unwrap();
        assert!((value - 5.0 * 1024.0 / 44100.0).abs() < 0.002, "duration={value}");
    }
}
