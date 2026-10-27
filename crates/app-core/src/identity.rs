//! Opaque identities for capabilities that must not survive runtime replacement.
use anyhow::Result;
use std::fs::File;
use std::io::Read;

pub(crate) fn fresh() -> Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut identity = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(identity, "{byte:02x}").expect("Writing to a String cannot fail");
    }
    Ok(identity)
}
