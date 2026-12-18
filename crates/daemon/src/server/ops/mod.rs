//! Request dispatch: one call per protocol operation.

use super::*;

mod basic;
mod clipboard;
mod focus;
mod host;
mod kill;
mod list;
mod mount;
mod open;
mod restore;
mod ssh;
mod status;
mod tab;

/// Who a request speaks for. `Deferred` is a request made from a session a
/// client screen shows: it must not take its own workspace away from that
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ownership {
    Own,
    Deferred,
}

/// Where a request belongs: this screen, the panel of the host that drives
/// the session, or - when this screen claims a workspace a client screen
/// shows - back here.
pub(super) enum Route {
    Local,
    RemotePanel { host: String, session: String },
    ClaimBack { root: String },
}

impl<S: Sessions + 'static> Daemon<S> {
    pub(super) async fn dispatch(
        &self,
        request: Request,
        ownership: Ownership,
    ) -> Result<Reply, ApiError> {
        match request {
            Request::List { kind, host } => list::run(self, kind, host).await,
            Request::Focus { session } => focus::run(self, session, ownership).await,
            Request::Attach { session } => tab::attach(self, session).await,
            Request::Open {
                dir,
                cmd,
                attach,
                mode,
                reopen,
            } => open::run(self, dir, cmd, attach, mode, reopen, ownership).await,
            Request::Ping => Ok(self.ping()),
            // The socket loop passes the connection's pid; a request that
            // arrives some other way has none.
            Request::AttachSession {
                session,
                route,
                client,
            } => tab::attach_session(self, session, route, client).await,
            Request::RemoteArgv {
                host,
                session,
                screen,
                pid,
            } => tab::remote_argv(self, host, session, screen, pid).await,
            Request::Routed { from, request } => self.handle_routed(&from, *request).await,
            Request::Claim { workspace } => tab::claim(self, workspace).await,
            Request::RemoteTabGone { host, session } => {
                tab::remote_tab_gone(self, host, session).await
            }
            Request::OpenRemoteWorkspace {
                host,
                workspace,
                screen,
            } => {
                self.open_remote_project(&host, &workspace, screen.as_deref())
                    .await
            }
            Request::Ssh {
                host,
                args,
                plain,
                attach,
            } => ssh::run(self, host, args, plain, attach).await,
            Request::Kill {
                sessions,
                workspace,
                ..
            } => kill::run(self, sessions, workspace).await,
            Request::Send { session, text } => basic::send(self, session, text).await,
            Request::Capture {
                session,
                visible,
                format,
            } => basic::capture(self, session, visible, format).await,
            Request::DaemonStatus => status::daemon_status(self).await,
            Request::HostAdd {
                user_at_host,
                fingerprint,
                zmx,
            } => host::add(self, user_at_host, fingerprint, zmx).await,
            Request::HostStatus { user_at_host } => host::status(self, user_at_host).await,
            Request::HostRemove { user_at_host, keep } => {
                host::remove(self, user_at_host, keep).await
            }
            Request::Mount { target } => mount::run(self, target).await,
            Request::Clipboard { mime, data } => clipboard::put(self, mime, data).await,
            Request::ConfigReload => basic::config_reload(self).await,
            Request::Status { session } => status::run(self, session).await,
            Request::Tab {
                name,
                dir,
                workspace,
                argv,
                env,
            } => tab::run(self, name, dir, workspace, argv, env).await,
            Request::Restore { workspace } => restore::run(self, workspace, ownership).await,
            Request::Dirs => basic::dirs().await,
            Request::Env { session, key } => basic::env(self, session, key).await,
            Request::Events { .. } => basic::events_not_a_request(),
        }
    }

    /// The one place that decides which screen a request for `target` belongs
    /// to. `focus`, `restore` and `open` used to work this out each on their
    /// own, with slightly different rules.
    pub(super) async fn route_for(&self, target: &Target, ownership: Ownership) -> Route {
        let root = || target.session.split(':').next().unwrap_or(&target.session);
        if let Some(host) = &target.host
            && self.is_remote_driven(host).await
        {
            // A host that drives this and has no such session is asked to
            // draw it there; otherwise only a request made on this screen's
            // own behalf may move it.
            if !self.host_has_session(host, &target.session).await {
                return Route::RemotePanel {
                    host: host.clone(),
                    session: target.session.clone(),
                };
            }
            if ownership == Ownership::Own {
                return Route::RemotePanel {
                    host: host.clone(),
                    session: root().to_string(),
                };
            }
        }
        if ownership == Ownership::Own && target.host.is_none() && self.has_viewers(root()).await {
            return Route::ClaimBack {
                root: root().to_string(),
            };
        }
        Route::Local
    }

    /// Whether this request claims `project` back from a client screen that
    /// shows it: showing it here is opening it here, last opener owns.
    pub(super) async fn claims_back(&self, project: &str, ownership: Ownership) -> bool {
        ownership == Ownership::Own && self.has_viewers(project).await
    }
}
