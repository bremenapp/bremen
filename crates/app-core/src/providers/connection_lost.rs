use std::fmt;

/// A transport failure observed at a provider pipe/RPC boundary. Context keeps
/// the original `io::Error` available for existing timeout classification.
#[derive(Debug)]
pub(crate) struct ConnectionLost(pub &'static str);
impl fmt::Display for ConnectionLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
