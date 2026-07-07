use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use tokio::sync::RwLock;

use super::session::PtySession;

/// Manages a collection of named PTY sessions with thread-safe access.
///
/// One session is designated as "active" at any time — user keystrokes
/// are routed to it and snapshots default to it.
pub struct SessionPool {
    sessions: Arc<RwLock<HashMap<String, Arc<PtySession>>>>,
    active_id: Arc<RwLock<Option<String>>>,
}

impl SessionPool {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            active_id: Arc::new(RwLock::new(None)),
        }
    }

    /// Create a new session and set it as active if it is the first one.
    pub async fn create(
        &self,
        id: &str,
        cmd: &str,
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<()> {
        let session = PtySession::spawn(id, cmd, cols, rows)
            .context("failed to spawn PTY session")?;

        let mut sessions = self.sessions.write().await;
        sessions.insert(id.to_string(), Arc::new(session));

        // Auto-activate first session
        let mut active = self.active_id.write().await;
        if active.is_none() {
            *active = Some(id.to_string());
        }

        Ok(())
    }

    /// Get a reference to a session by id.
    pub async fn get(&self, id: &str) -> Option<Arc<PtySession>> {
        let sessions = self.sessions.read().await;
        sessions.get(id).cloned()
    }

    /// Remove a session from the pool (triggers termination via Drop).
    pub async fn remove(&self, id: &str) -> bool {
        let mut sessions = self.sessions.write().await;
        let existed = sessions.remove(id).is_some();

        // If we removed the active session, pick another
        if existed {
            let mut active = self.active_id.write().await;
            if active.as_deref() == Some(id) {
                *active = sessions.keys().next().cloned();
            }
        }

        existed
    }

    /// Get the currently active session.
    pub async fn get_active(&self) -> Option<Arc<PtySession>> {
        let active = self.active_id.read().await;
        match active.as_deref() {
            Some(id) => self.get(id).await,
            None => None,
        }
    }

    /// Get the active session id.
    pub async fn active_id(&self) -> Option<String> {
        self.active_id.read().await.clone()
    }

    /// Switch the active session.
    /// Returns true if the switch succeeded (session exists).
    pub async fn set_active(&self, id: &str) -> bool {
        let sessions = self.sessions.read().await;
        if sessions.contains_key(id) {
            let mut active = self.active_id.write().await;
            *active = Some(id.to_string());
            true
        } else {
            false
        }
    }

    /// List all sessions as (id, cmd, is_active).
    pub async fn list(&self) -> Vec<(String, String, bool)> {
        let sessions = self.sessions.read().await;
        let active = self.active_id.read().await;
        let active_id = active.as_deref();

        sessions
            .iter()
            .map(|(id, s)| {
                (id.clone(), s.cmd.clone(), Some(id.as_str()) == active_id)
            })
            .collect()
    }

    /// Terminate all sessions gracefully.
    /// Sends SIGTERM to all children, waits 2 s, then drops sessions
    /// (their Drop impl sends SIGKILL and reaps).
    pub async fn terminate_all(&self) {
        let sessions = self.sessions.read().await;

        // Phase 1: send SIGTERM to all children
        for (_id, session) in sessions.iter() {
            let _ = session.send_signal(nix::sys::signal::Signal::SIGTERM);
        }
        tracing::info!(
            count = sessions.len(),
            "Sent SIGTERM to all sessions, waiting 2s..."
        );

        // Release the read lock before sleeping
        drop(sessions);

        // Phase 2: wait 2 seconds
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;

        // Phase 3: drain (triggers Drop → SIGKILL + waitpid)
        let mut sessions = self.sessions.write().await;
        sessions.clear();
        tracing::info!("All sessions terminated");
    }
}
