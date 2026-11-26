//! Bridge selection lives in the host. The native channel has no WebView encoding.
use crate::event_sink::EventSink as Channel;
use crate::models::TerminalEvent;

pub enum TerminalEvents {
    Encoded(Channel<TerminalEvent>),
    Native(fstty_core::TerminalOutputSender),
}

impl From<Channel<TerminalEvent>> for TerminalEvents {
    fn from(channel: Channel<TerminalEvent>) -> Self {
        Self::Encoded(channel)
    }
}

impl From<fstty_core::TerminalOutputSender> for TerminalEvents {
    fn from(sender: fstty_core::TerminalOutputSender) -> Self {
        Self::Native(sender)
    }
}
