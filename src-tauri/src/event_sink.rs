//! Framework-free, synchronous event delivery port. Ownership and backpressure stay with each service.
use std::sync::Arc;
pub struct EventSink<T> {
    send: Arc<dyn Fn(T) -> Result<(), String> + Send + Sync>,
}
impl<T> Clone for EventSink<T> {
    fn clone(&self) -> Self {
        Self {
            send: self.send.clone(),
        }
    }
}
impl<T> EventSink<T> {
    pub fn new(send: impl Fn(T) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self {
            send: Arc::new(send),
        }
    }
    pub fn send(&self, event: T) -> Result<(), String> {
        (self.send)(event)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[test]
    fn typed_events_keep_order_and_propagate_closed_receiver() {
        let events = Arc::new(Mutex::new(vec![]));
        let out = events.clone();
        let sink = EventSink::new(move |value: u32| {
            if value == 3 {
                return Err("closed".into());
            }
            out.lock().unwrap().push(value);
            Ok(())
        });
        sink.send(1).unwrap();
        sink.clone().send(2).unwrap();
        assert_eq!(sink.send(3), Err("closed".into()));
        assert_eq!(*events.lock().unwrap(), [1, 2]);
    }
}
