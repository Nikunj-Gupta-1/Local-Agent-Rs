use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::types::{LocalLockConflict, LocalLockPolicy, ProviderKind};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

const CLIENT_STALE_SECS: u64 = 35;

#[derive(Debug, Clone)]
struct ClientPresence {
    client_id: String,
    peer_ip: String,
    device_label: String,
    session_id: String,
    last_seen: Instant,
}

#[derive(Debug, Clone)]
struct LocalGpuLockState {
    lock_token: String,
    holder_session_id: String,
    holder_session_title: String,
    holder_client_id: Option<String>,
    holder_device_label: String,
    provider: ProviderKind,
    model: String,
    acquired_at: Instant,
    active_run: bool,
    grace_until: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectedDeviceView {
    pub client_id: String,
    pub peer_ip: String,
    pub device_label: String,
    pub session_id: String,
    pub session_title: String,
    pub session_status: String,
    pub holds_local_lock: bool,
    pub last_seen_secs_ago: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PresenceSnapshot {
    pub devices: Vec<ConnectedDeviceView>,
    pub running_sessions: Vec<local_agent_core::types::RunningSessionInfo>,
    pub local_lock: Option<LocalLockConflict>,
    pub local_lock_policy: LocalLockPolicy,
    pub local_lock_grace_secs: u64,
}

pub fn parse_device_label(peer: Option<SocketAddr>, user_agent: Option<&str>) -> String {
    let ip = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "local".to_string());
    let ua = user_agent.unwrap_or("").to_ascii_lowercase();
    let os = if ua.contains("iphone") {
        "iPhone"
    } else if ua.contains("ipad") {
        "iPad"
    } else if ua.contains("android") {
        "Android"
    } else if ua.contains("windows") {
        "Windows"
    } else if ua.contains("mac os") || ua.contains("macintosh") {
        "macOS"
    } else if ua.contains("linux") {
        "Linux"
    } else {
        "Client"
    };
    let browser = if ua.contains("edg/") {
        "Edge"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "Chrome"
    } else if ua.contains("firefox/") || ua.contains("fxios/") {
        "Firefox"
    } else if ua.contains("safari/") {
        "Safari"
    } else {
        "Web"
    };
    format!("{ip} · {os} {browser}")
}

#[derive(Default)]
pub struct PresenceRegistry {
    clients: Mutex<HashMap<String, ClientPresence>>,
    local_lock: Mutex<Option<LocalGpuLockState>>,
}

impl PresenceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune_stale_clients(clients: &mut HashMap<String, ClientPresence>) {
        let cutoff = Duration::from_secs(CLIENT_STALE_SECS);
        clients.retain(|_, c| c.last_seen.elapsed() <= cutoff);
    }

    fn prune_expired_lock(
        lock: &mut Option<LocalGpuLockState>,
        clients: &HashMap<String, ClientPresence>,
        policy: LocalLockPolicy,
    ) {
        let Some(state) = lock.as_ref() else {
            return;
        };
        if state.active_run {
            return;
        }
        let now = Instant::now();
        match policy {
            LocalLockPolicy::ActiveRunWithGrace => {
                if state.grace_until.is_none_or(|until| now >= until) {
                    *lock = None;
                }
            }
            LocalLockPolicy::StrictTabLock => {
                let owner_alive = match state.holder_client_id.as_deref() {
                    Some(cid) => clients
                        .get(cid)
                        .is_some_and(|c| c.session_id == state.holder_session_id),
                    None => clients
                        .values()
                        .any(|c| c.session_id == state.holder_session_id),
                };
                if !owner_alive {
                    *lock = None;
                }
            }
        }
    }

    fn lock_to_conflict(state: &LocalGpuLockState, policy: LocalLockPolicy) -> LocalLockConflict {
        let now = Instant::now();
        let (label, grace_rem) = if state.active_run {
            ("running".to_string(), None)
        } else if policy == LocalLockPolicy::StrictTabLock {
            ("tab_locked".to_string(), None)
        } else {
            let rem = state
                .grace_until
                .and_then(|u| u.checked_duration_since(now))
                .map(|d| d.as_secs());
            ("grace_period".to_string(), rem)
        };
        LocalLockConflict {
            session_id: state.holder_session_id.clone(),
            session_title: state.holder_session_title.clone(),
            device_label: state.holder_device_label.clone(),
            provider: state.provider,
            model: state.model.clone(),
            state: label,
            running_for_secs: state.acquired_at.elapsed().as_secs(),
            grace_remaining_secs: grace_rem,
            policy,
        }
    }

    pub fn heartbeat(
        &self,
        client_id: &str,
        peer: Option<SocketAddr>,
        user_agent: Option<&str>,
        session_id: &str,
        policy: LocalLockPolicy,
    ) {
        let cid = client_id.trim();
        if cid.is_empty() {
            return;
        }
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        let peer_ip = peer
            .map(|a| a.ip().to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let label = parse_device_label(peer, user_agent);
        clients.insert(
            cid.to_string(),
            ClientPresence {
                client_id: cid.to_string(),
                peer_ip,
                device_label: label,
                session_id: session_id.to_string(),
                last_seen: Instant::now(),
            },
        );
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        Self::prune_expired_lock(&mut lock, &clients, policy);
    }

    pub fn leave(&self, client_id: &str, policy: LocalLockPolicy) {
        let cid = client_id.trim();
        if cid.is_empty() {
            return;
        }
        let mut clients = self.clients.lock().expect("presence clients mutex");
        clients.remove(cid);
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        Self::prune_expired_lock(&mut lock, &clients, policy);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn try_acquire_local_lock(
        &self,
        session_id: &str,
        session_title: &str,
        client_id: Option<&str>,
        device_label: &str,
        provider: ProviderKind,
        model: &str,
        policy: LocalLockPolicy,
    ) -> Result<String, Box<LocalLockConflict>> {
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        Self::prune_expired_lock(&mut lock, &clients, policy);

        if let Some(ref cur) = *lock
            && cur.holder_session_id != session_id
        {
            return Err(Box::new(Self::lock_to_conflict(cur, policy)));
        }

        let token = Uuid::new_v4().simple().to_string();
        *lock = Some(LocalGpuLockState {
            lock_token: token.clone(),
            holder_session_id: session_id.to_string(),
            holder_session_title: session_title.to_string(),
            holder_client_id: client_id.map(str::to_string),
            holder_device_label: device_label.to_string(),
            provider,
            model: model.to_string(),
            acquired_at: Instant::now(),
            active_run: true,
            grace_until: None,
        });
        Ok(token)
    }

    pub fn mark_local_run_finished(
        &self,
        session_id: &str,
        lock_token: &str,
        policy: LocalLockPolicy,
        grace_secs: u64,
    ) {
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        if let Some(ref mut cur) = *lock
            && cur.holder_session_id == session_id
            && cur.lock_token == lock_token
        {
            cur.active_run = false;
            match policy {
                LocalLockPolicy::ActiveRunWithGrace => {
                    if grace_secs == 0 {
                        *lock = None;
                    } else {
                        cur.grace_until = Some(Instant::now() + Duration::from_secs(grace_secs));
                    }
                }
                LocalLockPolicy::StrictTabLock => {
                    cur.grace_until = None;
                    Self::prune_expired_lock(&mut lock, &clients, policy);
                }
            }
        }
    }

    pub fn release_local_lock(&self) -> bool {
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        lock.take().is_some()
    }

    /// Release the local GPU lock if it is currently held by `session_id` (used when deleting
    /// a session or switching it to a cloud provider so other devices aren't blocked).
    pub fn release_local_lock_if_held_by(&self, session_id: &str) -> bool {
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        if lock
            .as_ref()
            .is_some_and(|cur| cur.holder_session_id == session_id)
        {
            *lock = None;
            true
        } else {
            false
        }
    }

    pub fn force_stop_local_lock(&self, engine: &AgentEngine) -> Option<String> {
        let holder = {
            let mut lock = self.local_lock.lock().expect("local lock mutex");
            lock.take().map(|s| s.holder_session_id)
        };
        if let Some(ref sid) = holder {
            engine.interrupt_session(sid);
        }
        holder
    }

    pub fn current_local_lock(
        &self,
        policy: LocalLockPolicy,
    ) -> Option<LocalLockConflict> {
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        Self::prune_expired_lock(&mut lock, &clients, policy);
        lock.as_ref().map(|s| Self::lock_to_conflict(s, policy))
    }

    pub fn connected_device_count(&self) -> usize {
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        clients.len()
    }

    pub fn snapshot(
        &self,
        engine: &AgentEngine,
        policy: LocalLockPolicy,
        grace_secs: u64,
    ) -> PresenceSnapshot {
        let mut clients = self.clients.lock().expect("presence clients mutex");
        Self::prune_stale_clients(&mut clients);
        let mut lock = self.local_lock.lock().expect("local lock mutex");
        Self::prune_expired_lock(&mut lock, &clients, policy);

        let running = engine.list_running_sessions();
        let running_map: HashMap<&str, &local_agent_core::types::RunningSessionInfo> = running
            .iter()
            .map(|r| (r.session_id.as_str(), r))
            .collect();
        let lock_holder_sid = lock.as_ref().map(|l| l.holder_session_id.clone());

        let mut devices: Vec<ConnectedDeviceView> = clients
            .values()
            .map(|c| {
                let title = engine
                    .session_store()
                    .get_session(&c.session_id)
                    .ok()
                    .flatten()
                    .map(|r| r.summary.title)
                    .unwrap_or_else(|| "New Session".to_string());
                let status = if let Some(run) = running_map.get(c.session_id.as_str()) {
                    if run.awaiting_hitl {
                        format!(
                            "Awaiting Approval ({} · {} · {}s)",
                            run.assistant_mode.as_str(),
                            run.provider.display_name(),
                            run.elapsed_secs
                        )
                    } else {
                        format!(
                            "Running ({} · {} · {}s)",
                            run.assistant_mode.as_str(),
                            run.provider.display_name(),
                            run.elapsed_secs
                        )
                    }
                } else {
                    "Idle".to_string()
                };
                ConnectedDeviceView {
                    client_id: c.client_id.clone(),
                    peer_ip: c.peer_ip.clone(),
                    device_label: c.device_label.clone(),
                    session_id: c.session_id.clone(),
                    session_title: title,
                    session_status: status,
                    holds_local_lock: lock_holder_sid.as_deref() == Some(c.session_id.as_str()),
                    last_seen_secs_ago: c.last_seen.elapsed().as_secs(),
                }
            })
            .collect();
        devices.sort_by_key(|a| a.last_seen_secs_ago);

        let local_lock_view = lock.as_ref().map(|s| Self::lock_to_conflict(s, policy));
        PresenceSnapshot {
            devices,
            running_sessions: running,
            local_lock: local_lock_view,
            local_lock_policy: policy,
            local_lock_grace_secs: grace_secs,
        }
    }
}
