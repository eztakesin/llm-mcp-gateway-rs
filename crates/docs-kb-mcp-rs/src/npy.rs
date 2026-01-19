use std::{fs::File, io::Read, path::Path};

use anyhow::{anyhow, Context, Result};
use memmap2::Mmap;
use regex::Regex;

use crate::config::EmbLoadMode;

#[derive(Debug)]
struct NpyHeader {
    data_offset: usize,
    rows: usize,
    dim: usize,
}

fn parse_npy_header(bytes: &[u8]) -> Result<NpyHeader> {
    // https://numpy.org/devdocs/reference/generated/numpy.lib.format.html
    // magic: \x93NUMPY (6 bytes), version (2 bytes),
    // header_len: u16 for v1, u32 for v2
    if bytes.len() < 10 {
        return Err(anyhow!("npy too small"));
    }
    if &bytes[0..6] != b"\x93NUMPY" {
        return Err(anyhow!("invalid npy magic"));
    }

    let major = bytes[6];
    let _minor = bytes[7];

    let (_header_len, header_start, header_end) = match major {
        1 => {
            let len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
            (len, 10usize, 10usize + len)
        }
        2 => {
            if bytes.len() < 12 {
                return Err(anyhow!("npy v2 too small"));
            }
            let len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            (len, 12usize, 12usize + len)
        }
        _ => return Err(anyhow!("unsupported npy version: {}", major)),
    };

    if bytes.len() < header_end {
        return Err(anyhow!("npy header truncated"));
    }

    let header_str = std::str::from_utf8(&bytes[header_start..header_end])
        .context("npy header not utf8")?
        .to_string();

    // Expect descr '<f4', fortran_order False, shape (rows, dim)
    let descr_re = Regex::new(r"'descr'\s*:\s*'([^']+)'")?;
    let shape_re = Regex::new(r"'shape'\s*:\s*\(([^)]+)\)")?;
    let fort_re = Regex::new(r"'fortran_order'\s*:\s*(True|False)")?;

    let descr = descr_re
        .captures(&header_str)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| anyhow!("npy header missing descr"))?;

    if descr != "<f4" && descr != "|f4" {
        return Err(anyhow!("unsupported npy descr: {}", descr));
    }

    let fortran_order = fort_re
        .captures(&header_str)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str() == "True")
        .unwrap_or(false);

    if fortran_order {
        return Err(anyhow!("fortran_order=True not supported"));
    }

    let shape_txt = shape_re
        .captures(&header_str)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| anyhow!("npy header missing shape"))?;

    // shape like "462, 3072"
    let nums: Vec<usize> = shape_txt
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<usize>())
        .collect::<std::result::Result<Vec<_>, _>>()?;

    if nums.len() != 2 {
        return Err(anyhow!("unsupported shape: ({})", shape_txt));
    }

    let rows = nums[0];
    let dim = nums[1];

    let data_offset = header_end;
    Ok(NpyHeader {
        data_offset,
        rows,
        dim,
    })
}

pub enum EmbeddingsStorage {
    Memory(Vec<f32>),
    Mmap { mmap: Mmap, data_offset: usize },
}

pub struct EmbeddingsMatrix {
    rows: usize,
    dim: usize,
    storage: EmbeddingsStorage,
}

impl EmbeddingsMatrix {
    pub fn load(path: &Path, mode: EmbLoadMode, auto_threshold_mb: u64) -> Result<Self> {
        let meta = std::fs::metadata(path)?;
        let size_mb = (meta.len() + (1024 * 1024 - 1)) / (1024 * 1024);

        let chosen = match mode {
            EmbLoadMode::Memory => EmbLoadMode::Memory,
            EmbLoadMode::Mmap => EmbLoadMode::Mmap,
            EmbLoadMode::Auto => {
                if size_mb >= auto_threshold_mb {
                    EmbLoadMode::Mmap
                } else {
                    EmbLoadMode::Memory
                }
            }
        };

        match chosen {
            EmbLoadMode::Memory => Self::load_memory(path),
            EmbLoadMode::Mmap => Self::load_mmap(path),
            EmbLoadMode::Auto => unreachable!(),
        }
    }

    fn load_memory(path: &Path) -> Result<Self> {
        let mut f = File::open(path)?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;

        let h = parse_npy_header(&bytes)?;
        let data = &bytes[h.data_offset..];

        let expected_bytes = h.rows
            .checked_mul(h.dim)
            .and_then(|x| x.checked_mul(4))
            .ok_or_else(|| anyhow!("shape too large"))?;

        if data.len() < expected_bytes {
            return Err(anyhow!(
                "npy data too short: have {}, need {}",
                data.len(),
                expected_bytes
            ));
        }

        let mut out = Vec::<f32>::with_capacity(h.rows * h.dim);
        for chunk in data[..expected_bytes].chunks_exact(4) {
            out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }

        Ok(Self {
            rows: h.rows,
            dim: h.dim,
            storage: EmbeddingsStorage::Memory(out),
        })
    }

    fn load_mmap(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let mmap = unsafe { Mmap::map(&file)? };

        let h = parse_npy_header(&mmap)?;
        let expected_bytes = h.rows
            .checked_mul(h.dim)
            .and_then(|x| x.checked_mul(4))
            .ok_or_else(|| anyhow!("shape too large"))?;

        if mmap.len() < h.data_offset + expected_bytes {
            return Err(anyhow!("mmap npy data too short"));
        }

        // numpy header is padded to 16 bytes, so data_offset should be aligned,
        // and mmap base ptr is page-aligned => generally safe. Still verify.
        let ptr = unsafe { mmap.as_ptr().add(h.data_offset) } as usize;
        if ptr % std::mem::align_of::<f32>() != 0 {
            return Err(anyhow!("mmap data pointer not aligned to f32"));
        }

        Ok(Self {
            rows: h.rows,
            dim: h.dim,
            storage: EmbeddingsStorage::Mmap {
                mmap,
                data_offset: h.data_offset,
            },
        })
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn row(&self, i: usize) -> Option<&[f32]> {
        if i >= self.rows {
            return None;
        }
        let dim = self.dim;

        match &self.storage {
            EmbeddingsStorage::Memory(v) => {
                let start = i * dim;
                let end = start + dim;
                Some(&v[start..end])
            }
            EmbeddingsStorage::Mmap { mmap, data_offset } => {
                let start_b = data_offset + i * dim * 4;
                let end_b = start_b + dim * 4;
                let bytes = &mmap[start_b..end_b];

                // Safe due to alignment check on load_mmap
                let ptr = bytes.as_ptr() as *const f32;
                Some(unsafe { std::slice::from_raw_parts(ptr, dim) })
            }
        }
    }
}
