//! Development servers a role started: TCP listeners that Darwin libproc reports
//! in the call's owned process groups. Stopping one rechecks its owner, process
//! start identity and listening socket, then waits until it exits. The terminal
//! lists its own servers.
use crate::{store, supervisor, ProcessIdentity, RoleIdentity, Store};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CStr;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerRef {
    pub attempt_id: Option<i64>,
    pub terminal_id: Option<String>,
    pub process: ProcessIdentity,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ServerEndpoint {
    pub address: String,
    pub port: u16,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerOwner {
    Role,
    Terminal,
}

#[derive(Clone, Debug, Serialize)]
pub struct RoleServer {
    pub reference: ServerRef,
    pub role: Option<RoleIdentity>,
    pub owner: ServerOwner,
    pub endpoints: Vec<ServerEndpoint>,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Listener {
    port: u16,
    address: [std::ffi::c_char; 46],
}
unsafe extern "C" {
    fn bremen_listeners(pid: i32, out: *mut Listener, capacity: i32) -> i32;
}
pub(crate) fn listeners(pid: i32) -> Result<Vec<ServerEndpoint>> {
    let mut rows = vec![
        Listener {
            port: 0,
            address: [0; 46]
        };
        16
    ];
    loop {
        // SAFETY: the buffer has exactly capacity writable C-layout listener records.
        let count = unsafe { bremen_listeners(pid, rows.as_mut_ptr(), rows.len() as i32) };
        if count == -libc::ENOSPC {
            rows.resize(
                rows.len() * 2,
                Listener {
                    port: 0,
                    address: [0; 46],
                },
            );
            continue;
        }
        if count == -libc::ESRCH {
            return Ok(Vec::new());
        }
        if count < 0 {
            return Err(std::io::Error::from_raw_os_error(-count).into());
        }
        let mut endpoints = Vec::new();
        for row in rows.into_iter().take(count as usize) {
            // SAFETY: inet_ntop writes a NUL-terminated address on every successful row.
            let address = unsafe { CStr::from_ptr(row.address.as_ptr()) }
                .to_str()?
                .to_owned();
            let endpoint = ServerEndpoint {
                address,
                port: row.port,
            };
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        return Ok(endpoints);
    }
}
/// Listeners for a server list. A member whose descriptors this user may not
/// read, such as a setuid program, or whose table keeps growing, is left out
/// instead of hiding every other server. Stopping a server still reads strictly.
pub(crate) fn listed_listeners(pid: i32) -> Result<Vec<ServerEndpoint>> {
    const UNREADABLE: [i32; 3] = [libc::EPERM, libc::EACCES, libc::EAGAIN];
    match listeners(pid) {
        Err(error)
            if supervisor::os_error(&error).is_some_and(|code| UNREADABLE.contains(&code)) =>
        {
            Ok(Vec::new())
        }
        result => result,
    }
}
impl Store {
    /// Live TCP listeners in CLI process groups owned by this task. Detached and
    /// remote processes cannot be attributed and are outside this list.
    pub fn role_servers(&self, task_id: i64) -> Result<Vec<RoleServer>> {
        self.task(task_id)?;
        let ids = {
            let mut q = self.db.prepare("SELECT id FROM attempts WHERE task_id=?1 AND json_extract(data,'$.ended_ms') IS NULL ORDER BY id")?;
            let rows = q
                .query_map([task_id], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut servers = Vec::new();
        for attempt_id in ids {
            for process in supervisor::owned_members(self, attempt_id)? {
                let endpoints = listed_listeners(process.pid)?;
                if !endpoints.is_empty() {
                    servers.push(RoleServer {
                        reference: ServerRef {
                            attempt_id: Some(attempt_id),
                            terminal_id: None,
                            process,
                        },
                        role: self.attempt_role_identity(attempt_id)?,
                        owner: ServerOwner::Role,
                        endpoints,
                    });
                }
            }
        }
        Ok(servers)
    }
    pub fn stop_role_server(&mut self, task_id: i64, reference: &ServerRef) -> Result<()> {
        ensure!(reference.terminal_id.is_none(), "This is a terminal server");
        let attempt_id = reference
            .attempt_id
            .context("The server owner is missing")?;
        ensure!(
            self.attempt(attempt_id)?.task_id == task_id,
            "This server belongs to another task"
        );
        ensure!(
            supervisor::owned_members(self, attempt_id)?.contains(&reference.process)
                && !listeners(reference.process.pid)?.is_empty(),
            "This server is no longer running"
        );
        supervisor::stop_member(&reference.process)?;
        store::audit(
            &self.db,
            task_id,
            Some(attempt_id),
            "server_stopped",
            reference,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::tests::{command, until, Project};
    use crate::supervisor::{ProviderStop, RunningProcess};
    use std::fs;
    #[test]
    fn servers_are_observed_owned_and_stopped_independently() -> Result<()> {
        let mut p = Project::new();
        let unrelated = std::net::TcpListener::bind("127.0.0.1:0")?;
        let mut running = RunningProcess::spawn(
            &mut p.store,
            p.attempt.id,
            command(
                r#"
import os, socket, time
for name in ['one','two']:
    if os.fork() == 0:
        s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()
        with open(name+'.ready','w') as ready:
            ready.write(str(s.getsockname()[1]))
        os.rename(name+'.ready', name)
        while True: time.sleep(.02)
while True: time.sleep(.02)
"#,
            ),
        )?;
        until(|| p.task.workspace.join("one").exists() && p.task.workspace.join("two").exists());
        let one: u16 = fs::read_to_string(p.task.workspace.join("one"))?.parse()?;
        let two: u16 = fs::read_to_string(p.task.workspace.join("two"))?.parse()?;
        let servers = p.store.role_servers(p.task.id)?;
        assert_eq!(servers.len(), 2);
        assert!(servers
            .iter()
            .flat_map(|s| &s.endpoints)
            .all(|e| e.port != unrelated.local_addr().unwrap().port()));
        let server = servers
            .iter()
            .find(|s| s.endpoints.iter().any(|e| e.port == one))
            .unwrap();
        let mut stale = server.reference.clone();
        stale.process.started_microseconds += 1;
        assert!(p.store.stop_role_server(p.task.id, &stale).is_err());
        p.store.stop_role_server(p.task.id, &server.reference)?;
        assert!(p
            .store
            .stop_role_server(p.task.id, &server.reference)
            .is_err());
        let remaining = p.store.role_servers(p.task.id)?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].endpoints[0].port, two);
        assert!(p.store.attempt(p.attempt.id)?.stop_requested.is_none());
        running.stop(
            &mut p.store,
            crate::Outcome::Cancelled,
            ProviderStop::default(),
        )?;
        assert!(p.store.role_servers(p.task.id)?.is_empty());
        Ok(())
    }

    #[test]
    fn an_unreadable_member_does_not_hide_the_other_servers() -> Result<()> {
        let mut p = Project::new();
        let mut running = RunningProcess::spawn(
            &mut p.store,
            p.attempt.id,
            command(
                r#"
import os, socket, subprocess, time
# A setuid member whose descriptors this user may not read.
subprocess.Popen(['/usr/bin/top', '-l', '0', '-s', '5'], stdout=subprocess.DEVNULL)
if os.fork() == 0:
    s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()
    with open('port.ready','w') as ready:
        ready.write(str(s.getsockname()[1]))
    os.rename('port.ready', 'port')
    while True: time.sleep(.02)
while True: time.sleep(.02)
"#,
            ),
        )?;
        until(|| p.task.workspace.join("port").exists());
        let port: u16 = fs::read_to_string(p.task.workspace.join("port"))?.parse()?;
        let members = supervisor::owned_members(&p.store, p.attempt.id)?;
        assert!(members.iter().any(|m| listeners(m.pid).is_err()));
        let servers = p.store.role_servers(p.task.id)?;
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].endpoints[0].port, port);
        running.stop(
            &mut p.store,
            crate::Outcome::Cancelled,
            ProviderStop::default(),
        )?;
        Ok(())
    }
}
