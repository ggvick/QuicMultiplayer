//! QM protocol v2. The URL namespace selects the control and relay protocol.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: u8 = 2;
pub const TYPE: &str = "qm-command+jwt";
pub const MAX_SEQ: u64 = 9_007_199_254_740_991;
pub fn newer(seq: u64, last: u64) -> bool {
    seq > last && seq <= MAX_SEQ
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Invalid,
    Denied,
    Expired,
    Replay,
    Conflict,
    Full,
    Limited,
    TooLarge,
    Stale,
    Gap,
    Unavailable,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Path {
    #[default]
    Https,
    Direct,
    Quic,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    DirectFirst,
    RelayFirst,
    Private,
    Https,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub alg: String,
    pub typ: String,
    pub kid: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    pub iss: String,
    pub aud: String,
    pub iat: u64,
    pub exp: u64,
    pub jti: String,
    pub boot: String,
    pub op: String,
    pub command: Command,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    pub token: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub grant: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub resume: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub session: String,
    pub resume: String,
    pub seat: u16,
    pub room: String,
    pub expires: u64,
    pub accepted: u64,
    pub input_seq: u64,
    pub member: String,
    pub policy: Policy,
    pub capacity: u16,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub seq: u64,
    pub data: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: u64,
    pub data: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub cursor: u64,
    pub from: u16,
    pub member: String,
    pub event: Event,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub generation: u64,
    pub from: u16,
    pub member: String,
    pub input: Input,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub generation: u64,
    pub path: Path,
    pub transport_generation: u64,
    pub direct_allowed: bool,
    pub members: Vec<u16>,
    pub sources: std::collections::HashMap<u16, u64>,
    pub events: Vec<Delivery>,
    pub inputs: Vec<Frame>,
    pub accepted: u64,
    pub signal: Option<Value>,
    pub ticket: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Info {
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    pub relay_retry_ms: u64,
    pub boot: String,
    pub audience: String,
    pub https: String,
    pub transport: String,
    pub stun: Vec<String>,
    pub heartbeat_ms: u64,
    pub probe_ms: u64,
    pub transition_ms: u64,
    pub poll_ms: u64,
    pub command_s: u64,
    pub batch: u64,
    pub event_bytes: u64,
    pub request_bytes: u64,
    pub frame_bytes: u64,
    pub queue: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(
    tag = "action",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Command {
    CreateRoom {
        capacity: u16,
    },
    Invite {
        room: String,
        seat: u16,
    },
    JoinRoom {
        room: String,
        seat: u16,
        invite: String,
        origin: String,
    },
    Kick {
        room: String,
        seat: u16,
    },
    CloseRoom {
        room: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Receipt {
    Room { room: String },
    Invite { invite: String },
    Grant { grant: String },
    Done { ok: bool },
}

/// Only fixed codes may reach the private dashboard.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Unsupported,
    Handshake,
    DatagramSetup,
    ProbeTimeout,
    HeartbeatTimeout,
    RelayClosed,
    DirectFailed,
    DirectClosed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub rtt_ms: u32,
    pub sent: u32,
    pub lost: u32,
    #[serde(default)]
    pub peer_rx_bytes: u64,
    #[serde(default)]
    pub peer_tx_bytes: u64,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Exchange {
    pub session: String,
    pub generation: u64,
    pub ack: u64,
    pub wait: bool,
    pub events: Vec<Event>,
    pub input: Option<Input>,
    pub signal: Option<Value>,
    pub ready: Option<Path>,
    pub transport_generation: u64,
    pub proof: Option<String>,
    pub failure: Option<Failure>,
    pub sample: Option<Sample>,
    pub ticket: bool,
    pub leave: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Datagram {
    Probe {
        generation: u64,
        transport_generation: u64,
        nonce: String,
    },
    Echo {
        generation: u64,
        transport_generation: u64,
        challenge: String,
    },
    Input {
        generation: u64,
        transport_generation: u64,
        input: Input,
    },
}
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Downlink {
    Echo {
        generation: u64,
        transport_generation: u64,
        nonce: String,
        challenge: String,
    },
    Input {
        generation: u64,
        transport_generation: u64,
        input: Input,
        from: u16,
        member: String,
    },
}
pub fn schemas() -> Value {
    macro_rules! schemas {($($t:ty),*)=>{serde_json::json!({$(stringify!($t):schemars::schema_for!($t)),*})}}
    schemas!(
        Header,
        Claims,
        Signed,
        Receipt,
        Claim,
        Resume,
        Credentials,
        Exchange,
        Snapshot,
        Datagram,
        Downlink,
        Error,
        Info
    )
}
#[cfg(test)]
#[test]
fn shared_vectors() {
    let vectors: Vec<(u64, u64, bool)> =
        serde_json::from_str(include_str!("../vectors.json")).unwrap();
    for (seq, last, result) in vectors {
        assert_eq!(newer(seq, last), result);
    }
}

#[cfg(test)]
#[test]
fn v2_schema_requires_per_seat_routing_state() {
    let schema = schemas();
    assert_eq!(schema["Info"]["properties"]["version"]["const"], VERSION);
    let required = schema["Snapshot"]["required"].as_array().unwrap();
    for field in [
        "generation",
        "transport_generation",
        "direct_allowed",
        "path",
    ] {
        assert!(required.iter().any(|v| v == field));
    }
}
