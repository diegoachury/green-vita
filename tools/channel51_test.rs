//! What the Xbox control channel really sends, with and without `540p51`:
//! CARGO_PKG_VERSION=host XHOME_LAB=1 rustc --edition=2024 --test tools/channel51_test.rs
//! Production channel.rs, and recovery.rs (lab51, stream51).
//! JSON is kept as compact text; the channels record instead of sending.
#![allow(dead_code)]

extern crate self as rtc;
extern crate self as serde_json;
extern crate self as uuid;

#[path = "../src/pipeline/recovery.rs"]
mod recovery;
mod pipeline {
    pub(crate) use crate::recovery;
}
mod streaming {
    pub mod video {
        pub const STREAM_WIDTH: u32 = 1280;
        pub const STREAM_HEIGHT: u32 = 720;
    }
}

pub mod data_channel {
    pub type RTCDataChannelId = u16;
}
pub struct Uuid;
impl Uuid {
    pub fn new_v4() -> String {
        "id".into()
    }
}

// ---- just enough JSON -------------------------------------------------------
#[derive(Clone, Debug, PartialEq)]
pub struct Value(String, /** `"type"`, if it was read */ Option<Box<Value>>);
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        assert_eq!(key, "type");
        self.1.as_deref()
    }
    pub fn as_str(&self) -> Option<&str> {
        Some(&self.0)
    }
}
pub fn from_slice<T: From<Value>>(data: &[u8]) -> Result<T, std::str::Utf8Error> {
    let text = std::str::from_utf8(data)?;
    let kind = text.split_once("\"type\":\"").and_then(|(_, rest)| rest.split('"').next());
    Ok(Value(text.into(), kind.map(|kind| Box::new(Value(kind.into(), None)))).into())
}
pub trait Json {
    fn json(&self) -> String;
}
impl Json for Value { fn json(&self) -> String { self.0.clone() } }
impl Json for str { fn json(&self) -> String { format!("{self:?}") } }
impl Json for String { fn json(&self) -> String { format!("{self:?}") } }
impl<T: Json + ?Sized> Json for &T { fn json(&self) -> String { (**self).json() } }
macro_rules! plain { ($($t:ty)*) => { $(impl Json for $t { fn json(&self) -> String { self.to_string() } })* } }
plain!(u8 u32 i32 bool);
#[macro_export]
macro_rules! json {
    ({}) => { $crate::Value("{}".into(), None) };
    ({ $($key:literal : $value:tt $(($($call:tt)*))? $(:: $path:ident ($($arg:tt)*))? $(. $method:ident ($($marg:tt)*))?),* $(,)? }) => {
        $crate::Value(format!("{{{}}}", [$(format!("{:?}:{}", $key,
            $crate::json!(@value $value $(($($call)*))? $(:: $path ($($arg)*))? $(. $method ($($marg)*))?))),*].join(",")), None)
    };
    (@value [$($item:tt),*]) => { { let items: Vec<String> = vec![$($crate::Json::json(&$item)),*]; format!("[{}]", items.join(",")) } };
    (@value $value:expr) => { $crate::Json::json(&$value) };
}

// ---- channels that record ---------------------------------------------------
pub struct Channel<'a> {
    id: u16,
    peer: &'a mut Peer,
}
impl Channel<'_> {
    pub fn send_text(&mut self, text: String) -> Result<(), ()> {
        if self.peer.refuse { return Err(()) }
        self.peer.sent.push((self.id, text));
        Ok(())
    }
}
#[derive(Default)]
pub struct Peer {
    sent: Vec<(u16, String)>,
    refuse: bool,
}
impl Peer {
    pub fn data_channel(&mut self, id: u16) -> Option<Channel<'_>> {
        Some(Channel { id, peer: self })
    }
}
mod api {
    pub mod streaming { pub mod rtc { pub mod peer {
        pub use crate::Peer as FeedbackPeer;
        pub struct RtcDataChannelConfig {
            pub label: &'static str,
            pub protocol: &'static str,
            pub ordered: bool,
            pub max_packet_life_time: Option<u16>,
            pub max_retransmits: Option<u16>,
        }
    } } }
}
#[path = "../src/api_xbox"]
mod api_xbox {
    pub mod streaming {
        pub mod rtc { pub mod protocol {
            #[derive(Clone, Copy)]
            pub struct ChannelIds { pub message: u16, pub control: u16, pub input: u16 }
        } }
        pub mod control {
            pub mod channel;
            pub mod input { pub enum ReportType { ServerMetadata = 16 } }
        }
        pub fn answer(peer: &mut crate::Peer) -> bool {
            let ids = rtc::protocol::ChannelIds { message: 1, control: 2, input: 3 };
            let mut stage = control::channel::HandshakeStage::WaitingForHandshakeAck;
            control::channel::handle_data_channel_message(peer, &ids, &mut stage, 1, br#"{"type":"HandshakeAck"}"#, 60);
            stage == control::channel::HandshakeStage::Ready
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recovery::{self, lab51, stream51};

    const REPORT: &str = "ux0:data/greenvita-lab/stream51.txt";

    /// Runs one handshake and returns what was sent and the report.
    fn session(trial: Option<&str>, refuse: bool) -> (Vec<(u16, String)>, String) {
        match trial {
            Some(name) => lab51::force_trial(name),
            None => lab51::force(false, false, false),
        }
        stream51::start(true);
        let mut peer = Peer { refuse, ..Default::default() };
        assert!(api_xbox::streaming::answer(&mut peer));
        recovery::flush();
        lab51::force(false, false, false);
        (peer.sent, std::fs::read_to_string(REPORT).unwrap())
    }

    #[test]
    fn only_540p51_changes_the_two_sizes_and_nothing_else() {
        let _lock = lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
        let (usual, report) = session(None, false);
        let preference = r#""width":1280,"height":720,"fps":60"#;
        assert_eq!(usual.len(), 9);
        assert_eq!(usual.iter().filter(|(id, text)| *id == 2 && text.contains(preference)).count(), 1);
        assert!(report.contains("asked540_channel=0\n"), "{report}");
        for other in ["audio51.on", "vsync51.on", "recover51.on"] {
            assert_eq!(session(Some(other), false).0, usual, "{other}");
        }
        let (panel, report) = session(Some("540p51.on"), false);
        assert!(report.contains("asked540_channel=1\n") && report.contains("540p51=1\n"), "{report}");
        // The same messages, in the same order, once the sizes are put back.
        let back: Vec<_> = panel.iter()
            .map(|(id, text)| (*id, text.replace("960", "1280").replace("540", "720")))
            .collect();
        assert_eq!(back, usual);
        assert_eq!(panel.iter().zip(&usual).filter(|(a, b)| a != b).count(), 2);
        let (none, report) = session(Some("540p51.on"), true);
        assert!(none.is_empty() && report.contains("asked540_channel=0\n"), "refused by the channel: {report}");
    }
}

#[path = "../src/identity.rs"]
mod identity;
