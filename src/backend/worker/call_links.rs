//! Creating call links: WhatsApp is asked for one and given a deadline to
//! answer. Creating a link joins no call and sends it to nobody. The link is
//! a way into the call for whoever holds it, so it is never logged.

use std::future::Future;
use std::time::Duration;

use whatsapp_rust::types::group_call::CallLinkMedia;

use super::*;

/// How long WhatsApp is given to answer.
const DEADLINE: Duration = Duration::from_secs(20);

/// The link of a new call carrying `media`, or nothing when WhatsApp refuses
/// or does not answer in time.
pub(super) async fn new_call_link(client: &Client, media: CallLinkMedia) -> Option<String> {
    within(DEADLINE, async {
        client
            .voip()
            .create_call_link(media)
            .await
            .map(|link| link.url().to_string())
    })
    .await
}

/// `request`'s link, unless it fails or takes past `deadline`.
async fn within<E>(
    deadline: Duration,
    request: impl Future<Output = Result<String, E>>,
) -> Option<String> {
    tokio::time::timeout(deadline, request).await.ok()?.ok()
}

/// What the window is told when no link came.
fn not_created(locale: crate::i18n::Locale) -> String {
    crate::i18n::gettext(
        locale,
        "WhatsApp did not create the call link. Please try again.",
    )
    .into_owned()
}

impl Worker {
    /// Asks for a new call link for the Calls page. Asked once: a request
    /// that fails is the person's to make again.
    pub(super) fn create_call_link(&self, request: u64, video: bool) {
        let Some(client) = self.client.clone() else {
            let error = crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned();
            self.emit(Event::CallLinkCreated {
                request,
                result: Err(error),
            });
            return;
        };
        let media = if video {
            CallLinkMedia::Video
        } else {
            CallLinkMedia::Audio
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        let locale = self.locale;
        tokio::spawn(async move {
            let result = new_call_link(&client, media)
                .await
                .ok_or_else(|| not_created(locale));
            let _ = commands.send(Command::CallLinkCreated {
                session,
                request,
                result,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_link_waits_only_so_long() {
        let deadline = Duration::from_millis(20);
        let link = within(deadline, async { Ok::<_, ()>("link".to_owned()) }).await;
        assert_eq!(link.as_deref(), Some("link"));
        let refused = within(deadline, async { Err::<String, _>(()) }).await;
        assert_eq!(refused, None);
        let silent = within(deadline, std::future::pending::<Result<String, ()>>()).await;
        assert_eq!(silent, None);
    }

    /// Offline, the window hears why at once, under the request it made, and
    /// nothing is left in flight.
    #[test]
    fn a_link_asked_for_offline_is_refused() {
        let (worker, events, mut commands, _wa) = super::super::receipt_tests::worker();
        worker.create_call_link(3, true);
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::CallLinkCreated {
                request: 3,
                result: Err(_)
            }
        )));
        assert!(commands.try_recv().is_err());
    }
}
