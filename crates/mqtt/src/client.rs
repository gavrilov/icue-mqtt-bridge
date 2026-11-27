//! Broker connection on a background thread: connect, subscribe, reconnect
//! with backoff, last will, and a one-shot connection test.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rumqttc::{
    Client, ConnectReturnCode, ConnectionError, Event, LastWill, MqttOptions, Outgoing, Packet,
    QoS, Transport,
};

use crate::topics::PAYLOAD_OFFLINE;

/// Everything needed to reach the broker. The password is only ever held in
/// memory; it comes from Windows Credential Manager.
#[derive(Clone, PartialEq, Eq)]
pub struct MqttSettings {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub tls: bool,
    pub client_id: String,
}

impl std::fmt::Debug for MqttSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("tls", &self.tls)
            .field("client_id", &self.client_id)
            .finish()
    }
}

/// What the link reports to its owner (on the link's thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MqttEvent {
    /// Connected and subscribed. Publish discovery and state now.
    Connected,
    /// Connection lost or refused; the link keeps retrying.
    Disconnected(String),
    /// A message on one of the subscribed topics.
    Message { topic: String, payload: Vec<u8> },
}

const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(250);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

fn options(settings: &MqttSettings, client_id: &str) -> MqttOptions {
    let mut opts = MqttOptions::new(client_id, settings.host.trim(), settings.port);
    opts.set_keep_alive(Duration::from_secs(30));
    opts.set_clean_session(true);
    opts.set_max_packet_size(256 * 1024, 256 * 1024);
    if let Some(user) = settings.username.as_deref().filter(|u| !u.is_empty()) {
        opts.set_credentials(user, settings.password.clone().unwrap_or_default());
    }
    if settings.tls {
        // rustls with the Windows certificate store as trust roots.
        opts.set_transport(Transport::tls_with_default_config());
    }
    opts
}

fn describe(err: &ConnectionError) -> String {
    match err {
        ConnectionError::ConnectionRefused(code) => match code {
            ConnectReturnCode::BadUserNamePassword | ConnectReturnCode::NotAuthorized => {
                "broker rejected the login (check username and password)".to_string()
            }
            other => format!("broker refused the connection: {other:?}"),
        },
        ConnectionError::Io(e) => format!("network error: {e}"),
        ConnectionError::NetworkTimeout => "network timeout".to_string(),
        ConnectionError::MqttState(e) => format!("connection lost ({e})"),
        ConnectionError::FlushTimeout => "flush timeout".to_string(),
        other => other.to_string(),
    }
}

/// A running broker connection.
pub struct MqttLink {
    client: Client,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    status_topic: String,
}

impl MqttLink {
    /// Starts the connection thread. `status_topic` receives the last will
    /// (`offline`, retained). `subscriptions` are (re)subscribed on every
    /// connect before [`MqttEvent::Connected`] is reported.
    pub fn start<F>(
        settings: MqttSettings,
        status_topic: String,
        subscriptions: Vec<String>,
        on_event: F,
    ) -> Self
    where
        F: Fn(MqttEvent) + Send + 'static,
    {
        let mut opts = options(&settings, &settings.client_id);
        opts.set_last_will(LastWill::new(
            status_topic.clone(),
            PAYLOAD_OFFLINE,
            QoS::AtLeastOnce,
            true,
        ));
        let (client, mut connection) = Client::new(opts, 512);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_client = client.clone();
        let endpoint = format!("{}:{}", settings.host, settings.port);
        let thread = std::thread::Builder::new()
            .name("mqtt-link".into())
            .spawn(move || {
                let mut backoff = BACKOFF_START;
                let mut last_error = String::new();
                // Set once our DISCONNECT was written. From then on the loop
                // only drains the socket until the broker closes it: closing
                // first, with unread PUBACKs in the receive buffer, makes
                // Windows reset the connection and the broker then throws
                // away the publishes it has not processed yet.
                let mut draining_since: Option<Instant> = None;
                while !thread_stop.load(Ordering::SeqCst) {
                    if draining_since.is_some_and(|t| t.elapsed() > DRAIN_TIMEOUT) {
                        break;
                    }
                    match connection.recv_timeout(POLL) {
                        Err(_) => continue, // timeout: check the stop flag
                        Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => {
                            tracing::info!("MQTT connected to {endpoint}");
                            backoff = BACKOFF_START;
                            last_error.clear();
                            for filter in &subscriptions {
                                if let Err(e) =
                                    thread_client.try_subscribe(filter.clone(), QoS::AtLeastOnce)
                                {
                                    tracing::warn!("MQTT subscribe to {filter} failed: {e}");
                                }
                            }
                            on_event(MqttEvent::Connected);
                        }
                        Ok(Ok(Event::Incoming(Packet::Publish(publish)))) => {
                            on_event(MqttEvent::Message {
                                topic: publish.topic.clone(),
                                payload: publish.payload.to_vec(),
                            });
                        }
                        Ok(Ok(Event::Outgoing(Outgoing::Disconnect))) => {
                            draining_since = Some(Instant::now());
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(err)) => {
                            if draining_since.is_some() || thread_stop.load(Ordering::SeqCst) {
                                // The broker closed the connection after our
                                // DISCONNECT: everything was delivered.
                                break;
                            }
                            let reason = describe(&err);
                            if reason != last_error {
                                tracing::warn!(
                                    "MQTT connection to {endpoint} failed: {reason}; retrying"
                                );
                                last_error.clone_from(&reason);
                            }
                            on_event(MqttEvent::Disconnected(reason));
                            let until = Instant::now() + backoff;
                            while Instant::now() < until && !thread_stop.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                            backoff = (backoff * 2).min(BACKOFF_MAX);
                        }
                    }
                }
                tracing::debug!("MQTT link thread finished");
            })
            .expect("spawn mqtt thread");
        Self {
            client,
            stop,
            thread: Some(thread),
            status_topic,
        }
    }

    /// Queues a message (QoS 1). Never blocks; while the broker is away or
    /// the queue is full the message is dropped, which is fine because all
    /// state is published again after a reconnect.
    pub fn publish(&self, topic: &str, payload: &[u8], retain: bool) -> bool {
        self.client
            .try_publish(topic, QoS::AtLeastOnce, retain, payload.to_vec())
            .is_ok()
    }

    /// Publishes `offline` and the given farewell messages, disconnects
    /// cleanly and waits for the thread to end.
    pub fn stop(self, farewell: &[(String, Vec<u8>, bool)]) {
        self.stop_with_status(farewell, PAYLOAD_OFFLINE);
    }

    /// Like [MqttLink::stop], but with a custom final payload on the status
    /// topic. An empty payload removes the retained status message, which
    /// short-lived helper clients use to leave no trace on the broker.
    pub fn stop_with_status(mut self, farewell: &[(String, Vec<u8>, bool)], status: &str) {
        for (topic, payload, retain) in farewell {
            self.publish(topic, payload, *retain);
        }
        self.publish(&self.status_topic, status.as_bytes(), true);
        let _ = self.client.try_disconnect();
        // Give the event loop a moment to flush, then force the exit.
        let deadline = Instant::now() + Duration::from_secs(3);
        if let Some(thread) = self.thread.take() {
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            self.stop.store(true, Ordering::SeqCst);
            let _ = thread.join();
        }
    }
}

impl Drop for MqttLink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.client.try_disconnect();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Connects once with a throw-away client id (`<client_id>-test`) and reports
/// whether the broker accepted the login. Publishes nothing.
pub fn test_connection(settings: &MqttSettings, timeout: Duration) -> Result<(), String> {
    let opts = options(settings, &format!("{}-test", settings.client_id));
    let (client, mut connection) = Client::new(opts, 8);
    let deadline = Instant::now() + timeout;
    let result = loop {
        let now = Instant::now();
        if now >= deadline {
            break Err(format!(
                "no answer from {}:{} within {} s",
                settings.host,
                settings.port,
                timeout.as_secs()
            ));
        }
        match connection.recv_timeout((deadline - now).min(POLL)) {
            Err(_) => continue,
            Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => break Ok(()),
            Ok(Ok(_)) => {}
            Ok(Err(err)) => break Err(describe(&err)),
        }
    };
    let _ = client.try_disconnect();
    // Drive the loop briefly so the DISCONNECT is written.
    let _ = connection.recv_timeout(Duration::from_millis(200));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_password() {
        let s = MqttSettings {
            host: "broker".into(),
            port: 1883,
            username: Some("user".into()),
            password: Some("hunter2-secret".into()),
            tls: false,
            client_id: "c".into(),
        };
        let text = format!("{s:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("redacted"));
    }

    #[test]
    fn test_connection_fails_fast_on_a_closed_port() {
        let s = MqttSettings {
            host: "127.0.0.1".into(),
            port: 9, // discard port, nothing listens
            username: None,
            password: None,
            tls: false,
            client_id: "icue-test-closed".into(),
        };
        let started = Instant::now();
        let err = test_connection(&s, Duration::from_secs(5)).unwrap_err();
        assert!(!err.is_empty());
        assert!(started.elapsed() < Duration::from_secs(6));
    }
}
