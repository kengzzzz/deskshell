//! polkitd's `org.freedesktop.PolicyKit1.Authority`, the calls an agent makes.

use std::collections::HashMap;
use std::time::Duration;

use tracing::debug;
use zbus::fdo::DBusProxy;
use zbus::names::{BusName, WellKnownName};
use zbus::proxy::CacheProperties;
use zbus::{Connection, Variant};

pub(crate) const BUS_NAME: &str = "org.freedesktop.PolicyKit1";

type Subject<'a> = (&'a str, HashMap<&'a str, Variant<'a>>);

#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    async fn register_authentication_agent_with_options(
        &self,
        subject: &Subject<'_>,
        locale: &str,
        object_path: &str,
        options: &HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<()>;

    async fn unregister_authentication_agent(
        &self,
        subject: &Subject<'_>,
        object_path: &str,
    ) -> zbus::Result<()>;

    #[zbus(name = "UnregisterAuthenticationAgent", no_reply)]
    async fn forget_authentication_agent(
        &self,
        subject: &Subject<'_>,
        object_path: &str,
    ) -> zbus::Result<()>;
}

/// Why the agent is not registered yet.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Refused {
    #[error("no logind session for the agent: {0}")]
    NoSession(String),
    #[error("polkitd is not on the bus: {0}")]
    NoPolkitd(zbus::fdo::Error),
    #[error("polkitd refused the registration: {0}")]
    Register(#[from] zbus::Error),
    #[error("no answer in {0:?}")]
    TimedOut(Duration),
}

/// The unique name of the running polkitd. This starts one if none runs.
pub(crate) async fn find(conn: &Connection) -> Result<String, Refused> {
    let bus = DBusProxy::new(conn).await?;
    // A call to the well-known name would start it too, but the lookup below needs it running
    // first. If it can't start, the lookup fails.
    if let Err(error) = bus
        .start_service_by_name(WellKnownName::from_static_str(BUS_NAME)?, 0)
        .await
    {
        debug!(%error, "polkitd could not be started");
    }
    let owner = bus
        .get_name_owner(BusName::from_static_str(BUS_NAME)?)
        .await
        .map_err(Refused::NoPolkitd)?;
    Ok(owner.to_string())
}

#[derive(Debug, Clone)]
pub(crate) struct Registration {
    session_id: String,
    locale: String,
    object_path: String,
}

impl Registration {
    pub(crate) fn new(session_id: String, object_path: &str) -> Self {
        Self {
            session_id,
            locale: locale(|key| std::env::var(key).ok()),
            object_path: object_path.to_owned(),
        }
    }

    fn subject(&self) -> Subject<'_> {
        (
            "unix-session",
            HashMap::from([(
                "session-id",
                Variant::from(self.session_id.as_str()),
            )]),
        )
    }

    // Calls polkitd's unique name, so the registration is held by the polkitd the agent tracks
    // even if the well-known name moves meanwhile.
    async fn proxy(conn: &Connection, owner: &str) -> zbus::Result<AuthorityProxy<'static>> {
        AuthorityProxy::builder(conn)
            .destination(owner.to_owned())
            .cache_properties(CacheProperties::No)
            .build()
            .await
    }

    pub(crate) async fn register(&self, conn: &Connection, owner: &str) -> zbus::Result<()> {
        Self::proxy(conn, owner)
            .await?
            .register_authentication_agent_with_options(
                &self.subject(),
                &self.locale,
                &self.object_path,
                &HashMap::new(),
            )
            .await
    }

    pub(crate) async fn unregister(&self, conn: &Connection, owner: &str) -> zbus::Result<()> {
        Self::proxy(conn, owner)
            .await?
            .unregister_authentication_agent(&self.subject(), &self.object_path)
            .await
    }

    /// Like `unregister`, but does not wait for the answer.
    pub(crate) async fn forget(&self, conn: &Connection, owner: &str) -> zbus::Result<()> {
        Self::proxy(conn, owner)
            .await?
            .forget_authentication_agent(&self.subject(), &self.object_path)
            .await
    }
}

// The locale libpolkit-agent-1's `server_register` sends.
fn locale(var: impl Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "en_US.UTF-8".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_order() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(locale(env(&[])), "en_US.UTF-8");
        assert_eq!(
            locale(env(&[("LANG", "th_TH.UTF-8")])),
            "th_TH.UTF-8"
        );
        assert_eq!(
            locale(env(&[
                ("LANG", "th_TH.UTF-8"),
                ("LC_MESSAGES", "de_DE.UTF-8")
            ])),
            "de_DE.UTF-8"
        );
        assert_eq!(
            locale(env(&[
                ("LC_ALL", ""),
                ("LC_MESSAGES", ""),
                ("LANG", "C.UTF-8")
            ])),
            "C.UTF-8"
        );
        assert_eq!(
            locale(env(&[("LC_ALL", "C"), ("LANG", "C.UTF-8")])),
            "C"
        );
    }
}
