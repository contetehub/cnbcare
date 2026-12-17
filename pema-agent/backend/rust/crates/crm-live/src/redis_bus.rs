//! Redis pub/sub adapter of `LiveEventBus`: one channel per installation (`pema:live:<clinic_id>`).
//!
//! Mirrors `pema/live/redis_bus.py`:
//! - `publish` sends a Redis `PUBLISH` over a lazily-cached async `MultiplexedConnection`
//!   (reconnecting automatically if the connection broke).
//! - `listen` opens a dedicated `redis::aio::PubSub` connection for the process, subscribes
//!   to the clinic channel, and yields decoded `LiveEventWire` frames while skipping corrupt
//!   or foreign payloads.

use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use redis::aio::MultiplexedConnection;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::bus::{BusListener, LiveEventBus};
use crate::wire::{channel_name, decode_event, encode_event, LiveError, LiveEventWire};

type ChannelResolver = Arc<dyn Fn() -> Result<String, LiveError> + Send + Sync>;

/// Redis-backed `LiveEventBus` implementation.
#[derive(Clone)]
pub struct RedisLiveBus {
    client: redis::Client,
    channel_resolver: ChannelResolver,
    publish_conn: Arc<Mutex<Option<MultiplexedConnection>>>,
}

impl RedisLiveBus {
    /// Create a `RedisLiveBus` using an existing `redis::Client` and a known `clinic_id`.
    pub fn from_client(client: redis::Client, clinic_id: Uuid) -> Self {
        let channel = channel_name(clinic_id);
        Self::with_channel_resolver(client, move || Ok(channel.clone()))
    }

    /// Create a `RedisLiveBus` from a Redis URL and a known `clinic_id`.
    pub fn from_url(redis_url: &str, clinic_id: Uuid) -> Result<Self, LiveError> {
        let client = redis::Client::open(redis_url)?;
        Ok(Self::from_client(client, clinic_id))
    }

    /// Create a `RedisLiveBus` whose channel name is resolved on every `publish` / `listen`.
    ///
    /// Matches `pema.live.redis_bus.RedisLiveEventBus`, where the installation `clinic_id`
    /// may only become known after start-up reads the database.
    pub fn with_channel_resolver<F>(client: redis::Client, resolver: F) -> Self
    where
        F: Fn() -> Result<String, LiveError> + Send + Sync + 'static,
    {
        Self {
            client,
            channel_resolver: Arc::new(resolver),
            publish_conn: Arc::new(Mutex::new(None)),
        }
    }

    /// Convenience constructor combining `redis::Client::open` and a dynamic channel resolver.
    pub fn from_url_with_resolver<F>(redis_url: &str, resolver: F) -> Result<Self, LiveError>
    where
        F: Fn() -> Result<String, LiveError> + Send + Sync + 'static,
    {
        let client = redis::Client::open(redis_url)?;
        Ok(Self::with_channel_resolver(client, resolver))
    }

    /// Resolve the current Redis pub/sub channel name.
    pub fn resolve_channel(&self) -> Result<String, LiveError> {
        (self.channel_resolver)()
    }

    async fn get_publish_conn(&self) -> Result<MultiplexedConnection, LiveError> {
        let mut guard = self.publish_conn.lock().await;
        if let Some(conn) = guard.as_ref() {
            return Ok(conn.clone());
        }
        let conn = self.client.get_multiplexed_async_connection().await?;
        *guard = Some(conn.clone());
        Ok(conn)
    }

    async fn reset_publish_conn(&self) {
        let mut guard = self.publish_conn.lock().await;
        *guard = None;
    }
}

#[async_trait]
impl LiveEventBus for RedisLiveBus {
    async fn publish(&self, event: LiveEventWire) -> Result<(), LiveError> {
        let channel = self.resolve_channel()?;
        let payload = encode_event(&event);
        let mut conn = self.get_publish_conn().await?;

        let result: redis::RedisResult<()> = redis::cmd("PUBLISH")
            .arg(&channel)
            .arg(&payload)
            .query_async(&mut conn)
            .await;

        if let Err(err) = result {
            self.reset_publish_conn().await;
            return Err(LiveError::Redis(err));
        }

        Ok(())
    }

    async fn listen(&self) -> Result<Box<dyn BusListener>, LiveError> {
        let channel = self.resolve_channel()?;
        let mut pubsub = self.client.get_async_pubsub().await?;
        pubsub.subscribe(&channel).await?;
        let stream: Pin<Box<dyn Stream<Item = redis::Msg> + Send>> =
            Box::pin(pubsub.into_on_message());
        Ok(Box::new(RedisBusListener { stream }))
    }
}

struct RedisBusListener {
    stream: Pin<Box<dyn Stream<Item = redis::Msg> + Send>>,
}

#[async_trait]
impl BusListener for RedisBusListener {
    async fn next_event(&mut self) -> Result<LiveEventWire, LiveError> {
        while let Some(msg) = self.stream.next().await {
            if let Ok(raw) = msg.get_payload::<String>() {
                if let Some(event) = decode_event(&raw) {
                    return Ok(event);
                }
            }
        }
        Err(LiveError::BusDisconnected)
    }
}
