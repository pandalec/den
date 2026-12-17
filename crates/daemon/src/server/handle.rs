//! Request entry: a request ends as a reply, never as a panic.

use super::ops::Ownership;
use super::*;

impl<S: Sessions + 'static> Daemon<S> {
    pub async fn handle(&self, request: Request) -> Reply {
        match self.try_handle(request).await {
            Ok(reply) => reply,
            Err(error) => Reply::Err(error),
        }
    }

    pub(super) async fn try_handle(&self, request: Request) -> Result<Reply, ApiError> {
        self.dispatch(request, Ownership::Own).await
    }

    /// `takeover` is false for a request made from a session that a client
    /// screen shows: it must not take its own project away from that screen.
    pub(super) async fn try_handle_as(
        &self,
        request: Request,
        takeover: bool,
    ) -> Result<Reply, ApiError> {
        let ownership = if takeover {
            Ownership::Own
        } else {
            Ownership::Deferred
        };
        self.dispatch(request, ownership).await
    }
}
