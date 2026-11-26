//! Tauri channel encoding belongs only to the legacy GUI adapter.
use crate::{event_sink::EventSink, models::TerminalEvent, terminal_events::TerminalEvents};
use serde::Serialize;
use tauri::ipc::Channel;
impl<T: Serialize + Send + Sync + 'static> From<Channel<T>> for EventSink<T> {
    fn from(channel: Channel<T>) -> Self {
        Self::new(move |event| channel.send(event).map_err(|e| e.to_string()))
    }
}
impl From<Channel<TerminalEvent>> for TerminalEvents {
    fn from(channel: Channel<TerminalEvent>) -> Self {
        Self::Encoded(channel.into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    #[test]
    fn legacy_channel_keeps_json_shape_and_disconnection_errors() {
        let values = Arc::new(Mutex::new(vec![]));
        let out = values.clone();
        let channel = Channel::<TerminalEvent>::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                out.lock()
                    .unwrap()
                    .push(serde_json::from_str::<serde_json::Value>(&json).unwrap());
            }
            Ok(())
        });
        let sink: EventSink<TerminalEvent> = channel.into();
        sink.send(TerminalEvent::Data {
            connection_id: "id".into(),
            data: "AAH/".into(),
        })
        .unwrap();
        assert_eq!(
            values.lock().unwrap()[0],
            serde_json::json!({"kind":"data","connectionId":"id","data":"AAH/"})
        );
        let channel = Channel::<TerminalEvent>::new(|_| Err(tauri::Error::WindowNotFound));
        let sink: EventSink<TerminalEvent> = channel.into();
        assert!(sink
            .send(TerminalEvent::Data {
                connection_id: "id".into(),
                data: "".into()
            })
            .is_err());
    }
}
