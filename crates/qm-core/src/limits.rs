use serde::{Deserialize, Serialize};
use std::collections::HashMap;
pub type Variables = HashMap<String, String>;
macro_rules! limits{
 ($($name:ident : $default:literal, $min:literal, $max:literal, $unit:literal;)*)=>{
 #[derive(Clone,Debug,Serialize)]
 pub struct Limits {$(pub $name:u64),*}
 impl Default for Limits {fn default()->Self{ Self {$($name:$default),*}}}
 impl Limits {
 pub fn reference()->Vec<(String,String,String,String)>{
 vec![$((format!("QM_{}",stringify!($name).to_uppercase()),$default.to_string(),format!("integer ({})",$unit),format!("{}–{}",$min,$max))),*]
 }
 pub fn load(vars:&Variables)->Result<Self,String>{
 let mut limits=Self::default();
 $(let key=format!("QM_{}",stringify!($name).to_uppercase());
 if let Some(value)=vars.get(&key){
 let err=||format!("{key} expected integer {}..={}",$min,$max);
 let n=value.parse().map_err(|_|err())?;
 if !($min..=$max).contains(&n){return Err(err())}
 limits.$name=n;
 })*
 Ok(limits)
 }
 }
 };
}
limits! {
 command_s:30,1,120,"s";
 skew_s:3,0,30,"s";
 invite_s:300,1,3600,"s";
 grant_s:30,1,300,"s";
 session_s:3600,10,86400,"s";
 idle_s:300,5,86400,"s";
 cleanup_ms:1000,100,30000,"ms";
 reconnect_s:30,3,600,"s";
 handshake_ms:5000,200,30000,"ms";
 probe_ms:2000,200,30000,"ms";
 heartbeat_ms:1000,100,10000,"ms";
 relay_retry_ms:5000,500,60000,"ms between relay attempts";
 transition_ms:8000,500,60000,"ms";
 poll_ms:10000,100,30000,"ms";
 shutdown_s:10,1,120,"s";
 max_rooms:512,1,100000,"rooms";
 max_players:16,2,64,"per room";
 max_sessions:2048,2,100000,"players";
 max_handshakes:64,1,4096,"concurrent";
 max_connections:8192,4,200000,"TCP + QUIC";
 max_requests:4096,2,100000,"concurrent";
 request_bytes:65536,2048,1048576,"bytes";
 frame_bytes:1000,256,1100,"bytes";
 event_bytes:4096,16,65536,"bytes";
 queue:64,1,1024,"events per player";
 batch:8,1,64,"events";
 source_rps:300,1,100000,"requests or frames/s/IP";
 game_rps:5000,1,1000000,"requests or frames/s/game";
 burst:50,0,10000,"extra requests/window";
 max_sources:8192,1,1000000,"IPs/window";
 max_commands:16384,2,1000000,"live IDs";
 inbound_bps:8388608,2048,10000000000u64,"bytes/s";
 outbound_bps:16777216,2048,10000000000u64,"bytes/s";
 tls_reload_interval_s:30,1,86400,"s";
 reload_debounce_ms:200,25,5000,"ms";
 tls_warn_before_s:604800,1,7776000,"s";
 tui_refresh_ms:1500,250,60000,"ms";
 status_rows:128,4,512,"per section";
 health_port:9080,1024,65535,"loopback TCP port";
}
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Quotas {
    pub rooms: Option<u64>,
    pub sessions: Option<u64>,
    pub rps: Option<u64>,
    pub inbound_bps: Option<u64>,
    pub outbound_bps: Option<u64>,
}
#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    pub id: String,
    pub enabled: bool,
    pub keys: HashMap<String, String>,
    pub origins: Vec<String>,
    pub policy: qm_protocol::Policy,
    pub players: u16,
    #[serde(default)]
    pub quotas: Quotas,
}
