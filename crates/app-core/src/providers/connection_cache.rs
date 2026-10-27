use super::client::Client;
use crate::ModelCapabilities;

/// Accepted connections shared by workers; execution reads release this cache before CLI I/O.
#[derive(Default)]
pub(crate) struct ConnectionCache {
    pub clients: Vec<Client>,
    pub catalog: Vec<ModelCapabilities>,
}

impl ConnectionCache {
    /// A settings edit started before a fallback must not overwrite its newer metadata.
    pub fn retain_newer(&self, clients: &mut [Client], catalog: &mut Vec<ModelCapabilities>) {
        for client in clients {
            let Some(cached) = self
                .clients
                .iter()
                .find(|cached| client.same_connection(cached))
            else {
                continue;
            };
            if cached.connection_checked_at_ns > client.connection_checked_at_ns {
                let label = client.label.clone();
                *client = cached.clone();
                client.label = label;
                catalog.retain(|entry| !client.matches(&entry.model));
                catalog.extend(
                    self.catalog
                        .iter()
                        .filter(|entry| client.matches(&entry.model))
                        .cloned(),
                );
            }
        }
    }
}
