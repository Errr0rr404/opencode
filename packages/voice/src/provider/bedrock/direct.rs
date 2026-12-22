//! Bedrock's bidirectional stream through the AWS SDK, which signs every event.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use aws_config::{BehaviorVersion, Region};
use aws_sdk_bedrockruntime::Client;
use aws_sdk_bedrockruntime::config::{Builder, StalledStreamProtectionConfig};
use aws_sdk_bedrockruntime::error::DisplayErrorContext;
use aws_sdk_bedrockruntime::primitives::Blob;
use aws_sdk_bedrockruntime::primitives::event_stream::EventStreamSender;
use aws_sdk_bedrockruntime::types::error::InvokeModelWithBidirectionalStreamInputError;
use aws_sdk_bedrockruntime::types::{BidirectionalInputPayloadPart, InvokeModelWithBidirectionalStreamInput, InvokeModelWithBidirectionalStreamOutput};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Arrived, Link};
use crate::protocol::Bedrock;

pub async fn client(settings: Bedrock) -> Client {
    let mut loader = aws_config::defaults(BehaviorVersion::latest()).region(Region::new(settings.region));
    if !settings.profile.is_empty() {
        loader = loader.profile_name(settings.profile);
    }
    // A listener says nothing for minutes; that is not a stalled download.
    let mut config = Builder::from(&loader.load().await).stalled_stream_protection(StalledStreamProtectionConfig::disabled());
    // Only for Bedrock: signing in still goes to its own address.
    if !settings.endpoint.is_empty() {
        config = config.endpoint_url(settings.endpoint);
    }
    Client::from_conf(config.build())
}

pub fn dial(model: String, client: impl Future<Output = Client> + Send + 'static) -> Link {
    let (send, outgoing) = unbounded_channel();
    let (arrived, receive) = unbounded_channel();
    tokio::spawn(async move {
        let result = carry(&model, client.await, outgoing, &arrived).await;
        let _ = arrived.send(Arrived::Closed(result.err().unwrap_or_default()));
    });
    Link { send, receive }
}

async fn carry(model: &str, client: Client, outgoing: UnboundedReceiver<Value>, arrived: &UnboundedSender<Arrived>) -> Result<(), String> {
    let mut output = client
        .invoke_model_with_bidirectional_stream()
        .model_id(model)
        .body(EventStreamSender::from(Outgoing(outgoing)))
        .send()
        .await
        .map_err(|error| DisplayErrorContext(error).to_string())?;
    let _ = arrived.send(Arrived::Open);
    while let Some(event) = output.body.recv().await.map_err(|error| DisplayErrorContext(error).to_string())? {
        if let InvokeModelWithBidirectionalStreamOutput::Chunk(part) = event
            && let Some(bytes) = part.bytes
            && let Ok(value) = serde_json::from_slice(bytes.as_ref())
        {
            let _ = arrived.send(Arrived::Event(value));
        }
    }
    Ok(())
}

struct Outgoing(UnboundedReceiver<Value>);

impl futures_util::Stream for Outgoing {
    type Item = Result<InvokeModelWithBidirectionalStreamInput, InvokeModelWithBidirectionalStreamInputError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|event| event.map(|event| Ok(InvokeModelWithBidirectionalStreamInput::Chunk(BidirectionalInputPayloadPart::builder().bytes(Blob::new(event.to_string())).build()))))
    }
}
