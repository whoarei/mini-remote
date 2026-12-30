//! Shared TCP record framing. Each session owns its socket and cipher state.
use anyhow::{ensure, Result};
use std::io::{Read, Write};

pub(crate) const TAG: usize = 16;

pub(crate) fn read(mut reader: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut len = [0; 2];
    reader.read_exact(&mut len)?;
    let n = u16::from_be_bytes(len) as usize;
    ensure!((1..=limit).contains(&n), "invalid record length");
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Coalesce the big-endian length and authenticated ciphertext into one write.
pub(crate) fn write(
    mut writer: impl Write,
    len: usize,
    seal: impl FnOnce(&mut [u8]) -> Result<usize>,
) -> Result<()> {
    ensure!(len <= u16::MAX as usize - TAG);
    let mut frame = vec![0; 2 + len + TAG];
    let n = seal(&mut frame[2..])?;
    ensure!(n == len + TAG);
    frame[..2].copy_from_slice(&u16::try_from(n)?.to_be_bytes());
    writer.write_all(&frame)?;
    Ok(())
}
