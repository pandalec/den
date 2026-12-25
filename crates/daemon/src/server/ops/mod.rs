use super::*;

mod basic;
mod clipboard;
mod focus;
mod host;
mod kill;
mod list;
mod mount;
mod open;
mod open_url;
mod port;
mod restore;
mod ssh;
mod status;
mod tab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ownership {
    Own,
    Deferred,
}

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
            Request::OpenDetached { dir, cmd } => open::run_detached(self, dir, cmd).await,
            Request::Ping => Ok(self.ping()),
            Request::AttachSession {
                session,
                route,
                client,
            } => tab::attach_session(self, session, route, client).await,
            Request::AttachExisting {
                session,
                created,
                pid,
                route,
                client,
            } => tab::attach_existing(self, session, created, pid, route, client).await,
            Request::DetachViewer { session, route } => {
                tab::detach_viewer(self, session, route).await
            }
            Request::RemoteArgv {
                host,
                session,
                screen,
                pid,
            } => tab::remote_argv(self, host, session, screen, pid).await,
            Request::Routed { from, request } => self.handle_routed(&from, *request).await,
            Request::Claim { workspace } => tab::claim(self, workspace).await,
            Request::RemoteTabGone {
                host,
                session,
                pid,
                start,
            } => tab::remote_tab_gone(self, host, session, pid, start).await,
            Request::OpenRemoteWorkspace {
                host,
                workspace,
                screen,
            } => {
                self.open_remote_workspace(&host, &workspace, screen.as_deref())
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
                take_back,
            } => host::add(self, user_at_host, fingerprint, zmx, take_back).await,
            Request::HostStatus { user_at_host } => host::status(self, user_at_host).await,
            Request::HostRemove {
                user_at_host,
                keep,
                take_back,
            } => host::remove(self, user_at_host, keep, take_back).await,
            Request::Mount { target } => mount::run(self, target).await,
            Request::Port { target } => port::run(self, target).await,
            Request::Clipboard { mime, data } => clipboard::put(self, mime, data).await,
            Request::OpenUrl { url } => open_url::run(self, url).await,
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
            Request::Tools => basic::tools(self),
            Request::Env { session, key } => basic::env(self, session, key).await,
            Request::Events { .. } => basic::events_not_a_request(),
        }
    }

    pub(super) async fn route_for(
        &self,
        target: &Target,
        ownership: Ownership,
    ) -> Result<Route, ApiError> {
        let root = || target.session.split(':').next().unwrap_or(&target.session);
        if let Some(host) = &target.host {
            if !self.is_remote_driven(host).await {
                return Err(ApiError::new(
                    ErrorCode::UnreachableHost,
                    format!("host {host} is unreachable"),
                ));
            }
            if !self.host_has_session(host, &target.session).await {
                return Ok(Route::RemotePanel {
                    host: host.clone(),
                    session: target.session.clone(),
                });
            }
            if ownership == Ownership::Own {
                return Ok(Route::RemotePanel {
                    host: host.clone(),
                    session: root().to_string(),
                });
            }
        }
        if ownership == Ownership::Own && target.host.is_none() {
            if let Some(client) = self.unreachable_viewer_client(root()).await {
                return Err(ApiError::new(
                    ErrorCode::UnreachableHost,
                    format!(
                        "{} is drawn on {client} but that screen did not answer; nothing was \
                         changed: reconnect it from {client} with `den ssh`, or take the \
                         workspace back here with `den open`",
                        root()
                    ),
                ));
            }
            if self.has_viewers(root()).await {
                return Ok(Route::ClaimBack {
                    root: root().to_string(),
                });
            }
        }
        Ok(Route::Local)
    }

    pub(super) async fn claims_back(&self, workspace: &str, ownership: Ownership) -> bool {
        ownership == Ownership::Own && self.has_viewers(workspace).await
    }
}
