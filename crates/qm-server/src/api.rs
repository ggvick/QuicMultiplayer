use super::*;
use axum::{
    Extension,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, Validation, decode};
use qm_core::Bearer;
use qm_protocol::{Error::*, Result, *};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::net::IpAddr;

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| Invalid)
}
fn verify(app: &App, token: &str) -> Result<(Claims, u64)> {
    let mut parts = token.split('.');
    let mut part = || {
        URL_SAFE_NO_PAD
            .decode(parts.next().ok_or(Denied)?)
            .map_err(|_| Denied)
    };
    let h: Header = parse(&part()?)?;
    if h.alg != "ES256" || h.typ != TYPE {
        return Err(Denied);
    }
    #[derive(serde::Deserialize)]
    struct Selector {
        iss: String,
    }
    let Selector { iss } = parse(&part()?)?;
    let (key, revision) = {
        let state = app.state();
        (
            state.keys.get(&(iss.clone(), h.kid)).ok_or(Denied)?.clone(),
            state.live.revision,
        )
    };
    let mut validation = Validation::new(Algorithm::ES256);
    validation.leeway = 0;
    validation.set_issuer(&[iss]);
    validation.set_audience(&[&app.c.info.audience]);
    decode::<Claims>(token, &key, &validation)
        .map(|v| (v.claims, revision))
        .map_err(|_| Denied)
}
fn field<'a>(headers: &'a HeaderMap, key: &str) -> Result<&'a str> {
    if headers.get_all(key).iter().count() != 1 {
        return Err(Denied);
    }
    headers.get(key).and_then(|v| v.to_str().ok()).ok_or(Denied)
}
fn peer(c: &Config, h: &HeaderMap, ip: IpAddr) -> Result<IpAddr> {
    if h.contains_key("early-data") {
        return Err(Denied);
    }
    if !c.proxy {
        return Ok(ip);
    }
    if !c.trusted.iter().any(|n| n.contains(&ip)) || field(h, "x-forwarded-proto")? != "https" {
        return Err(Denied);
    }
    field(h, "x-forwarded-for")?.parse().map_err(|_| Denied)
}
async fn dispatch(
    app: &App,
    request: Request,
    ip: IpAddr,
    origin: &str,
    game: &mut String,
    session: &mut Option<String>,
) -> Result<Value> {
    let c = &app.c;
    let (parts, body) = request.into_parts();
    let ip = peer(c, &parts.headers, ip)?;
    if parts.uri.query().is_some()
        || (parts.headers.contains_key("origin") && !c.origins.iter().any(|o| o == origin))
    {
        return Err(Denied);
    }
    let route = parts.uri.path();
    app.state().core.source(ip, 0, now())?;
    if parts.method == Method::OPTIONS {
        if !matches!(
            route,
            "/v2/info" | "/v2/commands" | "/v2/sessions" | "/v2/resume" | "/v2/exchange"
        ) {
            return Err(Invalid);
        }
        return Ok(json!({}));
    }
    if parts.method == Method::GET && route == "/v2/info" {
        return Ok(json!(c.info));
    }
    if parts.method != Method::POST
        || field(&parts.headers, "content-type")?.split(';').next() != Some("application/json")
    {
        return Err(Invalid);
    }
    let bytes = timeout(
        ms(c.limits.handshake_ms),
        to_bytes(body, c.limits.request_bytes as usize),
    )
    .await
    .map_err(|_| Unavailable)?
    .map_err(|_| TooLarge)?;
    let t = now();
    app.state().core.ingress(bytes.len(), t)?;
    if route == "/v2/commands" {
        let signed: Signed = parse(&bytes)?;
        let (claims, revision) = verify(app, &signed.token)?;
        *game = claims.iss.clone();
        let mut state = app.state();
        if state.live.revision != revision {
            return Err(Unavailable);
        }
        state.core.inbound(game, bytes.len(), t)?;
        return Ok(json!(state.core.command(claims, t)?));
    }
    let mut charge = |core: &mut Core, proof| -> Result<()> {
        *game = core.charge_bearer(proof, origin, bytes.len(), t)?;
        Ok(())
    };
    match route {
        "/v2/sessions" => {
            let a: Claim = parse(&bytes)?;
            let mut state = app.state();
            charge(&mut state.core, Bearer::Grant(&a.grant))?;
            Ok(json!(state.core.claim(&a.grant, origin, t)?))
        }
        "/v2/resume" => {
            let a: Resume = parse(&bytes)?;
            let mut state = app.state();
            charge(&mut state.core, Bearer::Resume(&a.resume))?;
            Ok(json!(state.core.resume(&a.resume, origin, t)?))
        }
        "/v2/exchange" => {
            let x: Exchange = parse(&bytes)?;
            let retry = Exchange {
                session: x.session.clone(),
                generation: x.generation,
                transport_generation: x.transport_generation,
                ack: x.ack,
                ..Default::default()
            };
            let mut reply = {
                let mut state = app.state();
                charge(&mut state.core, Bearer::Session(&x.session))?;
                *session = Some(x.session.clone());
                state.core.traffic(&x.session, bytes.len(), false);
                let reply = state.core.exchange(x, origin, t)?;
                if let Reply::Data(_, sends) = &reply {
                    transport::send(&mut state, game, sends, t);
                }
                reply
            };
            if let Reply::Wait(mut changed, _permit) = reply {
                tokio::select! {
                _=changed.changed()=>{},
                _=tokio::time::sleep(ms(c.limits.poll_ms))=>{},
                _=app.stop.cancelled()=>return Err(Unavailable)
                }
                reply = app.state().core.exchange(retry, origin, now())?;
            }
            match reply {
                Reply::Data(s, _) => Ok(json!(s)),
                Reply::Left => Ok(json!({"ok":true})),
                Reply::Wait(..) => Err(Unavailable),
            }
        }
        _ => Err(Invalid),
    }
}
pub async fn api(
    State(app): State<Shared>,
    Extension(ip): Extension<IpAddr>,
    request: Request,
) -> Response {
    let Ok(_permit) = app.requests.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut game = String::new();
    let origin = field(request.headers(), "origin")
        .unwrap_or_default()
        .to_owned();
    let mut session = None;
    let result = dispatch(&app, request, ip, &origin, &mut game, &mut session).await;
    let (status, body) = match result {
        Ok(body) => (StatusCode::OK, body),
        Err(e) => {
            let code = match e {
                Invalid | Gap => 400,
                Denied | Expired => 403,
                Replay | Conflict | Stale => 409,
                Full | Limited => 429,
                TooLarge => 413,
                Unavailable => 503,
            };
            (StatusCode::from_u16(code).unwrap(), json!({"error":e}))
        }
    };
    if !status.is_success() {
        app.state().live.errors += 1;
    }
    let bytes = body.to_string();
    let mut state = app.state();
    let mut response = if state.core.outbound(&game, bytes.len(), now()).is_ok() {
        if let Some(token) = session {
            state.core.traffic(&token, bytes.len(), true);
        }
        (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            Body::from(bytes),
        )
            .into_response()
    } else {
        state.live.drops += 1;
        StatusCode::TOO_MANY_REQUESTS.into_response()
    };
    drop(state);
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::VARY, "Origin".parse().unwrap());
    if app.c.origins.contains(&origin) {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.parse().unwrap());
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            "POST, GET, OPTIONS".parse().unwrap(),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "content-type".parse().unwrap(),
        );
        h.insert(header::ACCESS_CONTROL_MAX_AGE, "600".parse().unwrap());
    }
    response
}
