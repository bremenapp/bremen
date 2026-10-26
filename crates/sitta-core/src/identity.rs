//! Opaque identities for capabilities that must not survive runtime replacement.
use anyhow::Result;
use std::fs::File;
use std::io::Read;

pub(crate) fn fresh() -> Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
